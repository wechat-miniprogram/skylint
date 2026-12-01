//! `<text overflow="ellipsis" max-lines="N">` 里的硬换行末行不画省略号。
//!
//! 省略号落在「末行」时，是否在**硬换行**（`\n`）结束的那一行也画省略号由开关
//! `show_hard_line_break_ellipsis` 决定，默认关闭（开关表里静态登记为 false，引擎只在开启时才把它置 true）。
//! 关闭时 WebView 会给省略号、Skyline 不给，用户看到的就是「截断了但没省略号」。
//!
//! 只判静态文本里的 `\n`：换行落在截断末行之外时没有差异，而落在哪里取决于宽度、
//! 字体与 `max-lines`，静态判不出来——所以这条是提示，不是错误。

use crate::diag::{Diagnostic, Severity};
use crate::input::wxml::{WxmlDoc, WxmlElement, WxmlNode};
use crate::project::Project;
use crate::rules::{Rule, RuleMeta, VisualCase, VisualExpect};

use super::structure::find_attr;
use super::{element_diagnostic, for_each_element};

pub const ID: &str = "skyline/text-hard-break-ellipsis";

pub struct TextHardBreakEllipsis;

/// 视觉用例：让截断正好落在硬换行的末行。
///
/// `max-lines="2"` 的第二行以 `\n` 结束：Skyline 截到两行且这一行不画省略号；
/// WebView 既没有 WebView 分支的 clamp 兜底、又不认这两个属性，三行原样铺开。
/// 两端 `#target` 的高度差一行（64 vs 86 CSS）。
static VISUAL_CASES: &[VisualCase] = &[VisualCase {
    wxml: "<view class=\"box\" id=\"target\"><text class=\"t\" overflow=\"ellipsis\" max-lines=\"2\">第一行文字\n第二行文字\n第三行文字</text></view>",
    wxss: ".box { box-sizing: content-box; width: 200px; padding: 10px; background: #eef; }\n.t { font-size: 16px; }\n",
    js: None,
    expect: VisualExpect::Differ,
    note: "硬换行正好落在 `max-lines=\"2\"` 的末行：两端都没画省略号——Skyline 按 `max-lines` 截到两行（`#target` 高 64 CSS）、末行不画，WebView 不认这两个属性、三行原样铺开（高 86 CSS），宽度一致；像素差 = 第三行只出现在 WebView + 盒底多 22 CSS。own 1.713% 已过 1% 判定线，44 设备 px 的 bbox 差是旁证，2% 只是人工复核线",
    target: "#target",
}];

impl Rule for TextHardBreakEllipsis {
    fn meta(&self) -> RuleMeta {
        RuleMeta {
            id: ID,
            severity: Severity::Info,
            description: "多行省略里含硬换行时，Skyline 默认不给末行省略号",
        }
    }

    fn visual_cases(&self) -> &'static [VisualCase] {
        VISUAL_CASES
    }

    /// 行数差异最终就落在盒子的 used height 上（Skyline 截到两行 64px、WebView 三行 86px）。
    fn visual_style_props(&self) -> crate::rules::VisualStyleProps {
        &[("#target", &["height", "width"])]
    }

    fn check(&self, project: &Project) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for_each_element(project, self.target(), |site| {
            let (doc, element) = (site.doc, site.element);
            check_element(doc, element, &mut out);
        });
        out
    }
}

fn check_element(doc: &WxmlDoc, element: &WxmlElement, out: &mut Vec<Diagnostic>) {
    if !element.tag.eq_ignore_ascii_case("text") {
        return;
    }
    // 触发条件是这对属性组合：只有 overflow 是 ellipsis 且有行数上限时才画省略号。
    if find_attr(element, "overflow")
        .and_then(|attr| attr.value.as_deref())
        .is_none_or(|value| !value.eq_ignore_ascii_case("ellipsis"))
    {
        return;
    }
    let Some(max_lines) = find_attr(element, "max-lines") else {
        return;
    };
    // 动态上限视为已给（与 `component-attribute` 的口径一致）；静态 `0` 表示不限制。
    if max_lines.is_static
        && max_lines
            .value
            .as_deref()
            .is_some_and(|value| value.trim() == "0")
    {
        return;
    }
    if !has_hard_break(&element.children) {
        return;
    }
    out.push(
        element_diagnostic(
            ID,
            doc,
            element,
            doc.path(),
            Severity::Info,
            "这段文本含硬换行：Skyline 默认不绘制硬换行末行的省略号，看不到截断提示",
        )
        .help("把 `\n` 换成独立的行（每行一个 `<text>`），或改用 CSS 的 `-webkit-line-clamp` 链路并实测末行"),
    );
}

/// 子树里是否有硬换行。
///
/// 只递归文本节点容器（`text`/`span`/`navigator`）——它们并入父级同一段排版；
/// 其余元素在 Skyline 里是 inline block、自成一段，
/// 里面的换行不影响外层末行的省略号。
fn has_hard_break(nodes: &[WxmlNode]) -> bool {
    nodes.iter().any(|node| match node {
        WxmlNode::Text(text) => text.text.contains('\n'),
        WxmlNode::Element(element) => {
            matches!(element.tag.as_str(), "text" | "span" | "navigator")
                && has_hard_break(&element.children)
        }
        WxmlNode::Comment => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::testutil::wxml;

    fn hits(source: &str) -> Vec<String> {
        let fixture = wxml::project("text-hard-break", source);
        wxml::check_rule(&fixture, &TextHardBreakEllipsis)
            .into_iter()
            .map(|diagnostic| diagnostic.message)
            .collect()
    }

    #[test]
    fn hard_break_inside_ellipsis_is_reported() {
        let source = "<text overflow=\"ellipsis\" max-lines=\"2\">第一行\n第二行</text>";
        assert_eq!(hits(source).len(), 1);
    }

    /// 视觉用例同源的页面：硬换行落在截断末行。
    #[test]
    fn visual_case_hard_break_on_last_line_is_reported() {
        let fixture = wxml::Fixture::page(
            "text-hard-break-visual",
            "<view class=\"box\" id=\"target\"><text class=\"t\" overflow=\"ellipsis\" max-lines=\"2\">第一行文字\n第二行文字\n第三行文字</text></view>",
            ".box { width: 200px; }\n.t { font-size: 16px; }\n",
        );
        assert_eq!(wxml::check_rule(&fixture, &TextHardBreakEllipsis).len(), 1);
    }

    #[test]
    fn single_line_text_is_fine() {
        let source = "<text overflow=\"ellipsis\" max-lines=\"2\">让文字换行的是宽度</text>";
        assert!(hits(source).is_empty());
    }

    #[test]
    fn without_ellipsis_there_is_no_missing_ellipsis() {
        let source = "<text max-lines=\"2\">第一行\n第二行</text>";
        assert!(hits(source).is_empty());
    }
}
