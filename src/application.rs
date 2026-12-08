/* application.rs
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
use gettextrs::gettext;
use gtk::{gio, glib};

use crate::config::VERSION;
use crate::settings::{self, AppSettings, AppTheme};
use crate::PgwatchWindow;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct PgwatchApplication {
        pub settings: RefCell<AppSettings>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PgwatchApplication {
        const NAME: &'static str = "PgwatchApplication";
        type Type = super::PgwatchApplication;
        type ParentType = adw::Application;
    }

    impl ObjectImpl for PgwatchApplication {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.setup_gactions();
            obj.set_accels_for_action("app.quit", &["<control>q"]);
            obj.set_accels_for_action("app.preferences", &["<control>comma"]);
        }
    }

    impl ApplicationImpl for PgwatchApplication {
        fn activate(&self) {
            let application = self.obj();

            let loaded = settings::load_settings();
            settings::apply_all(&loaded);
            *self.settings.borrow_mut() = loaded;

            let window = application.active_window().unwrap_or_else(|| {
                let window = PgwatchWindow::new(&*application);
                window.upcast()
            });

            window.present();
        }
    }

    impl GtkApplicationImpl for PgwatchApplication {}
    impl AdwApplicationImpl for PgwatchApplication {}
}

glib::wrapper! {
    pub struct PgwatchApplication(ObjectSubclass<imp::PgwatchApplication>)
        @extends gio::Application, gtk::Application, adw::Application,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl PgwatchApplication {
    pub fn new(application_id: &str, flags: &gio::ApplicationFlags) -> Self {
        glib::Object::builder()
            .property("application-id", application_id)
            .property("flags", flags)
            .property("resource-base-path", "/me/yashgaurkar/PgWatch")
            .build()
    }

    fn setup_gactions(&self) {
        let quit_action = gio::ActionEntry::builder("quit")
            .activate(move |app: &Self, _, _| app.quit())
            .build();
        let preferences_action = gio::ActionEntry::builder("preferences")
            .activate(move |app: &Self, _, _| app.show_preferences())
            .build();
        let about_action = gio::ActionEntry::builder("about")
            .activate(move |app: &Self, _, _| app.show_about())
            .build();
        self.add_action_entries([quit_action, preferences_action, about_action]);
    }

    fn show_preferences(&self) {
        let Some(window) = self.active_window() else {
            return;
        };

        let current = settings::load_settings();
        *self.imp().settings.borrow_mut() = current.clone();

        let dialog = adw::PreferencesDialog::builder()
            .title("Preferences")
            .content_width(580)
            .content_height(460)
            .build();

        let page = adw::PreferencesPage::builder()
            .title("General")
            .icon_name("preferences-system-symbolic")
            .build();

        // Appearance Group
        let appearance_group = adw::PreferencesGroup::builder()
            .title("Appearance")
            .description("Switch between system, light, and dark modes immediately.")
            .build();

        let theme_model = gtk::StringList::new(&["System", "Light", "Dark"]);
        let theme_row = adw::ComboRow::builder()
            .title("Theme")
            .subtitle("Applies to window and SQL syntax colors")
            .model(&theme_model)
            .selected(current.theme.to_index())
            .build();

        let app_for_theme = self.clone();
        theme_row.connect_selected_notify(move |row| {
            let mut s = app_for_theme.imp().settings.borrow().clone();
            s.theme = AppTheme::from_index(row.selected());
            settings::apply_theme(s.theme);
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_theme.imp().settings.borrow_mut() = s;
        });

        appearance_group.add(&theme_row);
        page.add(&appearance_group);

        // SQL Editor Group
        let editor_group = adw::PreferencesGroup::builder()
            .title("SQL Editor")
            .description("Configure JetBrains Mono font size in the query editor.")
            .build();

        let font_row = adw::SpinRow::with_range(10.0, 26.0, 1.0);
        font_row.set_title("Font Size (px)");
        font_row.set_subtitle("Default is 14 px");
        font_row.set_value(current.editor_font_size as f64);

        let app_for_font = self.clone();
        font_row.connect_value_notify(move |row| {
            let mut s = app_for_font.imp().settings.borrow().clone();
            s.editor_font_size = row.value().round() as u32;
            settings::apply_editor_font_size(s.editor_font_size);
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_font.imp().settings.borrow_mut() = s;
        });

        editor_group.add(&font_row);
        page.add(&editor_group);

        // Reset Group
        let reset_group = adw::PreferencesGroup::builder().build();
        let reset_row = adw::ActionRow::builder()
            .title("Reset Editor & Theme Defaults")
            .subtitle("Restore System theme and 14 px editor font size")
            .activatable(true)
            .build();
        let reset_icon = gtk::Image::from_icon_name("edit-undo-symbolic");
        reset_icon.add_css_class("dim-label");
        reset_row.add_prefix(&reset_icon);

        let app_for_reset = self.clone();
        let theme_row_reset = theme_row.clone();
        let font_row_reset = font_row.clone();
        reset_row.connect_activated(move |_| {
            let mut s = app_for_reset.imp().settings.borrow().clone();
            s.theme = AppTheme::System;
            s.editor_font_size = 14;
            settings::apply_all(&s);
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_reset.imp().settings.borrow_mut() = s;

            theme_row_reset.set_selected(0);
            font_row_reset.set_value(14.0);
        });

        reset_group.add(&reset_row);
        page.add(&reset_group);

        dialog.add(&page);
        dialog.present(Some(&window));
    }

    fn show_about(&self) {
        let window = self.active_window().unwrap();
        let about = adw::AboutDialog::builder()
            .application_name("PgWatch")
            .application_icon("me.yashgaurkar.PgWatch")
            .developer_name("Yash Gaurkar")
            .version(VERSION)
            .developers(vec!["Yash Gaurkar"])
            // Translators: Replace "translator-credits" with your name/username, and optionally an email or URL.
            .translator_credits(&gettext("translator-credits"))
            .copyright("© 2026 Yash Gaurkar")
            .build();

        about.present(Some(&window));
    }
}
