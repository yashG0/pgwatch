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
use std::time::{Duration, Instant};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use pgwatch_core::{
    classify_statement_risk, redact_sensitive_sql, split_sql_statements, ActiveSessionInfo,
    ColumnInfo, ConstraintInfo, DatabasePerformanceOverview, IndexInfo, PgConnectionConfig,
    PgSession, RelationInfo, SslMode, StatementRisk, TextResultSet, ZeroScanIndexInfo,
    INSPECTOR_PREVIEW_LIMIT,
};
use sourceview5::prelude::{BufferExt, ViewExt};

use crate::secrets;
use crate::settings::{all_profiles, forget_saved_password, load_settings, persist_connection};
use crate::sql_editor::{attach_sql_editor, SqlCompletionCatalog, SqlEditorController};

const MAX_SIDEBAR_RENDER_ROWS: usize = 150;
const MAX_HISTORY_ITEMS: usize = 250;

use crate::explain::{build_plan_table, count_plan_nodes};
use crate::format::{
    connection_ui_state, current_local_date_iso, current_local_timestamp, execution_error_details,
    format_bytes, format_connection_error, format_date_dmy, format_duration,
    format_history_date_heading, history_date_and_time, history_entry_matches,
    history_status_for_error, record_history_entry, redact_known_secret,
    split_connection_error_message, sql_preview, yesterday_local_date_iso, ConnectError,
    ConnectionUiState, HistoryStatus, QueryHistoryEntry,
};
use crate::results::{
    build_result_panel, build_result_table, result_summary_text, sort_preview_rows,
    MAX_GRID_RENDER_ROWS,
};
use crate::sessions::{
    build_session_table_rows, monitoring_failure_status, monitoring_refreshing_status,
    monitoring_success_status, open_session_inspector_dialog, session_actions_factory,
    session_activity_label, session_column_factory, SessionColumn, SessionTableRow,
};
use crate::styles::install_css;

fn set_connection_badge(badge: &gtk::Label, text: &str, status_class: &str) {
    for class in [
        "pg-pill-accent",
        "pg-pill-neutral",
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

#[derive(Clone)]
struct ConnectionStatusBanner {
    card: gtk::Box,
    icon: gtk::Image,
    spinner: gtk::Spinner,
    title: gtk::Label,
    subtitle: gtk::Label,
    badge: gtk::Label,
    details_expander: gtk::Expander,
    details_label: gtk::Label,
}

impl ConnectionStatusBanner {
    fn new() -> Self {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.add_css_class("pg-conn-banner");

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        top.set_valign(gtk::Align::Center);

        let icon = gtk::Image::builder()
            .icon_name("network-server-symbolic")
            .pixel_size(18)
            .valign(gtk::Align::Center)
            .build();
        icon.add_css_class("dim-label");

        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        spinner.set_valign(gtk::Align::Center);
        spinner.set_tooltip_text(Some("Connection operation in progress"));

        let text_col = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text_col.set_hexpand(true);
        text_col.set_valign(gtk::Align::Center);

        let title = gtk::Label::new(Some("Ready to connect"));
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        title.add_css_class("heading");

        let subtitle = gtk::Label::new(Some(
            "Run Test Connection to verify this profile before connecting.",
        ));
        subtitle.set_xalign(0.0);
        subtitle.set_wrap(true);
        subtitle.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        subtitle.set_selectable(true);
        subtitle.add_css_class("dim-label");
        subtitle.add_css_class("caption");

        text_col.append(&title);
        text_col.append(&subtitle);

        let badge = gtk::Label::new(Some("NOT TESTED"));
        badge.add_css_class("pg-pill");
        badge.add_css_class("pg-pill-neutral");
        badge.set_valign(gtk::Align::Center);

        top.append(&icon);
        top.append(&spinner);
        top.append(&text_col);
        top.append(&badge);

        let details_label = gtk::Label::new(None);
        details_label.set_xalign(0.0);
        details_label.set_wrap(true);
        details_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        details_label.set_selectable(true);
        details_label.set_margin_top(6);
        details_label.add_css_class("pg-conn-detail-box");

        let details_expander = gtk::Expander::new(Some("Technical details"));
        details_expander.set_child(Some(&details_label));
        details_expander.set_visible(false);
        details_expander.set_expanded(false);

        card.append(&top);
        card.append(&details_expander);

        Self {
            card,
            icon,
            spinner,
            title,
            subtitle,
            badge,
            details_expander,
            details_label,
        }
    }

    fn widget(&self) -> &gtk::Box {
        &self.card
    }

    #[allow(clippy::too_many_arguments)]
    fn set_state(
        &self,
        banner_class: Option<&str>,
        icon_name: &str,
        title: &str,
        subtitle: &str,
        badge_text: &str,
        badge_class: &str,
        details: Option<&str>,
        spinning: bool,
    ) {
        for class in [
            "pg-conn-banner-testing",
            "pg-conn-banner-success",
            "pg-conn-banner-warning",
            "pg-conn-banner-error",
        ] {
            self.card.remove_css_class(class);
        }
        for class in ["accent", "success", "warning", "error", "dim-label"] {
            self.icon.remove_css_class(class);
        }
        if let Some(class) = banner_class {
            self.card.add_css_class(class);
            let icon_class = match class {
                "pg-conn-banner-testing" => "accent",
                "pg-conn-banner-success" => "success",
                "pg-conn-banner-warning" => "warning",
                "pg-conn-banner-error" => "error",
                _ => "dim-label",
            };
            self.icon.add_css_class(icon_class);
        } else {
            self.icon.add_css_class("dim-label");
        }

        self.icon.set_icon_name(Some(icon_name));
        if spinning {
            self.icon.set_visible(false);
            self.spinner.set_visible(true);
            self.spinner.start();
        } else {
            self.spinner.stop();
            self.spinner.set_visible(false);
            self.icon.set_visible(true);
        }

        self.title.set_text(title);
        self.subtitle.set_text(subtitle);
        set_connection_badge(&self.badge, badge_text, badge_class);

        if let Some(text) = details.map(str::trim).filter(|s| !s.is_empty()) {
            self.details_label.set_text(text);
            self.details_expander.set_expanded(false);
            self.details_expander.set_visible(true);
        } else {
            self.details_label.set_text("");
            self.details_expander.set_expanded(false);
            self.details_expander.set_visible(false);
        }
    }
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

pub(crate) struct ScratchpadTab {
    page: adw::TabPage,
    sql: String,
    cursor_offset: i32,
    status_pill: Option<(String, String)>,
    result_child: Option<gtk::Widget>,
    has_results: bool,
}

fn connection_dialog_content_height(window_height: i32) -> i32 {
    window_height.saturating_sub(80).clamp(240, 640)
}

mod imp {
    use super::*;

    #[derive(gtk::CompositeTemplate)]
    #[template(resource = "/me/yashgaurkar/PgWatch/window.ui")]
    pub struct PgwatchWindow {
        #[template_child]
        pub toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub sidebar_toggle_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub header_brand_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub workspace_tab_bar: TemplateChild<gtk::Box>,
        #[template_child]
        pub tab_sql_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub tab_inspector_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub tab_sessions_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub tab_performance_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub tab_history_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub rail_sql_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub rail_inspector_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub rail_sessions_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub rail_performance_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub rail_history_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub workspace_paned: TemplateChild<gtk::Paned>,
        #[template_child]
        pub sidebar_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub database_sidebar: TemplateChild<gtk::Box>,
        #[template_child]
        pub connection_status_button: TemplateChild<gtk::MenuButton>,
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
        pub sql_tab_bar: TemplateChild<adw::TabBar>,
        #[template_child]
        pub sql_tab_view: TemplateChild<adw::TabView>,
        #[template_child]
        pub new_sql_tab_button: TemplateChild<gtk::Button>,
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
        pub performance_scan_card_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub performance_note_label: TemplateChild<gtk::Label>,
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
        pub history_summary_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub history_groups_box: TemplateChild<gtk::Box>,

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
        pub history_groups: RefCell<Vec<adw::PreferencesGroup>>,
        pub session_timer: RefCell<Option<glib::SourceId>>,
        pub search_debounce_timer: RefCell<Option<glib::SourceId>>,
        pub initial_split_applied: Cell<bool>,
        pub syncing_nav: Cell<bool>,
        pub sidebar_saved_width: Cell<i32>,
        pub(super) scratchpad_tabs: RefCell<Vec<ScratchpadTab>>,
        pub active_scratchpad_idx: Cell<Option<usize>>,
        pub next_scratchpad_id: Cell<u64>,
        pub sql_has_results: Cell<bool>,
        pub syncing_scratchpad: Cell<bool>,
        pub split_anim_timer: RefCell<Option<glib::SourceId>>,
    }

    impl Default for PgwatchWindow {
        fn default() -> Self {
            Self {
                toast_overlay: TemplateChild::default(),
                sidebar_toggle_button: TemplateChild::default(),
                header_brand_label: TemplateChild::default(),
                workspace_tab_bar: TemplateChild::default(),
                tab_sql_button: TemplateChild::default(),
                tab_inspector_button: TemplateChild::default(),
                tab_sessions_button: TemplateChild::default(),
                tab_performance_button: TemplateChild::default(),
                tab_history_button: TemplateChild::default(),
                rail_sql_button: TemplateChild::default(),
                rail_inspector_button: TemplateChild::default(),
                rail_sessions_button: TemplateChild::default(),
                rail_performance_button: TemplateChild::default(),
                rail_history_button: TemplateChild::default(),
                workspace_paned: TemplateChild::default(),
                sidebar_revealer: TemplateChild::default(),
                database_sidebar: TemplateChild::default(),
                connection_status_button: TemplateChild::default(),
                connection_status_icon: TemplateChild::default(),
                connection_status_spinner: TemplateChild::default(),
                connection_status_label: TemplateChild::default(),
                refresh_schema_button: TemplateChild::default(),
                sidebar_search_entry: TemplateChild::default(),
                connection_group: TemplateChild::default(),
                schema_group: TemplateChild::default(),
                root_stack: TemplateChild::default(),
                status_page_title: TemplateChild::default(),
                status_page_description: TemplateChild::default(),
                empty_connect_button: TemplateChild::default(),
                workspace_stack: TemplateChild::default(),
                inspector_empty_state: TemplateChild::default(),
                inspector_header: TemplateChild::default(),
                sql_tab_bar: TemplateChild::default(),
                sql_tab_view: TemplateChild::default(),
                new_sql_tab_button: TemplateChild::default(),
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
                performance_scan_card_box: TemplateChild::default(),
                performance_note_label: TemplateChild::default(),
                auto_refresh_sessions_toggle: TemplateChild::default(),
                sessions_status_label: TemplateChild::default(),
                sessions_table_scroller: TemplateChild::default(),
                clear_history_button: TemplateChild::default(),
                history_search_entry: TemplateChild::default(),
                history_status_filter: TemplateChild::default(),
                history_summary_label: TemplateChild::default(),
                history_groups_box: TemplateChild::default(),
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
                history_groups: RefCell::new(Vec::new()),
                session_timer: RefCell::new(None),
                search_debounce_timer: RefCell::new(None),
                initial_split_applied: Cell::new(false),
                syncing_nav: Cell::new(false),
                sidebar_saved_width: Cell::new(crate::settings::DEFAULT_SIDEBAR_WIDTH),
                scratchpad_tabs: RefCell::new(Vec::new()),
                active_scratchpad_idx: Cell::new(None),
                next_scratchpad_id: Cell::new(1),
                sql_has_results: Cell::new(false),
                syncing_scratchpad: Cell::new(false),
                split_anim_timer: RefCell::new(None),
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
            self.sidebar_saved_width.set(editor_settings.sidebar_width);
            obj.apply_sidebar_state(editor_settings.sidebar_open, false);

            // Sync sidebar toggle button with animated revealer and clean paned collapse.
            self.sidebar_toggle_button.connect_toggled(glib::clone!(
                #[weak]
                obj,
                move |btn| {
                    if obj.imp().syncing_nav.get() {
                        return;
                    }
                    obj.apply_sidebar_state(btn.is_active(), true);
                }
            ));

            self.sidebar_revealer
                .connect_child_revealed_notify(glib::clone!(
                    #[weak]
                    obj,
                    move |revealer| {
                        let imp = obj.imp();
                        if !revealer.reveals_child() {
                            if let Some(start) = imp.workspace_paned.start_child() {
                                start.set_visible(false);
                            }
                            imp.workspace_paned.set_position(0);
                        }
                    }
                ));

            // Persist sidebar width on drag when open.
            self.workspace_paned.connect_position_notify(glib::clone!(
                #[weak]
                obj,
                move |paned| {
                    let imp = obj.imp();
                    if !imp.sidebar_revealer.reveals_child() {
                        return;
                    }
                    let pos = paned.position();
                    if pos < crate::settings::MIN_SIDEBAR_WIDTH {
                        return;
                    }
                    let clamped = pos.clamp(
                        crate::settings::MIN_SIDEBAR_WIDTH,
                        crate::settings::MAX_SIDEBAR_WIDTH,
                    );
                    if clamped != imp.sidebar_saved_width.get() {
                        imp.sidebar_saved_width.set(clamped);
                        let mut s = load_settings();
                        s.sidebar_width = clamped;
                        let _ = crate::settings::save_settings(&s);
                    }
                }
            ));

            // Window-level Ctrl+B shortcut to toggle Database Explorer.
            let win_key_ctrl = gtk::EventControllerKey::new();
            win_key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
            win_key_ctrl.connect_key_pressed(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, state| {
                    if state.contains(gdk::ModifierType::CONTROL_MASK)
                        && !state
                            .intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SHIFT_MASK)
                        && matches!(key, gdk::Key::b | gdk::Key::B)
                        && obj.imp().is_connected.get()
                    {
                        let next = !obj.imp().sidebar_revealer.reveals_child();
                        obj.apply_sidebar_state(next, true);
                        return glib::Propagation::Stop;
                    }
                    if state.contains(gdk::ModifierType::CONTROL_MASK)
                        && !state
                            .intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SHIFT_MASK)
                        && matches!(key, gdk::Key::t | gdk::Key::T)
                        && obj.imp().is_connected.get()
                    {
                        obj.imp().workspace_stack.set_visible_child_name("sql");
                        obj.open_new_scratchpad_tab(None);
                        return glib::Propagation::Stop;
                    }
                    if state.contains(gdk::ModifierType::CONTROL_MASK)
                        && !state
                            .intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SHIFT_MASK)
                        && matches!(key, gdk::Key::w | gdk::Key::W)
                        && obj.imp().is_connected.get()
                        && obj.imp().workspace_stack.visible_child_name().as_deref() == Some("sql")
                    {
                        obj.close_active_scratchpad_tab();
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                }
            ));
            obj.add_controller(win_key_ctrl);

            // Ctrl+1..Ctrl+5 workspace switching via GtkShortcutController.
            let nav_shortcuts = gtk::ShortcutController::new();
            nav_shortcuts.set_scope(gtk::ShortcutScope::Local);
            for (accel, page_name) in [
                ("<Primary>1", "sql"),
                ("<Primary>2", "inspector"),
                ("<Primary>3", "sessions"),
                ("<Primary>4", "performance"),
                ("<Primary>5", "history"),
            ] {
                let target_page = page_name.to_string();
                let obj_for_sc = obj.clone();
                let action = gtk::CallbackAction::new(move |_, _| {
                    if obj_for_sc.imp().is_connected.get() {
                        obj_for_sc
                            .imp()
                            .workspace_stack
                            .set_visible_child_name(&target_page);
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                });
                let trigger = gtk::ShortcutTrigger::parse_string(accel);
                nav_shortcuts.add_shortcut(gtk::Shortcut::new(trigger, Some(action)));
            }
            obj.add_controller(nav_shortcuts);

            // Initialize multi-query scratchpad tabs.
            obj.open_new_scratchpad_tab(None);
            self.new_sql_tab_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.open_new_scratchpad_tab(None);
                }
            ));
            self.sql_tab_view.connect_selected_page_notify(glib::clone!(
                #[weak]
                obj,
                move |view| {
                    if obj.imp().syncing_scratchpad.get() {
                        return;
                    }
                    if let Some(page) = view.selected_page() {
                        obj.switch_to_scratchpad_page(&page);
                    }
                }
            ));
            self.sql_tab_view.connect_close_page(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Stop,
                move |_, page| obj.handle_close_scratchpad_page(page)
            ));

            // Wire top tab buttons and left Activity Rail buttons to workspace_stack.
            let nav_pairs: [(&gtk::ToggleButton, &gtk::ToggleButton, &str); 5] = [
                (&self.tab_sql_button, &self.rail_sql_button, "sql"),
                (
                    &self.tab_inspector_button,
                    &self.rail_inspector_button,
                    "inspector",
                ),
                (
                    &self.tab_sessions_button,
                    &self.rail_sessions_button,
                    "sessions",
                ),
                (
                    &self.tab_performance_button,
                    &self.rail_performance_button,
                    "performance",
                ),
                (
                    &self.tab_history_button,
                    &self.rail_history_button,
                    "history",
                ),
            ];
            for (tab_btn, rail_btn, page) in nav_pairs {
                let page_name = page.to_string();
                tab_btn.connect_toggled(glib::clone!(
                    #[weak]
                    obj,
                    move |btn| {
                        if btn.is_active() && !obj.imp().syncing_nav.get() {
                            obj.imp().workspace_stack.set_visible_child_name(&page_name);
                        }
                    }
                ));
                let page_name = page.to_string();
                rail_btn.connect_toggled(glib::clone!(
                    #[weak]
                    obj,
                    move |btn| {
                        if btn.is_active() && !obj.imp().syncing_nav.get() {
                            obj.imp().workspace_stack.set_visible_child_name(&page_name);
                        }
                    }
                ));
            }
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
                                obj_cb.show_toast("Cancellation requested");
                            }
                            Ok(Err(err)) => {
                                obj_cb.show_toast(&format!("Cancellation failed: {err}"));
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
                                    obj.show_toast("Query history cleared");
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
                    move |stack| {
                        obj.sync_workspace_nav(stack.visible_child_name().as_deref());
                        match stack.visible_child_name().as_deref() {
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
            if let Some(id) = self.split_anim_timer.borrow_mut().take() {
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
        // On narrower windows, hide the top tab bar (the Activity Rail stays visible
        // for switching views at any width) and auto-collapse the sidebar on small screens.
        let compact = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("max-width: 960px")
                .expect("valid compact window breakpoint"),
        );
        let hide_tabs = false.to_value();
        compact.add_setter(&*self.imp().workspace_tab_bar, "visible", Some(&hide_tabs));
        self.add_breakpoint(compact);

        let narrow = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("max-width: 760px")
                .expect("valid narrow window breakpoint"),
        );
        let obj_for_narrow = self.clone();
        narrow.connect_apply(move |_| {
            if obj_for_narrow.imp().is_connected.get() {
                obj_for_narrow.apply_sidebar_state(false, false);
            }
        });
        let obj_for_narrow_exit = self.clone();
        narrow.connect_unapply(move |_| {
            if obj_for_narrow_exit.imp().is_connected.get() && load_settings().sidebar_open {
                obj_for_narrow_exit.apply_sidebar_state(true, false);
            }
        });
        self.add_breakpoint(narrow);
    }

    pub fn new<P: IsA<gtk::Application>>(application: &P) -> Self {
        glib::Object::builder()
            .property("application", application)
            .build()
    }

    fn show_toast(&self, msg: &str) {
        self.imp()
            .toast_overlay
            .add_toast(adw::Toast::builder().title(msg).timeout(2).build());
    }

    fn open_new_scratchpad_tab(&self, initial_sql: Option<&str>) {
        let imp = self.imp();
        self.snapshot_active_scratchpad();

        let id = imp.next_scratchpad_id.get();
        imp.next_scratchpad_id.set(id + 1);
        let title = format!("Query {id}");
        let placeholder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let page = imp.sql_tab_view.append(&placeholder);
        page.set_title(&title);

        let sql = initial_sql.unwrap_or("").to_string();
        let tab = ScratchpadTab {
            page: page.clone(),
            sql: sql.clone(),
            cursor_offset: sql.chars().count() as i32,
            status_pill: None,
            result_child: None,
            has_results: false,
        };
        let new_idx = {
            let mut tabs = imp.scratchpad_tabs.borrow_mut();
            tabs.push(tab);
            tabs.len() - 1
        };

        imp.syncing_scratchpad.set(true);
        imp.sql_tab_view.set_selected_page(&page);
        imp.syncing_scratchpad.set(false);
        self.restore_scratchpad_at(new_idx);
    }

    fn snapshot_active_scratchpad(&self) {
        let imp = self.imp();
        let Some(active_idx) = imp.active_scratchpad_idx.get() else {
            return;
        };
        let buf = imp.sql_text_view.buffer();
        let (start, end) = buf.bounds();
        let sql = buf.text(&start, &end, false).to_string();
        let cursor_offset = buf.iter_at_mark(&buf.get_insert()).offset();

        let status_pill = if imp.query_status_pill.is_visible() {
            let text = imp.query_status_pill.text().to_string();
            let class = [
                "pg-pill-success",
                "pg-pill-warning",
                "pg-pill-error",
                "pg-pill-accent",
            ]
            .into_iter()
            .find(|c| imp.query_status_pill.has_css_class(c))
            .unwrap_or("pg-pill-accent")
            .to_string();
            Some((text, class))
        } else {
            None
        };

        let result_child = imp.query_result_scroller.child();
        if result_child.is_some() {
            imp.query_result_scroller.set_child(None::<&gtk::Widget>);
        }
        let has_results = imp.sql_has_results.get();

        if let Some(tab) = imp.scratchpad_tabs.borrow_mut().get_mut(active_idx) {
            tab.sql = sql;
            tab.cursor_offset = cursor_offset;
            tab.status_pill = status_pill;
            tab.result_child = result_child;
            tab.has_results = has_results;
        }
    }

    fn restore_scratchpad_at(&self, idx: usize) {
        let imp = self.imp();
        let snapshot = {
            let mut tabs = imp.scratchpad_tabs.borrow_mut();
            let Some(tab) = tabs.get_mut(idx) else {
                return;
            };
            (
                tab.sql.clone(),
                tab.cursor_offset,
                tab.status_pill.clone(),
                tab.result_child.take(),
                tab.has_results,
            )
        };
        imp.active_scratchpad_idx.set(Some(idx));

        let (sql, cursor_offset, status_pill, result_child, has_results) = snapshot;
        self.replace_editor_text(&sql);
        let buf = imp.sql_text_view.buffer();
        let iter = buf.iter_at_offset(cursor_offset.clamp(0, buf.char_count()));
        buf.place_cursor(&iter);

        match status_pill {
            Some((text, class)) => self.set_status_pill(&text, &class),
            None => imp.query_status_pill.set_visible(false),
        }

        if let Some(child) = result_child {
            imp.query_result_scroller.set_child(Some(&child));
        } else {
            self.show_empty_result_state();
        }
        imp.sql_has_results.set(has_results);
        self.animate_sql_split(if has_results { 0.40 } else { 0.75 });
    }

    fn switch_to_scratchpad_page(&self, page: &adw::TabPage) {
        let target_idx = self
            .imp()
            .scratchpad_tabs
            .borrow()
            .iter()
            .position(|t| t.page == *page);
        let Some(idx) = target_idx else {
            return;
        };
        if self.imp().active_scratchpad_idx.get() == Some(idx) {
            return;
        }
        self.snapshot_active_scratchpad();
        self.restore_scratchpad_at(idx);
    }

    fn handle_close_scratchpad_page(&self, page: &adw::TabPage) -> glib::Propagation {
        let imp = self.imp();
        let tab_count = imp.scratchpad_tabs.borrow().len();
        if tab_count <= 1 {
            // Keep at least one scratchpad tab open; clear it instead.
            self.replace_editor_text("");
            self.show_empty_result_state();
            imp.query_status_pill.set_visible(false);
            imp.sql_tab_view.close_page_finish(page, false);
            return glib::Propagation::Stop;
        }

        let pos = imp
            .scratchpad_tabs
            .borrow()
            .iter()
            .position(|t| t.page == *page);
        let Some(idx) = pos else {
            imp.sql_tab_view.close_page_finish(page, true);
            return glib::Propagation::Stop;
        };

        let was_active = imp.active_scratchpad_idx.get() == Some(idx);
        if was_active {
            imp.query_result_scroller.set_child(None::<&gtk::Widget>);
        }
        imp.scratchpad_tabs.borrow_mut().remove(idx);
        imp.syncing_scratchpad.set(true);
        imp.sql_tab_view.close_page_finish(page, true);
        imp.syncing_scratchpad.set(false);

        let next_len = imp.scratchpad_tabs.borrow().len();
        let next_active = if was_active {
            idx.min(next_len.saturating_sub(1))
        } else {
            imp.active_scratchpad_idx
                .get()
                .map(|cur| if cur > idx { cur - 1 } else { cur })
                .unwrap_or(0)
        };
        imp.active_scratchpad_idx.set(None);
        if let Some(next_page) = imp
            .scratchpad_tabs
            .borrow()
            .get(next_active)
            .map(|t| t.page.clone())
        {
            imp.syncing_scratchpad.set(true);
            imp.sql_tab_view.set_selected_page(&next_page);
            imp.syncing_scratchpad.set(false);
        }
        if was_active {
            self.restore_scratchpad_at(next_active);
        } else {
            imp.active_scratchpad_idx.set(Some(next_active));
        }
        glib::Propagation::Stop
    }

    fn close_active_scratchpad_tab(&self) {
        let page = self.imp().sql_tab_view.selected_page();
        if let Some(page) = page {
            self.imp().sql_tab_view.close_page(&page);
        }
    }

    fn animate_sql_split(&self, editor_fraction: f64) {
        let imp = self.imp();
        if let Some(id) = imp.split_anim_timer.borrow_mut().take() {
            id.remove();
        }
        let paned = imp.sql_output_paned.get();
        let h = paned.height();
        if h <= 140 {
            return;
        }
        let target = ((h as f64) * editor_fraction.clamp(0.25, 0.85)).round() as i32;
        let start = paned.position();
        if (target - start).abs() < 6 {
            paned.set_position(target);
            return;
        }
        let steps = 10_i32;
        let step = Cell::new(0_i32);
        let obj = self.clone();
        let id = glib::timeout_add_local(Duration::from_millis(16), move || {
            let s = step.get() + 1;
            step.set(s);
            let t = (s as f64 / steps as f64).clamp(0.0, 1.0);
            // Smooth cubic ease-out
            let eased = 1.0 - (1.0 - t).powi(3);
            let pos = start + (((target - start) as f64) * eased).round() as i32;
            obj.imp().sql_output_paned.set_position(pos);
            if s >= steps {
                obj.imp().split_anim_timer.borrow_mut().take();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        *imp.split_anim_timer.borrow_mut() = Some(id);
    }

    fn apply_sidebar_state(&self, open: bool, persist: bool) {
        let imp = self.imp();
        imp.syncing_nav.set(true);
        imp.sidebar_toggle_button.set_active(open);
        imp.syncing_nav.set(false);

        if open {
            if let Some(start) = imp.workspace_paned.start_child() {
                start.set_visible(true);
            }
            let width = imp.sidebar_saved_width.get().clamp(
                crate::settings::MIN_SIDEBAR_WIDTH,
                crate::settings::MAX_SIDEBAR_WIDTH,
            );
            imp.workspace_paned.set_position(width);
            imp.sidebar_revealer.set_reveal_child(true);
        } else {
            imp.sidebar_revealer.set_reveal_child(false);
        }

        if persist {
            let mut s = load_settings();
            if s.sidebar_open != open {
                s.sidebar_open = open;
                let _ = crate::settings::save_settings(&s);
            }
        }
    }

    fn sync_workspace_nav(&self, name: Option<&str>) {
        let imp = self.imp();
        imp.syncing_nav.set(true);
        match name {
            Some("inspector") => {
                imp.tab_inspector_button.set_active(true);
                imp.rail_inspector_button.set_active(true);
            }
            Some("sessions") => {
                imp.tab_sessions_button.set_active(true);
                imp.rail_sessions_button.set_active(true);
            }
            Some("performance") => {
                imp.tab_performance_button.set_active(true);
                imp.rail_performance_button.set_active(true);
            }
            Some("history") => {
                imp.tab_history_button.set_active(true);
                imp.rail_history_button.set_active(true);
            }
            _ => {
                imp.tab_sql_button.set_active(true);
                imp.rail_sql_button.set_active(true);
            }
        }
        imp.syncing_nav.set(false);
    }

    fn update_compact_workspace_title(&self) {
        self.sync_workspace_nav(self.imp().workspace_stack.visible_child_name().as_deref());
    }

    fn show_empty_result_state(&self) {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_halign(gtk::Align::Center);
        content.set_valign(gtk::Align::Center);
        content.set_hexpand(true);
        content.set_vexpand(true);
        content.set_margin_top(16);
        content.set_margin_bottom(16);

        let title = gtk::Label::new(Some("Ready to Run SQL"));
        title.add_css_class("heading");
        content.append(&title);

        let description = gtk::Label::new(Some(
            "Write a query above and press Run (Ctrl+Enter), or click ▶ on any table in the sidebar.",
        ));
        description.set_wrap(true);
        description.set_justify(gtk::Justification::Center);
        description.set_max_width_chars(64);
        description.add_css_class("dim-label");
        description.add_css_class("caption");
        content.append(&description);

        self.imp().sql_has_results.set(false);
        self.imp().query_result_scroller.set_child(Some(&content));
        if self.imp().initial_split_applied.get() {
            self.animate_sql_split(0.75);
        }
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
            run_count: 1,
        };
        {
            let mut entries = self.imp().history_entries.borrow_mut();
            record_history_entry(&mut entries, entry, MAX_HISTORY_ITEMS);
        }
        self.render_history();
    }

    fn render_history(&self) {
        let imp = self.imp();
        for group in imp.history_groups.borrow_mut().drain(..) {
            imp.history_groups_box.remove(&group);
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
        let total_runs: u32 = entries.iter().map(|e| e.run_count).sum();
        let matching_runs: u32 = matching_entries.iter().map(|e| e.run_count).sum();

        if entries.is_empty() {
            imp.history_summary_label
                .set_text("This session only · Repeated queries are grouped with run counts.");
        } else if matching_entries.len() == entries.len() {
            imp.history_summary_label.set_text(&format!(
                "This session · {} unique queries · {} total runs",
                entries.len(),
                total_runs
            ));
        } else {
            imp.history_summary_label.set_text(&format!(
                "Showing {} of {} unique queries ({matching_runs} of {total_runs} runs)",
                matching_entries.len(),
                entries.len()
            ));
        }

        if matching_entries.is_empty() {
            let empty_group = adw::PreferencesGroup::new();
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
            empty_group.add(&empty_row);
            imp.history_groups_box.append(&empty_group);
            imp.history_groups.borrow_mut().push(empty_group);
            return;
        }

        let today_iso = current_local_date_iso();
        let yesterday_iso = yesterday_local_date_iso();
        let is_dark = adw::StyleManager::default().is_dark();
        let sql_lang = sourceview5::LanguageManager::default().language("sql");
        let scheme_mgr = sourceview5::StyleSchemeManager::default();
        let scheme = scheme_mgr
            .scheme(if is_dark { "Adwaita-dark" } else { "Adwaita" })
            .or_else(|| scheme_mgr.scheme(if is_dark { "classic-dark" } else { "classic" }));

        let mut grouped: Vec<(&str, Vec<&QueryHistoryEntry>)> = Vec::new();
        for entry in matching_entries {
            let (date_iso, _) = history_date_and_time(&entry.timestamp);
            if let Some((_, list)) = grouped.iter_mut().find(|(d, _)| *d == date_iso) {
                list.push(entry);
            } else {
                grouped.push((date_iso, vec![entry]));
            }
        }

        for (date_iso, date_entries) in grouped {
            let group_runs: u32 = date_entries.iter().map(|e| e.run_count).sum();
            let group = adw::PreferencesGroup::builder()
                .title(format_history_date_heading(
                    date_iso,
                    &today_iso,
                    &yesterday_iso,
                ))
                .description(format!(
                    "{} {} · {group_runs} {}",
                    date_entries.len(),
                    if date_entries.len() == 1 {
                        "query"
                    } else {
                        "queries"
                    },
                    if group_runs == 1 { "run" } else { "runs" }
                ))
                .build();

            for entry in date_entries {
                let (entry_date, entry_time) = history_date_and_time(&entry.timestamp);
                let duration = entry
                    .duration
                    .as_deref()
                    .map(|duration| format!(" · {duration}"))
                    .unwrap_or_default();
                let compact_summary = sql_preview(&entry.summary, 96);
                let row = adw::ExpanderRow::builder()
                    .use_markup(false)
                    .title(sql_preview(&entry.sql, 110))
                    .title_lines(1)
                    .subtitle(format!("{entry_time} · {compact_summary}{duration}"))
                    .subtitle_lines(1)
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
                        obj.show_toast("Redacted query copied");
                    } else {
                        obj.imp()
                            .toast_overlay
                            .add_toast(adw::Toast::new("Could not access the system clipboard"));
                    }
                });

                let count_badge = gtk::Label::new(Some(&format!("×{}", entry.run_count)));
                count_badge.set_xalign(0.5);
                count_badge.add_css_class("pg-pill");
                count_badge.add_css_class("pg-pill-neutral");
                count_badge.add_css_class("pg-history-count");
                count_badge.set_valign(gtk::Align::Center);
                count_badge.set_tooltip_text(Some(&format!("Executed {} times", entry.run_count)));
                count_badge.set_opacity(if entry.run_count > 1 { 1.0 } else { 0.0 });

                let badge = gtk::Label::new(Some(entry.status.label()));
                badge.set_xalign(0.5);
                badge.add_css_class("pg-pill");
                badge.add_css_class("pg-history-status");
                badge.add_css_class(entry.status.css_class());
                badge.set_valign(gtk::Align::Center);

                actions_box.append(&load_button);
                actions_box.append(&copy_button);
                actions_box.append(&count_badge);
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

                let last_run_row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title("Execution")
                    .subtitle(format!(
                        "{} {} · Last run {} at {entry_time}",
                        entry.run_count,
                        if entry.run_count == 1 {
                            "time"
                        } else {
                            "times"
                        },
                        format_date_dmy(entry_date)
                    ))
                    .activatable(false)
                    .build();
                row.add_row(&last_run_row);

                let summary_row = adw::ActionRow::builder()
                    .use_markup(false)
                    .title("Result")
                    .subtitle(entry.summary.clone())
                    .subtitle_lines(0)
                    .subtitle_selectable(true)
                    .activatable(false)
                    .build();
                row.add_row(&summary_row);

                group.add(&row);
            }

            imp.history_groups_box.append(&group);
            imp.history_groups.borrow_mut().push(group);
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
                let frac = if obj.imp().sql_has_results.get() {
                    0.40
                } else {
                    0.75
                };
                let editor_px = ((h as f64) * frac).round() as i32;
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
            SessionColumn::Actions,
        ] {
            let factory = if matches!(column_kind, SessionColumn::Actions) {
                session_actions_factory(self)
            } else {
                session_column_factory(column_kind)
            };
            let column = gtk::ColumnViewColumn::new(Some(column_kind.title()), Some(factory));
            if column_kind.width() > 0 {
                column.set_fixed_width(column_kind.width());
            }
            column.set_resizable(!matches!(column_kind, SessionColumn::Actions));
            column.set_expand(matches!(column_kind, SessionColumn::Query));

            if !matches!(column_kind, SessionColumn::Actions) {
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
                        SessionColumn::State => {
                            session_activity_label(&a_row).cmp(&session_activity_label(&b_row))
                        }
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
                        SessionColumn::Actions => std::cmp::Ordering::Equal,
                    };
                    ord.into()
                });
                column.set_sorter(Some(&sorter));
            }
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
            imp.toast_overlay.add_toast(
                adw::Toast::builder()
                    .title("Auto-refresh enabled for Sessions & Locks")
                    .timeout(2)
                    .build(),
            );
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
        let imp = self.imp();
        for (grid, child) in imp.performance_rows.borrow_mut().drain(..) {
            grid.remove(&child);
        }
        while let Some(child) = imp.performance_scan_card_box.first_child() {
            imp.performance_scan_card_box.remove(&child);
        }
        imp.performance_note_label.set_visible(false);
    }

    fn add_performance_row(&self, grid: &gtk::FlowBox, title: &str, value: &str, subtitle: &str) {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("pg-metric-card");
        card.set_hexpand(true);
        card.set_vexpand(true);
        card.set_halign(gtk::Align::Fill);
        card.set_valign(gtk::Align::Fill);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content.set_margin_top(14);
        content.set_margin_bottom(14);
        content.set_margin_start(16);
        content.set_margin_end(16);
        content.set_vexpand(true);

        let title_label = gtk::Label::new(Some(title));
        title_label.set_xalign(0.0);
        title_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title_label.add_css_class("dim-label");
        title_label.add_css_class("pg-metric-title");
        content.append(&title_label);

        let value_label = gtk::Label::new(Some(value));
        value_label.set_xalign(0.0);
        value_label.set_selectable(true);
        value_label.add_css_class("title-2");
        value_label.add_css_class("pg-metric-value");
        content.append(&value_label);

        let subtitle_label = gtk::Label::new(Some(subtitle));
        subtitle_label.set_xalign(0.0);
        subtitle_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        subtitle_label.add_css_class("caption");
        subtitle_label.add_css_class("dim-label");
        content.append(&subtitle_label);

        card.append(&content);
        let child = gtk::FlowBoxChild::new();
        child.set_hexpand(true);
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
            &format_bytes(overview.database_size_bytes),
            "Total size on disk",
        );
        self.add_performance_row(
            &metrics_grid,
            "User tables",
            &overview.user_tables.to_string(),
            "Non-system schemas",
        );
        self.add_performance_row(
            &metrics_grid,
            "Estimated rows",
            &format!("~{}", overview.estimated_table_rows),
            "Catalog estimate",
        );
        self.add_performance_row(
            &metrics_grid,
            "Connections",
            &overview.connections.to_string(),
            "Visible sessions",
        );
        self.add_performance_row(
            &metrics_grid,
            "Active queries",
            &overview.active_queries.to_string(),
            "Running right now",
        );
        self.add_performance_row(
            &metrics_grid,
            "Long transactions",
            &overview.long_running_transactions.to_string(),
            "Older than 5 minutes",
        );

        // Visual index vs sequential scan ratio card.
        let total_scans = overview.index_table_scans + overview.sequential_table_scans;
        let index_fraction = if total_scans > 0 {
            (overview.index_table_scans as f64 / total_scans as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let scan_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        scan_card.add_css_class("pg-metric-card");
        scan_card.set_hexpand(true);
        let scan_inner = gtk::Box::new(gtk::Orientation::Vertical, 10);
        scan_inner.set_margin_top(14);
        scan_inner.set_margin_bottom(14);
        scan_inner.set_margin_start(16);
        scan_inner.set_margin_end(16);

        let top_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let scan_title = gtk::Label::new(Some("Index vs sequential table scans"));
        scan_title.set_xalign(0.0);
        scan_title.set_hexpand(true);
        scan_title.add_css_class("dim-label");
        scan_title.add_css_class("pg-metric-title");
        top_row.append(&scan_title);

        let ratio_text = if total_scans > 0 {
            format!("{:.1}% index", index_fraction * 100.0)
        } else {
            "No scans yet".to_string()
        };
        let ratio_pill = gtk::Label::new(Some(&ratio_text));
        ratio_pill.add_css_class("pg-pill");
        if total_scans == 0 {
            ratio_pill.add_css_class("pg-pill-neutral");
        } else if index_fraction >= 0.7 {
            ratio_pill.add_css_class("pg-pill-success");
        } else if index_fraction >= 0.4 {
            ratio_pill.add_css_class("pg-pill-accent");
        } else {
            ratio_pill.add_css_class("pg-pill-warning");
        }
        top_row.append(&ratio_pill);
        scan_inner.append(&top_row);

        let scan_bar = gtk::ProgressBar::new();
        scan_bar.set_fraction(index_fraction);
        scan_bar.add_css_class("pg-scan-progress");
        scan_inner.append(&scan_bar);

        let meta_row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let counts_label = gtk::Label::new(Some(&format!(
            "{} index  ·  {} sequential",
            overview.index_table_scans, overview.sequential_table_scans
        )));
        counts_label.set_xalign(0.0);
        counts_label.set_hexpand(true);
        counts_label.add_css_class("pg-metric-value");
        counts_label.set_selectable(true);
        let reset_label = gtk::Label::new(Some(&format!("Stats reset: {reset_time}")));
        reset_label.set_xalign(1.0);
        reset_label.add_css_class("caption");
        reset_label.add_css_class("dim-label");
        meta_row.append(&counts_label);
        meta_row.append(&reset_label);
        scan_inner.append(&meta_row);

        scan_card.append(&scan_inner);
        imp.performance_scan_card_box.append(&scan_card);

        self.add_performance_row(
            &indexes_grid,
            "User indexes",
            &overview.user_indexes.to_string(),
            "Total in user schemas",
        );
        self.add_zero_scan_indexes_card(&indexes_grid, overview.zero_scan_indexes);

        imp.performance_note_label.set_visible(true);
        self.set_performance_status(
            "Snapshot refreshed · row totals are estimates, not exact counts.",
            "dim-label",
        );
    }

    fn add_zero_scan_indexes_card(&self, grid: &gtk::FlowBox, count: i64) {
        let card_btn = gtk::Button::new();
        card_btn.add_css_class("flat");
        card_btn.add_css_class("pg-metric-card");
        card_btn.add_css_class("pg-metric-card-interactive");
        card_btn.set_hexpand(true);
        card_btn.set_halign(gtk::Align::Fill);
        card_btn.set_tooltip_text(Some("Click to list zero-scan indexes and their sizes"));

        let inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
        inner.set_margin_top(14);
        inner.set_margin_bottom(14);
        inner.set_margin_start(16);
        inner.set_margin_end(16);

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title_label = gtk::Label::new(Some("Zero-scan indexes"));
        title_label.set_xalign(0.0);
        title_label.set_hexpand(true);
        title_label.add_css_class("dim-label");
        title_label.add_css_class("pg-metric-title");
        top.append(&title_label);

        let view_hint = gtk::Label::new(Some("View List →"));
        view_hint.add_css_class("caption");
        view_hint.add_css_class("accent");
        top.append(&view_hint);

        let value_label = gtk::Label::new(Some(&count.to_string()));
        value_label.set_xalign(0.0);
        value_label.add_css_class("title-2");
        value_label.add_css_class("pg-metric-value");

        let sub_label = gtk::Label::new(Some("Since last statistics reset"));
        sub_label.set_xalign(0.0);
        sub_label.add_css_class("caption");
        sub_label.add_css_class("dim-label");

        inner.append(&top);
        inner.append(&value_label);
        inner.append(&sub_label);
        card_btn.set_child(Some(&inner));

        let obj = self.clone();
        card_btn.connect_clicked(move |_| {
            obj.open_zero_scan_indexes_dialog();
        });

        let flow_child = gtk::FlowBoxChild::new();
        flow_child.set_focusable(false);
        flow_child.set_child(Some(&card_btn));
        grid.insert(&flow_child, -1);
        self.imp()
            .performance_rows
            .borrow_mut()
            .push((grid.clone(), flow_child));
    }

    fn open_zero_scan_indexes_dialog(&self) {
        let Some(session) = self.imp().active_session.borrow().clone() else {
            self.show_toast("Not connected to PostgreSQL");
            return;
        };
        let dialog = adw::Dialog::builder()
            .title("Zero-Scan Indexes")
            .content_width(600)
            .content_height(self.height().saturating_sub(140).clamp(360, 620))
            .build();

        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        toolbar.add_top_bar(&header);

        let status = adw::StatusPage::builder()
            .icon_name("content-loading-symbolic")
            .title("Loading indexes…")
            .description("Querying pg_stat_user_indexes for indexes with 0 scans.")
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&status)
            .build();
        toolbar.set_content(Some(&scroller));
        dialog.set_child(Some(&toolbar));
        dialog.present(Some(self));

        let scroller_cb = scroller.clone();
        glib::spawn_future_local(async move {
            let res: Result<Vec<ZeroScanIndexInfo>, String> =
                gio::spawn_blocking(move || session.list_zero_scan_indexes_blocking())
                    .await
                    .unwrap_or_else(|e| Err(format!("worker failed: {e:?}")));
            match res {
                Ok(indexes) if indexes.is_empty() => {
                    let empty = adw::StatusPage::builder()
                        .icon_name("object-select-symbolic")
                        .title("No zero-scan indexes")
                        .description("Every index in user schemas has recorded at least one scan since the last statistics reset.")
                        .build();
                    scroller_cb.set_child(Some(&empty));
                }
                Ok(indexes) => {
                    let list_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
                    list_box.set_margin_top(14);
                    list_box.set_margin_bottom(14);
                    list_box.set_margin_start(16);
                    list_box.set_margin_end(16);

                    let group = adw::PreferencesGroup::builder()
                        .title(format!("{} Zero-Scan Indexes", indexes.len()))
                        .description("Ordered by index size descending. Zero scans alone do not prove an index is unused (e.g. unique constraints).")
                        .build();
                    for idx in indexes {
                        let row = adw::ActionRow::builder()
                            .title(format!("{}.{}", idx.schema_name, idx.index_name))
                            .subtitle(format!("Table: {}.{}", idx.schema_name, idx.table_name))
                            .use_markup(false)
                            .build();
                        let size_lbl = gtk::Label::new(Some(&format_bytes(idx.size_bytes)));
                        size_lbl.add_css_class("monospace");
                        size_lbl.add_css_class("dim-label");
                        size_lbl.set_valign(gtk::Align::Center);
                        row.add_suffix(&size_lbl);
                        group.add(&row);
                    }
                    list_box.append(&group);
                    scroller_cb.set_child(Some(&list_box));
                }
                Err(err) => {
                    let fail = adw::StatusPage::builder()
                        .icon_name("dialog-warning-symbolic")
                        .title("Could not load zero-scan indexes")
                        .description(&err)
                        .build();
                    scroller_cb.set_child(Some(&fail));
                }
            }
        });
    }

    pub(crate) fn refresh_sessions_now(&self) {
        self.refresh_sessions_async();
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
                        if !obj.imp().sql_has_results.get() {
                            obj.imp().sql_has_results.set(true);
                            obj.animate_sql_split(0.40);
                        }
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
                            obj.show_toast("Query cancelled");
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
                    if !obj.imp().sql_has_results.get() {
                        obj.imp().sql_has_results.set(true);
                        obj.animate_sql_split(0.40);
                    }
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
                        obj.show_toast("EXPLAIN cancelled");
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

        let saved_profiles = all_profiles(&load_settings());
        let mut profile_labels: Vec<String> = saved_profiles
            .iter()
            .map(|p| format!("{} ({})", p.name, p.display_target()))
            .collect();
        profile_labels.push("New / Custom Connection".to_string());
        let profile_label_refs: Vec<&str> = profile_labels.iter().map(String::as_str).collect();
        let profile_model = gtk::StringList::new(&profile_label_refs);
        let initial_profile_idx = saved_profiles
            .iter()
            .position(|p| {
                p.name == default_cfg.name
                    && p.host == default_cfg.host
                    && p.port == default_cfg.port
                    && p.dbname == default_cfg.dbname
                    && p.user == default_cfg.user
            })
            .unwrap_or(0) as u32;
        let profile_row = adw::ComboRow::builder()
            .title("Saved Profile")
            .subtitle("Choose a saved profile or enter custom details below")
            .model(&profile_model)
            .selected(initial_profile_idx)
            .build();

        let name_row = adw::EntryRow::builder()
            .title("Connection Name")
            .text(&default_cfg.name)
            .editable(true)
            .show_apply_button(false)
            .build();
        let host_row = adw::EntryRow::builder()
            .title("Host")
            .text(&default_cfg.host)
            .editable(true)
            .show_apply_button(false)
            .build();
        let port_row = adw::EntryRow::builder()
            .title("Port")
            .text(default_cfg.port.to_string())
            .input_purpose(gtk::InputPurpose::Digits)
            .editable(true)
            .show_apply_button(false)
            .build();
        let db_row = adw::EntryRow::builder()
            .title("Database")
            .text(&default_cfg.dbname)
            .editable(true)
            .show_apply_button(false)
            .build();

        target_group.add(&profile_row);
        target_group.add(&name_row);
        target_group.add(&host_row);
        target_group.add(&port_row);
        target_group.add(&db_row);
        page.add(&target_group);

        let auth_group = adw::PreferencesGroup::builder()
            .title("Authentication &amp; Session")
            .build();

        let user_row = adw::EntryRow::builder()
            .title("Username")
            .text(&default_cfg.user)
            .editable(true)
            .show_apply_button(false)
            .build();
        let pass_row = adw::PasswordEntryRow::builder()
            .title("Password")
            .editable(true)
            .show_apply_button(false)
            .build();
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
            .title("Read-Only Session")
            .subtitle("Sets default_transaction_read_only = on for this session")
            .active(default_cfg.read_only)
            .build();

        {
            let profiles_cb = saved_profiles.clone();
            let name_r = name_row.clone();
            let host_r = host_row.clone();
            let port_r = port_row.clone();
            let db_r = db_row.clone();
            let user_r = user_row.clone();
            let ssl_r = ssl_row.clone();
            let ro_r = ro_row.clone();
            profile_row.connect_selected_notify(move |combo| {
                let idx = combo.selected() as usize;
                if let Some(p) = profiles_cb.get(idx) {
                    name_r.set_text(&p.name);
                    host_r.set_text(&p.host);
                    port_r.set_text(&p.port.to_string());
                    db_r.set_text(&p.dbname);
                    user_r.set_text(&p.user);
                    ssl_r.set_selected(match p.ssl_mode {
                        SslMode::Prefer => 0,
                        SslMode::Require => 1,
                        SslMode::Disable => 2,
                    });
                    ro_r.set_active(p.read_only);
                } else {
                    name_r.set_text("");
                    host_r.set_text("127.0.0.1");
                    port_r.set_text("5432");
                    db_r.set_text("postgres");
                    user_r.set_text("postgres");
                    ssl_r.set_selected(0);
                    ro_r.set_active(false);
                }
            });
        }

        auth_group.add(&user_row);
        auth_group.add(&pass_row);
        auth_group.add(&remember_pw_row);
        auth_group.add(&forget_password_row);
        auth_group.add(&ssl_row);
        auth_group.add(&ro_row);
        page.add(&auth_group);

        let status_banner = ConnectionStatusBanner::new();
        let status_clamp = adw::Clamp::builder()
            .maximum_size(600)
            .tightening_threshold(400)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(2)
            .build();
        status_clamp.set_child(Some(status_banner.widget()));

        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .build();
        scroller.set_child(Some(&page));

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_vexpand(true);
        content.append(&status_clamp);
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
        let status_banner_cancel = status_banner.clone();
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
                if operation_is_connection_cancel.replace(false) {
                    let imp = obj_cancel.imp();
                    imp.connection_attempt_id
                        .set(imp.connection_attempt_id.get().wrapping_add(1));
                    imp.is_connecting.set(false);
                    imp.is_reconnecting.set(false);
                    imp.pending_connection_target.borrow_mut().take();
                    obj_cancel.render_connection_status();
                    status_banner_cancel.set_state(
                        Some("pg-conn-banner-warning"),
                        "dialog-warning-symbolic",
                        "Connection attempt cancelled",
                        "Edit the connection profile or retry when ready.",
                        "CANCELLED",
                        "pg-pill-warning",
                        None,
                        false,
                    );
                } else {
                    status_banner_cancel.set_state(
                        Some("pg-conn-banner-warning"),
                        "dialog-warning-symbolic",
                        "Connection test cancelled",
                        "Update the profile or test the connection again.",
                        "CANCELLED",
                        "pg-pill-warning",
                        None,
                        false,
                    );
                }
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
            let status_banner = status_banner.clone();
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
                        status_banner.set_state(
                            Some("pg-conn-banner-error"),
                            "dialog-error-symbolic",
                            "Invalid configuration",
                            msg,
                            "INVALID",
                            "pg-pill-error",
                            None,
                            false,
                        );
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
                status_banner.set_state(
                    Some("pg-conn-banner-testing"),
                    "network-server-symbolic",
                    "Testing connection…",
                    &cfg.display_target(),
                    "TESTING",
                    "pg-pill-accent",
                    None,
                    true,
                );

                let status_banner_cb = status_banner.clone();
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
                            status_banner_cb.set_state(
                                Some("pg-conn-banner-success"),
                                "object-select-symbolic",
                                "Connection verified",
                                &format!(
                                    "Authenticated successfully • {} visible schemas",
                                    schemas.len()
                                ),
                                "PASSED",
                                "pg-pill-success",
                                None,
                                false,
                            );
                        }
                        Ok(Err(err_msg)) => {
                            let (guidance, details) = split_connection_error_message(&err_msg);
                            status_banner_cb.set_state(
                                Some("pg-conn-banner-error"),
                                "dialog-error-symbolic",
                                "Connection failed",
                                guidance,
                                "FAILED",
                                "pg-pill-error",
                                details,
                                false,
                            );
                        }
                        Err(join_err) => {
                            let detail = format!("{join_err:?}");
                            status_banner_cb.set_state(
                                Some("pg-conn-banner-error"),
                                "dialog-error-symbolic",
                                "Connection test error",
                                "The background connection test task failed unexpectedly.",
                                "ERROR",
                                "pg-pill-error",
                                Some(&detail),
                                false,
                            );
                        }
                    }

                    operation_busy_cb.set(false);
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
            let status_banner = status_banner.clone();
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
                        status_banner.set_state(
                            Some("pg-conn-banner-error"),
                            "dialog-error-symbolic",
                            "Invalid configuration",
                            msg,
                            "INVALID",
                            "pg-pill-error",
                            None,
                            false,
                        );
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
                status_banner.set_state(
                    Some("pg-conn-banner-testing"),
                    "network-server-symbolic",
                    if reconnecting {
                        "Reconnecting…"
                    } else {
                        "Connecting…"
                    },
                    &cfg.display_target(),
                    if reconnecting {
                        "RECONNECTING"
                    } else {
                        "CONNECTING"
                    },
                    "pg-pill-accent",
                    None,
                    true,
                );
                obj.imp().is_connecting.set(true);
                obj.imp().is_reconnecting.set(reconnecting);
                obj.render_connection_status();

                let obj_cb = obj.clone();
                let dlg_cb = dlg_connect.clone();
                let status_banner_cb = status_banner.clone();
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
                            status_banner_cb.set_state(
                                Some("pg-conn-banner-success"),
                                "object-select-symbolic",
                                "Connected",
                                &format!("Authenticated successfully • {} visible schemas", schemas.len()),
                                "PASSED",
                                "pg-pill-success",
                                None,
                                false,
                            );

                            obj_cb.render_connection_status();
                            obj_cb.replace_explorer_schemas(schemas.clone());

                            dlg_cb.close();
                            obj_cb.show_toast(&format!(
                                "Connected to {target} ({} schemas)",
                                schemas.len()
                            ));
                        }
                        Ok(Err(ConnectError::Database(err_msg, resolved_password))) => {
                            let message =
                                format_connection_error(&err_msg, resolved_password.as_deref());
                            let (guidance, details) = split_connection_error_message(&message);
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

                            status_banner_cb.set_state(
                                Some("pg-conn-banner-error"),
                                "dialog-error-symbolic",
                                "Connection failed",
                                guidance,
                                "FAILED",
                                "pg-pill-error",
                                details,
                                false,
                            );
                            test_btn_cb.set_sensitive(true);
                            connect_btn_cb.set_sensitive(true);

                            obj_cb
                                .imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new(guidance));
                        }
                        Ok(Err(ConnectError::SecureStorage(err_msg))) => {
                            obj_cb.imp().pending_connection_target.borrow_mut().take();
                            obj_cb.imp().is_connecting.set(false);
                            obj_cb.imp().is_reconnecting.set(false);
                            obj_cb.render_connection_status();
                            status_banner_cb.set_state(
                                Some("pg-conn-banner-error"),
                                "dialog-error-symbolic",
                                "Secure password storage failed",
                                &err_msg,
                                "ERROR",
                                "pg-pill-error",
                                None,
                                false,
                            );
                            test_btn_cb.set_sensitive(true);
                            connect_btn_cb.set_sensitive(true);
                            obj_cb
                                .imp()
                                .toast_overlay
                                .add_toast(adw::Toast::new(&err_msg));
                        }
                        Err(join_err) => {
                            let detail = format!("{join_err:?}");
                            let msg = format!(
                                "worker/runtime: background connection task failed: {detail}"
                            );
                            obj_cb.imp().pending_connection_target.borrow_mut().take();
                            if obj_cb.imp().is_connected.get() {
                                obj_cb.imp().is_connecting.set(false);
                                obj_cb.imp().is_reconnecting.set(false);
                                obj_cb.render_connection_status();
                            } else {
                                obj_cb.mark_disconnected_with_error(Some(msg.clone()));
                            }
                            status_banner_cb.set_state(
                                Some("pg-conn-banner-error"),
                                "dialog-error-symbolic",
                                "Worker error",
                                "The background connection task failed unexpectedly.",
                                "ERROR",
                                "pg-pill-error",
                                Some(&detail),
                                false,
                            );
                            test_btn_cb.set_sensitive(true);
                            connect_btn_cb.set_sensitive(true);
                            obj_cb.imp().toast_overlay.add_toast(adw::Toast::new(
                                "The background connection task failed unexpectedly.",
                            ));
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
                    *obj.imp().last_conn_error.borrow_mut() = None;
                    obj.render_connection_status();
                    obj.replace_explorer_schemas(schemas.clone());
                    obj.show_toast(&format!(
                        "Connected to {target} ({} schemas)",
                        schemas.len()
                    ));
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
                        run_button.set_tooltip_text(Some("Run SELECT * LIMIT 100"));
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
                                    && obj_cols.imp().active_session.borrow().as_ref().is_some_and(
                                        |active| {
                                            active.is_same_session_identity(
                                                &session_identity_for_cols,
                                            )
                                        },
                                    );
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
        imp.overview_group.set_title("Overview");
        imp.overview_group
            .set_description(Some("Statistics are database estimates where noted."));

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

    pub(crate) fn sort_inspector_preview(&self, column: usize) {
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

    fn rebuild_connection_popover(&self, active_cfg: Option<&PgConnectionConfig>) {
        let popover = gtk::Popover::new();
        let menu_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        menu_box.set_margin_top(8);
        menu_box.set_margin_bottom(8);
        menu_box.set_margin_start(8);
        menu_box.set_margin_end(8);
        menu_box.set_width_request(260);

        if let Some(cfg) = active_cfg {
            let header_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
            header_box.set_margin_start(6);
            header_box.set_margin_end(6);
            header_box.set_margin_bottom(4);

            let name_lbl = gtk::Label::new(Some(&cfg.name));
            name_lbl.set_xalign(0.0);
            name_lbl.add_css_class("heading");
            header_box.append(&name_lbl);

            let target = format!(
                "{}{}",
                cfg.display_target(),
                if cfg.read_only { " · Read-only" } else { "" }
            );
            let target_lbl = gtk::Label::new(Some(&target));
            target_lbl.set_xalign(0.0);
            target_lbl.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            target_lbl.add_css_class("caption");
            target_lbl.add_css_class("dim-label");
            target_lbl.add_css_class("monospace");
            header_box.append(&target_lbl);

            menu_box.append(&header_box);
            menu_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }

        let profiles = all_profiles(&load_settings());
        let other_profiles: Vec<PgConnectionConfig> = profiles
            .into_iter()
            .filter(|p| {
                active_cfg.is_none_or(|cur| {
                    !(cur.name == p.name
                        && cur.host == p.host
                        && cur.port == p.port
                        && cur.dbname == p.dbname
                        && cur.user == p.user)
                })
            })
            .take(6)
            .collect();

        if !other_profiles.is_empty() {
            let switch_lbl = gtk::Label::new(Some("Switch Profile"));
            switch_lbl.set_xalign(0.0);
            switch_lbl.set_margin_start(6);
            switch_lbl.set_margin_top(4);
            switch_lbl.add_css_class("caption");
            switch_lbl.add_css_class("dim-label");
            menu_box.append(&switch_lbl);

            for prof in other_profiles {
                let btn_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
                let title = gtk::Label::new(Some(&prof.name));
                title.set_xalign(0.0);
                let sub = gtk::Label::new(Some(&prof.display_target()));
                sub.set_xalign(0.0);
                sub.add_css_class("caption");
                sub.add_css_class("dim-label");
                sub.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                btn_box.append(&title);
                btn_box.append(&sub);

                let btn = gtk::Button::builder().child(&btn_box).build();
                btn.add_css_class("flat");
                btn.set_halign(gtk::Align::Fill);
                let obj = self.clone();
                let pop = popover.clone();
                btn.connect_clicked(move |_| {
                    pop.popdown();
                    obj.connect_profile_async(prof.clone());
                });
                menu_box.append(&btn);
            }
            menu_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }

        let edit_btn = gtk::Button::with_label("Edit Connection…");
        edit_btn.add_css_class("flat");
        edit_btn.set_halign(gtk::Align::Fill);
        if let Some(lbl) = edit_btn.child().and_downcast::<gtk::Label>() {
            lbl.set_xalign(0.0);
        }
        {
            let obj = self.clone();
            let pop = popover.clone();
            edit_btn.connect_clicked(move |_| {
                pop.popdown();
                obj.open_connection_dialog();
            });
        }
        menu_box.append(&edit_btn);

        let disconnect_btn = gtk::Button::with_label("Disconnect");
        disconnect_btn.add_css_class("flat");
        disconnect_btn.add_css_class("error");
        disconnect_btn.set_halign(gtk::Align::Fill);
        if let Some(lbl) = disconnect_btn.child().and_downcast::<gtk::Label>() {
            lbl.set_xalign(0.0);
        }
        {
            let obj = self.clone();
            let pop = popover.clone();
            disconnect_btn.connect_clicked(move |_| {
                pop.popdown();
                obj.mark_disconnected_with_error(None);
                obj.show_toast("Disconnected from PostgreSQL");
            });
        }
        menu_box.append(&disconnect_btn);

        popover.set_child(Some(&menu_box));
        self.imp()
            .connection_status_button
            .set_popover(Some(&popover));
    }

    fn connect_profile_async(&self, cfg: PgConnectionConfig) {
        if self.imp().is_connecting.get() {
            return;
        }
        let target = cfg.display_target();
        let attempt_id = self.imp().connection_attempt_id.get().wrapping_add(1);
        self.imp().connection_attempt_id.set(attempt_id);
        self.imp().is_connecting.set(true);
        self.imp().is_reconnecting.set(false);
        self.imp()
            .pending_connection_target
            .replace(Some(target.clone()));
        self.render_connection_status();

        let remember_pw = load_settings().saved_connection.remember_password;
        let obj = self.clone();
        glib::spawn_future_local(async move {
            let cfg_work = cfg.clone();
            let res = gio::spawn_blocking(move || {
                let password = if remember_pw {
                    secrets::load_password(&cfg_work).ok().flatten()
                } else {
                    None
                };
                let session = PgSession::connect_blocking(&cfg_work, password.as_deref())
                    .map_err(|err| format_connection_error(&err, password.as_deref()))?;
                let schemas = session
                    .fetch_schemas_blocking()
                    .map_err(|err| format_connection_error(&err, password.as_deref()))?;
                Ok::<_, String>((session, schemas, password))
            })
            .await;

            if obj.imp().connection_attempt_id.get() != attempt_id {
                return;
            }
            obj.imp().is_connecting.set(false);
            obj.imp().pending_connection_target.borrow_mut().take();

            match res {
                Ok(Ok((session, schemas, password))) => {
                    obj.reset_sessions_monitoring_status();
                    obj.observe_connection(&session);
                    *obj.imp().active_config.borrow_mut() = Some(cfg.clone());
                    *obj.imp().active_password.borrow_mut() = password;
                    *obj.imp().active_session.borrow_mut() = Some(session);
                    obj.imp().is_connected.set(true);
                    *obj.imp().last_conn_error.borrow_mut() = None;
                    let _ = persist_connection(&cfg, remember_pw);
                    obj.render_connection_status();
                    obj.replace_explorer_schemas(schemas.clone());
                    obj.show_toast(&format!(
                        "Connected to {target} ({} schemas)",
                        schemas.len()
                    ));
                }
                Ok(Err(err)) => {
                    obj.render_connection_status();
                    obj.show_toast(&format!("Profile switch failed: {err}"));
                }
                Err(err) => {
                    obj.render_connection_status();
                    obj.show_toast(&format!("Profile switch worker failed: {err:?}"));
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
        imp.connection_status_button
            .set_visible(connected || connecting);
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
            imp.connection_status_button
                .set_tooltip_text(Some("Connection & Profiles"));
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

        if connected {
            self.rebuild_connection_popover(active_cfg.as_ref());
        } else {
            imp.connection_status_button
                .set_popover(None::<&gtk::Popover>);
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
                imp.sidebar_toggle_button.set_visible(true);
                imp.workspace_tab_bar.set_visible(true);
                imp.header_brand_label
                    .set_text(&format!("{} / {}", cfg.name, cfg.dbname));
                imp.root_stack.set_visible_child_name("connected");
                self.sync_workspace_nav(imp.workspace_stack.visible_child_name().as_deref());
                let saved = load_settings();
                self.apply_sidebar_state(saved.sidebar_open, false);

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
                imp.sidebar_toggle_button.set_visible(false);
                imp.workspace_tab_bar.set_visible(false);
                imp.header_brand_label.set_text("PgWatch");
                imp.root_stack.set_visible_child_name("disconnected");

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
}
