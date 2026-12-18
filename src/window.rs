/* window.rs
 *
 * Copyright 2026 Yash Gaurkar
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use sourceview5::prelude::{BufferExt, ViewExt};
use pgwatch_core::{
    classify_statement_risk, grid_to_json, pretty_json_if_valid, redact_sensitive_sql,
    row_to_json, split_sql_statements, ActiveSessionInfo, ColumnInfo, ConstraintInfo,
    DatabasePerformanceOverview, ExplainPlan, ExplainPlanNode, IndexInfo, PgConnectionConfig,
    PgExecutionError, PgSession, RelationInfo, SslMode, StatementRisk, TextResultSet,
    INSPECTOR_PREVIEW_LIMIT,
};

use crate::secrets;
use crate::settings::{forget_saved_password, load_settings, persist_connection};
use crate::sql_editor::{attach_sql_editor, SqlCompletionCatalog, SqlEditorController};

const MAX_SIDEBAR_RENDER_ROWS: usize = 150;
const MAX_GRID_RENDER_ROWS: usize = 200;
const MAX_HISTORY_ITEMS: usize = 250;

static CSS_INSTALLED: Once = Once::new();

enum ConnectError {
    SecureStorage(String),
    Database(String, Option<String>),
}

#[derive(Clone)]
struct QueryHistoryEntry {
    sql: String,
    timestamp: String,
    summary: String,
    duration: Option<String>,
    status: HistoryStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HistoryStatus {
    Success,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionUiState {
    Disconnected,
    Connecting,
    Connected,
    Switching,
    Failed,
}

fn connection_ui_state(connected: bool, connecting: bool, has_error: bool) -> ConnectionUiState {
    match (connected, connecting, has_error) {
        (true, true, _) => ConnectionUiState::Switching,
        (true, false, _) => ConnectionUiState::Connected,
        (false, true, _) => ConnectionUiState::Connecting,
        (false, false, true) => ConnectionUiState::Failed,
        (false, false, false) => ConnectionUiState::Disconnected,
    }
}

impl HistoryStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Success => "SUCCESS",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
        }
    }

    fn css_class(self) -> &'static str {
        match self {
            Self::Success => "pg-pill-success",
            Self::Failed => "pg-pill-error",
            Self::Cancelled => "pg-pill-warning",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionActivity {
    Active,
    Idle,
    Waiting,
    Blocked,
    Other,
}

#[derive(Clone)]
struct SessionTableRow {
    session: ActiveSessionInfo,
    activity: SessionActivity,
    blocking_pids: Vec<i32>,
}

#[derive(Clone, Copy)]
enum SessionColumn {
    Pid,
    State,
    User,
    Database,
    Duration,
    WaitEvent,
    Locks,
    Query,
}

impl SessionColumn {
    fn title(self) -> &'static str {
        match self {
            Self::Pid => "PID",
            Self::State => "State",
            Self::User => "User",
            Self::Database => "Database",
            Self::Duration => "Duration",
            Self::WaitEvent => "Wait",
            Self::Locks => "Locks",
            Self::Query => "Query",
        }
    }

    fn width(self) -> i32 {
        match self {
            Self::Pid => 64,
            Self::State => 92,
            Self::User => 92,
            Self::Database => 98,
            Self::Duration => 84,
            Self::WaitEvent => 126,
            Self::Locks => 96,
            Self::Query => -1,
        }
    }

    fn is_numeric(self) -> bool {
        matches!(self, Self::Pid | Self::Duration)
    }
}

fn classify_session_activity(session: &ActiveSessionInfo) -> SessionActivity {
    if !session.blocked_by_pids.is_empty() {
        SessionActivity::Blocked
    } else if session
        .state
        .as_deref()
        .is_some_and(|state| state.eq_ignore_ascii_case("active"))
    {
        if session.wait_event_type.is_some() || session.wait_event.is_some() {
            SessionActivity::Waiting
        } else {
            SessionActivity::Active
        }
    } else if session
        .state
        .as_deref()
        .is_some_and(|state| state.to_ascii_lowercase().starts_with("idle"))
    {
        SessionActivity::Idle
    } else {
        SessionActivity::Other
    }
}

fn build_session_table_rows(sessions: &[ActiveSessionInfo]) -> Vec<SessionTableRow> {
    let mut blocking_by_pid = std::collections::BTreeMap::<i32, Vec<i32>>::new();
    for session in sessions {
        for blocker_pid in &session.blocked_by_pids {
            blocking_by_pid
                .entry(*blocker_pid)
                .or_default()
                .push(session.pid);
        }
    }

    blocking_by_pid.values_mut().for_each(|pids| {
        pids.sort_unstable();
        pids.dedup();
    });

    sessions
        .iter()
        .map(|session| SessionTableRow {
            session: session.clone(),
            activity: classify_session_activity(session),
            blocking_pids: blocking_by_pid
                .get(&session.pid)
                .cloned()
                .unwrap_or_default(),
        })
        .collect()
}

fn format_session_duration(duration_ms: Option<i64>) -> String {
    let Some(duration_ms) = duration_ms else {
        return "—".into();
    };
    let duration_ms = duration_ms.max(0);
    if duration_ms < 1_000 {
        return format!("{duration_ms} ms");
    }

    let seconds = duration_ms / 1_000;
    if seconds >= 3_600 {
        format!(
            "{}h {:02}m {:02}s",
            seconds / 3_600,
            (seconds % 3_600) / 60,
            seconds % 60
        )
    } else if seconds >= 60 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}.{:01}s", seconds, (duration_ms % 1_000) / 100)
    }
}

fn monitoring_refreshing_status(last_success: Option<&str>) -> String {
    match last_success {
        Some(time) => {
            format!("Refreshing monitoring data… · Last successful refresh at {time}")
        }
        None => "Refreshing monitoring data… · No successful refresh yet".into(),
    }
}

fn monitoring_success_status(session_count: usize, time: &str) -> String {
    let session_summary = if session_count == 0 {
        "No sessions are currently visible".to_string()
    } else {
        format!("{session_count} sessions")
    };
    format!("Monitoring available · {session_summary} · Last successful refresh at {time}")
}

fn monitoring_failure_status(prefix: &str, error: &str, last_success: Option<&str>) -> String {
    let last_success = last_success
        .map(|time| format!("Showing data from last successful refresh at {time}"))
        .unwrap_or_else(|| "No successful refresh yet".into());
    format!("{prefix}: {error} · {last_success}")
}

fn session_activity_label(row: &SessionTableRow) -> String {
    match row.activity {
        SessionActivity::Active => "Active".into(),
        SessionActivity::Idle => "Idle".into(),
        SessionActivity::Waiting => "Waiting".into(),
        SessionActivity::Blocked => "Blocked".into(),
        SessionActivity::Other => row
            .session
            .state
            .as_deref()
            .map(str::to_string)
            .unwrap_or_else(|| "Unknown".into()),
    }
}

fn session_activity_css_class(activity: SessionActivity) -> &'static str {
    match activity {
        SessionActivity::Active => "pg-pill-success",
        SessionActivity::Idle => "pg-pill-neutral",
        SessionActivity::Waiting => "pg-pill-warning",
        SessionActivity::Blocked => "pg-pill-error",
        SessionActivity::Other => "pg-pill-neutral",
    }
}

fn open_session_inspector_dialog(window: &PgwatchWindow, row: &SessionTableRow) {
    let session = &row.session;
    let dialog = adw::Dialog::builder()
        .title(format!("Session PID {}", session.pid))
        .content_width(600)
        .content_height(window.height().saturating_sub(140).clamp(360, 640))
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();

    if let Some(ref q) = session.query {
        let copy_btn = gtk::Button::with_label("Copy Query");
        copy_btn.add_css_class("flat");
        let q_copy = q.clone();
        let win_weak = window.downgrade();
        copy_btn.connect_clicked(move |btn| {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&q_copy);
            }
            btn.set_label("Copied");
            if let Some(win) = win_weak.upgrade() {
                win.imp()
                    .toast_overlay
                    .add_toast(adw::Toast::new("Copied session query"));
            }
        });
        header.pack_end(&copy_btn);
    }
    toolbar_view.add_top_bar(&header);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.set_margin_top(16);
    body.set_margin_bottom(16);
    body.set_margin_start(16);
    body.set_margin_end(16);

    let group = adw::PreferencesGroup::new();
    let wait = match (&session.wait_event_type, &session.wait_event) {
        (Some(t), Some(e)) => format!("{t} · {e}"),
        (Some(t), None) => t.clone(),
        (None, Some(e)) => e.clone(),
        (None, None) => "—".into(),
    };
    let blocked_by = if session.blocked_by_pids.is_empty() {
        "—".into()
    } else {
        session
            .blocked_by_pids
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let blocking = if row.blocking_pids.is_empty() {
        "—".into()
    } else {
        row.blocking_pids
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };

    for (label, val) in [
        ("State", session_activity_label(row)),
        ("User", session.user.clone()),
        ("Database", session.database.clone()),
        (
            "Query Duration",
            format_session_duration(session.duration_ms),
        ),
        (
            "Transaction Duration",
            format_session_duration(session.transaction_duration_ms),
        ),
        ("Wait Event", wait),
        ("Blocked By PIDs", blocked_by),
        ("Blocking PIDs", blocking),
    ] {
        let info_row = adw::ActionRow::builder()
            .title(label)
            .subtitle(val)
            .subtitle_selectable(true)
            .activatable(false)
            .build();
        group.add(&info_row);
    }
    body.append(&group);

    if let Some(ref q) = session.query {
        let is_dark = adw::StyleManager::default().is_dark();
        let sql_buf = sourceview5::Buffer::new(None);
        sql_buf.set_highlight_syntax(true);
        if let Some(lang) = sourceview5::LanguageManager::default().language("sql") {
            sql_buf.set_language(Some(&lang));
        }
        let scheme_mgr = sourceview5::StyleSchemeManager::default();
        if let Some(scheme) = scheme_mgr
            .scheme(if is_dark { "Adwaita-dark" } else { "Adwaita" })
            .or_else(|| scheme_mgr.scheme(if is_dark { "classic-dark" } else { "classic" }))
        {
            sql_buf.set_style_scheme(Some(&scheme));
        }
        let text_buf: &gtk::TextBuffer = sql_buf.upcast_ref();
        text_buf.set_text(q);

        let sql_view = sourceview5::View::with_buffer(&sql_buf);
        sql_view.set_editable(false);
        sql_view.set_monospace(true);
        sql_view.set_wrap_mode(gtk::WrapMode::WordChar);
        sql_view.set_top_margin(10);
        sql_view.set_bottom_margin(10);
        sql_view.set_left_margin(12);
        sql_view.set_right_margin(12);
        sql_view.add_css_class("pg-editor-view");

        let sql_scroller = gtk::ScrolledWindow::builder()
            .min_content_height(100)
            .max_content_height(240)
            .child(&sql_view)
            .build();
        let frame = gtk::Frame::builder().child(&sql_scroller).build();
        body.append(&frame);
    }

    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&body)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));
    dialog.present(Some(window));
}

fn session_column_factory(column: SessionColumn) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let label = gtk::Label::new(None);
        label.set_xalign(if column.is_numeric() { 1.0 } else { 0.0 });
        label.set_halign(gtk::Align::Fill);
        label.set_valign(gtk::Align::Center);
        label.set_hexpand(true);
        label.set_max_width_chars(80);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.add_css_class("pg-session-cell");
        if matches!(column, SessionColumn::State) {
            label.set_halign(gtk::Align::Start);
            label.set_hexpand(false);
            label.add_css_class("pg-pill");
        }
        if matches!(column, SessionColumn::Query) {
            label.add_css_class("monospace");
            label.set_selectable(true);
            label.set_single_line_mode(true);
        }
        list_item.set_child(Some(&label));
    });

    factory.connect_bind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(label) = list_item.child().and_downcast::<gtk::Label>() else {
            return;
        };
        let Some(row) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
            label.set_text("");
            return;
        };
        let row = row.borrow::<SessionTableRow>();
        let session = &row.session;
        let (text, tooltip) = match column {
            SessionColumn::Pid => (session.pid.to_string(), None),
            SessionColumn::State => (
                session_activity_label(&row),
                session.state.as_deref().map(str::to_string),
            ),
            SessionColumn::User => (session.user.clone(), None),
            SessionColumn::Database => (session.database.clone(), None),
            SessionColumn::Duration => {
                let q = format_session_duration(session.duration_ms);
                let tx = format_session_duration(session.transaction_duration_ms);
                let tip = (tx != "—").then(|| format!("Query: {q}\nTransaction: {tx}"));
                (q, tip)
            }
            SessionColumn::WaitEvent => {
                let wait = match (&session.wait_event_type, &session.wait_event) {
                    (Some(event_type), Some(event)) => format!("{event_type} · {event}"),
                    (Some(event_type), None) => event_type.clone(),
                    (None, Some(event)) => event.clone(),
                    (None, None) => "—".into(),
                };
                (wait, None)
            }
            SessionColumn::Locks => {
                let mut parts = Vec::new();
                if !session.blocked_by_pids.is_empty() {
                    let pids: Vec<String> = session
                        .blocked_by_pids
                        .iter()
                        .map(i32::to_string)
                        .collect();
                    parts.push(format!("Wait: {}", pids.join(", ")));
                }
                if !row.blocking_pids.is_empty() {
                    let pids: Vec<String> =
                        row.blocking_pids.iter().map(i32::to_string).collect();
                    parts.push(format!("Blocks: {}", pids.join(", ")));
                }
                if parts.is_empty() {
                    ("—".into(), None)
                } else {
                    let text = parts.join(" · ");
                    (text.clone(), Some(text))
                }
            }
            SessionColumn::Query => {
                let query = session.query.as_deref().unwrap_or("—").to_string();
                let tooltip =
                    (query.chars().count() > 160 || query.contains('\n')).then(|| query.clone());
                (sql_preview(&query, 160), tooltip)
            }
        };

        let tooltip = tooltip.or_else(|| (text.len() > 80).then(|| text.clone()));
        label.set_text(&text);
        label.set_tooltip_text(tooltip.as_deref());
        if matches!(column, SessionColumn::State) {
            for class in [
                "pg-pill-success",
                "pg-pill-accent",
                "pg-pill-neutral",
                "pg-pill-warning",
                "pg-pill-error",
            ] {
                label.remove_css_class(class);
            }
            label.add_css_class(session_activity_css_class(row.activity));
        }
    });

    factory
}

const PGWATCH_CSS: &str = r#"
.pg-pill {
    padding: 3px 10px;
    border-radius: 999px;
    font-size: 0.8em;
    font-weight: 700;
}
.pg-pill-accent {
    background-color: color-mix(in srgb, @accent_bg_color 18%, transparent);
    color: @accent_color;
}
.pg-pill-neutral {
    background-color: alpha(@view_fg_color, 0.08);
    color: alpha(@view_fg_color, 0.72);
}
.pg-pill-success {
    background-color: color-mix(in srgb, @success_bg_color 18%, transparent);
    color: @success_color;
}
.pg-pill-warning {
    background-color: color-mix(in srgb, @warning_bg_color 20%, transparent);
    color: @warning_color;
}
.pg-pill-error {
    background-color: color-mix(in srgb, @error_bg_color 20%, transparent);
    color: @error_color;
}
.pg-sidebar-active {
    background-color: color-mix(in srgb, @accent_bg_color 10%, transparent);
    box-shadow: inset 2px 0 0 @accent_color;
    border-radius: 6px;
}
.pg-sidebar-dim-pill {
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 0.72em;
    font-weight: 700;
    background-color: alpha(currentColor, 0.08);
    color: alpha(currentColor, 0.65);
}
.pg-workspace-pane {
    border: none;
    box-shadow: none;
    background: none;
}
.pg-metric-card {
    background-color: alpha(@view_fg_color, 0.035);
    border: 1px solid @borders;
    border-radius: 12px;
}
textview.pg-editor-view,
textview.pg-editor-view text {
    font-family: monospace;
    font-size: 14px;
    line-height: 1.5;
}
.pg-result-surface {
    background-color: @view_bg_color;
}
.pg-result-toolbar {
    padding: 8px 14px;
    background-color: alpha(@view_fg_color, 0.03);
    border-bottom: 1px solid @borders;
}
.pg-grid-header {
    padding: 10px 16px;
    font-weight: 700;
    font-family: monospace;
    background-color: alpha(@view_fg_color, 0.05);
    border-bottom: 1px solid @borders;
}
.pg-grid-cell {
    padding: 8px 16px;
    font-family: monospace;
    border-bottom: 1px solid alpha(@view_fg_color, 0.06);
}
.pg-result-cell {
    padding: 5px 12px;
    font-family: monospace;
}
.pg-session-cell {
    padding: 8px 10px;
}
columnview.pg-result-view row:nth-child(even) .pg-result-cell {
    background-color: alpha(@view_fg_color, 0.025);
}
columnview row:hover .pg-session-cell,
columnview row:hover .pg-result-cell {
    background-color: color-mix(in srgb, @accent_bg_color 7%, transparent);
}
.pg-plan-node {
    background-color: alpha(@view_fg_color, 0.035);
    border: 1px solid @borders;
    border-radius: 10px;
    padding: 8px 12px;
}
.pg-history-status {
    min-width: 78px;
}
.pg-history-row row.header {
    min-height: 58px;
}
.pg-plan-progress trough {
    min-height: 6px;
    border-radius: 999px;
}
.pg-plan-progress progress {
    min-height: 6px;
    border-radius: 999px;
}
columnview row:selected .pg-session-cell {
    background-color: color-mix(in srgb, @accent_bg_color 24%, transparent);
}
columnview row:selected .pg-result-cell {
    background-color: color-mix(in srgb, @accent_bg_color 24%, transparent);
}
.pg-grid-rownum {
    color: alpha(currentColor, 0.45);
    min-width: 38px;
}
.pg-null-badge {
    opacity: 0.55;
    font-style: italic;
}
.pg-bool-badge {
    color: @accent_color;
    font-weight: 600;
}
"#;

fn install_css() {
    CSS_INSTALLED.call_once(|| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(PGWATCH_CSS);
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
}

fn current_local_timestamp() -> String {
    glib::DateTime::now_local()
        .and_then(|dt| dt.format("%Y-%m-%d %H:%M:%S"))
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "Unknown time".to_string())
}

fn format_duration(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1.0 {
        "< 1 ms".to_string()
    } else if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.2} s", d.as_secs_f64())
    }
}

fn sql_preview(sql: &str, max_chars: usize) -> String {
    let compact = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let preview = chars.by_ref().take(max_chars).collect::<String>();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

fn history_status_for_error(message: &str) -> HistoryStatus {
    let message = message.to_ascii_lowercase();
    if message.starts_with("cancellation:")
        || message.contains("canceling statement due to user request")
    {
        HistoryStatus::Cancelled
    } else {
        HistoryStatus::Failed
    }
}

fn history_entry_matches(
    entry: &QueryHistoryEntry,
    query: &str,
    status_filter: Option<HistoryStatus>,
) -> bool {
    (query.is_empty()
        || entry.sql.to_lowercase().contains(query)
        || entry.summary.to_lowercase().contains(query))
        && status_filter.map_or(true, |status| entry.status == status)
}

fn format_connection_error(message: &str, password: Option<&str>) -> String {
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

fn redact_known_secret(message: &str, password: Option<&str>) -> String {
    let mut details = message.to_string();
    if let Some(password) = password.filter(|password| !password.is_empty()) {
        details = details.replace(password, "[redacted]");
    }
    redact_sensitive_sql(&details)
}

fn execution_error_details(error: &PgExecutionError, password: Option<&str>) -> String {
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

fn set_connection_badge(badge: &gtk::Label, text: &str, status_class: &str) {
    for class in [
        "pg-pill-accent",
        "pg-pill-success",
        "pg-pill-error",
        "pg-pill-warning",
        "dim-label",
    ] {
        badge.remove_css_class(class);
    }
    badge.set_text(text);
    badge.add_css_class(status_class);
}

fn set_connection_dialog_busy(
    dialog: &adw::Dialog,
    target_group: &adw::PreferencesGroup,
    auth_group: &adw::PreferencesGroup,
    test_button: &gtk::Button,
    connect_button: &gtk::Button,
    cancel_button: &gtk::Button,
    busy: bool,
    cancel_label: &str,
) {
    target_group.set_sensitive(!busy);
    auth_group.set_sensitive(!busy);
    test_button.set_sensitive(!busy);
    connect_button.set_sensitive(!busy);
    cancel_button.set_label(cancel_label);
    dialog.set_can_close(!busy);
}

fn connection_dialog_content_height(window_height: i32) -> i32 {
    window_height.saturating_sub(80).clamp(240, 640)
}

fn format_bytes(bytes: i64) -> String {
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

fn format_cell_display(cell: &Option<String>) -> (String, &'static str, bool) {
    match cell {
        None => ("NULL".to_string(), "pg-null-badge", true),
        Some(s) if s.is_empty() => ("\"\" (empty)".to_string(), "pg-null-badge", true),
        Some(s) if s == "true" || s == "false" || s == "t" || s == "f" => {
            (s.clone(), "pg-bool-badge", false)
        }
        Some(s) => (s.clone(), "", false),
    }
}

fn is_numeric_like(cell: &Option<String>) -> bool {
    let Some(s) = cell else {
        return false;
    };
    let t = s.trim();
    !t.is_empty() && t.parse::<f64>().is_ok()
}

fn is_numeric_column(grid_data: &TextResultSet, column: usize) -> bool {
    let mut has_value = false;
    let all_numeric = grid_data
        .rows
        .iter()
        .filter_map(|row| row.get(column).and_then(Option::as_deref))
        .filter(|value| !value.trim().is_empty())
        .all(|value| {
            has_value = true;
            value.trim().parse::<f64>().is_ok()
        });
    all_numeric && has_value
}

fn expandable_text_column(numeric_columns: &[bool]) -> Option<usize> {
    numeric_columns
        .last()
        .filter(|is_numeric| !**is_numeric)
        .map(|_| numeric_columns.len() - 1)
}

fn escape_csv_field(val: &str) -> String {
    if val.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}

fn grid_to_csv(grid_data: &TextResultSet) -> String {
    let mut out = String::new();
    if !grid_data.columns.is_empty() {
        let hdr: Vec<String> = grid_data
            .columns
            .iter()
            .map(|c| escape_csv_field(c))
            .collect();
        out.push_str(&hdr.join(","));
        out.push('\n');
    }
    for row in &grid_data.rows {
        let fields: Vec<String> = row
            .iter()
            .map(|c| match c {
                None => String::new(),
                Some(v) => escape_csv_field(v),
            })
            .collect();
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

fn grid_to_tsv(grid_data: &TextResultSet) -> String {
    grid_to_tsv_rows(grid_data, 0..grid_data.rows.len())
}

fn grid_to_tsv_rows(
    grid_data: &TextResultSet,
    row_indices: impl IntoIterator<Item = usize>,
) -> String {
    let mut out = String::new();
    if !grid_data.columns.is_empty() {
        out.push_str(&grid_data.columns.join("\t"));
        out.push('\n');
    }
    for row_idx in row_indices {
        let Some(row) = grid_data.rows.get(row_idx) else {
            continue;
        };
        let cells: Vec<String> = row
            .iter()
            .map(|c| match c {
                None => "NULL".to_string(),
                Some(v) => v.replace(['\t', '\r', '\n'], " "),
            })
            .collect();
        out.push_str(&cells.join("\t"));
        out.push('\n');
    }
    out
}

fn selected_rows_to_tsv(
    grid_data: &TextResultSet,
    selection: &gtk::MultiSelection,
) -> Option<(String, usize)> {
    let rows = (0..grid_data.rows.len())
        .filter(|index| selection.is_selected(*index as u32))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return None;
    }
    let count = rows.len();
    Some((grid_to_tsv_rows(grid_data, rows), count))
}

fn result_summary_text(grid_data: &TextResultSet) -> String {
    if grid_data.columns.is_empty() {
        return match grid_data.command_rows {
            Some(0) => "Statement completed • 0 rows reported".to_string(),
            Some(rows) => format!("Statement completed • {rows} rows affected"),
            None => "Statement completed".to_string(),
        };
    }
    if grid_data.truncated {
        match grid_data.command_rows {
            Some(total) => format!(
                "{} rows fetched of {total} • {} columns • Fetch limit reached",
                grid_data.rows.len(),
                grid_data.columns.len()
            ),
            None => format!(
                "{} rows fetched • {} columns • Fetch limit reached; more rows may exist",
                grid_data.rows.len(),
                grid_data.columns.len()
            ),
        }
    } else {
        format!(
            "{} rows • {} columns",
            grid_data.rows.len(),
            grid_data.columns.len()
        )
    }
}

#[derive(Clone, Copy)]
enum ExportFormat {
    Csv,
    Tsv,
    Json,
}

fn export_grid_to_file(window: &PgwatchWindow, grid_data: &TextResultSet, format: ExportFormat) {
    let (content, ext) = match format {
        ExportFormat::Csv => (grid_to_csv(grid_data), "csv"),
        ExportFormat::Tsv => (grid_to_tsv(grid_data), "tsv"),
        ExportFormat::Json => (grid_to_json(grid_data), "json"),
    };
    let row_count = grid_data.rows.len();

    let dialog = gtk::FileDialog::builder()
        .title("Export Query Results")
        .initial_name(&format!("pgwatch-results.{ext}"))
        .build();

    let win_weak = window.downgrade();
    dialog.save(Some(window), gio::Cancellable::NONE, move |res| {
        let Some(win) = win_weak.upgrade() else {
            return;
        };
        match res {
            Ok(file) => {
                if let Some(path) = file.path() {
                    match std::fs::write(&path, content.as_bytes()) {
                        Ok(()) => {
                            win.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                                "Exported {row_count} rows to {}",
                                path.display()
                            )));
                        }
                        Err(err) => {
                            win.imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new(&format!("Export failed: {err}")));
                        }
                    }
                }
            }

            Err(err) if err.matches(gtk::DialogError::Dismissed) => {}
            Err(err) => {
                win.imp()
                    .toast_overlay
                    .add_toast(adw::Toast::new(&format!("Save dialog error: {err}")));
            }
        }
    });
}

fn open_row_inspector_dialog(
    window: &PgwatchWindow,
    grid_data: Rc<TextResultSet>,
    initial_row_index: usize,
) {
    if grid_data.rows.is_empty() {
        return;
    }

    let total_rows = grid_data.rows.len();
    let current_index = Rc::new(Cell::new(initial_row_index.min(total_rows - 1)));

    let dialog = adw::Dialog::builder()
        .title(format!("Row {} of {total_rows}", current_index.get() + 1))
        .content_width(660)
        .content_height(window.height().saturating_sub(120).clamp(380, 700))
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();

    let nav_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    nav_box.add_css_class("linked");
    let prev_row_btn = gtk::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Previous Row")
        .build();
    let next_row_btn = gtk::Button::builder()
        .icon_name("go-next-symbolic")
        .tooltip_text("Next Row")
        .build();
    nav_box.append(&prev_row_btn);
    nav_box.append(&next_row_btn);
    header.pack_start(&nav_box);

    let copy_row_json_btn = gtk::Button::with_label("Copy Row as JSON");
    copy_row_json_btn.add_css_class("flat");
    header.pack_end(&copy_row_json_btn);
    toolbar_view.add_top_bar(&header);

    let list_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
    list_box.set_margin_top(16);
    list_box.set_margin_bottom(16);
    list_box.set_margin_start(16);
    list_box.set_margin_end(16);

    let render_row: Rc<dyn Fn()> = {
        let dialog = dialog.clone();
        let grid_data = Rc::clone(&grid_data);
        let current_index = Rc::clone(&current_index);
        let list_box = list_box.clone();
        let prev_row_btn = prev_row_btn.clone();
        let next_row_btn = next_row_btn.clone();
        let copy_row_json_btn = copy_row_json_btn.clone();
        Rc::new(move || {
            let row_idx = current_index.get();
            dialog.set_title(&format!("Row {} of {total_rows}", row_idx + 1));
            prev_row_btn.set_sensitive(row_idx > 0);
            next_row_btn.set_sensitive(row_idx + 1 < total_rows);
            copy_row_json_btn.set_label("Copy Row as JSON");

            while let Some(child) = list_box.first_child() {
                list_box.remove(&child);
            }

            let Some(row) = grid_data.rows.get(row_idx) else {
                return;
            };

            let is_dark = adw::StyleManager::default().is_dark();
            let json_lang = sourceview5::LanguageManager::default().language("json");
            let scheme_mgr = sourceview5::StyleSchemeManager::default();
            let scheme = scheme_mgr
                .scheme(if is_dark { "Adwaita-dark" } else { "Adwaita" })
                .or_else(|| {
                    scheme_mgr.scheme(if is_dark { "classic-dark" } else { "classic" })
                });

            for (col_idx, col_name) in grid_data.columns.iter().enumerate() {
                let cell = row.get(col_idx).cloned().unwrap_or(None);
                let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
                card.add_css_class("pg-plan-node");

                let card_inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
                card_inner.set_margin_top(10);
                card_inner.set_margin_bottom(10);
                card_inner.set_margin_start(12);
                card_inner.set_margin_end(12);

                let top_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let name_lbl = gtk::Label::new(Some(col_name));
                name_lbl.set_xalign(0.0);
                name_lbl.set_hexpand(true);
                name_lbl.add_css_class("heading");
                top_row.append(&name_lbl);

                match &cell {
                    None => {
                        let badge = gtk::Label::new(Some("NULL"));
                        badge.add_css_class("dim-label");
                        badge.add_css_class("pg-null-badge");
                        top_row.append(&badge);
                        card_inner.append(&top_row);
                    }
                    Some(raw_val) => {
                        let pretty_json = pretty_json_if_valid(raw_val);
                        let is_json = pretty_json.is_some();
                        if is_json {
                            let json_badge = gtk::Label::new(Some("JSON"));
                            json_badge.add_css_class("pg-pill");
                            json_badge.add_css_class("pg-pill-accent");
                            top_row.append(&json_badge);
                        }

                        let display_val = pretty_json.unwrap_or_else(|| raw_val.clone());
                        let copy_val = display_val.clone();
                        let copy_btn = gtk::Button::with_label("Copy");
                        copy_btn.add_css_class("flat");
                        copy_btn.connect_clicked(move |btn| {
                            if let Some(display) = gdk::Display::default() {
                                display.clipboard().set_text(&copy_val);
                            }
                            btn.set_label("Copied");
                        });
                        top_row.append(&copy_btn);
                        card_inner.append(&top_row);

                        if is_json || display_val.contains('\n') || display_val.chars().count() > 80 {
                            let buf = sourceview5::Buffer::new(None);
                            buf.set_highlight_syntax(is_json);
                            if is_json {
                                if let Some(ref lang) = json_lang {
                                    buf.set_language(Some(lang));
                                }
                            }
                            if let Some(ref s) = scheme {
                                buf.set_style_scheme(Some(s));
                            }
                            let text_buf: &gtk::TextBuffer = buf.upcast_ref();
                            text_buf.set_text(&display_val);

                            let sv = sourceview5::View::with_buffer(&buf);
                            sv.set_editable(false);
                            sv.set_monospace(true);
                            sv.set_wrap_mode(gtk::WrapMode::WordChar);
                            sv.add_css_class("pg-editor-view");
                            let scroller = gtk::ScrolledWindow::builder()
                                .min_content_height(72)
                                .max_content_height(240)
                                .child(&sv)
                                .build();
                            card_inner.append(&scroller);
                        } else {
                            let val_lbl = gtk::Label::new(Some(&display_val));
                            val_lbl.set_xalign(0.0);
                            val_lbl.set_selectable(true);
                            val_lbl.set_wrap(true);
                            val_lbl.add_css_class("monospace");
                            card_inner.append(&val_lbl);
                        }
                    }
                }

                card.append(&card_inner);
                list_box.append(&card);
            }
        })
    };

    render_row();

    {
        let current_index = Rc::clone(&current_index);
        let render = Rc::clone(&render_row);
        prev_row_btn.connect_clicked(move |_| {
            let idx = current_index.get();
            if idx > 0 {
                current_index.set(idx - 1);
                render();
            }
        });
    }

    {
        let current_index = Rc::clone(&current_index);
        let render = Rc::clone(&render_row);
        next_row_btn.connect_clicked(move |_| {
            let idx = current_index.get();
            if idx + 1 < total_rows {
                current_index.set(idx + 1);
                render();
            }
        });
    }

    {
        let grid_data = Rc::clone(&grid_data);
        let current_index = Rc::clone(&current_index);
        let win_weak = window.downgrade();
        copy_row_json_btn.connect_clicked(move |btn| {
            if let Some(row) = grid_data.rows.get(current_index.get()) {
                let row_json = row_to_json(&grid_data.columns, row);
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&row_json);
                }
                btn.set_label("Copied");
                if let Some(win) = win_weak.upgrade() {
                    win.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new("Copied row as JSON"));
                }
            }
        });
    }

    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));
    dialog.present(Some(window));
}

fn build_result_panel(window: &PgwatchWindow, grid_data: Rc<TextResultSet>) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.add_css_class("pg-result-surface");
    container.set_hexpand(true);
    container.set_vexpand(true);

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("pg-result-toolbar");

    let base_summary_text = result_summary_text(&grid_data);
    let summary = gtk::Label::new(Some(&base_summary_text));
    summary.set_hexpand(true);
    summary.set_xalign(0.0);
    if grid_data.truncated {
        summary.add_css_class("warning");
    } else {
        summary.add_css_class("dim-label");
    }

    let has_rows = !grid_data.rows.is_empty();
    let filter_entry = gtk::SearchEntry::builder()
        .placeholder_text("Filter rows…")
        .width_chars(18)
        .build();
    filter_entry.set_visible(has_rows);

    let copy_btn = gtk::Button::with_label("Copy TSV");
    copy_btn.add_css_class("flat");
    copy_btn.set_tooltip_text(Some("Copy all returned rows as tab-separated values"));
    copy_btn.set_visible(has_rows);
    let copy_all_data = Rc::clone(&grid_data);
    let win_weak_copy = window.downgrade();
    copy_btn.connect_clicked(move |btn| {
        let tsv = grid_to_tsv(&copy_all_data);
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(&tsv);
        }
        if let Some(win) = win_weak_copy.upgrade() {
            win.imp()
                .toast_overlay
                .add_toast(adw::Toast::new("Copied result set as TSV"));
        }
        btn.set_label("Copied");
    });

    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for row_index in 0..grid_data.rows.len() {
        store.append(&glib::BoxedAnyObject::new(row_index));
    }

    let filter_query: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let filter = gtk::CustomFilter::new({
        let filter_data = Rc::clone(&grid_data);
        let filter_query = Rc::clone(&filter_query);
        move |obj| {
            let query = filter_query.borrow();
            if query.is_empty() {
                return true;
            }
            let Some(boxed) = obj.downcast_ref::<glib::BoxedAnyObject>() else {
                return false;
            };
            let row_idx = *boxed.borrow::<usize>();
            let Some(row) = filter_data.rows.get(row_idx) else {
                return false;
            };
            row.iter().any(|cell| match cell {
                None => "null".contains(query.as_str()),
                Some(val) => val.to_ascii_lowercase().contains(query.as_str()),
            })
        }
    });
    let filter_model = gtk::FilterListModel::new(Some(store), Some(filter.clone()));

    let column_view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
    column_view.set_hexpand(true);
    column_view.set_vexpand(true);
    column_view.set_show_column_separators(true);
    column_view.set_show_row_separators(true);
    column_view.add_css_class("data-table");
    column_view.add_css_class("monospace");
    column_view.add_css_class("pg-result-view");

    let sort_model = gtk::SortListModel::new(Some(filter_model.clone()), column_view.sorter());
    let selection_model = gtk::MultiSelection::new(Some(sort_model));
    column_view.set_model(Some(&selection_model));

    {
        let filter = filter.clone();
        let filter_query = Rc::clone(&filter_query);
        let filter_model = filter_model.clone();
        let summary = summary.clone();
        let base_summary = base_summary_text.clone();
        let total_rows = grid_data.rows.len();
        filter_entry.connect_search_changed(move |entry| {
            let q = entry.text().trim().to_ascii_lowercase();
            *filter_query.borrow_mut() = q.clone();
            filter.changed(gtk::FilterChange::Different);
            if q.is_empty() {
                summary.set_text(&base_summary);
            } else {
                summary.set_text(&format!(
                    "Showing {} of {} rows",
                    filter_model.n_items(),
                    total_rows
                ));
            }
        });
    }

    let inspect_row_btn = gtk::Button::with_label("Inspect");
    inspect_row_btn.add_css_class("flat");
    inspect_row_btn.set_tooltip_text(Some("Inspect selected row (or double-click any row)"));
    inspect_row_btn.set_sensitive(false);
    inspect_row_btn.set_visible(has_rows);

    let copy_selected_btn = gtk::Button::with_label("Copy Selected");
    copy_selected_btn.add_css_class("flat");
    copy_selected_btn.set_tooltip_text(Some("Copy selected rows as tab-separated values"));
    copy_selected_btn.set_sensitive(false);
    copy_selected_btn.set_visible(has_rows);
    let copy_button = copy_selected_btn.clone();
    let inspect_button = inspect_row_btn.clone();
    selection_model.connect_selection_changed(move |selection, _, _| {
        let count = selection.selection().size();
        copy_button.set_sensitive(count > 0);
        inspect_button.set_sensitive(count > 0);
    });
    {
        let inspect_data = Rc::clone(&grid_data);
        let inspect_model = selection_model.clone();
        let win_weak_inspect = window.downgrade();
        inspect_row_btn.connect_clicked(move |_| {
            let sel = inspect_model.selection();
            if sel.is_empty() {
                return;
            }
            let pos = sel.nth(0);
            if let Some(item) = inspect_model
                .item(pos)
                .and_downcast::<glib::BoxedAnyObject>()
            {
                let row_index = *item.borrow::<usize>();
                if let Some(win) = win_weak_inspect.upgrade() {
                    open_row_inspector_dialog(&win, Rc::clone(&inspect_data), row_index);
                }
            }
        });
    }
    let selected_data = Rc::clone(&grid_data);
    let selected_model = selection_model.clone();
    let win_weak_selected = window.downgrade();
    copy_selected_btn.connect_clicked(move |_| {
        if let Some((tsv, count)) = selected_rows_to_tsv(&selected_data, &selected_model) {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&tsv);
            }
            if let Some(win) = win_weak_selected.upgrade() {
                win.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                    "Copied {count} selected rows as TSV"
                )));
            }
        } else if let Some(win) = win_weak_selected.upgrade() {
            win.imp()
                .toast_overlay
                .add_toast(adw::Toast::new("Select one or more result rows first"));
        }
    });

    // Consolidated Export popover menu (CSV + TSV)
    let export_menu_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    export_menu_box.set_margin_top(6);
    export_menu_box.set_margin_bottom(6);
    export_menu_box.set_margin_start(6);
    export_menu_box.set_margin_end(6);

    let export_popover = gtk::Popover::new();
    export_popover.set_child(Some(&export_menu_box));

    let export_csv_btn = gtk::Button::with_label("Export as CSV (.csv)");
    export_csv_btn.add_css_class("flat");
    export_csv_btn.set_halign(gtk::Align::Fill);
    let grid_csv = Rc::clone(&grid_data);
    let win_weak_csv = window.downgrade();
    let pop_csv = export_popover.clone();
    export_csv_btn.connect_clicked(move |_| {
        pop_csv.popdown();
        if let Some(win) = win_weak_csv.upgrade() {
            export_grid_to_file(&win, &grid_csv, ExportFormat::Csv);
        }
    });

    let export_tsv_btn = gtk::Button::with_label("Export as TSV (.tsv)");
    export_tsv_btn.add_css_class("flat");
    export_tsv_btn.set_halign(gtk::Align::Fill);
    let grid_tsv = Rc::clone(&grid_data);
    let win_weak_tsv = window.downgrade();
    let pop_tsv = export_popover.clone();
    export_tsv_btn.connect_clicked(move |_| {
        pop_tsv.popdown();
        if let Some(win) = win_weak_tsv.upgrade() {
            export_grid_to_file(&win, &grid_tsv, ExportFormat::Tsv);
        }
    });

    let export_json_btn = gtk::Button::with_label("Export as JSON (.json)");
    export_json_btn.add_css_class("flat");
    export_json_btn.set_halign(gtk::Align::Fill);
    let grid_json = Rc::clone(&grid_data);
    let win_weak_json = window.downgrade();
    let pop_json = export_popover.clone();
    export_json_btn.connect_clicked(move |_| {
        pop_json.popdown();
        if let Some(win) = win_weak_json.upgrade() {
            export_grid_to_file(&win, &grid_json, ExportFormat::Json);
        }
    });

    export_menu_box.append(&export_csv_btn);
    export_menu_box.append(&export_tsv_btn);
    export_menu_box.append(&export_json_btn);

    let export_content = adw::ButtonContent::builder()
        .icon_name("document-save-symbolic")
        .label("Export")
        .build();
    let export_menu_btn = gtk::MenuButton::builder()
        .child(&export_content)
        .popover(&export_popover)
        .tooltip_text("Export query results to CSV, TSV, or JSON")
        .build();
    export_menu_btn.add_css_class("flat");
    export_menu_btn.set_visible(has_rows);

    bar.append(&summary);
    bar.append(&filter_entry);
    bar.append(&inspect_row_btn);
    bar.append(&copy_btn);
    bar.append(&copy_selected_btn);
    bar.append(&export_menu_btn);
    container.append(&bar);

    if grid_data.columns.is_empty() && grid_data.rows.is_empty() {
        let empty = gtk::Label::new(Some("Statement executed with no returned rows."));
        empty.set_vexpand(true);
        empty.set_hexpand(true);
        empty.add_css_class("dim-label");
        container.append(&empty);
        return container;
    }

    let row_number_factory = gtk::SignalListItemFactory::new();
    row_number_factory.connect_setup(|_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let label = gtk::Label::new(None);
        label.set_xalign(1.0);
        label.set_hexpand(true);
        label.add_css_class("pg-result-cell");
        label.add_css_class("pg-grid-rownum");
        list_item.set_child(Some(&label));
    });
    row_number_factory.connect_bind(|_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(label) = list_item.child().and_downcast::<gtk::Label>() else {
            return;
        };
        label.set_text(&(list_item.position() + 1).to_string());
    });
    let row_number_column = gtk::ColumnViewColumn::new(Some("#"), Some(row_number_factory));
    row_number_column.set_fixed_width(64);
    row_number_column.set_resizable(true);
    column_view.append_column(&row_number_column);

    let numeric_columns = (0..grid_data.columns.len())
        .map(|column_index| is_numeric_column(&grid_data, column_index))
        .collect::<Vec<_>>();
    let expanding_column = expandable_text_column(&numeric_columns);

    for (column_index, column_name) in grid_data.columns.iter().enumerate() {
        let numeric = numeric_columns[column_index];
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, object| {
            let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let label = gtk::Label::new(None);
            label.set_xalign(if numeric { 1.0 } else { 0.0 });
            label.set_halign(if numeric {
                gtk::Align::End
            } else {
                gtk::Align::Start
            });
            label.set_hexpand(true);
            label.set_max_width_chars(64);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.add_css_class("pg-result-cell");
            list_item.set_child(Some(&label));
        });

        let bind_column = column_index;
        let factory_data = Rc::clone(&grid_data);
        factory.connect_bind(move |_, object| {
            let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let Some(label) = list_item.child().and_downcast::<gtk::Label>() else {
                return;
            };
            let Some(row) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
                label.set_text("");
                return;
            };
            let row_index = *row.borrow::<usize>();
            let Some(row) = factory_data.rows.get(row_index) else {
                label.set_text("");
                return;
            };
            let (text, badge_class, _) = row
                .get(bind_column)
                .map(format_cell_display)
                .unwrap_or_else(|| (String::new(), "", false));

            let single_line = if text.contains('\n') || text.contains('\r') {
                text.replace('\r', "").replace('\n', " ↵ ")
            } else {
                text.clone()
            };

            label.set_text(&single_line);
            label.remove_css_class("pg-null-badge");
            label.remove_css_class("pg-bool-badge");
            if !badge_class.is_empty() {
                label.add_css_class(badge_class);
            }
            label.set_tooltip_text(if text.chars().count() > 18 || text.contains('\n') {
                Some(&text)
            } else {
                None
            });
        });

        let column = gtk::ColumnViewColumn::new(Some(column_name), Some(factory));
        column.set_fixed_width(initial_column_width(&grid_data, column_index, column_name));
        column.set_resizable(true);
        if expanding_column == Some(column_index) {
            column.set_expand(true);
        }

        let sort_data = Rc::clone(&grid_data);
        let sorter = gtk::CustomSorter::new(move |a, b| {
            let Some(a_box) = a.downcast_ref::<glib::BoxedAnyObject>() else {
                return gtk::Ordering::Equal;
            };
            let Some(b_box) = b.downcast_ref::<glib::BoxedAnyObject>() else {
                return gtk::Ordering::Equal;
            };
            let a_idx = *a_box.borrow::<usize>();
            let b_idx = *b_box.borrow::<usize>();
            let a_val = sort_data
                .rows
                .get(a_idx)
                .and_then(|r| r.get(bind_column))
                .and_then(Option::as_deref);
            let b_val = sort_data
                .rows
                .get(b_idx)
                .and_then(|r| r.get(bind_column))
                .and_then(Option::as_deref);

            let ord = match (a_val, b_val) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(left), Some(right)) => {
                    if numeric {
                        match (left.trim().parse::<f64>(), right.trim().parse::<f64>()) {
                            (Ok(l), Ok(r)) => l.total_cmp(&r),
                            _ => left.to_lowercase().cmp(&right.to_lowercase()),
                        }
                    } else {
                        left.to_lowercase().cmp(&right.to_lowercase())
                    }
                }
            };
            ord.into()
        });
        column.set_sorter(Some(&sorter));
        column_view.append_column(&column);
    }

    {
        let inspect_data = Rc::clone(&grid_data);
        let inspect_model = selection_model.clone();
        let win_weak_inspect = window.downgrade();
        column_view.connect_activate(move |_, pos| {
            let Some(item) = inspect_model
                .item(pos)
                .and_downcast::<glib::BoxedAnyObject>()
            else {
                return;
            };
            let row_index = *item.borrow::<usize>();
            if let Some(win) = win_weak_inspect.upgrade() {
                open_row_inspector_dialog(&win, Rc::clone(&inspect_data), row_index);
            }
        });
    }

    let key_controller = gtk::EventControllerKey::new();
    let copy_model = selection_model.clone();
    let copy_data = Rc::clone(&grid_data);
    let win_weak_key = window.downgrade();
    key_controller.connect_key_pressed(move |_, key, _, state| {
        if key == gdk::Key::c && state.contains(gdk::ModifierType::CONTROL_MASK) {
            if let Some((tsv, count)) = selected_rows_to_tsv(&copy_data, &copy_model) {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&tsv);
                }
                if let Some(win) = win_weak_key.upgrade() {
                    win.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Copied {count} selected rows as TSV"
                    )));
                }
                return glib::Propagation::Stop;
            }
        }
        glib::Propagation::Proceed
    });
    column_view.add_controller(key_controller);

    let result_scroller = gtk::ScrolledWindow::new();
    result_scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    result_scroller.set_hexpand(true);
    result_scroller.set_vexpand(true);
    result_scroller.set_child(Some(&column_view));
    container.append(&result_scroller);
    container
}

fn initial_column_width(grid_data: &TextResultSet, column: usize, title: &str) -> i32 {
    let widest_value = grid_data
        .rows
        .iter()
        .take(100)
        .filter_map(|row| row.get(column).and_then(Option::as_ref))
        .map(|value| value.chars().count())
        .max()
        .unwrap_or(0)
        .min(40);
    (title.chars().count().max(widest_value) as i32 * 8 + 32).clamp(120, 360)
}

fn sort_preview_rows(source: &TextResultSet, column: usize, descending: bool) -> TextResultSet {
    let mut sorted = source.clone();
    let numeric_column = is_numeric_column(source, column);
    sorted.rows.sort_by(|left, right| {
        let left_value = left.get(column).and_then(Option::as_deref);
        let right_value = right.get(column).and_then(Option::as_deref);
        match (left_value, right_value) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(left), Some(right)) => {
                let ordering = if numeric_column {
                    match (left.trim().parse::<f64>(), right.trim().parse::<f64>()) {
                        (Ok(left), Ok(right)) => left.total_cmp(&right),
                        (Err(_), Ok(_)) => std::cmp::Ordering::Less,
                        (Ok(_), Err(_)) => std::cmp::Ordering::Greater,
                        (Err(_), Err(_)) => left.to_lowercase().cmp(&right.to_lowercase()),
                    }
                } else {
                    left.to_lowercase().cmp(&right.to_lowercase())
                };
                if descending {
                    ordering.reverse()
                } else {
                    ordering
                }
            }
        }
    });
    sorted
}

fn build_result_table(
    grid_data: &TextResultSet,
    max_render_rows: usize,
    window: &PgwatchWindow,
    sorted_column: Option<(usize, bool)>,
) -> gtk::Grid {
    let table = gtk::Grid::new();
    table.set_halign(gtk::Align::Start);
    table.set_row_homogeneous(false);
    table.set_column_homogeneous(false);

    let render_limit = max_render_rows.min(MAX_GRID_RENDER_ROWS);

    for (col_idx, col_name) in grid_data.columns.iter().enumerate() {
        let title = match sorted_column {
            Some((sorted, descending)) if sorted == col_idx => {
                format!("{col_name} {}", if descending { "↓" } else { "↑" })
            }
            _ => col_name.clone(),
        };
        let header = gtk::Button::with_label(&title);
        header.set_halign(gtk::Align::Fill);
        header.set_hexpand(true);
        header.add_css_class("flat");
        header.add_css_class("pg-grid-header");
        header.set_tooltip_text(Some(
            "Sort the loaded preview rows only; this does not sort the full table.",
        ));
        let obj = window.clone();
        header.connect_clicked(move |_| obj.sort_inspector_preview(col_idx));
        table.attach(&header, col_idx as i32, 0, 1, 1);
    }

    for (row_idx, row) in grid_data.rows.iter().take(render_limit).enumerate() {
        for (col_idx, cell) in row.iter().enumerate() {
            let (text, badge_class, is_null) = format_cell_display(cell);
            let lbl = gtk::Label::new(Some(&text));
            let numeric = !is_null && is_numeric_like(cell);
            lbl.set_xalign(if numeric { 1.0 } else { 0.0 });
            lbl.set_selectable(true);
            lbl.set_max_width_chars(64);
            lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            if text.len() > 48 || text.contains('\n') {
                lbl.set_tooltip_text(Some(&text));
            }
            lbl.add_css_class("pg-grid-cell");
            if !badge_class.is_empty() {
                lbl.add_css_class(badge_class);
            }
            table.attach(&lbl, col_idx as i32, (row_idx + 1) as i32, 1, 1);
        }
    }

    table
}

fn format_plan_value(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.2}"))
        .unwrap_or_else(|| "n/a".to_string())
}

fn count_plan_nodes(node: &ExplainPlanNode) -> usize {
    1 + node.children.iter().map(count_plan_nodes).sum::<usize>()
}

fn plan_node_runtime_fraction(node: &ExplainPlanNode, total_ms: f64) -> Option<f64> {
    if total_ms <= 0.0 {
        return None;
    }
    let node_ms = node.actual_total_time_ms?;
    let loops = node.actual_loops.unwrap_or(1.0).max(1.0);
    Some(((node_ms * loops) / total_ms).clamp(0.0, 1.0))
}

fn format_plan_count(value: Option<f64>) -> String {
    match value {
        Some(v) if (v - v.round()).abs() < 0.005 => format!("{:.0}", v.round()),
        Some(v) => format!("{v:.2}"),
        None => "n/a".to_string(),
    }
}

fn build_plan_node_widget(
    node: &ExplainPlanNode,
    depth: usize,
    total_ms: f64,
) -> gtk::Expander {
    let mut title = node.node_type.clone();
    if let Some(join_type) = &node.join_type {
        title = format!("{join_type} {title}");
    }
    if let Some(relation) = &node.relation_name {
        title.push_str(&format!(" on {relation}"));
    }
    if let Some(alias) = &node.alias {
        if node.relation_name.as_deref() != Some(alias) {
            title.push_str(&format!(" ({alias})"));
        }
    }

    let mut details = Vec::new();
    match (node.actual_rows, node.estimated_rows) {
        (Some(actual), Some(estimated)) => details.push(format!(
            "Rows: {} actual / {} est.",
            format_plan_count(Some(actual)),
            format_plan_count(Some(estimated))
        )),
        (Some(actual), None) => {
            details.push(format!("Rows: {} actual", format_plan_count(Some(actual))))
        }
        (None, Some(estimated)) => details.push(format!(
            "Rows: {} est.",
            format_plan_count(Some(estimated))
        )),
        (None, None) => {}
    }
    if let Some(time) = node.actual_total_time_ms {
        details.push(format!("Time: {time:.2} ms"));
    }
    if let Some(loops) = node.actual_loops {
        details.push(format!("Loops: {}", format_plan_count(Some(loops))));
    }
    if let Some(cost) = node.total_cost {
        details.push(format!("Cost: {cost:.2}"));
    }
    if node.shared_hit_blocks.is_some() || node.shared_read_blocks.is_some() {
        details.push(format!(
            "Buffers: {} hit / {} read",
            node.shared_hit_blocks.unwrap_or_default(),
            node.shared_read_blocks.unwrap_or_default()
        ));
    }

    let expander = gtk::Expander::new(None);
    expander.set_expanded(depth == 0);
    expander.set_hexpand(true);
    expander.add_css_class("pg-plan-node");

    let header_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    header_box.set_hexpand(true);
    header_box.set_margin_top(2);
    header_box.set_margin_bottom(2);
    let title_lbl = gtk::Label::new(Some(&title));
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title_lbl.add_css_class("heading");
    header_box.append(&title_lbl);

    if let Some(frac) = plan_node_runtime_fraction(node, total_ms) {
        let pct = frac * 100.0;
        let bar = gtk::ProgressBar::new();
        bar.set_fraction(frac);
        bar.set_valign(gtk::Align::Center);
        bar.set_size_request(110, -1);
        bar.add_css_class("pg-plan-progress");
        bar.set_tooltip_text(Some(&format!("{pct:.1}% of total execution time")));
        header_box.append(&bar);

        let pct_pill = gtk::Label::new(Some(&format!("{pct:.1}%")));
        pct_pill.add_css_class("pg-pill");
        if frac >= 0.5 {
            pct_pill.add_css_class("pg-pill-error");
        } else if frac >= 0.2 {
            pct_pill.add_css_class("pg-pill-warning");
        } else {
            pct_pill.add_css_class("pg-pill-accent");
        }
        header_box.append(&pct_pill);
    }
    expander.set_label_widget(Some(&header_box));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_start(14);
    content.set_margin_end(4);
    content.set_margin_top(8);
    content.set_margin_bottom(4);
    if !details.is_empty() {
        let details_label = gtk::Label::new(Some(&details.join("  ·  ")));
        details_label.set_xalign(0.0);
        details_label.set_wrap(true);
        details_label.set_selectable(true);
        details_label.add_css_class("dim-label");
        details_label.add_css_class("monospace");
        content.append(&details_label);
    }

    let estimate_differs =
        node.actual_rows
            .zip(node.estimated_rows)
            .is_some_and(|(actual, estimated)| {
                estimated > 0.0 && (actual / estimated >= 10.0 || actual / estimated <= 0.1)
            });
    if estimate_differs {
        let badge = gtk::Label::new(Some("Actual rows differ from estimate by 10x or more"));
        badge.set_xalign(0.0);
        badge.set_halign(gtk::Align::Start);
        badge.add_css_class("pg-pill");
        badge.add_css_class("pg-pill-warning");
        content.append(&badge);
    }
    if node.node_type.contains("Seq Scan") {
        let badge = gtk::Label::new(Some(
            "Sequential scan observed; not by itself a recommendation",
        ));
        badge.set_xalign(0.0);
        badge.add_css_class("dim-label");
        content.append(&badge);
    }
    if node.actual_total_time_ms.is_some_and(|time| time >= 100.0) {
        let badge = gtk::Label::new(Some("Node took at least 100 ms per loop"));
        badge.set_xalign(0.0);
        badge.set_halign(gtk::Align::Start);
        badge.add_css_class("pg-pill");
        badge.add_css_class("pg-pill-warning");
        content.append(&badge);
    }

    for child in &node.children {
        let child_widget = build_plan_node_widget(child, depth + 1, total_ms);
        content.append(&child_widget);
    }
    expander.set_child(Some(&content));
    expander
}

fn build_plan_summary_chip(title: &str, value: &str) -> gtk::Box {
    let chip = gtk::Box::new(gtk::Orientation::Vertical, 2);
    chip.set_hexpand(true);
    let title_lbl = gtk::Label::new(Some(title));
    title_lbl.set_xalign(0.0);
    title_lbl.add_css_class("dim-label");
    let val_lbl = gtk::Label::new(Some(value));
    val_lbl.set_xalign(0.0);
    val_lbl.add_css_class("heading");
    val_lbl.add_css_class("monospace");
    chip.append(&title_lbl);
    chip.append(&val_lbl);
    chip
}

fn build_plan_table(plan: &ExplainPlan) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 12);
    container.set_hexpand(true);
    container.set_halign(gtk::Align::Fill);
    container.set_margin_top(14);
    container.set_margin_bottom(14);
    container.set_margin_start(16);
    container.set_margin_end(16);

    let total_ms = plan
        .execution_time_ms
        .or(plan.root.actual_total_time_ms)
        .unwrap_or(0.0);
    let node_count = count_plan_nodes(&plan.root);
    let root_rows = plan
        .root
        .actual_rows
        .or(plan.root.estimated_rows)
        .map(|r| format!("{r:.0}"))
        .unwrap_or_else(|| "n/a".to_string());

    let summary_strip = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    summary_strip.add_css_class("pg-plan-node");
    summary_strip.set_hexpand(true);
    let summary_inner = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    summary_inner.set_margin_top(6);
    summary_inner.set_margin_bottom(6);
    summary_inner.set_margin_start(6);
    summary_inner.set_margin_end(6);
    summary_inner.set_hexpand(true);
    summary_inner.append(&build_plan_summary_chip(
        "Execution Time",
        &format!("{} ms", format_plan_value(plan.execution_time_ms)),
    ));
    summary_inner.append(&build_plan_summary_chip(
        "Planning Time",
        &format!("{} ms", format_plan_value(plan.planning_time_ms)),
    ));
    summary_inner.append(&build_plan_summary_chip("Total Rows", &root_rows));
    summary_inner.append(&build_plan_summary_chip(
        "Plan Nodes",
        &node_count.to_string(),
    ));

    let info_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
    info_icon.add_css_class("dim-label");
    info_icon.set_valign(gtk::Align::Center);
    info_icon.set_tooltip_text(Some(
        "Estimated costs and rows come from the planner; actual rows and timings come from EXPLAIN ANALYZE.",
    ));
    summary_inner.append(&info_icon);

    summary_strip.append(&summary_inner);
    container.append(&summary_strip);
    container.append(&build_plan_node_widget(&plan.root, 0, total_ms));
    container
}

mod imp {
    use super::*;

    #[derive(gtk::CompositeTemplate)]
    #[template(resource = "/me/yashgaurkar/PgWatch/window.ui")]
    pub struct PgwatchWindow {
        #[template_child]
        pub toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub split_view: TemplateChild<adw::NavigationSplitView>,
        #[template_child]
        pub connection_status_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub connection_status_icon: TemplateChild<gtk::Image>,
        #[template_child]
        pub connection_status_spinner: TemplateChild<gtk::Spinner>,
        #[template_child]
        pub connection_status_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub refresh_schema_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub sidebar_search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub connection_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub schema_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub workspace_title_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub workspace_switcher: TemplateChild<adw::ViewSwitcher>,
        #[template_child]
        pub workspace_switcher_bar: TemplateChild<adw::ViewSwitcherBar>,
        #[template_child]
        pub workspace_title: TemplateChild<adw::WindowTitle>,
        #[template_child]
        pub root_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub status_page_title: TemplateChild<gtk::Label>,
        #[template_child]
        pub status_page_description: TemplateChild<gtk::Label>,
        #[template_child]
        pub empty_connect_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub workspace_stack: TemplateChild<adw::ViewStack>,
        #[template_child]
        pub run_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub sql_more_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub explain_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub format_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub sample_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub clear_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub query_status_pill: TemplateChild<gtk::Label>,
        #[template_child]
        pub sql_output_paned: TemplateChild<gtk::Paned>,
        #[template_child]
        pub sql_editor_container: TemplateChild<gtk::Box>,
        #[template_child]
        pub sql_text_view: TemplateChild<sourceview5::View>,
        #[template_child]
        pub query_result_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub inspector_empty_state: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub inspector_header: TemplateChild<gtk::Box>,
        #[template_child]
        pub inspector_title_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub open_in_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub overview_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub columns_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub constraints_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub indexes_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub preview_header_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub inspector_preview_section: TemplateChild<gtk::Box>,
        #[template_child]
        pub preview_grid_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub refresh_sessions_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub performance_status_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub performance_refresh_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub performance_metrics_grid: TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub performance_indexes_grid: TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub auto_refresh_sessions_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub sessions_status_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub sessions_table_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub clear_history_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub history_search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub history_status_filter: TemplateChild<gtk::DropDown>,
        #[template_child]
        pub history_group: TemplateChild<adw::PreferencesGroup>,

        pub sql_catalog: SqlCompletionCatalog,
        pub editor_controller: RefCell<Option<SqlEditorController>>,
        pub cancel_sql_button: RefCell<Option<gtk::Button>>,
        pub active_config: RefCell<Option<PgConnectionConfig>>,
        pub active_password: RefCell<Option<String>>,
        pub active_session: RefCell<Option<PgSession>>,
        pub is_connected: Cell<bool>,
        pub is_connecting: Cell<bool>,
        pub is_reconnecting: Cell<bool>,
        pub connection_attempt_id: Cell<u64>,
        pub pending_connection_target: RefCell<Option<String>>,
        pub last_conn_error: RefCell<Option<String>>,
        pub all_schemas: RefCell<Vec<String>>,
        pub selected_schema: RefCell<Option<String>>,
        pub all_relations: RefCell<Vec<RelationInfo>>,
        pub inspected_relation: RefCell<Option<RelationInfo>>,
        pub expanded_schemas: RefCell<std::collections::HashSet<String>>,
        pub explorer_request_id: Cell<u64>,
        pub inspector_request_id: Cell<u64>,
        pub relation_metadata_loading: Cell<bool>,
        pub preview_result: RefCell<Option<TextResultSet>>,
        pub preview_sort: Cell<Option<(usize, bool)>>,
        pub exact_count_row: RefCell<Option<adw::ActionRow>>,
        pub exact_count_button: RefCell<Option<gtk::Button>>,
        pub exact_count_in_flight: Cell<bool>,
        pub exact_count_cancel_requested: Cell<bool>,
        pub exact_count_generation: Cell<u64>,
        pub sql_query_in_flight: Cell<bool>,
        pub(super) history_entries: RefCell<Vec<QueryHistoryEntry>>,
        pub conn_row: RefCell<Option<adw::ActionRow>>,
        pub schema_expander_rows: RefCell<Vec<adw::ExpanderRow>>,
        pub schema_empty_row: RefCell<Option<adw::ActionRow>>,
        pub overview_rows: RefCell<Vec<adw::ActionRow>>,
        pub column_rows: RefCell<Vec<adw::ActionRow>>,
        pub constraint_rows: RefCell<Vec<adw::ActionRow>>,
        pub index_rows: RefCell<Vec<adw::ActionRow>>,
        pub session_store: RefCell<Option<gio::ListStore>>,
        pub session_last_refreshed: RefCell<Option<String>>,
        pub session_refresh_in_flight: Cell<bool>,
        pub editor_zoom_scroll: Cell<f64>,
        pub performance_rows: RefCell<Vec<(gtk::FlowBox, gtk::FlowBoxChild)>>,
        pub history_rows: RefCell<Vec<adw::PreferencesRow>>,
        pub session_timer: RefCell<Option<glib::SourceId>>,
        pub search_debounce_timer: RefCell<Option<glib::SourceId>>,
        pub initial_split_applied: Cell<bool>,
    }

    impl Default for PgwatchWindow {
        fn default() -> Self {
            Self {
                toast_overlay: TemplateChild::default(),
                split_view: TemplateChild::default(),
                connection_status_button: TemplateChild::default(),
                connection_status_icon: TemplateChild::default(),
                connection_status_spinner: TemplateChild::default(),
                connection_status_label: TemplateChild::default(),
                refresh_schema_button: TemplateChild::default(),
                sidebar_search_entry: TemplateChild::default(),
                connection_group: TemplateChild::default(),
                schema_group: TemplateChild::default(),
                workspace_title_stack: TemplateChild::default(),
                workspace_switcher: TemplateChild::default(),
                workspace_switcher_bar: TemplateChild::default(),
                workspace_title: TemplateChild::default(),
                root_stack: TemplateChild::default(),
                status_page_title: TemplateChild::default(),
                status_page_description: TemplateChild::default(),
                empty_connect_button: TemplateChild::default(),
                workspace_stack: TemplateChild::default(),
                inspector_empty_state: TemplateChild::default(),
                inspector_header: TemplateChild::default(),
                run_sql_button: TemplateChild::default(),
                sql_more_button: TemplateChild::default(),
                explain_sql_button: TemplateChild::default(),
                format_sql_button: TemplateChild::default(),
                sample_sql_button: TemplateChild::default(),
                clear_sql_button: TemplateChild::default(),
                query_status_pill: TemplateChild::default(),
                sql_output_paned: TemplateChild::default(),
                sql_editor_container: TemplateChild::default(),
                sql_text_view: TemplateChild::default(),
                query_result_scroller: TemplateChild::default(),
                inspector_title_label: TemplateChild::default(),
                open_in_sql_button: TemplateChild::default(),
                overview_group: TemplateChild::default(),
                columns_group: TemplateChild::default(),
                constraints_group: TemplateChild::default(),
                indexes_group: TemplateChild::default(),
                preview_header_label: TemplateChild::default(),
                inspector_preview_section: TemplateChild::default(),
                preview_grid_scroller: TemplateChild::default(),
                refresh_sessions_button: TemplateChild::default(),
                performance_status_label: TemplateChild::default(),
                performance_refresh_button: TemplateChild::default(),
                performance_metrics_grid: TemplateChild::default(),
                performance_indexes_grid: TemplateChild::default(),
                auto_refresh_sessions_toggle: TemplateChild::default(),
                sessions_status_label: TemplateChild::default(),
                sessions_table_scroller: TemplateChild::default(),
                clear_history_button: TemplateChild::default(),
                history_search_entry: TemplateChild::default(),
                history_status_filter: TemplateChild::default(),
                history_group: TemplateChild::default(),
                sql_catalog: SqlCompletionCatalog::new(),
                cancel_sql_button: RefCell::new(None),
                active_config: RefCell::new(None),
                active_password: RefCell::new(None),
                active_session: RefCell::new(None),
                is_connected: Cell::new(false),
                is_connecting: Cell::new(false),
                is_reconnecting: Cell::new(false),
                connection_attempt_id: Cell::new(0),
                pending_connection_target: RefCell::new(None),
                last_conn_error: RefCell::new(None),
                all_schemas: RefCell::new(Vec::new()),
                selected_schema: RefCell::new(None),
                all_relations: RefCell::new(Vec::new()),
                inspected_relation: RefCell::new(None),
                expanded_schemas: RefCell::new(std::collections::HashSet::new()),
                explorer_request_id: Cell::new(0),
                inspector_request_id: Cell::new(0),
                relation_metadata_loading: Cell::new(false),
                preview_result: RefCell::new(None),
                preview_sort: Cell::new(None),
                exact_count_row: RefCell::new(None),
                exact_count_button: RefCell::new(None),
                exact_count_in_flight: Cell::new(false),
                exact_count_cancel_requested: Cell::new(false),
                exact_count_generation: Cell::new(0),
                sql_query_in_flight: Cell::new(false),
                history_entries: RefCell::new(Vec::new()),
                conn_row: RefCell::new(None),
                schema_expander_rows: RefCell::new(Vec::new()),
                schema_empty_row: RefCell::new(None),
                overview_rows: RefCell::new(Vec::new()),
                column_rows: RefCell::new(Vec::new()),
                constraint_rows: RefCell::new(Vec::new()),
                index_rows: RefCell::new(Vec::new()),
                session_store: RefCell::new(None),
                session_last_refreshed: RefCell::new(None),
                session_refresh_in_flight: Cell::new(false),
                editor_zoom_scroll: Cell::new(0.0),
                editor_controller: RefCell::new(None),
                performance_rows: RefCell::new(Vec::new()),
                history_rows: RefCell::new(Vec::new()),
                session_timer: RefCell::new(None),
                search_debounce_timer: RefCell::new(None),
                initial_split_applied: Cell::new(false),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PgwatchWindow {
        const NAME: &'static str = "PgwatchWindow";
        type Type = super::PgwatchWindow;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            sourceview5::View::ensure_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PgwatchWindow {
        fn constructed(&self) {
            self.parent_constructed();
            install_css();
            let obj = self.obj();

            self.sql_text_view.add_css_class("pg-editor-view");
            self.sql_text_view.buffer().set_enable_undo(true);
            let editor_ctrl = attach_sql_editor(
                &self.sql_editor_container,
                &self.sql_text_view,
                self.sql_catalog.clone(),
            );
            *self.editor_controller.borrow_mut() = Some(editor_ctrl);
            let editor_settings = load_settings();
            obj.apply_editor_line_numbers(editor_settings.editor_line_numbers);
            obj.apply_editor_word_wrap(editor_settings.editor_word_wrap);
            obj.apply_editor_line_spacing(
                editor_settings.editor_font_size,
                editor_settings.editor_line_height,
            );
            let font_zoom_scroll =
                gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
            font_zoom_scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
            font_zoom_scroll.connect_scroll(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |controller, _, dy| {
                    if !controller
                        .current_event_state()
                        .contains(gdk::ModifierType::CONTROL_MASK)
                    {
                        obj.imp().editor_zoom_scroll.set(0.0);
                        return glib::Propagation::Proceed;
                    }

                    let imp = obj.imp();
                    let mut accumulated = imp.editor_zoom_scroll.get() + dy;
                    while accumulated.abs() >= 1.0 {
                        let delta = if accumulated < 0.0 { 1 } else { -1 };
                        obj.adjust_editor_font_size(delta);
                        accumulated += if accumulated < 0.0 { 1.0 } else { -1.0 };
                    }
                    imp.editor_zoom_scroll.set(accumulated);
                    glib::Propagation::Stop
                }
            ));
            self.sql_text_view.add_controller(font_zoom_scroll);
            obj.show_empty_result_state();
            obj.setup_sessions_table();
            self.refresh_sessions_button.set_sensitive(false);

            self.query_status_pill.add_css_class("pg-pill");
            self.query_status_pill.add_css_class("pg-pill-accent");
            self.run_sql_button.set_tooltip_text(Some(
                "Run Query (Ctrl+Enter — runs selection if highlighted)",
            ));

            // Insert live Cancel button right next to Run Query (hidden until a query runs)
            let cancel_btn = gtk::Button::builder()
                .label("Cancel")
                .tooltip_text("Cancel the currently running PostgreSQL query")
                .visible(false)
                .build();
            cancel_btn.add_css_class("destructive-action");
            if let Some(action_bar) = self.run_sql_button.parent().and_downcast::<gtk::Box>() {
                action_bar.insert_child_after(&cancel_btn, Some(&*self.run_sql_button));
            }
            cancel_btn.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |btn| {
                    let Some(session) = obj.imp().active_session.borrow().clone() else {
                        return;
                    };
                    btn.set_sensitive(false);
                    obj.set_status_pill("Cancelling...", "pg-pill-warning");
                    let obj_cb = obj.clone();
                    glib::spawn_future_local(async move {
                        let handle = gio::spawn_blocking(move || session.cancel_query_blocking());
                        match handle.await {
                            Ok(Ok(())) => {
                                obj_cb
                                    .imp()
                                    .toast_overlay
                                    .add_toast(adw::Toast::new("Cancellation requested"));
                            }
                            Ok(Err(err)) => {
                                obj_cb
                                    .imp()
                                    .toast_overlay
                                    .add_toast(adw::Toast::new(&format!(
                                        "Cancellation failed: {err}"
                                    )));
                            }
                            Err(_) => {}
                        }
                    });
                }
            ));
            *self.cancel_sql_button.borrow_mut() = Some(cancel_btn);

            let saved = load_settings().saved_connection;
            *self.active_config.borrow_mut() = Some(saved.config);

            obj.apply_monitor_refresh_setting(load_settings().monitor_refresh_seconds);
            obj.configure_responsive_layout();
            obj.render_connection_status();
            let history_statuses =
                gtk::StringList::new(&["All statuses", "Success", "Failed", "Cancelled"]);
            self.history_status_filter
                .set_model(Some(&history_statuses));
            obj.render_history();
            obj.update_compact_workspace_title();

            self.workspace_stack
                .connect_visible_child_name_notify(glib::clone!(
                    #[weak]
                    obj,
                    move |_| {
                        obj.update_compact_workspace_title();
                    }
                ));

            self.sql_output_paned.connect_realize(glib::clone!(
                #[weak]
                obj,
                move |paned| {
                    obj.schedule_initial_split(paned);
                }
            ));

            self.connection_status_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.open_connection_dialog();
                }
            ));

            self.empty_connect_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.open_connection_dialog();
                }
            ));

            self.refresh_schema_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.refresh_schemas_async();
                }
            ));

            self.sidebar_search_entry
                .connect_search_changed(glib::clone!(
                    #[weak]
                    obj,
                    move |_| {
                        obj.schedule_sidebar_filter();
                    }
                ));

            self.run_sql_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.run_sql_statements();
                }
            ));

            let key_ctrl = gtk::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, state| {
                    if state.contains(gdk::ModifierType::CONTROL_MASK)
                        && (key == gdk::Key::plus
                            || key == gdk::Key::equal
                            || key == gdk::Key::KP_Add
                            || key == gdk::Key::KP_Equal)
                    {
                        obj.adjust_editor_font_size(1);
                        return glib::Propagation::Stop;
                    }
                    if state.contains(gdk::ModifierType::CONTROL_MASK)
                        && (key == gdk::Key::minus || key == gdk::Key::KP_Subtract)
                    {
                        obj.adjust_editor_font_size(-1);
                        return glib::Propagation::Stop;
                    }
                    if state.contains(gdk::ModifierType::CONTROL_MASK)
                        && state.contains(gdk::ModifierType::SHIFT_MASK)
                        && (key == gdk::Key::Return || key == gdk::Key::KP_Enter)
                    {
                        obj.run_statement_at_cursor();
                        return glib::Propagation::Stop;
                    }
                    if state.contains(gdk::ModifierType::CONTROL_MASK)
                        && (key == gdk::Key::Return || key == gdk::Key::KP_Enter)
                    {
                        obj.run_sql_statements();
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                }
            ));
            self.sql_text_view.add_controller(key_ctrl);

            self.explain_sql_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.imp().sql_more_button.popdown();
                    obj.run_explain_async();
                }
            ));

            self.format_sql_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.imp().sql_more_button.popdown();
                    let ctrl = obj.imp().editor_controller.borrow().clone();
                    if let Some(ctrl) = ctrl {
                        ctrl.format_sql_buffer();
                    }
                }
            ));

            self.sample_sql_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.imp().sql_more_button.popdown();
                    let sample = if let Some(rel) = obj.imp().inspected_relation.borrow().as_ref() {
                        format!(
                            "SELECT *\nFROM \"{}\".\"{}\"\nLIMIT 100;",
                            rel.schema.replace('"', "\"\""),
                            rel.name.replace('"', "\"\"")
                        )
                    } else {
                        "SELECT\n  current_database() AS db,\n  current_user AS role,\n  version() AS server_version;".to_string()
                    };
                    obj.replace_editor_text(&sample);
                }
            ));

            self.clear_sql_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.imp().sql_more_button.popdown();
                    obj.replace_editor_text("");
                    obj.show_empty_result_state();
                    obj.set_status_pill("Cleared", "pg-pill-accent");
                }
            ));

            self.open_in_sql_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    let Some(rel) = obj.imp().inspected_relation.borrow().clone() else {
                        return;
                    };
                    let sql = format!(
                        "SELECT *\nFROM \"{}\".\"{}\"\nLIMIT 100;",
                        rel.schema.replace('"', "\"\""),
                        rel.name.replace('"', "\"\"")
                    );
                    obj.replace_editor_text(&sql);
                    obj.imp().workspace_stack.set_visible_child_name("sql");
                    obj.run_sql_statements();
                }
            ));

            self.refresh_sessions_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.refresh_sessions_async();
                }
            ));

            self.performance_refresh_button
                .connect_clicked(glib::clone!(
                    #[weak]
                    obj,
                    move |_| obj.refresh_performance_async()
                ));

            self.auto_refresh_sessions_toggle
                .connect_toggled(glib::clone!(
                    #[weak]
                    obj,
                    move |btn| {
                        obj.set_session_auto_refresh(btn.is_active());
                    }
                ));

            self.clear_history_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    if obj.imp().history_entries.borrow().is_empty() {
                        return;
                    }
                    let dialog = adw::AlertDialog::builder()
                        .heading("Clear query history?")
                        .body("This removes query history from the current session.")
                        .build();
                    dialog.add_response("cancel", "Keep History");
                    dialog.add_response("clear", "Clear History");
                    dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
                    dialog.set_default_response(Some("cancel"));
                    dialog.set_close_response("cancel");
                    dialog.connect_response(
                        None,
                        glib::clone!(
                            #[weak]
                            obj,
                            move |_, response| {
                                if response == "clear" {
                                    obj.imp().history_entries.borrow_mut().clear();
                                    obj.imp().history_search_entry.set_text("");
                                    obj.imp().history_status_filter.set_selected(0);
                                    obj.render_history();
                                    obj.imp()
                                        .toast_overlay
                                        .add_toast(adw::Toast::new("Query history cleared"));
                                }
                            }
                        ),
                    );
                    dialog.present(Some(&obj));
                }
            ));

            self.history_search_entry
                .connect_search_changed(glib::clone!(
                    #[weak]
                    obj,
                    move |_| obj.render_history()
                ));
            self.history_status_filter
                .connect_selected_notify(glib::clone!(
                    #[weak]
                    obj,
                    move |_| obj.render_history()
                ));

            self.workspace_stack
                .connect_visible_child_name_notify(glib::clone!(
                    #[weak]
                    obj,
                    move |stack| match stack.visible_child_name().as_deref() {
                        Some("sql") => {
                            let paned = obj.imp().sql_output_paned.get();
                            obj.schedule_initial_split(&paned);
                        }
                        Some("inspector") => {
                            obj.update_preview_scroller_height();
                        }
                        Some("sessions") => {
                            obj.refresh_sessions_async();
                            if obj.imp().auto_refresh_sessions_toggle.is_active() {
                                obj.start_session_auto_refresh_timer();
                            }
                        }
                        Some("performance") => obj.refresh_performance_async(),
                        Some("history") => {
                            obj.render_history();
                        }
                        _ => obj.stop_session_auto_refresh_timer(),
                    }
                ));
        }

        fn dispose(&self) {
            if let Some(id) = self.session_timer.borrow_mut().take() {
                id.remove();
            }
            if let Some(id) = self.search_debounce_timer.borrow_mut().take() {
                id.remove();
            }
            *self.active_session.borrow_mut() = None;
        }
    }

    impl WidgetImpl for PgwatchWindow {}
    impl WindowImpl for PgwatchWindow {}
    impl ApplicationWindowImpl for PgwatchWindow {}
    impl AdwApplicationWindowImpl for PgwatchWindow {}
}

glib::wrapper! {
    pub struct PgwatchWindow(ObjectSubclass<imp::PgwatchWindow>)
        @extends gtk::Widget, gtk::Window, gtk::ApplicationWindow, adw::ApplicationWindow,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl PgwatchWindow {
    fn configure_responsive_layout(&self) {
        // Keep workspace navigation usable before the header switcher runs out
        // of room; collapse the database sidebar only on genuinely narrow windows.
        for (condition, collapse_sidebar) in
            [("max-width: 1050px", false), ("max-width: 800px", true)]
        {
            let breakpoint = adw::Breakpoint::new(
                adw::BreakpointCondition::parse(condition).expect("valid window breakpoint"),
            );
            let compact_title = "compact".to_value();
            let reveal_switcher = true.to_value();
            breakpoint.add_setter(
                &*self.imp().workspace_title_stack,
                "visible-child-name",
                Some(&compact_title),
            );
            breakpoint.add_setter(
                &*self.imp().workspace_switcher_bar,
                "reveal",
                Some(&reveal_switcher),
            );
            if collapse_sidebar {
                let collapsed = true.to_value();
                let show_content = true.to_value();
                breakpoint.add_setter(&*self.imp().split_view, "collapsed", Some(&collapsed));
                breakpoint.add_setter(&*self.imp().split_view, "show-content", Some(&show_content));
            }
            self.add_breakpoint(breakpoint);
        }

        let wide = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("min-width: 1051px")
                .expect("valid wide window breakpoint"),
        );
        let wide_title = "switcher".to_value();
        let hide_switcher_bar = false.to_value();
        let expanded = false.to_value();
        wide.add_setter(
            &*self.imp().workspace_title_stack,
            "visible-child-name",
            Some(&wide_title),
        );
        wide.add_setter(
            &*self.imp().workspace_switcher_bar,
            "reveal",
            Some(&hide_switcher_bar),
        );
        wide.add_setter(&*self.imp().split_view, "collapsed", Some(&expanded));
        self.add_breakpoint(wide);
    }

    pub fn new<P: IsA<gtk::Application>>(application: &P) -> Self {
        glib::Object::builder()
            .property("application", application)
            .build()
    }

    fn update_compact_workspace_title(&self) {
        let title = match self.imp().workspace_stack.visible_child_name().as_deref() {
            Some("inspector") => "Tables",
            Some("sessions") => "Sessions & Locks",
            Some("performance") => "Performance",
            Some("history") => "History",
            _ => "SQL Editor",
        };
        self.imp().workspace_title.set_title(title);
    }

    fn show_empty_result_state(&self) {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_halign(gtk::Align::Center);
        content.set_valign(gtk::Align::Center);
        content.set_hexpand(true);
        content.set_vexpand(true);

        let title = gtk::Label::new(Some("Ready to Run SQL"));
        title.add_css_class("title-3");
        content.append(&title);

        let description = gtk::Label::new(Some(
            "Write a query above and press Run Query (Ctrl+Enter), or click ▶ on any table in the sidebar.",
        ));
        description.set_wrap(true);
        description.set_justify(gtk::Justification::Center);
        description.set_max_width_chars(64);
        description.add_css_class("dim-label");
        content.append(&description);

        self.imp().query_result_scroller.set_child(Some(&content));
    }

    fn show_query_cancelled_state(&self) {
        let status = adw::StatusPage::builder()
            .icon_name("process-stop-symbolic")
            .title("Query cancelled")
            .description("The running PostgreSQL statement was cancelled.")
            .vexpand(true)
            .hexpand(true)
            .build();
        status.add_css_class("compact");
        self.imp().query_result_scroller.set_child(Some(&status));
    }

    fn show_query_loading_state(&self, message: &str) {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_halign(gtk::Align::Center);
        content.set_valign(gtk::Align::Center);
        content.set_hexpand(true);
        content.set_vexpand(true);

        let spinner = gtk::Spinner::new();
        spinner.start();
        spinner.set_halign(gtk::Align::Center);
        let label = gtk::Label::new(Some(message));
        label.add_css_class("dim-label");
        content.append(&spinner);
        content.append(&label);
        self.imp().query_result_scroller.set_child(Some(&content));
    }

    fn show_query_error_state(&self, message: &str) {
        let status = adw::StatusPage::builder()
            .icon_name("dialog-error-symbolic")
            .title("Query failed")
            .description("PostgreSQL returned an error for this statement.")
            .vexpand(true)
            .hexpand(true)
            .build();
        status.add_css_class("compact");
        let detail = gtk::Label::new(Some(message));
        detail.set_xalign(0.0);
        detail.set_wrap(true);
        detail.set_selectable(true);
        detail.set_max_width_chars(88);
        detail.add_css_class("dim-label");
        let details = gtk::Box::new(gtk::Orientation::Vertical, 8);
        details.set_halign(gtk::Align::Center);
        details.set_margin_start(24);
        details.set_margin_end(24);
        details.set_margin_bottom(16);
        details.append(&detail);
        status.set_child(Some(&details));
        self.imp().query_result_scroller.set_child(Some(&status));
    }

    fn set_query_running(&self, running: bool) {
        let imp = self.imp();
        imp.sql_query_in_flight.set(running);
        imp.run_sql_button.set_sensitive(!running);
        if let Some(ref cancel_btn) = *imp.cancel_sql_button.borrow() {
            cancel_btn.set_visible(running);
            cancel_btn.set_sensitive(running);
        }
    }

    fn update_preview_scroller_height(&self) {
        let win_h = self.height().max(600) as f64;
        let max_preview_h = (win_h * 0.42).clamp(180.0, 520.0).round() as i32;
        let scroller = &self.imp().preview_grid_scroller;
        scroller.set_min_content_height(180);
        scroller.set_max_content_height(max_preview_h);
        scroller.set_propagate_natural_height(true);
    }

    fn record_history(
        &self,
        sql: String,
        summary: String,
        duration: Option<String>,
        status: HistoryStatus,
    ) {
        let entry = QueryHistoryEntry {
            sql: redact_sensitive_sql(&sql),
            timestamp: current_local_timestamp(),
            summary: redact_sensitive_sql(&summary),
            duration,
            status,
        };
        let mut entries = self.imp().history_entries.borrow_mut();
        entries.insert(0, entry);
        if entries.len() > MAX_HISTORY_ITEMS {
            entries.truncate(MAX_HISTORY_ITEMS);
        }
        drop(entries);
        self.render_history();
    }

    fn render_history(&self) {
        let imp = self.imp();
        for row in imp.history_rows.borrow_mut().drain(..) {
            imp.history_group.remove(&row);
        }

        let entries = imp.history_entries.borrow();
        let query = imp.history_search_entry.text().trim().to_lowercase();
        let status_filter = match imp.history_status_filter.selected() {
            1 => Some(HistoryStatus::Success),
            2 => Some(HistoryStatus::Failed),
            3 => Some(HistoryStatus::Cancelled),
            _ => None,
        };
        let matching_entries = entries
            .iter()
            .filter(|entry| history_entry_matches(entry, &query, status_filter))
            .collect::<Vec<_>>();
        imp.history_group.set_title(&format!(
            "This Session · Query History ({} of {})",
            matching_entries.len(),
            entries.len()
        ));

        if matching_entries.is_empty() {
            let empty_row = adw::ActionRow::builder()
                .title(if entries.is_empty() {
                    "No queries run yet"
                } else {
                    "No queries match these filters"
                })
                .subtitle(if entries.is_empty() {
                    "Executed SQL statements and EXPLAIN plans from this session appear here."
                } else {
                    "Change the search text or status filter to see more history."
                })
                .use_markup(false)
                .activatable(false)
                .build();
            imp.history_group.add(&empty_row);
            imp.history_rows.borrow_mut().push(empty_row.upcast());
            return;
        }

        let is_dark = adw::StyleManager::default().is_dark();
        let sql_lang = sourceview5::LanguageManager::default().language("sql");
        let scheme_mgr = sourceview5::StyleSchemeManager::default();
        let scheme = scheme_mgr
            .scheme(if is_dark { "Adwaita-dark" } else { "Adwaita" })
            .or_else(|| scheme_mgr.scheme(if is_dark { "classic-dark" } else { "classic" }));

        for entry in matching_entries {
            let duration = entry
                .duration
                .as_deref()
                .map(|duration| format!(" · {duration}"))
                .unwrap_or_default();
            let compact_summary = sql_preview(&entry.summary, 110);
            let row = adw::ExpanderRow::builder()
                .title(sql_preview(&entry.sql, 120))
                .title_lines(1)
                .subtitle(format!("{} · {compact_summary}{duration}", entry.timestamp))
                .subtitle_lines(1)
                .use_markup(false)
                .build();
            row.add_css_class("pg-history-row");

            let actions_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            actions_box.set_valign(gtk::Align::Center);

            let sql_to_run = entry.sql.clone();
            let load_button = gtk::Button::with_label("Load");
            load_button.add_css_class("flat");
            load_button.set_valign(gtk::Align::Center);
            load_button.set_tooltip_text(Some(
                "Load the redacted SQL into the editor for review; it will not run automatically",
            ));
            let obj = self.clone();
            load_button.connect_clicked(move |_| {
                obj.replace_editor_text(&sql_to_run);
                obj.imp().workspace_stack.set_visible_child_name("sql");
                obj.imp().sql_text_view.grab_focus();
                obj.imp().toast_overlay.add_toast(adw::Toast::new(
                    "Loaded redacted SQL. Review it before running.",
                ));
            });

            let sql_to_copy = entry.sql.clone();
            let copy_button = gtk::Button::with_label("Copy");
            copy_button.add_css_class("flat");
            copy_button.set_valign(gtk::Align::Center);
            copy_button.set_tooltip_text(Some("Copy the redacted SQL to the clipboard"));
            let obj = self.clone();
            copy_button.connect_clicked(move |_| {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&sql_to_copy);
                    obj.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new("Redacted query copied"));
                } else {
                    obj.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new("Could not access the system clipboard"));
                }
            });

            let badge = gtk::Label::new(Some(entry.status.label()));
            badge.set_xalign(0.5);
            badge.add_css_class("pg-pill");
            badge.add_css_class("pg-history-status");
            badge.add_css_class(entry.status.css_class());
            badge.set_valign(gtk::Align::Center);

            actions_box.append(&load_button);
            actions_box.append(&copy_button);
            actions_box.append(&badge);
            row.add_suffix(&actions_box);

            let sql_buf = sourceview5::Buffer::new(None);
            sql_buf.set_highlight_syntax(true);
            if let Some(ref lang) = sql_lang {
                sql_buf.set_language(Some(lang));
            }
            if let Some(ref s) = scheme {
                sql_buf.set_style_scheme(Some(s));
            }
            let text_buf: &gtk::TextBuffer = sql_buf.upcast_ref();
            text_buf.set_text(&entry.sql);

            let sql_view = sourceview5::View::with_buffer(&sql_buf);
            sql_view.set_editable(false);
            sql_view.set_monospace(true);
            sql_view.set_wrap_mode(gtk::WrapMode::WordChar);
            sql_view.set_top_margin(8);
            sql_view.set_bottom_margin(8);
            sql_view.set_left_margin(10);
            sql_view.set_right_margin(10);
            sql_view.add_css_class("pg-editor-view");

            let sql_scroller = gtk::ScrolledWindow::builder()
                .min_content_height(48)
                .max_content_height(200)
                .child(&sql_view)
                .build();
            let sql_frame = gtk::Frame::builder()
                .margin_top(8)
                .margin_bottom(4)
                .margin_start(12)
                .margin_end(12)
                .child(&sql_scroller)
                .build();
            row.add_row(&sql_frame);

            let summary_row = adw::ActionRow::builder()
                .title("Result")
                .subtitle(entry.summary.clone())
                .subtitle_lines(0)
                .subtitle_selectable(true)
                .use_markup(false)
                .activatable(false)
                .build();
            row.add_row(&summary_row);

            imp.history_group.add(&row);
            imp.history_rows.borrow_mut().push(row.upcast());
        }
    }

    fn schedule_initial_split(&self, paned: &gtk::Paned) {
        if self.imp().initial_split_applied.get() {
            return;
        }
        let obj = self.clone();
        let paned_clone = paned.clone();
        glib::idle_add_local_once(move || {
            if obj.imp().initial_split_applied.get() {
                return;
            }
            let h = paned_clone.height();
            if h > 100 {
                obj.imp().initial_split_applied.set(true);
                let editor_px = ((h as f64) * 0.48).round() as i32;
                paned_clone.set_position(editor_px);
            }
        });
    }

    fn set_status_pill(&self, text: &str, class: &str) {
        let pill = &self.imp().query_status_pill;
        pill.set_text(text);
        pill.set_visible(true);
        for c in [
            "pg-pill-accent",
            "pg-pill-success",
            "pg-pill-warning",
            "pg-pill-error",
        ] {
            pill.remove_css_class(c);
        }
        pill.add_css_class(class);
    }

    fn adjust_editor_font_size(&self, delta: i32) {
        let mut settings = load_settings();
        let next_size = (settings.editor_font_size as i32 + delta).clamp(10, 26) as u32;
        if next_size == settings.editor_font_size {
            return;
        }
        settings.editor_font_size = next_size;
        crate::settings::apply_editor_font(
            settings.editor_font_family,
            next_size,
            settings.editor_line_height,
        );
        self.apply_editor_line_spacing(next_size, settings.editor_line_height);
        self.refresh_editor_gutter();
        if let Err(error) = crate::settings::save_settings(&settings) {
            eprintln!("PgWatch editor font preference could not be saved: {error}");
        }
    }

    pub fn apply_editor_line_spacing(&self, font_size_px: u32, line_height: f64) {
        let (above, below) = crate::settings::editor_line_padding(font_size_px, line_height);
        self.imp().sql_text_view.set_pixels_above_lines(above);
        self.imp().sql_text_view.set_pixels_below_lines(below);
    }

    pub fn apply_editor_line_numbers(&self, enabled: bool) {
        self.imp().sql_text_view.set_show_line_numbers(enabled);
    }

    pub fn apply_editor_word_wrap(&self, enabled: bool) {
        self.imp().sql_text_view.set_wrap_mode(if enabled {
            gtk::WrapMode::WordChar
        } else {
            gtk::WrapMode::None
        });
    }

    pub fn refresh_editor_gutter(&self) {
        self.imp().sql_text_view.queue_draw();
    }

    fn setup_sessions_table(&self) {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
        view.set_hexpand(true);
        view.set_vexpand(true);
        view.set_show_column_separators(true);
        view.set_show_row_separators(true);
        view.add_css_class("data-table");
        view.add_css_class("pg-result-view");

        let sort_model = gtk::SortListModel::new(Some(store.clone()), view.sorter());
        let selection = gtk::SingleSelection::new(Some(sort_model.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);
        view.set_model(Some(&selection));

        for column_kind in [
            SessionColumn::Pid,
            SessionColumn::State,
            SessionColumn::User,
            SessionColumn::Database,
            SessionColumn::Duration,
            SessionColumn::WaitEvent,
            SessionColumn::Locks,
            SessionColumn::Query,
        ] {
            let factory = session_column_factory(column_kind);
            let column = gtk::ColumnViewColumn::new(Some(column_kind.title()), Some(factory));
            if column_kind.width() > 0 {
                column.set_fixed_width(column_kind.width());
            }
            column.set_resizable(true);
            column.set_expand(matches!(column_kind, SessionColumn::Query));

            let sorter = gtk::CustomSorter::new(move |a, b| {
                let Some(a_box) = a.downcast_ref::<glib::BoxedAnyObject>() else {
                    return gtk::Ordering::Equal;
                };
                let Some(b_box) = b.downcast_ref::<glib::BoxedAnyObject>() else {
                    return gtk::Ordering::Equal;
                };
                let a_row = a_box.borrow::<SessionTableRow>();
                let b_row = b_box.borrow::<SessionTableRow>();
                let ord = match column_kind {
                    SessionColumn::Pid => a_row.session.pid.cmp(&b_row.session.pid),
                    SessionColumn::State => session_activity_label(&a_row)
                        .cmp(&session_activity_label(&b_row)),
                    SessionColumn::User => a_row.session.user.cmp(&b_row.session.user),
                    SessionColumn::Database => {
                        a_row.session.database.cmp(&b_row.session.database)
                    }
                    SessionColumn::Duration => a_row
                        .session
                        .duration_ms
                        .unwrap_or(-1)
                        .cmp(&b_row.session.duration_ms.unwrap_or(-1)),
                    SessionColumn::WaitEvent => a_row
                        .session
                        .wait_event
                        .as_deref()
                        .unwrap_or("")
                        .cmp(b_row.session.wait_event.as_deref().unwrap_or("")),
                    SessionColumn::Locks => (a_row.session.blocked_by_pids.len()
                        + a_row.blocking_pids.len())
                    .cmp(&(b_row.session.blocked_by_pids.len() + b_row.blocking_pids.len())),
                    SessionColumn::Query => a_row
                        .session
                        .query
                        .as_deref()
                        .unwrap_or("")
                        .cmp(b_row.session.query.as_deref().unwrap_or("")),
                };
                ord.into()
            });
            column.set_sorter(Some(&sorter));
            view.append_column(&column);
        }

        let win_weak = self.downgrade();
        let selection_for_activate = selection.clone();
        view.connect_activate(move |_, pos| {
            let Some(item) = selection_for_activate
                .item(pos)
                .and_downcast::<glib::BoxedAnyObject>()
            else {
                return;
            };
            let row = item.borrow::<SessionTableRow>().clone();
            if let Some(win) = win_weak.upgrade() {
                open_session_inspector_dialog(&win, &row);
            }
        });

        self.imp().sessions_table_scroller.set_child(Some(&view));
        *self.imp().session_store.borrow_mut() = Some(store);
    }

    fn set_sessions_status(&self, text: &str, class: &str) {
        let label = &self.imp().sessions_status_label;
        label.set_text(text);
        for existing in ["dim-label", "success", "warning", "error"] {
            label.remove_css_class(existing);
        }
        label.add_css_class(class);
    }

    fn reset_sessions_monitoring_status(&self) {
        *self.imp().session_last_refreshed.borrow_mut() = None;
        if let Some(store) = self.imp().session_store.borrow().as_ref() {
            store.remove_all();
        }
        self.set_sessions_status(
            "Monitoring status will be checked when Sessions & Locks is opened.",
            "dim-label",
        );
    }

    fn set_session_auto_refresh(&self, enabled: bool) {
        let imp = self.imp();
        self.stop_session_auto_refresh_timer();

        if enabled && imp.is_connected.get() {
            if imp.workspace_stack.visible_child_name().as_deref() == Some("sessions") {
                self.refresh_sessions_async();
                self.start_session_auto_refresh_timer();
            }
            imp.toast_overlay
                .add_toast(adw::Toast::new("Auto-refresh enabled for Sessions & Locks"));
        } else if enabled {
            imp.auto_refresh_sessions_toggle.set_active(false);
        }
    }

    fn start_session_auto_refresh_timer(&self) {
        let imp = self.imp();
        if imp.session_timer.borrow().is_some()
            || !imp.is_connected.get()
            || !imp.auto_refresh_sessions_toggle.is_active()
            || imp.workspace_stack.visible_child_name().as_deref() != Some("sessions")
        {
            return;
        }

        let obj = self.clone();
        let seconds = load_settings().monitor_refresh_seconds;
        let id = glib::timeout_add_local(Duration::from_secs(u64::from(seconds)), move || {
            let imp = obj.imp();
            if !imp.is_connected.get()
                || !imp.auto_refresh_sessions_toggle.is_active()
                || imp.workspace_stack.visible_child_name().as_deref() != Some("sessions")
            {
                imp.session_timer.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            obj.refresh_sessions_async();
            glib::ControlFlow::Continue
        });
        *imp.session_timer.borrow_mut() = Some(id);
    }

    fn stop_session_auto_refresh_timer(&self) {
        if let Some(id) = self.imp().session_timer.borrow_mut().take() {
            id.remove();
        }
    }

    pub(crate) fn apply_monitor_refresh_setting(&self, seconds: u32) {
        self.imp()
            .auto_refresh_sessions_toggle
            .set_label(&format!("Auto-Refresh ({seconds}s)"));
        self.imp()
            .auto_refresh_sessions_toggle
            .set_tooltip_text(Some(&format!(
            "Refresh session and lock information every {seconds} seconds while this page is open"
        )));
        self.stop_session_auto_refresh_timer();
        self.start_session_auto_refresh_timer();
    }

    fn set_performance_status(&self, text: &str, class: &str) {
        let label = &self.imp().performance_status_label;
        label.set_text(text);
        for existing in ["dim-label", "success", "warning", "error"] {
            label.remove_css_class(existing);
        }
        label.add_css_class(class);
    }

    fn clear_performance_rows(&self) {
        for (grid, child) in self.imp().performance_rows.borrow_mut().drain(..) {
            grid.remove(&child);
        }
    }

    fn add_performance_row(
        &self,
        grid: &gtk::FlowBox,
        title: &str,
        value: Option<String>,
        subtitle: Option<String>,
    ) {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("pg-metric-card");
        card.set_hexpand(true);
        card.set_size_request(168, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_margin_top(14);
        content.set_margin_bottom(14);
        content.set_margin_start(14);
        content.set_margin_end(14);

        let title_label = gtk::Label::new(Some(title));
        title_label.set_xalign(0.0);
        title_label.set_wrap(true);
        title_label.add_css_class("dim-label");
        content.append(&title_label);

        if let Some(value) = value {
            let value_label = gtk::Label::new(Some(&value));
            value_label.set_xalign(0.0);
            value_label.set_wrap(true);
            value_label.set_selectable(true);
            value_label.add_css_class("title-2");
            content.append(&value_label);
        }
        if let Some(subtitle) = subtitle {
            let subtitle_label = gtk::Label::new(Some(&subtitle));
            subtitle_label.set_xalign(0.0);
            subtitle_label.set_wrap(true);
            subtitle_label.add_css_class("dim-label");
            content.append(&subtitle_label);
        }
        card.append(&content);
        let child = gtk::FlowBoxChild::new();
        child.set_child(Some(&card));
        grid.insert(&child, -1);
        self.imp()
            .performance_rows
            .borrow_mut()
            .push((grid.clone(), child));
    }

    fn refresh_performance_async(&self) {
        let imp = self.imp();
        if !imp.is_connected.get() {
            self.clear_performance_rows();
            self.set_performance_status(
                "Connect to PostgreSQL to load performance statistics.",
                "dim-label",
            );
            return;
        }
        let Some(session) = imp.active_session.borrow().clone() else {
            self.clear_performance_rows();
            self.set_performance_status("The PostgreSQL session is not available.", "warning");
            return;
        };

        imp.performance_refresh_button.set_label("Refreshing…");
        imp.performance_refresh_button.set_sensitive(false);
        self.set_performance_status("Refreshing lightweight PostgreSQL statistics…", "dim-label");
        let obj = self.clone();
        glib::spawn_future_local(async move {
            let handle =
                gio::spawn_blocking(move || session.database_performance_overview_blocking());
            match handle.await {
                Ok(Ok(overview)) => obj.render_performance_overview(&overview),
                Ok(Err(error)) => {
                    let password = obj.imp().active_password.borrow().clone();
                    let error = redact_known_secret(&error, password.as_deref());
                    let message = if obj.imp().performance_rows.borrow().is_empty() {
                        format!("Could not load performance statistics: {error}")
                    } else {
                        format!("Refresh failed; showing the previous snapshot. {error}")
                    };
                    obj.set_performance_status(&message, "error");
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(
                        "Performance statistics could not be refreshed",
                    ));
                }
                Err(error) => {
                    let message = if obj.imp().performance_rows.borrow().is_empty() {
                        format!("The statistics worker failed: {error:?}")
                    } else {
                        format!("Refresh failed; showing the previous snapshot. {error:?}")
                    };
                    obj.set_performance_status(&message, "error");
                }
            }
            obj.imp().performance_refresh_button.set_label("Refresh");
            obj.imp().performance_refresh_button.set_sensitive(true);
        });
    }

    fn render_performance_overview(&self, overview: &DatabasePerformanceOverview) {
        self.clear_performance_rows();
        let reset_time = overview.stats_reset_at.as_deref().unwrap_or("not reported");
        let imp = self.imp();
        let metrics_grid = imp.performance_metrics_grid.get();
        let indexes_grid = imp.performance_indexes_grid.get();

        self.add_performance_row(
            &metrics_grid,
            "Database size",
            Some(format_bytes(overview.database_size_bytes)),
            None,
        );
        self.add_performance_row(
            &metrics_grid,
            "User tables",
            Some(overview.user_tables.to_string()),
            None,
        );
        self.add_performance_row(
            &metrics_grid,
            "Estimated user-table rows",
            Some(format!("~{}", overview.estimated_table_rows)),
            Some("Catalog estimate; not an exact count.".into()),
        );
        self.add_performance_row(
            &metrics_grid,
            "Visible connections",
            Some(overview.connections.to_string()),
            None,
        );
        self.add_performance_row(
            &metrics_grid,
            "Active queries",
            Some(overview.active_queries.to_string()),
            None,
        );
        self.add_performance_row(
            &metrics_grid,
            "Transactions older than 5 minutes",
            Some(overview.long_running_transactions.to_string()),
            None,
        );
        self.add_performance_row(
            &indexes_grid,
            "Table scans since statistics reset",
            Some(format!(
                "{} sequential · {} index",
                overview.sequential_table_scans, overview.index_table_scans
            )),
            Some("Counts are cumulative since the statistics reset.".into()),
        );
        self.add_performance_row(
            &indexes_grid,
            "User indexes",
            Some(overview.user_indexes.to_string()),
            None,
        );
        self.add_performance_row(
            &indexes_grid,
            "Indexes with zero recorded scans",
            Some(overview.zero_scan_indexes.to_string()),
            Some(format!("Statistics reset: {reset_time}")),
        );
        self.add_performance_row(
            &indexes_grid,
            "How to read this",
            None,
            Some("Zero scans alone do not prove that an index is unused.".into()),
        );
        self.set_performance_status(
            "Snapshot refreshed · row totals are estimates, not exact counts.",
            "dim-label",
        );
    }

    fn schedule_sidebar_filter(&self) {
        let imp = self.imp();
        if let Some(id) = imp.search_debounce_timer.borrow_mut().take() {
            id.remove();
        }
        let obj = self.clone();
        let id = glib::timeout_add_local(Duration::from_millis(120), move || {
            obj.imp().search_debounce_timer.borrow_mut().take();
            obj.apply_sidebar_filter();
            glib::ControlFlow::Break
        });
        *imp.search_debounce_timer.borrow_mut() = Some(id);
    }

    fn sql_editor_text(&self) -> String {
        let buf = self.imp().sql_text_view.buffer();
        let (start, end) = buf.bounds();
        buf.text(&start, &end, false).to_string()
    }

    fn replace_editor_text(&self, text: &str) {
        let buffer = self.imp().sql_text_view.buffer();
        buffer.begin_user_action();
        let (mut start, mut end) = buffer.bounds();
        buffer.delete(&mut start, &mut end);
        buffer.insert(&mut start, text);
        buffer.end_user_action();
    }

    fn sql_selected_or_all_text(&self) -> String {
        let buf = self.imp().sql_text_view.buffer();
        if let Some((start, end)) = buf.selection_bounds() {
            let selected = buf.text(&start, &end, false).to_string();
            if !selected.trim().is_empty() {
                buf.place_cursor(&end);
                return selected;
            }
        }
        self.sql_editor_text()
    }

    fn mark_disconnected_with_error(&self, err_msg: Option<String>) {
        let imp = self.imp();
        let password = imp.active_password.borrow().clone();
        let err_msg = err_msg.map(|message| redact_known_secret(&message, password.as_deref()));
        if imp.exact_count_in_flight.get() {
            self.cancel_exact_count_async();
        }
        let candidate_connection_in_flight =
            imp.is_connecting.get() && imp.pending_connection_target.borrow().is_some();
        imp.is_connected.set(false);
        if !candidate_connection_in_flight {
            imp.is_connecting.set(false);
            imp.is_reconnecting.set(false);
            imp.pending_connection_target.borrow_mut().take();
        }
        self.stop_session_auto_refresh_timer();
        self.set_query_running(false);
        *imp.active_session.borrow_mut() = None;
        imp.auto_refresh_sessions_toggle.set_active(false);
        *imp.last_conn_error.borrow_mut() = err_msg;
        imp.all_schemas.borrow_mut().clear();
        *imp.selected_schema.borrow_mut() = None;
        imp.all_relations.borrow_mut().clear();
        *imp.inspected_relation.borrow_mut() = None;
        imp.expanded_schemas.borrow_mut().clear();
        imp.explorer_request_id
            .set(imp.explorer_request_id.get().wrapping_add(1));
        imp.inspector_request_id
            .set(imp.inspector_request_id.get().wrapping_add(1));
        imp.relation_metadata_loading.set(false);
        imp.preview_result.borrow_mut().take();
        imp.preview_sort.set(None);
        imp.exact_count_row.borrow_mut().take();
        imp.exact_count_button.borrow_mut().take();
        imp.exact_count_in_flight.set(false);
        imp.exact_count_cancel_requested.set(false);
        imp.exact_count_generation
            .set(imp.exact_count_generation.get().wrapping_add(1));
        for row in imp.overview_rows.borrow_mut().drain(..) {
            imp.overview_group.remove(&row);
        }
        for row in imp.column_rows.borrow_mut().drain(..) {
            imp.columns_group.remove(&row);
        }
        for row in imp.constraint_rows.borrow_mut().drain(..) {
            imp.constraints_group.remove(&row);
        }
        for row in imp.index_rows.borrow_mut().drain(..) {
            imp.indexes_group.remove(&row);
        }
        imp.sql_catalog.set_schemas(Vec::new());
        imp.sql_catalog.set_relations(Vec::new());
        imp.sql_catalog.set_columns(Vec::new());
        imp.open_in_sql_button.set_sensitive(false);
        imp.query_result_scroller.set_child(None::<&gtk::Widget>);
        imp.preview_grid_scroller.set_child(None::<&gtk::Widget>);
        imp.preview_header_label.set_text("No preview available");
        let last_success = imp
            .session_last_refreshed
            .borrow()
            .as_ref()
            .map(|time| format!("Showing data from last successful refresh at {time}"))
            .unwrap_or_else(|| "No successful refresh yet".into());
        self.set_sessions_status(
            &format!("Monitoring unavailable while disconnected · {last_success}"),
            "error",
        );
        self.apply_sidebar_filter();
        self.render_connection_status();
    }

    fn observe_connection(&self, session: &PgSession) {
        let mut events = session.connection_events();
        let observed_session = session.identity();
        let obj = self.downgrade();
        glib::spawn_future_local(async move {
            let reason = match events.changed().await {
                Ok(()) => events
                    .borrow_and_update()
                    .clone()
                    .map(|failure| format!("{}: {}", failure.category, failure.message))
                    .unwrap_or_else(|| "PostgreSQL connection closed.".into()),
                Err(_) => "PostgreSQL connection closed.".into(),
            };
            let Some(obj) = obj.upgrade() else {
                return;
            };
            let password = obj.imp().active_password.borrow().clone();
            let reason = format_connection_error(&reason, password.as_deref());
            let is_active = obj
                .imp()
                .active_session
                .borrow()
                .as_ref()
                .is_some_and(|active| active.is_same_session_identity(&observed_session));
            if is_active {
                obj.imp()
                    .toast_overlay
                    .add_toast(adw::Toast::new(&format!("Connection lost: {reason}")));
                obj.mark_disconnected_with_error(Some(reason));
            }
        });
    }

    fn run_sql_statements(&self) {
        let raw_sql = self.sql_selected_or_all_text();
        self.run_sql_text(raw_sql);
    }

    fn run_statement_at_cursor(&self) {
        let stmt = self
            .imp()
            .editor_controller
            .borrow()
            .as_ref()
            .and_then(|ctrl| ctrl.statement_at_cursor())
            .unwrap_or_else(|| self.sql_selected_or_all_text());
        self.run_sql_text(stmt);
    }

    fn run_sql_text(&self, raw_sql: String) {
        if self.imp().sql_query_in_flight.get() {
            self.imp().toast_overlay.add_toast(adw::Toast::new(
                "A query is already running. Wait or cancel it first.",
            ));
            return;
        }
        if self.imp().exact_count_in_flight.get() {
            self.imp().toast_overlay.add_toast(adw::Toast::new(
                "Wait for the exact row count to finish or cancel it first.",
            ));
            return;
        }
        let Some(session) = self.imp().active_session.borrow().clone() else {
            self.imp().toast_overlay.add_toast(adw::Toast::new(
                "Not connected to PostgreSQL. Connect or test connection first.",
            ));
            return;
        };
        if !self.imp().is_connected.get() {
            self.imp().toast_overlay.add_toast(adw::Toast::new(
                "Not connected to PostgreSQL. Connect or test connection first.",
            ));
            return;
        }
        if let Some(ctrl) = self.imp().editor_controller.borrow().as_ref() {
            ctrl.clear_error_marker();
        }

        let statements = match split_sql_statements(&raw_sql) {
            Ok(stmts) if !stmts.is_empty() => stmts,
            Ok(_) => {
                self.imp()
                    .toast_overlay
                    .add_toast(adw::Toast::new("Enter a SQL statement first"));
                return;
            }
            Err(err) => {
                self.set_status_pill("Parse Error", "pg-pill-error");
                self.record_history(
                    raw_sql,
                    format!("Parse error: {err}"),
                    None,
                    HistoryStatus::Failed,
                );
                self.imp()
                    .toast_overlay
                    .add_toast(adw::Toast::new(&format!("SQL parse error: {err}")));
                return;
            }
        };

        let mut risks = Vec::new();
        for (index, stmt) in statements.iter().enumerate() {
            match classify_statement_risk(stmt) {
                StatementRisk::InvalidSql(reason) => {
                    let safe_stmt = redact_sensitive_sql(stmt);
                    let message = format!(
                        "Statement {} could not be parsed.\n{reason}\n\n{safe_stmt}",
                        index + 1
                    );
                    self.set_status_pill("SQL Parse Error", "pg-pill-error");
                    self.show_query_error_state(&message);
                    self.record_history(
                        raw_sql.clone(),
                        format!("Parse error: {message}"),
                        None,
                        HistoryStatus::Failed,
                    );
                    return;
                }
                StatementRisk::NeedsConfirmation(reason) => {
                    risks.push((index + 1, stmt.as_str(), reason));
                }
                StatementRisk::Safe => {}
            }
        }
        if !risks.is_empty() {
            let details = risks
                .iter()
                .map(|(index, stmt, reason)| {
                    format!(
                        "Statement {index}: {reason}\n{}",
                        redact_sensitive_sql(stmt)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let dialog = adw::AlertDialog::builder()
                .heading("Confirm Destructive SQL")
                .body(&details)
                .build();
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("run", "Execute Anyway");
            dialog.set_response_appearance("run", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");

            let obj = self.clone();
            let stmts_clone = statements.clone();
            let session_clone = session.clone();
            dialog.connect_response(None, move |_, resp| {
                if resp == "run" {
                    obj.execute_statement_list_async(session_clone.clone(), stmts_clone.clone());
                }
            });
            dialog.present(Some(self));
            return;
        }

        self.execute_statement_list_async(session, statements);
    }

    fn execute_statement_list_async(&self, session: PgSession, statements: Vec<String>) {
        if self.imp().sql_query_in_flight.get() {
            self.imp().toast_overlay.add_toast(adw::Toast::new(
                "A query is already running. Wait or cancel it first.",
            ));
            return;
        }
        self.set_query_running(true);
        self.set_status_pill("Running...", "pg-pill-accent");
        self.show_query_loading_state("Executing SQL query…");
        let max_rows = load_settings().result_row_limit as usize;
        let obj = self.clone();
        glib::spawn_future_local(async move {
            let total = statements.len();
            let mut remaining_rows = max_rows;
            let mut result_sections: Option<gtk::Box> = None;
            for (idx, sql) in statements.into_iter().enumerate() {
                let sess = session.clone();
                let s = sql.clone();
                let row_limit = remaining_rows;
                let started = Instant::now();
                let handle = gio::spawn_blocking(move || {
                    sess.execute_text_query_with_limit_detailed_blocking(&s, row_limit)
                });

                match handle.await {
                    Ok(Ok(grid)) => {
                        let elapsed = format_duration(started.elapsed());
                        remaining_rows = remaining_rows.saturating_sub(grid.rows.len());
                        let grid = Rc::new(grid);
                        let panel = build_result_panel(&obj, Rc::clone(&grid));
                        let sections = result_sections.get_or_insert_with(|| {
                            let sections = gtk::Box::new(gtk::Orientation::Vertical, 12);
                            sections.set_hexpand(true);
                            sections.set_vexpand(true);
                            obj.imp().query_result_scroller.set_child(Some(&sections));
                            sections
                        });
                        if total > 1 {
                            let heading = gtk::Label::new(Some(&format!("Statement {}", idx + 1)));
                            heading.set_xalign(0.0);
                            heading.add_css_class("heading");
                            sections.append(&heading);
                        }
                        sections.append(&panel);
                        let status_msg = if total > 1 {
                            format!("Statement {}/{total} succeeded • {elapsed}", idx + 1)
                        } else if grid.truncated {
                            format!("Results capped • {elapsed}")
                        } else {
                            format!("Succeeded • {elapsed}")
                        };
                        obj.set_status_pill(
                            &status_msg,
                            if grid.truncated {
                                "pg-pill-warning"
                            } else {
                                "pg-pill-success"
                            },
                        );
                        obj.record_history(
                            sql,
                            result_summary_text(&grid),
                            Some(elapsed),
                            HistoryStatus::Success,
                        );
                    }
                    Ok(Err(error)) => {
                        let password = obj.imp().active_password.borrow().clone();
                        let err_msg = execution_error_details(&error, password.as_deref());
                        let elapsed = format_duration(started.elapsed());
                        let status = history_status_for_error(&err_msg);
                        if status == HistoryStatus::Cancelled {
                            obj.set_status_pill(
                                &format!("Query Cancelled • {elapsed}"),
                                "pg-pill-warning",
                            );
                            obj.show_query_cancelled_state();
                            obj.record_history(
                                sql,
                                "Statement cancelled".to_string(),
                                Some(elapsed),
                                status,
                            );
                            obj.imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new("Query cancelled"));
                        } else {
                            if let Some(pos) = error.position {
                                if let Some(ctrl) = obj.imp().editor_controller.borrow().as_ref() {
                                    ctrl.set_error_position(&sql, pos, &error.message);
                                }
                            }
                            obj.set_status_pill(
                                &format!("Query Failed • {elapsed}"),
                                "pg-pill-error",
                            );
                            obj.show_query_error_state(&err_msg);
                            obj.record_history(
                                sql,
                                format!("Error: {err_msg}"),
                                Some(elapsed),
                                status,
                            );
                        }
                        break;
                    }
                    Err(join_err) => {
                        let msg = format!("worker/runtime: query worker failed: {join_err:?}");
                        obj.set_status_pill("Worker Error", "pg-pill-error");
                        obj.show_query_error_state(&msg);
                        obj.record_history(
                            sql,
                            msg.clone(),
                            Some(format_duration(started.elapsed())),
                            HistoryStatus::Failed,
                        );
                        obj.imp().toast_overlay.add_toast(adw::Toast::new(&msg));
                        break;
                    }
                }
            }
            obj.set_query_running(false);
        });
    }

    fn run_explain_async(&self) {
        if self.imp().sql_query_in_flight.get() {
            self.imp().toast_overlay.add_toast(adw::Toast::new(
                "A query is already running. Wait or cancel it first.",
            ));
            return;
        }
        if self.imp().exact_count_in_flight.get() {
            self.imp().toast_overlay.add_toast(adw::Toast::new(
                "Wait for the exact row count to finish or cancel it first.",
            ));
            return;
        }
        let Some(session) = self.imp().active_session.borrow().clone() else {
            self.imp()
                .toast_overlay
                .add_toast(adw::Toast::new("Not connected to PostgreSQL"));
            return;
        };
        if !self.imp().is_connected.get() {
            self.imp()
                .toast_overlay
                .add_toast(adw::Toast::new("Not connected to PostgreSQL"));
            return;
        }
        let sql = self.sql_selected_or_all_text();
        if let Some(ctrl) = self.imp().editor_controller.borrow().as_ref() {
            ctrl.clear_error_marker();
        }
        self.set_query_running(true);
        self.set_status_pill("Analyzing Plan...", "pg-pill-accent");
        self.show_query_loading_state("Analyzing execution plan…");

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let sql_for_history = sql.clone();
            let started = Instant::now();
            let handle =
                gio::spawn_blocking(move || session.run_explain_analyze_detailed_blocking(&sql));

            match handle.await {
                Ok(Ok(plan)) => {
                    let elapsed = format_duration(started.elapsed());
                    let count = count_plan_nodes(&plan.root);
                    let plan_grid = build_plan_table(&plan);
                    obj.imp().query_result_scroller.set_child(Some(&plan_grid));
                    let msg = format!("EXPLAIN Plan • {count} nodes • {elapsed}");
                    obj.set_status_pill(&msg, "pg-pill-success");
                    obj.record_history(
                        format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {sql_for_history}"),
                        format!("Plan returned {count} nodes"),
                        Some(elapsed),
                        HistoryStatus::Success,
                    );
                }
                Ok(Err(error)) => {
                    let password = obj.imp().active_password.borrow().clone();
                    let err_msg = execution_error_details(&error, password.as_deref());
                    let elapsed = format_duration(started.elapsed());
                    let status = history_status_for_error(&err_msg);
                    if status == HistoryStatus::Cancelled {
                        obj.set_status_pill(
                            &format!("EXPLAIN Cancelled • {elapsed}"),
                            "pg-pill-warning",
                        );
                        obj.show_query_cancelled_state();
                        obj.record_history(
                            format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {sql_for_history}"),
                            "EXPLAIN cancelled".to_string(),
                            Some(elapsed),
                            status,
                        );
                        obj.imp()
                            .toast_overlay
                            .add_toast(adw::Toast::new("EXPLAIN cancelled"));
                    } else {
                        if let Some(pos) = error.position {
                            let explain_prefix_len =
                                "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) ".chars().count() as u32;
                            if pos > explain_prefix_len {
                                if let Some(ctrl) = obj.imp().editor_controller.borrow().as_ref() {
                                    ctrl.set_error_position(
                                        &sql_for_history,
                                        pos - explain_prefix_len,
                                        &error.message,
                                    );
                                }
                            }
                        }
                        obj.set_status_pill(
                            &format!("EXPLAIN Failed • {elapsed}"),
                            "pg-pill-error",
                        );
                        obj.show_query_error_state(&err_msg);
                        obj.record_history(
                            format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {sql_for_history}"),
                            format!("Error: {err_msg}"),
                            Some(elapsed),
                            status,
                        );
                    }
                }
                Err(join_err) => {
                    let msg = format!("worker/runtime: EXPLAIN worker failed: {join_err:?}");
                    obj.set_status_pill("Worker Error", "pg-pill-error");
                    obj.show_query_error_state(&msg);
                    obj.record_history(
                        sql_for_history,
                        msg.clone(),
                        Some(format_duration(started.elapsed())),
                        HistoryStatus::Failed,
                    );
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&msg));
                }
            }
            obj.set_query_running(false);
        });
    }

    fn refresh_sessions_async(&self) {
        let imp = self.imp();
        if !imp.is_connected.get()
            || imp.session_refresh_in_flight.get()
            || imp.workspace_stack.visible_child_name().as_deref() != Some("sessions")
        {
            return;
        }
        let Some(session) = imp.active_session.borrow().clone() else {
            return;
        };
        let Some(refresh_guard) = session.try_begin_monitor_refresh() else {
            return;
        };

        imp.session_refresh_in_flight.set(true);
        imp.refresh_sessions_button.set_label("Refreshing…");
        imp.refresh_sessions_button.set_sensitive(false);
        let status = monitoring_refreshing_status(imp.session_last_refreshed.borrow().as_deref());
        self.set_sessions_status(&status, "warning");
        let obj = self.downgrade();
        let observed_session = session.identity();
        glib::spawn_future_local(async move {
            let handle = gio::spawn_blocking(move || {
                session.fetch_active_sessions_with_guard_blocking(refresh_guard)
            });
            let result = handle.await;
            let Some(obj) = obj.upgrade() else {
                return;
            };
            obj.imp().session_refresh_in_flight.set(false);
            obj.imp().refresh_sessions_button.set_label("Refresh Now");
            obj.imp()
                .refresh_sessions_button
                .set_sensitive(obj.imp().is_connected.get());
            match result {
                Ok(Ok(sessions)) => {
                    let is_current = obj
                        .imp()
                        .active_session
                        .borrow()
                        .as_ref()
                        .is_some_and(|active| active.is_same_session_identity(&observed_session));
                    if is_current
                        && obj.imp().workspace_stack.visible_child_name().as_deref()
                            == Some("sessions")
                    {
                        let time = glib::DateTime::now_local()
                            .and_then(|now| now.format("%H:%M:%S"))
                            .map(|formatted| formatted.to_string())
                            .unwrap_or_else(|_| "unknown time".into());
                        *obj.imp().session_last_refreshed.borrow_mut() = Some(time.clone());
                        obj.render_sessions(&sessions);
                        obj.set_sessions_status(
                            &monitoring_success_status(sessions.len(), &time),
                            "success",
                        );
                    }
                }
                Ok(Err(err_msg)) => {
                    let is_current = obj
                        .imp()
                        .active_session
                        .borrow()
                        .as_ref()
                        .is_some_and(|active| active.is_same_session_identity(&observed_session));
                    if is_current
                        && obj.imp().workspace_stack.visible_child_name().as_deref()
                            == Some("sessions")
                    {
                        obj.set_sessions_status(
                            &monitoring_failure_status(
                                "Monitoring unavailable",
                                &err_msg,
                                obj.imp().session_last_refreshed.borrow().as_deref(),
                            ),
                            "error",
                        );
                    }
                }
                Err(join_err) => {
                    let is_current = obj
                        .imp()
                        .active_session
                        .borrow()
                        .as_ref()
                        .is_some_and(|active| active.is_same_session_identity(&observed_session));
                    if is_current
                        && obj.imp().workspace_stack.visible_child_name().as_deref()
                            == Some("sessions")
                    {
                        obj.set_sessions_status(
                            &monitoring_failure_status(
                                "Monitoring refresh failed",
                                &format!("{join_err:?}"),
                                obj.imp().session_last_refreshed.borrow().as_deref(),
                            ),
                            "error",
                        );
                    }
                }
            }
        });
    }

    fn render_sessions(&self, sessions: &[ActiveSessionInfo]) {
        let Some(store) = self.imp().session_store.borrow().clone() else {
            return;
        };
        store.remove_all();
        for row in build_session_table_rows(sessions) {
            store.append(&glib::BoxedAnyObject::new(row));
        }
    }

    fn open_connection_dialog(&self) {
        if self.imp().is_connecting.get() {
            return;
        }
        let saved_conn = load_settings().saved_connection;
        let existing = self.imp().active_config.borrow().clone();
        let default_cfg = existing.unwrap_or_else(|| saved_conn.config.clone());
        let dialog_height = connection_dialog_content_height(self.height());

        let dialog = adw::Dialog::builder()
            .title(if self.imp().is_connected.get() {
                "Edit Connection"
            } else {
                "Connect to PostgreSQL"
            })
            .content_width(620)
            .content_height(dialog_height)
            .build();

        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::builder()
            .show_end_title_buttons(false)
            .build();
        let header_title = adw::WindowTitle::new(
            if self.imp().is_connected.get() {
                "Edit Connection"
            } else {
                "Connect to PostgreSQL"
            },
            "",
        );
        header.set_title_widget(Some(&header_title));

        let cancel_btn = gtk::Button::with_label("Cancel");
        let test_btn = gtk::Button::with_label("Test Connection");
        let connect_btn = gtk::Button::builder().label("Connect").build();
        connect_btn.add_css_class("suggested-action");

        toolbar.add_top_bar(&header);

        let page = adw::PreferencesPage::new();

        let target_group = adw::PreferencesGroup::builder()
            .title("Server Target")
            .description("Enter connection parameters for this session.")
            .build();

        let name_row = adw::EntryRow::builder()
            .title("Connection Name")
            .text(&default_cfg.name)
            .build();
        let host_row = adw::EntryRow::builder()
            .title("Host")
            .text(&default_cfg.host)
            .build();
        let port_row = adw::EntryRow::builder()
            .title("Port")
            .text(&default_cfg.port.to_string())
            .input_purpose(gtk::InputPurpose::Digits)
            .build();
        let db_row = adw::EntryRow::builder()
            .title("Database")
            .text(&default_cfg.dbname)
            .build();

        target_group.add(&name_row);
        target_group.add(&host_row);
        target_group.add(&port_row);
        target_group.add(&db_row);
        page.add(&target_group);

        let auth_group = adw::PreferencesGroup::builder()
            .title("Authentication & Session")
            .build();

        let user_row = adw::EntryRow::builder()
            .title("Username")
            .text(&default_cfg.user)
            .build();
        let pass_row = adw::PasswordEntryRow::builder().title("Password").build();
        if let Some(ref pw) = *self.imp().active_password.borrow() {
            pass_row.set_text(pw);
        } else if let Some(ref pw) = saved_conn.legacy_password {
            pass_row.set_text(pw);
        }

        let remember_pw_row = adw::SwitchRow::builder()
            .title("Remember Password")
            .subtitle("Stores the password in the system keyring; use Forget to remove it")
            .active(saved_conn.remember_password)
            .build();
        let forget_password_row = adw::ActionRow::builder()
            .title("Forget Saved Password")
            .subtitle("Remove this connection's password from secure storage")
            .build();
        let forget_password_button = gtk::Button::with_label("Forget");
        forget_password_button.set_valign(gtk::Align::Center);
        forget_password_row.add_suffix(&forget_password_button);

        let ssl_model = gtk::StringList::new(&["Prefer TLS", "Require TLS", "Disable TLS"]);
        let ssl_row = adw::ComboRow::builder()
            .title("SSL / TLS Mode")
            .model(&ssl_model)
            .selected(match default_cfg.ssl_mode {
                SslMode::Prefer => 0,
                SslMode::Require => 1,
                SslMode::Disable => 2,
            })
            .build();

        let ro_row = adw::SwitchRow::builder()
            .title("Session Read-Only Mode")
            .subtitle("Sets default_transaction_read_only = on for this session")
            .active(default_cfg.read_only)
            .build();

        auth_group.add(&user_row);
        auth_group.add(&pass_row);
        auth_group.add(&remember_pw_row);
        auth_group.add(&forget_password_row);
        auth_group.add(&ssl_row);
        auth_group.add(&ro_row);
        page.add(&auth_group);

        let status_group = adw::PreferencesGroup::builder()
            .title("Connection Test")
            .build();
        let status_row = adw::ActionRow::builder()
            .title("Not tested")
            .subtitle("Run Test Connection to verify this profile.")
            .subtitle_lines(3)
            .use_markup(false)
            .build();
        let status_spinner = gtk::Spinner::new();
        status_spinner.set_visible(false);
        status_spinner.set_tooltip_text(Some("Connection test in progress"));
        status_row.add_prefix(&status_spinner);
        let status_badge = gtk::Label::new(Some("NOT TESTED"));
        status_badge.add_css_class("pg-pill");
        status_badge.add_css_class("pg-pill-accent");
        status_badge.set_valign(gtk::Align::Center);
        status_row.add_suffix(&status_badge);
        status_group.add(&status_row);
        status_badge.remove_css_class("pg-pill-accent");
        status_badge.add_css_class("dim-label");
        let status_page = adw::PreferencesPage::new();
        status_page.set_vexpand(false);
        status_page.add(&status_group);

        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .build();
        scroller.set_child(Some(&page));

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_vexpand(true);
        content.append(&status_page);
        content.append(&scroller);
        toolbar.set_content(Some(&content));

        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        footer.set_margin_top(12);
        footer.set_margin_bottom(12);
        footer.set_margin_start(12);
        footer.set_margin_end(12);
        footer.append(&cancel_btn);
        let footer_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        footer_spacer.set_hexpand(true);
        footer.append(&footer_spacer);
        footer.append(&test_btn);
        footer.append(&connect_btn);
        toolbar.add_bottom_bar(&footer);
        dialog.set_child(Some(&toolbar));

        let dialog_operation_generation = Rc::new(Cell::new(0_u64));
        let dialog_operation_busy = Rc::new(Cell::new(false));
        let dialog_operation_is_connection = Rc::new(Cell::new(false));
        let network_cancellation_sender =
            Rc::new(RefCell::new(None::<tokio::sync::watch::Sender<bool>>));

        let dlg_cancel = dialog.clone();
        let obj_cancel = self.clone();
        let target_group_cancel = target_group.clone();
        let auth_group_cancel = auth_group.clone();
        let test_button_cancel = test_btn.clone();
        let connect_button_cancel = connect_btn.clone();
        let cancel_button_cancel = cancel_btn.clone();
        let status_row_cancel = status_row.clone();
        let status_badge_cancel = status_badge.clone();
        let status_spinner_cancel = status_spinner.clone();
        let operation_generation_cancel = dialog_operation_generation.clone();
        let operation_busy_cancel = dialog_operation_busy.clone();
        let operation_is_connection_cancel = dialog_operation_is_connection.clone();
        let network_cancellation_cancel = network_cancellation_sender.clone();
        cancel_btn.connect_clicked(move |_| {
            if operation_busy_cancel.get() {
                operation_generation_cancel.set(operation_generation_cancel.get().wrapping_add(1));
                operation_busy_cancel.set(false);
                if let Some(sender) = network_cancellation_cancel.borrow_mut().take() {
                    let _ = sender.send(true);
                }
                status_spinner_cancel.stop();
                status_spinner_cancel.set_visible(false);
                if operation_is_connection_cancel.replace(false) {
                    let imp = obj_cancel.imp();
                    imp.connection_attempt_id
                        .set(imp.connection_attempt_id.get().wrapping_add(1));
                    imp.is_connecting.set(false);
                    imp.is_reconnecting.set(false);
                    imp.pending_connection_target.borrow_mut().take();
                    obj_cancel.render_connection_status();
                    status_row_cancel.set_title("Connection attempt cancelled");
                    status_row_cancel
                        .set_subtitle("Edit the connection profile or retry when ready.");
                } else {
                    status_row_cancel.set_title("Connection test cancelled");
                    status_row_cancel
                        .set_subtitle("Update the profile or test the connection again.");
                }
                set_connection_badge(&status_badge_cancel, "CANCELLED", "pg-pill-warning");
                set_connection_dialog_busy(
                    &dlg_cancel,
                    &target_group_cancel,
                    &auth_group_cancel,
                    &test_button_cancel,
                    &connect_button_cancel,
                    &cancel_button_cancel,
                    false,
                    "Cancel",
                );
            } else {
                dlg_cancel.close();
            }
        });

        let collect_form = {
            let name_row = name_row.clone();
            let host_row = host_row.clone();
            let port_row = port_row.clone();
            let db_row = db_row.clone();
            let user_row = user_row.clone();
            let pass_row = pass_row.clone();
            let ssl_row = ssl_row.clone();
            let ro_row = ro_row.clone();
            move || -> Result<(PgConnectionConfig, Option<String>), &'static str> {
                let Ok(port) = port_row.text().trim().parse::<u16>() else {
                    return Err("Port must be a number between 1 and 65535");
                };
                if port == 0 {
                    return Err("Port must be greater than 0");
                }

                let name_txt = name_row.text().trim().to_string();
                let host_txt = host_row.text().trim().to_string();
                let db_txt = db_row.text().trim().to_string();
                let user_txt = user_row.text().trim().to_string();
                let pw_txt = pass_row.text().to_string();

                let mut cfg = PgConnectionConfig::new(
                    if name_txt.is_empty() {
                        "PostgreSQL"
                    } else {
                        &name_txt
                    },
                    if host_txt.is_empty() {
                        "127.0.0.1"
                    } else {
                        &host_txt
                    },
                    port,
                    if db_txt.is_empty() {
                        "postgres"
                    } else {
                        &db_txt
                    },
                    if user_txt.is_empty() {
                        "postgres"
                    } else {
                        &user_txt
                    },
                );
                cfg.ssl_mode = match ssl_row.selected() {
                    1 => SslMode::Require,
                    2 => SslMode::Disable,
                    _ => SslMode::Prefer,
                };
                cfg.read_only = ro_row.is_active();

                let pw_opt = if pw_txt.is_empty() {
                    None
                } else {
                    Some(pw_txt)
                };
                Ok((cfg, pw_opt))
            }
        };

        {
            let obj = self.clone();
            let collect_form = collect_form.clone();
            let status_row = status_row.clone();
            let status_badge = status_badge.clone();
            let status_spinner = status_spinner.clone();
            let test_btn_w = test_btn.clone();
            let connect_btn_w = connect_btn.clone();
            let remember_pw_row_w = remember_pw_row.clone();
            let dialog = dialog.clone();
            let target_group = target_group.clone();
            let auth_group = auth_group.clone();
            let cancel_btn = cancel_btn.clone();
            let operation_generation = dialog_operation_generation.clone();
            let operation_busy = dialog_operation_busy.clone();
            let operation_is_connection = dialog_operation_is_connection.clone();
            let network_cancellation = network_cancellation_sender.clone();

            test_btn.connect_clicked(move |_| {
                if operation_busy.get() {
                    return;
                }
                let (cfg, pw_opt) = match collect_form() {
                    Ok(v) => v,
                    Err(msg) => {
                        status_row.set_title("Invalid configuration");
                        status_row.set_subtitle(msg);
                        set_connection_badge(&status_badge, "INVALID", "pg-pill-error");
                        obj.imp().toast_overlay.add_toast(adw::Toast::new(msg));
                        return;
                    }
                };

                let operation_id = operation_generation.get().wrapping_add(1);
                operation_generation.set(operation_id);
                operation_busy.set(true);
                operation_is_connection.set(false);
                let (cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
                *network_cancellation.borrow_mut() = Some(cancel_sender);
                set_connection_dialog_busy(
                    &dialog,
                    &target_group,
                    &auth_group,
                    &test_btn_w,
                    &connect_btn_w,
                    &cancel_btn,
                    true,
                    "Cancel test",
                );
                status_row.set_title("Testing");
                status_row.set_subtitle(&cfg.display_target());
                set_connection_badge(&status_badge, "TESTING", "pg-pill-accent");
                status_spinner.set_visible(true);
                status_spinner.start();

                let status_row_cb = status_row.clone();
                let status_badge_cb = status_badge.clone();
                let status_spinner_cb = status_spinner.clone();
                let test_btn_cb = test_btn_w.clone();
                let connect_btn_cb = connect_btn_w.clone();
                let dialog_cb = dialog.clone();
                let target_group_cb = target_group.clone();
                let auth_group_cb = auth_group.clone();
                let cancel_btn_cb = cancel_btn.clone();
                let operation_generation_cb = operation_generation.clone();
                let operation_busy_cb = operation_busy.clone();
                let network_cancellation_cb = network_cancellation.clone();
                let remember_pw = remember_pw_row_w.is_active();

                glib::spawn_future_local(async move {
                    let handle = gio::spawn_blocking(move || {
                        let password = match pw_opt {
                            Some(password) => Some(password),
                            None if remember_pw => secrets::load_password(&cfg)
                                .map_err(|err| format!("Secure password storage failed: {err}"))?,
                            None => None,
                        };
                        PgSession::connect_and_fetch_schemas_blocking_cancellable(
                            &cfg,
                            password.as_deref(),
                            cancel_receiver,
                        )
                        .map(|(_, schemas)| schemas)
                        .map_err(|err| format_connection_error(&err, password.as_deref()))
                    });

                    let result = handle.await;
                    if operation_generation_cb.get() != operation_id {
                        return;
                    }
                    network_cancellation_cb.borrow_mut().take();
                    match result {
                        Ok(Ok(schemas)) => {
                            status_row_cb.set_title("Success");
                            status_row_cb.set_subtitle(&format!(
                                "Authenticated successfully • {} visible schemas",
                                schemas.len()
                            ));
                            set_connection_badge(&status_badge_cb, "SUCCESS", "pg-pill-success");
                        }
                        Ok(Err(err_msg)) => {
                            status_row_cb.set_title("Failure");
                            status_row_cb.set_subtitle(&err_msg);
                            set_connection_badge(&status_badge_cb, "FAILURE", "pg-pill-error");
                        }
                        Err(join_err) => {
                            status_row_cb.set_title("Failure");
                            status_row_cb.set_subtitle(&format!("{join_err:?}"));
                            set_connection_badge(&status_badge_cb, "FAILURE", "pg-pill-error");
                        }
                    }

                    operation_busy_cb.set(false);
                    status_spinner_cb.stop();
                    status_spinner_cb.set_visible(false);
                    set_connection_dialog_busy(
                        &dialog_cb,
                        &target_group_cb,
                        &auth_group_cb,
                        &test_btn_cb,
                        &connect_btn_cb,
                        &cancel_btn_cb,
                        false,
                        "Cancel",
                    );
                });
            });
        }

        {
            let obj = self.clone();
            let dlg_connect = dialog.clone();
            let status_row = status_row.clone();
            let status_badge = status_badge.clone();
            let status_spinner = status_spinner.clone();
            let test_btn_w = test_btn.clone();
            let connect_btn_w = connect_btn.clone();
            let remember_pw_row_w = remember_pw_row.clone();
            let saved_conn_for_connect = saved_conn.clone();
            let dialog = dialog.clone();
            let target_group = target_group.clone();
            let auth_group = auth_group.clone();
            let cancel_btn = cancel_btn.clone();
            let operation_generation = dialog_operation_generation.clone();
            let operation_busy = dialog_operation_busy.clone();
            let operation_is_connection = dialog_operation_is_connection.clone();
            let network_cancellation = network_cancellation_sender.clone();

            connect_btn.connect_clicked(move |_| {
                if operation_busy.get() || obj.imp().is_connecting.get() {
                    return;
                }
                let (cfg, pw_opt) = match collect_form() {
                    Ok(v) => v,
                    Err(msg) => {
                        status_row.set_title("Invalid configuration");
                        status_row.set_subtitle(msg);
                        set_connection_badge(&status_badge, "INVALID", "pg-pill-error");
                        obj.imp().toast_overlay.add_toast(adw::Toast::new(msg));
                        return;
                    }
                };

                let operation_id = operation_generation.get().wrapping_add(1);
                operation_generation.set(operation_id);
                operation_busy.set(true);
                operation_is_connection.set(true);
                let imp = obj.imp();
                let attempt_id = imp.connection_attempt_id.get().wrapping_add(1);
                imp.connection_attempt_id.set(attempt_id);
                *imp.pending_connection_target.borrow_mut() = Some(cfg.display_target());
                let (cancel_sender, cancel_receiver) = tokio::sync::watch::channel(false);
                *network_cancellation.borrow_mut() = Some(cancel_sender);
                let reconnecting = !imp.is_connected.get()
                    && imp.last_conn_error.borrow().is_some()
                    && obj
                        .imp()
                        .active_config
                        .borrow()
                        .as_ref()
                        .is_some_and(|active| active == &cfg);
                set_connection_dialog_busy(
                    &dialog,
                    &target_group,
                    &auth_group,
                    &test_btn_w,
                    &connect_btn_w,
                    &cancel_btn,
                    true,
                    "Cancel attempt",
                );
                status_row.set_title(if reconnecting {
                    "Reconnecting..."
                } else {
                    "Connecting..."
                });
                status_row.set_subtitle(&cfg.display_target());
                set_connection_badge(
                    &status_badge,
                    if reconnecting {
                        "RECONNECTING"
                    } else {
                        "CONNECTING"
                    },
                    "pg-pill-accent",
                );
                status_spinner.set_visible(true);
                status_spinner.start();
                obj.imp().is_connecting.set(true);
                obj.imp().is_reconnecting.set(reconnecting);
                obj.render_connection_status();

                let obj_cb = obj.clone();
                let dlg_cb = dlg_connect.clone();
                let status_row_cb = status_row.clone();
                let status_badge_cb = status_badge.clone();
                let status_spinner_cb = status_spinner.clone();
                let test_btn_cb = test_btn_w.clone();
                let connect_btn_cb = connect_btn_w.clone();
                let dialog_cb = dialog.clone();
                let target_group_cb = target_group.clone();
                let auth_group_cb = auth_group.clone();
                let cancel_btn_cb = cancel_btn.clone();
                let operation_generation_cb = operation_generation.clone();
                let operation_busy_cb = operation_busy.clone();
                let operation_is_connection_cb = operation_is_connection.clone();
                let network_cancellation_cb = network_cancellation.clone();
                let remember_pw = remember_pw_row_w.is_active();
                let previous_saved = saved_conn_for_connect.clone();
                let target = cfg.display_target();

                glib::spawn_future_local(async move {
                    let cfg_bg = cfg.clone();
                    let pw_bg = pw_opt.clone();
                    let handle = gio::spawn_blocking(move || {
                        let mut resolved_password = pw_bg;
                        if resolved_password.is_none() && cfg_bg == previous_saved.config {
                            resolved_password = previous_saved.legacy_password.clone();
                        }
                        if resolved_password.is_none() && remember_pw {
                            resolved_password = secrets::load_password(&cfg_bg)
                                .map_err(ConnectError::SecureStorage)?;
                        }

                        let (session, schemas) =
                            PgSession::connect_and_fetch_schemas_blocking_cancellable(
                                &cfg_bg,
                                resolved_password.as_deref(),
                                cancel_receiver,
                            )
                            .map_err(|err| {
                                ConnectError::Database(err, resolved_password.clone())
                            })?;
                        let password_storage_error = if remember_pw {
                            resolved_password.as_deref().and_then(|password| {
                                secrets::store_password(&cfg_bg, password).err()
                            })
                        } else {
                            None
                        };
                        Ok::<(PgSession, Vec<String>, Option<String>, Option<String>), ConnectError>((
                            session,
                            schemas,
                            resolved_password,
                            password_storage_error,
                        ))
                    });

                    let result = handle.await;
                    if operation_generation_cb.get() != operation_id
                        || obj_cb.imp().connection_attempt_id.get() != attempt_id
                    {
                        return;
                    }
                    operation_busy_cb.set(false);
                    operation_is_connection_cb.set(false);
                    network_cancellation_cb.borrow_mut().take();
                    set_connection_dialog_busy(
                        &dialog_cb,
                        &target_group_cb,
                        &auth_group_cb,
                        &test_btn_cb,
                        &connect_btn_cb,
                        &cancel_btn_cb,
                        false,
                        "Cancel",
                    );

                    match result {
                        Ok(Ok((session, schemas, resolved_password, password_storage_error))) => {
                            if let Some(err) = password_storage_error {
                                obj_cb.imp().toast_overlay.add_toast(adw::Toast::new(
                                    &format!("Connected, but password could not be saved: {err}"),
                                ));
                            }
                            if let Err(err) = persist_connection(&cfg, remember_pw) {
                                obj_cb.imp().toast_overlay.add_toast(adw::Toast::new(&err));
                            }
                            *obj_cb.imp().active_config.borrow_mut() = Some(cfg);
                            *obj_cb.imp().active_password.borrow_mut() = resolved_password;
                            obj_cb.imp().pending_connection_target.borrow_mut().take();
                            obj_cb.reset_sessions_monitoring_status();
                            obj_cb.observe_connection(&session);
                            *obj_cb.imp().active_session.borrow_mut() = Some(session);
                            *obj_cb.imp().last_conn_error.borrow_mut() = None;
                            obj_cb.imp().is_connecting.set(false);
                            obj_cb.imp().is_reconnecting.set(false);
                            obj_cb.imp().is_connected.set(true);
                            status_spinner_cb.stop();
                            status_spinner_cb.set_visible(false);
                            if obj_cb.imp().split_view.is_collapsed() {
                                obj_cb.imp().split_view.set_show_content(true);
                            }

                            obj_cb.render_connection_status();
                            obj_cb.replace_explorer_schemas(schemas.clone());

                            dlg_cb.close();
                            obj_cb
                                .imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new(&format!(
                                    "Connected to {target} ({} schemas)",
                                    schemas.len()
                                )));
                        }
                        Ok(Err(ConnectError::Database(err_msg, resolved_password))) => {
                            let message =
                                format_connection_error(&err_msg, resolved_password.as_deref());
                            obj_cb.imp().pending_connection_target.borrow_mut().take();
                            if obj_cb.imp().is_connected.get() {
                                obj_cb.imp().is_connecting.set(false);
                                obj_cb.imp().is_reconnecting.set(false);
                                obj_cb.render_connection_status();
                            } else {
                                if let Err(settings_err) = persist_connection(&cfg, remember_pw) {
                                    obj_cb.imp().toast_overlay.add_toast(adw::Toast::new(
                                        &format!(
                                            "Connection settings could not be saved: {settings_err}"
                                        ),
                                    ));
                                }
                                *obj_cb.imp().active_config.borrow_mut() = Some(cfg);
                                *obj_cb.imp().active_password.borrow_mut() =
                                    resolved_password.clone();
                                obj_cb.mark_disconnected_with_error(Some(message.clone()));
                            }

                            status_row_cb.set_title("Connection failed");
                            status_row_cb.set_subtitle(&message);
                            set_connection_badge(&status_badge_cb, "FAILED", "pg-pill-error");
                            status_spinner_cb.stop();
                            status_spinner_cb.set_visible(false);
                            test_btn_cb.set_sensitive(true);
                            connect_btn_cb.set_sensitive(true);

                            obj_cb
                                .imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new(&message));
                        }
                        Ok(Err(ConnectError::SecureStorage(err_msg))) => {
                            obj_cb.imp().pending_connection_target.borrow_mut().take();
                            obj_cb.imp().is_connecting.set(false);
                            obj_cb.imp().is_reconnecting.set(false);
                            obj_cb.render_connection_status();
                            status_row_cb.set_title("Secure password storage failed");
                            status_row_cb.set_subtitle(&err_msg);
                            set_connection_badge(&status_badge_cb, "ERROR", "pg-pill-error");
                            status_spinner_cb.stop();
                            status_spinner_cb.set_visible(false);
                            test_btn_cb.set_sensitive(true);
                            connect_btn_cb.set_sensitive(true);
                            obj_cb
                                .imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new(&err_msg));
                        }
                        Err(join_err) => {
                            let msg = format!(
                                "worker/runtime: background connection task failed: {join_err:?}"
                            );
                            obj_cb.imp().pending_connection_target.borrow_mut().take();
                            if obj_cb.imp().is_connected.get() {
                                obj_cb.imp().is_connecting.set(false);
                                obj_cb.imp().is_reconnecting.set(false);
                                obj_cb.render_connection_status();
                            } else {
                                obj_cb.mark_disconnected_with_error(Some(msg.clone()));
                            }
                            status_row_cb.set_title("Worker error");
                            status_row_cb.set_subtitle(&msg);
                            set_connection_badge(&status_badge_cb, "ERROR", "pg-pill-error");
                            status_spinner_cb.stop();
                            status_spinner_cb.set_visible(false);
                            test_btn_cb.set_sensitive(true);
                            connect_btn_cb.set_sensitive(true);
                            obj_cb.imp().toast_overlay.add_toast(adw::Toast::new(&msg));
                        }
                    }
                });
            });
        }

        {
            let obj = self.clone();
            let saved_cfg = saved_conn.config.clone();
            let password_row = pass_row.clone();
            let remember_row = remember_pw_row.clone();
            forget_password_button.connect_clicked(move |button| {
                button.set_sensitive(false);
                let cfg = saved_cfg.clone();
                let button_cb = button.clone();
                let obj_cb = obj.clone();
                let password_row_cb = password_row.clone();
                let remember_row_cb = remember_row.clone();

                glib::spawn_future_local(async move {
                    let handle = gio::spawn_blocking(move || {
                        secrets::delete_password(&cfg)?;
                        forget_saved_password()
                    });

                    match handle.await {
                        Ok(Ok(())) => {
                            password_row_cb.set_text("");
                            remember_row_cb.set_active(false);
                            obj_cb
                                .imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new("Saved password forgotten"));
                        }
                        Ok(Err(err)) => {
                            obj_cb.imp().toast_overlay.add_toast(adw::Toast::new(&err));
                            button_cb.set_sensitive(true);
                        }
                        Err(err) => {
                            obj_cb
                                .imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new(&format!(
                                    "worker/runtime: password removal worker failed: {err:?}"
                                )));
                            button_cb.set_sensitive(true);
                        }
                    }
                });
            });
        }

        dialog.present(Some(self));

        if saved_conn.remember_password && saved_conn.legacy_password.is_none() {
            let cfg = default_cfg.clone();
            let password_row = pass_row.clone();
            let obj = self.clone();
            glib::spawn_future_local(async move {
                let handle = gio::spawn_blocking(move || secrets::load_password(&cfg));
                match handle.await {
                    Ok(Ok(Some(password))) if password_row.text().is_empty() => {
                        password_row.set_text(&password);
                    }
                    Ok(Ok(_)) => {}
                    Ok(Err(err)) => {
                        obj.imp().toast_overlay.add_toast(adw::Toast::new(&err));
                    }
                    Err(err) => {
                        obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                            "worker/runtime: password lookup worker failed: {err:?}"
                        )));
                    }
                }
            });
        }
    }

    fn refresh_schemas_async(&self) {
        let Some(cfg) = self.imp().active_config.borrow().clone() else {
            self.imp()
                .toast_overlay
                .add_toast(adw::Toast::new("Configure a connection first"));
            return;
        };
        let password = self.imp().active_password.borrow().clone();
        let existing_session = self.imp().active_session.borrow().clone();
        let observe_connection = existing_session.is_none();
        let target = cfg.display_target();
        if observe_connection {
            self.imp().is_connecting.set(true);
            self.imp().is_reconnecting.set(true);
            self.render_connection_status();
        }

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let handle = gio::spawn_blocking(move || {
                let result: Result<(PgSession, Vec<String>), String> = match existing_session {
                    Some(session) => {
                        let schemas = session
                            .fetch_schemas_blocking()
                            .map_err(|err| format_connection_error(&err, password.as_deref()))?;
                        Ok((session, schemas))
                    }
                    None => {
                        let resolved_password = match password {
                            Some(password) => Some(password),
                            None if load_settings().saved_connection.remember_password => {
                                secrets::load_password(&cfg).map_err(|err| {
                                    format!("Secure password storage failed: {err}")
                                })?
                            }
                            None => None,
                        };
                        let session =
                            PgSession::connect_blocking(&cfg, resolved_password.as_deref())
                                .map_err(|err| {
                                    format_connection_error(&err, resolved_password.as_deref())
                                })?;
                        let schemas = session.fetch_schemas_blocking().map_err(|err| {
                            format_connection_error(&err, resolved_password.as_deref())
                        })?;
                        Ok((session, schemas))
                    }
                };
                result
            });

            match handle.await {
                Ok(Ok((session, schemas))) => {
                    if observe_connection {
                        obj.reset_sessions_monitoring_status();
                        obj.observe_connection(&session);
                    }
                    *obj.imp().active_session.borrow_mut() = Some(session);
                    obj.imp().is_connecting.set(false);
                    obj.imp().is_reconnecting.set(false);
                    obj.imp().is_connected.set(true);
                    if obj.imp().split_view.is_collapsed() {
                        obj.imp().split_view.set_show_content(true);
                    }
                    *obj.imp().last_conn_error.borrow_mut() = None;
                    obj.render_connection_status();
                    obj.replace_explorer_schemas(schemas.clone());
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Connected to {target} ({} schemas)",
                        schemas.len()
                    )));
                }
                Ok(Err(err_msg)) => {
                    obj.mark_disconnected_with_error(Some(err_msg.clone()));
                    obj.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new(&format!("Connection failed: {err_msg}")));
                }
                Err(join_err) => {
                    let msg =
                        format!("worker/runtime: background connection task failed: {join_err:?}");
                    obj.mark_disconnected_with_error(Some(msg.clone()));
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&msg));
                }
            }
        });
    }

    fn apply_sidebar_filter(&self) {
        let imp = self.imp();
        let q = imp.sidebar_search_entry.text().trim().to_lowercase();
        let active_schema = imp.selected_schema.borrow().clone();
        let active_rel = imp.inspected_relation.borrow().clone();

        for row in imp.schema_expander_rows.borrow_mut().drain(..) {
            imp.schema_group.remove(&row);
        }
        if let Some(row) = imp.schema_empty_row.borrow_mut().take() {
            imp.schema_group.remove(&row);
        }

        let all_schemas = imp.all_schemas.borrow();
        let all_relations = imp.all_relations.borrow();
        let mut relations_by_schema: BTreeMap<&str, Vec<&RelationInfo>> = BTreeMap::new();
        for relation in all_relations.iter() {
            relations_by_schema
                .entry(relation.schema.as_str())
                .or_default()
                .push(relation);
        }
        let mut matching_schemas: Vec<&String> = all_schemas
            .iter()
            .filter(|schema| {
                q.is_empty()
                    || schema.to_lowercase().contains(&q)
                    || relations_by_schema
                        .get(schema.as_str())
                        .is_some_and(|relations| {
                            relations.iter().any(|relation| {
                                relation.name.to_lowercase().contains(&q)
                                    || relation.kind.to_lowercase().contains(&q)
                            })
                        })
            })
            .collect();

        matching_schemas.sort_by_key(|s| {
            if s.as_str() == "public" {
                (0, s.as_str())
            } else if s.starts_with("pg_") {
                (2, s.as_str())
            } else {
                (1, s.as_str())
            }
        });

        let total_schemas = matching_schemas.len();
        let mut rendered_table_rows = 0;
        imp.schema_group
            .set_title(&format!("Schemas and Tables ({total_schemas})"));

        for schema in matching_schemas.into_iter().take(MAX_SIDEBAR_RENDER_ROWS) {
            let is_selected = active_schema.as_deref() == Some(schema.as_str());
            let is_system = schema.starts_with("pg_");
            let schema_matches_search = q.is_empty() || schema.to_lowercase().contains(&q);
            let matching_relations = relations_by_schema
                .get(schema.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|relation| {
                    schema_matches_search
                        || relation.name.to_lowercase().contains(&q)
                        || relation.kind.to_lowercase().contains(&q)
                })
                .collect::<Vec<_>>();
            let has_table_match = !q.is_empty() && !matching_relations.is_empty();
            let is_expanded =
                imp.expanded_schemas.borrow().contains(schema.as_str()) || has_table_match;

            let row = adw::ExpanderRow::builder()
                .title(schema)
                .title_lines(1)
                .use_markup(false)
                .build();

            let icon = gtk::Image::from_icon_name(if is_selected {
                "folder-open-symbolic"
            } else {
                "folder-symbolic"
            });
            if is_selected {
                icon.add_css_class("accent");
            } else {
                icon.add_css_class("dim-label");
            }
            row.add_prefix(&icon);

            if is_system {
                let sys = gtk::Label::new(Some("SYSTEM"));
                sys.add_css_class("pg-sidebar-dim-pill");
                sys.set_valign(gtk::Align::Center);
                row.add_suffix(&sys);
            }

            if is_selected {
                row.add_css_class("pg-sidebar-active");
                let check = gtk::Image::from_icon_name("object-select-symbolic");
                check.add_css_class("accent");
                check.set_valign(gtk::Align::Center);
                row.add_suffix(&check);
            }

            if is_expanded {
                if matching_relations.is_empty() && imp.relation_metadata_loading.get() {
                    let loading = adw::ActionRow::builder()
                        .title("Loading tables and views…")
                        .use_markup(false)
                        .activatable(false)
                        .build();
                    loading.add_css_class("dim-label");
                    row.add_row(&loading);
                } else if matching_relations.is_empty() {
                    let empty = adw::ActionRow::builder()
                        .title(if q.is_empty() {
                            "No tables or views"
                        } else {
                            "No matching tables or views"
                        })
                        .use_markup(false)
                        .activatable(false)
                        .build();
                    empty.add_css_class("dim-label");
                    row.add_row(&empty);
                } else {
                    let visible_count = MAX_SIDEBAR_RENDER_ROWS
                        .saturating_sub(rendered_table_rows)
                        .min(matching_relations.len());
                    for relation in matching_relations.iter().take(visible_count) {
                        let size_summary = match relation.kind.as_str() {
                            "view" => "view".to_string(),
                            "partitioned_table" => "partitioned table".to_string(),
                            _ => format!(
                                "{} · {}",
                                relation.kind,
                                format_bytes(relation.total_bytes)
                            ),
                        };
                        let table_row = adw::ActionRow::builder()
                            .title(&relation.name)
                            .title_lines(1)
                            .subtitle(size_summary)
                            .subtitle_lines(1)
                            .use_markup(false)
                            .activatable(true)
                            .build();

                        let icon_name = match relation.kind.as_str() {
                            "view" | "materialized_view" => "view-reveal-symbolic",
                            _ => "view-grid-symbolic",
                        };
                        let table_icon = gtk::Image::from_icon_name(icon_name);
                        let is_inspected = active_rel.as_ref().is_some_and(|selected| {
                            selected.schema == relation.schema && selected.name == relation.name
                        });
                        table_icon.add_css_class(if is_inspected { "accent" } else { "dim-label" });
                        table_row.add_prefix(&table_icon);
                        if is_inspected {
                            table_row.add_css_class("pg-sidebar-active");
                        }

                        let run_button =
                            gtk::Button::from_icon_name("media-playback-start-symbolic");
                        run_button.add_css_class("flat");
                        run_button.add_css_class("circular");
                        run_button.set_valign(gtk::Align::Center);
                        run_button.set_tooltip_text(Some("Query the first 100 rows in SQL Editor"));
                        let relation_for_sql = (*relation).clone();
                        let obj_for_sql = self.clone();
                        run_button.connect_clicked(move |_| {
                            let sql = format!(
                                "SELECT *\nFROM \"{}\".\"{}\"\nLIMIT 100;",
                                relation_for_sql.schema.replace('"', "\"\""),
                                relation_for_sql.name.replace('"', "\"\"")
                            );
                            obj_for_sql.replace_editor_text(&sql);
                            obj_for_sql
                                .imp()
                                .workspace_stack
                                .set_visible_child_name("sql");
                            obj_for_sql.run_sql_statements();
                        });
                        table_row.add_suffix(&run_button);

                        let relation_for_inspector = (*relation).clone();
                        let obj = self.clone();
                        table_row.connect_activated(move |_| {
                            obj.inspect_relation_async(&relation_for_inspector);
                        });
                        row.add_row(&table_row);
                    }
                    rendered_table_rows += visible_count;

                    if visible_count < matching_relations.len() {
                        let more = adw::ActionRow::builder()
                            .title(format!(
                                "Showing {visible_count} of {} matching tables",
                                matching_relations.len()
                            ))
                            .subtitle("Refine the search to narrow down")
                            .use_markup(false)
                            .activatable(false)
                            .build();
                        more.add_css_class("dim-label");
                        row.add_row(&more);
                    }
                }
            }

            imp.schema_group.add(&row);
            row.set_expanded(is_expanded);

            let schema_name = schema.clone();
            let obj = self.clone();
            row.connect_expanded_notify(move |row| {
                if row.is_expanded() {
                    obj.imp()
                        .expanded_schemas
                        .borrow_mut()
                        .insert(schema_name.clone());
                    obj.select_schema(&schema_name);
                } else {
                    obj.imp().expanded_schemas.borrow_mut().remove(&schema_name);
                }
                obj.apply_sidebar_filter();
            });

            imp.schema_expander_rows.borrow_mut().push(row);
        }

        if total_schemas > MAX_SIDEBAR_RENDER_ROWS {
            let more = adw::ActionRow::builder()
                .title(format!(
                    "Showing first {MAX_SIDEBAR_RENDER_ROWS} of {total_schemas} schemas"
                ))
                .subtitle("Refine the search to narrow down")
                .use_markup(false)
                .activatable(false)
                .build();
            more.add_css_class("dim-label");
            imp.schema_group.add(&more);
            imp.schema_empty_row.replace(Some(more));
        } else if total_schemas == 0 {
            let empty = adw::ActionRow::builder()
                .title(if imp.relation_metadata_loading.get() {
                    "Loading schemas and tables…"
                } else if q.is_empty() {
                    "No schemas available"
                } else {
                    "No matching schemas or tables"
                })
                .use_markup(false)
                .activatable(false)
                .build();
            empty.add_css_class("dim-label");
            imp.schema_group.add(&empty);
            imp.schema_empty_row.replace(Some(empty));
        }
    }

    fn replace_explorer_schemas(&self, schemas: Vec<String>) {
        let imp = self.imp();
        let selected = imp
            .selected_schema
            .borrow()
            .as_ref()
            .filter(|selected| schemas.contains(selected))
            .cloned()
            .or_else(|| {
                schemas
                    .iter()
                    .find(|schema| schema.as_str() == "public")
                    .or_else(|| schemas.first())
                    .cloned()
            });

        *imp.all_schemas.borrow_mut() = schemas.clone();
        imp.all_relations.borrow_mut().clear();
        *imp.selected_schema.borrow_mut() = selected.clone();
        imp.expanded_schemas
            .borrow_mut()
            .retain(|schema| schemas.contains(schema));
        if let Some(schema) = selected {
            imp.expanded_schemas.borrow_mut().insert(schema);
        }
        imp.sql_catalog.set_schemas(schemas);
        imp.sql_catalog.set_relations(Vec::new());
        imp.sql_catalog.set_columns(Vec::new());
        self.apply_sidebar_filter();
        self.load_all_relations_async();
    }

    fn select_schema(&self, schema: &str) {
        let imp = self.imp();
        *imp.selected_schema.borrow_mut() = Some(schema.to_string());
        let relation_names = imp
            .all_relations
            .borrow()
            .iter()
            .filter(|relation| relation.schema == schema)
            .map(|relation| relation.name.clone())
            .collect();
        imp.sql_catalog.set_relations(relation_names);
    }

    fn load_all_relations_async(&self) {
        let Some(session) = self.imp().active_session.borrow().clone() else {
            return;
        };
        let request_id = self.imp().explorer_request_id.get().wrapping_add(1);
        self.imp().explorer_request_id.set(request_id);
        self.imp().relation_metadata_loading.set(true);
        let session_identity = session.identity();
        self.apply_sidebar_filter();

        let obj = self.clone();
        let session_for_cols = session.clone();
        let session_identity_for_cols = session_identity.clone();
        glib::spawn_future_local(async move {
            let handle = gio::spawn_blocking(move || session.fetch_all_relations_blocking());
            match handle.await {
                Ok(Ok(relations)) => {
                    let is_current = obj.imp().explorer_request_id.get() == request_id
                        && obj
                            .imp()
                            .active_session
                            .borrow()
                            .as_ref()
                            .is_some_and(|active| {
                                active.is_same_session_identity(&session_identity)
                            });
                    if is_current {
                        *obj.imp().all_relations.borrow_mut() = relations;
                        obj.imp().relation_metadata_loading.set(false);
                        let selected_schema = obj.imp().selected_schema.borrow().clone();
                        if let Some(schema) = selected_schema {
                            obj.select_schema(&schema);
                        }
                        obj.apply_sidebar_filter();

                        let obj_cols = obj.clone();
                        glib::spawn_future_local(async move {
                            let col_handle = gio::spawn_blocking(move || {
                                session_for_cols.fetch_all_columns_blocking()
                            });
                            if let Ok(Ok(columns)) = col_handle.await {
                                let still_current = obj_cols.imp().explorer_request_id.get()
                                    == request_id
                                    && obj_cols
                                        .imp()
                                        .active_session
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|active| {
                                            active.is_same_session_identity(
                                                &session_identity_for_cols,
                                            )
                                        });
                                if still_current {
                                    obj_cols.imp().sql_catalog.set_columns(columns);
                                }
                            }
                        });
                    }
                }
                Ok(Err(err_msg)) => {
                    let is_current = obj.imp().explorer_request_id.get() == request_id
                        && obj
                            .imp()
                            .active_session
                            .borrow()
                            .as_ref()
                            .is_some_and(|active| {
                                active.is_same_session_identity(&session_identity)
                            });
                    if is_current {
                        obj.imp().relation_metadata_loading.set(false);
                        obj.apply_sidebar_filter();
                        obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                            "Failed to load database objects: {err_msg}"
                        )));
                    }
                }
                Err(join_err) => {
                    let is_current = obj.imp().explorer_request_id.get() == request_id
                        && obj
                            .imp()
                            .active_session
                            .borrow()
                            .as_ref()
                            .is_some_and(|active| {
                                active.is_same_session_identity(&session_identity)
                            });
                    if is_current {
                        obj.imp().relation_metadata_loading.set(false);
                        obj.apply_sidebar_filter();
                        obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                            "worker/runtime: database object task failed: {join_err:?}"
                        )));
                    }
                }
            }
        });
    }

    fn inspect_relation_async(&self, rel: &RelationInfo) {
        let imp = self.imp();
        let Some(session) = imp.active_session.borrow().clone() else {
            return;
        };
        if imp.exact_count_in_flight.get() {
            self.cancel_exact_count_async();
        }
        let request_id = imp.inspector_request_id.get().wrapping_add(1);
        imp.inspector_request_id.set(request_id);
        *imp.inspected_relation.borrow_mut() = Some(rel.clone());
        *imp.preview_result.borrow_mut() = None;
        imp.preview_sort.set(None);
        imp.open_in_sql_button.set_sensitive(false);
        imp.preview_grid_scroller.set_child(None::<&gtk::Widget>);
        self.clear_inspector_sections();
        imp.inspector_empty_state
            .set_title(&format!("Loading {}.{}…", rel.schema, rel.name));
        imp.inspector_empty_state
            .set_description(Some("Loading relation details and sample rows."));
        self.apply_sidebar_filter();
        imp.workspace_stack.set_visible_child_name("inspector");
        if imp.split_view.is_collapsed() {
            imp.split_view.set_show_content(true);
        }

        let rel_owned = rel.clone();
        let session_identity = session.identity();

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let r_arg = rel_owned.clone();
            let handle = gio::spawn_blocking(move || {
                session.fetch_relation_inspector_blocking(&r_arg.schema, &r_arg.name)
            });

            match handle.await {
                Ok(Ok((cols, constraints, idxs, preview))) => {
                    if obj.imp().inspector_request_id.get() == request_id
                        && obj
                            .imp()
                            .active_session
                            .borrow()
                            .as_ref()
                            .is_some_and(|active| {
                                active.is_same_session_identity(&session_identity)
                            })
                    {
                        obj.render_relation_inspector(
                            &rel_owned,
                            &cols,
                            &constraints,
                            &idxs,
                            preview,
                        );
                    }
                }
                Ok(Err(err_msg)) => {
                    if obj.imp().inspector_request_id.get() == request_id {
                        obj.clear_inspector_sections();
                        obj.imp().inspector_empty_state.set_title(&format!(
                            "Could not load {}.{}",
                            rel_owned.schema, rel_owned.name
                        ));
                        obj.imp()
                            .inspector_empty_state
                            .set_description(Some(&err_msg));
                    }
                }
                Err(join_err) => {
                    if obj.imp().inspector_request_id.get() == request_id {
                        obj.clear_inspector_sections();
                        obj.imp().inspector_empty_state.set_title(&format!(
                            "Could not load {}.{}",
                            rel_owned.schema, rel_owned.name
                        ));
                        obj.imp()
                            .inspector_empty_state
                            .set_description(Some(&format!(
                                "The database worker failed: {join_err:?}"
                            )));
                    }
                }
            }
        });
    }

    fn render_relation_inspector(
        &self,
        rel: &RelationInfo,
        cols: &[ColumnInfo],
        constraints: &[ConstraintInfo],
        idxs: &[IndexInfo],
        preview: Result<TextResultSet, String>,
    ) {
        let imp = self.imp();
        *imp.inspected_relation.borrow_mut() = Some(rel.clone());
        imp.inspector_empty_state.set_visible(false);
        imp.inspector_header.set_visible(true);
        imp.overview_group.set_visible(true);
        imp.columns_group.set_visible(true);
        imp.constraints_group.set_visible(true);
        imp.indexes_group.set_visible(true);
        imp.inspector_preview_section.set_visible(true);
        self.apply_sidebar_filter();
        imp.open_in_sql_button.set_sensitive(true);
        imp.inspector_title_label
            .set_text(&format!("{}.{} · {}", rel.schema, rel.name, rel.kind));

        self.render_relation_overview(rel);

        imp.columns_group
            .set_title(&format!("Columns ({})", cols.len()));
        if cols.is_empty() {
            let empty = adw::ActionRow::builder()
                .title("No columns")
                .use_markup(false)
                .activatable(false)
                .build();
            empty.add_css_class("dim-label");
            imp.columns_group.add(&empty);
            imp.column_rows.borrow_mut().push(empty);
        }
        for col in cols {
            let null_str = if col.nullable { "NULL" } else { "NOT NULL" };
            let def_str = col
                .default_expr
                .as_deref()
                .map(|d| format!(" · DEFAULT {d}"))
                .unwrap_or_default();
            let row = adw::ActionRow::builder()
                .title(&col.name)
                .title_lines(1)
                .subtitle(format!("{} · {null_str}{def_str}", col.data_type))
                .subtitle_lines(1)
                .use_markup(false)
                .build();

            if col.is_primary_key {
                let pk = gtk::Label::new(Some("PRIMARY KEY"));
                pk.add_css_class("pg-pill");
                pk.add_css_class("pg-pill-accent");
                pk.set_valign(gtk::Align::Center);
                row.add_suffix(&pk);
            }

            imp.columns_group.add(&row);
            imp.column_rows.borrow_mut().push(row);
        }

        imp.constraints_group
            .set_title(&format!("Constraints ({})", constraints.len()));
        if constraints.is_empty() {
            let empty = adw::ActionRow::builder()
                .title("No primary key, foreign key, unique, or check constraints")
                .use_markup(false)
                .activatable(false)
                .build();
            empty.add_css_class("dim-label");
            imp.constraints_group.add(&empty);
            imp.constraint_rows.borrow_mut().push(empty);
        }
        for constraint in constraints {
            let row = adw::ActionRow::builder()
                .title(&constraint.name)
                .title_lines(1)
                .subtitle(&constraint.definition)
                .subtitle_lines(2)
                .use_markup(false)
                .subtitle_selectable(true)
                .build();
            let badge = gtk::Label::new(Some(&constraint.kind));
            badge.add_css_class("pg-pill");
            badge.add_css_class(match constraint.kind.as_str() {
                "PRIMARY KEY" => "pg-pill-accent",
                "FOREIGN KEY" => "pg-pill-warning",
                "UNIQUE" => "pg-pill-success",
                _ => "pg-pill-accent",
            });
            badge.set_valign(gtk::Align::Center);
            row.add_suffix(&badge);
            imp.constraints_group.add(&row);
            imp.constraint_rows.borrow_mut().push(row);
        }

        imp.indexes_group
            .set_title(&format!("Indexes ({})", idxs.len()));
        imp.indexes_group.set_description(
            Some("Usage counters and sizes are PostgreSQL observations. Counters may reset; zero scans alone does not mean an index is unused."),
        );
        if idxs.is_empty() {
            let empty = adw::ActionRow::builder()
                .title("No indexes")
                .use_markup(false)
                .activatable(false)
                .build();
            empty.add_css_class("dim-label");
            imp.indexes_group.add(&empty);
            imp.index_rows.borrow_mut().push(empty);
        }
        for idx in idxs {
            let flags = match (idx.is_primary, idx.is_unique) {
                (true, _) => "PRIMARY KEY",
                (false, true) => "UNIQUE",
                _ => "INDEX",
            };
            let subtitle = format!(
                "{} · {} · {} · {} scans · {} tuples read · {} heap fetches",
                idx.access_method,
                idx.columns,
                format_bytes(idx.size_bytes),
                idx.scans,
                idx.tuples_read,
                idx.tuples_fetched
            );
            let row = adw::ActionRow::builder()
                .title(&idx.name)
                .title_lines(1)
                .subtitle(&subtitle)
                .subtitle_lines(2)
                .use_markup(false)
                .subtitle_selectable(true)
                .build();
            row.set_tooltip_text(Some(&format!(
                "{}\nUsage counters may reset; zero scans alone is not evidence that an index should be removed.",
                idx.definition
            )));

            let badge = gtk::Label::new(Some(flags));
            badge.add_css_class("pg-pill");
            badge.add_css_class(if idx.is_primary {
                "pg-pill-accent"
            } else {
                "pg-pill-success"
            });
            badge.set_valign(gtk::Align::Center);
            row.add_suffix(&badge);

            imp.indexes_group.add(&row);
            imp.index_rows.borrow_mut().push(row);
        }

        *imp.preview_result.borrow_mut() = preview.as_ref().ok().cloned();
        imp.preview_sort.set(None);
        match preview {
            Ok(grid) => self.render_preview_grid(&grid),
            Err(error) => {
                imp.preview_header_label
                    .set_text("Data Preview · unavailable");
                imp.preview_grid_scroller.set_child(None::<&gtk::Widget>);
                imp.toast_overlay.add_toast(adw::Toast::new(&format!(
                    "Could not load preview rows: {error}"
                )));
            }
        }
    }

    fn clear_inspector_sections(&self) {
        let imp = self.imp();
        imp.inspector_empty_state
            .set_title("Select a table or view");
        imp.inspector_empty_state.set_description(Some(
            "Choose a relation in the database sidebar to inspect its columns, indexes, constraints, and sample rows.",
        ));
        imp.inspector_empty_state.set_visible(true);
        imp.inspector_header.set_visible(false);
        imp.overview_group.set_visible(false);
        imp.columns_group.set_visible(false);
        imp.constraints_group.set_visible(false);
        imp.indexes_group.set_visible(false);
        imp.inspector_preview_section.set_visible(false);
        for row in imp.overview_rows.borrow_mut().drain(..) {
            imp.overview_group.remove(&row);
        }
        for row in imp.column_rows.borrow_mut().drain(..) {
            imp.columns_group.remove(&row);
        }
        for row in imp.constraint_rows.borrow_mut().drain(..) {
            imp.constraints_group.remove(&row);
        }
        for row in imp.index_rows.borrow_mut().drain(..) {
            imp.indexes_group.remove(&row);
        }
        *imp.exact_count_row.borrow_mut() = None;
        *imp.exact_count_button.borrow_mut() = None;
    }

    fn render_relation_overview(&self, relation: &RelationInfo) {
        let imp = self.imp();
        for row in imp.overview_rows.borrow_mut().drain(..) {
            imp.overview_group.remove(&row);
        }
        imp.overview_group
            .set_title("Overview · statistics are database estimates where noted");

        let size = match relation.kind.as_str() {
            "view" => "Not stored for an ordinary view".to_string(),
            "partitioned_table" => {
                "Reported on individual partitions; parent size is not shown".to_string()
            }
            _ => format!(
                "{} · includes indexes and TOAST data",
                format_bytes(relation.total_bytes)
            ),
        };
        let rows = adw::ActionRow::builder()
            .title("Total size")
            .subtitle(size)
            .use_markup(false)
            .build();
        imp.overview_group.add(&rows);
        imp.overview_rows.borrow_mut().push(rows);

        let estimate = match (relation.kind.as_str(), relation.estimated_rows) {
            ("view", _) => "Not available for ordinary views".to_string(),
            ("partitioned_table", _) => {
                "Not available for the partitioned parent; inspect child partitions".to_string()
            }
            (_, Some(count)) => {
                format!("~{count} rows · estimate from pg_class.reltuples")
            }
            (_, None) => "No estimate available yet; run ANALYZE to collect statistics".into(),
        };
        let estimated_row = adw::ActionRow::builder()
            .title("Estimated rows")
            .subtitle(estimate)
            .use_markup(false)
            .build();
        let exact_row = adw::ActionRow::builder()
            .title("Exact rows")
            .subtitle("Not counted · exact counts are never run automatically")
            .use_markup(false)
            .build();
        let count_button = gtk::Button::with_label("Count exactly");
        count_button.add_css_class("flat");
        count_button.set_tooltip_text(Some(
            "Run COUNT(*) for this relation only. It may scan the full relation and can be slow; row-level security limits the count to rows visible to this connection.",
        ));
        let relation_for_count = relation.clone();
        let obj = self.clone();
        count_button.connect_clicked(move |_| {
            obj.count_relation_rows_async(&relation_for_count);
        });
        exact_row.add_suffix(&count_button);
        imp.exact_count_row.replace(Some(exact_row.clone()));
        imp.exact_count_button.replace(Some(count_button));

        imp.overview_group.add(&estimated_row);
        imp.overview_group.add(&exact_row);
        imp.overview_rows.borrow_mut().push(estimated_row);
        imp.overview_rows.borrow_mut().push(exact_row);

        let freshness = match (relation.kind.as_str(), relation.stats_updated_at.as_deref()) {
            ("view", _) => "Not available for ordinary views".to_string(),
            (_, Some(timestamp)) => {
                format!("Last ANALYZE or autoanalyze: {timestamp} · source: pg_stat_all_tables")
            }
            (_, None) => "No ANALYZE timestamp recorded; the row estimate may be stale".to_string(),
        };
        let freshness_row = adw::ActionRow::builder()
            .title("Statistics freshness")
            .subtitle(freshness)
            .subtitle_lines(2)
            .use_markup(false)
            .subtitle_selectable(true)
            .build();
        imp.overview_group.add(&freshness_row);
        imp.overview_rows.borrow_mut().push(freshness_row);

        if imp.exact_count_in_flight.get() {
            if let Some(button) = imp.exact_count_button.borrow().as_ref() {
                button.set_label("Waiting for previous count");
                button.set_sensitive(false);
            }
        }
    }

    fn render_preview_grid(&self, preview: &TextResultSet) {
        self.update_preview_scroller_height();
        let imp = self.imp();
        let label = if preview.truncated {
            format!(
                "Data Preview · first {INSPECTOR_PREVIEW_LIMIT} rows shown; additional rows exist"
            )
        } else if preview.rows.is_empty() {
            "Data Preview · no visible rows".to_string()
        } else {
            format!(
                "Data Preview · {} rows (maximum {INSPECTOR_PREVIEW_LIMIT})",
                preview.rows.len()
            )
        };
        imp.preview_header_label.set_text(&label);
        let sorted_column = imp.preview_sort.get();
        let displayed = sorted_column
            .map(|(column, descending)| sort_preview_rows(preview, column, descending))
            .unwrap_or_else(|| preview.clone());
        let table = build_result_table(&displayed, MAX_GRID_RENDER_ROWS, self, sorted_column);
        imp.preview_grid_scroller.set_child(Some(&table));
    }

    fn sort_inspector_preview(&self, column: usize) {
        let Some(preview) = self.imp().preview_result.borrow().clone() else {
            return;
        };
        if column >= preview.columns.len() {
            return;
        }
        let descending = match self.imp().preview_sort.get() {
            Some((current_column, descending)) if current_column == column => !descending,
            _ => false,
        };
        self.imp().preview_sort.set(Some((column, descending)));
        self.render_preview_grid(&preview);
    }

    fn count_relation_rows_async(&self, relation: &RelationInfo) {
        let imp = self.imp();
        if imp.exact_count_in_flight.get() {
            self.cancel_exact_count_async();
            return;
        }
        if imp.sql_query_in_flight.get() {
            imp.toast_overlay.add_toast(adw::Toast::new(
                "Wait for the current SQL query to finish before counting rows.",
            ));
            return;
        }
        let Some(session) = imp.active_session.borrow().clone() else {
            return;
        };
        if !imp.is_connected.get() {
            return;
        }

        let generation = imp.exact_count_generation.get().wrapping_add(1);
        imp.exact_count_generation.set(generation);
        imp.exact_count_in_flight.set(true);
        imp.exact_count_cancel_requested.set(false);
        let session_identity = session.identity();
        let relation_owned = relation.clone();
        if let Some(button) = imp.exact_count_button.borrow().as_ref() {
            button.set_label("Cancel count");
            button.set_tooltip_text(Some("Cancel the exact row count in progress"));
        }
        if let Some(row) = imp.exact_count_row.borrow().as_ref() {
            row.set_subtitle("Counting visible rows; this may scan the full relation…");
        }

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let count_relation = relation_owned.clone();
            let handle = gio::spawn_blocking(move || {
                session.count_relation_rows_blocking(&count_relation.schema, &count_relation.name)
            });
            let result = handle.await;
            let is_current_count = obj.imp().exact_count_generation.get() == generation;
            if is_current_count {
                obj.imp().exact_count_in_flight.set(false);
                let canceled = obj.imp().exact_count_cancel_requested.replace(false);
                let same_session = obj
                    .imp()
                    .active_session
                    .borrow()
                    .as_ref()
                    .is_some_and(|active| active.is_same_session_identity(&session_identity));
                let same_relation =
                    obj.imp()
                        .inspected_relation
                        .borrow()
                        .as_ref()
                        .is_some_and(|active| {
                            active.schema == relation_owned.schema
                                && active.name == relation_owned.name
                        });
                if same_session && same_relation {
                    if let Some(button) = obj.imp().exact_count_button.borrow().as_ref() {
                        button.set_label("Count exactly");
                        button.set_sensitive(true);
                        button.set_tooltip_text(Some(
                            "Run COUNT(*) for this relation only. It may scan the full relation and can be slow.",
                        ));
                    }
                    match result {
                        Ok(Ok(count)) => {
                            let time = current_local_timestamp();
                            if let Some(row) = obj.imp().exact_count_row.borrow().as_ref() {
                                row.set_subtitle(&format!(
                                    "{count} rows · exact COUNT(*) visible to this connection · counted at {time}"
                                ));
                            }
                        }
                        Ok(Err(error)) if canceled => {
                            if let Some(row) = obj.imp().exact_count_row.borrow().as_ref() {
                                row.set_subtitle("Count canceled · no exact row count available");
                            }
                            if !error.to_lowercase().contains("cancel") {
                                obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                                    "Exact count stopped with an error: {error}"
                                )));
                            }
                        }
                        Ok(Err(error)) => {
                            if let Some(row) = obj.imp().exact_count_row.borrow().as_ref() {
                                row.set_subtitle("Exact count failed · see notification");
                            }
                            obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                                "Exact count failed: {error}"
                            )));
                        }
                        Err(error) => {
                            if let Some(row) = obj.imp().exact_count_row.borrow().as_ref() {
                                row.set_subtitle("Exact count failed · see notification");
                            }
                            obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                                "worker/runtime: exact count failed: {error:?}"
                            )));
                        }
                    }
                } else if let Some(button) = obj.imp().exact_count_button.borrow().as_ref() {
                    button.set_label("Count exactly");
                    button.set_sensitive(true);
                }
            }
        });
    }

    fn cancel_exact_count_async(&self) {
        let imp = self.imp();
        if !imp.exact_count_in_flight.get() {
            return;
        }
        let Some(session) = imp.active_session.borrow().clone() else {
            return;
        };
        let generation = imp.exact_count_generation.get();
        imp.exact_count_cancel_requested.set(true);
        if let Some(button) = imp.exact_count_button.borrow().as_ref() {
            button.set_label("Cancelling…");
            button.set_sensitive(false);
        }

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let handle = gio::spawn_blocking(move || session.cancel_query_blocking());
            if let Err(error) = handle.await {
                if obj.imp().exact_count_generation.get() == generation {
                    obj.imp().exact_count_cancel_requested.set(false);
                    if let Some(button) = obj.imp().exact_count_button.borrow().as_ref() {
                        button.set_label("Cancel count");
                        button.set_sensitive(true);
                    }
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Could not cancel exact count: {error:?}"
                    )));
                }
            }
        });
    }

    fn render_connection_status(&self) {
        let imp = self.imp();

        if let Some(old_row) = imp.conn_row.borrow_mut().take() {
            imp.connection_group.remove(&old_row);
        }

        let connected = imp.is_connected.get();
        let connecting = imp.is_connecting.get();
        let reconnecting = imp.is_reconnecting.get();
        let active_cfg = imp.active_config.borrow().clone();
        let last_err = imp.last_conn_error.borrow().clone();
        let connection_state = connection_ui_state(connected, connecting, last_err.is_some());

        imp.refresh_schema_button.set_sensitive(connected);
        imp.refresh_sessions_button
            .set_sensitive(connected && !imp.session_refresh_in_flight.get());
        imp.connection_status_spinner.set_spinning(connecting);
        imp.connection_status_spinner.set_visible(connecting);
        imp.connection_status_icon.set_visible(!connecting);
        imp.connection_status_label
            .set_visible(connecting || !connected);
        imp.connection_status_button.set_sensitive(!connecting);

        if connecting {
            imp.connection_status_label
                .set_text(match connection_state {
                    ConnectionUiState::Switching => "Switching…",
                    ConnectionUiState::Connecting if reconnecting => "Reconnecting…",
                    _ => "Connecting…",
                });
            imp.connection_status_button
                .set_tooltip_text(Some(if reconnecting {
                    "Reconnecting to PostgreSQL"
                } else if connection_state == ConnectionUiState::Switching {
                    "Connecting to the selected profile; the current session remains available"
                } else {
                    "Connecting to PostgreSQL"
                }));
        } else if connected {
            imp.connection_status_label.set_text("Connected");
            imp.connection_status_button.set_tooltip_text(Some(
                active_cfg
                    .as_ref()
                    .map(|cfg| format!("Connected to {}. Click to edit the connection.", cfg.name))
                    .unwrap_or_else(|| "Connected to PostgreSQL".to_string())
                    .as_str(),
            ));
        } else if last_err.is_some() {
            imp.connection_status_label.set_text("Connection error");
            imp.connection_status_button.set_tooltip_text(Some(
                "The connection failed. Click to edit the connection or retry.",
            ));
        } else {
            imp.connection_status_label.set_text("Connect");
            imp.connection_status_button
                .set_tooltip_text(Some("Connect to PostgreSQL"));
        }

        for class in ["success", "error"] {
            imp.connection_status_icon.remove_css_class(class);
        }
        if connection_state == ConnectionUiState::Connected {
            imp.connection_status_icon.add_css_class("success");
        } else if connection_state == ConnectionUiState::Failed {
            imp.connection_status_icon.add_css_class("error");
            imp.connection_status_icon
                .set_icon_name(Some("dialog-warning-symbolic"));
        } else {
            imp.connection_status_icon
                .set_icon_name(Some("network-server-symbolic"));
        }

        match (connected, active_cfg) {
            (true, Some(cfg)) => {
                if let Some(sidebar) = imp.split_view.sidebar() {
                    sidebar.set_visible(true);
                }
                imp.split_view.set_min_sidebar_width(250.0);
                imp.split_view.set_max_sidebar_width(360.0);
                imp.split_view.set_sidebar_width_fraction(0.26);
                if imp.split_view.is_collapsed() {
                    imp.split_view.set_show_content(true);
                }
                imp.root_stack.set_visible_child_name("connected");
                imp.workspace_title_stack.set_visible(true);

                let paned = imp.sql_output_paned.get();
                self.schedule_initial_split(&paned);

                let connection_subtitle = if connecting {
                    format!(
                        "Connected · {}{}\nConnecting to {}",
                        cfg.display_target(),
                        if cfg.read_only { " · Read-only" } else { "" },
                        imp.pending_connection_target
                            .borrow()
                            .as_deref()
                            .unwrap_or("selected profile")
                    )
                } else {
                    format!(
                        "Connected · {}{}",
                        cfg.display_target(),
                        if cfg.read_only { " · Read-only" } else { "" }
                    )
                };
                let row = adw::ActionRow::builder()
                    .title(&cfg.name)
                    .title_lines(1)
                    .subtitle(connection_subtitle)
                    .subtitle_lines(3)
                    .use_markup(false)
                    .activatable(!connecting)
                    .build();

                let server_icon = gtk::Image::from_icon_name("network-server-symbolic");
                server_icon.add_css_class("success");
                row.add_prefix(&server_icon);

                let obj = self.clone();
                row.connect_activated(move |_| {
                    obj.open_connection_dialog();
                });

                imp.connection_group.add(&row);
                *imp.conn_row.borrow_mut() = Some(row);

                if self.sql_editor_text().trim().is_empty() {
                    self.replace_editor_text(
                        "SELECT\n  current_database() AS db,\n  current_user AS role,\n  version() AS server_version;",
                    );
                }
            }
            (_, cfg_opt) => {
                if let Some(sidebar) = imp.split_view.sidebar() {
                    sidebar.set_visible(false);
                }
                imp.split_view.set_min_sidebar_width(0.0);
                imp.split_view.set_max_sidebar_width(0.0);
                imp.split_view.set_sidebar_width_fraction(0.0);
                imp.root_stack.set_visible_child_name("disconnected");
                imp.workspace_title_stack.set_visible(false);

                if matches!(
                    connection_state,
                    ConnectionUiState::Connecting | ConnectionUiState::Switching
                ) {
                    imp.status_page_title.set_text(if reconnecting {
                        "Reconnecting to PostgreSQL"
                    } else {
                        "Connecting to PostgreSQL"
                    });
                    imp.status_page_description.set_text(if reconnecting {
                        "Restoring the saved PostgreSQL connection."
                    } else {
                        "The connection attempt is in progress. Cancel it or wait for the result."
                    });
                } else if connection_state == ConnectionUiState::Failed {
                    let err = last_err.as_deref().unwrap_or("The connection failed.");
                    imp.status_page_title.set_text("Connection Failed");
                    let profile = cfg_opt
                        .as_ref()
                        .map(|cfg| {
                            format!("\n\nSaved profile: {} · {}", cfg.name, cfg.display_target())
                        })
                        .unwrap_or_default();
                    imp.status_page_description
                        .set_text(&format!("{err}{profile}"));
                } else {
                    imp.status_page_title.set_text("Connect to PostgreSQL");
                    let profile = cfg_opt
                        .as_ref()
                        .map(|cfg| format!("Saved profile: {}\n{}", cfg.name, cfg.display_target()))
                        .unwrap_or_else(|| "Choose a PostgreSQL connection profile.".to_string());
                    imp.status_page_description.set_text(&format!(
                        "{profile}\n\nConnect to browse schemas, run SQL, and monitor sessions and locks."
                    ));
                }

                let (title, subtitle, icon_cls) = match cfg_opt {
                    Some(cfg) => {
                        let state = if connecting {
                            if reconnecting {
                                "Reconnecting"
                            } else {
                                "Connecting"
                            }
                        } else if last_err.is_some() {
                            "Connection error"
                        } else {
                            "Disconnected"
                        };
                        let target = cfg.display_target();
                        let icon_class = if last_err.is_some() {
                            if connecting {
                                "accent"
                            } else {
                                "error"
                            }
                        } else {
                            "dim-label"
                        };
                        (cfg.name, format!("{state} · {target}"), icon_class)
                    }
                    None => (
                        "Not connected".to_string(),
                        "Click to connect to PostgreSQL".to_string(),
                        "dim-label",
                    ),
                };

                let row = adw::ActionRow::builder()
                    .title(&title)
                    .subtitle(&subtitle)
                    .use_markup(false)
                    .activatable(true)
                    .build();

                let server_icon = gtk::Image::from_icon_name("network-server-symbolic");
                server_icon.add_css_class(icon_cls);
                row.add_prefix(&server_icon);

                let obj = self.clone();
                row.connect_activated(move |_| {
                    obj.open_connection_dialog();
                });

                imp.connection_group.add(&row);
                *imp.conn_row.borrow_mut() = Some(row);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_ui_state_distinguishes_idle_attempt_success_and_switching() {
        assert_eq!(
            connection_ui_state(false, false, false),
            ConnectionUiState::Disconnected
        );
        assert_eq!(
            connection_ui_state(false, true, false),
            ConnectionUiState::Connecting
        );
        assert_eq!(
            connection_ui_state(false, false, true),
            ConnectionUiState::Failed
        );
        assert_eq!(
            connection_ui_state(true, false, false),
            ConnectionUiState::Connected
        );
        assert_eq!(
            connection_ui_state(true, true, false),
            ConnectionUiState::Switching
        );
    }

    #[test]
    fn connection_dialog_height_adapts_to_short_and_tall_windows() {
        assert_eq!(connection_dialog_content_height(520), 440);
        assert_eq!(connection_dialog_content_height(900), 640);
        assert_eq!(connection_dialog_content_height(320), 240);
    }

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

    fn session(
        pid: i32,
        state: Option<&str>,
        wait_event_type: Option<&str>,
        blocked_by_pids: Vec<i32>,
    ) -> ActiveSessionInfo {
        ActiveSessionInfo {
            pid,
            database: "app".into(),
            user: "tester".into(),
            state: state.map(str::to_string),
            wait_event_type: wait_event_type.map(str::to_string),
            wait_event: None,
            query: None,
            duration_ms: None,
            transaction_duration_ms: None,
            blocked_by_pids,
        }
    }

    #[test]
    fn session_state_classification_distinguishes_active_idle_waiting_and_blocked() {
        assert_eq!(
            classify_session_activity(&session(1, Some("active"), None, vec![])),
            SessionActivity::Active
        );
        assert_eq!(
            classify_session_activity(&session(2, Some("idle in transaction"), None, vec![])),
            SessionActivity::Idle
        );
        assert_eq!(
            classify_session_activity(&session(3, Some("active"), Some("IO"), vec![])),
            SessionActivity::Waiting
        );
        let mut waiting_without_type = session(5, Some("active"), None, vec![]);
        waiting_without_type.wait_event = Some("DataFileRead".into());
        assert_eq!(
            classify_session_activity(&waiting_without_type),
            SessionActivity::Waiting
        );
        assert_eq!(
            classify_session_activity(&session(4, Some("active"), None, vec![1])),
            SessionActivity::Blocked
        );
    }

    #[test]
    fn session_rows_show_reverse_blocking_relationships() {
        let rows = build_session_table_rows(&[
            session(10, Some("active"), None, vec![]),
            session(20, Some("active"), None, vec![10]),
            session(30, Some("active"), None, vec![10]),
        ]);

        assert_eq!(rows[0].blocking_pids, vec![20, 30]);
        assert_eq!(rows[1].session.blocked_by_pids, vec![10]);
        assert!(rows[2].blocking_pids.is_empty());
    }

    #[test]
    fn session_durations_are_readable_at_millisecond_and_longer_scales() {
        assert_eq!(format_session_duration(None), "—");
        assert_eq!(format_session_duration(Some(45)), "45 ms");
        assert_eq!(format_session_duration(Some(1_234)), "1.2s");
        assert_eq!(format_session_duration(Some(60_000)), "1m 00s");
        assert_eq!(format_session_duration(Some(3_600_000)), "1h 00m 00s");
    }

    #[test]
    fn monitoring_status_messages_keep_the_last_success_and_report_recovery() {
        assert_eq!(
            monitoring_refreshing_status(Some("10:15:30")),
            "Refreshing monitoring data… · Last successful refresh at 10:15:30"
        );
        assert_eq!(
            monitoring_failure_status("Monitoring unavailable", "timeout", Some("10:15:30")),
            "Monitoring unavailable: timeout · Showing data from last successful refresh at 10:15:30"
        );
        assert_eq!(
            monitoring_failure_status("Monitoring unavailable", "timeout", None),
            "Monitoring unavailable: timeout · No successful refresh yet"
        );
        assert_eq!(
            monitoring_success_status(0, "10:15:45"),
            "Monitoring available · No sessions are currently visible · Last successful refresh at 10:15:45"
        );
        assert_eq!(
            monitoring_success_status(3, "10:15:45"),
            "Monitoring available · 3 sessions · Last successful refresh at 10:15:45"
        );
    }

    #[test]
    fn null_and_empty_result_cells_have_distinct_display_values() {
        assert_eq!(format_cell_display(&None).0, "NULL");
        assert_eq!(format_cell_display(&Some(String::new())).0, "\"\" (empty)");
    }

    #[test]
    fn preview_sort_orders_numeric_values_and_keeps_nulls_last() {
        let result = TextResultSet {
            columns: vec!["year".into()],
            rows: vec![
                vec![Some("2024".into())],
                vec![None],
                vec![Some("1999".into())],
                vec![Some(String::new())],
            ],
            truncated: true,
            command_rows: None,
        };

        let ascending = sort_preview_rows(&result, 0, false);
        assert_eq!(
            ascending.rows,
            vec![
                vec![Some(String::new())],
                vec![Some("1999".into())],
                vec![Some("2024".into())],
                vec![None],
            ]
        );
        assert!(ascending.truncated);

        let descending = sort_preview_rows(&result, 0, true);
        assert_eq!(
            descending.rows,
            vec![
                vec![Some("2024".into())],
                vec![Some("1999".into())],
                vec![Some(String::new())],
                vec![None],
            ]
        );
    }

    #[test]
    fn selected_rows_export_only_the_selected_tsv_rows() {
        let grid = TextResultSet {
            columns: vec!["name".to_string()],
            rows: vec![
                vec![Some("first".to_string())],
                vec![Some("second".to_string())],
                vec![Some("third".to_string())],
            ],
            truncated: false,
            command_rows: None,
        };
        assert_eq!(grid_to_tsv_rows(&grid, [1]), "name\nsecond\n");
    }

    #[test]
    fn truncated_results_explain_that_more_rows_may_exist() {
        let grid = TextResultSet {
            columns: vec!["name".to_string()],
            rows: vec![vec![Some("row".to_string())]],
            truncated: true,
            command_rows: None,
        };
        assert!(result_summary_text(&grid).contains("Fetch limit reached; more rows may exist"));
    }

    #[test]
    fn result_summaries_keep_empty_columns_and_command_row_counts() {
        let empty_select = TextResultSet {
            columns: vec!["id".to_string(), "name".to_string()],
            rows: Vec::new(),
            truncated: false,
            command_rows: Some(0),
        };
        assert_eq!(result_summary_text(&empty_select), "0 rows • 2 columns");

        let update = TextResultSet {
            columns: Vec::new(),
            rows: Vec::new(),
            truncated: false,
            command_rows: Some(12),
        };
        assert_eq!(
            result_summary_text(&update),
            "Statement completed • 12 rows affected"
        );
    }

    #[test]
    fn numeric_alignment_requires_numeric_values() {
        let numeric = TextResultSet {
            columns: vec!["count".to_string()],
            rows: vec![
                vec![None],
                vec![Some("12".to_string())],
                vec![Some("1.5".to_string())],
            ],
            truncated: false,
            command_rows: None,
        };
        assert!(is_numeric_column(&numeric, 0));

        let mixed = TextResultSet {
            columns: vec!["value".to_string()],
            rows: vec![
                vec![Some("12".to_string())],
                vec![Some("unknown".to_string())],
            ],
            truncated: false,
            command_rows: None,
        };
        assert!(!is_numeric_column(&mixed, 0));
    }

    #[test]
    fn only_a_trailing_text_column_expands() {
        assert_eq!(expandable_text_column(&[false, false, true]), None);
        assert_eq!(expandable_text_column(&[true, false]), Some(1));
        assert_eq!(expandable_text_column(&[true, true]), None);
    }

    #[test]
    fn explain_node_runtime_fraction_handles_loops_and_bounds() {
        let node = ExplainPlanNode {
            node_type: "Index Scan".into(),
            relation_name: Some("users".into()),
            alias: None,
            join_type: None,
            estimated_rows: Some(10.0),
            actual_rows: Some(10.0),
            total_cost: Some(5.0),
            actual_total_time_ms: Some(12.5),
            actual_loops: Some(4.0),
            shared_hit_blocks: None,
            shared_read_blocks: None,
            children: vec![],
        };
        assert_eq!(plan_node_runtime_fraction(&node, 100.0), Some(0.5));
        assert_eq!(plan_node_runtime_fraction(&node, 25.0), Some(1.0));
        assert_eq!(plan_node_runtime_fraction(&node, 0.0), None);
    }
}
