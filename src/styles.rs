/* styles.rs
 *
 * Application CSS and theme helpers for PgWatch.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::sync::Once;

use gtk::gdk;

static CSS_INSTALLED: Once = Once::new();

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
.pg-pill-neutral {
    background-color: alpha(@view_fg_color, 0.08);
    color: alpha(@view_fg_color, 0.72);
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
.pg-sidebar-active {
    background-color: color-mix(in srgb, @accent_bg_color 10%, transparent);
    box-shadow: inset 2px 0 0 @accent_color;
    border-radius: 6px;
}
.pg-sidebar-dim-pill {
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 0.72em;
    font-weight: 700;
    background-color: alpha(currentColor, 0.08);
    color: alpha(currentColor, 0.65);
}
.pg-workspace-pane {
    border: none;
    box-shadow: none;
    background: none;
}
.pg-metric-card {
    background-color: alpha(@view_fg_color, 0.045);
    border: 1px solid alpha(@borders, 0.55);
    border-radius: 12px;
}
.pg-metric-title {
    font-size: 0.86em;
    font-weight: 500;
}
.pg-metric-value {
    font-variant-numeric: tabular-nums;
    font-weight: 700;
}
.pg-scan-progress trough {
    min-height: 8px;
    border-radius: 999px;
    background-color: alpha(@view_fg_color, 0.12);
}
.pg-scan-progress progress {
    min-height: 8px;
    border-radius: 999px;
}
textview.pg-editor-view,
textview.pg-editor-view text {
    font-family: monospace;
    font-size: 14px;
    line-height: 1.5;
}
.pg-result-surface {
    background-color: @view_bg_color;
}
.pg-result-toolbar {
    padding: 8px 14px;
    background-color: alpha(@view_fg_color, 0.03);
    border-bottom: 1px solid @borders;
}
.pg-grid-header {
    padding: 10px 16px;
    font-weight: 700;
    font-family: "JetBrains Mono", monospace;
    background-color: alpha(@view_fg_color, 0.05);
    border-bottom: 1px solid @borders;
}
.pg-grid-cell {
    padding: 8px 16px;
    font-family: "JetBrains Mono", monospace;
    border-bottom: 1px solid alpha(@view_fg_color, 0.06);
}
.pg-result-cell {
    padding: 6px 12px;
    font-family: "JetBrains Mono", monospace;
}
columnview.pg-result-view.monospace,
columnview.pg-result-view.monospace header button,
columnview.pg-result-view.monospace label,
.pg-result-value,
textview.pg-result-value,
textview.pg-result-value text,
.pg-plan-node .monospace {
    font-family: "JetBrains Mono", monospace;
}
.pg-session-cell {
    padding: 8px 10px;
}
columnview.pg-result-view row:nth-child(even) {
    background-color: alpha(@view_fg_color, 0.03);
}
columnview.pg-result-view row:hover,
columnview row:hover {
    background-color: color-mix(in srgb, @accent_bg_color 9%, transparent);
}
.pg-plan-node {
    background-color: alpha(@view_fg_color, 0.04);
    border: 1px solid alpha(@borders, 0.65);
    border-radius: 10px;
    padding: 8px 12px;
}
.pg-history-status {
    min-width: 78px;
}
.pg-history-count {
    min-width: 44px;
    font-family: "JetBrains Mono", monospace;
}
.pg-history-row row.header {
    min-height: 54px;
}
.pg-plan-progress trough {
    min-height: 6px;
    border-radius: 999px;
}
.pg-plan-progress progress {
    min-height: 6px;
    border-radius: 999px;
}
columnview.pg-result-view row:selected,
columnview row:selected {
    background-color: color-mix(in srgb, @accent_bg_color 24%, transparent);
}
.pg-grid-rownum {
    color: alpha(currentColor, 0.45);
    min-width: 38px;
}
.pg-null-badge {
    opacity: 0.55;
    font-style: italic;
}
.pg-null-pill {
    padding: 1px 7px;
    margin: 4px 10px;
    border-radius: 999px;
    font-size: 0.78em;
    font-style: italic;
    font-weight: 500;
    background-color: alpha(@view_fg_color, 0.08);
    color: alpha(@view_fg_color, 0.58);
}
.pg-cell-inspector {
    background-color: @view_bg_color;
    border-left: 1px solid @borders;
}
.pg-scratchpad-tabbar {
    background: transparent;
    border-bottom: 1px solid alpha(@borders, 0.6);
}
.pg-metric-card-interactive {
    transition: background-color 140ms ease, border-color 140ms ease;
}
.pg-metric-card-interactive:hover {
    background-color: color-mix(in srgb, @accent_bg_color 9%, transparent);
    border-color: color-mix(in srgb, @accent_color 45%, transparent);
}
button.pg-session-action-btn {
    min-width: 26px;
    min-height: 26px;
    padding: 2px;
    border-radius: 6px;
}
.pg-bool-badge {
    color: @accent_color;
    font-weight: 600;
}

/* ==========================================
 * IDE Shell: Compact Header, Rail & Sidebar
 * ========================================== */
.pg-ide-header {
    background-color: @headerbar_bg_color;
    border-bottom: 1px solid alpha(@borders, 0.7);
    box-shadow: none;
    min-height: 40px;
}
.pg-header-brand {
    font-size: 0.88em;
    font-weight: 600;
    color: alpha(@headerbar_fg_color, 0.8);
}
.pg-tab-bar {
    padding: 2px;
}
button.pg-tab-btn {
    padding: 4px 12px;
    min-height: 28px;
    border-radius: 6px;
    font-size: 0.88em;
    font-weight: 500;
    color: alpha(@headerbar_fg_color, 0.65);
    transition: background-color 140ms ease, color 140ms ease;
}
button.pg-tab-btn:hover {
    background-color: alpha(@headerbar_fg_color, 0.06);
    color: @headerbar_fg_color;
}
button.pg-tab-btn:checked {
    background-color: alpha(@headerbar_fg_color, 0.09);
    color: @headerbar_fg_color;
    font-weight: 600;
    box-shadow: inset 0 -2px 0 @accent_color;
}
button.pg-conn-btn {
    padding: 3px 10px;
    min-height: 28px;
    border-radius: 6px;
    font-size: 0.86em;
}
.pg-ide-rail {
    background-color: color-mix(in srgb, @sidebar_bg_color 88%, black 12%);
    border-right: 1px solid alpha(@borders, 0.65);
    padding: 6px 4px;
}
button.pg-rail-btn {
    min-width: 34px;
    min-height: 34px;
    padding: 0;
    border-radius: 7px;
    color: alpha(@window_fg_color, 0.58);
    transition: background-color 140ms ease, color 140ms ease;
}
button.pg-rail-btn:hover {
    background-color: alpha(@window_fg_color, 0.07);
    color: @window_fg_color;
}
button.pg-rail-btn:checked {
    background-color: alpha(@window_fg_color, 0.09);
    color: @window_fg_color;
    box-shadow: inset 2px 0 0 @accent_color;
}
.pg-ide-sidebar {
    background-color: @sidebar_bg_color;
    border-right: 1px solid alpha(@borders, 0.65);
}
.pg-sidebar-heading {
    font-size: 0.72em;
    font-weight: 700;
    letter-spacing: 0.08em;
    color: alpha(@sidebar_fg_color, 0.55);
}
paned.pg-workspace-paned > separator {
    background-color: alpha(@borders, 0.55);
    min-width: 1px;
    margin: 0;
    transition: background-color 140ms ease;
}
paned.pg-workspace-paned > separator:hover {
    background-color: @accent_color;
}
.pg-sql-toolbar {
    padding: 2px 0;
}
button.pg-run-btn {
    padding: 3px 12px;
    min-height: 28px;
}

/* Connection dialog status banner */
.pg-conn-banner {
    padding: 12px 14px;
    border-radius: 10px;
    border: 1px solid alpha(@borders, 0.7);
    background-color: alpha(@view_fg_color, 0.04);
    transition: background-color 150ms ease, border-color 150ms ease;
}
.pg-conn-banner-testing {
    background-color: color-mix(in srgb, @accent_bg_color 10%, transparent);
    border-color: color-mix(in srgb, @accent_color 35%, transparent);
}
.pg-conn-banner-success {
    background-color: color-mix(in srgb, @success_bg_color 12%, transparent);
    border-color: color-mix(in srgb, @success_color 40%, transparent);
}
.pg-conn-banner-warning {
    background-color: color-mix(in srgb, @warning_bg_color 12%, transparent);
    border-color: color-mix(in srgb, @warning_color 40%, transparent);
}
.pg-conn-banner-error {
    background-color: color-mix(in srgb, @error_bg_color 12%, transparent);
    border-color: color-mix(in srgb, @error_color 42%, transparent);
}
.pg-conn-detail-box {
    padding: 8px 10px;
    border-radius: 6px;
    background-color: alpha(@window_bg_color, 0.55);
    border: 1px solid alpha(@borders, 0.5);
    font-family: "JetBrains Mono", monospace;
    font-size: 0.85em;
}
"#;

pub(crate) fn install_css() {
    CSS_INSTALLED.call_once(|| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(PGWATCH_CSS);
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
}
