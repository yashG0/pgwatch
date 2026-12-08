use std::sync::{Arc, OnceLock};
use std::time::Duration;

use native_tls::TlsConnector;
use postgres_native_tls::MakeTlsConnector;
use sqlparser::ast::{Delete, Statement};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};
use tokio::runtime::Runtime;
use tokio::sync::Mutex;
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
        .map_err(|e| format!("Failed to initialize Tokio runtime: {e}"))?;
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
pub struct IndexInfo {
    pub name: String,
    pub definition: String,
    pub is_unique: bool,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSessionInfo {
    pub pid: i32,
    pub user: String,
    pub state: Option<String>,
    pub wait_event_type: Option<String>,
    pub wait_event: Option<String>,
    pub query: Option<String>,
    pub blocked_by_pids: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextResultSet {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatementRisk {
    Safe,
    NeedsConfirmation(String),
}

/// Long-lived PostgreSQL session handle shared by a workspace window/tab.
#[derive(Clone)]
pub struct PgSession {
    client: Arc<Mutex<Client>>,
    cancel_token: CancelToken,
    explain_lock: Arc<Mutex<()>>,
    explain_cancel_token: Arc<Mutex<Option<CancelToken>>>,
    ssl_mode: SslMode,
    connection_config: PgConnectionConfig,
    password: Option<String>,
}

impl PgSession {
    pub fn connect_blocking(
        cfg: &PgConnectionConfig,
        password: Option<&str>,
    ) -> Result<Self, String> {
        let cfg = cfg.clone();
        let pw = password.map(str::to_string);
        runtime()?.block_on(async move {
            let client = connect_postgres(&cfg, pw.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            let cancel_token = client.cancel_token();
            Ok(Self {
                client: Arc::new(Mutex::new(client)),
                cancel_token,
                explain_lock: Arc::new(Mutex::new(())),
                explain_cancel_token: Arc::new(Mutex::new(None)),
                ssl_mode: cfg.ssl_mode,
                connection_config: cfg,
                password: pw,
            })
        })
    }

    pub fn fetch_schemas_blocking(&self) -> Result<Vec<String>, String> {
        let client = Arc::clone(&self.client);
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            list_schemas(&guard).await.map_err(|e| e.to_string())
        })
    }

    pub fn fetch_relations_blocking(&self, schema: &str) -> Result<Vec<RelationInfo>, String> {
        let client = Arc::clone(&self.client);
        let schema = schema.to_string();
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            list_relations(&guard, &schema)
                .await
                .map_err(|e| e.to_string())
        })
    }

    pub fn fetch_relation_inspector_blocking(
        &self,
        schema: &str,
        relation: &str,
    ) -> Result<(Vec<ColumnInfo>, Vec<IndexInfo>, Option<TextResultSet>), String> {
        let client = Arc::clone(&self.client);
        let schema = schema.to_string();
        let relation = relation.to_string();
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            let cols = list_columns(&guard, &schema, &relation)
                .await
                .map_err(|e| e.to_string())?;
            let idxs = list_indexes(&guard, &schema, &relation)
                .await
                .map_err(|e| e.to_string())?;

            let quoted = format!(
                "SELECT * FROM \"{}\".\"{}\" LIMIT {}",
                schema.replace('"', "\"\""),
                relation.replace('"', "\"\""),
                INSPECTOR_PREVIEW_LIMIT
            );
            let preview = execute_simple_text_query(&guard, &quoted, INSPECTOR_PREVIEW_LIMIT)
                .await
                .map(Some)
                .map_err(|e| e.to_string())?;

            Ok((cols, idxs, preview))
        })
    }

    pub fn execute_text_query_blocking(&self, sql: &str) -> Result<TextResultSet, String> {
        let client = Arc::clone(&self.client);
        let sql = sql.to_string();
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            execute_simple_text_query(&guard, &sql, GRID_MAX_ROWS)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Runs EXPLAIN on a separate connection so it cannot change the user's transaction.
    pub fn run_explain_analyze_blocking(&self, sql: &str) -> Result<Vec<String>, String> {
        let cfg = self.connection_config.clone();
        let password = self.password.clone();
        let explain_lock = Arc::clone(&self.explain_lock);
        let explain_cancel_token = Arc::clone(&self.explain_cancel_token);
        let sql = sql.to_string();
        runtime()?.block_on(async move {
            let _guard = explain_lock.lock().await;
            let client = connect_postgres(&cfg, password.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            *explain_cancel_token.lock().await = Some(client.cancel_token());

            let result = run_explain_analyze(&client, &sql)
                .await
                .map_err(|e| e.to_string());
            *explain_cancel_token.lock().await = None;
            result
        })
    }

    pub fn fetch_active_sessions_blocking(&self) -> Result<Vec<ActiveSessionInfo>, String> {
        let client = Arc::clone(&self.client);
        runtime()?.block_on(async move {
            let guard = client.lock().await;
            list_active_sessions(&guard)
                .await
                .map_err(|e| e.to_string())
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
                SslMode::Disable => token.cancel_query(NoTls).await.map_err(|e| e.to_string()),
                SslMode::Prefer | SslMode::Require => {
                    let connector = TlsConnector::new().map_err(|e| e.to_string())?;
                    let tls = MakeTlsConnector::new(connector);
                    token.cancel_query(tls).await.map_err(|e| e.to_string())
                }
            }
        })
    }
}

/// Tests connectivity on a short-lived connection using the shared Tokio runtime
/// and returns visible schema names on success.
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
    let pg_cfg = cfg.to_pg_config(password);

    let client = match cfg.ssl_mode {
        SslMode::Disable => {
            let (client, connection) = pg_cfg.connect(NoTls).await?;
            tokio::spawn(async move {
                if let Err(err) = connection.await {
                    eprintln!("PgWatch connection task ended: {err}");
                }
            });
            client
        }
        SslMode::Prefer | SslMode::Require => {
            let connector = TlsConnector::new().map_err(|e| PgCoreError::Tls(e.to_string()))?;
            let tls = MakeTlsConnector::new(connector);
            let (client, connection) = pg_cfg.connect(tls).await?;
            tokio::spawn(async move {
                if let Err(err) = connection.await {
                    eprintln!("PgWatch TLS connection task ended: {err}");
                }
            });
            client
        }
    };

    if cfg.read_only {
        client
            .batch_execute("SET default_transaction_read_only = on;")
            .await?;
    }

    Ok(client)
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

    let messages = client.simple_query(sql).await?;
    let mut columns: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut truncated = false;

    for msg in messages {
        if let SimpleQueryMessage::Row(row) = msg {
            if columns.is_empty() {
                columns = row.columns().iter().map(|c| c.name().to_string()).collect();
            }
            if rows.len() >= max_rows {
                truncated = true;
                continue;
            }
            let mut values = Vec::with_capacity(row.len());
            for idx in 0..row.len() {
                values.push(row.get(idx).map(str::to_string));
            }
            rows.push(values);
        }
    }

    Ok(TextResultSet {
        columns,
        rows,
        truncated,
    })
}

/// Runs `EXPLAIN (ANALYZE, BUFFERS)` inside a `BEGIN READ ONLY ... ROLLBACK`
/// transaction so any mutating DML fails loudly and never commits.
pub async fn run_explain_analyze(client: &Client, sql: &str) -> Result<Vec<String>, PgCoreError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(PgCoreError::EmptyQuery);
    }

    client.batch_execute("BEGIN READ ONLY").await?;
    let explain_sql = format!("EXPLAIN (ANALYZE, BUFFERS) {trimmed}");
    let res = client.simple_query(&explain_sql).await;
    let _ = client.batch_execute("ROLLBACK").await;

    let messages = res?;
    let mut lines = Vec::new();
    for msg in messages {
        if let SimpleQueryMessage::Row(row) = msg {
            if let Some(line) = row.get(0) {
                lines.push(line.to_string());
            }
        }
    }

    Ok(lines)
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
                END AS total_bytes
             FROM pg_class c
             JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = $1
               AND c.relkind IN ('r', 'p', 'v', 'm')
             ORDER BY c.relname",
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
                i.indisprimary
             FROM pg_index i
             JOIN pg_class tc ON tc.oid = i.indrelid
             JOIN pg_namespace n ON n.oid = tc.relnamespace
             JOIN pg_class ic ON ic.oid = i.indexrelid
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
        })
        .collect())
}

pub async fn list_active_sessions(client: &Client) -> Result<Vec<ActiveSessionInfo>, PgCoreError> {
    let rows = client
        .query(
            "SELECT
                pid,
                usename::text,
                state::text,
                wait_event_type::text,
                wait_event::text,
                query,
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
            user: r.get::<_, Option<String>>(1).unwrap_or_default(),
            state: r.get(2),
            wait_event_type: r.get(3),
            wait_event: r.get(4),
            query: r.get(5),
            blocked_by_pids: r.get(6),
        })
        .collect())
}

/// Splits a SQL script into individual statements using PostgreSQL dialect rules
/// (preserving `$$...$$` dollar-quoted blocks).
pub fn split_sql_statements(sql: &str) -> Result<Vec<String>, PgCoreError> {
    let dialect = PostgreSqlDialect {};
    let mut tokenizer = Tokenizer::new(&dialect, sql);
    let tokens = tokenizer
        .tokenize()
        .map_err(|e| PgCoreError::SqlParse(e.to_string()))?;

    let mut statements = Vec::new();
    let mut current = String::new();

    for token in tokens {
        match token {
            Token::SemiColon => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    statements.push(trimmed.to_string());
                }
                current.clear();
            }
            Token::DollarQuotedString(dq) => {
                let tag = dq.tag.as_deref().unwrap_or("");
                current.push_str(&format!("${tag}${}$${tag}$", dq.value));
            }
            other => {
                current.push_str(&other.to_string());
            }
        }
    }

    let trailing = current.trim();
    if !trailing.is_empty() {
        statements.push(trailing.to_string());
    }

    Ok(statements)
}

/// Classifies a single SQL statement to flag destructive operations before execution.
/// Fails CLOSED on parse errors so unparseable or comment-prefixed risky statements
/// always require explicit user confirmation.
pub fn classify_statement_risk(sql: &str) -> StatementRisk {
    let dialect = PostgreSqlDialect {};
    let stmts = match Parser::parse_sql(&dialect, sql) {
        Ok(stmts) => stmts,
        Err(err) => {
            return StatementRisk::NeedsConfirmation(format!(
                "SQL could not be parsed cleanly ({err}); confirm before executing"
            ));
        }
    };

    for stmt in stmts {
        match stmt {
            Statement::Drop { .. } => {
                return StatementRisk::NeedsConfirmation(
                    "DROP statement will permanently remove database objects".into(),
                );
            }
            Statement::Truncate { .. } => {
                return StatementRisk::NeedsConfirmation(
                    "TRUNCATE will remove all rows from the target table".into(),
                );
            }
            Statement::Delete(Delete { selection, .. }) if selection.is_none() => {
                return StatementRisk::NeedsConfirmation(
                    "DELETE without a WHERE clause affects all rows".into(),
                );
            }
            Statement::Update { selection, .. } if selection.is_none() => {
                return StatementRisk::NeedsConfirmation(
                    "UPDATE without a WHERE clause affects all rows".into(),
                );
            }
            _ => {}
        }
    }

    StatementRisk::Safe
}

/// Redacts `PASSWORD '...'` literals (e.g. in `CREATE ROLE` / `ALTER USER`)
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
            }
        }
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
            StatementRisk::NeedsConfirmation(_)
        ));
        assert_eq!(
            classify_statement_risk("UPDATE users SET active = false WHERE id = 1;"),
            StatementRisk::Safe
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
    fn redacts_password_literals_for_history() {
        let sql = "ALTER USER app_user WITH PASSWORD 'super''secret';";
        assert_eq!(
            redact_sensitive_sql(sql),
            "ALTER USER app_user WITH PASSWORD '***';"
        );
        let safe = "SELECT password_hash FROM users;";
        assert_eq!(redact_sensitive_sql(safe), safe);
    }
}
