/* sql_editor.rs
 *
 * Copyright 2026 Yash Gaurkar
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Once;

use adw::prelude::*;
use gtk::{gdk, glib, pango};

static COMPLETION_CSS_INSTALLED: Once = Once::new();

const COMPLETION_CSS: &str = r#"
popover.pg-comp-popover > contents {
    padding: 4px;
    border-radius: 8px;
    border: 1px solid alpha(currentColor, 0.16);
}
list.pg-comp-list {
    background: transparent;
}
list.pg-comp-list > row {
    min-height: 0;
    padding: 3px 8px;
    margin: 1px 0;
    border-radius: 5px;
    font-family: monospace;
    font-size: 13px;
}
list.pg-comp-list > row:hover {
    background-color: alpha(currentColor, 0.06);
}
list.pg-comp-list > row.pg-comp-selected,
list.pg-comp-list > row:selected {
    background-color: color-mix(in srgb, @accent_bg_color 26%, transparent);
    box-shadow: inset 3px 0 0 @accent_color;
}
.pg-comp-hint {
    padding: 6px 8px 2px;
    border-top: 1px solid alpha(currentColor, 0.1);
    font-size: 11px;
}
.pg-comp-badge {
    min-width: 18px;
    min-height: 18px;
    padding: 0 4px;
    border-radius: 4px;
    font-family: monospace;
    font-size: 11px;
    font-weight: 700;
}
.pg-comp-badge-keyword {
    background-color: color-mix(in srgb, @accent_bg_color 18%, transparent);
    color: @accent_color;
}
.pg-comp-badge-table {
    background-color: color-mix(in srgb, @success_bg_color 18%, transparent);
    color: @success_color;
}
.pg-comp-badge-schema {
    background-color: color-mix(in srgb, @warning_bg_color 20%, transparent);
    color: @warning_color;
}
.pg-comp-badge-func {
    background-color: alpha(@view_fg_color, 0.08);
    color: @view_fg_color;
}
.pg-comp-kind {
    font-size: 11px;
    opacity: 0.6;
}
"#;

fn install_completion_css() {
    COMPLETION_CSS_INSTALLED.call_once(|| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(COMPLETION_CSS);
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });
}

const SQL_KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "ORDER", "GROUP", "LIMIT", "OFFSET", "JOIN", "LEFT",
    "INNER", "RIGHT", "FULL", "OUTER", "CROSS", "ON", "AND", "OR", "NOT", "IN", "IS",
    "NULL", "AS", "DISTINCT", "HAVING", "INSERT", "INTO", "VALUES", "UPDATE", "SET",
    "DELETE", "CREATE", "ALTER", "DROP", "TABLE", "VIEW", "MATERIALIZED", "INDEX",
    "SCHEMA", "USING", "BY", "ASC", "DESC", "NULLS", "FIRST", "LAST", "TRUE", "FALSE",
    "CASE", "WHEN", "THEN", "ELSE", "END", "BETWEEN", "LIKE", "ILIKE", "EXISTS",
    "UNION", "ALL", "INTERSECT", "EXCEPT", "WITH", "RECURSIVE", "RETURNING",
    "ON CONFLICT", "DO", "NOTHING", "BEGIN", "COMMIT", "ROLLBACK", "EXPLAIN",
    "ANALYZE", "BUFFERS", "TRUNCATE", "CASCADE", "PRIMARY", "KEY", "FOREIGN",
    "REFERENCES", "UNIQUE", "DEFAULT", "CHECK", "CONSTRAINT", "OVER", "PARTITION",
    "WINDOW", "CAST", "COALESCE", "NULLIF", "GREATEST", "LEAST",
];

const SQL_FUNCTIONS: &[&str] = &[
    "count", "sum", "avg", "min", "max", "now", "current_database", "current_user",
    "current_schema", "current_timestamp", "version", "gen_random_uuid", "lower",
    "upper", "trim", "length", "substring", "replace", "concat", "string_agg",
    "array_agg", "json_agg", "jsonb_build_object", "jsonb_pretty", "to_char",
    "date_trunc", "extract", "age", "round", "ceil", "floor", "abs", "row_number",
    "rank", "dense_rank", "lag", "lead", "pg_total_relation_size", "pg_size_pretty",
    "pg_sleep", "pg_blocking_pids",
];

#[derive(Clone, Copy)]
enum CompletionKind {
    Table,
    Schema,
    Keyword,
    Function,
}

impl CompletionKind {
    fn glyph(self) -> &'static str {
        match self {
            Self::Table => "T",
            Self::Schema => "S",
            Self::Keyword => "K",
            Self::Function => "f",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Schema => "schema",
            Self::Keyword => "keyword",
            Self::Function => "func",
        }
    }

    fn css_class(self) -> &'static str {
        match self {
            Self::Table => "pg-comp-badge-table",
            Self::Schema => "pg-comp-badge-schema",
            Self::Keyword => "pg-comp-badge-keyword",
            Self::Function => "pg-comp-badge-func",
        }
    }
}

#[derive(Clone)]
struct CompletionItem {
    label: String,
    kind: CompletionKind,
}

/// Holds dynamic schema/table names so autocomplete stays in sync with the active DB.
#[derive(Clone, Default)]
pub struct SqlCompletionCatalog {
    schemas: Rc<RefCell<Vec<String>>>,
    relations: Rc<RefCell<Vec<String>>>,
}

impl SqlCompletionCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_schemas(&self, schemas: Vec<String>) {
        *self.schemas.borrow_mut() = schemas;
    }

    pub fn set_relations(&self, relations: Vec<String>) {
        *self.relations.borrow_mut() = relations;
    }

    fn suggestions(&self, prefix: &str, expect_relation: bool) -> Vec<CompletionItem> {
        let p = prefix.to_ascii_lowercase();
        let mut tables = Vec::new();
        let mut schemas = Vec::new();
        let mut keywords = Vec::new();
        let mut funcs = Vec::new();

        for rel in self.relations.borrow().iter() {
            let rl = rel.to_ascii_lowercase();
            if rl.starts_with(&p) && rl != p {
                tables.push(CompletionItem {
                    label: rel.clone(),
                    kind: CompletionKind::Table,
                });
            }
        }

        for schema in self.schemas.borrow().iter() {
            let sl = schema.to_ascii_lowercase();
            if sl.starts_with(&p) && sl != p {
                schemas.push(CompletionItem {
                    label: schema.clone(),
                    kind: CompletionKind::Schema,
                });
            }
        }

        for kw in SQL_KEYWORDS {
            let kl = kw.to_ascii_lowercase();
            if kl.starts_with(&p) && kl != p {
                keywords.push(CompletionItem {
                    label: (*kw).to_string(),
                    kind: CompletionKind::Keyword,
                });
            }
        }

        for func in SQL_FUNCTIONS {
            let fl = func.to_ascii_lowercase();
            if fl.starts_with(&p) && fl != p {
                funcs.push(CompletionItem {
                    label: format!("{func}()"),
                    kind: CompletionKind::Function,
                });
            }
        }

        let mut out = Vec::new();
        if expect_relation {
            out.extend(tables);
            out.extend(schemas);
            out.extend(keywords);
            out.extend(funcs);
        } else {
            out.extend(keywords);
            out.extend(tables);
            out.extend(funcs);
            out.extend(schemas);
        }

        out.truncate(8);
        out
    }
}

fn set_selected_index(list_box: &gtk::ListBox, target_idx: i32) {
    let mut idx = 0;
    while let Some(row) = list_box.row_at_index(idx) {
        if idx == target_idx {
            row.add_css_class("pg-comp-selected");
            list_box.select_row(Some(&row));
        } else {
            row.remove_css_class("pg-comp-selected");
        }
        idx += 1;
    }
}

fn format_matched_markup(label: &str, prefix_len: usize) -> String {
    let split_at = label
        .char_indices()
        .nth(prefix_len)
        .map(|(i, _)| i)
        .unwrap_or(label.len());
    let (head, tail) = label.split_at(split_at);
    format!(
        "<b>{}</b>{}",
        glib::markup_escape_text(head),
        glib::markup_escape_text(tail)
    )
}

/// Attaches SQL editing helpers and autocomplete to `text_view`.
pub fn attach_sql_editor(
    text_view: &gtk::TextView,
    line_numbers: &gtk::DrawingArea,
    catalog: SqlCompletionCatalog,
) {
    install_completion_css();

    let buffer = text_view.buffer();
    ensure_tags(&buffer);
    apply_tag_palette(&buffer, adw::StyleManager::default().is_dark());
    highlight_sql_buffer(&buffer);
    update_cursor_highlights(&buffer);

    let text_view_for_gutter = text_view.clone();
    line_numbers.set_draw_func(move |_, context, width, height| {
        draw_line_numbers(context, &text_view_for_gutter, width, height);
    });

    let line_numbers_for_scroll = line_numbers.clone();
    if let Some(adjustment) = text_view.vadjustment() {
        adjustment.connect_value_changed(move |_| line_numbers_for_scroll.queue_draw());
    }

    let line_numbers_for_buffer = line_numbers.clone();
    buffer.connect_mark_set(move |buffer, _, _| {
        update_cursor_highlights(buffer);
        line_numbers_for_buffer.queue_draw();
    });


    // Update syntax palette automatically when switching between Light and Dark themes.
    let buf_for_theme = buffer.clone();
    let line_numbers_for_theme = line_numbers.clone();
    let style_manager = adw::StyleManager::default();
    style_manager.connect_dark_notify(move |sm| {
        apply_tag_palette(&buf_for_theme, sm.is_dark());
        line_numbers_for_theme.queue_draw();
    });

    let buf_for_accent = buffer.clone();
    let line_numbers_for_accent = line_numbers.clone();
    style_manager.connect_accent_color_rgba_notify(move |sm| {
        apply_tag_palette(&buf_for_accent, sm.is_dark());
        line_numbers_for_accent.queue_draw();
    });

    // Compact, left-aligned completion popover anchored under the current word.
    let popover = gtk::Popover::new();
    popover.set_parent(text_view);
    popover.set_autohide(false);
    popover.set_has_arrow(false);
    popover.set_position(gtk::PositionType::Bottom);
    popover.set_halign(gtk::Align::Start);
    popover.set_offset(0, 4);
    popover.add_css_class("pg-comp-popover");

    let completion_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let list_box = gtk::ListBox::new();
    list_box.set_selection_mode(gtk::SelectionMode::Single);
    list_box.add_css_class("pg-comp-list");
    list_box.set_size_request(320, -1);
    completion_box.append(&list_box);

    let completion_hint = gtk::Label::new(Some("↑↓ Navigate   Tab Complete   Esc Dismiss"));
    completion_hint.set_xalign(0.0);
    completion_hint.add_css_class("dim-label");
    completion_hint.add_css_class("pg-comp-hint");
    completion_box.append(&completion_hint);
    popover.set_child(Some(&completion_box));

    // Cleanly unparent popover before TextView destruction to avoid GTK warnings.
    let pop_destroy = popover.clone();
    text_view.connect_destroy(move |_| {
        pop_destroy.unparent();
    });

    let current_items: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

    let accept_completion = {
        let buffer = buffer.clone();
        let popover = popover.clone();
        let list_box = list_box.clone();
        let current_items = Rc::clone(&current_items);
        move || -> bool {
            if !popover.is_visible() {
                return false;
            }
            let Some(row) = list_box.selected_row() else {
                popover.popdown();
                return false;
            };
            let idx = row.index() as usize;
            let Some(insert_text) = current_items.borrow().get(idx).cloned() else {
                popover.popdown();
                return false;
            };

            let mark = buffer.get_insert();
            let mut cursor = buffer.iter_at_mark(&mark);
            let mut start = cursor;
            while start.backward_char() {
                let ch = start.char();
                if !(ch.is_ascii_alphanumeric() || ch == '_') {
                    start.forward_char();
                    break;
                }
            }

            buffer.delete(&mut start, &mut cursor);
            let is_func = insert_text.ends_with("()");
            buffer.insert(&mut start, &insert_text);
            if is_func {
                let mut inside = buffer.iter_at_mark(&buffer.get_insert());
                inside.backward_char();
                buffer.place_cursor(&inside);
            }

            popover.popdown();
            true
        }
    };

    // Clicking a suggestion inserts it immediately.
    {
        let accept = accept_completion.clone();
        list_box.connect_row_activated(move |_, _| {
            accept();
        });
    }

    let refresh_autocomplete = {
        let text_view = text_view.clone();
        let buffer = buffer.clone();
        let popover = popover.clone();
        let list_box = list_box.clone();
        let catalog = catalog.clone();
        let current_items = Rc::clone(&current_items);
        move |force_show: bool| {
            let (prefix, word_start, expect_relation) = current_word_context(&buffer);
            if !force_show && prefix.len() < 2 {
                popover.popdown();
                return;
            }

            let items = catalog.suggestions(&prefix, expect_relation);
            if items.is_empty() {
                popover.popdown();
                return;
            }

            while let Some(child) = list_box.first_child() {
                list_box.remove(&child);
            }

            let prefix_chars = prefix.chars().count();
            let mut stored = Vec::with_capacity(items.len());
            for item in &items {
                stored.push(item.label.clone());

                let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row_box.set_valign(gtk::Align::Center);

                let glyph = gtk::Label::new(Some(item.kind.glyph()));
                glyph.add_css_class("pg-comp-badge");
                glyph.add_css_class(item.kind.css_class());
                glyph.set_valign(gtk::Align::Center);

                let lbl = gtk::Label::new(None);
                lbl.set_markup(&format_matched_markup(&item.label, prefix_chars));
                lbl.set_xalign(0.0);
                lbl.set_hexpand(true);
                lbl.set_ellipsize(pango::EllipsizeMode::End);
                lbl.set_max_width_chars(40);

                let kind_lbl = gtk::Label::new(Some(item.kind.label()));
                kind_lbl.add_css_class("pg-comp-kind");
                kind_lbl.set_valign(gtk::Align::Center);

                row_box.append(&glyph);
                row_box.append(&lbl);
                row_box.append(&kind_lbl);

                let row = gtk::ListBoxRow::new();
                row.set_child(Some(&row_box));
                list_box.append(&row);
            }
            *current_items.borrow_mut() = stored;

            // Always highlight the first (most appropriate) suggestion immediately.
            set_selected_index(&list_box, 0);

            let rect = text_view.iter_location(&word_start);
            let (wx, wy) = text_view.buffer_to_window_coords(
                gtk::TextWindowType::Widget,
                rect.x(),
                rect.y(),
            );
            popover.set_pointing_to(Some(&gdk::Rectangle::new(
                wx.max(4),
                wy,
                rect.width().max(1),
                rect.height().max(18),
            )));
            popover.popup();
        }
    };

    // Re-highlight and refresh autocomplete on every buffer change.
    {
        let refresh = refresh_autocomplete.clone();
        let line_numbers = line_numbers.clone();
        buffer.connect_changed(move |buf| {
            highlight_sql_buffer(buf);
            update_cursor_highlights(buf);
            line_numbers.queue_draw();
            refresh(false);
        });
    }

    // Keyboard navigation for autocomplete (`Up`, `Down`, `Tab`, `Enter`, `Esc`, `Ctrl+Space`).
    let key_ctrl = gtk::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let popover = popover.clone();
        let list_box = list_box.clone();
        let accept = accept_completion.clone();
        let refresh = refresh_autocomplete.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, state| {
            if state.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::space {
                refresh(true);
                return glib::Propagation::Stop;
            }

            if !popover.is_visible() {
                return glib::Propagation::Proceed;
            }

            match key {
                gdk::Key::Escape => {
                    popover.popdown();
                    glib::Propagation::Stop
                }
                gdk::Key::Down => {
                    if let Some(sel) = list_box.selected_row() {
                        let next_idx = sel.index() + 1;
                        if list_box.row_at_index(next_idx).is_some() {
                            set_selected_index(&list_box, next_idx);
                        }
                    }
                    glib::Propagation::Stop
                }
                gdk::Key::Up => {
                    if let Some(sel) = list_box.selected_row() {
                        if sel.index() > 0 {
                            set_selected_index(&list_box, sel.index() - 1);
                        }
                    }
                    glib::Propagation::Stop
                }
                gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {
                    accept();
                    glib::Propagation::Stop
                }
                gdk::Key::Return | gdk::Key::KP_Enter
                    if !state.contains(gdk::ModifierType::CONTROL_MASK) =>
                {
                    accept();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
    }
    text_view.add_controller(key_ctrl);
}

/// Returns `(current_prefix, word_start_iter, expect_relation)` where `expect_relation`
/// is true when the previous SQL token is `FROM`, `JOIN`, `INTO`, `UPDATE`, or `TABLE`.
fn current_word_context(buffer: &gtk::TextBuffer) -> (String, gtk::TextIter, bool) {
    let cursor = buffer.iter_at_mark(&buffer.get_insert());
    let mut start = cursor;
    while start.backward_char() {
        let ch = start.char();
        if !(ch.is_ascii_alphanumeric() || ch == '_') {
            start.forward_char();
            break;
        }
    }
    let prefix = buffer.text(&start, &cursor, false).to_string();

    let buf_start = buffer.start_iter();
    let before = buffer.text(&buf_start, &start, false);
    let prev_word = before
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .rev()
        .find(|w| !w.is_empty())
        .map(|w| w.to_ascii_uppercase());

    let expect_relation = matches!(
        prev_word.as_deref(),
        Some("FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE")
    );

    (prefix, start, expect_relation)
}

fn ensure_tags(buffer: &gtk::TextBuffer) {
    let table = buffer.tag_table();
    let specs: &[(&str, bool, bool)] = &[
        ("sql-keyword", true, false),
        ("sql-function", false, false),
        ("sql-string", false, false),
        ("sql-number", false, false),
        ("sql-comment", false, true),
        ("sql-ident", false, false),
        ("sql-current-line", false, false),
        ("sql-bracket-match", true, false),
    ];

    for &(name, bold, italic) in specs {
        if table.lookup(name).is_none() {
            let mut builder = gtk::TextTag::builder().name(name);
            if bold {
                builder = builder.weight(700);
            }
            if italic {
                builder = builder.style(pango::Style::Italic);
            }
            table.add(&builder.build());
        }
    }

    if let Some(tag) = table.lookup("sql-current-line") {
        tag.set_background_full_height(true);
    }
}

fn update_cursor_highlights(buffer: &gtk::TextBuffer) {
    let (start, end) = buffer.bounds();
    let table = buffer.tag_table();

    if let Some(tag) = table.lookup("sql-current-line") {
        buffer.remove_tag(&tag, &start, &end);
        let mut line_start = buffer.iter_at_mark(&buffer.get_insert());
        line_start.set_line_offset(0);
        let mut line_end = line_start;
        line_end.forward_to_line_end();
        line_end.forward_char();
        buffer.apply_tag(&tag, &line_start, &line_end);
    }

    let Some(bracket_tag) = table.lookup("sql-bracket-match") else {
        return;
    };
    buffer.remove_tag(&bracket_tag, &start, &end);

    let cursor = buffer.iter_at_mark(&buffer.get_insert());
    let mut bracket_iter = cursor;
    if !matches!(bracket_iter.char(), '(' | ')' | '[' | ']' | '{' | '}')
        && !bracket_iter.backward_char()
    {
        return;
    }
    let offset = bracket_iter.offset() as usize;

    let ignored_tags = ["sql-string", "sql-ident", "sql-comment"]
        .iter()
        .filter_map(|name| table.lookup(name))
        .collect::<Vec<_>>();
    if ignored_tags.iter().any(|tag| bracket_iter.has_tag(tag)) {
        return;
    }

    let mut chars = buffer.text(&start, &end, false).chars().collect::<Vec<_>>();
    let mut iter = buffer.start_iter();
    for ch in &mut chars {
        if ignored_tags.iter().any(|tag| iter.has_tag(tag)) {
            *ch = ' ';
        }
        iter.forward_char();
    }

    if !matches!(chars.get(offset), Some('(' | ')' | '[' | ']' | '{' | '}')) {
        return;
    }
    let Some(matching_offset) = find_matching_bracket(&chars, offset) else {
        return;
    };

    for match_offset in [offset, matching_offset] {
        let match_start = buffer.iter_at_offset(match_offset as i32);
        let mut match_end = match_start;
        match_end.forward_char();
        buffer.apply_tag(&bracket_tag, &match_start, &match_end);
    }
}

fn find_matching_bracket(chars: &[char], offset: usize) -> Option<usize> {
    let bracket = *chars.get(offset)?;
    let (opening, closing, forward) = match bracket {
        '(' => ('(', ')', true),
        ')' => ('(', ')', false),
        '[' => ('[', ']', true),
        ']' => ('[', ']', false),
        '{' => ('{', '}', true),
        '}' => ('{', '}', false),
        _ => return None,
    };

    let mut depth = 1usize;
    if forward {
        for (index, ch) in chars.iter().enumerate().skip(offset + 1) {
            if *ch == opening {
                depth += 1;
            } else if *ch == closing {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
        }
    } else {
        for index in (0..offset).rev() {
            if chars[index] == closing {
                depth += 1;
            } else if chars[index] == opening {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
        }
    }
    None
}

fn draw_line_numbers(
    context: &gtk::cairo::Context,
    text_view: &gtk::TextView,
    width: i32,
    height: i32,
) {
    let visible = text_view.visible_rect();
    let buffer = text_view.buffer();
    let visible_iter = text_view
        .iter_at_location(visible.x(), visible.y())
        .unwrap_or_else(|| buffer.start_iter());
    // GtkTextIter lines are signed; `saturating_sub` would still produce -1
    // at the start of the buffer, which GTK can map back onto row zero.
    let first_line = visible_iter.line().saturating_sub(1).max(0);

    let active_line = text_view
        .buffer()
        .iter_at_mark(&buffer.get_insert())
        .line();
    let style_manager = adw::StyleManager::default();
    let foreground = if style_manager.is_dark() {
        gdk::RGBA::new(0.60, 0.60, 0.59, 1.0)
    } else {
        gdk::RGBA::new(0.47, 0.46, 0.48, 1.0)
    };
    let accent = style_manager.accent_color_rgba();

    let font_description = text_view.pango_context().font_description();
    let font_family = font_description
        .as_ref()
        .and_then(|description| description.family())
        .unwrap_or_else(|| "monospace".into());
    let font_size = font_description
        .as_ref()
        .map(|description| description.size() as f64 / pango::SCALE as f64)
        .unwrap_or(14.0);

    context.select_font_face(
        font_family.as_str(),
        gtk::cairo::FontSlant::Normal,
        gtk::cairo::FontWeight::Normal,
    );
    let line_number_font_size = font_size * 0.86;
    context.set_font_size(line_number_font_size);
    let font_extents = context.font_extents().ok();

    // Collect rows first so we can avoid drawing two labels into the same
    // vertical area. GTK can briefly report coincident ranges for distinct
    // buffer lines while the view is relayouting (for example after edits).
    let mut rows: Vec<(i32, i32, i32)> = Vec::new();
    for line in first_line..buffer.line_count() {
        let Some(iter) = buffer.iter_at_line(line) else {
            continue;
        };
        // Use the full display-line range. `iter_location` only describes the
        // character at the start of the buffer line and its height can be too
        // small when the TextView applies extra line spacing. That made
        // adjacent gutter labels overlap in some layouts.
        let (buffer_y, line_height) = text_view.line_yrange(&iter);
        let (_, y) = text_view.buffer_to_window_coords(gtk::TextWindowType::Widget, 0, buffer_y);
        if y + line_height >= 0 && y <= height {
            if let Some(overlap_idx) = rows.iter().position(|(_, row_y, row_height)| {
                y < *row_y + *row_height && y + line_height > *row_y
            }) {
                let (overlap_line, _, _) = rows[overlap_idx];
                if line == active_line && overlap_line != active_line {
                    rows[overlap_idx] = (line, y, line_height);
                }
                continue;
            }
            rows.push((line, y, line_height));
        }
        if y > height {
            break;
        }
    }

    for (line, y, line_height) in rows {
        if y + line_height >= 0 && y <= height {
            let (color, alpha) = if line == active_line {
                (&accent, 1.0)
            } else {
                (&foreground, 0.58)
            };
            context.set_source_rgba(
                f64::from(color.red()),
                f64::from(color.green()),
                f64::from(color.blue()),
                alpha,
            );
            let label = (line + 1).to_string();
            let text_extents = context.text_extents(&label).ok();
            let (text_width, x_bearing) = text_extents
                .as_ref()
                .map(|extents| (extents.x_advance(), extents.x_bearing()))
                .unwrap_or_else(|| {
                    (
                        label.chars().count() as f64 * line_number_font_size * 0.6,
                        0.0,
                    )
                });
            let baseline = font_extents
                .as_ref()
                .map(|extents| {
                    f64::from(y)
                        + (f64::from(line_height) - extents.height()) / 2.0
                        + extents.ascent()
                })
                .unwrap_or(f64::from(y + line_height - 4));
            // Account for glyph bearings when right-aligning. Placing by advance
            // alone can clip the active digit against the gutter edge.
            let x = (f64::from(width) - text_width - 8.0 - x_bearing).max(4.0);
            context.move_to(x, baseline);
            let _ = context.show_text(&label);
        }
    }
}

fn apply_tag_palette(buffer: &gtk::TextBuffer, is_dark: bool) {
    let table = buffer.tag_table();
    let palette: &[(&str, &str)] = if is_dark {
        &[
            ("sql-function", "#5bc8af"),
            ("sql-string", "#8ff0a4"),
            ("sql-number", "#ffa348"),
            ("sql-comment", "#9a9996"),
            ("sql-ident", "#dc8add"),
        ]
    } else {
        &[
            ("sql-function", "#007a7a"),
            ("sql-string", "#26a269"),
            ("sql-number", "#c64600"),
            ("sql-comment", "#77767b"),
            ("sql-ident", "#813d9c"),
        ]
    };

    for &(name, color) in palette {
        if let Some(tag) = table.lookup(name) {
            tag.set_foreground(Some(color));
        }
    }

    if let Some(tag) = table.lookup("sql-keyword") {
        let accent = adw::StyleManager::default().accent_color_rgba();
        tag.set_foreground_rgba(Some(&accent));
    }

    if let Some(tag) = table.lookup("sql-current-line") {
        tag.set_background(Some(if is_dark {
            "rgba(255, 255, 255, 0.045)"
        } else {
            "rgba(0, 0, 0, 0.035)"
        }));
    }
    if let Some(tag) = table.lookup("sql-bracket-match") {
        tag.set_background(Some(if is_dark {
            "rgba(120, 174, 237, 0.28)"
        } else {
            "rgba(28, 113, 216, 0.18)"
        }));
    }
}

fn highlight_sql_buffer(buffer: &gtk::TextBuffer) {
    let (start, end) = buffer.bounds();
    buffer.remove_all_tags(&start, &end);

    let text = buffer.text(&start, &end, false);
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = 0usize;

    while i < n {
        // Line comment: -- ...
        if chars[i] == '-' && i + 1 < n && chars[i + 1] == '-' {
            let s = i;
            i += 2;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            apply_range(buffer, "sql-comment", s, i);
            continue;
        }

        // Block comment: /* ... */
        if chars[i] == '/' && i + 1 < n && chars[i + 1] == '*' {
            let s = i;
            i += 2;
            while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(n);
            apply_range(buffer, "sql-comment", s, i);
            continue;
        }

        // Single-quoted string literal
        if chars[i] == '\'' {
            let s = i;
            i += 1;
            while i < n {
                if chars[i] == '\'' {
                    if i + 1 < n && chars[i + 1] == '\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            apply_range(buffer, "sql-string", s, i);
            continue;
        }

        // Double-quoted identifier
        if chars[i] == '"' {
            let s = i;
            i += 1;
            while i < n {
                if chars[i] == '"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            apply_range(buffer, "sql-ident", s, i);
            continue;
        }

        // Numeric literal
        if chars[i].is_ascii_digit() {
            let s = i;
            i += 1;
            while i < n && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            apply_range(buffer, "sql-number", s, i);
            continue;
        }

        // Identifiers, keywords, and functions
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let s = i;
            i += 1;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[s..i].iter().collect();
            let upper = word.to_ascii_uppercase();

            let mut k = i;
            while k < n && chars[k].is_ascii_whitespace() {
                k += 1;
            }
            let followed_by_paren = k < n && chars[k] == '(';

            if SQL_KEYWORDS.contains(&upper.as_str()) {
                apply_range(buffer, "sql-keyword", s, i);
            } else if followed_by_paren || SQL_FUNCTIONS.contains(&word.to_ascii_lowercase().as_str()) {
                apply_range(buffer, "sql-function", s, i);
            }
            continue;
        }

        i += 1;
    }
}

fn apply_range(buffer: &gtk::TextBuffer, tag_name: &str, start_off: usize, end_off: usize) {
    let s = buffer.iter_at_offset(start_off as i32);
    let e = buffer.iter_at_offset(end_off as i32);
    buffer.apply_tag_by_name(tag_name, &s, &e);
}

#[cfg(test)]
mod tests {
    use super::find_matching_bracket;

    #[test]
    fn matches_nested_brackets_in_both_directions() {
        let chars = "(outer(inner))".chars().collect::<Vec<_>>();
        assert_eq!(find_matching_bracket(&chars, 0), Some(13));
        assert_eq!(find_matching_bracket(&chars, 6), Some(12));
        assert_eq!(find_matching_bracket(&chars, 13), Some(0));
    }

    #[test]
    fn leaves_unmatched_and_non_bracket_positions_unhighlighted() {
        let chars = "select (1".chars().collect::<Vec<_>>();
        assert_eq!(find_matching_bracket(&chars, 7), None);
        assert_eq!(find_matching_bracket(&chars, 0), None);
    }
}
