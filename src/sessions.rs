/* sessions.rs
 *
 * Sessions & Locks data model, column factories, and Session Inspector dialog.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use pgwatch_core::ActiveSessionInfo;
use sourceview5::prelude::BufferExt;

use crate::format::sql_preview;
use crate::window::PgwatchWindow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionActivity {
    Active,
    Idle,
    Waiting,
    Blocked,
    Other,
}

#[derive(Clone)]
pub(crate) struct SessionTableRow {
    pub(crate) session: ActiveSessionInfo,
    pub(crate) activity: SessionActivity,
    pub(crate) blocking_pids: Vec<i32>,
}

#[derive(Clone, Copy)]
pub(crate) enum SessionColumn {
    Pid,
    State,
    User,
    Database,
    Duration,
    WaitEvent,
    Locks,
    Query,
    Actions,
}

impl SessionColumn {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Pid => "PID",
            Self::State => "State",
            Self::User => "User",
            Self::Database => "Database",
            Self::Duration => "Duration",
            Self::WaitEvent => "Wait",
            Self::Locks => "Locks",
            Self::Query => "Query",
            Self::Actions => "Actions",
        }
    }

    pub(crate) fn width(self) -> i32 {
        match self {
            Self::Pid => 58,
            Self::State => 84,
            Self::User => 112,
            Self::Database => 112,
            Self::Duration => 78,
            Self::WaitEvent => 168,
            Self::Locks => 86,
            Self::Query => -1,
            Self::Actions => 78,
        }
    }

    fn is_numeric(self) -> bool {
        matches!(self, Self::Pid | Self::Duration)
    }
}

pub(crate) fn classify_session_activity(session: &ActiveSessionInfo) -> SessionActivity {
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

pub(crate) fn build_session_table_rows(sessions: &[ActiveSessionInfo]) -> Vec<SessionTableRow> {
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

pub(crate) fn format_session_duration(duration_ms: Option<i64>) -> String {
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

pub(crate) fn monitoring_refreshing_status(last_success: Option<&str>) -> String {
    match last_success {
        Some(time) => {
            format!("Refreshing monitoring data… · Last successful refresh at {time}")
        }
        None => "Refreshing monitoring data… · No successful refresh yet".into(),
    }
}

pub(crate) fn monitoring_success_status(session_count: usize, time: &str) -> String {
    let session_summary = if session_count == 0 {
        "No sessions are currently visible".to_string()
    } else {
        format!("{session_count} sessions")
    };
    format!("Monitoring available · {session_summary} · Last successful refresh at {time}")
}

pub(crate) fn monitoring_failure_status(
    prefix: &str,
    error: &str,
    last_success: Option<&str>,
) -> String {
    let last_success = last_success
        .map(|time| format!("Showing data from last successful refresh at {time}"))
        .unwrap_or_else(|| "No successful refresh yet".into());
    format!("{prefix}: {error} · {last_success}")
}

pub(crate) fn session_activity_label(row: &SessionTableRow) -> String {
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

pub(crate) fn session_activity_css_class(activity: SessionActivity) -> &'static str {
    match activity {
        SessionActivity::Active => "pg-pill-success",
        SessionActivity::Idle => "pg-pill-neutral",
        SessionActivity::Waiting => "pg-pill-warning",
        SessionActivity::Blocked => "pg-pill-error",
        SessionActivity::Other => "pg-pill-neutral",
    }
}

pub(crate) fn open_session_inspector_dialog(window: &PgwatchWindow, row: &SessionTableRow) {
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
                win.imp().toast_overlay.add_toast(
                    adw::Toast::builder()
                        .title("Copied session query")
                        .timeout(2)
                        .build(),
                );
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

pub(crate) fn session_column_factory(column: SessionColumn) -> gtk::SignalListItemFactory {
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
                    let pids: Vec<String> =
                        session.blocked_by_pids.iter().map(i32::to_string).collect();
                    parts.push(format!("Wait: {}", pids.join(", ")));
                }
                if !row.blocking_pids.is_empty() {
                    let pids: Vec<String> = row.blocking_pids.iter().map(i32::to_string).collect();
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
            SessionColumn::Actions => (String::new(), None),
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

pub(crate) fn session_actions_factory(window: &PgwatchWindow) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let win_weak = window.downgrade();
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row_box.set_halign(gtk::Align::Center);
        row_box.set_valign(gtk::Align::Center);

        let cancel_btn = gtk::Button::builder()
            .icon_name("process-stop-symbolic")
            .tooltip_text("Cancel Query (pg_cancel_backend)")
            .build();
        cancel_btn.add_css_class("flat");
        cancel_btn.add_css_class("pg-session-action-btn");

        let terminate_btn = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Terminate Session (pg_terminate_backend)")
            .build();
        terminate_btn.add_css_class("flat");
        terminate_btn.add_css_class("error");
        terminate_btn.add_css_class("pg-session-action-btn");

        {
            let win_weak = win_weak.clone();
            let list_item_weak = list_item.downgrade();
            cancel_btn.connect_clicked(move |_| {
                let Some(win) = win_weak.upgrade() else {
                    return;
                };
                let Some(item) = list_item_weak
                    .upgrade()
                    .and_then(|li| li.item())
                    .and_downcast::<glib::BoxedAnyObject>()
                else {
                    return;
                };
                let pid = item.borrow::<SessionTableRow>().session.pid;
                let Some(session) = win.imp().active_session.borrow().clone() else {
                    return;
                };
                let win_cb = win.clone();
                glib::spawn_future_local(async move {
                    let res = gio::spawn_blocking(move || session.cancel_backend_blocking(pid)).await;
                    let msg = match res {
                        Ok(Ok(true)) => format!("Cancelled query on PID {pid}"),
                        Ok(Ok(false)) => format!("PID {pid} had no active query to cancel"),
                        Ok(Err(err)) => format!("Cancel failed for PID {pid}: {err}"),
                        Err(_) => "Cancel request worker failed".to_string(),
                    };
                    win_cb.imp().toast_overlay.add_toast(
                        adw::Toast::builder().title(&msg).timeout(2).build(),
                    );
                });
            });
        }

        {
            let win_weak = win_weak.clone();
            let list_item_weak = list_item.downgrade();
            terminate_btn.connect_clicked(move |_| {
                let Some(win) = win_weak.upgrade() else {
                    return;
                };
                let Some(item) = list_item_weak
                    .upgrade()
                    .and_then(|li| li.item())
                    .and_downcast::<glib::BoxedAnyObject>()
                else {
                    return;
                };
                let row = item.borrow::<SessionTableRow>().clone();
                let pid = row.session.pid;
                let dialog = adw::AlertDialog::builder()
                    .heading(format!("Terminate session PID {pid}?"))
                    .body(format!(
                        "This calls pg_terminate_backend({pid}) and closes the PostgreSQL connection for user '{}'. Uncommitted transactions will be rolled back.",
                        row.session.user
                    ))
                    .build();
                dialog.add_response("cancel", "Keep Session");
                dialog.add_response("terminate", "Terminate");
                dialog.set_response_appearance("terminate", adw::ResponseAppearance::Destructive);
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");
                let win_cb = win.clone();
                dialog.connect_response(None, move |_, response| {
                    if response != "terminate" {
                        return;
                    }
                    let Some(session) = win_cb.imp().active_session.borrow().clone() else {
                        return;
                    };
                    let win_after = win_cb.clone();
                    glib::spawn_future_local(async move {
                        let res =
                            gio::spawn_blocking(move || session.terminate_backend_blocking(pid))
                                .await;
                        let msg = match res {
                            Ok(Ok(true)) => format!("Terminated session PID {pid}"),
                            Ok(Ok(false)) => format!("Session PID {pid} was already closed"),
                            Ok(Err(err)) => format!("Terminate failed for PID {pid}: {err}"),
                            Err(_) => "Terminate request worker failed".to_string(),
                        };
                        win_after.imp().toast_overlay.add_toast(
                            adw::Toast::builder().title(&msg).timeout(2).build(),
                        );
                        win_after.refresh_sessions_now();
                    });
                });
                dialog.present(Some(&win));
            });
        }

        row_box.append(&cancel_btn);
        row_box.append(&terminate_btn);
        list_item.set_child(Some(&row_box));
    });

    factory.connect_bind(|_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(row_box) = list_item.child().and_downcast::<gtk::Box>() else {
            return;
        };
        let Some(cancel_btn) = row_box.first_child().and_downcast::<gtk::Button>() else {
            return;
        };
        let Some(row) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let row = row.borrow::<SessionTableRow>();
        let is_active = matches!(
            row.activity,
            SessionActivity::Active | SessionActivity::Waiting | SessionActivity::Blocked
        );
        cancel_btn.set_sensitive(is_active);
    });

    factory
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
