/* results.rs
 *
 * Query results ColumnView, live filter/sort, Row Inspector, and CSV/TSV/JSON export.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use pgwatch_core::{grid_to_json, pretty_json_if_valid, row_to_json, TextResultSet};
use sourceview5::prelude::BufferExt;

use crate::window::PgwatchWindow;

pub(crate) const MAX_GRID_RENDER_ROWS: usize = 200;

pub(crate) fn format_cell_display(cell: &Option<String>) -> (String, &'static str, bool) {
    match cell {
        None => ("NULL".to_string(), "pg-null-pill", true),
        Some(s) if s.is_empty() => ("\"\" (empty)".to_string(), "pg-null-badge", true),
        Some(s) if s == "true" || s == "false" || s == "t" || s == "f" => {
            (s.clone(), "pg-bool-badge", false)
        }
        Some(s) => (s.clone(), "", false),
    }
}

fn quick_toast(window: &PgwatchWindow, msg: &str) {
    window
        .imp()
        .toast_overlay
        .add_toast(adw::Toast::builder().title(msg).timeout(2).build());
}

fn looks_like_timestamp(val: &str) -> bool {
    let bytes = val.as_bytes();
    bytes.len() >= 19
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && (bytes[10] == b' ' || bytes[10] == b'T')
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[..4].iter().all(u8::is_ascii_digit)
}

fn classify_cell_kind(cell: &Option<String>) -> (&'static str, &'static str, Option<String>) {
    match cell {
        None => ("NULL", "pg-pill-neutral", None),
        Some(raw) if raw.is_empty() => ("Empty", "pg-pill-neutral", None),
        Some(raw) => {
            if let Some(pretty) = pretty_json_if_valid(raw) {
                ("JSON", "pg-pill-accent", Some(pretty))
            } else if raw == "true" || raw == "false" || raw == "t" || raw == "f" {
                ("Boolean", "pg-pill-accent", None)
            } else if looks_like_timestamp(raw) {
                ("Timestamp", "pg-pill-success", None)
            } else if raw.trim().parse::<f64>().is_ok() {
                ("Number", "pg-pill-neutral", None)
            } else {
                ("Text", "pg-pill-neutral", None)
            }
        }
    }
}

pub(crate) fn is_numeric_like(cell: &Option<String>) -> bool {
    let Some(s) = cell else {
        return false;
    };
    let t = s.trim();
    !t.is_empty() && t.parse::<f64>().is_ok()
}

pub(crate) fn is_numeric_column(grid_data: &TextResultSet, column: usize) -> bool {
    let mut has_value = false;
    let all_numeric = grid_data
        .rows
        .iter()
        .filter_map(|row| row.get(column).and_then(Option::as_deref))
        .filter(|value| !value.trim().is_empty())
        .all(|value| {
            has_value = true;
            value.trim().parse::<f64>().is_ok()
        });
    all_numeric && has_value
}

pub(crate) fn expandable_text_column(numeric_columns: &[bool]) -> Option<usize> {
    numeric_columns
        .last()
        .filter(|is_numeric| !**is_numeric)
        .map(|_| numeric_columns.len() - 1)
}

pub(crate) fn escape_csv_field(val: &str) -> String {
    if val.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}

pub(crate) fn grid_to_csv(grid_data: &TextResultSet) -> String {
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

pub(crate) fn grid_to_tsv(grid_data: &TextResultSet) -> String {
    grid_to_tsv_rows(grid_data, 0..grid_data.rows.len())
}

pub(crate) fn grid_to_tsv_rows(
    grid_data: &TextResultSet,
    row_indices: impl IntoIterator<Item = usize>,
) -> String {
    let mut out = String::new();
    if !grid_data.columns.is_empty() {
        out.push_str(&grid_data.columns.join("\t"));
        out.push('\n');
    }
    for row_idx in row_indices {
        let Some(row) = grid_data.rows.get(row_idx) else {
            continue;
        };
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

pub(crate) fn selected_rows_to_tsv(
    grid_data: &TextResultSet,
    selection: &gtk::MultiSelection,
) -> Option<(String, usize)> {
    let rows = (0..grid_data.rows.len())
        .filter(|index| selection.is_selected(*index as u32))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return None;
    }
    let count = rows.len();
    Some((grid_to_tsv_rows(grid_data, rows), count))
}

pub(crate) fn result_summary_text(grid_data: &TextResultSet) -> String {
    if grid_data.columns.is_empty() {
        return match grid_data.command_rows {
            Some(0) => "Statement completed • 0 rows reported".to_string(),
            Some(rows) => format!("Statement completed • {rows} rows affected"),
            None => "Statement completed".to_string(),
        };
    }
    if grid_data.truncated {
        match grid_data.command_rows {
            Some(total) => format!(
                "{} rows fetched of {total} • {} columns • Fetch limit reached",
                grid_data.rows.len(),
                grid_data.columns.len()
            ),
            None => format!(
                "{} rows fetched • {} columns • Fetch limit reached; more rows may exist",
                grid_data.rows.len(),
                grid_data.columns.len()
            ),
        }
    } else {
        format!(
            "{} rows • {} columns",
            grid_data.rows.len(),
            grid_data.columns.len()
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ExportFormat {
    Csv,
    Tsv,
    Json,
}

pub(crate) fn export_grid_to_file(
    window: &PgwatchWindow,
    grid_data: &TextResultSet,
    format: ExportFormat,
) {
    let (content, ext) = match format {
        ExportFormat::Csv => (grid_to_csv(grid_data), "csv"),
        ExportFormat::Tsv => (grid_to_tsv(grid_data), "tsv"),
        ExportFormat::Json => (grid_to_json(grid_data), "json"),
    };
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
                            quick_toast(
                                &win,
                                &format!("Exported {row_count} rows to {}", path.display()),
                            );
                        }
                        Err(err) => {
                            quick_toast(&win, &format!("Export failed: {err}"));
                        }
                    }
                }
            }

            Err(err) if err.matches(gtk::DialogError::Dismissed) => {}
            Err(err) => {
                quick_toast(&win, &format!("Save dialog error: {err}"));
            }
        }
    });
}

pub(crate) fn open_row_inspector_dialog(
    window: &PgwatchWindow,
    grid_data: Rc<TextResultSet>,
    initial_row_index: usize,
) {
    if grid_data.rows.is_empty() {
        return;
    }

    let total_rows = grid_data.rows.len();
    let current_index = Rc::new(Cell::new(initial_row_index.min(total_rows - 1)));

    let dialog = adw::Dialog::builder()
        .title(format!("Row {} of {total_rows}", current_index.get() + 1))
        .content_width(660)
        .content_height(window.height().saturating_sub(120).clamp(380, 700))
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();

    let nav_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    nav_box.add_css_class("linked");
    let prev_row_btn = gtk::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Previous Row")
        .build();
    let next_row_btn = gtk::Button::builder()
        .icon_name("go-next-symbolic")
        .tooltip_text("Next Row")
        .build();
    nav_box.append(&prev_row_btn);
    nav_box.append(&next_row_btn);
    header.pack_start(&nav_box);

    let copy_row_json_btn = gtk::Button::with_label("Copy Row as JSON");
    copy_row_json_btn.add_css_class("flat");
    header.pack_end(&copy_row_json_btn);
    toolbar_view.add_top_bar(&header);

    let list_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
    list_box.set_margin_top(16);
    list_box.set_margin_bottom(16);
    list_box.set_margin_start(16);
    list_box.set_margin_end(16);

    let render_row: Rc<dyn Fn()> = {
        let dialog = dialog.clone();
        let grid_data = Rc::clone(&grid_data);
        let current_index = Rc::clone(&current_index);
        let list_box = list_box.clone();
        let prev_row_btn = prev_row_btn.clone();
        let next_row_btn = next_row_btn.clone();
        let copy_row_json_btn = copy_row_json_btn.clone();
        Rc::new(move || {
            let row_idx = current_index.get();
            dialog.set_title(&format!("Row {} of {total_rows}", row_idx + 1));
            prev_row_btn.set_sensitive(row_idx > 0);
            next_row_btn.set_sensitive(row_idx + 1 < total_rows);
            copy_row_json_btn.set_label("Copy Row as JSON");

            while let Some(child) = list_box.first_child() {
                list_box.remove(&child);
            }

            let Some(row) = grid_data.rows.get(row_idx) else {
                return;
            };

            let is_dark = adw::StyleManager::default().is_dark();
            let json_lang = sourceview5::LanguageManager::default().language("json");
            let scheme_mgr = sourceview5::StyleSchemeManager::default();
            let scheme = scheme_mgr
                .scheme(if is_dark { "Adwaita-dark" } else { "Adwaita" })
                .or_else(|| scheme_mgr.scheme(if is_dark { "classic-dark" } else { "classic" }));

            for (col_idx, col_name) in grid_data.columns.iter().enumerate() {
                let cell = row.get(col_idx).cloned().unwrap_or(None);
                let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
                card.add_css_class("pg-plan-node");

                let card_inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
                card_inner.set_margin_top(10);
                card_inner.set_margin_bottom(10);
                card_inner.set_margin_start(12);
                card_inner.set_margin_end(12);

                let top_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let name_lbl = gtk::Label::new(Some(col_name));
                name_lbl.set_xalign(0.0);
                name_lbl.set_hexpand(true);
                name_lbl.add_css_class("heading");
                top_row.append(&name_lbl);

                match &cell {
                    None => {
                        let badge = gtk::Label::new(Some("NULL"));
                        badge.add_css_class("dim-label");
                        badge.add_css_class("pg-null-badge");
                        top_row.append(&badge);
                        card_inner.append(&top_row);
                    }
                    Some(raw_val) => {
                        let pretty_json = pretty_json_if_valid(raw_val);
                        let is_json = pretty_json.is_some();
                        if is_json {
                            let json_badge = gtk::Label::new(Some("JSON"));
                            json_badge.add_css_class("pg-pill");
                            json_badge.add_css_class("pg-pill-accent");
                            top_row.append(&json_badge);
                        }

                        let display_val = pretty_json.unwrap_or_else(|| raw_val.clone());
                        let copy_val = display_val.clone();
                        let copy_btn = gtk::Button::with_label("Copy");
                        copy_btn.add_css_class("flat");
                        copy_btn.connect_clicked(move |btn| {
                            if let Some(display) = gdk::Display::default() {
                                display.clipboard().set_text(&copy_val);
                            }
                            btn.set_label("Copied");
                        });
                        top_row.append(&copy_btn);
                        card_inner.append(&top_row);

                        if is_json || display_val.contains('\n') || display_val.chars().count() > 80
                        {
                            let buf = sourceview5::Buffer::new(None);
                            buf.set_highlight_syntax(is_json);
                            if is_json {
                                if let Some(ref lang) = json_lang {
                                    buf.set_language(Some(lang));
                                }
                            }
                            if let Some(ref s) = scheme {
                                buf.set_style_scheme(Some(s));
                            }
                            let text_buf: &gtk::TextBuffer = buf.upcast_ref();
                            text_buf.set_text(&display_val);

                            let sv = sourceview5::View::with_buffer(&buf);
                            sv.set_editable(false);
                            sv.set_monospace(true);
                            sv.set_wrap_mode(gtk::WrapMode::WordChar);
                            sv.add_css_class("pg-result-value");
                            let scroller = gtk::ScrolledWindow::builder()
                                .min_content_height(72)
                                .max_content_height(240)
                                .child(&sv)
                                .build();
                            card_inner.append(&scroller);
                        } else {
                            let val_lbl = gtk::Label::new(Some(&display_val));
                            val_lbl.set_xalign(0.0);
                            val_lbl.set_selectable(true);
                            val_lbl.set_wrap(true);
                            val_lbl.add_css_class("pg-result-value");
                            card_inner.append(&val_lbl);
                        }
                    }
                }

                card.append(&card_inner);
                list_box.append(&card);
            }
        })
    };

    render_row();

    {
        let current_index = Rc::clone(&current_index);
        let render = Rc::clone(&render_row);
        prev_row_btn.connect_clicked(move |_| {
            let idx = current_index.get();
            if idx > 0 {
                current_index.set(idx - 1);
                render();
            }
        });
    }

    {
        let current_index = Rc::clone(&current_index);
        let render = Rc::clone(&render_row);
        next_row_btn.connect_clicked(move |_| {
            let idx = current_index.get();
            if idx + 1 < total_rows {
                current_index.set(idx + 1);
                render();
            }
        });
    }

    {
        let grid_data = Rc::clone(&grid_data);
        let current_index = Rc::clone(&current_index);
        let win_weak = window.downgrade();
        copy_row_json_btn.connect_clicked(move |btn| {
            if let Some(row) = grid_data.rows.get(current_index.get()) {
                let row_json = row_to_json(&grid_data.columns, row);
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&row_json);
                }
                btn.set_label("Copied");
                if let Some(win) = win_weak.upgrade() {
                    quick_toast(&win, "Copied row as JSON");
                }
            }
        });
    }

    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));
    dialog.present(Some(window));
}

pub(crate) fn build_result_panel(window: &PgwatchWindow, grid_data: Rc<TextResultSet>) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.add_css_class("pg-result-surface");
    container.set_hexpand(true);
    container.set_vexpand(true);

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("pg-result-toolbar");

    let base_summary_text = result_summary_text(&grid_data);
    let summary = gtk::Label::new(Some(&base_summary_text));
    summary.set_hexpand(true);
    summary.set_xalign(0.0);
    if grid_data.truncated {
        summary.add_css_class("warning");
    } else {
        summary.add_css_class("dim-label");
    }

    let has_rows = !grid_data.rows.is_empty();
    let filter_entry = gtk::SearchEntry::builder()
        .placeholder_text("Filter rows…")
        .width_chars(18)
        .build();
    filter_entry.set_visible(has_rows);

    let copy_all_btn = gtk::Button::with_label("Copy All (TSV)");
    copy_all_btn.add_css_class("flat");
    copy_all_btn.set_halign(gtk::Align::Fill);
    let copy_all_data = Rc::clone(&grid_data);
    let win_weak_copy = window.downgrade();

    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for row_index in 0..grid_data.rows.len() {
        store.append(&glib::BoxedAnyObject::new(row_index));
    }

    let filter_query: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let filter = gtk::CustomFilter::new({
        let filter_data = Rc::clone(&grid_data);
        let filter_query = Rc::clone(&filter_query);
        move |obj| {
            let query = filter_query.borrow();
            if query.is_empty() {
                return true;
            }
            let Some(boxed) = obj.downcast_ref::<glib::BoxedAnyObject>() else {
                return false;
            };
            let row_idx = *boxed.borrow::<usize>();
            let Some(row) = filter_data.rows.get(row_idx) else {
                return false;
            };
            row.iter().any(|cell| match cell {
                None => "null".contains(query.as_str()),
                Some(val) => val.to_ascii_lowercase().contains(query.as_str()),
            })
        }
    });
    let filter_model = gtk::FilterListModel::new(Some(store), Some(filter.clone()));

    let column_view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
    column_view.set_hexpand(true);
    column_view.set_vexpand(true);
    column_view.set_show_column_separators(true);
    column_view.set_show_row_separators(true);
    column_view.add_css_class("data-table");
    column_view.add_css_class("monospace");
    column_view.add_css_class("pg-result-view");

    let sort_model = gtk::SortListModel::new(Some(filter_model.clone()), column_view.sorter());
    let selection_model = gtk::MultiSelection::new(Some(sort_model));
    column_view.set_model(Some(&selection_model));

    {
        let filter = filter.clone();
        let filter_query = Rc::clone(&filter_query);
        let filter_model = filter_model.clone();
        let summary = summary.clone();
        let base_summary = base_summary_text.clone();
        let total_rows = grid_data.rows.len();
        filter_entry.connect_search_changed(move |entry| {
            let q = entry.text().trim().to_ascii_lowercase();
            *filter_query.borrow_mut() = q.clone();
            filter.changed(gtk::FilterChange::Different);
            if q.is_empty() {
                summary.set_text(&base_summary);
            } else {
                summary.set_text(&format!(
                    "Showing {} of {} rows",
                    filter_model.n_items(),
                    total_rows
                ));
            }
        });
    }

    let inspect_row_btn = gtk::Button::builder()
        .icon_name("view-reveal-symbolic")
        .tooltip_text("Inspect selected row (or double-click any row)")
        .sensitive(false)
        .visible(has_rows)
        .build();
    inspect_row_btn.add_css_class("flat");

    let copy_menu_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    copy_menu_box.set_margin_top(6);
    copy_menu_box.set_margin_bottom(6);
    copy_menu_box.set_margin_start(6);
    copy_menu_box.set_margin_end(6);
    let copy_popover = gtk::Popover::new();
    copy_popover.set_child(Some(&copy_menu_box));

    let pop_copy_all = copy_popover.clone();
    copy_all_btn.connect_clicked(move |_| {
        pop_copy_all.popdown();
        let tsv = grid_to_tsv(&copy_all_data);
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(&tsv);
        }
        if let Some(win) = win_weak_copy.upgrade() {
            quick_toast(&win, "Copied result set as TSV");
        }
    });

    let copy_selected_btn = gtk::Button::with_label("Copy Selected (TSV)");
    copy_selected_btn.add_css_class("flat");
    copy_selected_btn.set_halign(gtk::Align::Fill);
    copy_selected_btn.set_sensitive(false);
    let copy_button = copy_selected_btn.clone();
    let inspect_button = inspect_row_btn.clone();
    selection_model.connect_selection_changed(move |selection, _, _| {
        let count = selection.selection().size();
        copy_button.set_sensitive(count > 0);
        inspect_button.set_sensitive(count > 0);
    });
    {
        let inspect_data = Rc::clone(&grid_data);
        let inspect_model = selection_model.clone();
        let win_weak_inspect = window.downgrade();
        inspect_row_btn.connect_clicked(move |_| {
            let sel = inspect_model.selection();
            if sel.is_empty() {
                return;
            }
            let pos = sel.nth(0);
            if let Some(item) = inspect_model
                .item(pos)
                .and_downcast::<glib::BoxedAnyObject>()
            {
                let row_index = *item.borrow::<usize>();
                if let Some(win) = win_weak_inspect.upgrade() {
                    open_row_inspector_dialog(&win, Rc::clone(&inspect_data), row_index);
                }
            }
        });
    }
    let selected_data = Rc::clone(&grid_data);
    let selected_model = selection_model.clone();
    let win_weak_selected = window.downgrade();
    let pop_copy_sel = copy_popover.clone();
    copy_selected_btn.connect_clicked(move |_| {
        pop_copy_sel.popdown();
        if let Some((tsv, count)) = selected_rows_to_tsv(&selected_data, &selected_model) {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&tsv);
            }
            if let Some(win) = win_weak_selected.upgrade() {
                quick_toast(&win, &format!("Copied {count} selected rows as TSV"));
            }
        } else if let Some(win) = win_weak_selected.upgrade() {
            quick_toast(&win, "Select one or more result rows first");
        }
    });
    copy_menu_box.append(&copy_all_btn);
    copy_menu_box.append(&copy_selected_btn);

    let copy_menu_btn = gtk::MenuButton::builder()
        .icon_name("edit-copy-symbolic")
        .popover(&copy_popover)
        .tooltip_text("Copy results as TSV")
        .visible(has_rows)
        .build();
    copy_menu_btn.add_css_class("flat");

    // Consolidated Export popover menu (CSV + TSV)
    let export_menu_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    export_menu_box.set_margin_top(6);
    export_menu_box.set_margin_bottom(6);
    export_menu_box.set_margin_start(6);
    export_menu_box.set_margin_end(6);

    let export_popover = gtk::Popover::new();
    export_popover.set_child(Some(&export_menu_box));

    let export_csv_btn = gtk::Button::with_label("Export as CSV (.csv)");
    export_csv_btn.add_css_class("flat");
    export_csv_btn.set_halign(gtk::Align::Fill);
    let grid_csv = Rc::clone(&grid_data);
    let win_weak_csv = window.downgrade();
    let pop_csv = export_popover.clone();
    export_csv_btn.connect_clicked(move |_| {
        pop_csv.popdown();
        if let Some(win) = win_weak_csv.upgrade() {
            export_grid_to_file(&win, &grid_csv, ExportFormat::Csv);
        }
    });

    let export_tsv_btn = gtk::Button::with_label("Export as TSV (.tsv)");
    export_tsv_btn.add_css_class("flat");
    export_tsv_btn.set_halign(gtk::Align::Fill);
    let grid_tsv = Rc::clone(&grid_data);
    let win_weak_tsv = window.downgrade();
    let pop_tsv = export_popover.clone();
    export_tsv_btn.connect_clicked(move |_| {
        pop_tsv.popdown();
        if let Some(win) = win_weak_tsv.upgrade() {
            export_grid_to_file(&win, &grid_tsv, ExportFormat::Tsv);
        }
    });

    let export_json_btn = gtk::Button::with_label("Export as JSON (.json)");
    export_json_btn.add_css_class("flat");
    export_json_btn.set_halign(gtk::Align::Fill);
    let grid_json = Rc::clone(&grid_data);
    let win_weak_json = window.downgrade();
    let pop_json = export_popover.clone();
    export_json_btn.connect_clicked(move |_| {
        pop_json.popdown();
        if let Some(win) = win_weak_json.upgrade() {
            export_grid_to_file(&win, &grid_json, ExportFormat::Json);
        }
    });

    export_menu_box.append(&export_csv_btn);
    export_menu_box.append(&export_tsv_btn);
    export_menu_box.append(&export_json_btn);

    let export_content = adw::ButtonContent::builder()
        .icon_name("document-save-symbolic")
        .label("Export")
        .build();
    let export_menu_btn = gtk::MenuButton::builder()
        .child(&export_content)
        .popover(&export_popover)
        .tooltip_text("Export query results to CSV, TSV, or JSON")
        .build();
    export_menu_btn.add_css_class("flat");
    export_menu_btn.set_visible(has_rows);

    bar.append(&summary);
    bar.append(&filter_entry);
    bar.append(&inspect_row_btn);
    bar.append(&copy_menu_btn);
    bar.append(&export_menu_btn);
    container.append(&bar);

    if grid_data.columns.is_empty() && grid_data.rows.is_empty() {
        let empty = gtk::Label::new(Some("Statement executed with no returned rows."));
        empty.set_vexpand(true);
        empty.set_hexpand(true);
        empty.add_css_class("dim-label");
        container.append(&empty);
        return container;
    }

    let row_number_factory = gtk::SignalListItemFactory::new();
    row_number_factory.connect_setup(|_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let label = gtk::Label::new(None);
        label.set_xalign(1.0);
        label.set_hexpand(true);
        label.add_css_class("pg-result-cell");
        label.add_css_class("pg-grid-rownum");
        list_item.set_child(Some(&label));
    });
    row_number_factory.connect_bind(|_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(label) = list_item.child().and_downcast::<gtk::Label>() else {
            return;
        };
        label.set_text(&(list_item.position() + 1).to_string());
    });
    let row_number_column = gtk::ColumnViewColumn::new(Some("#"), Some(row_number_factory));
    row_number_column.set_fixed_width(64);
    row_number_column.set_resizable(true);
    column_view.append_column(&row_number_column);

    let split_view = adw::OverlaySplitView::builder()
        .sidebar_position(gtk::PackType::End)
        .collapsed(true)
        .show_sidebar(false)
        .min_sidebar_width(280.0)
        .max_sidebar_width(460.0)
        .sidebar_width_fraction(0.36)
        .enable_hide_gesture(true)
        .enable_show_gesture(true)
        .hexpand(true)
        .vexpand(true)
        .build();

    let inspector_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    inspector_box.add_css_class("pg-cell-inspector");
    inspector_box.set_hexpand(true);
    inspector_box.set_vexpand(true);

    let inspector_header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    inspector_header.add_css_class("pg-result-toolbar");

    let inspector_col_label = gtk::Label::new(Some("Cell Inspector"));
    inspector_col_label.set_xalign(0.0);
    inspector_col_label.set_hexpand(true);
    inspector_col_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    inspector_col_label.add_css_class("heading");

    let inspector_kind_pill = gtk::Label::new(None);
    inspector_kind_pill.add_css_class("pg-pill");
    inspector_kind_pill.add_css_class("pg-pill-neutral");
    inspector_kind_pill.set_visible(false);

    let inspector_copy_btn = gtk::Button::with_label("Copy Value");
    inspector_copy_btn.add_css_class("flat");
    inspector_copy_btn.set_sensitive(false);

    let inspector_close_btn = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text("Close Cell Inspector (Esc)")
        .build();
    inspector_close_btn.add_css_class("flat");

    inspector_header.append(&inspector_col_label);
    inspector_header.append(&inspector_kind_pill);
    inspector_header.append(&inspector_copy_btn);
    inspector_header.append(&inspector_close_btn);
    inspector_box.append(&inspector_header);

    let inspector_meta_label = gtk::Label::new(None);
    inspector_meta_label.set_xalign(0.0);
    inspector_meta_label.set_margin_start(12);
    inspector_meta_label.set_margin_end(12);
    inspector_meta_label.set_margin_top(6);
    inspector_meta_label.add_css_class("caption");
    inspector_meta_label.add_css_class("dim-label");
    inspector_box.append(&inspector_meta_label);

    let inspector_body = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .margin_top(6)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .build();
    inspector_box.append(&inspector_body);

    let inspector_copy_value: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    {
        let sv_close = split_view.clone();
        inspector_close_btn.connect_clicked(move |_| {
            sv_close.set_show_sidebar(false);
        });
    }
    {
        let copy_slot = Rc::clone(&inspector_copy_value);
        let win_weak_cell_copy = window.downgrade();
        inspector_copy_btn.connect_clicked(move |btn| {
            let Some(val) = copy_slot.borrow().clone() else {
                return;
            };
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&val);
            }
            btn.set_label("Copied");
            if let Some(win) = win_weak_cell_copy.upgrade() {
                quick_toast(&win, "Copied cell value");
            }
        });
    }

    let open_cell_inspector: Rc<dyn Fn(usize, usize)> = {
        let data = Rc::clone(&grid_data);
        let sv = split_view.clone();
        let col_lbl = inspector_col_label.clone();
        let kind_pill = inspector_kind_pill.clone();
        let meta_lbl = inspector_meta_label.clone();
        let body = inspector_body.clone();
        let copy_btn = inspector_copy_btn.clone();
        let copy_slot = Rc::clone(&inspector_copy_value);
        Rc::new(move |row_idx: usize, col_idx: usize| {
            let Some(col_name) = data.columns.get(col_idx) else {
                return;
            };
            let cell = data
                .rows
                .get(row_idx)
                .and_then(|r| r.get(col_idx))
                .cloned()
                .unwrap_or(None);
            let (kind, kind_class, pretty_json) = classify_cell_kind(&cell);
            col_lbl.set_text(col_name);
            kind_pill.set_text(kind);
            kind_pill.set_visible(true);
            for cls in ["pg-pill-neutral", "pg-pill-accent", "pg-pill-success"] {
                kind_pill.remove_css_class(cls);
            }
            kind_pill.add_css_class(kind_class);
            copy_btn.set_label("Copy Value");

            match cell {
                None => {
                    *copy_slot.borrow_mut() = Some("NULL".to_string());
                    copy_btn.set_sensitive(true);
                    meta_lbl.set_text(&format!("Row {} · SQL NULL value", row_idx + 1));
                    let lbl = gtk::Label::new(Some("NULL"));
                    lbl.set_halign(gtk::Align::Start);
                    lbl.set_valign(gtk::Align::Start);
                    lbl.set_margin_top(6);
                    lbl.add_css_class("pg-null-pill");
                    body.set_child(Some(&lbl));
                }
                Some(raw) => {
                    let is_json = pretty_json.is_some();
                    let display_val = pretty_json.unwrap_or_else(|| raw.clone());
                    let char_len = raw.chars().count();
                    meta_lbl.set_text(&format!("Row {} · {char_len} characters", row_idx + 1));
                    *copy_slot.borrow_mut() = Some(display_val.clone());
                    copy_btn.set_sensitive(true);

                    let is_dark = adw::StyleManager::default().is_dark();
                    let buf = sourceview5::Buffer::new(None);
                    buf.set_highlight_syntax(is_json);
                    if is_json {
                        if let Some(lang) = sourceview5::LanguageManager::default().language("json")
                        {
                            buf.set_language(Some(&lang));
                        }
                    }
                    let scheme_mgr = sourceview5::StyleSchemeManager::default();
                    if let Some(scheme) = scheme_mgr
                        .scheme(if is_dark { "Adwaita-dark" } else { "Adwaita" })
                        .or_else(|| {
                            scheme_mgr.scheme(if is_dark { "classic-dark" } else { "classic" })
                        })
                    {
                        buf.set_style_scheme(Some(&scheme));
                    }
                    let text_buf: &gtk::TextBuffer = buf.upcast_ref();
                    text_buf.set_text(&display_val);

                    let sv_view = sourceview5::View::with_buffer(&buf);
                    sv_view.set_editable(false);
                    sv_view.set_monospace(true);
                    sv_view.set_wrap_mode(gtk::WrapMode::WordChar);
                    sv_view.set_top_margin(8);
                    sv_view.set_bottom_margin(8);
                    sv_view.set_left_margin(8);
                    sv_view.set_right_margin(8);
                    sv_view.add_css_class("pg-result-value");
                    body.set_child(Some(&sv_view));
                }
            }
            sv.set_show_sidebar(true);
        })
    };

    let active_cell: Rc<Cell<(usize, usize)>> = Rc::new(Cell::new((0, 0)));

    let numeric_columns = (0..grid_data.columns.len())
        .map(|column_index| is_numeric_column(&grid_data, column_index))
        .collect::<Vec<_>>();
    let expanding_column = expandable_text_column(&numeric_columns);

    for (column_index, column_name) in grid_data.columns.iter().enumerate() {
        let numeric = numeric_columns[column_index];
        let factory = gtk::SignalListItemFactory::new();
        let active_cell_setup = Rc::clone(&active_cell);
        let open_inspector_setup = Rc::clone(&open_cell_inspector);
        factory.connect_setup(move |_, object| {
            let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let label = gtk::Label::new(None);
            label.set_xalign(if numeric { 1.0 } else { 0.0 });
            label.set_halign(gtk::Align::Fill);
            label.set_hexpand(true);
            label.set_max_width_chars(64);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.add_css_class("pg-result-cell");

            let click = gtk::GestureClick::new();
            click.set_button(gdk::BUTTON_PRIMARY);
            let active_cell_click = Rc::clone(&active_cell_setup);
            let open_inspector_click = Rc::clone(&open_inspector_setup);
            let list_item_weak = list_item.downgrade();
            click.connect_pressed(move |_, n_press, _, _| {
                let Some(item) = list_item_weak
                    .upgrade()
                    .and_then(|li| li.item())
                    .and_downcast::<glib::BoxedAnyObject>()
                else {
                    return;
                };
                let row_index = *item.borrow::<usize>();
                active_cell_click.set((row_index, column_index));
                if n_press == 2 {
                    open_inspector_click(row_index, column_index);
                }
            });
            label.add_controller(click);
            list_item.set_child(Some(&label));
        });

        let bind_column = column_index;
        let factory_data = Rc::clone(&grid_data);
        factory.connect_bind(move |_, object| {
            let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let Some(label) = list_item.child().and_downcast::<gtk::Label>() else {
                return;
            };
            let Some(row) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
                label.set_text("");
                return;
            };
            let row_index = *row.borrow::<usize>();
            let Some(row) = factory_data.rows.get(row_index) else {
                label.set_text("");
                return;
            };
            let (text, badge_class, _) = row
                .get(bind_column)
                .map(format_cell_display)
                .unwrap_or_else(|| (String::new(), "", false));

            let single_line = if text.contains('\n') || text.contains('\r') {
                text.replace('\r', "").replace('\n', " ↵ ")
            } else {
                text.clone()
            };

            label.set_text(&single_line);
            label.remove_css_class("pg-null-pill");
            label.remove_css_class("pg-null-badge");
            label.remove_css_class("pg-bool-badge");
            if badge_class == "pg-null-pill" {
                label.set_halign(gtk::Align::Start);
                label.set_hexpand(false);
                label.set_valign(gtk::Align::Center);
                label.remove_css_class("pg-result-cell");
                label.add_css_class("pg-null-pill");
            } else {
                label.set_halign(gtk::Align::Fill);
                label.set_hexpand(true);
                label.set_valign(gtk::Align::Fill);
                label.add_css_class("pg-result-cell");
                if !badge_class.is_empty() {
                    label.add_css_class(badge_class);
                }
            }
            label.set_tooltip_text(if text.chars().count() > 18 || text.contains('\n') {
                Some(&text)
            } else {
                None
            });
        });

        let column = gtk::ColumnViewColumn::new(Some(column_name), Some(factory));
        column.set_fixed_width(initial_column_width(&grid_data, column_index, column_name));
        column.set_resizable(true);
        if expanding_column == Some(column_index) {
            column.set_expand(true);
        }

        let sort_data = Rc::clone(&grid_data);
        let sorter = gtk::CustomSorter::new(move |a, b| {
            let Some(a_box) = a.downcast_ref::<glib::BoxedAnyObject>() else {
                return gtk::Ordering::Equal;
            };
            let Some(b_box) = b.downcast_ref::<glib::BoxedAnyObject>() else {
                return gtk::Ordering::Equal;
            };
            let a_idx = *a_box.borrow::<usize>();
            let b_idx = *b_box.borrow::<usize>();
            let a_val = sort_data
                .rows
                .get(a_idx)
                .and_then(|r| r.get(bind_column))
                .and_then(Option::as_deref);
            let b_val = sort_data
                .rows
                .get(b_idx)
                .and_then(|r| r.get(bind_column))
                .and_then(Option::as_deref);

            let ord = match (a_val, b_val) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(left), Some(right)) => {
                    if numeric {
                        match (left.trim().parse::<f64>(), right.trim().parse::<f64>()) {
                            (Ok(l), Ok(r)) => l.total_cmp(&r),
                            _ => left.to_lowercase().cmp(&right.to_lowercase()),
                        }
                    } else {
                        left.to_lowercase().cmp(&right.to_lowercase())
                    }
                }
            };
            ord.into()
        });
        column.set_sorter(Some(&sorter));
        column_view.append_column(&column);
    }

    {
        let inspect_model = selection_model.clone();
        let active_cell_act = Rc::clone(&active_cell);
        let open_inspector_act = Rc::clone(&open_cell_inspector);
        column_view.connect_activate(move |_, pos| {
            let Some(item) = inspect_model
                .item(pos)
                .and_downcast::<glib::BoxedAnyObject>()
            else {
                return;
            };
            let row_index = *item.borrow::<usize>();
            let (last_row, last_col) = active_cell_act.get();
            let col_idx = if last_row == row_index { last_col } else { 0 };
            open_inspector_act(row_index, col_idx);
        });
    }

    let key_controller = gtk::EventControllerKey::new();
    let copy_model = selection_model.clone();
    let copy_data = Rc::clone(&grid_data);
    let win_weak_key = window.downgrade();
    let active_cell_key = Rc::clone(&active_cell);
    let open_inspector_key = Rc::clone(&open_cell_inspector);
    let sv_key = split_view.clone();
    key_controller.connect_key_pressed(move |_, key, _, state| {
        if key == gdk::Key::Escape && sv_key.shows_sidebar() {
            sv_key.set_show_sidebar(false);
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::space
            && !state.intersects(
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SUPER_MASK,
            )
        {
            let sel = copy_model.selection();
            if !sel.is_empty() {
                let pos = sel.nth(0);
                if let Some(item) = copy_model.item(pos).and_downcast::<glib::BoxedAnyObject>() {
                    let row_index = *item.borrow::<usize>();
                    let (last_row, last_col) = active_cell_key.get();
                    let col_idx = if last_row == row_index { last_col } else { 0 };
                    open_inspector_key(row_index, col_idx);
                    return glib::Propagation::Stop;
                }
            }
        }
        if key == gdk::Key::c && state.contains(gdk::ModifierType::CONTROL_MASK) {
            if let Some((tsv, count)) = selected_rows_to_tsv(&copy_data, &copy_model) {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(&tsv);
                }
                if let Some(win) = win_weak_key.upgrade() {
                    quick_toast(&win, &format!("Copied {count} selected rows as TSV"));
                }
                return glib::Propagation::Stop;
            }
        }
        glib::Propagation::Proceed
    });
    column_view.add_controller(key_controller);

    let result_scroller = gtk::ScrolledWindow::new();
    result_scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    result_scroller.set_hexpand(true);
    result_scroller.set_vexpand(true);
    result_scroller.set_child(Some(&column_view));

    split_view.set_content(Some(&result_scroller));
    split_view.set_sidebar(Some(&inspector_box));
    container.append(&split_view);
    container
}

pub(crate) fn initial_column_width(grid_data: &TextResultSet, column: usize, title: &str) -> i32 {
    let widest_value = grid_data
        .rows
        .iter()
        .take(100)
        .filter_map(|row| row.get(column).and_then(Option::as_ref))
        .map(|value| value.chars().count())
        .max()
        .unwrap_or(0)
        .min(40);
    (title.chars().count().max(widest_value) as i32 * 8 + 32).clamp(120, 360)
}

pub(crate) fn sort_preview_rows(
    source: &TextResultSet,
    column: usize,
    descending: bool,
) -> TextResultSet {
    let mut sorted = source.clone();
    let numeric_column = is_numeric_column(source, column);
    sorted.rows.sort_by(|left, right| {
        let left_value = left.get(column).and_then(Option::as_deref);
        let right_value = right.get(column).and_then(Option::as_deref);
        match (left_value, right_value) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(left), Some(right)) => {
                let ordering = if numeric_column {
                    match (left.trim().parse::<f64>(), right.trim().parse::<f64>()) {
                        (Ok(left), Ok(right)) => left.total_cmp(&right),
                        (Err(_), Ok(_)) => std::cmp::Ordering::Less,
                        (Ok(_), Err(_)) => std::cmp::Ordering::Greater,
                        (Err(_), Err(_)) => left.to_lowercase().cmp(&right.to_lowercase()),
                    }
                } else {
                    left.to_lowercase().cmp(&right.to_lowercase())
                };
                if descending {
                    ordering.reverse()
                } else {
                    ordering
                }
            }
        }
    });
    sorted
}

pub(crate) fn build_result_table(
    grid_data: &TextResultSet,
    max_render_rows: usize,
    window: &PgwatchWindow,
    sorted_column: Option<(usize, bool)>,
) -> gtk::Grid {
    let table = gtk::Grid::new();
    table.set_halign(gtk::Align::Start);
    table.set_row_homogeneous(false);
    table.set_column_homogeneous(false);

    let render_limit = max_render_rows.min(MAX_GRID_RENDER_ROWS);

    for (col_idx, col_name) in grid_data.columns.iter().enumerate() {
        let title = match sorted_column {
            Some((sorted, descending)) if sorted == col_idx => {
                format!("{col_name} {}", if descending { "↓" } else { "↑" })
            }
            _ => col_name.clone(),
        };
        let header = gtk::Button::with_label(&title);
        header.set_halign(gtk::Align::Fill);
        header.set_hexpand(true);
        header.add_css_class("flat");
        header.add_css_class("pg-grid-header");
        header.set_tooltip_text(Some(
            "Sort the loaded preview rows only; this does not sort the full table.",
        ));
        let obj = window.clone();
        header.connect_clicked(move |_| obj.sort_inspector_preview(col_idx));
        table.attach(&header, col_idx as i32, 0, 1, 1);
    }

    for (row_idx, row) in grid_data.rows.iter().take(render_limit).enumerate() {
        for (col_idx, cell) in row.iter().enumerate() {
            let (text, badge_class, is_null) = format_cell_display(cell);
            let lbl = gtk::Label::new(Some(&text));
            let numeric = !is_null && is_numeric_like(cell);
            lbl.set_xalign(if numeric { 1.0 } else { 0.0 });
            lbl.set_selectable(true);
            lbl.set_max_width_chars(64);
            lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
            if text.len() > 48 || text.contains('\n') {
                lbl.set_tooltip_text(Some(&text));
            }
            if badge_class == "pg-null-pill" {
                lbl.set_halign(gtk::Align::Start);
                lbl.set_valign(gtk::Align::Center);
                lbl.add_css_class("pg-null-pill");
            } else {
                lbl.add_css_class("pg-grid-cell");
                if !badge_class.is_empty() {
                    lbl.add_css_class(badge_class);
                }
            }
            table.attach(&lbl, col_idx as i32, (row_idx + 1) as i32, 1, 1);
        }
    }

    table
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_and_empty_result_cells_have_distinct_display_values() {
        assert_eq!(format_cell_display(&None).0, "NULL");
        assert_eq!(format_cell_display(&Some(String::new())).0, "\"\" (empty)");
    }

    #[test]
    fn preview_sort_orders_numeric_values_and_keeps_nulls_last() {
        let result = TextResultSet {
            columns: vec!["year".into()],
            rows: vec![
                vec![Some("2024".into())],
                vec![None],
                vec![Some("1999".into())],
                vec![Some(String::new())],
            ],
            truncated: true,
            command_rows: None,
        };

        let ascending = sort_preview_rows(&result, 0, false);
        assert_eq!(
            ascending.rows,
            vec![
                vec![Some(String::new())],
                vec![Some("1999".into())],
                vec![Some("2024".into())],
                vec![None],
            ]
        );
        assert!(ascending.truncated);

        let descending = sort_preview_rows(&result, 0, true);
        assert_eq!(
            descending.rows,
            vec![
                vec![Some("2024".into())],
                vec![Some("1999".into())],
                vec![Some(String::new())],
                vec![None],
            ]
        );
    }

    #[test]
    fn selected_rows_export_only_the_selected_tsv_rows() {
        let grid = TextResultSet {
            columns: vec!["name".to_string()],
            rows: vec![
                vec![Some("first".to_string())],
                vec![Some("second".to_string())],
                vec![Some("third".to_string())],
            ],
            truncated: false,
            command_rows: None,
        };
        assert_eq!(grid_to_tsv_rows(&grid, [1]), "name\nsecond\n");
    }

    #[test]
    fn truncated_results_explain_that_more_rows_may_exist() {
        let grid = TextResultSet {
            columns: vec!["name".to_string()],
            rows: vec![vec![Some("row".to_string())]],
            truncated: true,
            command_rows: None,
        };
        assert!(result_summary_text(&grid).contains("Fetch limit reached; more rows may exist"));
    }

    #[test]
    fn result_summaries_keep_empty_columns_and_command_row_counts() {
        let empty_select = TextResultSet {
            columns: vec!["id".to_string(), "name".to_string()],
            rows: Vec::new(),
            truncated: false,
            command_rows: Some(0),
        };
        assert_eq!(result_summary_text(&empty_select), "0 rows • 2 columns");

        let update = TextResultSet {
            columns: Vec::new(),
            rows: Vec::new(),
            truncated: false,
            command_rows: Some(12),
        };
        assert_eq!(
            result_summary_text(&update),
            "Statement completed • 12 rows affected"
        );
    }

    #[test]
    fn numeric_alignment_requires_numeric_values() {
        let numeric = TextResultSet {
            columns: vec!["count".to_string()],
            rows: vec![
                vec![None],
                vec![Some("12".to_string())],
                vec![Some("1.5".to_string())],
            ],
            truncated: false,
            command_rows: None,
        };
        assert!(is_numeric_column(&numeric, 0));

        let mixed = TextResultSet {
            columns: vec!["value".to_string()],
            rows: vec![
                vec![Some("12".to_string())],
                vec![Some("unknown".to_string())],
            ],
            truncated: false,
            command_rows: None,
        };
        assert!(!is_numeric_column(&mixed, 0));
    }

    #[test]
    fn only_a_trailing_text_column_expands() {
        assert_eq!(expandable_text_column(&[false, false, true]), None);
        assert_eq!(expandable_text_column(&[true, false]), Some(1));
        assert_eq!(expandable_text_column(&[true, true]), None);
    }
}
