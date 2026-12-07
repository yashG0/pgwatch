use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};

#[derive(Debug, thiserror::Error)]
pub enum PgCoreError {
    #[error("SQL parse error: {0}")]
    SqlParse(String),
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

    let _ = Parser::parse_sql(&dialect, sql);
    Ok(statements)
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
}
