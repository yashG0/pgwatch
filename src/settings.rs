/* settings.rs
 *
 * Copyright 2026 Yash Gaurkar
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk::{gdk, glib};
use pgwatch_core::{PgConnectionConfig, SslMode};

pub const DEFAULT_RESULT_ROW_LIMIT: u32 = 10_000;
pub const MIN_RESULT_ROW_LIMIT: u32 = 100;
pub const MAX_RESULT_ROW_LIMIT: u32 = 10_000;
pub const DEFAULT_EDITOR_FONT_SIZE: u32 = 14;
pub const DEFAULT_EDITOR_LINE_HEIGHT: f64 = 1.2;
pub const MIN_EDITOR_LINE_HEIGHT: f64 = 1.0;
pub const MAX_EDITOR_LINE_HEIGHT: f64 = 2.0;
pub const DEFAULT_MONITOR_REFRESH_SECONDS: u32 = 3;
pub const MIN_MONITOR_REFRESH_SECONDS: u32 = 3;
pub const MAX_MONITOR_REFRESH_SECONDS: u32 = 60;
pub const DEFAULT_SIDEBAR_WIDTH: i32 = 270;
pub const MIN_SIDEBAR_WIDTH: i32 = 220;
pub const MAX_SIDEBAR_WIDTH: i32 = 440;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorFontFamily {
    SystemMonospace,
    JetBrainsMono,
    DejaVuSansMono,
    LiberationMono,
}

impl EditorFontFamily {
    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::JetBrainsMono,
            2 => Self::DejaVuSansMono,
            3 => Self::LiberationMono,
            _ => Self::SystemMonospace,
        }
    }

    pub fn to_index(self) -> u32 {
        match self {
            Self::SystemMonospace => 0,
            Self::JetBrainsMono => 1,
            Self::DejaVuSansMono => 2,
            Self::LiberationMono => 3,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::SystemMonospace => "system",
            Self::JetBrainsMono => "jetbrains-mono",
            Self::DejaVuSansMono => "dejavu-sans-mono",
            Self::LiberationMono => "liberation-mono",
        }
    }

    fn from_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "jetbrains-mono" => Self::JetBrainsMono,
            "dejavu-sans-mono" => Self::DejaVuSansMono,
            "liberation-mono" => Self::LiberationMono,
            _ => Self::SystemMonospace,
        }
    }

    fn css_family(self) -> &'static str {
        match self {
            Self::SystemMonospace => "monospace",
            Self::JetBrainsMono => "\"JetBrains Mono\", monospace",
            Self::DejaVuSansMono => "\"DejaVu Sans Mono\", monospace",
            Self::LiberationMono => "\"Liberation Mono\", monospace",
        }
    }
}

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
    pub legacy_password: Option<String>,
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
            legacy_password: None,
        }
    }
}

pub const MAX_SAVED_PROFILES: usize = 20;

#[derive(Debug, Clone)]
pub struct AppSettings {
    pub theme: AppTheme,
    pub editor_font_family: EditorFontFamily,
    pub editor_font_size: u32,
    pub editor_line_height: f64,
    pub editor_line_numbers: bool,
    pub editor_word_wrap: bool,
    pub result_row_limit: u32,
    pub monitor_refresh_seconds: u32,
    pub sidebar_open: bool,
    pub sidebar_width: i32,
    pub saved_connection: SavedConnection,
    pub saved_profiles: Vec<PgConnectionConfig>,
}

impl Default for AppSettings {
    fn default() -> Self {
        let saved_connection = SavedConnection::default();
        Self {
            theme: AppTheme::System,
            editor_font_family: EditorFontFamily::SystemMonospace,
            editor_font_size: DEFAULT_EDITOR_FONT_SIZE,
            editor_line_height: DEFAULT_EDITOR_LINE_HEIGHT,
            editor_line_numbers: true,
            editor_word_wrap: false,
            result_row_limit: DEFAULT_RESULT_ROW_LIMIT,
            monitor_refresh_seconds: DEFAULT_MONITOR_REFRESH_SECONDS,
            sidebar_open: true,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            saved_connection,
            saved_profiles: Vec::new(),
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
    let Ok(content) = std::fs::read_to_string(config_path()) else {
        return AppSettings::default();
    };
    parse_settings(&content)
}

fn parse_settings(content: &str) -> AppSettings {
    let mut settings = AppSettings::default();
    let mut conn_name = settings.saved_connection.config.name.clone();
    let mut conn_host = settings.saved_connection.config.host.clone();
    let mut conn_port = settings.saved_connection.config.port;
    let mut conn_db = settings.saved_connection.config.dbname.clone();
    let mut conn_user = settings.saved_connection.config.user.clone();
    let mut conn_ssl = settings.saved_connection.config.ssl_mode;
    let mut conn_ro = settings.saved_connection.config.read_only;
    let mut remember_pw = settings.saved_connection.remember_password;
    let mut legacy_password: Option<String> = None;
    let mut profiles: std::collections::BTreeMap<usize, PgConnectionConfig> =
        std::collections::BTreeMap::new();

    for line in content.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let val = unescape_val(v);
        match k.trim() {
            "theme" => settings.theme = AppTheme::from_str(&val),
            "editor_font_family" => settings.editor_font_family = EditorFontFamily::from_str(&val),
            "editor_font_size" => {
                if let Ok(sz) = val.trim().parse::<u32>() {
                    settings.editor_font_size = sz.clamp(10, 26);
                }
            }
            "editor_line_height" => {
                if let Ok(lh) = val.trim().parse::<f64>() {
                    if lh.is_finite() {
                        settings.editor_line_height =
                            (lh.clamp(MIN_EDITOR_LINE_HEIGHT, MAX_EDITOR_LINE_HEIGHT) * 10.0)
                                .round()
                                / 10.0;
                    }
                }
            }
            "editor_line_numbers" => {
                settings.editor_line_numbers = val.trim() == "true" || val.trim() == "1";
            }
            "editor_word_wrap" => {
                settings.editor_word_wrap = val.trim() == "true" || val.trim() == "1";
            }
            "sidebar_open" => {
                settings.sidebar_open = val.trim() == "true" || val.trim() == "1";
            }
            "sidebar_width" => {
                if let Ok(width) = val.trim().parse::<i32>() {
                    settings.sidebar_width = width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
                }
            }
            "result_row_limit" => {
                if let Ok(limit) = val.trim().parse::<u32>() {
                    settings.result_row_limit =
                        limit.clamp(MIN_RESULT_ROW_LIMIT, MAX_RESULT_ROW_LIMIT);
                }
            }
            "monitor_refresh_seconds" => {
                if let Ok(seconds) = val.trim().parse::<u32>() {
                    settings.monitor_refresh_seconds =
                        seconds.clamp(MIN_MONITOR_REFRESH_SECONDS, MAX_MONITOR_REFRESH_SECONDS);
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
            "conn_password" if !val.is_empty() => legacy_password = Some(val),
            key if key.starts_with("profile_") => {
                if let Some(rest) = key.strip_prefix("profile_") {
                    if let Some((idx_str, field)) = rest.split_once('_') {
                        if let Ok(idx) = idx_str.parse::<usize>() {
                            if idx < MAX_SAVED_PROFILES {
                                let entry = profiles.entry(idx).or_insert_with(|| {
                                    PgConnectionConfig::new(
                                        "",
                                        "127.0.0.1",
                                        5432,
                                        "postgres",
                                        "postgres",
                                    )
                                });
                                match field {
                                    "name" => entry.name = val,
                                    "host" if !val.trim().is_empty() => entry.host = val,
                                    "port" => {
                                        if let Ok(p) = val.trim().parse::<u16>() {
                                            if p > 0 {
                                                entry.port = p;
                                            }
                                        }
                                    }
                                    "db" if !val.trim().is_empty() => entry.dbname = val,
                                    "user" if !val.trim().is_empty() => entry.user = val,
                                    "ssl" => {
                                        entry.ssl_mode =
                                            match val.trim().to_ascii_lowercase().as_str() {
                                                "require" => SslMode::Require,
                                                "disable" => SslMode::Disable,
                                                _ => SslMode::Prefer,
                                            };
                                    }
                                    "read_only" => {
                                        entry.read_only = val.trim() == "true" || val.trim() == "1";
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut cfg = PgConnectionConfig::new(&conn_name, &conn_host, conn_port, &conn_db, &conn_user);
    cfg.ssl_mode = conn_ssl;
    cfg.read_only = conn_ro;

    settings.saved_connection = SavedConnection {
        config: cfg,
        remember_password: remember_pw,
        legacy_password: legacy_password.filter(|_| remember_pw),
    };
    settings.saved_profiles = profiles
        .into_values()
        .filter(|p| !p.name.trim().is_empty() && !p.host.trim().is_empty())
        .collect();

    settings
}

fn settings_body(settings: &AppSettings, legacy_password: Option<&str>) -> String {
    let ssl_str = match settings.saved_connection.config.ssl_mode {
        SslMode::Prefer => "prefer",
        SslMode::Require => "require",
        SslMode::Disable => "disable",
    };
    let pw_str = legacy_password.unwrap_or("");

    let mut out = format!(
        "theme={}\neditor_font_family={}\neditor_font_size={}\neditor_line_height={:.1}\neditor_line_numbers={}\neditor_word_wrap={}\nsidebar_open={}\nsidebar_width={}\nresult_row_limit={}\nmonitor_refresh_seconds={}\nconn_name={}\nconn_host={}\nconn_port={}\nconn_db={}\nconn_user={}\nconn_ssl={}\nconn_read_only={}\nremember_password={}\nconn_password={}\n",
        settings.theme.as_str(),
        settings.editor_font_family.as_str(),
        settings.editor_font_size.clamp(10, 26),
        settings
            .editor_line_height
            .clamp(MIN_EDITOR_LINE_HEIGHT, MAX_EDITOR_LINE_HEIGHT),
        settings.editor_line_numbers,
        settings.editor_word_wrap,
        settings.sidebar_open,
        settings
            .sidebar_width
            .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH),
        settings
            .result_row_limit
            .clamp(MIN_RESULT_ROW_LIMIT, MAX_RESULT_ROW_LIMIT),
        settings.monitor_refresh_seconds.clamp(
            MIN_MONITOR_REFRESH_SECONDS,
            MAX_MONITOR_REFRESH_SECONDS
        ),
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
    for (idx, profile) in settings
        .saved_profiles
        .iter()
        .take(MAX_SAVED_PROFILES)
        .enumerate()
    {
        let p_ssl = match profile.ssl_mode {
            SslMode::Prefer => "prefer",
            SslMode::Require => "require",
            SslMode::Disable => "disable",
        };
        out.push_str(&format!(
            "profile_{idx}_name={}\nprofile_{idx}_host={}\nprofile_{idx}_port={}\nprofile_{idx}_db={}\nprofile_{idx}_user={}\nprofile_{idx}_ssl={p_ssl}\nprofile_{idx}_read_only={}\n",
            escape_val(&profile.name),
            escape_val(&profile.host),
            profile.port,
            escape_val(&profile.dbname),
            escape_val(&profile.user),
            profile.read_only,
        ));
    }
    out
}

fn legacy_password_on_disk() -> Result<Option<String>, String> {
    let content = match fs::read_to_string(config_path()) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("Unable to read PgWatch settings: {err}")),
    };

    let mut remember_password = false;
    let mut password = None;
    for line in content.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "remember_password" => {
                remember_password = value.trim() == "true" || value.trim() == "1"
            }
            "conn_password" if !value.is_empty() => password = Some(unescape_val(value)),
            _ => {}
        }
    }

    Ok(password.filter(|_| remember_password))
}

fn write_settings(settings: &AppSettings, legacy_password: Option<&str>) -> Result<(), String> {
    let path = config_path();
    let parent = path
        .parent()
        .ok_or_else(|| "Unable to determine PgWatch settings directory.".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("Unable to create PgWatch settings directory: {err}"))?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| format!("Unable to prepare PgWatch settings file: {err}"))?
        .as_nanos();
    let temp_path = parent.join(format!(".settings-{}-{nonce}.tmp", std::process::id()));
    let body = settings_body(settings, legacy_password);

    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp_path)
            .map_err(|err| format!("Unable to create PgWatch settings file: {err}"))?;
        file.write_all(body.as_bytes())
            .map_err(|err| format!("Unable to write PgWatch settings: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("Unable to flush PgWatch settings: {err}"))?;
        fs::rename(&temp_path, &path)
            .map_err(|err| format!("Unable to replace PgWatch settings: {err}"))?;
        Ok(())
    })();

    if let Err(err) = result {
        return match fs::remove_file(&temp_path) {
            Ok(()) => Err(err),
            Err(cleanup_err) if cleanup_err.kind() == std::io::ErrorKind::NotFound => Err(err),
            Err(cleanup_err) => Err(format!(
                "{err}; unable to remove temporary settings file {}: {cleanup_err}",
                temp_path.display()
            )),
        };
    }

    Ok(())
}

pub fn save_settings(settings: &AppSettings) -> Result<(), String> {
    let legacy_password = if settings.saved_connection.remember_password {
        legacy_password_on_disk()?
    } else {
        None
    };
    write_settings(settings, legacy_password.as_deref())
}

pub fn all_profiles(settings: &AppSettings) -> Vec<PgConnectionConfig> {
    let mut profiles = Vec::new();
    profiles.push(settings.saved_connection.config.clone());
    for p in &settings.saved_profiles {
        let dup = profiles.iter().any(|existing| {
            existing.name == p.name
                && existing.host == p.host
                && existing.port == p.port
                && existing.dbname == p.dbname
                && existing.user == p.user
        });
        if !dup {
            profiles.push(p.clone());
        }
    }
    profiles
}

pub fn persist_connection(cfg: &PgConnectionConfig, remember_password: bool) -> Result<(), String> {
    legacy_password_on_disk()?;
    let mut current = load_settings();
    current.saved_connection = SavedConnection {
        config: cfg.clone(),
        remember_password,
        legacy_password: None,
    };
    if let Some(existing) = current
        .saved_profiles
        .iter_mut()
        .find(|p| p.name.eq_ignore_ascii_case(&cfg.name))
    {
        *existing = cfg.clone();
    } else {
        current.saved_profiles.insert(0, cfg.clone());
        current.saved_profiles.truncate(MAX_SAVED_PROFILES);
    }
    write_settings(&current, None)
}

pub fn forget_saved_password() -> Result<(), String> {
    legacy_password_on_disk()?;
    let mut current = load_settings();
    current.saved_connection.remember_password = false;
    current.saved_connection.legacy_password = None;
    write_settings(&current, None)
}

pub fn apply_theme(theme: AppTheme) {
    let scheme = match theme {
        AppTheme::System => adw::ColorScheme::Default,
        AppTheme::Light => adw::ColorScheme::ForceLight,
        AppTheme::Dark => adw::ColorScheme::ForceDark,
    };
    adw::StyleManager::default().set_color_scheme(scheme);
}

pub fn editor_line_padding(font_size_px: u32, line_height: f64) -> (i32, i32) {
    let size = font_size_px.clamp(10, 26) as f64;
    let mult = line_height.clamp(MIN_EDITOR_LINE_HEIGHT, MAX_EDITOR_LINE_HEIGHT);
    let extra = (size * (mult - 1.0)).round().max(0.0) as i32;
    let above = extra / 2;
    let below = extra - above;
    (above, below)
}

pub fn apply_editor_font(family: EditorFontFamily, size_px: u32, line_height: f64) {
    let size = size_px.clamp(10, 26);
    let lh = line_height.clamp(MIN_EDITOR_LINE_HEIGHT, MAX_EDITOR_LINE_HEIGHT);
    let css = format!(
        "textview.pg-editor-view, textview.pg-editor-view text, list.pg-comp-list > row, .pg-comp-badge {{ font-family: {}; }} textview.pg-editor-view, textview.pg-editor-view text {{ font-size: {size}px; line-height: {lh:.1}; }}",
        family.css_family()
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
    apply_editor_font(
        settings.editor_font_family,
        settings.editor_font_size,
        settings.editor_line_height,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_settings_writes_never_include_a_password() {
        let settings = AppSettings::default();
        let body = settings_body(&settings, None);

        assert!(body.contains("conn_password=\n"));
        assert!(!body.contains("secret"));
    }

    #[test]
    fn legacy_password_is_only_written_for_migration() {
        let settings = AppSettings::default();
        let body = settings_body(&settings, Some("legacy-secret"));

        assert!(body.contains("conn_password=legacy-secret\n"));
    }

    #[test]
    fn preference_values_are_bounded_when_loading() {
        let settings = parse_settings("result_row_limit=1\nmonitor_refresh_seconds=500\n");

        assert_eq!(settings.result_row_limit, MIN_RESULT_ROW_LIMIT);
        assert_eq!(
            settings.monitor_refresh_seconds,
            MAX_MONITOR_REFRESH_SECONDS
        );
    }

    #[test]
    fn bounded_preferences_are_saved() {
        let mut settings = AppSettings::default();
        settings.result_row_limit = 5_000;
        settings.monitor_refresh_seconds = 15;
        let body = settings_body(&settings, None);

        assert!(body.contains("result_row_limit=5000\n"));
        assert!(body.contains("monitor_refresh_seconds=15\n"));
    }

    #[test]
    fn editor_line_height_is_bounded_and_scales_padding() {
        let low = parse_settings("editor_line_height=0.5\n");
        assert_eq!(low.editor_line_height, MIN_EDITOR_LINE_HEIGHT);
        assert_eq!(editor_line_padding(14, low.editor_line_height), (0, 0));

        let high = parse_settings("editor_line_height=3.5\n");
        assert_eq!(high.editor_line_height, MAX_EDITOR_LINE_HEIGHT);
        assert_eq!(editor_line_padding(14, high.editor_line_height), (7, 7));

        let dg = parse_settings("editor_line_height=1.2\n");
        assert_eq!(dg.editor_line_height, 1.2);
        assert_eq!(editor_line_padding(15, 1.2), (1, 2));
    }

    #[test]
    fn sidebar_state_and_width_are_persisted_and_bounded() {
        let low = parse_settings("sidebar_open=false\nsidebar_width=80\n");
        assert!(!low.sidebar_open);
        assert_eq!(low.sidebar_width, MIN_SIDEBAR_WIDTH);

        let high = parse_settings("sidebar_open=true\nsidebar_width=900\n");
        assert!(high.sidebar_open);
        assert_eq!(high.sidebar_width, MAX_SIDEBAR_WIDTH);

        let body = settings_body(&low, None);
        assert!(body.contains("sidebar_open=false\n"));
        assert!(body.contains(&format!("sidebar_width={MIN_SIDEBAR_WIDTH}\n")));
    }
}
