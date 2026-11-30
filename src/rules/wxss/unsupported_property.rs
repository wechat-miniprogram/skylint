//! Skyline 下完全不生效的属性。

use crate::project::Project;
use crate::rules::{Rule, RuleMeta, VisualCase, VisualExpect};
use crate::{Diagnostic, Severity};

use super::dict_table::table;
use super::visit_matching_rules;
use crate::input::wxml::WxmlDoc;

use std::collections::HashMap;
use std::rc::Rc;

pub struct UnsupportedProperty;

impl UnsupportedProperty {
    pub const ID: &'static str = "skyline/unsupported-property";
}

/// 视觉用例：Skyline 完全不存在的属性被整条丢弃。
static VISUAL_CASES: &[VisualCase] = &[
    VisualCase {
        wxml: r#"<view class="title" id="target">hello world</view>"#,
        wxss: ".title { font-size: 24px; line-height: 32px; color: #223; text-transform: uppercase; }\n",
        js: None,
        expect: VisualExpect::Differ,
        note: "`text-transform: uppercase` 在 WebView 把文字变大写，Skyline 丢弃该属性、保持原样",
        target: "#target",
    },
    VisualCase {
        wxml: r#"<view class="wrap">
  <view class="pic">图片</view>
  <view class="text" id="target">这段文字在 WebView 里环绕在浮动元素右侧，在 Skyline 里落到它下面。</view>
</view>"#,
        wxss: ".wrap { display: block; width: 300px; background: #f5f5f5; }\n.pic { float: left; width: 80px; height: 80px; margin-right: 8px; background: #f0a020; }\n.text { font-size: 14px; line-height: 22px; color: #222; }\n",
        js: None,
        expect: VisualExpect::Differ,
        note: "`float: left` 在 WebView 让文字环绕图片，Skyline 丢弃 float 后图片独占一行、文字下移",
        target: "#target",
    },
    VisualCase {
        wxml: r#"<view class="para" id="target">首行缩进两字，后续行正常排列。</view>"#,
        wxss: ".para { display: block; width: 220px; font-size: 14px; line-height: 22px; color: #222; text-indent: 2em; }\n",
        js: None,
        expect: VisualExpect::Differ,
        note: "`text-indent: 2em` 在 WebView 缩进首行，Skyline 丢弃该属性后首行从左边缘开始",
        target: "#target",
    },
];

impl Rule for UnsupportedProperty {
    fn meta(&self) -> RuleMeta {
        RuleMeta {
            id: Self::ID,
            severity: Severity::Error,
            description: "声明了 Skyline 完全不支持的属性，该属性不会生效",
        }
    }

    fn visual_cases(&self) -> &'static [VisualCase] {
        VISUAL_CASES
    }

    /// 三个用例各丢一个属性：Skyline 侧直接取不到 `text-transform` / `float` / `text-indent`，
    /// WebView 侧有值（被丢弃的属性连 computed style 都不建）。
    fn visual_style_absent_props(&self) -> crate::rules::VisualStyleProps {
        &[("#target", &["text-transform", "float", "text-indent"])]
    }

    fn check(&self, project: &Project) -> Vec<Diagnostic> {
        let table = table();
        let mut docs: HashMap<String, Option<Rc<WxmlDoc>>> = HashMap::new();
        visit_matching_rules(project, |sheet, rule, out| {
            let doc = &sheet.doc;
            for decl in &rule.declarations {
                let name = decl.name.to_ascii_lowercase();
                let Some(advice) = table.property(&name) else {
                    continue;
                };
                if name == "line-clamp" && rule.declaration("-webkit-line-clamp").is_some() {
                    // 同一块里两条都写时只报一次（autoprefixer 产物很常见）。
                    continue;
                }
                // `word-break: break-all` 在两端都生效，且它允许在任意字符处断行，
                // 已经覆盖了 `word-wrap: break-word` 的效果，丢掉后者没有渲染差异。
                if name == "word-wrap"
                    && rule
                        .declaration("word-break")
                        .is_some_and(|decl| decl.value.trim().eq_ignore_ascii_case("break-all"))
                {
                    continue;
                }
                if super::is_css_wide_keyword(&decl.value) {
                    continue;
                }
                // 声明恰好等于初始值（`object-fit: fill`）：丢弃与不丢弃渲染一致。
                if super::dict_table::is_initial_value(&name, &decl.value) {
                    continue;
                }
                // `-webkit-line-clamp` 被丢弃，但宿主是带同一行数的 `<text max-lines>` 时，
                // 截断由属性完成，两端结果一致。
                if name == "-webkit-line-clamp"
                    && super::truncation_by_max_lines(
                        project,
                        sheet,
                        &rule.selectors,
                        &mut docs,
                        &decl.value,
                    )
                {
                    continue;
                }
                if super::overridden_in_renderer_branch(
                    project,
                    sheet,
                    rule,
                    &name,
                    self.target(),
                    &mut docs,
                ) {
                    continue;
                }
                // `float` 在 flex item 与脱离文档流的元素上本来就不生效（CSS 规范），
                // WebView 也忽略——两端一致，报「Skyline 不支持」是反着看。
                // 只豁免「命中的节点全都属于这两类」的情况。
                if name == "float"
                    && super::all_matches_satisfy(
                        project,
                        sheet,
                        &rule.selectors,
                        &mut docs,
                        |tree, element| {
                            crate::rules::wxml::is_out_of_flow(project, tree, element)
                                || tree.parent_of(element).is_some_and(|parent| {
                                    crate::rules::wxml::flex_container(project, tree, parent)
                                })
                        },
                    )
                {
                    continue;
                }
                let (line, column) = doc.position(decl.offset);
                let (end_line, end_column) = doc.position(decl.offset + decl.name.len());
                out.push(
                    Diagnostic::new(
                        Self::ID,
                        Severity::Error,
                        format!("`{name}` 属性在 Skyline 下不生效，该声明会被忽略"),
                        doc.path(),
                        line,
                        column,
                    )
                    .end(end_line, end_column)
                    .help(advice),
                );
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::rules::Rule;

    use super::UnsupportedProperty;
    use crate::rules::testutil::wxss::{messages, page};

    #[test]
    fn visual_case_unsupported_properties_are_reported() {
        let (_f, project) = page(
            "property-visual",
            r#"<view class="title" id="target">hello world</view>"#,
            ".title { font-size: 24px; line-height: 32px; color: #223; text-transform: uppercase; }",
        );
        let diags = UnsupportedProperty.check(&project);
        assert!(!diags.is_empty(), "{diags:#?}");
        assert!(diags.iter().any(|d| d.message.contains("`text-transform`")));
    }

    #[test]
    fn property_reports_unsupported_properties() {
        let (_f, project) = page(
            "property-positive",
            r#"<view class="a"/><view class="b"/><view class="c"/><view class="d"/><view class="e"/><view class="f"/><view class="g"/><view class="h"/><view class="i"/><view class="j"/>"#,
            r#"
            .a { float: left; }
            .b { writing-mode: vertical-rl; }
            .c { text-indent: 2em; }
            .d { mask-clip: content-box; }
            .e { justify-items: center; }
            .f { list-style-type: none; }
            .g { FLOAT: left; }
            .h { -webkit-line-clamp: 2; }
            .i { object-fit: cover; }
            .j { object-position: left top; }
            "#,
        );
        let diags = UnsupportedProperty.check(&project);
        assert_eq!(diags.len(), 10);
        assert!(diags.iter().all(|d| d.severity == crate::Severity::Error));
        assert!(diags.iter().any(|d| d.message.contains("`float`")));
        assert!(diags.iter().any(|d| d.message.contains("`writing-mode`")));
        assert!(diags.iter().any(|d| d.message.contains("`text-indent`")));
        assert!(diags.iter().any(|d| d.message.contains("`mask-clip`")));
        assert!(diags.iter().any(|d| d.message.contains("`justify-items`")));
        assert_eq!(diags[0].help.as_deref(), Some("使用 flex 布局"));
    }

    /// `float` 在 flex item 与脱离文档流的元素上本来就不生效，WebView 也忽略。
    ///
    /// 只豁免「命中的节点全都属于这两类」：只要有一处是普通块级子节点，
    /// 丢弃 float 就是真差异，照报。
    #[test]
    fn float_is_exempted_only_when_every_match_ignores_it() {
        let (_f, project) = page(
            "property-float-gating",
            r#"<view class="row"><image class="ic"/><view class="abs"/></view><view class="block"><image class="ic2"/></view>"#,
            r#"
            .row { display: flex; }
            .ic { float: right; }
            .abs { position: absolute; float: left; }
            .block { display: block; }
            .ic2 { float: left; }
            "#,
        );
        let diags = UnsupportedProperty.check(&project);
        assert_eq!(diags.len(), 1, "{diags:#?}");
        assert!(
            diags[0].message.contains("`float`") && diags[0].line == 6,
            "只有块级父级下的那个 float 该报：{diags:#?}"
        );
    }

    /// 声明恰好是属性的初始值（`object-fit: fill`、`background-clip: border-box`）时，
    /// 丢弃与不丢弃渲染结果相同。
    #[test]
    fn initial_values_are_not_reported() {
        let (_f, project) = page(
            "property-initial-values",
            r#"<view class="a"/><view class="b"/><view class="c"/><view class="d"/><view class="e"/><view class="f"/><view class="g"/>"#,
            r#"
            .a { object-fit: fill; }
            .b { background-clip: border-box; }
            .c { background-origin: padding-box; }
            .d { mask-clip: border-box; }
            .e { float: none; }
            .f { list-style-type: disc; }
            .g { object-fit: cover; }
            "#,
        );
        let diags = UnsupportedProperty.check(&project);
        assert_eq!(diags.len(), 1, "{diags:#?}");
        assert!(diags[0].message.contains("`object-fit`"));
    }

    #[test]
    fn property_ignores_custom_properties_values_and_prefixed_names() {
        let (_f, project) = page(
            "property-negative",
            r#"<view class="a"/><view class="b"/><view class="c"/><view class="d"/><view class="e"/><view class="f"/><view class="g"/><view class="h"/><view class="i"/>"#,
            r#"
            .a { --float: left; }
            .b { -wx-contain: size; }
            .c { content: "float"; }
            .d { transition-property: float; }
            .e { -webkit-mask-clip: border-box; }
            .f { color: red; }
            .g { --writing-mode: vertical-rl; }
            .h { border-left: 1px solid red; }
            .i { mask-position: center; }
            "#,
        );
        assert_eq!(
            messages(&UnsupportedProperty, &project),
            Vec::<String>::new()
        );
    }

    #[test]
    fn property_reports_missing_property_ids() {
        let (_f, project) = page(
            "property-unconditional",
            r#"<view class="c"/><view class="d"/>"#,
            r#"
            .c { text-transform: uppercase; }
            .d { user-select: none; }
            "#,
        );
        let diags = UnsupportedProperty.check(&project);
        assert_eq!(diags.len(), 2, "{diags:#?}");
        assert!(diags.iter().all(|d| d.severity == crate::Severity::Error));
        assert!(diags[0].message.contains("`text-transform`"));
        assert!(diags[1].message.contains("`user-select`"));
        assert!(diags[1].help.as_deref().unwrap().contains("user-select"));
    }

    /// `word-wrap` 是 `overflow-wrap` 的旧名，引擎属性表里同样没有；`normal` 是初始值，
    /// 同一块又写了 `word-break: break-all` 时断行效果已被覆盖，两者都不报。
    #[test]
    fn word_wrap_is_reported_unless_redundant() {
        let (_f, project) = page(
            "property-word-wrap",
            r#"<view class="a"/><view class="b"/><view class="c"/>"#,
            r#"
            .a { word-wrap: break-word; }
            .b { word-wrap: normal; }
            .c { word-wrap: break-word; word-break: break-all; }
            "#,
        );
        let diags = UnsupportedProperty.check(&project);
        assert_eq!(diags.len(), 1, "{diags:#?}");
        assert!(diags[0].message.contains("`word-wrap`"));
        assert_eq!(diags[0].help.as_deref(), Some("使用 word-break"));
    }

    /// `clip-path` 在引擎里没有对应属性 id，描边式擦除动画会整条失效；`none` 是初始值。
    #[test]
    fn clip_path_is_reported_unless_none() {
        let (_f, project) = page(
            "property-clip-path",
            r#"<view class="a"/><view class="b"/>"#,
            r#"
            .a { clip-path: inset(0 100% 0 0); }
            .b { clip-path: none; }
            "#,
        );
        let diags = UnsupportedProperty.check(&project);
        assert_eq!(diags.len(), 1, "{diags:#?}");
        assert!(diags[0].message.contains("`clip-path`"));
    }

    #[test]
    fn animation_play_state_takes_effect_statically() {
        // 引擎会为它发 Diag，但 Parse 返回的是有效值，
        // 且运行时读 PlayStateList 判 kPaused——静态写法生效。
        let (_f, project) = page(
            "property-animation",
            r#"<view class="a"/><view class="b"/>"#,
            r#"
            .a { animation-play-state: paused; }
            .b { animation-play-state: running; }
            "#,
        );
        assert_eq!(
            messages(&UnsupportedProperty, &project),
            Vec::<String>::new()
        );
    }

    #[test]
    fn css_wide_keyword_is_not_reported() {
        // `unset` 是迁移工程关掉 WebView 侧写法的手段，不是「用了不支持的值」。
        let (_f, project) = page(
            "property-wide-keyword",
            r#"<view class="a"/><view class="b"/><view class="c"/><view class="d"/>"#,
            r#"
            .a { float: unset; }
            .b { -webkit-line-clamp: unset; }
            .c { writing-mode: initial; }
            .d { text-indent: revert; }
            "#,
        );
        assert_eq!(
            messages(&UnsupportedProperty, &project),
            Vec::<String>::new()
        );
    }

    #[test]
    fn skyline_branch_override_exempts_the_base_declaration() {
        let (_f, project) = page(
            "property-skyline-branch",
            r#"<text class="name {{renderer}}">x</text>"#,
            r#"
            .name { -webkit-line-clamp: 2; float: left; }
            .name.skyline { -webkit-line-clamp: unset; float: unset; }
            "#,
        );
        assert_eq!(
            messages(&UnsupportedProperty, &project),
            Vec::<String>::new()
        );
    }

    #[test]
    fn skyline_branch_without_renderer_binding_is_still_reported() {
        // 元素 class 里没有 renderer：那个分支不会生效，基础声明就是真问题。
        let (_f, project) = page(
            "property-skyline-static",
            r#"<text class="name">x</text>"#,
            r#"
            .name { -webkit-line-clamp: 2; }
            .name.skyline { -webkit-line-clamp: unset; }
            "#,
        );
        assert_eq!(messages(&UnsupportedProperty, &project).len(), 1);
    }

    #[test]
    fn descendant_written_branch_does_not_exempt_the_base_declaration() {
        // `.name .skyline` 是后代关系，不是同元素的变体：`.name` 的声明没被覆盖。
        let (_f, project) = page(
            "property-skyline-descendant",
            r#"<text class="name {{renderer}}">x</text>"#,
            r#"
            .name { -webkit-line-clamp: 2; }
            .name .skyline { -webkit-line-clamp: unset; }
            "#,
        );
        assert_eq!(messages(&UnsupportedProperty, &project).len(), 1);
    }

    /// 分支类名不必叫 `skyline`：把 `renderer` 代成两个取值后只在一边出现的类，
    /// 同样是直接证据。
    ///
    /// `class="name {{renderer === 'skyline' ? 'sky' : ''}}"` 下 `.name.sky` 就是
    /// Skyline 分支——旧实现只认 `.name.skyline`，这种写法会被报成真问题。
    #[test]
    fn branch_class_name_does_not_have_to_be_the_vocabulary() {
        let (_f, project) = page(
            "property-skyline-ternary",
            r#"<text class="name {{renderer === 'skyline' ? 'sky' : ''}}">x</text>"#,
            r#"
            .name { -webkit-line-clamp: 2; }
            .name.sky { -webkit-line-clamp: unset; }
            "#,
        );
        assert_eq!(
            messages(&UnsupportedProperty, &project),
            Vec::<String>::new()
        );
    }

    #[test]
    fn property_names_are_matched_exactly_not_by_substring() {
        let (_f, project) = page(
            "property-attribution",
            r#"<view class="a"/>"#,
            r#"
            .a { background-clip: padding-box; }
            "#,
        );
        let diags = UnsupportedProperty.check(&project);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("`background-clip`"));
        assert!(!diags[0].message.contains("mask-clip"));
    }
}
