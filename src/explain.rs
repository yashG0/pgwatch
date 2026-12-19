/* explain.rs
 *
 * EXPLAIN (ANALYZE, BUFFERS) summary strip and plan tree visualization.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use gtk::prelude::*;
use pgwatch_core::{ExplainPlan, ExplainPlanNode};

pub(crate) fn format_plan_value(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.2}"))
        .unwrap_or_else(|| "n/a".to_string())
}

pub(crate) fn count_plan_nodes(node: &ExplainPlanNode) -> usize {
    1 + node.children.iter().map(count_plan_nodes).sum::<usize>()
}

pub(crate) fn plan_node_runtime_fraction(node: &ExplainPlanNode, total_ms: f64) -> Option<f64> {
    if total_ms <= 0.0 {
        return None;
    }
    let node_ms = node.actual_total_time_ms?;
    let loops = node.actual_loops.unwrap_or(1.0).max(1.0);
    Some(((node_ms * loops) / total_ms).clamp(0.0, 1.0))
}

pub(crate) fn format_plan_count(value: Option<f64>) -> String {
    match value {
        Some(v) if (v - v.round()).abs() < 0.005 => format!("{:.0}", v.round()),
        Some(v) => format!("{v:.2}"),
        None => "n/a".to_string(),
    }
}

pub(crate) fn build_plan_node_widget(
    node: &ExplainPlanNode,
    depth: usize,
    total_ms: f64,
) -> gtk::Expander {
    let mut title = node.node_type.clone();
    if let Some(join_type) = &node.join_type {
        title = format!("{join_type} {title}");
    }
    if let Some(relation) = &node.relation_name {
        title.push_str(&format!(" on {relation}"));
    }
    if let Some(alias) = &node.alias {
        if node.relation_name.as_deref() != Some(alias) {
            title.push_str(&format!(" ({alias})"));
        }
    }

    let mut details = Vec::new();
    match (node.actual_rows, node.estimated_rows) {
        (Some(actual), Some(estimated)) => details.push(format!(
            "Rows: {} actual / {} est.",
            format_plan_count(Some(actual)),
            format_plan_count(Some(estimated))
        )),
        (Some(actual), None) => {
            details.push(format!("Rows: {} actual", format_plan_count(Some(actual))))
        }
        (None, Some(estimated)) => details.push(format!(
            "Rows: {} est.",
            format_plan_count(Some(estimated))
        )),
        (None, None) => {}
    }
    if let Some(time) = node.actual_total_time_ms {
        details.push(format!("Time: {time:.2} ms"));
    }
    if let Some(loops) = node.actual_loops {
        details.push(format!("Loops: {}", format_plan_count(Some(loops))));
    }
    if let Some(cost) = node.total_cost {
        details.push(format!("Cost: {cost:.2}"));
    }
    if node.shared_hit_blocks.is_some() || node.shared_read_blocks.is_some() {
        details.push(format!(
            "Buffers: {} hit / {} read",
            node.shared_hit_blocks.unwrap_or_default(),
            node.shared_read_blocks.unwrap_or_default()
        ));
    }

    let expander = gtk::Expander::new(None);
    expander.set_expanded(depth == 0);
    expander.set_hexpand(true);
    expander.add_css_class("pg-plan-node");

    let header_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    header_box.set_hexpand(true);
    header_box.set_margin_top(2);
    header_box.set_margin_bottom(2);
    let title_lbl = gtk::Label::new(Some(&title));
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title_lbl.add_css_class("heading");
    header_box.append(&title_lbl);

    if let Some(frac) = plan_node_runtime_fraction(node, total_ms) {
        let pct = frac * 100.0;
        let bar = gtk::ProgressBar::new();
        bar.set_fraction(frac);
        bar.set_valign(gtk::Align::Center);
        bar.set_size_request(110, -1);
        bar.add_css_class("pg-plan-progress");
        bar.set_tooltip_text(Some(&format!("{pct:.1}% of total execution time")));
        header_box.append(&bar);

        let pct_pill = gtk::Label::new(Some(&format!("{pct:.1}%")));
        pct_pill.add_css_class("pg-pill");
        if frac >= 0.5 {
            pct_pill.add_css_class("pg-pill-error");
        } else if frac >= 0.2 {
            pct_pill.add_css_class("pg-pill-warning");
        } else {
            pct_pill.add_css_class("pg-pill-accent");
        }
        header_box.append(&pct_pill);
    }
    expander.set_label_widget(Some(&header_box));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_start(14);
    content.set_margin_end(4);
    content.set_margin_top(8);
    content.set_margin_bottom(4);
    if !details.is_empty() {
        let details_label = gtk::Label::new(Some(&details.join("  ·  ")));
        details_label.set_xalign(0.0);
        details_label.set_wrap(true);
        details_label.set_selectable(true);
        details_label.add_css_class("dim-label");
        details_label.add_css_class("monospace");
        content.append(&details_label);
    }

    let estimate_differs =
        node.actual_rows
            .zip(node.estimated_rows)
            .is_some_and(|(actual, estimated)| {
                estimated > 0.0 && (actual / estimated >= 10.0 || actual / estimated <= 0.1)
            });
    if estimate_differs {
        let badge = gtk::Label::new(Some("Actual rows differ from estimate by 10x or more"));
        badge.set_xalign(0.0);
        badge.set_halign(gtk::Align::Start);
        badge.add_css_class("pg-pill");
        badge.add_css_class("pg-pill-warning");
        content.append(&badge);
    }
    if node.node_type.contains("Seq Scan") {
        let badge = gtk::Label::new(Some(
            "Sequential scan observed; not by itself a recommendation",
        ));
        badge.set_xalign(0.0);
        badge.add_css_class("dim-label");
        content.append(&badge);
    }
    if node.actual_total_time_ms.is_some_and(|time| time >= 100.0) {
        let badge = gtk::Label::new(Some("Node took at least 100 ms per loop"));
        badge.set_xalign(0.0);
        badge.set_halign(gtk::Align::Start);
        badge.add_css_class("pg-pill");
        badge.add_css_class("pg-pill-warning");
        content.append(&badge);
    }

    for child in &node.children {
        let child_widget = build_plan_node_widget(child, depth + 1, total_ms);
        content.append(&child_widget);
    }
    expander.set_child(Some(&content));
    expander
}

pub(crate) fn build_plan_summary_chip(title: &str, value: &str) -> gtk::Box {
    let chip = gtk::Box::new(gtk::Orientation::Vertical, 2);
    chip.set_hexpand(true);
    let title_lbl = gtk::Label::new(Some(title));
    title_lbl.set_xalign(0.0);
    title_lbl.add_css_class("dim-label");
    let val_lbl = gtk::Label::new(Some(value));
    val_lbl.set_xalign(0.0);
    val_lbl.add_css_class("heading");
    val_lbl.add_css_class("monospace");
    chip.append(&title_lbl);
    chip.append(&val_lbl);
    chip
}

pub(crate) fn build_plan_table(plan: &ExplainPlan) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 12);
    container.set_hexpand(true);
    container.set_halign(gtk::Align::Fill);
    container.set_margin_top(14);
    container.set_margin_bottom(14);
    container.set_margin_start(16);
    container.set_margin_end(16);

    let total_ms = plan
        .execution_time_ms
        .or(plan.root.actual_total_time_ms)
        .unwrap_or(0.0);
    let node_count = count_plan_nodes(&plan.root);
    let root_rows = plan
        .root
        .actual_rows
        .or(plan.root.estimated_rows)
        .map(|r| format!("{r:.0}"))
        .unwrap_or_else(|| "n/a".to_string());

    let summary_strip = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    summary_strip.add_css_class("pg-plan-node");
    summary_strip.set_hexpand(true);
    let summary_inner = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    summary_inner.set_margin_top(6);
    summary_inner.set_margin_bottom(6);
    summary_inner.set_margin_start(6);
    summary_inner.set_margin_end(6);
    summary_inner.set_hexpand(true);
    summary_inner.append(&build_plan_summary_chip(
        "Execution Time",
        &format!("{} ms", format_plan_value(plan.execution_time_ms)),
    ));
    summary_inner.append(&build_plan_summary_chip(
        "Planning Time",
        &format!("{} ms", format_plan_value(plan.planning_time_ms)),
    ));
    summary_inner.append(&build_plan_summary_chip("Total Rows", &root_rows));
    summary_inner.append(&build_plan_summary_chip(
        "Plan Nodes",
        &node_count.to_string(),
    ));

    let info_icon = gtk::Image::from_icon_name("dialog-information-symbolic");
    info_icon.add_css_class("dim-label");
    info_icon.set_valign(gtk::Align::Center);
    info_icon.set_tooltip_text(Some(
        "Estimated costs and rows come from the planner; actual rows and timings come from EXPLAIN ANALYZE.",
    ));
    summary_inner.append(&info_icon);

    summary_strip.append(&summary_inner);
    container.append(&summary_strip);
    container.append(&build_plan_node_widget(&plan.root, 0, total_ms));
    container
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explain_node_runtime_fraction_handles_loops_and_bounds() {
        let node = ExplainPlanNode {
            node_type: "Index Scan".into(),
            relation_name: Some("users".into()),
            alias: None,
            join_type: None,
            estimated_rows: Some(10.0),
            actual_rows: Some(10.0),
            total_cost: Some(5.0),
            actual_total_time_ms: Some(12.5),
            actual_loops: Some(4.0),
            shared_hit_blocks: None,
            shared_read_blocks: None,
            children: vec![],
        };
        assert_eq!(plan_node_runtime_fraction(&node, 100.0), Some(0.5));
        assert_eq!(plan_node_runtime_fraction(&node, 25.0), Some(1.0));
        assert_eq!(plan_node_runtime_fraction(&node, 0.0), None);
    }
}
