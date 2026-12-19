/* format.rs
 *
 * Shared formatting, redaction, connection-state, and query-history helpers.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::time::Duration;

use gtk::glib;
use pgwatch_core::{redact_sensitive_sql, PgExecutionError};

pub(crate) enum ConnectError {
    SecureStorage(String),
    Database(String, Option<String>),
}

#[derive(Clone)]
pub(crate) struct QueryHistoryEntry {
    pub(crate) sql: String,
    pub(crate) timestamp: String,
    pub(crate) summary: String,
    pub(crate) duration: Option<String>,
    pub(crate) status: HistoryStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryStatus {
    Success,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectionUiState {
    Disconnected,
    Connecting,
    Connected,
    Switching,
    Failed,
}

pub(crate) fn connection_ui_state(connected: bool, connecting: bool, has_error: bool) -> ConnectionUiState {
    match (connected, connecting, has_error) {
        (true, true, _) => ConnectionUiState::Switching,
        (true, false, _) => ConnectionUiState::Connected,
        (false, true, _) => ConnectionUiState::Connecting,
        (false, false, true) => ConnectionUiState::Failed,
        (false, false, false) => ConnectionUiState::Disconnected,
    }
}

impl HistoryStatus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Success => "SUCCESS",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
        }
    }

    pub(crate) fn css_class(self) -> &'static str {
        match self {
            Self::Success => "pg-pill-success",
            Self::Failed => "pg-pill-error",
            Self::Cancelled => "pg-pill-warning",
        }
    }
}

pub(crate) fn current_local_timestamp() -> String {
    glib::DateTime::now_local()
        .and_then(|dt| dt.format("%Y-%m-%d %H:%M:%S"))
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "Unknown time".to_string())
}

pub(crate) fn format_duration(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1.0 {
        "< 1 ms".to_string()
    } else if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", d.as_secs_f64())
    }
}

pub(crate) fn sql_preview(sql: &str, max_chars: usize) -> String {
    let compact = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let preview = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

pub(crate) fn history_status_for_error(message: &str) -> HistoryStatus {
    let message = message.to_ascii_lowercase();
    if message.starts_with("cancellation:")
        || message.contains("canceling statement due to user request")
    {
        HistoryStatus::Cancelled
    } else {
        HistoryStatus::Failed
    }
}

pub(crate) fn history_entry_matches(
    entry: &QueryHistoryEntry,
    query: &str,
    status_filter: Option<HistoryStatus>,
) -> bool {
    (query.is_empty()
        || entry.sql.to_lowercase().contains(query)
        || entry.summary.to_lowercase().contains(query))
        && status_filter.map_or(true, |status| entry.status == status)
}

pub(crate) fn format_connection_error(message: &str, password: Option<&str>) -> String {
    let details = redact_known_secret(message, password);

    let guidance = if details.starts_with("authentication:") {
        "Authentication failed. Check the username, password, and server authentication rules."
    } else if details.starts_with("network/connectivity:") {
        "Could not reach PostgreSQL. Check the host, port, server availability, and network rules."
    } else if details.starts_with("TLS/certificate:") {
        "TLS setup or certificate validation failed. Check the server certificate and SSL/TLS mode."
    } else if details.starts_with("database unavailable:") {
        "The database is unavailable. Check the database name and server status."
    } else {
        "The connection could not be completed. Review the details below."
    };

    format!("{guidance}\n\nDetails: {details}")
}

pub(crate) fn redact_known_secret(message: &str, password: Option<&str>) -> String {
    let mut details = message.to_string();
    if let Some(password) = password.filter(|password| !password.is_empty()) {
        details = details.replace(password, "[redacted]");
    }
    redact_sensitive_sql(&details)
}

pub(crate) fn execution_error_details(error: &PgExecutionError, password: Option<&str>) -> String {
    let mut details = vec![redact_known_secret(&error.message, password)];
    if let Some(sqlstate) = &error.sqlstate {
        details.push(format!("SQLSTATE: {sqlstate}"));
    }
    if let Some(detail) = &error.detail {
        details.push(format!("Detail: {}", redact_known_secret(detail, password)));
    }
    if let Some(hint) = &error.hint {
        details.push(format!("Hint: {}", redact_known_secret(hint, password)));
    }
    if let Some(position) = error.position {
        details.push(format!("Position: character {position}"));
    }
    details.join("\n")
}


pub(crate) fn format_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".to_string();
    }
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx + 1 < UNITS.len() {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_history_preview_compacts_and_truncates_by_characters() {
        assert_eq!(sql_preview("  SELECT\n  'café'  ", 40), "SELECT 'café'");
        assert_eq!(sql_preview("SELECT 'café';", 10), "SELECT 'ca…");
    }

    #[test]
    fn query_history_distinguishes_cancellation_from_failure() {
        assert_eq!(
            history_status_for_error(
                "cancellation: PostgreSQL error: canceling statement due to user request"
            ),
            HistoryStatus::Cancelled
        );
        assert_eq!(
            history_status_for_error("authentication: password authentication failed"),
            HistoryStatus::Failed
        );
    }

    #[test]
    fn query_history_search_and_status_filters_are_combined() {
        let entry = QueryHistoryEntry {
            sql: "SELECT current_database()".into(),
            timestamp: "2026-01-01 10:00".into(),
            summary: "1 row, 1 column".into(),
            duration: Some("12 ms".into()),
            status: HistoryStatus::Success,
        };
        assert!(history_entry_matches(
            &entry,
            "current_database",
            Some(HistoryStatus::Success)
        ));
        assert!(!history_entry_matches(
            &entry,
            "current_database",
            Some(HistoryStatus::Failed)
        ));
        assert!(!history_entry_matches(
            &entry,
            "not found",
            Some(HistoryStatus::Success)
        ));
    }

    #[test]
    fn connection_error_guidance_redacts_the_entered_password() {
        let message = format_connection_error(
            "authentication: invalid password secret-value",
            Some("secret-value"),
        );
        assert!(message.contains("Authentication failed"));
        assert!(message.contains("[redacted]"));
        assert!(!message.contains("secret-value"));
    }

}
