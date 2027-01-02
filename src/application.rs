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
use crate::settings::{
    self, AppSettings, AppTheme, EditorFontFamily, DEFAULT_EDITOR_FONT_SIZE,
    DEFAULT_EDITOR_LINE_HEIGHT, DEFAULT_RESULT_ROW_LIMIT, MAX_EDITOR_LINE_HEIGHT,
    MAX_MONITOR_REFRESH_SECONDS, MAX_RESULT_ROW_LIMIT, MIN_EDITOR_LINE_HEIGHT,
    MIN_MONITOR_REFRESH_SECONDS, MIN_RESULT_ROW_LIMIT,
};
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
            sourceview5::init();
            let application = self.obj();
            if let Some(display) = gtk::gdk::Display::default() {
                let icon_theme = gtk::IconTheme::for_display(&display);
                let resource_path = "/me/yashgaurkar/PgWatch/icons";
                if !icon_theme
                    .resource_path()
                    .iter()
                    .any(|path| path.as_str() == resource_path)
                {
                    icon_theme.add_resource_path(resource_path);
                }
            }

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
            .content_width(640)
            .content_height(window.height().saturating_sub(100).clamp(360, 760))
            .build();

        let page = adw::PreferencesPage::builder()
            .title("General")
            .icon_name("preferences-system-symbolic")
            .build();
        let editor_page = adw::PreferencesPage::builder()
            .title("SQL Editor")
            .icon_name("accessories-text-editor-symbolic")
            .build();
        let results_page = adw::PreferencesPage::builder()
            .title("Results")
            .icon_name("view-list-symbolic")
            .build();
        let monitoring_page = adw::PreferencesPage::builder()
            .title("Monitoring")
            .icon_name("utilities-system-monitor-symbolic")
            .build();

        let appearance_group = adw::PreferencesGroup::builder()
            .title("Appearance")
            .description("Choose how PgWatch follows your desktop theme.")
            .build();

        let theme_model = gtk::StringList::new(&["System", "Light", "Dark"]);
        let theme_row = adw::ComboRow::builder()
            .title("Theme")
            .subtitle("System follows the desktop preference")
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

        let editor_group = adw::PreferencesGroup::builder()
            .title("SQL Editor")
            .description("Choose the editor font, layout, and text size.")
            .build();

        let font_family_model = gtk::StringList::new(&[
            "System Monospace",
            "JetBrains Mono",
            "DejaVu Sans Mono",
            "Liberation Mono",
        ]);
        let font_family_row = adw::ComboRow::builder()
            .title("Font family")
            .model(&font_family_model)
            .selected(current.editor_font_family.to_index())
            .build();

        let app_for_font_family = self.clone();
        font_family_row.connect_selected_notify(move |row| {
            let mut s = app_for_font_family.imp().settings.borrow().clone();
            s.editor_font_family = EditorFontFamily::from_index(row.selected());
            settings::apply_editor_font(
                s.editor_font_family,
                s.editor_font_size,
                s.editor_line_height,
            );
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_font_family.imp().settings.borrow_mut() = s;
            if let Some(window) = app_for_font_family.active_window() {
                if let Ok(window) = window.downcast::<PgwatchWindow>() {
                    window.refresh_editor_gutter();
                }
            }
        });

        let font_row = adw::SpinRow::with_range(10.0, 26.0, 1.0);
        font_row.set_title("Font size");
        font_row.set_subtitle("Pixels · Ctrl+Plus/Minus or Ctrl+scroll wheel in editor");
        font_row.set_value(current.editor_font_size as f64);

        let app_for_font = self.clone();
        font_row.connect_value_notify(move |row| {
            let mut s = app_for_font.imp().settings.borrow().clone();
            s.editor_font_size = row.value().round() as u32;
            settings::apply_editor_font(
                s.editor_font_family,
                s.editor_font_size,
                s.editor_line_height,
            );
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            let font_size = s.editor_font_size;
            let line_height = s.editor_line_height;
            *app_for_font.imp().settings.borrow_mut() = s;
            if let Some(window) = app_for_font.active_window() {
                if let Ok(window) = window.downcast::<PgwatchWindow>() {
                    window.apply_editor_line_spacing(font_size, line_height);
                    window.refresh_editor_gutter();
                }
            }
        });

        let line_height_row =
            adw::SpinRow::with_range(MIN_EDITOR_LINE_HEIGHT, MAX_EDITOR_LINE_HEIGHT, 0.1);
        line_height_row.set_digits(1);
        line_height_row.set_title("Line height");
        line_height_row.set_subtitle("Vertical line spacing multiplier (default: 1.2)");
        line_height_row.set_value(current.editor_line_height);

        let app_for_line_height = self.clone();
        line_height_row.connect_value_notify(move |row| {
            let mut s = app_for_line_height.imp().settings.borrow().clone();
            s.editor_line_height = (row.value() * 10.0).round() / 10.0;
            settings::apply_editor_font(
                s.editor_font_family,
                s.editor_font_size,
                s.editor_line_height,
            );
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            let font_size = s.editor_font_size;
            let line_height = s.editor_line_height;
            *app_for_line_height.imp().settings.borrow_mut() = s;
            if let Some(window) = app_for_line_height.active_window() {
                if let Ok(window) = window.downcast::<PgwatchWindow>() {
                    window.apply_editor_line_spacing(font_size, line_height);
                    window.refresh_editor_gutter();
                }
            }
        });

        editor_group.add(&font_family_row);
        editor_group.add(&font_row);
        editor_group.add(&line_height_row);

        let line_numbers_row = adw::SwitchRow::builder()
            .title("Show line numbers")
            .subtitle("Keep line numbers visible beside the SQL text.")
            .active(current.editor_line_numbers)
            .build();
        let app_for_line_numbers = self.clone();
        line_numbers_row.connect_active_notify(move |row| {
            let mut s = app_for_line_numbers.imp().settings.borrow().clone();
            s.editor_line_numbers = row.is_active();
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_line_numbers.imp().settings.borrow_mut() = s;
            if let Some(window) = app_for_line_numbers.active_window() {
                if let Ok(window) = window.downcast::<PgwatchWindow>() {
                    window.apply_editor_line_numbers(row.is_active());
                }
            }
        });

        let word_wrap_row = adw::SwitchRow::builder()
            .title("Wrap long lines")
            .subtitle("Wrap long SQL lines instead of scrolling horizontally.")
            .active(current.editor_word_wrap)
            .build();
        let app_for_word_wrap = self.clone();
        word_wrap_row.connect_active_notify(move |row| {
            let mut s = app_for_word_wrap.imp().settings.borrow().clone();
            s.editor_word_wrap = row.is_active();
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_word_wrap.imp().settings.borrow_mut() = s;
            if let Some(window) = app_for_word_wrap.active_window() {
                if let Ok(window) = window.downcast::<PgwatchWindow>() {
                    window.apply_editor_word_wrap(row.is_active());
                }
            }
        });
        editor_group.add(&line_numbers_row);
        editor_group.add(&word_wrap_row);
        editor_page.add(&editor_group);

        let results_group = adw::PreferencesGroup::builder()
            .title("Results")
            .description("Limit the number of rows retained and displayed for each query.")
            .build();
        let result_limit_row = adw::SpinRow::with_range(
            MIN_RESULT_ROW_LIMIT as f64,
            MAX_RESULT_ROW_LIMIT as f64,
            100.0,
        );
        result_limit_row.set_title("Maximum result rows");
        result_limit_row.set_value(current.result_row_limit as f64);

        let app_for_limit = self.clone();
        result_limit_row.connect_value_notify(move |row| {
            let mut s = app_for_limit.imp().settings.borrow().clone();
            s.result_row_limit = row.value().round() as u32;
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_limit.imp().settings.borrow_mut() = s;
        });
        results_group.add(&result_limit_row);
        results_page.add(&results_group);

        let monitoring_group = adw::PreferencesGroup::builder()
            .title("Monitoring")
            .description("Set the automatic refresh interval for Sessions & Locks.")
            .build();
        let refresh_row = adw::SpinRow::with_range(
            MIN_MONITOR_REFRESH_SECONDS as f64,
            MAX_MONITOR_REFRESH_SECONDS as f64,
            1.0,
        );
        refresh_row.set_title("Refresh interval");
        refresh_row.set_subtitle("Seconds");
        refresh_row.set_value(current.monitor_refresh_seconds as f64);

        let app_for_refresh = self.clone();
        refresh_row.connect_value_notify(move |row| {
            let mut s = app_for_refresh.imp().settings.borrow().clone();
            s.monitor_refresh_seconds = row.value().round() as u32;
            let refresh_seconds = s.monitor_refresh_seconds;
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_refresh.imp().settings.borrow_mut() = s;
            if let Some(window) = app_for_refresh.active_window() {
                if let Ok(window) = window.downcast::<PgwatchWindow>() {
                    window.apply_monitor_refresh_setting(refresh_seconds);
                }
            }
        });
        monitoring_group.add(&refresh_row);
        monitoring_page.add(&monitoring_group);

        let reset_group = adw::PreferencesGroup::builder().build();
        let reset_row = adw::ActionRow::builder()
            .title("Reset preferences")
            .subtitle("Restore the default appearance, editor, results, and monitoring settings")
            .activatable(true)
            .build();
        let reset_icon = gtk::Image::from_icon_name("edit-undo-symbolic");
        reset_icon.add_css_class("dim-label");
        reset_row.add_prefix(&reset_icon);

        let app_for_reset = self.clone();
        let theme_row_reset = theme_row.clone();
        let font_row_reset = font_row.clone();
        let line_height_row_reset = line_height_row.clone();
        let font_family_row_reset = font_family_row.clone();
        let line_numbers_row_reset = line_numbers_row.clone();
        let word_wrap_row_reset = word_wrap_row.clone();
        let result_limit_reset = result_limit_row.clone();
        let refresh_reset = refresh_row.clone();
        reset_row.connect_activated(move |_| {
            let mut s = app_for_reset.imp().settings.borrow().clone();
            s.theme = AppTheme::System;
            s.editor_font_family = EditorFontFamily::SystemMonospace;
            s.editor_font_size = DEFAULT_EDITOR_FONT_SIZE;
            s.editor_line_height = DEFAULT_EDITOR_LINE_HEIGHT;
            s.editor_line_numbers = true;
            s.editor_word_wrap = false;
            s.result_row_limit = DEFAULT_RESULT_ROW_LIMIT;
            s.monitor_refresh_seconds = settings::DEFAULT_MONITOR_REFRESH_SECONDS;
            settings::apply_all(&s);
            if let Err(err) = settings::save_settings(&s) {
                eprintln!("PgWatch settings could not be saved: {err}");
            }
            *app_for_reset.imp().settings.borrow_mut() = s;

            theme_row_reset.set_selected(0);
            font_family_row_reset.set_selected(EditorFontFamily::SystemMonospace.to_index());
            font_row_reset.set_value(DEFAULT_EDITOR_FONT_SIZE as f64);
            line_height_row_reset.set_value(DEFAULT_EDITOR_LINE_HEIGHT);
            line_numbers_row_reset.set_active(true);
            word_wrap_row_reset.set_active(false);
            result_limit_reset.set_value(DEFAULT_RESULT_ROW_LIMIT as f64);
            refresh_reset.set_value(settings::DEFAULT_MONITOR_REFRESH_SECONDS as f64);
            if let Some(window) = app_for_reset.active_window() {
                if let Ok(window) = window.downcast::<PgwatchWindow>() {
                    window.apply_monitor_refresh_setting(settings::DEFAULT_MONITOR_REFRESH_SECONDS);
                    window.apply_editor_line_spacing(
                        DEFAULT_EDITOR_FONT_SIZE,
                        DEFAULT_EDITOR_LINE_HEIGHT,
                    );
                    window.apply_editor_line_numbers(true);
                    window.apply_editor_word_wrap(false);
                }
            }
        });

        reset_group.add(&reset_row);
        page.add(&reset_group);

        dialog.add(&page);
        dialog.add(&editor_page);
        dialog.add(&results_page);
        dialog.add(&monitoring_page);
        dialog.present(Some(&window));
    }

    fn show_about(&self) {
        let Some(window) = self.active_window() else {
            return;
        };

        let debug_info = format!(
            "PgWatch: {VERSION}\nGTK: {}.{}.{}\nLibadwaita: {}.{}.{}\nGtkSourceView: {}.{}.{}\nOS: {} ({})\nSession: {}\n",
            gtk::major_version(),
            gtk::minor_version(),
            gtk::micro_version(),
            adw::major_version(),
            adw::minor_version(),
            adw::micro_version(),
            sourceview5::major_version(),
            sourceview5::minor_version(),
            sourceview5::micro_version(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_string()),
        );

        let release_notes = concat!(
            "<p>PgWatch 1.3.5 refines the GTK4 and Libadwaita workspace with multi-query tabs, a Cell Inspector drawer, and actionable monitoring views.</p>",
            "<ul>",
            "<li>Added multi-query scratchpad tabs (Ctrl+T / Ctrl+W) with per-tab SQL, cursor position, status, and results.</li>",
            "<li>Added dynamic split sizing (75/25 empty state, 40/60 with results), muted italic NULL pills, and a slide-over Cell Inspector drawer (double-click or Space).</li>",
            "<li>Added a header connection switcher popover with quick profile switching, saved profile selector in the connection dialog, and Ctrl+1–Ctrl+5 navigation shortcuts.</li>",
            "<li>Added Cancel Query and Terminate Session actions in Sessions and an interactive Zero-Scan Indexes dialog in Performance.</li>",
            "</ul>",
        );

        let about = adw::AboutDialog::builder()
            .application_name("PgWatch")
            .application_icon("pgwatch-mark")
            .developer_name("Yash Gaurkar")
            .version(VERSION)
            .website("https://github.com/yashG0/pgwatch")
            .issue_url("https://github.com/yashG0/pgwatch/issues")
            .support_url("https://github.com/yashG0/pgwatch/issues")
            .comments(
                "A native PostgreSQL workspace for Linux. Explore schemas, write SQL, \
                 inspect query plans, monitor sessions and locks, and review performance metrics.",
            )
            .license_type(gtk::License::Gpl30)
            .copyright("© 2026–2027 Yash Gaurkar")
            .developers(vec!["Yash Gaurkar"])
            .designers(vec!["Yash Gaurkar"])
            // Translators: Replace "translator-credits" with your name/username, and optionally an email or URL.
            .translator_credits(&gettext("translator-credits"))
            .release_notes_version(VERSION)
            .release_notes(release_notes)
            .debug_info(debug_info)
            .debug_info_filename("pgwatch-debug-info.txt")
            .build();

        about.add_link("Source Code", "https://github.com/yashG0/pgwatch");
        about.add_link("Releases", "https://github.com/yashG0/pgwatch/releases");
        about.add_acknowledgement_section(
            Some("Built With"),
            &[
                "GTK 4",
                "Libadwaita",
                "GtkSourceView 5",
                "tokio-postgres",
                "sqlparser",
                "Tokio",
                "JetBrains Mono",
            ],
        );

        about.present(Some(&window));
    }
}
