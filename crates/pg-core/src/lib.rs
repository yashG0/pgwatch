use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use futures_util::TryStreamExt;
use native_tls::TlsConnector;
use postgres_native_tls::MakeTlsConnector;
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};
use tokio::runtime::Runtime;
use tokio::sync::{watch, Mutex};
use tokio_postgres::config::SslMode as PgSslMode;
use tokio_postgres::{CancelToken, Client, Config, NoTls, SimpleQueryMessage};

pub const GRID_MAX_ROWS: usize = 10_000;
pub const INSPECTOR_PREVIEW_LIMIT: usize = 100;

static PG_RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> Result<&'static Runtime, String> {
    if let Some(rt) = PG_RUNTIME.get() {
        return Ok(rt);
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("pgwatch-pg")
        .build()
        .map_err(|e| format!("worker/runtime: failed to initialize Tokio runtime: {e}"))?;
    let _ = PG_RUNTIME.set(rt);
    Ok(PG_RUNTIME.get().expect("runtime initialized"))
}

#[derive(Debug, thiserror::Error)]
pub enum PgCoreError {
    #[error("SQL parse error: {0}")]
    SqlParse(String),
    #[error("PostgreSQL error: {0}")]
    Postgres(#[from] tokio_postgres::Error),
    #[error("TLS initialization error: {0}")]
    Tls(String),
    #[error("Empty SQL query")]
    EmptyQuery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgErrorCategory {
    NetworkConnectivity,
    Authentication,
    TlsCertificate,
    DatabaseUnavailable,
    SqlExecution,
    Cancellation,
}

impl PgErrorCategory {
    fn as_str(self) -> &'static str {
        match self {
            Self::NetworkConnectivity => "network/connectivity",
            Self::Authentication => "authentication",
            Self::TlsCertificate => "TLS/certificate",
            Self::DatabaseUnavailable => "database unavailable",
            Self::SqlExecution => "SQL execution",
            Self::Cancellation => "cancellation",
        }
    }
}

impl std::fmt::Display for PgErrorCategory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl PgCoreError {
    pub fn category(&self) -> PgErrorCategory {
        match self {
            Self::Postgres(error) => error
                .as_db_error()
                .map(|db_error| classify_sqlstate(db_error.code().code()))
                .unwrap_or(PgErrorCategory::NetworkConnectivity),
            Self::Tls(_) => PgErrorCategory::TlsCertificate,
            Self::SqlParse(_) | Self::EmptyQuery => PgErrorCategory::SqlExecution,
        }
    }

    pub fn classified_message(&self) -> String {
        if let Self::Postgres(error) = self {
            if let Some(db_error) = error.as_db_error() {
                let mut details = vec![format!("{}: {}", self.category(), db_error.message())];
                details.push(format!("SQLSTATE: {}", db_error.code().code()));
                if let Some(detail) = db_error.detail() {
                    details.push(format!("Detail: {detail}"));
                }
                if let Some(hint) = db_error.hint() {
                    details.push(format!("Hint: {hint}"));
                }
                if let Some(position) = db_error.position() {
                    let position = match position {
                        tokio_postgres::error::ErrorPosition::Original(position)
                        | tokio_postgres::error::ErrorPosition::Internal { position, .. } => {
                            position
                        }
                    };
                    details.push(format!("Position: character {position}"));
                }
                return details.join("\n");
            }
        }

        format!("{}: {self}", self.category())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgExecutionError {
    pub message: String,
    pub sqlstate: Option<String>,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub position: Option<u32>,
}

impl PgExecutionError {
    fn from_message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            sqlstate: None,
            detail: None,
            hint: None,
            position: None,
        }
    }
}

impl From<PgCoreError> for PgExecutionError {
    fn from(error: PgCoreError) -> Self {
        if let PgCoreError::Postgres(postgres_error) = &error {
            if let Some(db_error) = postgres_error.as_db_error() {
                return Self {
                    message: db_error.message().to_string(),
                    sqlstate: Some(db_error.code().code().to_string()),
                    detail: db_error.detail().map(str::to_string),
                    hint: db_error.hint().map(str::to_string),
                    position: db_error.position().map(|position| match position {
                        tokio_postgres::error::ErrorPosition::Original(position)
                        | tokio_postgres::error::ErrorPosition::Internal { position, .. } => {
                            *position
                        }
                    }),
                };
            }
        }

        Self::from_message(error.classified_message())
    }
}

impl std::fmt::Display for PgExecutionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.sqlstate.as_deref() {
            Some(sqlstate) => write!(formatter, "{} (SQLSTATE {sqlstate})", self.message),
            None => formatter.write_str(&self.message),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgConnectionFailure {
    pub category: PgErrorCategory,
    pub message: String,
}

fn classify_sqlstate(sqlstate: &str) -> PgErrorCategory {
    if sqlstate == "57014" {
        PgErrorCategory::Cancellation
    } else if sqlstate.starts_with("28") {
        PgErrorCategory::Authentication
    } else if sqlstate.starts_with("08") {
        PgErrorCategory::NetworkConnectivity
    } else if sqlstate.starts_with("53") || sqlstate.starts_with("57") || sqlstate == "3D000" {
        PgErrorCategory::DatabaseUnavailable
    } else {
        PgErrorCategory::SqlExecution
    }
}

fn log_pg_failure(event: &str, scope: &str, error: &PgCoreError) {
    let sqlstate = match error {
        PgCoreError::Postgres(error) => error
            .as_db_error()
            .map(|db_error| db_error.code().code())
            .unwrap_or("none"),
        _ => "none",
    };
    eprintln!(
        "level=ERROR target=pgwatch::postgres event={event} scope={scope} category={} sqlstate={sqlstate}",
        error.category()
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgConnectionConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub dbname: String,
    pub user: String,
    pub ssl_mode: SslMode,
    pub read_only: bool,
    pub connect_timeout_secs: u64,
}

impl PgConnectionConfig {
    pub fn new(
        name: impl Into<String>,
        host: impl Into<String>,
        port: u16,
        dbname: impl Into<String>,
        user: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            port,
            dbname: dbname.into(),
            user: user.into(),
            ssl_mode: SslMode::Prefer,
            read_only: false,
            connect_timeout_secs: 10,
        }
    }

    pub fn display_target(&self) -> String {
        format!("{}@{}:{}/{}", self.user, self.host, self.port, self.dbname)
    }

    pub fn to_pg_config(&self, password: Option<&str>) -> Config {
        let mut cfg = Config::new();
        cfg.host(&self.host)
            .port(self.port)
            .dbname(&self.dbname)
            .user(&self.user)
            .connect_timeout(Duration::from_secs(self.connect_timeout_secs))
            .application_name("PgWatch")
            .ssl_mode(match self.ssl_mode {
                SslMode::Disable => PgSslMode::Disable,
                SslMode::Prefer => PgSslMode::Prefer,
                SslMode::Require => PgSslMode::Require,
            });
        if let Some(pw) = password {
            cfg.password(pw);
        }
        cfg
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationInfo {
    pub schema: String,
    pub name: String,
    pub kind: String,
    pub total_bytes: i64,
    pub estimated_rows: Option<i64>,
    pub stats_updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default_expr: Option<String>,
    pub is_primary_key: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintInfo {
    pub name: String,
    pub kind: String,
    pub definition: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexInfo {
    pub name: String,
    pub definition: String,
    pub is_unique: bool,
    pub is_primary: bool,
    pub columns: String,
    pub access_method: String,
    pub scans: i64,
    pub tuples_read: i64,
    pub tuples_fetched: i64,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExplainPlan {
    pub root: ExplainPlanNode,
    pub planning_time_ms: Option<f64>,
    pub execution_time_ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExplainPlanNode {
    pub node_type: String,
    pub relation_name: Option<String>,
    pub alias: Option<String>,
    pub join_type: Option<String>,
    pub estimated_rows: Option<f64>,
    pub actual_rows: Option<f64>,
    pub total_cost: Option<f64>,
    pub actual_total_time_ms: Option<f64>,
    pub actual_loops: Option<f64>,
    pub shared_hit_blocks: Option<i64>,
    pub shared_read_blocks: Option<i64>,
    pub children: Vec<ExplainPlanNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabasePerformanceOverview {
    pub database_size_bytes: i64,
    pub connections: i64,
    pub active_queries: i64,
    pub long_running_transactions: i64,
    pub user_tables: i64,
    pub estimated_table_rows: i64,
    pub sequential_table_scans: i64,
    pub index_table_scans: i64,
    pub user_indexes: i64,
    pub zero_scan_indexes: i64,
    pub stats_reset_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZeroScanIndexInfo {
    pub schema_name: String,
    pub table_name: String,
    pub index_name: String,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSessionInfo {
    pub pid: i32,
    pub database: String,
    pub user: String,
    pub state: Option<String>,
    pub wait_event_type: Option<String>,
    pub wait_event: Option<String>,
    pub query: Option<String>,
    pub duration_ms: Option<i64>,
    pub transaction_duration_ms: Option<i64>,
    pub blocked_by_pids: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextResultSet {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
    pub command_rows: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatementRisk {
    Safe,
    InvalidSql(String),
    NeedsConfirmation(String),
}

/// Long-lived PostgreSQL session handle shared by a workspace window/tab.
#[derive(Clone)]
pub struct PgSession {
    client: Arc<Mutex<Client>>,
    monitor_connection: Arc<Mutex<MonitorConnection>>,
    monitor_refresh_gate: Arc<MonitorRefreshGate>,
    cancel_token: CancelToken,
    explain_lock: Arc<Mutex<()>>,
    explain_cancel_token: Arc<Mutex<Option<CancelToken>>>,
    connection_events: watch::Receiver<Option<PgConnectionFailure>>,
    ssl_mode: SslMode,
    connection_config: PgConnectionConfig,
    password: Option<String>,
}

#[derive(Clone)]
pub struct PgSessionIdentity(Weak<Mutex<Client>>);

struct MonitorConnection {
    client: Option<Client>,
    events: Option<watch::Receiver<Option<PgConnectionFailure>>>,
}

#[derive(Default)]
struct MonitorRefreshGate {
    in_flight: AtomicBool,
}

#[must_use = "the guard must be held for the duration of a monitoring refresh"]
pub struct MonitorRefreshGuard {
    gate: Arc<MonitorRefreshGate>,
}

impl Drop for MonitorRefreshGuard {
    fn drop(&mut self) {
        self.gate.in_flight.store(false, Ordering::Release);
    }
}

impl MonitorRefreshGate {
    fn try_acquire(gate: &Arc<Self>) -> Option<MonitorRefreshGuard> {
        gate.in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .ok()
            .map(|_| MonitorRefreshGuard {
                gate: Arc::clone(gate),
            })
    }
}

impl PgSession {
    pub fn connect_blocking(
        cfg: &PgConnectionConfig,
        password: Option<&str>,
    ) -> Result<Self, String> {
        let cfg = cfg.clone();
        let pw = password.map(str::to_string);
        runtime()?.block_on(Self::connect_async(cfg, pw))
    }

    pub fn connect_and_fetch_schemas_blocking_cancellable(
        cfg: &PgConnectionConfig,
        password: Option<&str>,
        mut cancellation: watch::Receiver<bool>,
    ) -> Result<(Self, Vec<String>), String> {
        let cfg = cfg.clone();
        let password = password.map(str::to_string);
        runtime()?.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_for_cancellation(&mut cancellation) => {
                    Err("cancellation: Connection attempt cancelled".to_string())
                }
                result = async {
                    let session = Self::connect_async(cfg, password).await?;
                    let client = Arc::clone(&session.client);
                    let guard = client.lock().await;
                    let schemas = list_schemas(&guard)
                        .await
                        .map_err(|error| error.classified_message())?;
                    Ok((session, schemas))
                } => result,
            }
        })
    }

    async fn connect_async(
        cfg: PgConnectionConfig,
        password: Option<String>,
    ) -> Result<Self, String> {
        let (client, connection_events) =
            connect_postgres_with_events(&cfg, password.as_deref(), "primary")
                .await
                .map_err(|error| error.classified_message())?;
        let mut monitor_cfg = cfg.clone();
        monitor_cfg.read_only = true;
        let monitor_connection =
            match connect_postgres_with_events(&monitor_cfg, password.as_deref(), "monitoring")
                .await
            {
                Ok((client, events)) => MonitorConnection {
                    client: Some(client),
                    events: Some(events),
                },
                Err(_) => MonitorConnection {
                    client: None,
                    events: None,
                },
            };
        let cancel_token = client.cancel_token();
        Ok(Self {
            client: Arc::new(Mutex::new(client)),
            monitor_connection: Arc::new(Mutex::new(monitor_connection)),
            monitor_refresh_gate: Arc::new(MonitorRefreshGate::default()),
            cancel_token,
            explain_lock: Arc::new(Mutex::new(())),
            explain_cancel_token: Arc::new(Mutex::new(None)),
            connection_events,
            ssl_mode: cfg.ssl_mode,
            connection_config: cfg,
            password,
        })
    }

    pub fn fetch_schemas_blocking(&self) -> Result<Vec<String>, String> {
        let client = Arc::clone(&self.client);
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            list_schemas(&guard)
                .await
                .map_err(|error| error.classified_message())
        })
    }

    pub fn connection_events(&self) -> watch::Receiver<Option<PgConnectionFailure>> {
        self.connection_events.clone()
    }

    pub fn is_same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.client, &other.client)
    }

    pub fn identity(&self) -> PgSessionIdentity {
        PgSessionIdentity(Arc::downgrade(&self.client))
    }

    pub fn is_same_session_identity(&self, identity: &PgSessionIdentity) -> bool {
        Weak::ptr_eq(&Arc::downgrade(&self.client), &identity.0)
    }

    pub fn try_begin_monitor_refresh(&self) -> Option<MonitorRefreshGuard> {
        MonitorRefreshGate::try_acquire(&self.monitor_refresh_gate)
    }

    pub fn fetch_relations_blocking(&self, schema: &str) -> Result<Vec<RelationInfo>, String> {
        let client = Arc::clone(&self.client);
        let schema = schema.to_string();
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            list_relations(&guard, &schema)
                .await
                .map_err(|error| error.classified_message())
        })
    }

    pub fn fetch_all_relations_blocking(&self) -> Result<Vec<RelationInfo>, String> {
        let client = Arc::clone(&self.client);
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            list_all_relations(&guard)
                .await
                .map_err(|error| error.classified_message())
        })
    }

    pub fn fetch_all_columns_blocking(&self) -> Result<Vec<(String, String, String)>, String> {
        let client = Arc::clone(&self.client);
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            list_all_columns(&guard)
                .await
                .map_err(|error| error.classified_message())
        })
    }

    pub fn fetch_relation_inspector_blocking(
        &self,
        schema: &str,
        relation: &str,
    ) -> Result<
        (
            Vec<ColumnInfo>,
            Vec<ConstraintInfo>,
            Vec<IndexInfo>,
            Result<TextResultSet, String>,
        ),
        String,
    > {
        let client = Arc::clone(&self.client);
        let schema = schema.to_string();
        let relation = relation.to_string();
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            let cols = list_columns(&guard, &schema, &relation)
                .await
                .map_err(|error| error.classified_message())?;
            let constraints = list_constraints(&guard, &schema, &relation)
                .await
                .map_err(|error| error.classified_message())?;
            let idxs = list_indexes(&guard, &schema, &relation)
                .await
                .map_err(|error| error.classified_message())?;

            let quoted = format!(
                "SELECT * FROM {} LIMIT {}",
                qualified_relation_identifier(&schema, &relation),
                INSPECTOR_PREVIEW_LIMIT + 1
            );
            let preview = execute_simple_text_query(&guard, &quoted, INSPECTOR_PREVIEW_LIMIT)
                .await
                .map_err(|error| error.classified_message());

            Ok((cols, constraints, idxs, preview))
        })
    }

    pub fn count_relation_rows_blocking(
        &self,
        schema: &str,
        relation: &str,
    ) -> Result<i64, String> {
        let client = Arc::clone(&self.client);
        let schema = schema.to_string();
        let relation = relation.to_string();
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            let sql = format!(
                "SELECT COUNT(*) FROM {}",
                qualified_relation_identifier(&schema, &relation)
            );
            let row = guard
                .query_one(&sql, &[])
                .await
                .map_err(|error| PgCoreError::Postgres(error).classified_message())?;
            Ok(row.get(0))
        })
    }

    pub fn database_performance_overview_blocking(
        &self,
    ) -> Result<DatabasePerformanceOverview, String> {
        let guard = self
            .try_begin_monitor_refresh()
            .ok_or_else(|| "A monitoring refresh is already in progress.".to_string())?;
        if !Arc::ptr_eq(&self.monitor_refresh_gate, &guard.gate) {
            return Err("The monitoring refresh guard belongs to a different session.".into());
        }
        let monitor_connection = Arc::clone(&self.monitor_connection);
        let mut cfg = self.connection_config.clone();
        cfg.read_only = true;
        let password = self.password.clone();
        runtime()?.block_on(async move {
            let mut monitor = monitor_connection.lock().await;
            let connection_failed = monitor
                .events
                .as_ref()
                .is_some_and(|events| events.has_changed().unwrap_or(true));
            if monitor.client.is_none() || connection_failed {
                monitor.client.take();
                monitor.events.take();
                let (client, events) =
                    connect_postgres_with_events(&cfg, password.as_deref(), "monitoring")
                        .await
                        .map_err(|error| {
                            format!(
                                "{}: monitoring-only: connection unavailable: {error}",
                                error.category()
                            )
                        })?;
                monitor.client = Some(client);
                monitor.events = Some(events);
            }

            let client = monitor
                .client
                .as_ref()
                .expect("monitor client is connected");
            let row = client
                .query_one(
                    "SELECT
                        pg_database_size(current_database())::bigint,
                        (SELECT count(*)::bigint
                         FROM pg_stat_activity
                         WHERE datname = current_database()),
                        (SELECT count(*)::bigint
                         FROM pg_stat_activity
                         WHERE datname = current_database() AND state = 'active'),
                        (SELECT count(*)::bigint
                         FROM pg_stat_activity
                         WHERE datname = current_database()
                           AND xact_start < statement_timestamp() - interval '5 minutes'),
                        (SELECT count(*)::bigint FROM pg_stat_user_tables),
                        (SELECT COALESCE(sum(GREATEST(c.reltuples, 0)::numeric), 0)::bigint
                         FROM pg_class c
                         JOIN pg_namespace n ON n.oid = c.relnamespace
                         WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
                           AND n.nspname NOT LIKE 'pg_toast%'
                           AND c.relkind IN ('r', 'm', 'p')),
                        (SELECT COALESCE(sum(seq_scan), 0)::bigint
                         FROM pg_stat_user_tables),
                        (SELECT COALESCE(sum(idx_scan), 0)::bigint
                         FROM pg_stat_user_tables),
                        (SELECT count(*)::bigint FROM pg_stat_user_indexes),
                        (SELECT count(*)::bigint
                         FROM pg_stat_user_indexes WHERE idx_scan = 0),
                        (SELECT stats_reset::text
                         FROM pg_stat_database
                         WHERE datname = current_database())",
                    &[],
                )
                .await
                .map_err(|error| {
                    let error = PgCoreError::Postgres(error);
                    format!(
                        "{}: monitoring-only: performance query failed: {error}",
                        error.category()
                    )
                })?;
            Ok(DatabasePerformanceOverview {
                database_size_bytes: row.get(0),
                connections: row.get(1),
                active_queries: row.get(2),
                long_running_transactions: row.get(3),
                user_tables: row.get(4),
                estimated_table_rows: row.get(5),
                sequential_table_scans: row.get(6),
                index_table_scans: row.get(7),
                user_indexes: row.get(8),
                zero_scan_indexes: row.get(9),
                stats_reset_at: row.get(10),
            })
        })
    }

    pub fn list_zero_scan_indexes_blocking(&self) -> Result<Vec<ZeroScanIndexInfo>, String> {
        let monitor_connection = Arc::clone(&self.monitor_connection);
        let mut cfg = self.connection_config.clone();
        cfg.read_only = true;
        let password = self.password.clone();
        runtime()?.block_on(async move {
            let mut monitor = monitor_connection.lock().await;
            let connection_failed = monitor
                .events
                .as_ref()
                .is_some_and(|events| events.has_changed().unwrap_or(true));
            if monitor.client.is_none() || connection_failed {
                monitor.client.take();
                monitor.events.take();
                let (client, events) =
                    connect_postgres_with_events(&cfg, password.as_deref(), "monitoring")
                        .await
                        .map_err(|error| {
                            format!(
                                "{}: monitoring-only: connection unavailable: {error}",
                                error.category()
                            )
                        })?;
                monitor.client = Some(client);
                monitor.events = Some(events);
            }

            let client = monitor
                .client
                .as_ref()
                .expect("monitor client is connected");
            let rows = client
                .query(
                    "SELECT
                        schemaname,
                        relname,
                        indexrelname,
                        pg_relation_size(indexrelid)::bigint
                     FROM pg_stat_user_indexes
                     WHERE idx_scan = 0
                     ORDER BY pg_relation_size(indexrelid) DESC, schemaname, indexrelname",
                    &[],
                )
                .await
                .map_err(|error| {
                    let error = PgCoreError::Postgres(error);
                    format!(
                        "{}: monitoring-only: zero-scan indexes query failed: {error}",
                        error.category()
                    )
                })?;
            Ok(rows
                .into_iter()
                .map(|row| ZeroScanIndexInfo {
                    schema_name: row.get(0),
                    table_name: row.get(1),
                    index_name: row.get(2),
                    size_bytes: row.get(3),
                })
                .collect())
        })
    }

    pub fn cancel_backend_blocking(&self, pid: i32) -> Result<bool, String> {
        let client = Arc::clone(&self.client);
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            let row = guard
                .query_one("SELECT pg_cancel_backend($1)", &[&pid])
                .await
                .map_err(|error| PgCoreError::Postgres(error).classified_message())?;
            Ok(row.get(0))
        })
    }

    pub fn terminate_backend_blocking(&self, pid: i32) -> Result<bool, String> {
        let client = Arc::clone(&self.client);
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            let row = guard
                .query_one("SELECT pg_terminate_backend($1)", &[&pid])
                .await
                .map_err(|error| PgCoreError::Postgres(error).classified_message())?;
            Ok(row.get(0))
        })
    }

    pub fn execute_text_query_blocking(&self, sql: &str) -> Result<TextResultSet, String> {
        self.execute_text_query_with_limit_blocking(sql, GRID_MAX_ROWS)
    }

    pub fn execute_text_query_with_limit_blocking(
        &self,
        sql: &str,
        max_rows: usize,
    ) -> Result<TextResultSet, String> {
        self.execute_text_query_with_limit_detailed_blocking(sql, max_rows)
            .map_err(|error| error.to_string())
    }

    pub fn execute_text_query_with_limit_detailed_blocking(
        &self,
        sql: &str,
        max_rows: usize,
    ) -> Result<TextResultSet, PgExecutionError> {
        let client = Arc::clone(&self.client);
        let sql = sql.to_string();
        let max_rows = max_rows.clamp(1, GRID_MAX_ROWS);
        runtime()
            .map_err(PgExecutionError::from_message)?
            .block_on(async move {
                let guard = client.lock().await;
                execute_simple_text_query(&guard, &sql, max_rows)
                    .await
                    .map_err(PgExecutionError::from)
            })
    }

    /// Runs EXPLAIN on a separate connection so it cannot change the user's transaction.
    pub fn run_explain_analyze_blocking(&self, sql: &str) -> Result<ExplainPlan, String> {
        self.run_explain_analyze_detailed_blocking(sql)
            .map_err(|error| error.to_string())
    }

    pub fn run_explain_analyze_detailed_blocking(
        &self,
        sql: &str,
    ) -> Result<ExplainPlan, PgExecutionError> {
        let cfg = self.connection_config.clone();
        let password = self.password.clone();
        let explain_lock = Arc::clone(&self.explain_lock);
        let explain_cancel_token = Arc::clone(&self.explain_cancel_token);
        let sql = sql.to_string();
        runtime()
            .map_err(PgExecutionError::from_message)?
            .block_on(async move {
                let _guard = explain_lock.lock().await;
                let client = connect_postgres(&cfg, password.as_deref())
                    .await
                    .map_err(PgExecutionError::from)?;
                *explain_cancel_token.lock().await = Some(client.cancel_token());

                let result = run_explain_analyze(&client, &sql)
                    .await
                    .map_err(PgExecutionError::from);
                *explain_cancel_token.lock().await = None;
                result
            })
    }

    pub fn fetch_active_sessions_blocking(&self) -> Result<Vec<ActiveSessionInfo>, String> {
        let guard = self
            .try_begin_monitor_refresh()
            .ok_or_else(|| "A monitoring refresh is already in progress.".to_string())?;
        self.fetch_active_sessions_with_guard_blocking(guard)
    }

    pub fn fetch_active_sessions_with_guard_blocking(
        &self,
        guard: MonitorRefreshGuard,
    ) -> Result<Vec<ActiveSessionInfo>, String> {
        if !Arc::ptr_eq(&self.monitor_refresh_gate, &guard.gate) {
            return Err("The monitoring refresh guard belongs to a different session.".into());
        }
        let monitor_connection = Arc::clone(&self.monitor_connection);
        let mut cfg = self.connection_config.clone();
        cfg.read_only = true;
        let password = self.password.clone();
        runtime()?.block_on(async move {
            let mut monitor = monitor_connection.lock().await;
            let connection_failed = monitor
                .events
                .as_ref()
                .is_some_and(|events| events.has_changed().unwrap_or(true));
            if monitor.client.is_none() || connection_failed {
                monitor.client.take();
                monitor.events.take();
                match connect_postgres_with_events(&cfg, password.as_deref(), "monitoring").await {
                    Ok((client, events)) => {
                        monitor.client = Some(client);
                        monitor.events = Some(events);
                    }
                    Err(err) => {
                        let error = format!(
                            "{}: monitoring-only: connection unavailable: {}",
                            err.category(),
                            err
                        );
                        return Err(error);
                    }
                }
            }

            let result = {
                let client = monitor
                    .client
                    .as_ref()
                    .expect("monitor client is connected");
                list_active_sessions(client).await
            };
            match result {
                Ok(sessions) => Ok(sessions),
                Err(err) => {
                    let connection_failed = matches!(
                        &err,
                        PgCoreError::Postgres(postgres_error) if postgres_error.is_closed()
                    ) || monitor
                        .events
                        .as_ref()
                        .is_some_and(|events| events.has_changed().unwrap_or(true));
                    if !connection_failed {
                        return Err(format!(
                            "{}: monitoring-only: query failed: {err}",
                            err.category()
                        ));
                    }

                    monitor.client.take();
                    monitor.events.take();
                    let (client, events) =
                        connect_postgres_with_events(&cfg, password.as_deref(), "monitoring")
                            .await
                            .map_err(|connect_error| {
                                format!(
                                    "{}: monitoring-only: connection unavailable: {connect_error}",
                                    connect_error.category()
                                )
                            })?;
                    monitor.client = Some(client);
                    monitor.events = Some(events);
                    let client = monitor
                        .client
                        .as_ref()
                        .expect("monitor client is connected");
                    list_active_sessions(client).await.map_err(|query_error| {
                        format!(
                            "{}: monitoring-only: query failed: {query_error}",
                            query_error.category()
                        )
                    })
                }
            }
        })
    }

    pub fn cancel_query_blocking(&self) -> Result<(), String> {
        let primary_cancel_token = self.cancel_token.clone();
        let explain_cancel_token = Arc::clone(&self.explain_cancel_token);
        let ssl_mode = self.ssl_mode;
        runtime()?.block_on(async move {
            let token = explain_cancel_token
                .lock()
                .await
                .clone()
                .unwrap_or(primary_cancel_token);
            match ssl_mode {
                SslMode::Disable => token.cancel_query(NoTls).await.map_err(|error| {
                    format!(
                        "cancellation failed: {}",
                        PgCoreError::Postgres(error).classified_message()
                    )
                }),
                SslMode::Prefer | SslMode::Require => {
                    let connector =
                        TlsConnector::new().map_err(|error| format!("TLS/certificate: {error}"))?;
                    let tls = MakeTlsConnector::new(connector);
                    token.cancel_query(tls).await.map_err(|error| {
                        format!(
                            "cancellation failed: {}",
                            PgCoreError::Postgres(error).classified_message()
                        )
                    })
                }
            }
        })
    }
}

/// Tests connectivity on a short-lived connection using the shared Tokio runtime
/// and returns visible schema names on success.
async fn wait_for_cancellation(cancellation: &mut watch::Receiver<bool>) {
    loop {
        if *cancellation.borrow() {
            return;
        }
        if cancellation.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

pub fn test_connection_blocking(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
) -> Result<Vec<String>, String> {
    let session = PgSession::connect_blocking(cfg, password)?;
    session.fetch_schemas_blocking()
}

/// Connects to PostgreSQL using `tokio-postgres` with TLS according to `cfg.ssl_mode`
/// and applies session read-only mode if enabled.
pub async fn connect_postgres(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
) -> Result<Client, PgCoreError> {
    let (client, _connection_events) =
        connect_postgres_with_events(cfg, password, "standalone").await?;
    Ok(client)
}

async fn connect_postgres_with_events(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
    scope: &'static str,
) -> Result<(Client, watch::Receiver<Option<PgConnectionFailure>>), PgCoreError> {
    let pg_cfg = cfg.to_pg_config(password);
    let (event_sender, event_receiver) = watch::channel(None);

    let client = match cfg.ssl_mode {
        SslMode::Disable => {
            let (client, connection) = pg_cfg.connect(NoTls).await.map_err(|error| {
                let error = PgCoreError::Postgres(error);
                log_pg_failure("connection_attempt_failed", scope, &error);
                error
            })?;
            tokio::spawn(async move {
                if let Err(err) = connection.await {
                    let error = PgCoreError::Postgres(err);
                    log_pg_failure("connection_task_ended", scope, &error);
                    let _ = event_sender.send(Some(PgConnectionFailure {
                        category: error.category(),
                        message: error.classified_message(),
                    }));
                }
            });
            client
        }
        SslMode::Prefer | SslMode::Require => {
            let connector = TlsConnector::new().map_err(|error| {
                let error = PgCoreError::Tls(error.to_string());
                log_pg_failure("tls_initialization_failed", scope, &error);
                error
            })?;
            let tls = MakeTlsConnector::new(connector);
            let (client, connection) = pg_cfg.connect(tls).await.map_err(|error| {
                let error = PgCoreError::Postgres(error);
                log_pg_failure("connection_attempt_failed", scope, &error);
                error
            })?;
            tokio::spawn(async move {
                if let Err(err) = connection.await {
                    let error = PgCoreError::Postgres(err);
                    log_pg_failure("connection_task_ended", scope, &error);
                    let _ = event_sender.send(Some(PgConnectionFailure {
                        category: error.category(),
                        message: error.classified_message(),
                    }));
                }
            });
            client
        }
    };

    if cfg.read_only {
        client
            .batch_execute("SET default_transaction_read_only = on;")
            .await
            .map_err(|error| {
                let error = PgCoreError::Postgres(error);
                log_pg_failure("read_only_setup_failed", scope, &error);
                error
            })?;
    }

    Ok((client, event_receiver))
}

/// Executes SQL using PostgreSQL's simple query text protocol so all PostgreSQL
/// types (`uuid`, `numeric`, `timestamptz`, `jsonb`, arrays, etc.) render as text
/// and `None` strictly represents SQL `NULL`.
pub async fn execute_simple_text_query(
    client: &Client,
    sql: &str,
    max_rows: usize,
) -> Result<TextResultSet, PgCoreError> {
    if sql.trim().is_empty() {
        return Err(PgCoreError::EmptyQuery);
    }

    let mut columns: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut truncated = false;
    let mut command_rows = None;

    let stream = client.simple_query_raw(sql).await?;
    tokio::pin!(stream);
    while let Some(message) = stream.try_next().await? {
        match message {
            SimpleQueryMessage::RowDescription(description) => {
                columns = description
                    .iter()
                    .map(|column| column.name().to_string())
                    .collect();
            }
            SimpleQueryMessage::Row(row) => {
                if rows.len() >= max_rows {
                    truncated = true;
                    continue;
                }
                let values = (0..row.len())
                    .map(|idx| row.get(idx).map(str::to_string))
                    .collect();
                rows.push(values);
            }
            SimpleQueryMessage::CommandComplete(count) => command_rows = Some(count),
            _ => {}
        }
    }

    Ok(TextResultSet {
        columns,
        rows,
        truncated,
        command_rows,
    })
}

fn parse_explain_node(value: &serde_json::Value) -> Result<ExplainPlanNode, PgCoreError> {
    let node_type = value
        .get("Node Type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| PgCoreError::SqlParse("EXPLAIN plan is missing Node Type".into()))?
        .to_string();
    let children = value
        .get("Plans")
        .and_then(serde_json::Value::as_array)
        .map(|plans| plans.iter().map(parse_explain_node).collect())
        .transpose()?
        .unwrap_or_default();

    Ok(ExplainPlanNode {
        node_type,
        relation_name: value
            .get("Relation Name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        alias: value
            .get("Alias")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        join_type: value
            .get("Join Type")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        estimated_rows: value.get("Plan Rows").and_then(serde_json::Value::as_f64),
        actual_rows: value.get("Actual Rows").and_then(serde_json::Value::as_f64),
        total_cost: value.get("Total Cost").and_then(serde_json::Value::as_f64),
        actual_total_time_ms: value
            .get("Actual Total Time")
            .and_then(serde_json::Value::as_f64),
        actual_loops: value
            .get("Actual Loops")
            .and_then(serde_json::Value::as_f64),
        shared_hit_blocks: value
            .get("Shared Hit Blocks")
            .and_then(serde_json::Value::as_i64),
        shared_read_blocks: value
            .get("Shared Read Blocks")
            .and_then(serde_json::Value::as_i64),
        children,
    })
}

pub fn parse_explain_plan(json: &str) -> Result<ExplainPlan, PgCoreError> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|error| PgCoreError::SqlParse(error.to_string()))?;
    let root = value
        .as_array()
        .and_then(|plans| plans.first())
        .ok_or_else(|| PgCoreError::SqlParse("EXPLAIN plan JSON is empty".into()))?;
    let plan = root
        .get("Plan")
        .ok_or_else(|| PgCoreError::SqlParse("EXPLAIN plan JSON is missing Plan".into()))?;

    Ok(ExplainPlan {
        root: parse_explain_node(plan)?,
        planning_time_ms: root
            .get("Planning Time")
            .and_then(serde_json::Value::as_f64),
        execution_time_ms: root
            .get("Execution Time")
            .and_then(serde_json::Value::as_f64),
    })
}

/// Runs `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` in a read-only transaction.
pub async fn run_explain_analyze(client: &Client, sql: &str) -> Result<ExplainPlan, PgCoreError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(PgCoreError::EmptyQuery);
    }

    client.batch_execute("BEGIN READ ONLY").await?;
    let explain_sql = format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {trimmed}");
    let res = client.simple_query(&explain_sql).await;
    let _ = client.batch_execute("ROLLBACK").await;

    let messages = res?;
    let mut json = None;
    for msg in messages {
        if let SimpleQueryMessage::Row(row) = msg {
            if let Some(line) = row.get(0) {
                json = Some(line.to_string());
            }
        }
    }

    parse_explain_plan(
        &json.ok_or_else(|| PgCoreError::SqlParse("EXPLAIN returned no plan data".into()))?,
    )
}

fn qualified_relation_identifier(schema: &str, relation: &str) -> String {
    format!(
        "\"{}\".\"{}\"",
        schema.replace('"', "\"\""),
        relation.replace('"', "\"\"")
    )
}

pub async fn list_schemas(client: &Client) -> Result<Vec<String>, PgCoreError> {
    let rows = client
        .query(
            "SELECT nspname
             FROM pg_namespace
             WHERE nspname NOT IN ('pg_toast', 'information_schema')
               AND nspname NOT LIKE 'pg_temp_%'
               AND nspname NOT LIKE 'pg_toast_temp_%'
             ORDER BY nspname",
            &[],
        )
        .await?;

    Ok(rows.into_iter().map(|r| r.get::<_, String>(0)).collect())
}

pub async fn list_relations(
    client: &Client,
    schema: &str,
) -> Result<Vec<RelationInfo>, PgCoreError> {
    list_relations_in_schema(client, Some(schema)).await
}

pub async fn list_all_relations(client: &Client) -> Result<Vec<RelationInfo>, PgCoreError> {
    list_relations_in_schema(client, None).await
}

async fn list_relations_in_schema(
    client: &Client,
    schema: Option<&str>,
) -> Result<Vec<RelationInfo>, PgCoreError> {
    let rows = client
        .query(
            "SELECT
                n.nspname,
                c.relname,
                CASE c.relkind
                    WHEN 'r' THEN 'table'
                    WHEN 'p' THEN 'partitioned_table'
                    WHEN 'v' THEN 'view'
                    WHEN 'm' THEN 'materialized_view'
                    ELSE c.relkind::text
                END AS kind,
                CASE WHEN c.relkind IN ('r', 'p', 'm')
                    THEN pg_total_relation_size(c.oid)::bigint
                    ELSE 0::bigint
                END AS total_bytes,
                CASE WHEN c.relkind IN ('r', 'm')
                    THEN NULLIF(c.reltuples, -1)::bigint
                    ELSE NULL
                END AS estimated_rows,
                GREATEST(s.last_analyze, s.last_autoanalyze)::text AS stats_updated_at
             FROM pg_class c
             JOIN pg_namespace n ON n.oid = c.relnamespace
             LEFT JOIN pg_stat_all_tables s ON s.relid = c.oid
             WHERE ($1::text IS NULL OR n.nspname = $1)
               AND n.nspname NOT IN ('pg_toast', 'information_schema')
               AND n.nspname NOT LIKE 'pg_temp_%'
               AND n.nspname NOT LIKE 'pg_toast_temp_%'
               AND c.relkind IN ('r', 'p', 'v', 'm')
             ORDER BY n.nspname, c.relname",
            &[&schema],
        )
        .await?;

    Ok(rows
        .into_iter()
        .map(|r| RelationInfo {
            schema: r.get(0),
            name: r.get(1),
            kind: r.get(2),
            total_bytes: r.get(3),
            estimated_rows: r.get(4),
            stats_updated_at: r.get(5),
        })
        .collect())
}

pub async fn list_columns(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<Vec<ColumnInfo>, PgCoreError> {
    let rows = client
        .query(
            "SELECT
                a.attname,
                pg_catalog.format_type(a.atttypid, a.atttypmod),
                NOT a.attnotnull AS nullable,
                pg_get_expr(ad.adbin, ad.adrelid) AS default_expr,
                COALESCE(i.indisprimary, false) AS is_primary_key
             FROM pg_attribute a
             JOIN pg_class c ON c.oid = a.attrelid
             JOIN pg_namespace n ON n.oid = c.relnamespace
             LEFT JOIN pg_attrdef ad ON ad.adrelid = c.oid AND ad.adnum = a.attnum
             LEFT JOIN pg_index i ON i.indrelid = c.oid
                AND i.indisprimary
                AND a.attnum = ANY(i.indkey)
             WHERE n.nspname = $1
               AND c.relname = $2
               AND a.attnum > 0
               AND NOT a.attisdropped
             ORDER BY a.attnum",
            &[&schema, &table],
        )
        .await?;

    Ok(rows
        .into_iter()
        .map(|r| ColumnInfo {
            name: r.get(0),
            data_type: r.get(1),
            nullable: r.get(2),
            default_expr: r.get(3),
            is_primary_key: r.get(4),
        })
        .collect())
}

pub async fn list_all_columns(
    client: &Client,
) -> Result<Vec<(String, String, String)>, PgCoreError> {
    let rows = client
        .query(
            "SELECT
                n.nspname,
                c.relname,
                a.attname
             FROM pg_attribute a
             JOIN pg_class c ON c.oid = a.attrelid
             JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname NOT IN ('pg_catalog', 'pg_toast', 'information_schema')
               AND n.nspname NOT LIKE 'pg_temp_%'
               AND n.nspname NOT LIKE 'pg_toast_temp_%'
               AND c.relkind IN ('r', 'p', 'v', 'm')
               AND a.attnum > 0
               AND NOT a.attisdropped
             ORDER BY n.nspname, c.relname, a.attnum",
            &[],
        )
        .await?;

    Ok(rows
        .into_iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect())
}

pub async fn list_constraints(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<Vec<ConstraintInfo>, PgCoreError> {
    let rows = client
        .query(
            "SELECT
                con.conname,
                CASE con.contype
                    WHEN 'p' THEN 'PRIMARY KEY'
                    WHEN 'f' THEN 'FOREIGN KEY'
                    WHEN 'u' THEN 'UNIQUE'
                    WHEN 'c' THEN 'CHECK'
                END AS kind,
                pg_get_constraintdef(con.oid, true)
             FROM pg_constraint con
             JOIN pg_class c ON c.oid = con.conrelid
             JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1
               AND c.relname = $2
               AND con.contype IN ('p', 'f', 'u', 'c')
             ORDER BY con.conname",
            &[&schema, &table],
        )
        .await?;

    Ok(rows
        .into_iter()
        .map(|r| ConstraintInfo {
            name: r.get(0),
            kind: r.get(1),
            definition: r.get(2),
        })
        .collect())
}

pub async fn list_indexes(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<Vec<IndexInfo>, PgCoreError> {
    let rows = client
        .query(
            "SELECT
                ic.relname,
                pg_get_indexdef(i.indexrelid),
                i.indisunique,
                i.indisprimary,
                array_to_string(
                    ARRAY(
                        SELECT pg_get_indexdef(i.indexrelid, position, true)
                        FROM generate_series(1, i.indnatts::int) AS position
                    ),
                    ', '
                ) AS indexed_columns,
                am.amname,
                COALESCE(s.idx_scan, 0)::bigint,
                COALESCE(s.idx_tup_read, 0)::bigint,
                COALESCE(s.idx_tup_fetch, 0)::bigint,
                pg_relation_size(i.indexrelid)::bigint
             FROM pg_index i
             JOIN pg_class tc ON tc.oid = i.indrelid
             JOIN pg_namespace n ON n.oid = tc.relnamespace
             JOIN pg_class ic ON ic.oid = i.indexrelid
             JOIN pg_am am ON am.oid = ic.relam
             LEFT JOIN pg_stat_user_indexes s ON s.indexrelid = i.indexrelid
             WHERE n.nspname = $1
               AND tc.relname = $2
             ORDER BY ic.relname",
            &[&schema, &table],
        )
        .await?;

    Ok(rows
        .into_iter()
        .map(|r| IndexInfo {
            name: r.get(0),
            definition: r.get(1),
            is_unique: r.get(2),
            is_primary: r.get(3),
            columns: r.get(4),
            access_method: r.get(5),
            scans: r.get(6),
            tuples_read: r.get(7),
            tuples_fetched: r.get(8),
            size_bytes: r.get(9),
        })
        .collect())
}

pub async fn list_active_sessions(client: &Client) -> Result<Vec<ActiveSessionInfo>, PgCoreError> {
    let rows = client
        .query(
            "SELECT
                pid,
                datname::text,
                usename::text,
                state::text,
                wait_event_type::text,
                wait_event::text,
                query,
                CASE
                    WHEN state = 'active' AND query_start IS NOT NULL
                    THEN (EXTRACT(EPOCH FROM (statement_timestamp() - query_start)) * 1000)::bigint
                    ELSE NULL
                END,
                CASE
                    WHEN xact_start IS NOT NULL
                    THEN (EXTRACT(EPOCH FROM (statement_timestamp() - xact_start)) * 1000)::bigint
                    ELSE NULL
                END,
                COALESCE(pg_blocking_pids(pid), '{}'::int[])
             FROM pg_stat_activity
             WHERE datname = current_database()
               AND pid <> pg_backend_pid()
             ORDER BY pid",
            &[],
        )
        .await?;

    Ok(rows
        .into_iter()
        .map(|r| ActiveSessionInfo {
            pid: r.get(0),
            database: r.get::<_, Option<String>>(1).unwrap_or_else(|| "—".into()),
            user: r.get::<_, Option<String>>(2).unwrap_or_else(|| "—".into()),
            state: r.get(3),
            wait_event_type: r.get(4),
            wait_event: r.get(5),
            query: r.get(6),
            duration_ms: r.get(7),
            transaction_duration_ms: r.get(8),
            blocked_by_pids: r.get(9),
        })
        .collect())
}

/// Splits a SQL script at semicolons outside PostgreSQL strings and comments.
/// Returned statements are slices of the original input, so tokenization never
/// rewrites quoted text or dollar-quoted function bodies.
pub fn split_sql_statements(sql: &str) -> Result<Vec<String>, PgCoreError> {
    let dialect = PostgreSqlDialect {};
    Tokenizer::new(&dialect, sql)
        .tokenize()
        .map_err(|e| PgCoreError::SqlParse(e.to_string()))?;

    #[derive(Clone)]
    enum State {
        Normal,
        SingleQuoted { backslash_escapes: bool },
        DoubleQuoted,
        LineComment,
        BlockComment(usize),
        DollarQuoted(Vec<u8>),
    }

    fn dollar_delimiter(sql: &str, start: usize) -> Option<usize> {
        let previous_is_identifier = sql[..start]
            .chars()
            .next_back()
            .is_some_and(|ch| ch == '_' || ch == '$' || ch.is_alphanumeric());
        if previous_is_identifier {
            return None;
        }

        let bytes = sql.as_bytes();
        let end = bytes[start + 1..].iter().position(|byte| *byte == b'$')? + start + 1;
        let tag = std::str::from_utf8(&bytes[start + 1..end]).ok()?;
        if !tag.is_empty()
            && (!tag
                .chars()
                .next()
                .is_some_and(|ch| ch == '_' || ch.is_alphabetic())
                || !tag.chars().all(|ch| ch == '_' || ch.is_alphanumeric()))
        {
            return None;
        }
        Some(end + 1)
    }

    let mut statements = Vec::new();
    let mut state = State::Normal;
    let mut start = 0;
    let mut i = 0;
    let bytes = sql.as_bytes();
    while i < bytes.len() {
        match &mut state {
            State::Normal => match bytes[i] {
                b';' => {
                    let statement = sql[start..i].trim();
                    if !statement.is_empty() {
                        statements.push(statement.to_string());
                    }
                    start = i + 1;
                    i += 1;
                }
                b'-' if bytes.get(i + 1) == Some(&b'-') => {
                    state = State::LineComment;
                    i += 2;
                }
                b'/' if bytes.get(i + 1) == Some(&b'*') => {
                    state = State::BlockComment(1);
                    i += 2;
                }
                b'\'' => {
                    let escape_prefix = i > 0
                        && matches!(bytes[i - 1], b'e' | b'E')
                        && (i < 2
                            || !sql[..i - 2]
                                .chars()
                                .next_back()
                                .is_some_and(|ch| ch == '_' || ch == '$' || ch.is_alphanumeric()));
                    state = State::SingleQuoted {
                        backslash_escapes: escape_prefix,
                    };
                    i += 1;
                }
                b'"' => {
                    state = State::DoubleQuoted;
                    i += 1;
                }
                b'$' => {
                    if let Some(end) = dollar_delimiter(sql, i) {
                        state = State::DollarQuoted(bytes[i..end].to_vec());
                        i = end;
                    } else {
                        i += 1;
                    }
                }
                _ => i += 1,
            },
            State::SingleQuoted { backslash_escapes } => {
                if *backslash_escapes && bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    state = State::Normal;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            State::DoubleQuoted => {
                if bytes[i] == b'"' && bytes.get(i + 1) == Some(&b'"') {
                    i += 2;
                } else if bytes[i] == b'"' {
                    state = State::Normal;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            State::LineComment => {
                if matches!(bytes[i], b'\n' | b'\r') {
                    state = State::Normal;
                }
                i += 1;
            }
            State::BlockComment(depth) => {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    *depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    *depth -= 1;
                    i += 2;
                    if *depth == 0 {
                        state = State::Normal;
                    }
                } else {
                    i += 1;
                }
            }
            State::DollarQuoted(delimiter) => {
                if bytes[i..].starts_with(delimiter) {
                    i += delimiter.len();
                    state = State::Normal;
                } else {
                    i += 1;
                }
            }
        }
    }

    let trailing = sql[start..].trim();
    if !trailing.is_empty() {
        statements.push(trailing.to_string());
    }

    Ok(statements)
}

/// Classifies a single SQL statement to flag destructive operations before execution.
/// Rejects parse errors, except data-modifying CTEs unsupported by sqlparser,
/// which are conservatively treated as destructive and require confirmation.
pub fn classify_statement_risk(sql: &str) -> StatementRisk {
    let dialect = PostgreSqlDialect {};
    match Parser::parse_sql(&dialect, sql) {
        Ok(_) => {}
        Err(err) => {
            // sqlparser does not accept PostgreSQL's data-modifying CTE syntax.
            // Keep those statements executable only behind the same explicit
            // confirmation used for ordinary UPDATE and DELETE statements.
            if let Ok(tokens) = Tokenizer::new(&dialect, sql).tokenize() {
                let has_word = |target: &str| {
                    tokens.iter().any(|token| match token {
                        Token::Word(word) => {
                            word.quote_style.is_none() && word.value.eq_ignore_ascii_case(target)
                        }
                        _ => false,
                    })
                };
                if has_word("WITH") && has_word("DELETE") {
                    return StatementRisk::NeedsConfirmation(
                        "DELETE in a data-modifying CTE changes rows; review the full statement"
                            .into(),
                    );
                }
                if has_word("WITH") && has_word("UPDATE") {
                    return StatementRisk::NeedsConfirmation(
                        "UPDATE in a data-modifying CTE changes rows; review the full statement"
                            .into(),
                    );
                }
            }
            return StatementRisk::InvalidSql(format!("SQL could not be parsed: {err}"));
        }
    }

    // Inspect unquoted SQL words as well as the parsed statement. The parser's
    // top-level AST does not expose data-changing CTEs and ALTER TABLE subforms
    // through the same variants as direct DELETE/DROP statements.
    let tokens = match Tokenizer::new(&dialect, sql).tokenize() {
        Ok(tokens) => tokens,
        Err(err) => {
            return StatementRisk::InvalidSql(format!("SQL could not be tokenized: {err}"));
        }
    };
    let has_word = |target: &str| {
        tokens.iter().any(|token| match token {
            Token::Word(word) => {
                word.quote_style.is_none() && word.value.eq_ignore_ascii_case(target)
            }
            _ => false,
        })
    };

    if has_word("DROP") {
        return StatementRisk::NeedsConfirmation(
            "DROP can permanently remove a database object or column".into(),
        );
    }
    if has_word("TRUNCATE") {
        return StatementRisk::NeedsConfirmation(
            "TRUNCATE will remove all rows from the target table".into(),
        );
    }
    if has_word("DELETE") {
        return StatementRisk::NeedsConfirmation(
            "DELETE modifies existing rows; review the target and conditions".into(),
        );
    }
    if has_word("UPDATE") {
        return StatementRisk::NeedsConfirmation(
            "UPDATE modifies existing rows; review the target and conditions".into(),
        );
    }

    StatementRisk::Safe
}

/// Redacts quoted `PASSWORD` literals (e.g. in `CREATE ROLE` / `ALTER USER`)
/// before storing SQL in query history.
pub fn redact_sensitive_sql(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let lower = sql.to_ascii_lowercase();
    let lbytes = lower.as_bytes();
    let kw = b"password";

    let mut out = String::with_capacity(sql.len());
    let mut i = 0;

    while i < bytes.len() {
        if i + kw.len() <= lbytes.len() && &lbytes[i..i + kw.len()] == kw {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
            let mut j = i + kw.len();
            let next_ok = j < bytes.len() && bytes[j].is_ascii_whitespace();
            if prev_ok && next_ok {
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'\'' {
                    // Copy `PASSWORD` + whitespace verbatim, then redact the single-quoted literal.
                    out.push_str(&sql[i..j]);
                    out.push_str("'***'");
                    j += 1;
                    while j < bytes.len() {
                        if bytes[j] == b'\'' {
                            if j + 1 < bytes.len() && bytes[j + 1] == b'\'' {
                                j += 2;
                                continue;
                            }
                            j += 1;
                            break;
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }
                if j < bytes.len() && bytes[j] == b'$' {
                    let tag_end = bytes[j + 1..]
                        .iter()
                        .position(|byte| *byte == b'$')
                        .map(|offset| j + 1 + offset);
                    if let Some(tag_end) = tag_end {
                        let tag = &sql[j..=tag_end];
                        if tag[1..tag.len() - 1]
                            .chars()
                            .all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
                        {
                            out.push_str(&sql[i..j]);
                            out.push_str(tag);
                            out.push_str("***");
                            out.push_str(tag);
                            let body_start = tag_end + 1;
                            if let Some(relative_end) = sql[body_start..].find(tag) {
                                i = body_start + relative_end + tag.len();
                            } else {
                                i = bytes.len();
                            }
                            continue;
                        }
                    }
                }
            }
        }
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

pub fn pretty_json_if_valid(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    serde_json::to_string_pretty(&val).ok()
}

fn cell_to_json_value(cell: &Option<String>) -> serde_json::Value {
    match cell {
        None => serde_json::Value::Null,
        Some(s) => {
            let trimmed = s.trim();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
            {
                serde_json::from_str(trimmed)
                    .unwrap_or_else(|_| serde_json::Value::String(s.clone()))
            } else {
                serde_json::Value::String(s.clone())
            }
        }
    }
}

pub fn row_to_json(columns: &[String], row: &[Option<String>]) -> String {
    let mut map = serde_json::Map::new();
    for (idx, col) in columns.iter().enumerate() {
        let cell = row.get(idx).cloned().unwrap_or(None);
        map.insert(col.clone(), cell_to_json_value(&cell));
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(map)).unwrap_or_else(|_| "{}".into())
}

pub fn grid_to_json(grid: &TextResultSet) -> String {
    let arr: Vec<serde_json::Value> = grid
        .rows
        .iter()
        .map(|row| {
            let mut map = serde_json::Map::new();
            for (idx, col) in grid.columns.iter().enumerate() {
                let cell = row.get(idx).cloned().unwrap_or(None);
                map.insert(col.clone(), cell_to_json_value(&cell));
            }
            serde_json::Value::Object(map)
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::Value::Array(arr)).unwrap_or_else(|_| "[]".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn splits_statements_and_preserves_dollar_quotes() {
        let sql = r#"
            SELECT 1;
            CREATE FUNCTION add_one(x int) RETURNS int AS $$
            BEGIN
                RETURN x + 1;
            END;
            $$ LANGUAGE plpgsql;
            SELECT 2
        "#;
        let parts = split_sql_statements(sql).unwrap();
        assert_eq!(parts.len(), 3);
        assert!(parts[1].contains("RETURN x + 1;"));
        assert_eq!(parts[2], "SELECT 2");
    }

    #[test]
    fn relation_identifiers_are_quoted_as_single_postgres_identifiers() {
        assert_eq!(
            qualified_relation_identifier("odd\"schema", "table.name"),
            "\"odd\"\"schema\".\"table.name\""
        );
    }

    #[test]
    fn parses_nested_explain_json_with_estimated_and_actual_metrics() {
        let json = r#"[{
            "Planning Time": 0.41,
            "Execution Time": 2.73,
            "Plan": {
                "Node Type": "Hash Join",
                "Join Type": "Inner",
                "Plan Rows": 12,
                "Actual Rows": 10,
                "Total Cost": 25.0,
                "Actual Total Time": 2.1,
                "Actual Loops": 1,
                "Plans": [{
                    "Node Type": "Seq Scan",
                    "Relation Name": "orders",
                    "Alias": "o",
                    "Plan Rows": 40,
                    "Actual Rows": 32,
                    "Total Cost": 8.0,
                    "Actual Total Time": 0.7,
                    "Actual Loops": 1,
                    "Shared Hit Blocks": 4,
                    "Shared Read Blocks": 1
                }]
            }
        }]"#;

        let plan = parse_explain_plan(json).unwrap();
        assert_eq!(plan.planning_time_ms, Some(0.41));
        assert_eq!(plan.execution_time_ms, Some(2.73));
        assert_eq!(plan.root.node_type, "Hash Join");
        assert_eq!(plan.root.join_type.as_deref(), Some("Inner"));
        assert_eq!(plan.root.estimated_rows, Some(12.0));
        assert_eq!(plan.root.actual_rows, Some(10.0));
        assert_eq!(
            plan.root.children[0].relation_name.as_deref(),
            Some("orders")
        );
        assert_eq!(plan.root.children[0].shared_read_blocks, Some(1));
    }

    #[test]
    fn rejects_invalid_explain_json_shapes() {
        assert!(parse_explain_plan("not json").is_err());
        assert!(parse_explain_plan("[]").is_err());
        assert!(parse_explain_plan(r#"[{"Plan":{"Plan Rows":1}}]"#).is_err());
    }

    #[test]
    fn cancelled_connection_attempt_does_not_start_a_connection() {
        let config = PgConnectionConfig::new("test", "127.0.0.1", 1, "postgres", "postgres");
        let (sender, receiver) = watch::channel(true);

        let result =
            PgSession::connect_and_fetch_schemas_blocking_cancellable(&config, None, receiver);

        assert!(matches!(
            result,
            Err(error) if error == "cancellation: Connection attempt cancelled"
        ));
        drop(sender);
    }

    #[test]
    fn cancellation_interrupts_a_connection_waiting_for_server_handshake() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (accepted_sender, accepted_receiver) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            accepted_sender.send(()).unwrap();
            let mut buffer = [0; 512];
            while stream.read(&mut buffer).unwrap_or(0) > 0 {}
        });

        let mut config = PgConnectionConfig::new("test", "127.0.0.1", port, "postgres", "postgres");
        config.ssl_mode = SslMode::Disable;
        config.connect_timeout_secs = 30;
        let (cancel_sender, cancel_receiver) = watch::channel(false);
        let (result_sender, result_receiver) = std::sync::mpsc::channel();
        let attempt = thread::spawn(move || {
            let result = PgSession::connect_and_fetch_schemas_blocking_cancellable(
                &config,
                None,
                cancel_receiver,
            );
            result_sender
                .send(result.map(|(_, schemas)| schemas))
                .unwrap();
        });

        accepted_receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        cancel_sender.send(true).unwrap();
        let result = result_receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("cancelled connection should not wait for the connection timeout");

        assert!(matches!(
            result,
            Err(error) if error == "cancellation: Connection attempt cancelled"
        ));
        attempt.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn flags_destructive_and_unparseable_statements_closed() {
        assert_eq!(
            classify_statement_risk("SELECT * FROM users WHERE id = 1;"),
            StatementRisk::Safe
        );
        assert!(matches!(
            classify_statement_risk("DELETE FROM users;"),
            StatementRisk::NeedsConfirmation(_)
        ));
        assert!(matches!(
            classify_statement_risk("DROP TABLE audit_log;"),
            StatementRisk::NeedsConfirmation(_)
        ));
        assert!(matches!(
            classify_statement_risk("UPDATE users SET active = false;"),
            StatementRisk::NeedsConfirmation(_)
        ));
        assert!(matches!(
            classify_statement_risk("-- sneaky comment\nNOT VALID SQL DELETE FROM users"),
            StatementRisk::InvalidSql(_)
        ));
        assert!(matches!(
            classify_statement_risk("UPDATE users SET active = false WHERE id = 1;"),
            StatementRisk::NeedsConfirmation(_)
        ));
        assert!(matches!(
            classify_statement_risk(
                "WITH removed AS (DELETE FROM users WHERE id = 1 RETURNING id) SELECT * FROM removed;"
            ),
            StatementRisk::NeedsConfirmation(_)
        ));
        assert!(matches!(
            classify_statement_risk("ALTER TABLE users DROP COLUMN secret;"),
            StatementRisk::NeedsConfirmation(_)
        ));
        assert!(matches!(
            classify_statement_risk("EXPLAIN ANALYZE DELETE FROM users WHERE id = 1;"),
            StatementRisk::NeedsConfirmation(_)
        ));
    }

    #[test]
    fn monitor_refresh_guard_rejects_overlap_and_releases_on_drop() {
        let gate = Arc::new(MonitorRefreshGate::default());
        let first = MonitorRefreshGate::try_acquire(&gate).unwrap();
        assert!(MonitorRefreshGate::try_acquire(&gate).is_none());

        drop(first);
        assert!(MonitorRefreshGate::try_acquire(&gate).is_some());
    }

    #[test]
    fn monitor_refresh_guard_is_exclusive_under_concurrent_attempts() {
        const WORKERS: usize = 8;
        let gate = Arc::new(MonitorRefreshGate::default());
        let start = Arc::new(Barrier::new(WORKERS + 1));
        let finish = Arc::new(Barrier::new(WORKERS + 1));
        let successes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let workers = (0..WORKERS)
            .map(|_| {
                let gate = Arc::clone(&gate);
                let start = Arc::clone(&start);
                let finish = Arc::clone(&finish);
                let successes = Arc::clone(&successes);
                thread::spawn(move || {
                    start.wait();
                    let guard = MonitorRefreshGate::try_acquire(&gate);
                    if guard.is_some() {
                        successes.fetch_add(1, Ordering::Relaxed);
                    }
                    finish.wait();
                    drop(guard);
                })
            })
            .collect::<Vec<_>>();

        start.wait();
        finish.wait();
        for worker in workers {
            worker.join().unwrap();
        }

        assert_eq!(successes.load(Ordering::Relaxed), 1);
        assert!(MonitorRefreshGate::try_acquire(&gate).is_some());
    }

    #[test]
    fn classifies_postgres_errors_by_sqlstate() {
        assert_eq!(
            classify_sqlstate("08006"),
            PgErrorCategory::NetworkConnectivity
        );
        assert_eq!(classify_sqlstate("28P01"), PgErrorCategory::Authentication);
        assert_eq!(
            classify_sqlstate("3D000"),
            PgErrorCategory::DatabaseUnavailable
        );
        assert_eq!(
            classify_sqlstate("53300"),
            PgErrorCategory::DatabaseUnavailable
        );
        assert_eq!(
            classify_sqlstate("57P03"),
            PgErrorCategory::DatabaseUnavailable
        );
        assert_eq!(classify_sqlstate("57014"), PgErrorCategory::Cancellation);
        assert_eq!(classify_sqlstate("42601"), PgErrorCategory::SqlExecution);
        assert_eq!(
            PgCoreError::Tls("certificate rejected".into()).category(),
            PgErrorCategory::TlsCertificate
        );
    }

    #[test]
    fn builds_pg_config_with_ssl_mode_and_no_password_in_target() {
        let mut cfg = PgConnectionConfig::new("Cloud", "db.example.com", 5432, "app_db", "admin");
        cfg.ssl_mode = SslMode::Require;
        assert_eq!(cfg.display_target(), "admin@db.example.com:5432/app_db");
        let pg_cfg = cfg.to_pg_config(Some("secret"));
        assert_eq!(pg_cfg.get_ports(), &[5432]);
        assert_eq!(pg_cfg.get_dbname(), Some("app_db"));
        assert_eq!(pg_cfg.get_ssl_mode(), PgSslMode::Require);
    }

    #[test]
    #[ignore = "requires PGWATCH_TEST_HOST and an accessible PostgreSQL server"]
    fn explain_preserves_an_open_primary_transaction() {
        let host = std::env::var("PGWATCH_TEST_HOST").expect("PGWATCH_TEST_HOST must be set");
        let port = std::env::var("PGWATCH_TEST_PORT")
            .ok()
            .and_then(|port| port.parse().ok())
            .unwrap_or(5432);
        let database = std::env::var("PGWATCH_TEST_DATABASE").unwrap_or_else(|_| "postgres".into());
        let user = std::env::var("PGWATCH_TEST_USER").unwrap_or_else(|_| "postgres".into());
        let password = std::env::var("PGWATCH_TEST_PASSWORD").ok();
        let cfg = PgConnectionConfig::new("PgWatch test", host, port, database, user);
        let session = PgSession::connect_blocking(&cfg, password.as_deref()).unwrap();

        session.run_explain_analyze_blocking("SELECT 1").unwrap();
        session
            .execute_text_query_blocking(
                "BEGIN; CREATE TEMP TABLE pgwatch_explain_transaction_test (id integer); \
                 INSERT INTO pgwatch_explain_transaction_test VALUES (1)",
            )
            .unwrap();
        session.run_explain_analyze_blocking("SELECT 1").unwrap();
        assert!(session.run_explain_analyze_blocking("SELECT FROM").is_err());

        let result = session
            .execute_text_query_blocking("SELECT count(*) FROM pgwatch_explain_transaction_test")
            .unwrap();
        assert_eq!(result.rows[0][0].as_deref(), Some("1"));
        session.execute_text_query_blocking("ROLLBACK").unwrap();
    }

    #[test]
    #[ignore = "requires PGWATCH_TEST_HOST and permission to terminate the test session"]
    fn reports_connection_task_termination() {
        let host = std::env::var("PGWATCH_TEST_HOST").expect("PGWATCH_TEST_HOST must be set");
        let port = std::env::var("PGWATCH_TEST_PORT")
            .ok()
            .and_then(|port| port.parse().ok())
            .unwrap_or(5432);
        let database = std::env::var("PGWATCH_TEST_DATABASE").unwrap_or_else(|_| "postgres".into());
        let user = std::env::var("PGWATCH_TEST_USER").unwrap_or_else(|_| "postgres".into());
        let password = std::env::var("PGWATCH_TEST_PASSWORD").ok();
        let cfg = PgConnectionConfig::new("PgWatch test", host, port, database, user);
        let session = PgSession::connect_blocking(&cfg, password.as_deref()).unwrap();
        let mut events = session.connection_events();

        let pid_result = session
            .execute_text_query_blocking("SELECT pg_backend_pid()")
            .unwrap();
        let pid = pid_result.rows[0][0]
            .as_deref()
            .expect("backend pid should not be NULL");
        let control = PgSession::connect_blocking(&cfg, password.as_deref()).unwrap();
        let termination = control
            .execute_text_query_blocking(&format!("SELECT pg_terminate_backend({pid})"))
            .unwrap();
        assert_eq!(termination.rows[0][0].as_deref(), Some("t"));

        let event = runtime().unwrap().block_on(async {
            tokio::time::timeout(Duration::from_secs(5), events.changed()).await
        });
        assert!(matches!(event, Ok(Ok(()))));
        let failure = events
            .borrow_and_update()
            .clone()
            .expect("connection task should report an error");
        assert!(!failure.message.is_empty());
    }

    #[test]
    #[ignore = "requires PGWATCH_TEST_HOST and permission to terminate the test session"]
    fn monitoring_connection_is_independent_and_reconnects_after_loss() {
        let host = std::env::var("PGWATCH_TEST_HOST").expect("PGWATCH_TEST_HOST must be set");
        let port = std::env::var("PGWATCH_TEST_PORT")
            .ok()
            .and_then(|port| port.parse().ok())
            .unwrap_or(5432);
        let database = std::env::var("PGWATCH_TEST_DATABASE").unwrap_or_else(|_| "postgres".into());
        let user = std::env::var("PGWATCH_TEST_USER").unwrap_or_else(|_| "postgres".into());
        let password = std::env::var("PGWATCH_TEST_PASSWORD").ok();
        let cfg = PgConnectionConfig::new("PgWatch test", host, port, database, user);
        let session = PgSession::connect_blocking(&cfg, password.as_deref()).unwrap();
        let control = PgSession::connect_blocking(&cfg, password.as_deref()).unwrap();
        assert!(session.is_same_session(&session.clone()));
        assert!(!session.is_same_session(&control));

        let query_session = session.clone();
        let (query_started, query_started_rx) = std::sync::mpsc::channel();
        let query = thread::spawn(move || {
            query_started.send(()).unwrap();
            query_session.execute_text_query_blocking("SELECT pg_sleep(3)")
        });
        query_started_rx.recv().unwrap();
        thread::sleep(Duration::from_millis(100));
        let refresh_started = std::time::Instant::now();
        assert!(session.fetch_active_sessions_blocking().is_ok());
        let refresh_elapsed = refresh_started.elapsed();
        query.join().unwrap().unwrap();
        assert!(
            refresh_elapsed < Duration::from_secs(2),
            "monitor refresh waited for the primary query ({refresh_elapsed:?})"
        );

        let get_monitor_pid = |session: &PgSession| {
            let monitor_connection = Arc::clone(&session.monitor_connection);
            runtime().unwrap().block_on(async move {
                let monitor = monitor_connection.lock().await;
                let client = monitor
                    .client
                    .as_ref()
                    .expect("monitor connection should be available");
                let row = client
                    .query_one(
                        "SELECT pg_backend_pid(), current_setting('default_transaction_read_only')",
                        &[],
                    )
                    .await
                    .unwrap();
                (row.get::<_, i32>(0), row.get::<_, String>(1))
            })
        };
        let primary_pid = session
            .execute_text_query_blocking("SELECT pg_backend_pid()")
            .unwrap()
            .rows[0][0]
            .as_deref()
            .unwrap()
            .parse::<i32>()
            .unwrap();
        let (monitor_pid, monitor_read_only) = get_monitor_pid(&session);
        assert_eq!(monitor_read_only, "on");
        assert_ne!(primary_pid, monitor_pid);
        assert!(session.fetch_active_sessions_blocking().is_ok());

        let termination = control
            .execute_text_query_blocking(&format!("SELECT pg_terminate_backend({monitor_pid})"))
            .unwrap();
        assert_eq!(termination.rows[0][0].as_deref(), Some("t"));

        let primary_after_monitor_loss = session
            .execute_text_query_blocking("SELECT pg_backend_pid()")
            .unwrap()
            .rows[0][0]
            .as_deref()
            .unwrap()
            .parse::<i32>()
            .unwrap();
        assert_eq!(primary_after_monitor_loss, primary_pid);

        assert!(session.fetch_active_sessions_blocking().is_ok());
        let (reconnected_monitor_pid, reconnected_read_only) = get_monitor_pid(&session);
        assert_ne!(reconnected_monitor_pid, monitor_pid);
        assert_eq!(reconnected_read_only, "on");
    }

    #[test]
    fn redacts_password_literals_for_history() {
        let sql = "ALTER USER app_user WITH PASSWORD 'super''secret';";
        assert_eq!(
            redact_sensitive_sql(sql),
            "ALTER USER app_user WITH PASSWORD '***';"
        );
        let safe = "SELECT password_hash FROM users;";
        assert_eq!(redact_sensitive_sql(safe), safe);
        assert_eq!(
            redact_sensitive_sql("ALTER ROLE app PASSWORD $$secret$$;"),
            "ALTER ROLE app PASSWORD $$***$$;"
        );
        assert_eq!(
            redact_sensitive_sql("ALTER ROLE app PASSWORD $cred$secret$cred$;"),
            "ALTER ROLE app PASSWORD $cred$***$cred$;"
        );
    }

    #[test]
    fn json_helpers_pretty_print_and_export_rows() {
        assert_eq!(
            pretty_json_if_valid(r#"{"a":1,"b":[2,3]}"#).as_deref(),
            Some("{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ]\n}")
        );
        assert!(pretty_json_if_valid("plain text").is_none());

        let grid = TextResultSet {
            columns: vec!["id".into(), "meta".into(), "note".into()],
            rows: vec![vec![Some("1".into()), Some(r#"{"ok":true}"#.into()), None]],
            command_rows: None,
            truncated: false,
        };
        let exported = grid_to_json(&grid);
        assert!(exported.contains("\"id\": \"1\""));
        assert!(exported.contains("\"ok\": true"));
        assert!(exported.contains("\"note\": null"));
    }
}
