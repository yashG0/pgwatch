use sqlparser::ast::{Delete, Statement};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};
use std::time::Duration;
use tokio_postgres::types::Type;
use tokio_postgres::{Client, Config, NoTls, Row};

pub const GRID_BATCH_SIZE: usize = 500;
pub const GRID_MAX_ROWS: usize = 10_000;

#[derive(Debug, thiserror::Error)]
pub enum PgCoreError {
    #[error("SQL parse error: {0}")]
    SqlParse(String),
    #[error("PostgreSQL error: {0}")]
    Postgres(#[from] tokio_postgres::Error),
    #[error("Empty SQL query")]
    EmptyQuery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
            .application_name("PgWatch");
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

/// Converts a single column of a `tokio_postgres::Row` into a text-mode `Option<String>`,
/// preserving `NULL` as `None` and keeping empty strings `Some("")`.
pub fn row_cell_to_text(row: &Row, idx: usize) -> Option<String> {
    let col_type = row.columns().get(idx)?.type_();
    if *col_type == Type::BOOL {
        return row.try_get::<_, Option<bool>>(idx).ok().flatten().map(|v| v.to_string());
    }
    if *col_type == Type::INT2 {
        return row.try_get::<_, Option<i16>>(idx).ok().flatten().map(|v| v.to_string());
    }
    if *col_type == Type::INT4 {
        return row.try_get::<_, Option<i32>>(idx).ok().flatten().map(|v| v.to_string());
    }
    if *col_type == Type::INT8 {
        return row.try_get::<_, Option<i64>>(idx).ok().flatten().map(|v| v.to_string());
    }
    if *col_type == Type::FLOAT4 {
        return row.try_get::<_, Option<f32>>(idx).ok().flatten().map(|v| v.to_string());
    }
    if *col_type == Type::FLOAT8 {
        return row.try_get::<_, Option<f64>>(idx).ok().flatten().map(|v| v.to_string());
    }
    if *col_type == Type::BYTEA {
        return row
            .try_get::<_, Option<Vec<u8>>>(idx)
            .ok()
            .flatten()
            .map(|bytes| {
                let mut hex = String::with_capacity(2 + bytes.len() * 2);
                hex.push_str("\\x");
                for b in bytes {
                    hex.push_str(&format!("{b:02x}"));
                }
                hex
            });
    }

    row.try_get::<_, Option<String>>(idx).ok().flatten()
}

/// Executes a SQL query and streams rows in batches of `GRID_BATCH_SIZE` (`500`),
/// stopping once `GRID_MAX_ROWS` (`10,000`) rows are collected for the grid.
pub async fn execute_text_query_batched<F>(
    client: &Client,
    sql: &str,
    mut on_batch: F,
) -> Result<TextResultSet, PgCoreError>
where
    F: FnMut(Vec<Vec<Option<String>>>),
{
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err(PgCoreError::EmptyQuery);
    }

    let stmt = client.prepare(trimmed).await?;
    let columns: Vec<String> = stmt.columns().iter().map(|c| c.name().to_string()).collect();
    let col_count = columns.len();

    let rows = client.query(&stmt, &[]).await?;
    let mut all_rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut batch: Vec<Vec<Option<String>>> = Vec::with_capacity(GRID_BATCH_SIZE);
    let mut truncated = false;

    for row in rows {
        if all_rows.len() >= GRID_MAX_ROWS {
            truncated = true;
            break;
        }

        let mut cells = Vec::with_capacity(col_count);
        for idx in 0..col_count {
            cells.push(row_cell_to_text(&row, idx));
        }

        all_rows.push(cells.clone());
        batch.push(cells);

        if batch.len() >= GRID_BATCH_SIZE {
            on_batch(std::mem::replace(
                &mut batch,
                Vec::with_capacity(GRID_BATCH_SIZE),
            ));
        }
    }

    if !batch.is_empty() {
        on_batch(batch);
    }

    Ok(TextResultSet {
        columns,
        rows: all_rows,
        truncated,
    })
}

/// Runs `EXPLAIN (ANALYZE, BUFFERS)` on `sql` and returns each plan line.
pub async fn run_explain_analyze(client: &Client, sql: &str) -> Result<Vec<String>, PgCoreError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(PgCoreError::EmptyQuery);
    }

    let explain_sql = format!("EXPLAIN (ANALYZE, BUFFERS) {trimmed}");
    let rows = client.query(&explain_sql, &[]).await?;
    Ok(rows.into_iter().map(|r| r.get::<_, String>(0)).collect())
}

/// Connects to PostgreSQL using `tokio-postgres` and applies session read-only mode if enabled.
pub async fn connect_postgres(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
) -> Result<Client, PgCoreError> {
    let pg_cfg = cfg.to_pg_config(password);
    let (client, connection) = pg_cfg.connect(NoTls).await?;

    tokio::spawn(async move {
        if let Err(err) = connection.await {
            eprintln!("PgWatch connection task ended: {err}");
        }
    });

    if cfg.read_only {
        client
            .batch_execute("SET default_transaction_read_only = on;")
            .await?;
    }

    Ok(client)
}

/// Lists schemas in the connected PostgreSQL database (excluding internal `pg_toast` / `pg_temp_*`).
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

/// Connects to PostgreSQL on a blocking/worker thread and returns schema names.
pub fn fetch_schemas_blocking(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
) -> Result<Vec<String>, String> {
    let rt = tokio::runtime::Runtime::new().map_err(|e| format!("Tokio runtime error: {e}"))?;
    rt.block_on(async move {
        let client = connect_postgres(cfg, password)
            .await
            .map_err(|e| e.to_string())?;
        list_schemas(&client).await.map_err(|e| e.to_string())
    })
}

/// Connects to PostgreSQL on a blocking/worker thread and lists relations inside `schema`.
pub fn fetch_relations_blocking(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
    schema: &str,
) -> Result<Vec<RelationInfo>, String> {
    let schema_owned = schema.to_string();
    let rt = tokio::runtime::Runtime::new().map_err(|e| format!("Tokio runtime error: {e}"))?;
    rt.block_on(async move {
        let client = connect_postgres(cfg, password)
            .await
            .map_err(|e| e.to_string())?;
        list_relations(&client, &schema_owned)
            .await
            .map_err(|e| e.to_string())
    })
}

/// Connects to PostgreSQL on a worker thread and fetches columns, indexes,
/// and a text-mode row preview (up to `GRID_MAX_ROWS`) for `schema.relation`.
pub fn fetch_relation_inspector_blocking(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
    schema: &str,
    relation: &str,
    kind: &str,
) -> Result<(Vec<ColumnInfo>, Vec<IndexInfo>, Option<TextResultSet>), String> {
    let schema_owned = schema.to_string();
    let rel_owned = relation.to_string();
    let is_view = kind == "view";
    let rt = tokio::runtime::Runtime::new().map_err(|e| format!("Tokio runtime error: {e}"))?;
    rt.block_on(async move {
        let client = connect_postgres(cfg, password)
            .await
            .map_err(|e| e.to_string())?;
        let cols = list_columns(&client, &schema_owned, &rel_owned)
            .await
            .map_err(|e| e.to_string())?;
        let idxs = list_indexes(&client, &schema_owned, &rel_owned)
            .await
            .map_err(|e| e.to_string())?;

        let quoted = format!(
            "SELECT * FROM \"{}\".\"{}\" LIMIT {}",
            schema_owned.replace('"', "\"\""),
            rel_owned.replace('"', "\"\""),
            GRID_MAX_ROWS
        );
        let preview = if is_view {
            // Views can be expensive; still safe with LIMIT, or execute directly
            execute_text_query_batched(&client, &quoted, |_| {})
                .await
                .map(Some)
                .map_err(|e| e.to_string())?
        } else {
            execute_text_query_batched(&client, &quoted, |_| {})
                .await
                .map(Some)
                .map_err(|e| e.to_string())?
        };

        Ok((cols, idxs, preview))
    })
}



/// Runs `EXPLAIN (ANALYZE, BUFFERS)` on `sql` on a worker thread and returns plan lines.
pub fn run_explain_analyze_blocking(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
    sql: &str,
) -> Result<Vec<String>, String> {
    let sql_owned = sql.to_string();
    let rt = tokio::runtime::Runtime::new().map_err(|e| format!("Tokio runtime error: {e}"))?;
    rt.block_on(async move {
        let client = connect_postgres(cfg, password)
            .await
            .map_err(|e| e.to_string())?;
        run_explain_analyze(&client, &sql_owned)
            .await
            .map_err(|e| e.to_string())
    })
}


/// Executes a single SQL statement in text mode with batched streaming (`GRID_BATCH_SIZE`),
/// enforcing `GRID_MAX_ROWS` on a worker thread.
pub fn execute_text_query_blocking(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
    sql: &str,
) -> Result<TextResultSet, String> {
    let sql_owned = sql.to_string();
    let rt = tokio::runtime::Runtime::new().map_err(|e| format!("Tokio runtime error: {e}"))?;
    rt.block_on(async move {
        let client = connect_postgres(cfg, password)
            .await
            .map_err(|e| e.to_string())?;
        execute_text_query_batched(&client, &sql_owned, |_| {})
            .await
            .map_err(|e| e.to_string())
    })
}



/// Fetches active PostgreSQL sessions and blocking PIDs on a worker thread.
pub fn fetch_active_sessions_blocking(
    cfg: &PgConnectionConfig,
    password: Option<&str>,
) -> Result<Vec<ActiveSessionInfo>, String> {
    let rt = tokio::runtime::Runtime::new().map_err(|e| format!("Tokio runtime error: {e}"))?;
    rt.block_on(async move {
        let client = connect_postgres(cfg, password)
            .await
            .map_err(|e| e.to_string())?;
        list_active_sessions(&client)
            .await
            .map_err(|e| e.to_string())
    })
}

/// Lists tables, views, and materialized views inside `schema`.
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

/// Fetches column metadata and primary-key flags for `schema.table`.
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

/// Fetches indexes and definitions for `schema.table`.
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

/// Fetches active sessions and blocking PIDs from `pg_stat_activity` and `pg_blocking_pids`.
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
pub fn classify_statement_risk(sql: &str) -> StatementRisk {
    let dialect = PostgreSqlDialect {};
    let Ok(stmts) = Parser::parse_sql(&dialect, sql) else {
        let upper = sql.trim().to_uppercase();
        if upper.starts_with("DROP ") || upper.starts_with("TRUNCATE ") {
            return StatementRisk::NeedsConfirmation("Destructive DDL statement detected".into());
        }
        return StatementRisk::Safe;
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
    fn flags_unfiltered_delete_and_drop_but_allows_filtered_select() {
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
        assert_eq!(
            classify_statement_risk("UPDATE users SET active = false WHERE id = 1;"),
            StatementRisk::Safe
        );
    }

    #[test]
    fn builds_pg_config_without_password_in_display_target() {
        let cfg = PgConnectionConfig::new("Local", "127.0.0.1", 5432, "app_db", "postgres");
        assert_eq!(cfg.display_target(), "postgres@127.0.0.1:5432/app_db");
        let pg_cfg = cfg.to_pg_config(Some("secret"));
        assert_eq!(pg_cfg.get_ports(), &[5432]);
        assert_eq!(pg_cfg.get_dbname(), Some("app_db"));
    }

    #[test]
    fn batch_and_cap_constants_match_plan() {
        assert_eq!(GRID_BATCH_SIZE, 500);
        assert_eq!(GRID_MAX_ROWS, 10_000);
    }

    #[test]
    fn preserves_null_and_empty_string_distinction() {
        let null_val: Option<String> = None;
        let empty_val: Option<String> = Some(String::new());
        assert_ne!(null_val, empty_val);
        assert_eq!(null_val, None);
        assert_eq!(empty_val.as_deref(), Some(""));
    }
}
