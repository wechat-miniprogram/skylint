//! `skyline/scroll-view-height`：`scroll-view` 没有确定高度，Skyline 下会塌成 0。
//!
//! 为什么这是 Skyline 差异：WebView 的 scroll-view 是原生滚动容器，内容多高它都能滚；
//! Skyline 只有 `enableScrollViewAutoSize` 打开时才成为 measurable 节点，否则：
//!
//! - 它自己的布局节点在 fp 布局树里是**叶子**：子元素各自独立布局
//!   （父 widget 链尾不是 yoga 连接器时会 `SetAsRoot()`），
//!   挂子节点只挂 Widget 树、不碰布局树；
//! - 没有任何 measure 兜底：尺寸一律由布局算法从自身 CSS + 父约束解出；
//! - Flutter 侧拿到的是 `BoxConstraints.loose`，内容只能填满盒子，撑不大它。
//!
//! 所以高度只能来自 CSS：[`definite_height`] 逐条覆盖「自身 `height`、百分比沿父链、
//! 绝对定位上下拉伸、flex 主轴 grow、交叉轴 stretch」，全都不成立就是 0。
//!
//! 工程级 `rendererOptions.skyline.enableScrollViewAutoSize` 开启时是另一种失效：
//! scroll-view 变成 measurable 节点（`scroll_view_shadow_node.cc` 的
//! `ygnode->SetMeasurableNode(scroll_view)`），高度来自 `ScrollView::MeasureContent`
//! ——纵向滚动容器把子节点高度累加成内容高。于是 `flex: 1` 的 scroll-view 会被内容
//! 高度顶开，撑破父容器；页面根默认不滚动，超出的部分就看不到了。
//! 修法是显式写 `height: 0`：显式高度 + `flex: 1` 才会走 flex 分配剩余空间。

use crate::input::wxml::WxmlElement;
use crate::matcher::Tree;
use crate::project::Project;
use crate::rules::wxml::structure::find_attr;
use crate::rules::wxml::{Resolved, element_diagnostic, for_each_element, resolved_property};
use crate::rules::{Rule, RuleMeta, VisualCase, VisualExpect};
use crate::{Diagnostic, Severity};

pub struct ScrollViewHeight;

impl ScrollViewHeight {
    pub const ID: &'static str = "skyline/scroll-view-height";

    const MESSAGE: &'static str = "`scroll-view` 没有确定高度：Skyline 默认不开 `enableScrollViewAutoSize`，高度只来自 CSS，内容再多也撑不开，会塌成 0";

    const HELP: &'static str = "给它确定高度：`height` / 定高父级下的 `height: 100%` / 定高容器里的 `flex: 1`；只写 `max-height` 不产生高度（WebView 靠内容撑开，Skyline 不会），要配合 `height` 或打开 `app.json` 的 `rendererOptions.skyline.enableScrollViewAutoSize`";

    /// 开了 autoSize 时的问题：measurable 节点按内容测量，`flex: 1` 分不到剩余空间。
    const AUTO_SIZE_MESSAGE: &'static str = "开了 `enableScrollViewAutoSize` 时 `scroll-view` 按内容测量高度：`flex: 1` 会被内容高度顶开、撑破父容器，页面不再滚动";

    const AUTO_SIZE_HELP: &'static str = "补 `height: 0`（flex 简写已含 `flex-basis: 0%`）：显式高度 + `flex: 1` 才会按剩余空间分配；`min-height: 0` 不解决";
}

/// 视觉用例：`scroll-view` 不写高度，WebView 由内容撑开，Skyline 塌成 0。
static VISUAL_CASES: &[VisualCase] = &[VisualCase {
    wxml: r#"<view class="wrap">
  <scroll-view class="list" id="target">
    <view class="item">第一行</view>
    <view class="item">第二行</view>
    <view class="item">第三行</view>
  </scroll-view>
</view>"#,
    wxss: ".wrap { padding: 8px; background: #fff; }\n.list { width: 300px; background: #e8e8e8; }\n.item { height: 60px; background: #cfe3ff; }\n",
    js: None,
    expect: VisualExpect::Differ,
    note: "`scroll-view` 没有确定高度：WebView 由三行内容撑到 180px，Skyline 的高度只来自 CSS，塌成 0",
    target: "#target",
}];

impl Rule for ScrollViewHeight {
    fn meta(&self) -> RuleMeta {
        RuleMeta {
            id: Self::ID,
            severity: Severity::Warning,
            description: "scroll-view 没有确定高度，Skyline 下内容不会撑开它，会塌成 0",
        }
    }

    fn visual_cases(&self) -> &'static [VisualCase] {
        VISUAL_CASES
    }

    /// 主张就是这个盒子没有高度：WebView 由内容撑到 180px，Skyline 只认 CSS、塌成 0。
    fn visual_style_props(&self) -> crate::rules::VisualStyleProps {
        &[("#target", &["height"])]
    }

    fn check(&self, project: &Project) -> Vec<Diagnostic> {
        let mut out = Vec::new();

        for_each_element(project, self.target(), |site| {
            let (doc, tree, element) = (site.doc, site.tree, site.element);
            let reach = site.reach;
            if element.tag != "scroll-view" {
                return;
            }
            if project.renderer_option(doc.path(), "enableScrollViewAutoSize") {
                // measurable 节点：只有「flex 主轴上的 grow」会撞上内容测量。
                if auto_size_starved_by_content(project, tree, element) {
                    out.push(
                        element_diagnostic(
                            Self::ID,
                            doc,
                            element,
                            doc.path(),
                            Severity::Warning,
                            Self::AUTO_SIZE_MESSAGE,
                        )
                        .help(reach.help(Self::AUTO_SIZE_HELP)),
                    );
                }
                return;
            }
            let default_block = project.scope_of(doc.path()).map_or_else(
                || project.app_display_block(),
                |scope| project.renders_as_block(&scope),
            );
            if definite_height(project, tree, element, default_block, 0) {
                return;
            }
            out.push(
                element_diagnostic(
                    Self::ID,
                    doc,
                    element,
                    doc.path(),
                    Severity::Warning,
                    Self::MESSAGE,
                )
                .help(reach.help(Self::HELP)),
            );
        });
        out
    }
}

/// 开了 `enableScrollViewAutoSize` 时，scroll-view 被内容高度顶着走：
///
/// - 自己写了非 `auto` 的 `height`：显式高度优先，flex 分配剩余空间，正常；
/// - 父容器主轴不是高度（横向 flex / 块级）：高度不靠 flex 分配，不受影响；
/// - 自己没有 grow：本来就是内容高度，符合预期。
///
/// 三条都不成立才是「`flex: 1` 被内容顶开」。
fn auto_size_starved_by_content(project: &Project, tree: &Tree<'_>, element: &WxmlElement) -> bool {
    if length_value(project, tree, element, "height").is_some() {
        return false;
    }
    let Some(parent) = tree.parent_of(element) else {
        return false;
    };
    let default_block = project.scope_of(tree.path()).map_or_else(
        || project.app_display_block(),
        |scope| project.renders_as_block(&scope),
    );
    if flex_axis(project, tree, parent, default_block) != Some(false) {
        return false;
    }
    grows(
        resolved_property(project, tree, element, "flex-grow").as_ref(),
        resolved_property(project, tree, element, "flex").as_ref(),
    )
}

/// 高度结论用到的属性：任一条判不了，`definite_height` 就无从断言。
const HEIGHT_INPUTS: &[&str] = &[
    "min-height",
    "height",
    "aspect-ratio",
    "width",
    "position",
    "top",
    "bottom",
    "flex",
    "flex-grow",
    "flex-basis",
    "display",
    "flex-direction",
    "align-self",
    "align-items",
];

/// 元素在 Skyline 下拿到的高度是否确定（= 不会塌成 0）。
///
/// 判不了的情况（动态内联 `style`、递归过深）一律当确定，宁可漏报。
pub(crate) fn definite_height(
    project: &Project,
    tree: &Tree<'_>,
    element: &WxmlElement,
    default_block: bool,
    depth: u8,
) -> bool {
    if depth > 16 || dynamic_inline_style(element) {
        return true;
    }
    // 模板定义体 / `<include>` 片段的祖先在实例化处：属性本身仍按真实路径求值，
    // 但选择器超出受限文法、或实例化路径枚举不出来时，级联只能告诉你「判不了」。
    // 高度结论依赖下面这些属性，任一条判不了就不能断言「没有高度」。
    if tree.ancestors_unknown(element)
        && HEIGHT_INPUTS.iter().any(|property| {
            crate::rules::wxml::cascade_entries_with(project, tree, element, property).is_none()
        })
    {
        return true;
    }
    // 框架自己定尺寸的盒子：`swiper-item` 撑满 swiper，`nested-scroll-body` /
    // `nested-scroll-header` 由滚动视口分配。它们的分支自己的高度问题会在宿主元素上报，
    // 这里按确定处理，避免把百分比链一律断在这里（宁可漏报）。
    if matches!(
        element.tag.as_str(),
        "swiper-item" | "nested-scroll-body" | "nested-scroll-header"
    ) {
        return true;
    }
    // `min-height` 是地板：定长的它就把盒子顶到那个高度。但零长度不产生高度——
    // `min-height: 0` 是 flex 里最常见的复位写法，语义是允许塌到 0。
    if length_value(project, tree, element, "min-height").is_some_and(|min| {
        // 只取第一个 token（尾部注解不影响数值），去掉单位后判零。
        let zero = min.split_ascii_whitespace().next().is_some_and(|token| {
            token
                .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
                .parse::<f64>()
                .is_ok_and(|value| value == 0.0)
        });
        !zero
            && (!min.contains('%') || parent_definite(project, tree, element, default_block, depth))
    }) {
        return true;
    }
    if let Some(height) = length_value(project, tree, element, "height") {
        // 百分比要沿父链解到确定值：父高不定时它退化成 `auto`。
        return !height.contains('%')
            || parent_definite(project, tree, element, default_block, depth);
    }
    // `aspect-ratio` + 宽度确定：高度由比例反算（
    // `flex_box.rs:343-370` / `flow.rs:440-460`）。
    if aspect_ratio(project, tree, element).is_some()
        && length_value(project, tree, element, "width").is_some_and(|width| {
            !width.contains('%') || parent_definite(project, tree, element, default_block, depth)
        })
    {
        return true;
    }
    // 绝对定位 + 上下都有值：高度由定位决定。
    if is_out_of_flow(project, tree, element)
        && length_value(project, tree, element, "top").is_some()
        && length_value(project, tree, element, "bottom").is_some()
    {
        return true;
    }
    let Some(parent) = tree.parent_of(element) else {
        // 顶层元素挂在页面根上：根节点默认 `height:100%`，
        // 未开 `defaultDisplayBlock` 时根是 `flex-direction: column`，`flex:1` 能分到整屏。
        let flex = resolved_property(project, tree, element, "flex");
        let grow = resolved_property(project, tree, element, "flex-grow");
        return !default_block && grows(grow.as_ref(), flex.as_ref());
    };
    match flex_axis(project, tree, parent, default_block) {
        // 主轴是高度：`flex-basis` 定长，或 grow 从确定高度的父级分到剩余空间。
        Some(false) => {
            if length_value(project, tree, element, "flex-basis")
                .is_some_and(|basis| !basis.contains('%'))
            {
                return true;
            }
            let flex = resolved_property(project, tree, element, "flex");
            let grow = resolved_property(project, tree, element, "flex-grow");
            grows(grow.as_ref(), flex.as_ref())
                && parent_definite(project, tree, element, default_block, depth)
        }
        // 主轴是宽度：高度走交叉轴，`stretch`（默认）时等于父级高度。
        Some(true) => {
            stretches(project, tree, element, parent)
                && parent_definite(project, tree, element, default_block, depth)
        }
        None => false,
    }
}

/// 父级的高度是否确定；父级就是页面时按视口高度算确定。
fn parent_definite(
    project: &Project,
    tree: &Tree<'_>,
    element: &WxmlElement,
    default_block: bool,
    depth: u8,
) -> bool {
    match tree.parent_of(element) {
        Some(parent) => definite_height(project, tree, parent, default_block, depth + 1),
        None => true,
    }
}

/// 属性的取值，`auto` / `em` 一类空值返回 `None`（等同没写）。
/// `aspect-ratio` 的宽高比（`auto 16/9` 只取比例部分）。0 或无法解析时返回 `None`。
fn aspect_ratio(project: &Project, tree: &Tree<'_>, element: &WxmlElement) -> Option<f64> {
    let value = resolved_property(project, tree, element, "aspect-ratio")?
        .value
        .trim()
        .to_ascii_lowercase();
    let ratio = value.strip_prefix("auto").unwrap_or(&value).trim();
    let (width, height) = match ratio.split_once('/') {
        Some((width, height)) => (width.trim(), height.trim()),
        None => (ratio, "1"),
    };
    let width: f64 = width.parse().ok()?;
    let height: f64 = height.parse().ok()?;
    (width > 0.0 && height > 0.0).then_some(width / height)
}

fn length_value(
    project: &Project,
    tree: &Tree<'_>,
    element: &WxmlElement,
    property: &str,
) -> Option<String> {
    let value = resolved_property(project, tree, element, property)?
        .value
        .trim()
        .to_ascii_lowercase();
    match value.as_str() {
        "" | "auto" | "inherit" | "initial" | "unset" | "none" => None,
        _ => Some(value),
    }
}

/// `flex-grow` 是否大于 0，考虑 `flex` 简写与两条声明的先后（后者覆盖前者）。
///
/// `flex: <number>` 与 `flex: auto` 都让 grow 为正；`flex: none` / `flex: 0 …` / `initial` 为 0。
fn grows(grow: Option<&Resolved<'_>>, flex: Option<&Resolved<'_>>) -> bool {
    // 内联 `style` 没有声明位置，优先级最高。
    let offset =
        |resolved: &Resolved<'_>| resolved.declaration.map_or(u64::MAX, |d| d.offset as u64);
    let flex_wins = match (grow, flex) {
        (Some(grow), Some(flex)) => offset(flex) > offset(grow),
        (None, Some(_)) => true,
        _ => false,
    };
    if flex_wins {
        return flex.is_some_and(flex_grows);
    }
    match grow.and_then(|grow| grow.value.trim().parse::<f32>().ok()) {
        Some(value) => value > 0.0,
        None => flex.is_some_and(flex_grows),
    }
}

fn flex_grows(flex: &Resolved<'_>) -> bool {
    let text = flex.value.trim().to_ascii_lowercase();
    match text.split_ascii_whitespace().next() {
        Some("auto") => true,
        Some("none") | Some("initial") | None => false,
        Some(first) => first.parse::<f32>().is_ok_and(|value| value > 0.0),
    }
}

/// 交叉轴是否被拉伸（`align-self` 缺省 `auto` 时看父级 `align-items`，再缺省就是 `stretch`）。
fn stretches(
    project: &Project,
    tree: &Tree<'_>,
    element: &WxmlElement,
    parent: &WxmlElement,
) -> bool {
    let align = resolved_property(project, tree, element, "align-self")
        .map(|resolved| resolved.value.trim().to_ascii_lowercase())
        .filter(|value| value != "auto")
        .or_else(|| {
            resolved_property(project, tree, parent, "align-items")
                .map(|resolved| resolved.value.trim().to_ascii_lowercase())
        });
    match align.as_deref() {
        Some("flex-start" | "start" | "flex-end" | "end" | "center" | "baseline") => false,
        // 缺省、`stretch`、`normal` 都是拉伸。
        _ => true,
    }
}

/// 元素是 flex 容器时返回主轴方向（`true` = 横向），否则 `None`。
///
/// Skyline 默认 `display: flex` + `flex-direction: column`；开了 `defaultDisplayBlock`
/// 之后默认变成 `block` + `row`（`renderer_options` 的整工程对齐开关）。
fn flex_axis(
    project: &Project,
    tree: &Tree<'_>,
    element: &WxmlElement,
    default_block: bool,
) -> Option<bool> {
    let display = resolved_property(project, tree, element, "display")
        .map(|resolved| resolved.value.trim().to_ascii_lowercase())
        .unwrap_or_else(|| {
            if default_block {
                "block".to_string()
            } else {
                "flex".to_string()
            }
        });
    if !matches!(display.as_str(), "flex" | "inline-flex") {
        return None;
    }
    let direction = resolved_property(project, tree, element, "flex-direction")
        .map(|resolved| resolved.value.trim().to_ascii_lowercase())
        .unwrap_or_else(|| {
            if default_block {
                "row".to_string()
            } else {
                "column".to_string()
            }
        });
    Some(direction.starts_with("row"))
}

fn is_out_of_flow(project: &Project, tree: &Tree<'_>, element: &WxmlElement) -> bool {
    resolved_property(project, tree, element, "position").is_some_and(|resolved| {
        matches!(
            resolved.value.trim().to_ascii_lowercase().as_str(),
            "absolute" | "fixed"
        )
    })
}

/// 带 `{{…}}` 或纯动态的内联 `style`：运行时的尺寸静态判不出，按确定处理（宁可漏报）。
fn dynamic_inline_style(element: &WxmlElement) -> bool {
    find_attr(element, "style").is_some_and(|attr| {
        attr.value
            .as_deref()
            .is_none_or(|value| value.contains("{{"))
    })
}

#[cfg(test)]
mod tests {
    use crate::Diagnostic;
    use crate::rules::Rule;
    use crate::rules::testutil::wxss::Fixture;

    use super::ScrollViewHeight;

    /// 页面：`<view class="panel"><scroll-view class="list"/></view>`。
    fn check(name: &str, app_json: &str, wxss: &str) -> Vec<Diagnostic> {
        check_wxml(
            name,
            app_json,
            wxss,
            r#"<view class="panel"><scroll-view class="list"/></view>"#,
        )
    }

    fn check_wxml(name: &str, app_json: &str, wxss: &str, wxml: &str) -> Vec<Diagnostic> {
        let fixture = Fixture::new(name);
        fixture
            .write("project.config.json", r#"{"miniprogramRoot":""}"#)
            .write("app.json", app_json)
            .write("pages/index/index.json", "{}")
            .write("pages/index/index.wxml", wxml)
            .write("pages/index/index.wxss", wxss);
        let project = fixture.project();
        ScrollViewHeight.check(&project)
    }

    const SKYLINE_APP: &str = r#"{"pages":["pages/index/index"],"renderer":"skyline"}"#;

    #[test]
    fn visual_case_without_height_is_reported() {
        let diagnostics = check_wxml(
            "svh-visual",
            SKYLINE_APP,
            ".wrap { padding: 8px; background: #fff; }\n.list { width: 300px; background: #e8e8e8; }\n.item { height: 60px; background: #cfe3ff; }\n",
            r#"<view class="wrap"><scroll-view class="list" id="target"><view class="item">第一行</view><view class="item">第二行</view><view class="item">第三行</view></scroll-view></view>"#,
        );
        assert!(!diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn aspect_ratio_with_definite_width_is_a_height() {
        let diagnostics = check_wxml(
            "svh-aspect",
            SKYLINE_APP,
            ".list { width: 100%; aspect-ratio: 16 / 9; }",
            r#"<scroll-view class="list"/>"#,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn top_level_flex_one_takes_the_page_height() {
        let diagnostics = check_wxml(
            "svh-root-flex",
            SKYLINE_APP,
            ".list { flex: 1; }",
            r#"<scroll-view class="list"/>"#,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    /// 开了 `defaultDisplayBlock` 时页面根是 block，`flex: 1` 不再分到高度。
    #[test]
    fn top_level_flex_one_is_not_enough_with_default_block() {
        let app = r#"{"pages":["pages/index/index"],"renderer":"skyline","rendererOptions":{"skyline":{"defaultDisplayBlock":true}}}"#;
        let diagnostics = check_wxml(
            "svh-root-flex-block",
            app,
            ".list { flex: 1; }",
            r#"<scroll-view class="list"/>"#,
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    }

    #[test]
    fn scroll_view_without_height_is_reported() {
        let diagnostics = check(
            "svh-report",
            SKYLINE_APP,
            ".panel { display: flex; flex-direction: column; }\n.list { flex: 1; }",
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        assert!(diagnostics[0].message.contains("塌成 0"));
        assert_eq!(diagnostics[0].line, 1);
    }

    #[test]
    fn bounded_parent_height_is_not_reported() {
        let diagnostics = check(
            "svh-bounded",
            SKYLINE_APP,
            ".panel { display: flex; flex-direction: column; height: 100vh; }\n.list { flex: 1; }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    }

    #[test]
    fn own_height_is_not_reported() {
        for (name, css) in [
            ("svh-own-height", ".list { flex: 1; height: 0; }"),
            ("svh-own-vh", ".list { height: 100vh; }"),
            ("svh-min-height", ".list { min-height: 200px; }"),
            (
                "svh-absolute",
                ".list { position: absolute; top: 0; bottom: 0; }",
            ),
        ] {
            let diagnostics = check(name, SKYLINE_APP, css);
            assert!(diagnostics.is_empty(), "{name}: {diagnostics:#?}");
        }
    }

    /// `min-height: 0` 是 flex 的复位写法：允许塌到 0，不是确定高度。
    #[test]
    fn zero_min_height_is_not_a_height() {
        for (name, css) in [
            ("svh-min-height-zero", ".list { min-height: 0; }"),
            ("svh-min-height-zero-px", ".list { min-height: 0px; }"),
            ("svh-min-height-zero-rpx", ".list { min-height: 0rpx; }"),
            ("svh-min-height-zero-percent", ".list { min-height: 0%; }"),
            ("svh-min-height-zero-float", ".list { min-height: 0.0px; }"),
            (
                "svh-min-height-zero-important",
                ".list { min-height: 0 !important; }",
            ),
        ] {
            let diagnostics = check(name, SKYLINE_APP, css);
            assert_eq!(diagnostics.len(), 1, "{name}: {diagnostics:#?}");
        }
    }

    /// 行向容器的交叉轴是高度：父级定高时 `stretch` 撑满，父级不定高时跟着塌。
    #[test]
    fn row_container_stretches_only_under_a_bounded_parent() {
        let bounded = check(
            "svh-row-bounded",
            SKYLINE_APP,
            ".panel { display: flex; flex-direction: row; height: 100vh; }\n.list { flex: 1; }",
        );
        assert!(bounded.is_empty(), "{bounded:#?}");

        let unbounded = check(
            "svh-row-unbounded",
            SKYLINE_APP,
            ".panel { display: flex; flex-direction: row; }\n.list { flex: 1; }",
        );
        assert_eq!(unbounded.len(), 1, "{unbounded:#?}");
    }

    /// 交叉轴上不是 `stretch` 就不吃父级高度。
    #[test]
    fn non_stretch_alignment_is_reported() {
        let diagnostics = check(
            "svh-align-start",
            SKYLINE_APP,
            ".panel { display: flex; flex-direction: row; height: 100vh; }\n.list { align-self: flex-start; }",
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    }

    /// 百分比要沿父链解：父级自动高度时它退化成 `auto`。
    #[test]
    fn percentage_height_needs_a_bounded_parent() {
        let broken = check(
            "svh-percent-unbounded",
            SKYLINE_APP,
            ".panel { display: block; }\n.list { height: 100%; }",
        );
        assert_eq!(broken.len(), 1, "{broken:#?}");

        let nested = check(
            "svh-percent-two-levels",
            SKYLINE_APP,
            ".outer { height: 100vh; }\n.panel { display: block; height: 100%; }\n.list { height: 100%; }",
        );
        assert!(nested.is_empty(), "百分比链解到确定值时不报：{nested:#?}");
    }

    /// 块级父容器、`flex: none`、甚至直接挂在页面下，都没有高度来源。
    #[test]
    fn no_layout_source_is_reported() {
        for (name, css) in [
            (
                "svh-block",
                ".panel { display: block; }\n.list { flex: 1; }",
            ),
            (
                "svh-none",
                ".panel { display: flex; flex-direction: column; }\n.list { flex: none; }",
            ),
            ("svh-plain", ".panel { margin: 10px; }"),
        ] {
            let diagnostics = check(name, SKYLINE_APP, css);
            assert_eq!(diagnostics.len(), 1, "{name}: {diagnostics:#?}");
        }

        let top_level = check_wxml(
            "svh-top-level",
            SKYLINE_APP,
            ".list { margin: 10px; }",
            r#"<scroll-view class="list"/>"#,
        );
        assert_eq!(top_level.len(), 1, "{top_level:#?}");
    }

    /// `max-height` 是上限不是尺寸：WebView 下内容把它顶到 500px，Skyline 下内容
    /// 不贡献高度，盒子仍是 0——所以只有 `max-height` 照报。
    #[test]
    fn max_height_alone_is_not_a_height() {
        for (name, css) in [
            ("svh-max-height", ".list { max-height: 500px; }"),
            (
                "svh-max-height-calc",
                ".list { max-height: calc(75vh - 60px); }",
            ),
        ] {
            let diagnostics = check(name, SKYLINE_APP, css);
            assert_eq!(diagnostics.len(), 1, "{name}: {diagnostics:#?}");
        }
        let bounded = check(
            "svh-max-height-with-height",
            SKYLINE_APP,
            ".list { height: 300px; max-height: 500px; }",
        );
        assert!(bounded.is_empty(), "{bounded:#?}");
    }

    /// 模板定义体里的 `scroll-view`：高度来自 `<template is>` 调用处的祖先选择器
    /// （`.wrap .list`），而调用名是动态的、静态枚举不出实例化路径。判不了就不能
    /// 当成「没写高度」报，否则运行时有高度也会被误报。
    #[test]
    fn undecidable_template_ancestor_is_not_reported() {
        let fixture = Fixture::new("svh-dynamic-template");
        fixture
            .write("project.config.json", r#"{"miniprogramRoot":""}"#)
            .write("app.json", SKYLINE_APP)
            .write("pages/index/index.json", "{}")
            .write(
                "pages/index/index.wxml",
                concat!(
                    r#"<view class="wrap"><template is="{{which}}"/></view>"#,
                    r#"<template name="row"><scroll-view class="list"/></template>"#,
                ),
            )
            .write("pages/index/index.wxss", ".wrap .list { height: 100px; }");
        let diagnostics = ScrollViewHeight.check(&fixture.project());
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    }

    /// 开了 autoSize 时 scroll-view 变 measurable：`flex: 1` 会被内容高度顶开，
    /// 必须显式写 `height: 0` 才能按剩余空间分配。
    const AUTO_SIZE_APP: &str = r#"{"pages":["pages/index/index"],"renderer":"skyline","rendererOptions":{"skyline":{"enableScrollViewAutoSize":true}}}"#;

    #[test]
    fn auto_size_flex_one_without_zero_height_is_reported() {
        let diagnostics = check(
            "svh-asize-flex",
            AUTO_SIZE_APP,
            ".panel { display: flex; flex-direction: column; height: 100vh; }\n.list { flex: 1; }",
        );
        assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
        assert!(diagnostics[0].message.contains("顶开"), "{diagnostics:#?}");
    }

    #[test]
    fn auto_size_with_zero_height_is_not_reported() {
        let diagnostics = check(
            "svh-asize-zero",
            AUTO_SIZE_APP,
            ".panel { display: flex; flex-direction: column; height: 100vh; }\n.list { flex: 1; height: 0; }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    }

    /// 没有 grow 时内容高度就是预期高度，不是缺陷。
    #[test]
    fn auto_size_without_grow_is_not_reported() {
        let diagnostics = check(
            "svh-asize-plain",
            AUTO_SIZE_APP,
            ".panel { display: flex; flex-direction: column; height: 100vh; }\n.list { margin: 8px; }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    }

    /// 横向容器里高度不走 flex 分配，不受内容测量影响。
    #[test]
    fn auto_size_row_parent_is_not_reported() {
        let diagnostics = check(
            "svh-asize-row",
            AUTO_SIZE_APP,
            ".panel { display: flex; flex-direction: row; height: 100vh; }\n.list { flex: 1; }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    }

    /// 开关也能写在页面 json 里：这一页按 measurable 节点判，别的页仍按默认判。
    #[test]
    fn page_level_auto_size_is_honoured() {
        let fixture = Fixture::new("svh-asize-page");
        fixture
            .write("project.config.json", r#"{"miniprogramRoot":""}"#)
            .write(
                "app.json",
                r#"{"pages":["pages/index/index","pages/plain/plain"],"renderer":"skyline"}"#,
            )
            .write(
                "pages/index/index.json",
                r#"{"rendererOptions":{"skyline":{"enableScrollViewAutoSize":true}}}"#,
            )
            .write(
                "pages/index/index.wxml",
                r#"<view class="panel"><scroll-view class="list"/></view>"#,
            )
            .write(
                "pages/index/index.wxss",
                ".panel { display: flex; flex-direction: column; height: 100vh; }\n.list { flex: 1; }",
            )
            .write("pages/plain/plain.json", "{}")
            .write(
                "pages/plain/plain.wxml",
                r#"<view class="panel"><scroll-view class="list"/></view>"#,
            )
            .write(
                "pages/plain/plain.wxss",
                ".panel { display: flex; flex-direction: column; }\n.list { flex: 1; }",
            );
        let diagnostics = ScrollViewHeight.check(&fixture.project());
        assert_eq!(diagnostics.len(), 2, "{diagnostics:#?}");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("顶开") && d.path.ends_with("pages/index/index.wxml")),
            "autoSize 页走 measurable 分支: {diagnostics:#?}"
        );
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("塌成 0") && d.path.ends_with("pages/plain/plain.wxml")),
            "未开的页仍按默认分支: {diagnostics:#?}"
        );
    }
}
