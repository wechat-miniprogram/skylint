//! 对比结果的终端渲染。
//!
//! 先说清「比了什么、排掉了什么」，再列差异。没有对账，读者无法判断「差异少」是真
//! 的接近，还是数据被排掉了；没有「未参与比较」那一节，被跳过的属性会静默消失。

use std::fmt::Write;

use super::compare::{Comparison, PageDiff, PropertyDiff};

/// 单页最多列多少条差异属性。
pub fn text(comparison: &Comparison, top: usize) -> String {
    let mut out = String::new();

    if comparison.pages.is_empty() {
        let _ = writeln!(out, "没有可配对的页面（两端没有同名 page 的快照）。");
    }
    for page in &comparison.pages {
        render_page(&mut out, page, top);
    }
    for unpaired in &comparison.unpaired_pages {
        let _ = writeln!(
            out,
            "{}：只有 {} 侧的快照（{} 个节点），无法比较",
            unpaired.page, unpaired.renderer, unpaired.nodes
        );
    }

    if comparison.comparable() == 0 {
        let _ = writeln!(
            out,
            "\n没有可比节点：配对上的节点全部被排除，或一条路径都没对上。\
             先看上面的排除计数与「注意」。"
        );
        return out;
    }

    let _ = writeln!(
        out,
        "\n共 {} 处属性差异，其中 {} 处是引擎默认值，{} 处需要看代码。",
        comparison.differing(),
        comparison.differing() - comparison.unexplained(),
        comparison.unexplained()
    );
    out
}

fn render_page(out: &mut String, page: &PageDiff, top: usize) {
    let _ = writeln!(
        out,
        "\n{}  skyline {} / webview {} 节点，配对 {}，可比 {}",
        page.page, page.skyline_nodes, page.webview_nodes, page.paired, page.comparable
    );

    let excluded = &page.excluded;
    if excluded.total() > 0 {
        let _ = writeln!(
            out,
            "  排除：未配对 {}/{}、class 不一致 {}、未渲染子树 {}、脏子树 {}",
            excluded.unmatched_skyline,
            excluded.unmatched_webview,
            excluded.class_mismatch,
            excluded.hidden,
            excluded.under_dirty
        );
    }
    for note in &page.notes {
        let _ = writeln!(out, "  注意：{note}");
    }

    if page.comparable == 0 {
        let _ = writeln!(out, "  没有可比节点");
        return;
    }

    write_diffs(out, "差异", page, top);
    write_engine_defaults(out, page);
    write_uncompared(out, page);
}

fn write_diffs(out: &mut String, title: &str, page: &PageDiff, top: usize) {
    let mut selected: Vec<&PropertyDiff> = page
        .properties
        .iter()
        .filter(|property| property.differing > property.known_default)
        .collect();
    if selected.is_empty() {
        let _ = writeln!(out, "  {title}：无");
        return;
    }
    selected.sort_by_key(|property| std::cmp::Reverse(property.differing - property.known_default));
    for property in selected.iter().take(top) {
        let _ = writeln!(
            out,
            "  {:<26} {}/{} 不同",
            property.property,
            property.differing - property.known_default,
            property.compared
        );
        for value in property
            .values
            .iter()
            .filter(|value| !value.known_default)
            .take(3)
        {
            let _ = writeln!(
                out,
                "    ×{:<4} skyline {}  |  webview {}",
                value.count, value.skyline, value.webview
            );
        }
    }
    if selected.len() > top {
        let _ = writeln!(out, "  …… 还有 {} 条属性有差异", selected.len() - top);
    }
}

/// 引擎默认值：真实差异，但每条都是常数项，单独列一行，不占差异榜。
fn write_engine_defaults(out: &mut String, page: &PageDiff) {
    let mut selected: Vec<&PropertyDiff> = page
        .properties
        .iter()
        .filter(|property| property.known_default > 0)
        .collect();
    if selected.is_empty() {
        return;
    }
    selected.sort_by_key(|property| std::cmp::Reverse(property.known_default));
    let parts: Vec<String> = selected
        .iter()
        .map(|property| {
            format!(
                "{} {}/{}",
                property.property, property.known_default, property.compared
            )
        })
        .collect();
    let _ = writeln!(out, "  引擎默认值差异：{}", parts.join("、"));
}

/// 没参与比较的属性：跳过（带原因）与一侧取不到。
fn write_uncompared(out: &mut String, page: &PageDiff) {
    let mut lines = Vec::new();
    for property in &page.properties {
        if property.skipped > 0
            && let Some(reason) = &property.skip_reason
        {
            lines.push(format!(
                "{} 跳过 {} 个（{reason}）",
                property.property, property.skipped
            ));
        }
        if property.missing_skyline > 0 {
            lines.push(format!(
                "{} 有 {} 个节点 Skyline 取不到",
                property.property, property.missing_skyline
            ));
        }
        if property.missing_webview > 0 {
            lines.push(format!(
                "{} 有 {} 个节点 WebView 取不到",
                property.property, property.missing_webview
            ));
        }
    }
    if lines.is_empty() {
        return;
    }
    let _ = writeln!(out, "  未参与比较：");
    for line in lines {
        let _ = writeln!(out, "    {line}");
    }
}
