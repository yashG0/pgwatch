/* main.rs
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

mod application;
mod config;
mod explain;
mod format;
mod results;
mod secrets;
mod sessions;
mod settings;
mod sql_editor;
mod styles;
mod window;

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use self::application::PgwatchApplication;
use self::window::PgwatchWindow;

use config::{GETTEXT_PACKAGE, LOCALEDIR, PKGDATADIR};
use gettextrs::{bind_textdomain_codeset, bindtextdomain, textdomain};
use gtk::prelude::*;
use gtk::{gio, glib};

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcConfigAppFontAddFile(config: *mut std::ffi::c_void, file: *const std::ffi::c_char) -> i32;
}

fn install_bundled_fonts() {
    let Ok(bytes) = gio::resources_lookup_data(
        "/me/yashgaurkar/PgWatch/fonts/JetBrainsMono-Regular.ttf",
        gio::ResourceLookupFlags::NONE,
    ) else {
        eprintln!("PgWatch: JetBrainsMono-Regular.ttf not found in GResources");
        return;
    };

    let mut font_dir = glib::user_data_dir();
    font_dir.push("fonts");
    if std::fs::create_dir_all(&font_dir).is_err() {
        return;
    }

    let font_path = font_dir.join("JetBrainsMono-Regular.ttf");
    if !font_path.exists() {
        if let Err(err) = std::fs::write(&font_path, &bytes) {
            eprintln!("PgWatch: failed to write JetBrainsMono-Regular.ttf: {err}");
            return;
        }
    }

    if let Ok(c_path) = CString::new(font_path.as_os_str().as_bytes()) {
        unsafe {
            FcConfigAppFontAddFile(std::ptr::null_mut(), c_path.as_ptr());
        }
    }
}

fn resolve_gresource_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local_res = dir.join("pgwatch.gresource");
            if local_res.exists() {
                return local_res;
            }
        }
    }
    PathBuf::from(format!("{PKGDATADIR}/pgwatch.gresource"))
}

fn main() -> glib::ExitCode {
    // Set up gettext translations
    bindtextdomain(GETTEXT_PACKAGE, LOCALEDIR).expect("Unable to bind the text domain");
    bind_textdomain_codeset(GETTEXT_PACKAGE, "UTF-8")
        .expect("Unable to set the text domain encoding");
    textdomain(GETTEXT_PACKAGE).expect("Unable to switch to the text domain");

    // Load and register compiled GResources (local build dir first, then PKGDATADIR)
    let resource_path = resolve_gresource_path();
    let resources = gio::Resource::load(&resource_path).unwrap_or_else(|e| {
        panic!(
            "Could not load resources from {}: {e}",
            resource_path.display()
        )
    });
    gio::resources_register(&resources);

    // Register bundled JetBrains Mono font before UI creation
    install_bundled_fonts();

    // Create and run the AdwApplication
    let app = PgwatchApplication::new("me.yashgaurkar.PgWatch", &gio::ApplicationFlags::empty());
    app.run()
}
