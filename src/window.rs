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
use pgwatch_core::{PgConnectionConfig, GRID_BATCH_SIZE, GRID_MAX_ROWS};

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
        pub status_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub empty_connect_button: TemplateChild<gtk::Button>,

        pub active_config: RefCell<Option<PgConnectionConfig>>,
        pub conn_row: RefCell<Option<adw::ActionRow>>,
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
                status_page: TemplateChild::default(),
                empty_connect_button: TemplateChild::default(),
                active_config: RefCell::new(None),
                conn_row: RefCell::new(None),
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
                        obj.prepare_default_local_config();
                    }
                ));
            }

            self.refresh_schema_button.connect_clicked(glib::clone!(
                #[weak]
                obj,
                move |_| {
                    obj.imp().toast_overlay.add_toast(adw::Toast::new(&format!(
                        "Engine ready (batch {}, max {} rows)",
                        GRID_BATCH_SIZE, GRID_MAX_ROWS
                    )));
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

    fn prepare_default_local_config(&self) {
        let cfg = PgConnectionConfig::new("Local Postgres", "127.0.0.1", 5432, "postgres", "postgres");
        let target = cfg.display_target();
        *self.imp().active_config.borrow_mut() = Some(cfg);
        self.render_connection_status();
        self.imp()
            .toast_overlay
            .add_toast(adw::Toast::new(&format!("Target configured: {target}")));
    }

    fn render_connection_status(&self) {
        let imp = self.imp();

        if let Some(old_row) = imp.conn_row.borrow_mut().take() {
            imp.connection_group.remove(&old_row);
        }

        match &*imp.active_config.borrow() {
            Some(cfg) => {
                let row = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&cfg.name))
                    .subtitle(glib::markup_escape_text(&cfg.display_target()))
                    .build();
                imp.connection_group.add(&row);
                *imp.conn_row.borrow_mut() = Some(row);

                imp.status_page.set_title("Ready to Query");
                imp.status_page.set_description(Some(&format!(
                    "Target {} • Grid cap: {} rows (chunks of {})",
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
