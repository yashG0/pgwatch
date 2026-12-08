/* settings.rs
 *
 * Copyright 2026 Yash Gaurkar
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use gtk::{gdk, glib};
use pgwatch_core::{PgConnectionConfig, SslMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTheme {
    System,
    Light,
    Dark,
}

impl AppTheme {
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn to_index(self) -> u32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SavedConnection {
    pub config: PgConnectionConfig,
    pub remember_password: bool,
    pub password: Option<String>,
}

impl Default for SavedConnection {
    fn default() -> Self {
        Self {
            config: PgConnectionConfig::new(
                "Local Postgres",
                "127.0.0.1",
                5432,
                "postgres",
                "postgres",
            ),
            remember_password: true,
            password: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppSettings {
    pub theme: AppTheme,
    pub editor_font_size: u32,
    pub saved_connection: SavedConnection,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: AppTheme::System,
            editor_font_size: 14,
            saved_connection: SavedConnection::default(),
        }
    }
}

thread_local! {
    static FONT_CSS_PROVIDER: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
}

fn config_path() -> PathBuf {
    glib::user_config_dir().join("pgwatch").join("settings.ini")
}

fn escape_val(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unescape_val(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn load_settings() -> AppSettings {
    let mut settings = AppSettings::default();
    let Ok(content) = std::fs::read_to_string(config_path()) else {
        return settings;
    };

    let mut conn_name = settings.saved_connection.config.name.clone();
    let mut conn_host = settings.saved_connection.config.host.clone();
    let mut conn_port = settings.saved_connection.config.port;
    let mut conn_db = settings.saved_connection.config.dbname.clone();
    let mut conn_user = settings.saved_connection.config.user.clone();
    let mut conn_ssl = settings.saved_connection.config.ssl_mode;
    let mut conn_ro = settings.saved_connection.config.read_only;
    let mut remember_pw = settings.saved_connection.remember_password;
    let mut saved_pw: Option<String> = None;

    for line in content.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let val = unescape_val(v);
        match k.trim() {
            "theme" => settings.theme = AppTheme::from_str(&val),
            "editor_font_size" => {
                if let Ok(sz) = val.trim().parse::<u32>() {
                    settings.editor_font_size = sz.clamp(10, 26);
                }
            }
            "conn_name" if !val.trim().is_empty() => conn_name = val,
            "conn_host" if !val.trim().is_empty() => conn_host = val,
            "conn_port" => {
                if let Ok(p) = val.trim().parse::<u16>() {
                    if p > 0 {
                        conn_port = p;
                    }
                }
            }
            "conn_db" if !val.trim().is_empty() => conn_db = val,
            "conn_user" if !val.trim().is_empty() => conn_user = val,
            "conn_ssl" => {
                conn_ssl = match val.trim().to_ascii_lowercase().as_str() {
                    "require" => SslMode::Require,
                    "disable" => SslMode::Disable,
                    _ => SslMode::Prefer,
                };
            }
            "conn_read_only" => conn_ro = val.trim() == "true" || val.trim() == "1",
            "remember_password" => remember_pw = val.trim() == "true" || val.trim() == "1",
            "conn_password" if !val.is_empty() => saved_pw = Some(val),
            _ => {}
        }
    }

    let mut cfg = PgConnectionConfig::new(&conn_name, &conn_host, conn_port, &conn_db, &conn_user);
    cfg.ssl_mode = conn_ssl;
    cfg.read_only = conn_ro;

    settings.saved_connection = SavedConnection {
        config: cfg,
        remember_password: remember_pw,
        password: if remember_pw { saved_pw } else { None },
    };

    settings
}

pub fn save_settings(settings: &AppSettings) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let ssl_str = match settings.saved_connection.config.ssl_mode {
        SslMode::Prefer => "prefer",
        SslMode::Require => "require",
        SslMode::Disable => "disable",
    };
    let pw_str = if settings.saved_connection.remember_password {
        settings.saved_connection.password.as_deref().unwrap_or("")
    } else {
        ""
    };

    let body = format!(
        "theme={}\neditor_font_size={}\nconn_name={}\nconn_host={}\nconn_port={}\nconn_db={}\nconn_user={}\nconn_ssl={}\nconn_read_only={}\nremember_password={}\nconn_password={}\n",
        settings.theme.as_str(),
        settings.editor_font_size.clamp(10, 26),
        escape_val(&settings.saved_connection.config.name),
        escape_val(&settings.saved_connection.config.host),
        settings.saved_connection.config.port,
        escape_val(&settings.saved_connection.config.dbname),
        escape_val(&settings.saved_connection.config.user),
        ssl_str,
        settings.saved_connection.config.read_only,
        settings.saved_connection.remember_password,
        escape_val(pw_str),
    );

    if std::fs::write(&path, body.as_bytes()).is_ok() {
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
}

pub fn persist_connection(cfg: &PgConnectionConfig, remember_password: bool, password: Option<&str>) {
    let mut current = load_settings();
    current.saved_connection = SavedConnection {
        config: cfg.clone(),
        remember_password,
        password: if remember_password {
            password.map(|s| s.to_string())
        } else {
            None
        },
    };
    save_settings(&current);
}

pub fn apply_theme(theme: AppTheme) {
    let scheme = match theme {
        AppTheme::System => adw::ColorScheme::Default,
        AppTheme::Light => adw::ColorScheme::ForceLight,
        AppTheme::Dark => adw::ColorScheme::ForceDark,
    };
    adw::StyleManager::default().set_color_scheme(scheme);
}

pub fn apply_editor_font_size(size_px: u32) {
    let size = size_px.clamp(10, 26);
    let css = format!(
        "textview.pg-editor-view, textview.pg-editor-view text {{ font-size: {size}px; }}"
    );

    FONT_CSS_PROVIDER.with(|slot| {
        let mut guard = slot.borrow_mut();
        let provider = guard.get_or_insert_with(|| {
            let p = gtk::CssProvider::new();
            if let Some(display) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(
                    &display,
                    &p,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                );
            }
            p
        });
        provider.load_from_string(&css);
    });
}

pub fn apply_all(settings: &AppSettings) {
    apply_theme(settings.theme);
    apply_editor_font_size(settings.editor_font_size);
}
