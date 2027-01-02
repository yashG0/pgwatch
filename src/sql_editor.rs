/* sql_editor.rs
 *
 * Copyright 2026 Yash Gaurkar
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Once;

use adw::prelude::*;
use gtk::{gdk, glib, pango};
use sourceview5::prelude::*;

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
.pg-comp-badge-column {
    background-color: color-mix(in srgb, @accent_bg_color 14%, transparent);
    color: @accent_color;
}
.pg-comp-kind {
    font-size: 11px;
    opacity: 0.6;
}
.pg-editor-search-bar {
    padding: 6px 10px;
    background-color: alpha(@view_fg_color, 0.03);
    border-bottom: 1px solid @borders;
}
.pg-search-count {
    font-size: 12px;
    min-width: 64px;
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
    "SELECT",
    "FROM",
    "WHERE",
    "ORDER",
    "GROUP",
    "LIMIT",
    "OFFSET",
    "JOIN",
    "LEFT",
    "INNER",
    "RIGHT",
    "FULL",
    "OUTER",
    "CROSS",
    "ON",
    "AND",
    "OR",
    "NOT",
    "IN",
    "IS",
    "NULL",
    "AS",
    "DISTINCT",
    "HAVING",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "CREATE",
    "ALTER",
    "DROP",
    "TABLE",
    "VIEW",
    "MATERIALIZED",
    "INDEX",
    "SCHEMA",
    "USING",
    "BY",
    "ASC",
    "DESC",
    "NULLS",
    "FIRST",
    "LAST",
    "TRUE",
    "FALSE",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "BETWEEN",
    "LIKE",
    "ILIKE",
    "EXISTS",
    "UNION",
    "ALL",
    "INTERSECT",
    "EXCEPT",
    "WITH",
    "RECURSIVE",
    "RETURNING",
    "ON CONFLICT",
    "DO",
    "NOTHING",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "EXPLAIN",
    "ANALYZE",
    "BUFFERS",
    "TRUNCATE",
    "CASCADE",
    "PRIMARY",
    "KEY",
    "FOREIGN",
    "REFERENCES",
    "UNIQUE",
    "DEFAULT",
    "CHECK",
    "CONSTRAINT",
    "OVER",
    "PARTITION",
    "WINDOW",
    "CAST",
    "COALESCE",
    "NULLIF",
    "GREATEST",
    "LEAST",
];

const SQL_FUNCTIONS: &[&str] = &[
    "count",
    "sum",
    "avg",
    "min",
    "max",
    "now",
    "current_database",
    "current_user",
    "current_schema",
    "current_timestamp",
    "version",
    "gen_random_uuid",
    "lower",
    "upper",
    "trim",
    "length",
    "substring",
    "replace",
    "concat",
    "string_agg",
    "array_agg",
    "json_agg",
    "jsonb_build_object",
    "jsonb_pretty",
    "to_char",
    "date_trunc",
    "extract",
    "age",
    "round",
    "ceil",
    "floor",
    "abs",
    "row_number",
    "rank",
    "dense_rank",
    "lag",
    "lead",
    "pg_total_relation_size",
    "pg_size_pretty",
    "pg_sleep",
    "pg_blocking_pids",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CompletionKind {
    Table,
    Schema,
    Column,
    Keyword,
    Function,
}

impl CompletionKind {
    fn glyph(self) -> &'static str {
        match self {
            Self::Table => "T",
            Self::Schema => "S",
            Self::Column => "C",
            Self::Keyword => "K",
            Self::Function => "f",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Schema => "schema",
            Self::Column => "column",
            Self::Keyword => "keyword",
            Self::Function => "func",
        }
    }

    fn css_class(self) -> &'static str {
        match self {
            Self::Table => "pg-comp-badge-table",
            Self::Schema => "pg-comp-badge-schema",
            Self::Column => "pg-comp-badge-column",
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

/// Holds dynamic schema/table/column names so autocomplete stays in sync with the active DB.
#[derive(Clone, Default)]
pub struct SqlCompletionCatalog {
    schemas: Rc<RefCell<Vec<String>>>,
    relations: Rc<RefCell<Vec<String>>>,
    columns_by_relation: Rc<RefCell<HashMap<String, Vec<String>>>>,
    all_columns: Rc<RefCell<Vec<String>>>,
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

    pub fn set_columns(&self, columns: Vec<(String, String, String)>) {
        let mut by_rel: HashMap<String, Vec<String>> = HashMap::new();
        let mut seen_all: HashSet<String> = HashSet::new();
        let mut all: Vec<String> = Vec::new();

        for (schema, relation, column) in columns {
            let qualified_key = format!("{schema}.{relation}").to_ascii_lowercase();
            let short_key = relation.to_ascii_lowercase();

            let q_entry = by_rel.entry(qualified_key).or_default();
            if !q_entry.contains(&column) {
                q_entry.push(column.clone());
            }

            let s_entry = by_rel.entry(short_key).or_default();
            if !s_entry.contains(&column) {
                s_entry.push(column.clone());
            }

            if seen_all.insert(column.clone()) {
                all.push(column);
            }
        }

        *self.columns_by_relation.borrow_mut() = by_rel;
        *self.all_columns.borrow_mut() = all;
    }

    fn suggestions(
        &self,
        prefix: &str,
        expect_relation: bool,
        qualifier: Option<&str>,
        aliases: &HashMap<String, String>,
    ) -> Vec<CompletionItem> {
        let p = prefix.to_ascii_lowercase();

        if let Some(raw_qual) = qualifier {
            let qual_lower = raw_qual.to_ascii_lowercase();
            let resolved = aliases.get(&qual_lower).cloned().unwrap_or(qual_lower);
            let mut cols = Vec::new();
            if let Some(rel_cols) = self.columns_by_relation.borrow().get(&resolved) {
                for col in rel_cols {
                    let cl = col.to_ascii_lowercase();
                    if (p.is_empty() || cl.starts_with(&p)) && cl != p {
                        cols.push(CompletionItem {
                            label: col.clone(),
                            kind: CompletionKind::Column,
                        });
                    }
                }
            }
            cols.truncate(12);
            return cols;
        }

        let mut tables = Vec::new();
        let mut schemas = Vec::new();
        let mut columns = Vec::new();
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

        if !expect_relation {
            for col in self.all_columns.borrow().iter() {
                let cl = col.to_ascii_lowercase();
                if cl.starts_with(&p) && cl != p {
                    columns.push(CompletionItem {
                        label: col.clone(),
                        kind: CompletionKind::Column,
                    });
                }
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
            out.extend(columns);
            out.extend(keywords);
            out.extend(tables);
            out.extend(funcs);
            out.extend(schemas);
        }

        out.truncate(10);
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

fn resolve_style_scheme_id(is_dark: bool) -> &'static str {
    if is_dark {
        "Adwaita-dark"
    } else {
        "Adwaita"
    }
}

fn apply_style_scheme(buffer: &sourceview5::Buffer, is_dark: bool) {
    let manager = sourceview5::StyleSchemeManager::default();
    let preferred = resolve_style_scheme_id(is_dark);
    let fallback = if is_dark { "classic-dark" } else { "classic" };
    if let Some(scheme) = manager
        .scheme(preferred)
        .or_else(|| manager.scheme(fallback))
    {
        buffer.set_style_scheme(Some(&scheme));
    }
}

fn matching_pair_char(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '\'' => Some('\''),
        '"' => Some('"'),
        _ => None,
    }
}

fn should_auto_close_after(open: char, prev_char: Option<char>, next_char: Option<char>) -> bool {
    let next_ok = match next_char {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, ')' | ']' | '}' | ',' | ';' | ':'),
    };
    if !next_ok {
        return false;
    }
    if matches!(open, '\'' | '"') {
        if let Some(p) = prev_char {
            if p.is_ascii_alphanumeric() || p == '_' {
                return false;
            }
        }
    }
    true
}

fn handle_auto_pair(buffer: &gtk::TextBuffer, ch: char) -> bool {
    // 1. Wrap selection if an opening bracket/quote is typed with active selection.
    if let Some(close) = matching_pair_char(ch) {
        if let Some((mut sel_start, mut sel_end)) = buffer.selection_bounds() {
            let selected = buffer.text(&sel_start, &sel_end, false).to_string();
            buffer.begin_user_action();
            buffer.delete(&mut sel_start, &mut sel_end);
            let wrapped = format!("{ch}{selected}{close}");
            buffer.insert(&mut sel_start, &wrapped);
            // Keep inner text selected
            let end_iter = buffer.iter_at_offset(sel_start.offset() - 1);
            let start_iter =
                buffer.iter_at_offset(end_iter.offset() - selected.chars().count() as i32);
            buffer.select_range(&start_iter, &end_iter);
            buffer.end_user_action();
            return true;
        }
    }

    let mut cursor = buffer.iter_at_mark(&buffer.get_insert());
    let next_char = (!cursor.is_end()).then(|| cursor.char());

    // 2. Overtype closing bracket or quote if cursor is already before the same character.
    if matches!(ch, ')' | ']' | '}' | '\'' | '"') && next_char == Some(ch) {
        cursor.forward_char();
        buffer.place_cursor(&cursor);
        return true;
    }

    // 3. Auto-insert matching closing bracket/quote and place cursor inside.
    if let Some(close) = matching_pair_char(ch) {
        let mut prev_probe = cursor;
        let prev_char = prev_probe.backward_char().then(|| prev_probe.char());
        if should_auto_close_after(ch, prev_char, next_char) {
            buffer.begin_user_action();
            let pair = format!("{ch}{close}");
            buffer.insert(&mut cursor, &pair);
            let mut inside = buffer.iter_at_mark(&buffer.get_insert());
            inside.backward_char();
            buffer.place_cursor(&inside);
            buffer.end_user_action();
            return true;
        }
    }

    false
}

fn handle_smart_backspace(buffer: &gtk::TextBuffer) -> bool {
    if buffer.has_selection() {
        return false;
    }
    let cursor = buffer.iter_at_mark(&buffer.get_insert());
    if cursor.is_start() || cursor.is_end() {
        return false;
    }
    let mut prev = cursor;
    if !prev.backward_char() {
        return false;
    }
    let open = prev.char();
    let close = cursor.char();
    if matching_pair_char(open) == Some(close) {
        let mut after = cursor;
        after.forward_char();
        buffer.begin_user_action();
        buffer.delete(&mut prev, &mut after);
        buffer.end_user_action();
        return true;
    }
    false
}

fn toggle_sql_comments(buffer: &gtk::TextBuffer) {
    let (sel_start, sel_end) = buffer.selection_bounds().unwrap_or_else(|| {
        let cursor = buffer.iter_at_mark(&buffer.get_insert());
        (cursor, cursor)
    });

    let start_line = sel_start.line();
    let mut end_line = sel_end.line();
    if sel_end.starts_line() && end_line > start_line {
        end_line -= 1;
    }

    let mut all_commented = true;
    for line in start_line..=end_line {
        let Some(line_start) = buffer.iter_at_line(line) else {
            continue;
        };
        let mut line_end = line_start;
        if !line_end.ends_line() {
            line_end.forward_to_line_end();
        }
        let text = buffer.text(&line_start, &line_end, false);
        let trimmed = text.trim_start();
        if !trimmed.is_empty() && !trimmed.starts_with("--") {
            all_commented = false;
            break;
        }
    }

    buffer.begin_user_action();
    for line in start_line..=end_line {
        let Some(line_start) = buffer.iter_at_line(line) else {
            continue;
        };
        let mut line_end = line_start;
        if !line_end.ends_line() {
            line_end.forward_to_line_end();
        }
        let text = buffer.text(&line_start, &line_end, false);
        let leading_ws = text.len() - text.trim_start().len();
        if text.trim().is_empty() && start_line != end_line {
            continue;
        }

        if all_commented {
            if let Some(rest) = text.trim_start().strip_prefix("-- ") {
                let _ = rest;
                let mut del_start = line_start;
                del_start.forward_chars(text[..leading_ws].chars().count() as i32);
                let mut del_end = del_start;
                del_end.forward_chars(3);
                buffer.delete(&mut del_start, &mut del_end);
            } else if text.trim_start().starts_with("--") {
                let mut del_start = line_start;
                del_start.forward_chars(text[..leading_ws].chars().count() as i32);
                let mut del_end = del_start;
                del_end.forward_chars(2);
                buffer.delete(&mut del_start, &mut del_end);
            }
        } else {
            let mut ins = line_start;
            ins.forward_chars(text[..leading_ws].chars().count() as i32);
            buffer.insert(&mut ins, "-- ");
        }
    }
    buffer.end_user_action();
}

const ERROR_MARK_CATEGORY: &str = "pg-error";
const ACTIVE_STMT_TAG: &str = "pg-active-statement";
const ACCENT_KW_TAG: &str = "pg-sql-accent-kw";

fn statement_char_spans(sql: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = sql.chars().collect();
    let len = chars.len();
    let mut spans = Vec::new();
    let mut stmt_start = 0usize;
    let mut i = 0usize;

    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut in_line_comment = false;
    let mut block_comment_depth = 0usize;
    let mut dollar_tag: Option<Vec<char>> = None;

    let trim_span = |start: usize, end: usize| -> Option<(usize, usize)> {
        let mut s = start;
        let mut e = end;
        while s < e && chars[s].is_whitespace() {
            s += 1;
        }
        while e > s && chars[e - 1].is_whitespace() {
            e -= 1;
        }
        (s < e).then_some((s, e))
    };

    while i < len {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();

        if in_line_comment {
            if ch == '\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }

        if block_comment_depth > 0 {
            if ch == '/' && next == Some('*') {
                block_comment_depth += 1;
                i += 2;
                continue;
            }
            if ch == '*' && next == Some('/') {
                block_comment_depth -= 1;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if let Some(ref tag) = dollar_tag {
            if ch == '$' && i + tag.len() <= len && chars[i..i + tag.len()] == tag[..] {
                i += tag.len();
                dollar_tag = None;
                continue;
            }
            i += 1;
            continue;
        }

        if in_single_quote {
            if ch == '\'' {
                if next == Some('\'') {
                    i += 2;
                    continue;
                }
                in_single_quote = false;
            }
            i += 1;
            continue;
        }

        if in_double_quote {
            if ch == '"' {
                if next == Some('"') {
                    i += 2;
                    continue;
                }
                in_double_quote = false;
            }
            i += 1;
            continue;
        }

        if ch == '-' && next == Some('-') {
            in_line_comment = true;
            i += 2;
            continue;
        }
        if ch == '/' && next == Some('*') {
            block_comment_depth = 1;
            i += 2;
            continue;
        }
        if ch == '\'' {
            in_single_quote = true;
            i += 1;
            continue;
        }
        if ch == '"' {
            in_double_quote = true;
            i += 1;
            continue;
        }
        if ch == '$' {
            let mut j = i + 1;
            while j < len && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j < len && chars[j] == '$' {
                dollar_tag = Some(chars[i..=j].to_vec());
                i = j + 1;
                continue;
            }
        }
        if ch == ';' {
            if let Some(span) = trim_span(stmt_start, i) {
                spans.push(span);
            }
            stmt_start = i + 1;
        }
        i += 1;
    }

    if let Some(span) = trim_span(stmt_start, len) {
        spans.push(span);
    }

    spans
}

fn statement_span_at_char_offset(sql: &str, cursor_offset: usize) -> Option<(usize, usize)> {
    let spans = statement_char_spans(sql);
    if spans.is_empty() {
        return None;
    }

    if let Some(&span) = spans
        .iter()
        .find(|&&(s, e)| cursor_offset >= s && cursor_offset <= e)
    {
        return Some(span);
    }

    // If the cursor is in whitespace or just after a semicolon, pick the nearest preceding statement.
    spans
        .iter()
        .rev()
        .find(|&&(s, _)| s <= cursor_offset)
        .copied()
        .or_else(|| spans.first().copied())
}

fn update_active_statement_highlight(buffer: &gtk::TextBuffer) {
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    buffer.remove_tag_by_name(ACTIVE_STMT_TAG, &start, &end);

    let full_text = buffer.text(&start, &end, false);
    let spans = statement_char_spans(&full_text);
    if spans.len() <= 1 {
        return;
    }

    let cursor = buffer.iter_at_mark(&buffer.get_insert());
    let cursor_offset = cursor.offset().max(0) as usize;
    if let Some((s, e)) = statement_span_at_char_offset(&full_text, cursor_offset) {
        let s_iter = buffer.iter_at_offset(s as i32);
        let e_iter = buffer.iter_at_offset(e as i32);
        buffer.apply_tag_by_name(ACTIVE_STMT_TAG, &s_iter, &e_iter);
    }
}

fn apply_active_stmt_tag_color(buffer: &gtk::TextBuffer, is_dark: bool, accent: gdk::RGBA) {
    let table = buffer.tag_table();
    let tag = table.lookup(ACTIVE_STMT_TAG).unwrap_or_else(|| {
        let t = gtk::TextTag::new(Some(ACTIVE_STMT_TAG));
        table.add(&t);
        t
    });
    let alpha = if is_dark { 0.06 } else { 0.055 };
    let rgba = gdk::RGBA::new(accent.red(), accent.green(), accent.blue(), alpha);
    tag.set_background_rgba(Some(&rgba));
}

fn apply_accent_kw_tag_color(buffer: &gtk::TextBuffer, accent: gdk::RGBA) {
    let table = buffer.tag_table();
    let tag = table.lookup(ACCENT_KW_TAG).unwrap_or_else(|| {
        let t = gtk::TextTag::new(Some(ACCENT_KW_TAG));
        t.set_weight(600);
        table.add(&t);
        t
    });
    tag.set_foreground_rgba(Some(&accent));
    tag.set_priority(table.size() - 1);
}

fn update_accent_keyword_highlight(buffer: &gtk::TextBuffer) {
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    buffer.remove_tag_by_name(ACCENT_KW_TAG, &start, &end);

    let full_text = buffer.text(&start, &end, false);
    let chars: Vec<char> = full_text.chars().collect();
    let len = chars.len();
    let mut i = 0usize;

    while i < len {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();

        // Line comment
        if ch == '-' && next == Some('-') {
            i += 2;
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if ch == '/' && next == Some('*') {
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Single-quoted string
        if ch == '\'' {
            i += 1;
            while i < len {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Double-quoted identifier
        if ch == '"' {
            i += 1;
            while i < len {
                if chars[i] == '"' {
                    if chars.get(i + 1) == Some(&'"') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Dollar-quoted literal
        if ch == '$' {
            let mut j = i + 1;
            while j < len && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j < len && chars[j] == '$' {
                let tag: Vec<char> = chars[i..=j].to_vec();
                i = j + 1;
                while i < len {
                    if chars[i] == '$' && i + tag.len() <= len && chars[i..i + tag.len()] == tag[..]
                    {
                        i += tag.len();
                        break;
                    }
                    i += 1;
                }
                continue;
            }
        }
        // Word
        if ch.is_ascii_alphabetic() || ch == '_' {
            let w_start = i;
            i += 1;
            while i < len && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[w_start..i].iter().collect();
            let upper = word.to_ascii_uppercase();
            if SQL_KEYWORDS.contains(&upper.as_str()) {
                let s_iter = buffer.iter_at_offset(w_start as i32);
                let e_iter = buffer.iter_at_offset(i as i32);
                buffer.apply_tag_by_name(ACCENT_KW_TAG, &s_iter, &e_iter);
            }
            continue;
        }

        i += 1;
    }
}

#[derive(Clone)]
pub struct SqlEditorController {
    source_view: sourceview5::View,
    source_buffer: sourceview5::Buffer,
    error_message: Rc<RefCell<Option<String>>>,
}

impl SqlEditorController {
    pub fn format_sql_buffer(&self) {
        let text_buffer: &gtk::TextBuffer = self.source_buffer.upcast_ref();
        let (mut start, mut end, is_selection) =
            if let Some((s, e)) = text_buffer.selection_bounds() {
                (s, e, true)
            } else {
                (text_buffer.start_iter(), text_buffer.end_iter(), false)
            };

        let raw = text_buffer.text(&start, &end, false).to_string();
        if raw.trim().is_empty() {
            return;
        }
        let formatted = format_sql(&raw);
        if formatted == raw {
            return;
        }

        text_buffer.begin_user_action();
        text_buffer.delete(&mut start, &mut end);
        text_buffer.insert(&mut start, &formatted);
        text_buffer.end_user_action();

        if !is_selection {
            let end_iter = text_buffer.end_iter();
            text_buffer.place_cursor(&end_iter);
        }
    }

    pub fn statement_at_cursor(&self) -> Option<String> {
        let text_buffer: &gtk::TextBuffer = self.source_buffer.upcast_ref();
        let full_text = text_buffer
            .text(&text_buffer.start_iter(), &text_buffer.end_iter(), false)
            .to_string();
        let cursor = text_buffer.iter_at_mark(&text_buffer.get_insert());
        let cursor_offset = cursor.offset().max(0) as usize;
        let (s, e) = statement_span_at_char_offset(&full_text, cursor_offset)?;
        let stmt: String = full_text.chars().skip(s).take(e - s).collect();
        let trimmed = stmt.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    pub fn clear_error_marker(&self) {
        *self.error_message.borrow_mut() = None;
        let text_buffer: &gtk::TextBuffer = self.source_buffer.upcast_ref();
        let start = text_buffer.start_iter();
        let end = text_buffer.end_iter();
        self.source_buffer
            .remove_source_marks(&start, &end, Some(ERROR_MARK_CATEGORY));
    }

    pub fn set_error_position(&self, executed_sql: &str, position_1based: u32, message: &str) {
        self.clear_error_marker();
        let text_buffer: &gtk::TextBuffer = self.source_buffer.upcast_ref();
        let full_text = text_buffer
            .text(&text_buffer.start_iter(), &text_buffer.end_iter(), false)
            .to_string();

        let base_char_offset = if full_text == executed_sql {
            0
        } else if let Some(byte_idx) = full_text.find(executed_sql) {
            full_text[..byte_idx].chars().count()
        } else {
            0
        };

        let rel_char_offset = position_1based.saturating_sub(1) as usize;
        let target_char_offset = base_char_offset.saturating_add(rel_char_offset);
        let mut iter = text_buffer.iter_at_offset(target_char_offset as i32);
        iter.set_line_offset(0);

        *self.error_message.borrow_mut() = Some(message.to_string());
        self.source_buffer
            .create_source_mark(None, ERROR_MARK_CATEGORY, &iter);

        let text_view: &gtk::TextView = self.source_view.upcast_ref();
        text_view.scroll_to_iter(&mut iter, 0.2, false, 0.0, 0.5);
    }
}

fn attach_find_replace_bar(
    editor_container: &gtk::Box,
    source_view: &sourceview5::View,
    source_buffer: &sourceview5::Buffer,
) -> (gtk::Revealer, gtk::Revealer, gtk::SearchEntry) {
    let settings = sourceview5::SearchSettings::new();
    settings.set_wrap_around(true);
    let context = sourceview5::SearchContext::new(source_buffer, Some(&settings));
    context.set_highlight(true);

    let search_revealer = gtk::Revealer::builder()
        .reveal_child(false)
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .build();

    let bar_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    bar_box.add_css_class("pg-editor-search-bar");

    let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let find_entry = gtk::SearchEntry::builder()
        .placeholder_text("Find in SQL…")
        .hexpand(true)
        .build();
    let count_label = gtk::Label::new(Some(""));
    count_label.add_css_class("dim-label");
    count_label.add_css_class("pg-search-count");

    let prev_btn = gtk::Button::builder()
        .icon_name("go-up-symbolic")
        .tooltip_text("Previous Match (Shift+Enter)")
        .build();
    prev_btn.add_css_class("flat");

    let next_btn = gtk::Button::builder()
        .icon_name("go-down-symbolic")
        .tooltip_text("Next Match (Enter)")
        .build();
    next_btn.add_css_class("flat");

    let case_btn = gtk::ToggleButton::builder()
        .label("Aa")
        .tooltip_text("Case Sensitive")
        .build();
    case_btn.add_css_class("flat");

    let replace_toggle = gtk::ToggleButton::builder()
        .icon_name("edit-find-replace-symbolic")
        .tooltip_text("Toggle Replace (Ctrl+H)")
        .build();
    replace_toggle.add_css_class("flat");

    let close_btn = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text("Close Search (Esc)")
        .build();
    close_btn.add_css_class("flat");

    find_row.append(&find_entry);
    find_row.append(&count_label);
    find_row.append(&prev_btn);
    find_row.append(&next_btn);
    find_row.append(&case_btn);
    find_row.append(&replace_toggle);
    find_row.append(&close_btn);
    bar_box.append(&find_row);

    let replace_revealer = gtk::Revealer::builder()
        .reveal_child(false)
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .build();
    let replace_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let replace_entry = gtk::Entry::builder()
        .placeholder_text("Replace with…")
        .hexpand(true)
        .build();
    let replace_btn = gtk::Button::with_label("Replace");
    let replace_all_btn = gtk::Button::with_label("Replace All");
    replace_row.append(&replace_entry);
    replace_row.append(&replace_btn);
    replace_row.append(&replace_all_btn);
    replace_revealer.set_child(Some(&replace_row));
    bar_box.append(&replace_revealer);

    search_revealer.set_child(Some(&bar_box));
    editor_container.prepend(&search_revealer);

    let text_buffer: gtk::TextBuffer = source_buffer.clone().upcast();
    let text_view: gtk::TextView = source_view.clone().upcast();

    let update_count_label = {
        let context = context.clone();
        let settings = settings.clone();
        let count_label = count_label.clone();
        let text_buffer = text_buffer.clone();
        move || {
            let query = settings.search_text().unwrap_or_default();
            if query.is_empty() {
                count_label.set_text("");
                return;
            }
            let total = context.occurrences_count();
            if total < 0 {
                count_label.set_text("…");
                return;
            }
            if total == 0 {
                count_label.set_text("No matches");
                return;
            }
            if let Some((start, end)) = text_buffer.selection_bounds() {
                let pos = context.occurrence_position(&start, &end);
                if pos > 0 {
                    count_label.set_text(&format!("{pos} of {total}"));
                    return;
                }
            }
            count_label.set_text(&format!("{total} matches"));
        }
    };

    let step_match = {
        let context = context.clone();
        let text_buffer = text_buffer.clone();
        let text_view = text_view.clone();
        let update_count = update_count_label.clone();
        move |forward: bool| {
            let (sel_start, sel_end) = text_buffer.selection_bounds().unwrap_or_else(|| {
                let c = text_buffer.iter_at_mark(&text_buffer.get_insert());
                (c, c)
            });

            let result = if forward {
                context.forward(&sel_end)
            } else {
                context.backward(&sel_start)
            };

            if let Some((mut m_start, m_end, _)) = result {
                text_buffer.select_range(&m_start, &m_end);
                text_view.scroll_to_iter(&mut m_start, 0.2, false, 0.0, 0.5);
            }
            update_count();
        }
    };

    {
        let settings = settings.clone();
        let update_count = update_count_label.clone();
        find_entry.connect_search_changed(move |entry| {
            let text = entry.text();
            if text.is_empty() {
                settings.set_search_text(None);
            } else {
                settings.set_search_text(Some(text.as_str()));
            }
            update_count();
        });
    }

    {
        let update_count = update_count_label.clone();
        context.connect_occurrences_count_notify(move |_| {
            update_count();
        });
    }

    {
        let settings = settings.clone();
        case_btn.connect_toggled(move |btn| {
            settings.set_case_sensitive(btn.is_active());
        });
    }

    {
        let replace_revealer = replace_revealer.clone();
        replace_toggle.connect_toggled(move |btn| {
            replace_revealer.set_reveal_child(btn.is_active());
        });
    }

    {
        let step = step_match.clone();
        next_btn.connect_clicked(move |_| step(true));
    }
    {
        let step = step_match.clone();
        prev_btn.connect_clicked(move |_| step(false));
    }

    {
        let context = context.clone();
        let text_buffer = text_buffer.clone();
        let replace_entry = replace_entry.clone();
        let step = step_match.clone();
        replace_btn.connect_clicked(move |_| {
            let replacement = replace_entry.text();
            if let Some((mut start, mut end)) = text_buffer.selection_bounds() {
                if context.occurrence_position(&start, &end) > 0 {
                    let _ = context.replace(&mut start, &mut end, replacement.as_str());
                }
            }
            step(true);
        });
    }

    {
        let context = context.clone();
        let replace_entry = replace_entry.clone();
        let update_count = update_count_label.clone();
        replace_all_btn.connect_clicked(move |_| {
            let replacement = replace_entry.text();
            let _ = context.replace_all(replacement.as_str());
            update_count();
        });
    }

    let close_search = {
        let search_revealer = search_revealer.clone();
        let replace_revealer = replace_revealer.clone();
        let replace_toggle = replace_toggle.clone();
        let text_view = text_view.clone();
        move || {
            search_revealer.set_reveal_child(false);
            replace_revealer.set_reveal_child(false);
            replace_toggle.set_active(false);
            text_view.grab_focus();
        }
    };

    {
        let close = close_search.clone();
        close_btn.connect_clicked(move |_| close());
    }

    {
        let find_key = gtk::EventControllerKey::new();
        let step = step_match.clone();
        let close = close_search.clone();
        find_key.connect_key_pressed(move |_, key, _, state| match key {
            gdk::Key::Escape => {
                close();
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                step(!state.contains(gdk::ModifierType::SHIFT_MASK));
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        find_entry.add_controller(find_key);
    }

    {
        let replace_key = gtk::EventControllerKey::new();
        let close = close_search;
        replace_key.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        replace_entry.add_controller(replace_key);
    }

    (search_revealer, replace_revealer, find_entry)
}

/// Attaches SQL syntax highlighting, style scheme syncing, Find/Replace, error markers, and autocomplete to `source_view`.
pub fn attach_sql_editor(
    editor_container: &gtk::Box,
    source_view: &sourceview5::View,
    catalog: SqlCompletionCatalog,
) -> SqlEditorController {
    install_completion_css();

    let source_buffer = source_view
        .buffer()
        .downcast::<sourceview5::Buffer>()
        .unwrap_or_else(|_| {
            let buf = sourceview5::Buffer::new(None);
            source_view.set_buffer(Some(&buf));
            buf
        });

    source_buffer.set_highlight_syntax(true);
    source_buffer.set_highlight_matching_brackets(true);
    if let Some(lang) = sourceview5::LanguageManager::default().language("sql") {
        source_buffer.set_language(Some(&lang));
    }
    apply_style_scheme(&source_buffer, adw::StyleManager::default().is_dark());

    let error_message: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let mark_attrs = sourceview5::MarkAttributes::new();
    mark_attrs.set_icon_name("dialog-error-symbolic");
    mark_attrs.set_background(&gdk::RGBA::new(0.88, 0.11, 0.14, 0.14));
    {
        let error_message = Rc::clone(&error_message);
        mark_attrs.connect_query_tooltip_text(move |_, _| {
            error_message.borrow().clone().unwrap_or_default()
        });
    }
    source_view.set_mark_attributes(ERROR_MARK_CATEGORY, &mark_attrs, 10);
    source_view.set_show_line_marks(true);

    let (search_revealer, replace_revealer, find_entry) =
        attach_find_replace_bar(editor_container, source_view, &source_buffer);

    let controller = SqlEditorController {
        source_view: source_view.clone(),
        source_buffer: source_buffer.clone(),
        error_message,
    };

    // Update GtkSourceView style scheme and active statement tint when switching between Light and Dark themes.
    let buf_for_theme = source_buffer.clone();
    let style_manager = adw::StyleManager::default();
    let text_view: &gtk::TextView = source_view.upcast_ref();
    let buffer: gtk::TextBuffer = source_buffer.upcast();
    let accent = style_manager.accent_color_rgba();
    apply_accent_kw_tag_color(&buffer, accent);
    apply_active_stmt_tag_color(&buffer, style_manager.is_dark(), accent);
    update_accent_keyword_highlight(&buffer);
    update_active_statement_highlight(&buffer);

    let text_buf_for_theme = buffer.clone();
    style_manager.connect_dark_notify(move |sm| {
        apply_style_scheme(&buf_for_theme, sm.is_dark());
        apply_active_stmt_tag_color(&text_buf_for_theme, sm.is_dark(), sm.accent_color_rgba());
    });

    let text_buf_for_accent = buffer.clone();
    style_manager.connect_accent_color_rgba_notify(move |sm| {
        let accent = sm.accent_color_rgba();
        apply_accent_kw_tag_color(&text_buf_for_accent, accent);
        apply_active_stmt_tag_color(&text_buf_for_accent, sm.is_dark(), accent);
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

    // Cleanly unparent popover before View destruction to avoid GTK warnings.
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

            buffer.begin_user_action();
            buffer.delete(&mut start, &mut cursor);
            let is_func = insert_text.ends_with("()");
            buffer.insert(&mut start, &insert_text);
            if is_func {
                let mut inside = buffer.iter_at_mark(&buffer.get_insert());
                inside.backward_char();
                buffer.place_cursor(&inside);
            }
            buffer.end_user_action();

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
            let ctx = current_word_context(&buffer);
            if !force_show && ctx.qualifier.is_none() && ctx.prefix.len() < 2 {
                popover.popdown();
                return;
            }

            let items = catalog.suggestions(
                &ctx.prefix,
                ctx.expect_relation,
                ctx.qualifier.as_deref(),
                &ctx.aliases,
            );
            if items.is_empty() {
                popover.popdown();
                return;
            }

            while let Some(child) = list_box.first_child() {
                list_box.remove(&child);
            }

            let prefix_chars = ctx.prefix.chars().count();
            let word_start = ctx.word_start;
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
            let (wx, wy) =
                text_view.buffer_to_window_coords(gtk::TextWindowType::Widget, rect.x(), rect.y());
            popover.set_pointing_to(Some(&gdk::Rectangle::new(
                wx.max(4),
                wy,
                rect.width().max(1),
                rect.height().max(18),
            )));
            popover.popup();
        }
    };

    // Clear error markers, update accent keywords & active statement highlight, and refresh autocomplete on buffer changes.
    {
        let refresh = refresh_autocomplete.clone();
        let ctrl = controller.clone();
        buffer.connect_changed(move |buf| {
            ctrl.clear_error_marker();
            update_accent_keyword_highlight(buf);
            update_active_statement_highlight(buf);
            refresh(false);
        });
    }

    buffer.connect_mark_set(|buf, _, mark| {
        if mark.name().as_deref() == Some("insert") {
            update_active_statement_highlight(buf);
        }
    });

    // Keyboard navigation for autocomplete, Find/Replace (`Ctrl+F`/`Ctrl+H`), and comments (`Ctrl+/`).
    let key_ctrl = gtk::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let buffer = buffer.clone();
        let popover = popover.clone();
        let list_box = list_box.clone();
        let accept = accept_completion.clone();
        let refresh = refresh_autocomplete.clone();
        let search_revealer = search_revealer.clone();
        let replace_revealer = replace_revealer.clone();
        let find_entry = find_entry.clone();
        let ctrl_for_format = controller.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, state| {
            if state.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::space {
                refresh(true);
                return glib::Propagation::Stop;
            }

            if state.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::slash {
                toggle_sql_comments(&buffer);
                return glib::Propagation::Stop;
            }

            if state.contains(gdk::ModifierType::ALT_MASK)
                && state.contains(gdk::ModifierType::SHIFT_MASK)
                && matches!(key, gdk::Key::f | gdk::Key::F)
            {
                ctrl_for_format.format_sql_buffer();
                return glib::Propagation::Stop;
            }

            if state.contains(gdk::ModifierType::CONTROL_MASK)
                && matches!(key, gdk::Key::f | gdk::Key::F | gdk::Key::h | gdk::Key::H)
            {
                if let Some((sel_start, sel_end)) = buffer.selection_bounds() {
                    let selected = buffer.text(&sel_start, &sel_end, false);
                    if !selected.is_empty() && !selected.contains('\n') {
                        find_entry.set_text(selected.as_str());
                    }
                }
                search_revealer.set_reveal_child(true);
                if matches!(key, gdk::Key::h | gdk::Key::H) {
                    replace_revealer.set_reveal_child(true);
                }
                find_entry.grab_focus();
                find_entry.select_region(0, -1);
                return glib::Propagation::Stop;
            }

            if !popover.is_visible() {
                if !state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK)
                {
                    if key == gdk::Key::BackSpace && handle_smart_backspace(&buffer) {
                        return glib::Propagation::Stop;
                    }
                    if let Some(ch) = key.to_unicode() {
                        if matches!(ch, '(' | '[' | '{' | ')' | ']' | '}' | '\'' | '"')
                            && handle_auto_pair(&buffer, ch)
                        {
                            return glib::Propagation::Stop;
                        }
                    }
                }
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
    controller
}

struct WordContext {
    prefix: String,
    word_start: gtk::TextIter,
    expect_relation: bool,
    qualifier: Option<String>,
    aliases: HashMap<String, String>,
}

fn extract_table_aliases(sql: &str) -> HashMap<String, String> {
    let mut aliases = HashMap::new();
    let tokens: Vec<&str> = sql
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | ';'))
        .filter(|t| !t.is_empty())
        .collect();

    let mut i = 0;
    while i + 1 < tokens.len() {
        let kw = tokens[i].to_ascii_uppercase();
        if matches!(kw.as_str(), "FROM" | "JOIN" | "UPDATE") {
            let table = tokens[i + 1].to_ascii_lowercase();
            let mut alias_idx = i + 2;
            if alias_idx < tokens.len() && tokens[alias_idx].eq_ignore_ascii_case("AS") {
                alias_idx += 1;
            }
            if alias_idx < tokens.len() {
                let candidate = tokens[alias_idx];
                let upper = candidate.to_ascii_uppercase();
                if !SQL_KEYWORDS.contains(&upper.as_str())
                    && candidate
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    aliases.insert(candidate.to_ascii_lowercase(), table);
                }
            }
        }
        i += 1;
    }
    aliases
}

fn current_word_context(buffer: &gtk::TextBuffer) -> WordContext {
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

    let mut qualifier = None;
    let mut dot_probe = start;
    if dot_probe.backward_char() && dot_probe.char() == '.' {
        let mut q_start = dot_probe;
        while q_start.backward_char() {
            let ch = q_start.char();
            if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.') {
                q_start.forward_char();
                break;
            }
        }
        let q = buffer.text(&q_start, &dot_probe, false).to_string();
        if !q.is_empty() {
            qualifier = Some(q);
        }
    }

    let buf_start = buffer.start_iter();
    let buf_end = buffer.end_iter();
    let before = buffer.text(&buf_start, &start, false);
    let full_sql = buffer.text(&buf_start, &buf_end, false);

    let prev_word = before
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .rev()
        .find(|w| !w.is_empty())
        .map(|w| w.to_ascii_uppercase());

    let expect_relation = qualifier.is_none()
        && matches!(
            prev_word.as_deref(),
            Some("FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE")
        );

    let aliases = extract_table_aliases(&full_sql);

    WordContext {
        prefix,
        word_start: start,
        expect_relation,
        qualifier,
        aliases,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SqlToken {
    Word(String),
    Literal(String),
    LineComment(String),
    Punct(char),
    Op(String),
}

fn tokenize_sql_for_format(sql: &str) -> Vec<SqlToken> {
    let chars: Vec<char> = sql.chars().collect();
    let len = chars.len();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < len {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();

        if ch.is_whitespace() {
            i += 1;
            continue;
        }

        // Line comment
        if ch == '-' && next == Some('-') {
            let start = i;
            i += 2;
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            let comment: String = chars[start..i].iter().collect();
            tokens.push(SqlToken::LineComment(comment));
            continue;
        }

        // Block comment
        if ch == '/' && next == Some('*') {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            let comment: String = chars[start..i].iter().collect();
            tokens.push(SqlToken::Literal(comment));
            continue;
        }

        // Single-quoted string
        if ch == '\'' {
            let start = i;
            i += 1;
            while i < len {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            let lit: String = chars[start..i].iter().collect();
            tokens.push(SqlToken::Literal(lit));
            continue;
        }

        // Double-quoted identifier
        if ch == '"' {
            let start = i;
            i += 1;
            while i < len {
                if chars[i] == '"' {
                    if chars.get(i + 1) == Some(&'"') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            let lit: String = chars[start..i].iter().collect();
            tokens.push(SqlToken::Literal(lit));
            continue;
        }

        // Dollar-quoted literal ($tag$...$tag$)
        if ch == '$' {
            let mut j = i + 1;
            while j < len && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j < len && chars[j] == '$' {
                let tag: Vec<char> = chars[i..=j].to_vec();
                let start = i;
                i = j + 1;
                while i < len {
                    if chars[i] == '$' && i + tag.len() <= len && chars[i..i + tag.len()] == tag[..]
                    {
                        i += tag.len();
                        break;
                    }
                    i += 1;
                }
                let lit: String = chars[start..i].iter().collect();
                tokens.push(SqlToken::Literal(lit));
                continue;
            }
        }

        // Punctuation
        if matches!(ch, '(' | ')' | ',' | ';' | '.') {
            tokens.push(SqlToken::Punct(ch));
            i += 1;
            continue;
        }

        // Word / number
        if ch.is_ascii_alphanumeric() || ch == '_' {
            let start = i;
            i += 1;
            while i < len && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            tokens.push(SqlToken::Word(word));
            continue;
        }

        // Multi-char operators
        if let Some(n) = next {
            let two: String = [ch, n].iter().collect();
            if matches!(
                two.as_str(),
                "::" | ">=" | "<=" | "<>" | "!=" | "||" | "->" | "->>" | "#>" | "#>>"
            ) {
                if two == "->" && chars.get(i + 2) == Some(&'>') {
                    tokens.push(SqlToken::Op("->>".into()));
                    i += 3;
                    continue;
                }
                tokens.push(SqlToken::Op(two));
                i += 2;
                continue;
            }
        }

        tokens.push(SqlToken::Op(ch.to_string()));
        i += 1;
    }

    tokens
}

/// Formats SQL queries with uppercase keywords and aligned major clauses while preserving
/// string literals, quoted identifiers, comments, and dollar-quoted blocks.
pub fn format_sql(sql: &str) -> String {
    let tokens = tokenize_sql_for_format(sql);
    if tokens.is_empty() {
        return String::new();
    }

    let is_kw = |w: &str| -> bool {
        let up = w.to_ascii_uppercase();
        SQL_KEYWORDS.contains(&up.as_str())
            || matches!(
                up.as_str(),
                "COUNT" | "SUM" | "AVG" | "MIN" | "MAX" | "COALESCE" | "NULLIF" | "CAST"
            )
    };

    let mut out = String::new();
    let mut base_indent: usize = 0;
    let mut in_select_list = false;
    let mut paren_stack: Vec<bool> = Vec::new(); // true if subquery/indented paren
    let mut prev_was_dot_or_cast = false;
    let mut prev_was_open_paren = false;
    let mut prev_was_newline = true;
    let mut prev_word_upper: Option<String> = None;

    let push_indent = |buf: &mut String, levels: usize| {
        for _ in 0..levels {
            buf.push_str("  ");
        }
    };

    let mut i = 0;
    while i < tokens.len() {
        let tok = &tokens[i];

        // Check for multi-word major clauses
        if let SqlToken::Word(w1) = tok {
            let u1 = w1.to_ascii_uppercase();
            let u2 = match tokens.get(i + 1) {
                Some(SqlToken::Word(w2)) => Some(w2.to_ascii_uppercase()),
                _ => None,
            };
            let u3 = match tokens.get(i + 2) {
                Some(SqlToken::Word(w3)) => Some(w3.to_ascii_uppercase()),
                _ => None,
            };

            let multi_clause: Option<(&str, usize)> =
                match (u1.as_str(), u2.as_deref(), u3.as_deref()) {
                    ("LEFT" | "RIGHT" | "FULL", Some("OUTER"), Some("JOIN")) => Some((
                        match u1.as_str() {
                            "LEFT" => "LEFT OUTER JOIN",
                            "RIGHT" => "RIGHT OUTER JOIN",
                            _ => "FULL OUTER JOIN",
                        },
                        3,
                    )),
                    ("LEFT" | "RIGHT" | "INNER" | "FULL" | "CROSS", Some("JOIN"), _) => Some((
                        match u1.as_str() {
                            "LEFT" => "LEFT JOIN",
                            "RIGHT" => "RIGHT JOIN",
                            "INNER" => "INNER JOIN",
                            "FULL" => "FULL JOIN",
                            _ => "CROSS JOIN",
                        },
                        2,
                    )),
                    ("GROUP", Some("BY"), _) => Some(("GROUP BY", 2)),
                    ("ORDER", Some("BY"), _) => Some(("ORDER BY", 2)),
                    ("UNION", Some("ALL"), _) => Some(("UNION ALL", 2)),
                    ("INSERT", Some("INTO"), _) => Some(("INSERT INTO", 2)),
                    ("DELETE", Some("FROM"), _) => Some(("DELETE FROM", 2)),
                    ("ON", Some("CONFLICT"), _) => Some(("ON CONFLICT", 2)),
                    _ => None,
                };

            if let Some((clause, consumed)) = multi_clause {
                in_select_list = false;
                if !prev_was_newline {
                    out.push('\n');
                    push_indent(&mut out, base_indent);
                }
                out.push_str(clause);
                prev_was_newline = false;
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = Some(clause.to_string());
                i += consumed;
                continue;
            }

            let is_major_clause = matches!(
                u1.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "HAVING"
                    | "LIMIT"
                    | "OFFSET"
                    | "VALUES"
                    | "SET"
                    | "RETURNING"
                    | "JOIN"
                    | "UNION"
                    | "INTERSECT"
                    | "EXCEPT"
                    | "UPDATE"
                    | "WITH"
            );

            let is_sub_clause =
                matches!(u1.as_str(), "AND" | "OR" | "ON") && paren_stack.is_empty();

            if is_major_clause {
                in_select_list = u1 == "SELECT";
                if !prev_was_newline {
                    out.push('\n');
                    push_indent(&mut out, base_indent);
                }
                out.push_str(&u1);
                if u1 == "SELECT" {
                    // Put first select item on next indented line if there are commas at top level
                    // or keep inline if simple; keeping inline is clean and compact unless comma appears.
                }
                prev_was_newline = false;
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = Some(u1);
                i += 1;
                continue;
            }

            if is_sub_clause {
                in_select_list = false;
                if !prev_was_newline {
                    out.push('\n');
                    push_indent(&mut out, base_indent + 1);
                }
                out.push_str(&u1);
                prev_was_newline = false;
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = Some(u1);
                i += 1;
                continue;
            }

            let formatted_word = if is_kw(w1) { u1.clone() } else { w1.clone() };
            if !prev_was_newline && !prev_was_dot_or_cast && !prev_was_open_paren {
                out.push(' ');
            }
            out.push_str(&formatted_word);
            prev_was_newline = false;
            prev_was_dot_or_cast = false;
            prev_was_open_paren = false;
            prev_word_upper = Some(u1);
            i += 1;
            continue;
        }

        match tok {
            SqlToken::Literal(lit) => {
                if !prev_was_newline && !prev_was_dot_or_cast && !prev_was_open_paren {
                    out.push(' ');
                }
                out.push_str(lit);
                prev_was_newline = false;
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = None;
            }
            SqlToken::LineComment(comment) => {
                if !prev_was_newline {
                    out.push(' ');
                }
                out.push_str(comment);
                out.push('\n');
                if i + 1 < tokens.len() {
                    push_indent(&mut out, base_indent);
                }
                prev_was_newline = true;
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = None;
            }
            SqlToken::Punct('.') => {
                out.push('.');
                prev_was_dot_or_cast = true;
                prev_was_newline = false;
                prev_was_open_paren = false;
                prev_word_upper = None;
            }
            SqlToken::Punct(',') => {
                out.push(',');
                if in_select_list && paren_stack.is_empty() {
                    out.push('\n');
                    push_indent(&mut out, base_indent + 1);
                    prev_was_newline = true;
                } else {
                    prev_was_newline = false;
                }
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = None;
            }
            SqlToken::Punct(';') => {
                out.push(';');
                in_select_list = false;
                base_indent = 0;
                paren_stack.clear();
                if i + 1 < tokens.len() {
                    out.push_str("\n\n");
                }
                prev_was_newline = true;
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = None;
            }
            SqlToken::Punct('(') => {
                let is_subquery = matches!(
                    tokens.get(i + 1),
                    Some(SqlToken::Word(w)) if w.eq_ignore_ascii_case("SELECT") || w.eq_ignore_ascii_case("WITH")
                );
                let is_func_call = prev_word_upper.as_deref().is_some_and(|w| {
                    !is_kw(w)
                        || matches!(
                            w,
                            "COUNT"
                                | "SUM"
                                | "AVG"
                                | "MIN"
                                | "MAX"
                                | "COALESCE"
                                | "NULLIF"
                                | "CAST"
                        )
                });

                if !prev_was_newline && !prev_was_open_paren && !is_func_call {
                    out.push(' ');
                }
                out.push('(');
                if is_subquery {
                    base_indent += 1;
                    out.push('\n');
                    push_indent(&mut out, base_indent);
                    paren_stack.push(true);
                    prev_was_newline = true;
                } else {
                    paren_stack.push(false);
                    prev_was_newline = false;
                }
                prev_was_open_paren = true;
                prev_was_dot_or_cast = false;
                prev_word_upper = None;
            }
            SqlToken::Punct(')') => {
                let was_subquery = paren_stack.pop().unwrap_or(false);
                if was_subquery {
                    base_indent = base_indent.saturating_sub(1);
                    out.push('\n');
                    push_indent(&mut out, base_indent);
                }
                out.push(')');
                prev_was_newline = false;
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = None;
            }
            SqlToken::Op(op) if op == "::" => {
                out.push_str("::");
                prev_was_dot_or_cast = true;
                prev_was_newline = false;
                prev_was_open_paren = false;
                prev_word_upper = None;
            }
            SqlToken::Op(op) => {
                if !prev_was_newline && !prev_was_open_paren {
                    out.push(' ');
                }
                out.push_str(op);
                prev_was_newline = false;
                prev_was_dot_or_cast = false;
                prev_was_open_paren = false;
                prev_word_upper = None;
            }
            SqlToken::Punct(_) | SqlToken::Word(_) => {}
        }

        i += 1;
    }

    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::{
        extract_table_aliases, format_sql, matching_pair_char, resolve_style_scheme_id,
        should_auto_close_after, statement_span_at_char_offset, CompletionKind,
        SqlCompletionCatalog,
    };
    use std::collections::HashMap;

    #[test]
    fn selects_adwaita_style_scheme_for_theme() {
        assert_eq!(resolve_style_scheme_id(false), "Adwaita");
        assert_eq!(resolve_style_scheme_id(true), "Adwaita-dark");
    }

    #[test]
    fn completion_catalog_prioritizes_relations_after_from() {
        let catalog = SqlCompletionCatalog::new();
        catalog.set_schemas(vec!["public".into()]);
        catalog.set_relations(vec!["public.users".into(), "users".into()]);

        let suggestions = catalog.suggestions("us", true, None, &HashMap::new());
        assert!(suggestions.iter().any(|item| item.label == "users"));
    }

    #[test]
    fn completion_catalog_suggests_columns_for_qualified_table_and_alias() {
        let catalog = SqlCompletionCatalog::new();
        catalog.set_columns(vec![
            ("public".into(), "users".into(), "id".into()),
            ("public".into(), "users".into(), "email".into()),
            ("public".into(), "orders".into(), "total".into()),
        ]);

        let aliases = extract_table_aliases(
            "SELECT u. FROM public.users u JOIN orders o ON o.user_id = u.id",
        );
        assert_eq!(aliases.get("u").map(String::as_str), Some("public.users"));

        let direct = catalog.suggestions("em", false, Some("users"), &aliases);
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].label, "email");
        assert_eq!(direct[0].kind, CompletionKind::Column);

        let via_alias = catalog.suggestions("", false, Some("u"), &aliases);
        assert!(via_alias.iter().any(|item| item.label == "id"));
        assert!(via_alias.iter().any(|item| item.label == "email"));
        assert!(!via_alias.iter().any(|item| item.label == "total"));
    }

    #[test]
    fn statement_span_finds_statement_at_cursor_across_semicolons_and_dollar_quotes() {
        let sql = "SELECT 1;\nDO $$ BEGIN PERFORM 'a;b'; END $$;\nSELECT 2;";
        let second_start = sql.find("DO $$").unwrap();
        let (s, e) = statement_span_at_char_offset(sql, second_start + 12).unwrap();
        let picked: String = sql.chars().skip(s).take(e - s).collect();
        assert_eq!(picked, "DO $$ BEGIN PERFORM 'a;b'; END $$");

        let third_start = sql.find("SELECT 2").unwrap();
        let (s3, e3) = statement_span_at_char_offset(sql, third_start + 2).unwrap();
        let picked3: String = sql.chars().skip(s3).take(e3 - s3).collect();
        assert_eq!(picked3, "SELECT 2");
    }

    #[test]
    fn format_sql_uppercases_keywords_aligns_clauses_and_preserves_literals() {
        let input = "select u.id, u.email from public.users u where u.name = 'select from' and u.active = true order by u.id desc limit 10;";
        let formatted = format_sql(input);
        assert_eq!(
            formatted,
            "SELECT u.id,\n  u.email\nFROM public.users u\nWHERE u.name = 'select from'\n  AND u.active = TRUE\nORDER BY u.id DESC\nLIMIT 10;"
        );
    }

    #[test]
    fn format_sql_preserves_dollar_quotes_and_comments() {
        let input = "select $$from where$$ as body; -- keep comment\nselect 1;";
        let formatted = format_sql(input);
        assert!(formatted.contains("$$from where$$"));
        assert!(formatted.contains("-- keep comment"));
        assert!(formatted.contains("SELECT 1;"));
    }

    #[test]
    fn auto_bracket_completion_rules_match_pairs_and_context() {
        assert_eq!(matching_pair_char('('), Some(')'));
        assert_eq!(matching_pair_char('['), Some(']'));
        assert_eq!(matching_pair_char('{'), Some('}'));
        assert_eq!(matching_pair_char('\''), Some('\''));
        assert_eq!(matching_pair_char('"'), Some('"'));

        assert!(should_auto_close_after('(', Some('t'), None));
        assert!(should_auto_close_after('(', Some(' '), Some(')')));
        assert!(!should_auto_close_after('(', Some(' '), Some('a')));
        assert!(!should_auto_close_after('\'', Some('n'), Some(' ')));
        assert!(should_auto_close_after('\'', Some('='), Some(';')));
    }
}
