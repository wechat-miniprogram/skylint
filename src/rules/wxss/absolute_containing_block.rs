//! `skyline/absolute-containing-block`：`position: absolute` 的定位基准两端不同。
//!
//! Skyline 的 `position` 初值就是 `relative`（`style/computed_style.h:1730` 的
//! `PositionType{Tag::Relative}`），布局又交给 Yoga（`style/style_builder.cc:786`
//! `yoga_node.SetPositionType(...)`）：Yoga 里绝对定位的子节点永远按**直接父节点**
//! 定位，没有 CSS 的「最近已定位祖先」概念。
//!
//! WebView 按 CSS 语义，包含块是最近的 `position != static` 祖先；一层都没有时是
//! 初始包含块（页面）。于是只要「最近的已定位祖先不是直接父节点」，两端就会不同：
//!
//! - 一层已定位祖先都没有：WebView 贴初始包含块，Skyline 贴直接父节点；
//! - 中间隔着 static 层：WebView 贴更上层那个祖先前，Skyline 仍贴直接父节点。
//!
//! 祖先链只在本文件内遍历（与其他规则一致）：组件根元素的父级在宿主页面里，所以
//! 组件根元素直接跳过；组件内部的元素如果宿主页面才是定位基准，本工具判成「本文件
//! 没有已定位祖先」——两端依然不同，只是 WebView 那一侧的基准更上层。
//!
//! 修法只有一条——把定位基准写实：想让元素相对父节点定位，就给父节点写
//! `position: relative`；想相对更上层的容器定位，就给那个容器写 `position: relative`，
//! 中间的 static 层在 Skyline 下挡不住定位。
//!
//! 原生布局组件（list/grid/sticky 等）不参与 CSS 布局，它们的子树不在本规则范围内：
//! 那部分由 `skyline/native-layout-ignored` 负责。

use std::collections::HashSet;

use crate::input::wxml::WxmlElement;
use crate::matcher::Tree;
use crate::project::Project;
use crate::rules::wxml::tags::{CssBox, capability};
use crate::rules::wxml::{for_each_element, resolved_property_with};
use crate::rules::{Rule, RuleMeta, VisualCase, VisualExpect};
use crate::{Diagnostic, Severity};

const MESSAGE_NO_ANCHOR: &str = "`position: absolute` 元素在本文件的祖先链里没有已定位祖先：WebView 会继续往上找，直到初始包含块（页面），Skyline 只认直接父节点，两端位置不同";

const MESSAGE_SKIPPED_LAYERS: &str = "`position: absolute` 元素的最近已定位祖先不是直接父节点（中间隔着 static 层）：WebView 相对那个祖先定位，Skyline 只认直接父节点，两端位置不同";

const HELP: &str = "把 `position: relative` 写在实际的定位基准上——想让元素相对父节点定位就给父节点写；想让元素相对更上层的容器定位就给那个容器写。不要依赖「隔着 static 层找最近已定位祖先」，Skyline 不支持";

pub struct AbsoluteContainingBlock;

impl AbsoluteContainingBlock {
    pub const ID: &'static str = "skyline/absolute-containing-block";
}

/// 视觉用例：没有已定位祖先时两端位置不同；父节点写了 `relative` 时两端一致（阴性对照）。
static VISUAL_CASES: &[VisualCase] = &[
    VisualCase {
        wxml: r#"<view class="page">
  <view class="wrap">
    <view class="badge" id="target">角标</view>
  </view>
</view>"#,
        wxss: ".page { padding: 40px; background: #f5f5f5; }\n.wrap { padding: 24px; background: #fff; }\n.badge { position: absolute; left: 0; top: 0; width: 60px; height: 24px; background: #e54d42; }\n",
        js: None,
        expect: VisualExpect::Differ,
        note: "没有已定位祖先：WebView 让角标贴初始包含块左上，Skyline 让它贴父节点 wrap 左上（相差 page 的 40px + wrap 的 24px padding）",
        target: "#target",
    },
    VisualCase {
        wxml: r#"<view class="page">
  <view class="wrap">
    <view class="badge" id="target">角标</view>
  </view>
</view>"#,
        wxss: ".page { padding: 40px; background: #f5f5f5; }\n.wrap { position: relative; padding: 24px; background: #fff; }\n.badge { position: absolute; left: 0; top: 0; width: 60px; height: 24px; background: #e54d42; }\n",
        js: None,
        expect: VisualExpect::Same,
        note: "父节点写了 `position: relative`：两端都以它为包含块，位置一致",
        target: "#target",
    },
];

impl Rule for AbsoluteContainingBlock {
    fn meta(&self) -> RuleMeta {
        RuleMeta {
            id: Self::ID,
            severity: Severity::Warning,
            description: "`position: absolute` 的定位基准两端不同：Skyline 只认直接父节点，WebView 用最近的已定位祖先（没有则用初始包含块）",
        }
    }

    fn visual_cases(&self) -> &'static [VisualCase] {
        VISUAL_CASES
    }

    fn check(&self, project: &Project) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reported: HashSet<(String, u32, u32)> = HashSet::new();

        for_each_element(project, self.target(), |site| {
            let (doc, tree, element) = (site.doc, site.tree, site.element);
            // 原生布局组件（自身或祖先）没有 CSS 盒，包含块问题由 native-layout-ignored 覆盖。
            let no_css_box = |element: &WxmlElement| {
                capability(&element.tag).is_some_and(|row| row.css_box == CssBox::None)
            };
            if no_css_box(element) || site.ancestors.iter().any(|ancestor| no_css_box(ancestor)) {
                return;
            }
            if absolute(project, tree, element) != Some(true) {
                return;
            }
            // 根元素没有父节点，两端都以页面为基准，不报。
            let Some(parent) = site.ancestors.last() else {
                return;
            };
            let mut nearest = None;
            for ancestor in site.ancestors.iter().rev() {
                match positioned(project, tree, ancestor) {
                    // 选择器超出受限文法 / 落在模板定义体：判不了，不报。
                    None => return,
                    Some(true) => {
                        nearest = Some(*ancestor);
                        break;
                    }
                    Some(false) => {}
                }
            }
            if nearest.is_some_and(|anchor| std::ptr::eq(anchor, *parent)) {
                return;
            }
            let (severity, message) = if nearest.is_none() {
                (Severity::Error, MESSAGE_NO_ANCHOR)
            } else {
                (Severity::Warning, MESSAGE_SKIPPED_LAYERS)
            };
            let (line, column) = doc.position(element.tag_start);
            if !reported.insert((doc.path().to_string(), line, column)) {
                return;
            }
            out.push(
                Diagnostic::new(Self::ID, severity, message, doc.path(), line, column)
                    .help(site.reach.help(HELP)),
            );
        });
        out
    }
}

/// 元素是否 `position: absolute`。`None` = 判不了。
fn absolute(project: &Project, tree: &Tree<'_>, element: &WxmlElement) -> Option<bool> {
    match resolved_property_with(project, tree, element, "position") {
        (_, true) => None,
        (Some(resolved), false) => Some(resolved.value.trim().eq_ignore_ascii_case("absolute")),
        (None, false) => Some(false),
    }
}

/// 元素是否形成包含块（`position != static`）。`None` = 判不了。
fn positioned(project: &Project, tree: &Tree<'_>, element: &WxmlElement) -> Option<bool> {
    match resolved_property_with(project, tree, element, "position") {
        (_, true) => None,
        (Some(resolved), false) => Some(!resolved.value.trim().eq_ignore_ascii_case("static")),
        (None, false) => Some(false),
    }
}

#[cfg(test)]
mod tests {
    use crate::Severity;
    use crate::rules::Rule;
    use crate::rules::testutil::Fixture;

    use super::AbsoluteContainingBlock;

    /// 视觉用例与单测共用同一份 WXML/WXSS：`differ` 用例必须命中，`same` 用例必须不命中。
    #[test]
    fn visual_cases_match_expectation() {
        for (index, case) in super::VISUAL_CASES.iter().enumerate() {
            let fixture = Fixture::page(
                &format!("absolute-anchor-visual-{index}"),
                case.wxml,
                case.wxss,
            );
            let hits = crate::rules::testutil::check_rule(&fixture, &AbsoluteContainingBlock)
                .iter()
                .filter(|diagnostic| diagnostic.rule == AbsoluteContainingBlock::ID)
                .count();
            match case.expect {
                crate::rules::VisualExpect::Differ => {
                    assert!(hits >= 1, "{}: {}", case.note, case.wxml)
                }
                crate::rules::VisualExpect::Same => {
                    assert_eq!(hits, 0, "{}: {}", case.note, case.wxml)
                }
            }
        }
    }

    fn check(name: &str, wxml: &str, wxss: &str) -> Vec<crate::Diagnostic> {
        let fixture = Fixture::new(name);
        fixture
            .write("project.config.json", r#"{"miniprogramRoot":""}"#)
            .write(
                "app.json",
                r#"{"pages":["pages/index/index"],"renderer":"skyline","rendererOptions":{"skyline":{"defaultDisplayBlock":true}}}"#,
            )
            .write("pages/index/index.json", "{}")
            .write("pages/index/index.wxml", wxml)
            .write("pages/index/index.wxss", wxss);
        let project = fixture.project();
        AbsoluteContainingBlock
            .check(&project)
            .into_iter()
            .filter(|diagnostic| diagnostic.rule == AbsoluteContainingBlock::ID)
            .collect()
    }

    /// 一层已定位祖先都没有：WebView 贴初始包含块，Skyline 贴父节点。
    #[test]
    fn absolute_without_any_positioned_ancestor_is_reported() {
        let wxml = r#"<view class="page">
  <view class="wrap">
    <view class="badge"/>
  </view>
</view>"#;
        let wxss = ".wrap { padding: 20px; }\n.badge { position: absolute; left: 0; top: 0; }";
        let diagnostics = check("absolute-no-anchor", wxml, wxss);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].severity, Severity::Error);
    }

    /// 最近已定位祖先是更上层那个容器，中间隔着 static 层。
    #[test]
    fn absolute_skipping_static_layers_is_reported() {
        let wxml = r#"<view class="page">
  <view class="card">
    <view class="row">
      <view class="badge"/>
    </view>
  </view>
</view>"#;
        let wxss =
            ".card { position: relative; }\n.badge { position: absolute; right: 0; top: 0; }";
        let diagnostics = check("absolute-skip-layer", wxml, wxss);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].severity, Severity::Warning);
    }

    /// 直接父节点就是已定位祖先：两端包含块相同，不报。
    #[test]
    fn absolute_with_relative_parent_is_skipped() {
        let wxml = r#"<view class="page">
  <view class="wrap">
    <view class="badge"/>
  </view>
</view>"#;
        let wxss = ".wrap { position: relative; }\n.badge { position: absolute; left: 0; }";
        assert!(check("absolute-relative-parent", wxml, wxss).is_empty());
    }

    /// 非 absolute 元素不参与这条规则。
    #[test]
    fn non_absolute_elements_are_skipped() {
        let wxml = r#"<view class="page">
  <view class="wrap">
    <view class="badge"/>
  </view>
</view>"#;
        let wxss = ".badge { position: relative; left: 0; }";
        assert!(check("absolute-not-absolute", wxml, wxss).is_empty());
    }

    /// 原生布局组件的子树不参与 CSS 布局，交给 native-layout-ignored。
    #[test]
    fn native_layout_components_are_skipped() {
        let wxml = r#"<view class="page">
  <list-view>
    <view class="badge"/>
  </list-view>
</view>"#;
        let wxss = ".badge { position: absolute; left: 0; }";
        assert!(check("absolute-native-layout", wxml, wxss).is_empty());
    }
}
