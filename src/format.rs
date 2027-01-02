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
    pub(crate) run_count: u32,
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

pub(crate) fn connection_ui_state(
    connected: bool,
    connecting: bool,
    has_error: bool,
) -> ConnectionUiState {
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

pub(crate) fn current_local_date_iso() -> String {
    glib::DateTime::now_local()
        .and_then(|dt| dt.format("%Y-%m-%d"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

pub(crate) fn yesterday_local_date_iso() -> String {
    glib::DateTime::now_local()
        .and_then(|dt| dt.add_days(-1))
        .and_then(|dt| dt.format("%Y-%m-%d"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

pub(crate) fn history_sql_key(sql: &str) -> String {
    let compact = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    compact.trim_end_matches(';').trim_end().to_string()
}

pub(crate) fn record_history_entry(
    entries: &mut Vec<QueryHistoryEntry>,
    mut new_entry: QueryHistoryEntry,
    max_items: usize,
) {
    let key = history_sql_key(&new_entry.sql);
    if !key.is_empty() {
        if let Some(pos) = entries
            .iter()
            .position(|existing| history_sql_key(&existing.sql) == key)
        {
            let existing = entries.remove(pos);
            new_entry.run_count = existing
                .run_count
                .saturating_add(new_entry.run_count.max(1));
        }
    }
    entries.insert(0, new_entry);
    if entries.len() > max_items {
        entries.truncate(max_items);
    }
}

pub(crate) fn history_date_and_time(timestamp: &str) -> (&str, &str) {
    match timestamp.split_once(' ') {
        Some((date, time)) => (date, time),
        None => ("", timestamp),
    }
}

pub(crate) fn format_date_dmy(date_iso: &str) -> String {
    let mut parts = date_iso.split('-');
    let (Some(year), Some(month), Some(day)) = (parts.next(), parts.next(), parts.next()) else {
        return date_iso.to_string();
    };
    let month_name = match month {
        "01" => "Jan",
        "02" => "Feb",
        "03" => "Mar",
        "04" => "Apr",
        "05" => "May",
        "06" => "Jun",
        "07" => "Jul",
        "08" => "Aug",
        "09" => "Sep",
        "10" => "Oct",
        "11" => "Nov",
        "12" => "Dec",
        _ => return date_iso.to_string(),
    };
    let day_num = day.trim_start_matches('0');
    let day_display = if day_num.is_empty() { day } else { day_num };
    format!("{day_display} {month_name} {year}")
}

pub(crate) fn format_history_date_heading(
    date_iso: &str,
    today_iso: &str,
    yesterday_iso: &str,
) -> String {
    if date_iso.is_empty() {
        return "Unknown date".to_string();
    }
    let dmy = format_date_dmy(date_iso);
    if !today_iso.is_empty() && date_iso == today_iso {
        format!("Today · {dmy}")
    } else if !yesterday_iso.is_empty() && date_iso == yesterday_iso {
        format!("Yesterday · {dmy}")
    } else {
        dmy
    }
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
    let (date_iso, _) = history_date_and_time(&entry.timestamp);
    let dmy = format_date_dmy(date_iso).to_lowercase();
    (query.is_empty()
        || entry.sql.to_lowercase().contains(query)
        || entry.summary.to_lowercase().contains(query)
        || entry.timestamp.to_lowercase().contains(query)
        || dmy.contains(query))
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
        details = replace_word_bounded(&details, password, "[redacted]");
    }
    redact_sensitive_sql(&details)
}

fn replace_word_bounded(input: &str, needle: &str, replacement: &str) -> String {
    let is_word_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;

    while let Some(rel_idx) = input[cursor..].find(needle) {
        let start = cursor + rel_idx;
        let end = start + needle.len();
        let prev_ok = input[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_word_char(c));
        let next_ok = input[end..].chars().next().is_none_or(|c| !is_word_char(c));

        out.push_str(&input[cursor..start]);
        if prev_ok && next_ok {
            out.push_str(replacement);
        } else {
            out.push_str(needle);
        }
        cursor = end;
    }
    out.push_str(&input[cursor..]);
    out
}

pub(crate) fn split_connection_error_message(message: &str) -> (&str, Option<&str>) {
    match message.split_once("\n\nDetails: ") {
        Some((guidance, details)) => (guidance.trim(), Some(details.trim())),
        None => (message.trim(), None),
    }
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
            run_count: 1,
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

        let db_err = format_connection_error(
            "database unavailable: database \"postgres1\" does not exist\nSQLSTATE: 3D000",
            Some("postgres"),
        );
        assert!(db_err.contains("\"postgres1\""));
        assert!(!db_err.contains("[redacted]1"));

        let (guidance, details) = split_connection_error_message(&db_err);
        assert!(guidance.contains("database is unavailable"));
        assert!(details.is_some_and(|d| d.contains("SQLSTATE: 3D000")));
    }

    #[test]
    fn repeated_queries_merge_with_count_and_latest_timestamp() {
        let mut entries = Vec::new();
        record_history_entry(
            &mut entries,
            QueryHistoryEntry {
                sql: "SELECT * FROM users;".into(),
                timestamp: "2026-12-19 10:00:00".into(),
                summary: "5 rows".into(),
                duration: Some("2 ms".into()),
                status: HistoryStatus::Success,
                run_count: 1,
            },
            50,
        );
        record_history_entry(
            &mut entries,
            QueryHistoryEntry {
                sql: "SELECT 1;".into(),
                timestamp: "2026-12-19 10:01:00".into(),
                summary: "1 row".into(),
                duration: Some("1 ms".into()),
                status: HistoryStatus::Success,
                run_count: 1,
            },
            50,
        );
        record_history_entry(
            &mut entries,
            QueryHistoryEntry {
                sql: "SELECT  *\nFROM users".into(),
                timestamp: "2026-12-19 10:05:12".into(),
                summary: "6 rows".into(),
                duration: Some("3 ms".into()),
                status: HistoryStatus::Success,
                run_count: 1,
            },
            50,
        );

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].run_count, 2);
        assert_eq!(entries[0].timestamp, "2026-12-19 10:05:12");
        assert_eq!(entries[0].summary, "6 rows");
        assert_eq!(entries[1].sql, "SELECT 1;");
    }

    #[test]
    fn formats_history_date_headings_as_day_month_year() {
        assert_eq!(
            format_history_date_heading("2026-12-19", "2026-12-19", "2026-12-18"),
            "Today · 19 Dec 2026"
        );
        assert_eq!(
            format_history_date_heading("2026-12-18", "2026-12-19", "2026-12-18"),
            "Yesterday · 18 Dec 2026"
        );
        assert_eq!(
            format_history_date_heading("2026-01-05", "2026-12-19", "2026-12-18"),
            "5 Jan 2026"
        );
    }
}
