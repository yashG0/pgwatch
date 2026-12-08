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
use std::time::Duration;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use pgwatch_core::{
    classify_statement_risk, execute_text_query_blocking, fetch_active_sessions_blocking,
    fetch_relation_inspector_blocking, fetch_relations_blocking, fetch_schemas_blocking,
    run_explain_analyze_blocking, split_sql_statements, ActiveSessionInfo, ColumnInfo, IndexInfo,
    PgConnectionConfig, RelationInfo, StatementRisk, TextResultSet, GRID_MAX_ROWS,
};

const MAX_SIDEBAR_RENDER_ROWS: usize = 150;
const MAX_GRID_RENDER_ROWS: usize = 200;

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
textview.pg-editor-view,
textview.pg-editor-view text {
    font-family: "JetBrains Mono", monospace;
    font-size: 14px;
    line-height: 1.5;
    background-color: alpha(currentColor, 0.02);
}
.pg-result-surface {
    background-color: alpha(currentColor, 0.015);
}
.pg-result-toolbar {
    padding: 8px 14px;
    background-color: alpha(currentColor, 0.04);
    border-bottom: 1px solid alpha(currentColor, 0.12);
}
.pg-grid-header {
    padding: 9px 14px;
    font-weight: 700;
    font-family: "JetBrains Mono", monospace;
    background-color: alpha(currentColor, 0.07);
    border-bottom: 1px solid alpha(currentColor, 0.16);
    border-right: 1px solid alpha(currentColor, 0.08);
}
.pg-grid-cell {
    padding: 7px 14px;
    font-family: "JetBrains Mono", monospace;
    border-bottom: 1px solid alpha(currentColor, 0.07);
    border-right: 1px solid alpha(currentColor, 0.06);
}
.pg-grid-cell-alt {
    background-color: alpha(currentColor, 0.025);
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
    let provider = gtk::CssProvider::new();
    provider.load_from_string(PGWATCH_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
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
        Some(s) if s == "true" || s == "false" => (s.clone(), "pg-bool-badge", false),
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
    let mut out = String::new();
    if !grid_data.columns.is_empty() {
        out.push_str(&grid_data.columns.join("\t"));
        out.push('\n');
    }
    for row in &grid_data.rows {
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

fn export_grid_to_file(window: &PgwatchWindow, grid_data: &TextResultSet, as_csv: bool) {
    let content = if as_csv {
        grid_to_csv(grid_data)
    } else {
        grid_to_tsv(grid_data)
    };
    let ext = if as_csv { "csv" } else { "tsv" };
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
                            win.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                                "Export failed: {err}"
                            )));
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

fn build_result_panel(
    window: &PgwatchWindow,
    grid_data: &TextResultSet,
    max_render_rows: usize,
) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.add_css_class("pg-result-surface");
    container.set_hexpand(true);
    container.set_vexpand(true);

    let render_limit = max_render_rows.min(MAX_GRID_RENDER_ROWS);
    let shown = grid_data.rows.len().min(render_limit);

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("pg-result-toolbar");

    let summary_text = if grid_data.rows.len() > render_limit {
        format!(
            "Showing first {shown} of {} rows in grid • {} columns (export includes all)",
            grid_data.rows.len(),
            grid_data.columns.len()
        )
    } else {
        format!(
            "{} rows • {} columns",
            grid_data.rows.len(),
            grid_data.columns.len()
        )
    };
    let summary = gtk::Label::new(Some(&summary_text));
    summary.set_hexpand(true);
    summary.set_xalign(0.0);
    summary.add_css_class("dim-label");

    let copy_btn = gtk::Button::with_label("Copy TSV");
    copy_btn.add_css_class("flat");
    let tsv = grid_to_tsv(grid_data);
    let win_weak_copy = window.downgrade();
    copy_btn.connect_clicked(move |btn| {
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

    let export_csv_btn = gtk::Button::with_label("Export CSV");
    export_csv_btn.add_css_class("flat");
    let grid_csv = grid_data.clone();
    let win_weak_csv = window.downgrade();
    export_csv_btn.connect_clicked(move |_| {
        if let Some(win) = win_weak_csv.upgrade() {
            export_grid_to_file(&win, &grid_csv, true);
        }
    });

    let export_tsv_btn = gtk::Button::with_label("Export TSV");
    export_tsv_btn.add_css_class("flat");
    let grid_tsv = grid_data.clone();
    let win_weak_tsv = window.downgrade();
    export_tsv_btn.connect_clicked(move |_| {
        if let Some(win) = win_weak_tsv.upgrade() {
            export_grid_to_file(&win, &grid_tsv, false);
        }
    });

    bar.append(&summary);
    bar.append(&copy_btn);
    bar.append(&export_csv_btn);
    bar.append(&export_tsv_btn);
    container.append(&bar);

    if grid_data.columns.is_empty() && grid_data.rows.is_empty() {
        let empty = gtk::Label::new(Some("Statement executed with no returned rows."));
        empty.set_vexpand(true);
        empty.set_hexpand(true);
        empty.add_css_class("dim-label");
        container.append(&empty);
        return container;
    }

    let table = gtk::Grid::new();
    table.set_hexpand(true);
    table.set_row_homogeneous(false);
    table.set_column_homogeneous(false);

    let last_col = grid_data.columns.len().saturating_sub(1);

    let idx_hdr = gtk::Label::new(Some("#"));
    idx_hdr.set_xalign(1.0);
    idx_hdr.add_css_class("pg-grid-header");
    idx_hdr.add_css_class("pg-grid-rownum");
    table.attach(&idx_hdr, 0, 0, 1, 1);

    for (col_idx, col_name) in grid_data.columns.iter().enumerate() {
        let lbl = gtk::Label::new(Some(col_name));
        lbl.set_xalign(0.0);
        lbl.set_selectable(true);
        if col_idx == last_col {
            lbl.set_hexpand(true);
        }
        lbl.add_css_class("pg-grid-header");
        table.attach(&lbl, (col_idx + 1) as i32, 0, 1, 1);
    }

    for (row_idx, row) in grid_data.rows.iter().take(render_limit).enumerate() {
        let is_alt = row_idx % 2 == 1;
        let r_num = (row_idx + 1) as i32;

        let num_lbl = gtk::Label::new(Some(&(row_idx + 1).to_string()));
        num_lbl.set_xalign(1.0);
        num_lbl.add_css_class("pg-grid-cell");
        num_lbl.add_css_class("pg-grid-rownum");
        if is_alt {
            num_lbl.add_css_class("pg-grid-cell-alt");
        }
        table.attach(&num_lbl, 0, r_num, 1, 1);

        for (col_idx, cell) in row.iter().enumerate() {
            let (text, badge_class, is_null) = format_cell_display(cell);
            let lbl = gtk::Label::new(Some(&text));
            let numeric = !is_null && is_numeric_like(cell);
            lbl.set_xalign(if numeric { 1.0 } else { 0.0 });
            lbl.set_selectable(true);
            lbl.set_max_width_chars(if col_idx == last_col { 120 } else { 64 });
            lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            if col_idx == last_col {
                lbl.set_hexpand(true);
            }
            lbl.add_css_class("pg-grid-cell");
            if is_alt {
                lbl.add_css_class("pg-grid-cell-alt");
            }
            if !badge_class.is_empty() {
                lbl.add_css_class(badge_class);
            }
            table.attach(&lbl, (col_idx + 1) as i32, r_num, 1, 1);
        }
    }

    container.append(&table);
    container
}

fn build_result_table(grid_data: &TextResultSet, max_render_rows: usize) -> gtk::Grid {
    let table = gtk::Grid::new();
    table.set_hexpand(true);
    table.set_row_homogeneous(false);
    table.set_column_homogeneous(false);

    let render_limit = max_render_rows.min(MAX_GRID_RENDER_ROWS);
    let last_col = grid_data.columns.len().saturating_sub(1);

    for (col_idx, col_name) in grid_data.columns.iter().enumerate() {
        let lbl = gtk::Label::new(Some(col_name));
        lbl.set_xalign(0.0);
        lbl.set_selectable(true);
        if col_idx == last_col {
            lbl.set_hexpand(true);
        }
        lbl.add_css_class("pg-grid-header");
        table.attach(&lbl, col_idx as i32, 0, 1, 1);
    }

    for (row_idx, row) in grid_data.rows.iter().take(render_limit).enumerate() {
        let is_alt = row_idx % 2 == 1;
        for (col_idx, cell) in row.iter().enumerate() {
            let (text, badge_class, is_null) = format_cell_display(cell);
            let lbl = gtk::Label::new(Some(&text));
            let numeric = !is_null && is_numeric_like(cell);
            lbl.set_xalign(if numeric { 1.0 } else { 0.0 });
            lbl.set_selectable(true);
            lbl.set_max_width_chars(64);
            lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            if col_idx == last_col {
                lbl.set_hexpand(true);
            }
            lbl.add_css_class("pg-grid-cell");
            if is_alt {
                lbl.add_css_class("pg-grid-cell-alt");
            }
            if !badge_class.is_empty() {
                lbl.add_css_class(badge_class);
            }
            table.attach(&lbl, col_idx as i32, (row_idx + 1) as i32, 1, 1);
        }
    }

    table
}

fn build_plan_table(lines: &[String]) -> gtk::Grid {
    let table = gtk::Grid::new();
    table.set_hexpand(true);
    let header = gtk::Label::new(Some("QUERY PLAN — EXPLAIN (ANALYZE, BUFFERS)"));
    header.set_xalign(0.0);
    header.set_hexpand(true);
    header.add_css_class("pg-grid-header");
    table.attach(&header, 0, 0, 1, 1);

    for (idx, line) in lines.iter().enumerate() {
        let lbl = gtk::Label::new(Some(line));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_selectable(true);
        lbl.add_css_class("pg-grid-cell");
        if idx % 2 == 1 {
            lbl.add_css_class("pg-grid-cell-alt");
        }
        table.attach(&lbl, 0, (idx + 1) as i32, 1, 1);
    }
    table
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
        pub connect_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub refresh_schema_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub sidebar_search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub connection_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub schema_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub relations_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub workspace_switcher: TemplateChild<adw::ViewSwitcher>,
        #[template_child]
        pub root_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub status_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub empty_connect_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub workspace_stack: TemplateChild<adw::ViewStack>,
        #[template_child]
        pub run_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub explain_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub sample_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub clear_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub query_status_pill: TemplateChild<gtk::Label>,
        #[template_child]
        pub sql_output_paned: TemplateChild<gtk::Paned>,
        #[template_child]
        pub sql_text_view: TemplateChild<gtk::TextView>,
        #[template_child]
        pub query_result_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub inspector_title_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub open_in_sql_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub columns_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub indexes_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub preview_header_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub preview_grid_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub refresh_sessions_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub auto_refresh_sessions_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub sessions_group: TemplateChild<adw::PreferencesGroup>,

        pub active_config: RefCell<Option<PgConnectionConfig>>,
        pub active_password: RefCell<Option<String>>,
        pub all_schemas: RefCell<Vec<String>>,
        pub selected_schema: RefCell<Option<String>>,
        pub all_relations: RefCell<Vec<RelationInfo>>,
        pub inspected_relation: RefCell<Option<RelationInfo>>,
        pub conn_row: RefCell<Option<adw::ActionRow>>,
        pub schema_rows: RefCell<Vec<adw::ActionRow>>,
        pub relation_rows: RefCell<Vec<adw::ActionRow>>,
        pub column_rows: RefCell<Vec<adw::ActionRow>>,
        pub index_rows: RefCell<Vec<adw::ActionRow>>,
        pub session_rows: RefCell<Vec<adw::ActionRow>>,
        pub session_timer: RefCell<Option<glib::SourceId>>,
        pub search_debounce_timer: RefCell<Option<glib::SourceId>>,
        pub initial_split_applied: Cell<bool>,
    }

    impl Default for PgwatchWindow {
        fn default() -> Self {
            Self {
                toast_overlay: TemplateChild::default(),
                split_view: TemplateChild::default(),
                connect_button: TemplateChild::default(),
                refresh_schema_button: TemplateChild::default(),
                sidebar_search_entry: TemplateChild::default(),
                connection_group: TemplateChild::default(),
                schema_group: TemplateChild::default(),
                relations_group: TemplateChild::default(),
                workspace_switcher: TemplateChild::default(),
                root_stack: TemplateChild::default(),
                status_page: TemplateChild::default(),
                empty_connect_button: TemplateChild::default(),
                workspace_stack: TemplateChild::default(),
                run_sql_button: TemplateChild::default(),
                explain_sql_button: TemplateChild::default(),
                sample_sql_button: TemplateChild::default(),
                clear_sql_button: TemplateChild::default(),
                query_status_pill: TemplateChild::default(),
                sql_output_paned: TemplateChild::default(),
                sql_text_view: TemplateChild::default(),
                query_result_scroller: TemplateChild::default(),
                inspector_title_label: TemplateChild::default(),
                open_in_sql_button: TemplateChild::default(),
                columns_group: TemplateChild::default(),
                indexes_group: TemplateChild::default(),
                preview_header_label: TemplateChild::default(),
                preview_grid_scroller: TemplateChild::default(),
                refresh_sessions_button: TemplateChild::default(),
                auto_refresh_sessions_toggle: TemplateChild::default(),
                sessions_group: TemplateChild::default(),
                active_config: RefCell::new(None),
                active_password: RefCell::new(None),
                all_schemas: RefCell::new(Vec::new()),
                selected_schema: RefCell::new(None),
                all_relations: RefCell::new(Vec::new()),
                inspected_relation: RefCell::new(None),
                conn_row: RefCell::new(None),
                schema_rows: RefCell::new(Vec::new()),
                relation_rows: RefCell::new(Vec::new()),
                column_rows: RefCell::new(Vec::new()),
                index_rows: RefCell::new(Vec::new()),
                session_rows: RefCell::new(Vec::new()),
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
            self.query_status_pill.add_css_class("pg-pill");
            self.query_status_pill.add_css_class("pg-pill-accent");
            obj.render_connection_status();

            self.sql_output_paned.connect_realize(glib::clone!(
                #[weak]
                obj,
                move |paned| {
                    obj.schedule_initial_split(paned);
                }
            ));

            for btn in [&*self.connect_button, &*self.empty_connect_button] {
                btn.connect_clicked(glib::clone!(
                    #[weak]
                    obj,
                    move |_| {
                        obj.open_connection_dialog();
                    }
                ));
            }

            self.refresh_schema_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.refresh_schemas_async();
                }
            ));

            self.sidebar_search_entry.connect_search_changed(glib::clone!(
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
            key_ctrl.connect_key_pressed(glib::clone!(
                #[weak]
                obj,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, state| {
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
                    obj.run_explain_async();
                }
            ));

            self.sample_sql_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    let sample = if let Some(rel) = obj.imp().inspected_relation.borrow().as_ref() {
                        format!(
                            "SELECT *\nFROM \"{}\".\"{}\"\nLIMIT 100;",
                            rel.schema.replace('"', "\"\""),
                            rel.name.replace('"', "\"\"")
                        )
                    } else {
                        "SELECT\n  current_database() AS db,\n  current_user AS role,\n  version() AS server_version;".to_string()
                    };
                    obj.imp().sql_text_view.buffer().set_text(&sample);
                }
            ));

            self.clear_sql_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.imp().sql_text_view.buffer().set_text("");
                    obj.imp()
                        .query_result_scroller
                        .set_child(gtk::Widget::NONE);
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
                    obj.imp().sql_text_view.buffer().set_text(&sql);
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

            self.auto_refresh_sessions_toggle.connect_toggled(glib::clone!(
                #[weak]
                obj,
                move |btn| {
                    obj.set_session_auto_refresh(btn.is_active());
                }
            ));

            self.workspace_stack.connect_visible_child_name_notify(glib::clone!(
                #[weak]
                obj,
                move |stack| {
                    match stack.visible_child_name().as_deref() {
                        Some("sql") => {
                            let paned = obj.imp().sql_output_paned.get();
                            obj.schedule_initial_split(&paned);
                        }
                        Some("sessions") => {
                            obj.refresh_sessions_async();
                        }
                        _ => {}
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
    pub fn new<P: IsA<gtk::Application>>(application: &P) -> Self {
        glib::Object::builder()
            .property("application", application)
            .build()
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
                let editor_px = ((h as f64) * 0.50).round() as i32;
                paned_clone.set_position(editor_px);
            }
        });
    }

    fn set_status_pill(&self, text: &str, class: &str) {
        let pill = &self.imp().query_status_pill;
        pill.set_text(text);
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

    fn set_session_auto_refresh(&self, enabled: bool) {
        let imp = self.imp();
        if let Some(id) = imp.session_timer.borrow_mut().take() {
            id.remove();
        }

        if enabled {
            self.refresh_sessions_async();
            let obj = self.clone();
            let id = glib::timeout_add_local(Duration::from_secs(3), move || {
                obj.refresh_sessions_async();
                glib::ControlFlow::Continue
            });
            *imp.session_timer.borrow_mut() = Some(id);
            imp.toast_overlay
                .add_toast(adw::Toast::new("Auto-refreshing sessions every 3s"));
        }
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

    fn run_sql_statements(&self) {
        let Some(cfg) = self.imp().active_config.borrow().clone() else {
            self.imp()
                .toast_overlay
                .add_toast(adw::Toast::new("Configure a connection first"));
            return;
        };
        let password = self.imp().active_password.borrow().clone();
        let raw_sql = self.sql_editor_text();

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
                self.imp()
                    .toast_overlay
                    .add_toast(adw::Toast::new(&format!("SQL parse error: {err}")));
                return;
            }
        };

        for stmt in &statements {
            if let StatementRisk::NeedsConfirmation(reason) = classify_statement_risk(stmt) {
                let dialog = adw::AlertDialog::builder()
                    .heading("Confirm Destructive SQL")
                    .body(&format!("{reason}\n\nStatement:\n{stmt}"))
                    .build();
                dialog.add_response("cancel", "Cancel");
                dialog.add_response("run", "Execute Anyway");
                dialog.set_response_appearance("run", adw::ResponseAppearance::Destructive);
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");

                let obj = self.clone();
                let stmts_clone = statements.clone();
                let pw_clone = password.clone();
                dialog.connect_response(None, move |_, resp| {
                    if resp == "run" {
                        obj.execute_statement_list_async(
                            cfg.clone(),
                            pw_clone.clone(),
                            stmts_clone.clone(),
                        );
                    }
                });
                dialog.present(Some(self));
                return;
            }
        }

        self.execute_statement_list_async(cfg, password, statements);
    }

    fn execute_statement_list_async(
        &self,
        cfg: PgConnectionConfig,
        password: Option<String>,
        statements: Vec<String>,
    ) {
        self.set_status_pill("Running...", "pg-pill-accent");
        let obj = self.clone();
        glib::spawn_future_local(async move {
            let total = statements.len();
            for (idx, sql) in statements.into_iter().enumerate() {
                let c = cfg.clone();
                let pw = password.clone();
                let s = sql.clone();
                let handle =
                    gio::spawn_blocking(move || execute_text_query_blocking(&c, pw.as_deref(), &s));

                match handle.await {
                    Ok(Ok(grid)) => {
                        let panel = build_result_panel(&obj, &grid, MAX_GRID_RENDER_ROWS);
                        obj.imp().query_result_scroller.set_child(Some(&panel));
                        let cap = if grid.truncated {
                            format!(" (capped at {GRID_MAX_ROWS})")
                        } else {
                            String::new()
                        };
                        obj.set_status_pill(
                            &format!(
                                "Stmt {}/{total} • {} rows • {} cols{cap}",
                                idx + 1,
                                grid.rows.len(),
                                grid.columns.len()
                            ),
                            if grid.truncated {
                                "pg-pill-warning"
                            } else {
                                "pg-pill-success"
                            },
                        );
                    }
                    Ok(Err(err_msg)) => {
                        obj.set_status_pill("Query Failed", "pg-pill-error");
                        obj.imp()
                            .toast_overlay
                            .add_toast(adw::Toast::new(&format!("Query error: {err_msg}")));
                        break;
                    }
                    Err(join_err) => {
                        obj.set_status_pill("Worker Error", "pg-pill-error");
                        obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                            "Query worker failed: {join_err:?}"
                        )));
                        break;
                    }
                }
            }
        });
    }

    fn run_explain_async(&self) {
        let Some(cfg) = self.imp().active_config.borrow().clone() else {
            self.imp()
                .toast_overlay
                .add_toast(adw::Toast::new("Configure a connection first"));
            return;
        };
        let password = self.imp().active_password.borrow().clone();
        let sql = self.sql_editor_text();
        self.set_status_pill("Analyzing Plan...", "pg-pill-accent");

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let handle = gio::spawn_blocking(move || {
                run_explain_analyze_blocking(&cfg, password.as_deref(), &sql)
            });

            match handle.await {
                Ok(Ok(lines)) => {
                    let count = lines.len();
                    let plan_grid = build_plan_table(&lines);
                    obj.imp().query_result_scroller.set_child(Some(&plan_grid));
                    obj.set_status_pill(&format!("EXPLAIN Plan • {count} lines"), "pg-pill-success");
                }
                Ok(Err(err_msg)) => {
                    obj.set_status_pill("EXPLAIN Failed", "pg-pill-error");
                    obj.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new(&format!("EXPLAIN failed: {err_msg}")));
                }
                Err(join_err) => {
                    obj.set_status_pill("Worker Error", "pg-pill-error");
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "EXPLAIN worker failed: {join_err:?}"
                    )));
                }
            }
        });
    }

    fn refresh_sessions_async(&self) {
        let Some(cfg) = self.imp().active_config.borrow().clone() else {
            return;
        };
        let password = self.imp().active_password.borrow().clone();

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let handle = gio::spawn_blocking(move || {
                fetch_active_sessions_blocking(&cfg, password.as_deref())
            });

            match handle.await {
                Ok(Ok(sessions)) => {
                    obj.render_sessions(&sessions);
                }
                Ok(Err(err_msg)) => {
                    obj.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new(&format!("Sessions failed: {err_msg}")));
                }
                Err(join_err) => {
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Sessions worker failed: {join_err:?}"
                    )));
                }
            }
        });
    }

    fn render_sessions(&self, sessions: &[ActiveSessionInfo]) {
        let imp = self.imp();
        for row in imp.session_rows.borrow_mut().drain(..) {
            imp.sessions_group.remove(&row);
        }
        imp.sessions_group
            .set_title(&format!("Active Sessions and Locks ({})", sessions.len()));

        for s in sessions {
            let state = s.state.as_deref().unwrap_or("unknown");
            let wait = match (&s.wait_event_type, &s.wait_event) {
                (Some(wt), Some(we)) => format!(" • wait: {wt}/{we}"),
                _ => String::new(),
            };
            let query = s.query.as_deref().unwrap_or("<idle>");

            let row = adw::ActionRow::builder()
                .title(format!("PID {} ({}) — {state}{wait}", s.pid, s.user))
                .subtitle(query)
                .use_markup(false)
                .subtitle_selectable(true)
                .build();

            let badge = if s.blocked_by_pids.is_empty() {
                let b = gtk::Label::new(Some(state));
                b.add_css_class("pg-pill");
                b.add_css_class(if state == "active" {
                    "pg-pill-success"
                } else {
                    "pg-pill-accent"
                });
                b
            } else {
                let b = gtk::Label::new(Some(&format!("BLOCKED BY {:?}", s.blocked_by_pids)));
                b.add_css_class("pg-pill");
                b.add_css_class("pg-pill-error");
                b
            };
            badge.set_valign(gtk::Align::Center);
            row.add_suffix(&badge);

            imp.sessions_group.add(&row);
            imp.session_rows.borrow_mut().push(row);
        }
    }

    fn open_connection_dialog(&self) {
        let existing = self.imp().active_config.borrow().clone();
        let default_cfg = existing.unwrap_or_else(|| {
            PgConnectionConfig::new("Local Postgres", "127.0.0.1", 5432, "postgres", "postgres")
        });

        let dialog = adw::Dialog::builder()
            .title("Connect to PostgreSQL")
            .content_width(600)
            .content_height(620)
            .build();

        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::builder()
            .show_end_title_buttons(false)
            .build();

        let cancel_btn = gtk::Button::with_label("Cancel");
        let connect_btn = gtk::Button::builder().label("Connect").build();
        connect_btn.add_css_class("suggested-action");

        header.pack_start(&cancel_btn);
        header.pack_end(&connect_btn);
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
        let pass_row = adw::PasswordEntryRow::builder()
            .title("Password")
            .build();
        if let Some(ref pw) = *self.imp().active_password.borrow() {
            pass_row.set_text(pw);
        }

        let ro_row = adw::SwitchRow::builder()
            .title("Session Read-Only Mode")
            .subtitle("Sets default_transaction_read_only = on for this session")
            .active(default_cfg.read_only)
            .build();

        auth_group.add(&user_row);
        auth_group.add(&pass_row);
        auth_group.add(&ro_row);
        page.add(&auth_group);

        toolbar.set_content(Some(&page));
        dialog.set_child(Some(&toolbar));

        let dlg_cancel = dialog.clone();
        cancel_btn.connect_clicked(move |_| {
            dlg_cancel.close();
        });

        let obj = self.clone();
        let dlg_connect = dialog.clone();
        connect_btn.connect_clicked(move |_| {
            let port_str = port_row.text();
            let Ok(port) = port_str.trim().parse::<u16>() else {
                obj.imp()
                    .toast_overlay
                    .add_toast(adw::Toast::new("Port must be a number between 1 and 65535"));
                return;
            };
            if port == 0 {
                obj.imp()
                    .toast_overlay
                    .add_toast(adw::Toast::new("Port must be greater than 0"));
                return;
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
            cfg.read_only = ro_row.is_active();

            let pw_opt = if pw_txt.is_empty() {
                None
            } else {
                Some(pw_txt)
            };
            *obj.imp().active_config.borrow_mut() = Some(cfg);
            *obj.imp().active_password.borrow_mut() = pw_opt;

            dlg_connect.close();
            obj.render_connection_status();
            obj.refresh_schemas_async();
        });

        dialog.present(Some(self));
    }

    fn refresh_schemas_async(&self) {
        let Some(cfg) = self.imp().active_config.borrow().clone() else {
            self.imp()
                .toast_overlay
                .add_toast(adw::Toast::new("Configure a connection first"));
            return;
        };
        let password = self.imp().active_password.borrow().clone();
        let target = cfg.display_target();

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let handle =
                gio::spawn_blocking(move || fetch_schemas_blocking(&cfg, password.as_deref()));

            match handle.await {
                Ok(Ok(schemas)) => {
                    *obj.imp().all_schemas.borrow_mut() = schemas.clone();
                    obj.apply_sidebar_filter();
                    if let Some(default_schema) = schemas
                        .iter()
                        .find(|s| s.as_str() == "public")
                        .or_else(|| schemas.first())
                    {
                        obj.load_relations_for_schema(default_schema);
                    }
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Connected to {target} ({} schemas)",
                        schemas.len()
                    )));
                }
                Ok(Err(err_msg)) => {
                    obj.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new(&format!("Connection failed: {err_msg}")));
                }
                Err(join_err) => {
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Background connection task failed: {join_err:?}"
                    )));
                }
            }
        });
    }

    fn apply_sidebar_filter(&self) {
        let imp = self.imp();
        let q = imp.sidebar_search_entry.text().trim().to_lowercase();

        for row in imp.schema_rows.borrow_mut().drain(..) {
            imp.schema_group.remove(&row);
        }

        let all_schemas = imp.all_schemas.borrow();
        let matching_schemas: Vec<&String> = all_schemas
            .iter()
            .filter(|s| q.is_empty() || s.to_lowercase().contains(&q))
            .collect();
        let total_schemas = matching_schemas.len();

        for schema in matching_schemas.into_iter().take(MAX_SIDEBAR_RENDER_ROWS) {
            let row = adw::ActionRow::builder()
                .title(schema)
                .title_lines(1)
                .use_markup(false)
                .activatable(true)
                .build();
            let schema_name = schema.clone();
            let obj = self.clone();
            row.connect_activated(move |_| {
                obj.load_relations_for_schema(&schema_name);
            });
            imp.schema_group.add(&row);
            imp.schema_rows.borrow_mut().push(row);
        }

        if total_schemas > MAX_SIDEBAR_RENDER_ROWS {
            let more_row = adw::ActionRow::builder()
                .title(format!(
                    "Showing first {MAX_SIDEBAR_RENDER_ROWS} of {total_schemas} schemas"
                ))
                .subtitle("Refine search filter to narrow down")
                .use_markup(false)
                .activatable(false)
                .build();
            more_row.add_css_class("dim-label");
            imp.schema_group.add(&more_row);
            imp.schema_rows.borrow_mut().push(more_row);
        }

        let schema_label = imp
            .selected_schema
            .borrow()
            .clone()
            .unwrap_or_else(|| "none".to_string());
        for row in imp.relation_rows.borrow_mut().drain(..) {
            imp.relations_group.remove(&row);
        }
        imp.relations_group
            .set_title(&format!("Tables & Views ({schema_label})"));

        let all_relations = imp.all_relations.borrow();
        let matching_rels: Vec<&RelationInfo> = all_relations
            .iter()
            .filter(|rel| {
                q.is_empty()
                    || rel.name.to_lowercase().contains(&q)
                    || rel.kind.to_lowercase().contains(&q)
            })
            .collect();
        let total_rels = matching_rels.len();

        for rel in matching_rels.into_iter().take(MAX_SIDEBAR_RENDER_ROWS) {
            let row = adw::ActionRow::builder()
                .title(&rel.name)
                .title_lines(1)
                .subtitle(format!("{} • {}", rel.kind, format_bytes(rel.total_bytes)))
                .subtitle_lines(1)
                .use_markup(false)
                .activatable(true)
                .build();

            let rel_clone = rel.clone();
            let obj = self.clone();
            row.connect_activated(move |_| {
                obj.inspect_relation_async(&rel_clone);
            });

            imp.relations_group.add(&row);
            imp.relation_rows.borrow_mut().push(row);
        }

        if total_rels > MAX_SIDEBAR_RENDER_ROWS {
            let more_row = adw::ActionRow::builder()
                .title(format!(
                    "Showing first {MAX_SIDEBAR_RENDER_ROWS} of {total_rels} relations"
                ))
                .subtitle("Refine search filter to narrow down")
                .use_markup(false)
                .activatable(false)
                .build();
            more_row.add_css_class("dim-label");
            imp.relations_group.add(&more_row);
            imp.relation_rows.borrow_mut().push(more_row);
        }
    }

    fn load_relations_for_schema(&self, schema: &str) {
        let Some(cfg) = self.imp().active_config.borrow().clone() else {
            return;
        };
        let password = self.imp().active_password.borrow().clone();
        let schema_owned = schema.to_string();
        *self.imp().selected_schema.borrow_mut() = Some(schema_owned.clone());

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let s_arg = schema_owned.clone();
            let handle = gio::spawn_blocking(move || {
                fetch_relations_blocking(&cfg, password.as_deref(), &s_arg)
            });

            match handle.await {
                Ok(Ok(relations)) => {
                    *obj.imp().all_relations.borrow_mut() = relations;
                    obj.apply_sidebar_filter();
                }
                Ok(Err(err_msg)) => {
                    obj.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new(&format!("Failed to list relations: {err_msg}")));
                }
                Err(join_err) => {
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Relation task failed: {join_err:?}"
                    )));
                }
            }
        });
    }

    fn inspect_relation_async(&self, rel: &RelationInfo) {
        let Some(cfg) = self.imp().active_config.borrow().clone() else {
            return;
        };
        let password = self.imp().active_password.borrow().clone();
        let rel_owned = rel.clone();

        let obj = self.clone();
        glib::spawn_future_local(async move {
            let r_arg = rel_owned.clone();
            let handle = gio::spawn_blocking(move || {
                fetch_relation_inspector_blocking(
                    &cfg,
                    password.as_deref(),
                    &r_arg.schema,
                    &r_arg.name,
                    &r_arg.kind,
                )
            });

            match handle.await {
                Ok(Ok((cols, idxs, preview))) => {
                    obj.render_relation_inspector(&rel_owned, &cols, &idxs, preview.as_ref());
                }
                Ok(Err(err_msg)) => {
                    obj.imp()
                        .toast_overlay
                        .add_toast(adw::Toast::new(&format!("Inspect failed: {err_msg}")));
                }
                Err(join_err) => {
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Inspector task failed: {join_err:?}"
                    )));
                }
            }
        });
    }

    fn render_relation_inspector(
        &self,
        rel: &RelationInfo,
        cols: &[ColumnInfo],
        idxs: &[IndexInfo],
        preview: Option<&TextResultSet>,
    ) {
        let imp = self.imp();
        *imp.inspected_relation.borrow_mut() = Some(rel.clone());
        imp.open_in_sql_button.set_sensitive(true);
        imp.inspector_title_label.set_text(&format!(
            "{}.{} ({} • {})",
            rel.schema,
            rel.name,
            rel.kind,
            format_bytes(rel.total_bytes)
        ));
        imp.workspace_stack.set_visible_child_name("inspector");

        for row in imp.column_rows.borrow_mut().drain(..) {
            imp.columns_group.remove(&row);
        }
        for row in imp.index_rows.borrow_mut().drain(..) {
            imp.indexes_group.remove(&row);
        }

        imp.columns_group
            .set_title(&format!("Columns ({})", cols.len()));
        for col in cols {
            let null_str = if col.nullable { "NULL" } else { "NOT NULL" };
            let def_str = col
                .default_expr
                .as_deref()
                .map(|d| format!(" • DEFAULT {d}"))
                .unwrap_or_default();
            let row = adw::ActionRow::builder()
                .title(&col.name)
                .title_lines(1)
                .subtitle(format!("{} • {null_str}{def_str}", col.data_type))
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

        imp.indexes_group
            .set_title(&format!("Indexes ({})", idxs.len()));
        for idx in idxs {
            let flags = match (idx.is_primary, idx.is_unique) {
                (true, _) => "PRIMARY KEY",
                (false, true) => "UNIQUE",
                _ => "INDEX",
            };
            let row = adw::ActionRow::builder()
                .title(&idx.name)
                .title_lines(1)
                .subtitle(&idx.definition)
                .subtitle_lines(2)
                .use_markup(false)
                .subtitle_selectable(true)
                .build();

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

        if let Some(grid) = preview {
            let cap_note = if grid.truncated {
                format!(" (capped at {GRID_MAX_ROWS} rows)")
            } else {
                String::new()
            };
            imp.preview_header_label.set_text(&format!(
                "Row Preview — {} rows{cap_note}",
                grid.rows.len()
            ));
            let preview_table = build_result_table(grid, 100);
            imp.preview_grid_scroller.set_child(Some(&preview_table));
        }
    }

    fn render_connection_status(&self) {
        let imp = self.imp();

        if let Some(old_row) = imp.conn_row.borrow_mut().take() {
            imp.connection_group.remove(&old_row);
        }

        match &*imp.active_config.borrow() {
            Some(cfg) => {
                imp.root_stack.set_visible_child_name("connected");
                imp.workspace_switcher.set_visible(true);

                let paned = imp.sql_output_paned.get();
                self.schedule_initial_split(&paned);

                let row = adw::ActionRow::builder()
                    .title(&cfg.name)
                    .title_lines(1)
                    .subtitle(cfg.display_target())
                    .subtitle_lines(1)
                    .use_markup(false)
                    .build();

                let badge = gtk::Label::new(Some(if cfg.read_only { "READ-ONLY" } else { "RW" }));
                badge.add_css_class("pg-pill");
                badge.add_css_class(if cfg.read_only {
                    "pg-pill-warning"
                } else {
                    "pg-pill-success"
                });
                badge.set_valign(gtk::Align::Center);
                row.add_suffix(&badge);

                imp.connection_group.add(&row);
                *imp.conn_row.borrow_mut() = Some(row);

                if self.sql_editor_text().trim().is_empty() {
                    imp.sql_text_view.buffer().set_text(
                        "SELECT\n  current_database() AS db,\n  current_user AS role,\n  version() AS server_version;",
                    );
                }
            }
            None => {
                imp.root_stack.set_visible_child_name("disconnected");
                imp.workspace_switcher.set_visible(false);

                let row = adw::ActionRow::builder()
                    .title("Not Connected")
                    .subtitle("Click server icon to connect")
                    .use_markup(false)
                    .build();
                imp.connection_group.add(&row);
                *imp.conn_row.borrow_mut() = Some(row);
            }
        }
    }
}
