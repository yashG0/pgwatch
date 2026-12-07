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

use std::cell::RefCell;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use pgwatch_core::{
    fetch_relation_inspector_blocking, fetch_relations_blocking, fetch_schemas_blocking,
    ColumnInfo, IndexInfo, PgConnectionConfig, RelationInfo, TextResultSet, GRID_BATCH_SIZE,
    GRID_MAX_ROWS,
};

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
        pub connection_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub schema_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub relations_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub status_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub empty_connect_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub inspector_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub columns_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub indexes_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub preview_group: TemplateChild<adw::PreferencesGroup>,

        pub active_config: RefCell<Option<PgConnectionConfig>>,
        pub active_password: RefCell<Option<String>>,
        pub selected_schema: RefCell<Option<String>>,
        pub conn_row: RefCell<Option<adw::ActionRow>>,
        pub schema_rows: RefCell<Vec<adw::ActionRow>>,
        pub relation_rows: RefCell<Vec<adw::ActionRow>>,
        pub column_rows: RefCell<Vec<adw::ActionRow>>,
        pub index_rows: RefCell<Vec<adw::ActionRow>>,
        pub preview_rows: RefCell<Vec<adw::ActionRow>>,
    }

    impl Default for PgwatchWindow {
        fn default() -> Self {
            Self {
                toast_overlay: TemplateChild::default(),
                split_view: TemplateChild::default(),
                connect_button: TemplateChild::default(),
                refresh_schema_button: TemplateChild::default(),
                connection_group: TemplateChild::default(),
                schema_group: TemplateChild::default(),
                relations_group: TemplateChild::default(),
                status_page: TemplateChild::default(),
                empty_connect_button: TemplateChild::default(),
                inspector_box: TemplateChild::default(),
                columns_group: TemplateChild::default(),
                indexes_group: TemplateChild::default(),
                preview_group: TemplateChild::default(),
                active_config: RefCell::new(None),
                active_password: RefCell::new(None),
                selected_schema: RefCell::new(None),
                conn_row: RefCell::new(None),
                schema_rows: RefCell::new(Vec::new()),
                relation_rows: RefCell::new(Vec::new()),
                column_rows: RefCell::new(Vec::new()),
                index_rows: RefCell::new(Vec::new()),
                preview_rows: RefCell::new(Vec::new()),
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
            let obj = self.obj();

            obj.render_connection_status();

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

    fn open_connection_dialog(&self) {
        let existing = self.imp().active_config.borrow().clone();
        let default_cfg = existing.unwrap_or_else(|| {
            PgConnectionConfig::new("Local Postgres", "127.0.0.1", 5432, "postgres", "postgres")
        });

        let dialog = adw::AlertDialog::new(
            Some("Connect to PostgreSQL"),
            Some("Enter connection parameters for this session."),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("connect", "Connect");
        dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("connect"));
        dialog.set_close_response("cancel");

        let box_layout = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let name_entry = gtk::Entry::builder()
            .placeholder_text("Connection Name")
            .text(&default_cfg.name)
            .build();
        let host_entry = gtk::Entry::builder()
            .placeholder_text("Host (e.g. 127.0.0.1)")
            .text(&default_cfg.host)
            .build();
        let port_entry = gtk::Entry::builder()
            .placeholder_text("Port (e.g. 5432)")
            .text(&default_cfg.port.to_string())
            .build();
        let db_entry = gtk::Entry::builder()
            .placeholder_text("Database Name")
            .text(&default_cfg.dbname)
            .build();
        let user_entry = gtk::Entry::builder()
            .placeholder_text("Username")
            .text(&default_cfg.user)
            .build();
        let pass_entry = gtk::PasswordEntry::builder()
            .placeholder_text("Password (optional)")
            .show_peek_icon(true)
            .build();
        if let Some(ref pw) = *self.imp().active_password.borrow() {
            pass_entry.set_text(pw);
        }
        let ro_check = gtk::CheckButton::with_label("Session Read-Only Mode");
        ro_check.set_active(default_cfg.read_only);

        for w in [
            name_entry.upcast_ref::<gtk::Widget>(),
            host_entry.upcast_ref(),
            port_entry.upcast_ref(),
            db_entry.upcast_ref(),
            user_entry.upcast_ref(),
            pass_entry.upcast_ref(),
            ro_check.upcast_ref(),
        ] {
            box_layout.append(w);
        }

        dialog.set_extra_child(Some(&box_layout));

        let obj = self.clone();
        dialog.connect_response(None, move |_, response| {
            if response != "connect" {
                return;
            }

            let port: u16 = port_entry.text().trim().parse().unwrap_or(5432);
            let name_txt = name_entry.text().trim().to_string();
            let host_txt = host_entry.text().trim().to_string();
            let db_txt = db_entry.text().trim().to_string();
            let user_txt = user_entry.text().trim().to_string();
            let pw_txt = pass_entry.text().to_string();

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
            cfg.read_only = ro_check.is_active();

            let pw_opt = if pw_txt.is_empty() {
                None
            } else {
                Some(pw_txt)
            };
            *obj.imp().active_config.borrow_mut() = Some(cfg);
            *obj.imp().active_password.borrow_mut() = pw_opt;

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
                    obj.render_schemas(&schemas);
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

    fn render_schemas(&self, schemas: &[String]) {
        let imp = self.imp();
        for row in imp.schema_rows.borrow_mut().drain(..) {
            imp.schema_group.remove(&row);
        }

        for schema in schemas {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(schema))
                .subtitle("Schema")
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
                    obj.render_relations(&schema_owned, &relations);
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

    fn render_relations(&self, schema: &str, relations: &[RelationInfo]) {
        let imp = self.imp();
        for row in imp.relation_rows.borrow_mut().drain(..) {
            imp.relations_group.remove(&row);
        }
        imp.relations_group
            .set_title(&format!("Tables and Views ({schema})"));

        for rel in relations {
            let subtitle = format!("{} • {}", rel.kind, format_bytes(rel.total_bytes));
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&rel.name))
                .subtitle(glib::markup_escape_text(&subtitle))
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
        imp.status_page.set_visible(false);
        imp.inspector_box.set_visible(true);

        for row in imp.column_rows.borrow_mut().drain(..) {
            imp.columns_group.remove(&row);
        }
        for row in imp.index_rows.borrow_mut().drain(..) {
            imp.indexes_group.remove(&row);
        }
        for row in imp.preview_rows.borrow_mut().drain(..) {
            imp.preview_group.remove(&row);
        }

        imp.columns_group
            .set_title(&format!("Columns ({}.{})", rel.schema, rel.name));
        for col in cols {
            let null_str = if col.nullable { "NULL" } else { "NOT NULL" };
            let pk_str = if col.is_primary_key { " • PK" } else { "" };
            let def_str = col
                .default_expr
                .as_deref()
                .map(|d| format!(" • DEFAULT {d}"))
                .unwrap_or_default();
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&col.name))
                .subtitle(glib::markup_escape_text(&format!(
                    "{} • {null_str}{pk_str}{def_str}",
                    col.data_type
                )))
                .build();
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
                .title(glib::markup_escape_text(&idx.name))
                .subtitle(glib::markup_escape_text(&format!("{flags} • {}", idx.definition)))
                .subtitle_selectable(true)
                .build();
            imp.indexes_group.add(&row);
            imp.index_rows.borrow_mut().push(row);
        }

        if let Some(grid) = preview {
            let cap_note = if grid.truncated {
                format!(" (capped at {} rows)", GRID_MAX_ROWS)
            } else {
                String::new()
            };
            imp.preview_group.set_title(&format!(
                "Row Preview — {} rows{cap_note}",
                grid.rows.len()
            ));

            let header_row = adw::ActionRow::builder()
                .title("Columns")
                .subtitle(glib::markup_escape_text(&grid.columns.join(" | ")))
                .build();
            imp.preview_group.add(&header_row);
            imp.preview_rows.borrow_mut().push(header_row);

            for r in grid.rows.iter().take(25) {
                let formatted = r
                    .iter()
                    .map(|cell| match cell {
                        Some(s) if s.is_empty() => "\"\"".to_string(),
                        Some(s) => s.clone(),
                        None => "NULL".to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(" | ");
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&formatted))
                    .build();
                imp.preview_group.add(&row);
                imp.preview_rows.borrow_mut().push(row);
            }
        }
    }

    fn render_connection_status(&self) {
        let imp = self.imp();

        if let Some(old_row) = imp.conn_row.borrow_mut().take() {
            imp.connection_group.remove(&old_row);
        }

        match &*imp.active_config.borrow() {
            Some(cfg) => {
                let ro_tag = if cfg.read_only { " [Read-Only]" } else { "" };
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&cfg.name))
                    .subtitle(glib::markup_escape_text(&format!(
                        "{}{ro_tag}",
                        cfg.display_target()
                    )))
                    .build();
                imp.connection_group.add(&row);
                *imp.conn_row.borrow_mut() = Some(row);

                imp.status_page.set_title("Connected Workspace");
                imp.status_page.set_description(Some(&format!(
                    "Target {}{ro_tag} • Grid cap: {} rows (chunks of {})",
                    cfg.display_target(),
                    GRID_MAX_ROWS,
                    GRID_BATCH_SIZE
                )));
            }
            None => {
                let row = adw::ActionRow::builder()
                    .title("Not Connected")
                    .subtitle("Click the server icon to configure a PostgreSQL target")
                    .build();
                imp.connection_group.add(&row);
                *imp.conn_row.borrow_mut() = Some(row);
            }
        }
    }
}
