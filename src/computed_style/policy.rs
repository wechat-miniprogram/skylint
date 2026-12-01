//! 属性口径：哪些属性可以直接比、哪些要先归一、哪些根本不该比。
//!
//! 表里的每一条都来自实测（真实工程 + 受控夹具），不是猜的：
//!
//! - 归一：同一语义在两端序列化成不同字符串（颜色 alpha 范围、圆角的双值写法、
//!   无单位行高、长度的亚像素差、`z-index` 的数值格式）。
//! - `Equiv`：两端各有一个等价写法，命中任一对判等。只列**确定等价**的组合——写了
//!   真值（如 `justify-content: center`）仍然算差异。
//! - `Skip`：两端语义上不是同一个量，或序列化差异目前无法收敛。跳过会连同原因进报告。
//!
//! 还有一类不是「跳过」也不是「等价」的差异：**引擎默认值不同**（`position` 默认
//! `relative` vs `static`、`box-sizing` 默认 `border-box` vs `content-box`、`<text>`
//! 算出 `block` vs `inline`）。它们是真实差异，值得看见，但每条都是常数项，会把
//! 用户代码的差异淹没。所以照常算差异、额外标成「引擎默认值」，由报告分开呈现。
//!
//! 与 `docs/COMPUTED-STYLE.md`「属性口径」对应：文档讲为什么，这里讲怎么算。

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Policy {
    /// 原值比较：能解析成 px / 数字的按数值比（带容差），否则按规范化字符串比。
    Compare,
    /// 颜色：`rgba(r, g, b, 255)` 与 `rgb(r, g, b)`、`rgba(..., 0.5)` 归一后比较。
    Color,
    /// 两端各有一个等价写法，命中任一对即判等。
    Equiv(&'static [(&'static str, &'static str)]),
    /// 无单位行高：按各自节点的 `font-size` 折算成 px 再比。
    Ratio,
    /// 不比，并给出原因（进报告）。
    Skip(&'static str),
}

/// `justify-content` 在 flex 容器上的等价默认值。WebView 报 `normal`，Skyline 报
/// `flex-start`，两者在 `flex-direction: row|column` 下同义。
const JUSTIFY_EQUIV: &[(&str, &str)] = &[("flex-start", "normal"), ("start", "normal")];
/// `align-content` 同理。
const ALIGN_CONTENT_EQUIV: &[(&str, &str)] = &[("auto", "normal")];
/// 最大尺寸默认值：两边都是「没有上限」。
const MAX_SIZE_EQUIV: &[(&str, &str)] = &[("auto", "none")];
/// 字间距默认值。
const LETTER_SPACING_EQUIV: &[(&str, &str)] = &[("0px", "normal")];
/// `z-index` 默认值（数值格式差异由 [`Policy::Compare`] 的数值比较兜住）。
const Z_INDEX_EQUIV: &[(&str, &str)] = &[("0", "auto")];
/// 无背景图时的空值写法。
const BACKGROUND_IMAGE_EQUIV: &[(&str, &str)] = &[("url(\"\")", "none"), ("url('')", "none")];
/// 未设置的定位偏移：Skyline 的 `position` 默认 `relative`，未写的偏移回 `0px`；
/// WebView 回 `auto`。两者都不产生位移——但**只对 static/relative 成立**，
/// absolute/fixed/sticky 上 `top: 0px` 与 `auto` 的位置完全不同，所以判定时要看
/// 两端的 `position`（见 [`equal`]）。
const OFFSET_EQUIV: &[(&str, &str)] = &[("0px", "auto")];

/// 颜色类属性：两端 alpha 范围不同（Skyline 0~255、WebView 0~1）。
const COLOR_PROPERTIES: &[&str] = &[
    "color",
    "background-color",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "outline-color",
    "caret-color",
    "text-decoration-color",
    "text-emphasis-color",
    "column-rule-color",
    "row-rule-color",
    "flood-color",
    "lighting-color",
    "stop-color",
    "fill",
    "stroke",
];

/// 序列化差异暂时无法收敛、且不是用户代码问题的属性。
fn skipped(prop: &str) -> Option<&'static str> {
    match prop {
        "font-family" => {
            Some("Skyline 按声明输出带引号的字体栈，WebView 部分页面回落到系统默认字体")
        }
        "vertical-align" => Some("WebView 给 used px，Skyline 保留关键字（baseline/normal）"),
        "transform-origin" => Some("WebView 把百分比解析成 used px，Skyline 保留 50% 50%"),
        "transform" => Some("Skyline 保留作者写法（translate/scale），WebView 归一成 matrix"),
        "box-shadow" => Some("参数顺序与颜色位置不同，尚未归一"),
        "text-shadow" => Some("同 box-shadow：序列化顺序不同，尚未归一"),
        "filter" => Some("Skyline 只应用第一个函数，computed 仍回显完整串"),
        "backdrop-filter" => Some("同 filter"),
        _ => None,
    }
}

pub fn policy_for(prop: &str) -> Policy {
    if let Some(reason) = skipped(prop) {
        return Policy::Skip(reason);
    }
    if COLOR_PROPERTIES.contains(&prop) {
        return Policy::Color;
    }
    match prop {
        "justify-content" => Policy::Equiv(JUSTIFY_EQUIV),
        "align-content" => Policy::Equiv(ALIGN_CONTENT_EQUIV),
        "max-width" | "max-height" => Policy::Equiv(MAX_SIZE_EQUIV),
        "letter-spacing" => Policy::Equiv(LETTER_SPACING_EQUIV),
        "z-index" => Policy::Equiv(Z_INDEX_EQUIV),
        "background-image" => Policy::Equiv(BACKGROUND_IMAGE_EQUIV),
        "top" | "right" | "bottom" | "left" => Policy::Equiv(OFFSET_EQUIV),
        "line-height" => Policy::Ratio,
        _ => Policy::Compare,
    }
}

/// 引擎默认值差异：真实存在、但不该算在用户代码头上。
///
/// 只用于给差异打标签，不参与判等——去掉这些差异会让迁移者以为两端一致。
pub fn engine_default(prop: &str, skyline: &str, webview: &str) -> bool {
    let same = |a: &str, b: &str| (skyline == a && webview == b) || (skyline == b && webview == a);
    match prop {
        "position" => same("relative", "static"),
        "box-sizing" => same("border-box", "content-box"),
        // `<text>` 在 Skyline 里算出 block、WebView 里是 inline（开不开
        // `defaultDisplayBlock` 都一样）。
        "display" => same("block", "inline"),
        // flex item 上 `min-*: auto` 解析成内容最小尺寸，与 `0px` 不等价，所以不当
        // 等价处理；但两端「默认值写法不同」这件事本身是引擎差异。
        "min-width" | "min-height" => same("auto", "0px"),
        _ => false,
    }
}

/// 比一个属性值。两侧的其它属性（`font-size`、`position`）会影响判定。
pub fn equal(prop: &str, left: &str, right: &str, left_side: &Side, right_side: &Side) -> bool {
    let (a, b) = (left.trim(), right.trim());
    if a == b {
        return true;
    }
    match policy_for(prop) {
        Policy::Skip(_) => false,
        // 等价对只是「额外认为相等」，不替掉通用比较：`z-index` 的两端数值格式
        // 差异（`1e+09` / `999999999`）要靠通用比较兜。
        Policy::Equiv(pairs) => {
            let paired = pairs
                .iter()
                .any(|&(x, y)| (a == x && b == y) || (a == y && b == x));
            if paired && is_offset(prop) {
                // 偏移的等价只在 static/relative 上成立。
                return matches!(left_side.position(), "static" | "relative" | "")
                    && matches!(right_side.position(), "static" | "relative" | "");
            }
            paired || compare_generic(prop, a, b)
        }
        Policy::Color => match (parse_color(a), parse_color(b)) {
            (Some(x), Some(y)) => x.close_to(y),
            _ => false,
        },
        Policy::Ratio => ratio_equal(a, b, left_side, right_side),
        Policy::Compare => compare_generic(prop, a, b),
    }
}

fn is_offset(prop: &str) -> bool {
    matches!(prop, "top" | "right" | "bottom" | "left")
}

/// 无单位行高（`1.2`）与 px（`16.77px`）折算后比较。
///
/// 容差用相对量（1%）：0.5px 是为 rpx 换算的亚像素噪声准备的，用在派生字号上会把
/// `line-height: 1.2` 与 `1.236` 判成相等。
fn ratio_equal(a: &str, b: &str, left_side: &Side, right_side: &Side) -> bool {
    match (parse_number(a), parse_number(b)) {
        (Some(ratio), None) => match (parse_px(b), left_side.font_size()) {
            (Some(px), Some(size)) => relative_close(ratio * size, px),
            _ => false,
        },
        (None, Some(ratio)) => match (parse_px(a), right_side.font_size()) {
            (Some(px), Some(size)) => relative_close(px, ratio * size),
            _ => false,
        },
        _ => compare_generic("line-height", a, b),
    }
}

/// 通用比较：长度按 0.5px 容差（rpx 换算的亚像素差），数字按相对容差，
/// 圆角双值收成单值，其余按规范化字符串。
fn compare_generic(prop: &str, a: &str, b: &str) -> bool {
    if let (Some(x), Some(y)) = (parse_px(a), parse_px(b)) {
        return close(x, y);
    }
    if let (Some(x), Some(y)) = (parse_number(a), parse_number(b)) {
        return close_number(x, y);
    }
    if is_radius(prop) {
        return normalize_radius(a) == normalize_radius(b);
    }
    a == b
}

/// `0px 0px` 与 `0px`、`50% 50%` 与 `50%` 是同一个圆角，收到单值再比。
///
/// 只对圆角生效：`background-size: 100% 100%` 与 `100%`（= `100% auto`）语义不同，
/// 不能按同一条规则折叠。
fn is_radius(prop: &str) -> bool {
    prop == "border-radius" || prop.ends_with("-radius")
}

fn normalize_radius(value: &str) -> String {
    let parts: Vec<&str> = value.split_whitespace().collect();
    match parts.as_slice() {
        [x, y] if x == y => (*x).to_owned(),
        _ => value.to_owned(),
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 0.5
}

fn relative_close(a: f64, b: f64) -> bool {
    let scale = a.abs().max(b.abs()).max(1.0);
    (a - b).abs() <= scale * 0.01
}

/// 数值比较用相对容差：Skyline 把大数序列化成 6 位有效数字（`1e+09`），
/// 与 `999999999` 天然差 1，这是格式问题不是渲染差异。
fn close_number(a: f64, b: f64) -> bool {
    let scale = a.abs().max(b.abs()).max(1.0);
    (a - b).abs() <= scale * 1e-6
}

fn parse_px(value: &str) -> Option<f64> {
    let number = value.strip_suffix("px")?;
    number.trim().parse::<f64>().ok()
}

fn parse_number(value: &str) -> Option<f64> {
    value.parse::<f64>().ok()
}

#[derive(Debug, Clone, Copy)]
struct Color {
    r: f64,
    g: f64,
    b: f64,
    /// 0~1
    a: f64,
}

impl Color {
    fn close_to(self, other: Self) -> bool {
        // 8 位量化后允许 1 的误差，吸收两端取整方式的不同。
        (self.r - other.r).abs() <= 1.0
            && (self.g - other.g).abs() <= 1.0
            && (self.b - other.b).abs() <= 1.0
            && (self.a - other.a).abs() <= 0.01
    }
}

/// 解析 `rgb()` / `rgba()` / `transparent`。
///
/// alpha 的判断不能只看有没有第四个分量——Skyline 用 0~255、WebView 用 0~1，
/// 所以按「是否大于 1」区分。
fn parse_color(value: &str) -> Option<Color> {
    let value = value.trim();
    if value == "transparent" {
        return Some(Color {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        });
    }
    let inner = value
        .strip_prefix("rgba(")
        .or_else(|| value.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() < 3 {
        return None;
    }
    let r = parts[0].parse::<f64>().ok()?;
    let g = parts[1].parse::<f64>().ok()?;
    let b = parts[2].parse::<f64>().ok()?;
    let a = match parts.get(3) {
        None => 1.0,
        Some(raw) => match raw.trim().parse::<f64>().ok()? {
            v if v > 1.0 => v / 255.0,
            v => v,
        },
    };
    Some(Color { r, g, b, a })
}

/// 某一侧参与比较的上下文：`font-size` 与 `position`。
pub struct Side<'a> {
    pub styles: &'a BTreeMap<String, String>,
}

impl<'a> Side<'a> {
    pub fn new(styles: &'a BTreeMap<String, String>) -> Self {
        Self { styles }
    }

    pub fn font_size(&self) -> Option<f64> {
        self.styles.get("font-size").and_then(|v| parse_px(v))
    }

    pub fn display(&self) -> &str {
        self.styles.get("display").map(String::as_str).unwrap_or("")
    }

    pub fn position(&self) -> &str {
        self.styles
            .get("position")
            .map(String::as_str)
            .unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styles(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn eq(prop: &str, a: &str, b: &str) -> bool {
        let left = styles(&[]);
        let right = styles(&[]);
        equal(prop, a, b, &Side::new(&left), &Side::new(&right))
    }

    fn eq_with(
        prop: &str,
        a: &str,
        b: &str,
        left: &[(&str, &str)],
        right: &[(&str, &str)],
    ) -> bool {
        let (l, r) = (styles(left), styles(right));
        equal(prop, a, b, &Side::new(&l), &Side::new(&r))
    }

    #[test]
    fn colors_fold_alpha_range() {
        assert!(eq("color", "rgba(0, 0, 0, 255)", "rgb(0, 0, 0)"));
        assert!(eq("color", "rgba(0, 0, 0, 128)", "rgba(0, 0, 0, 0.5)"));
        assert!(eq("color", "rgba(0, 0, 0, 0)", "transparent"));
        assert!(!eq("color", "rgba(0, 0, 0, 255)", "rgb(0, 0, 255)"));
    }

    #[test]
    fn lengths_tolerate_subpixel() {
        assert!(eq("width", "19.9988px", "19.9766px"));
        assert!(!eq("width", "19.9988px", "20.6px"));
    }

    #[test]
    fn radius_twins_collapse_only_on_radius_properties() {
        assert!(eq("border-top-left-radius", "0px 0px", "0px"));
        assert!(eq("border-top-left-radius", "50% 50%", "50%"));
        assert!(!eq("border-top-left-radius", "0px 5px", "0px"));
        // 同样的双值形状在别的属性上语义不同（100% 100% ≠ 100% auto）。
        assert!(!eq("background-size", "100% 100%", "100%"));
    }

    #[test]
    fn z_index_uses_numbers_and_default_pair() {
        assert!(eq("z-index", "1e+09", "999999999"));
        assert!(eq("z-index", "0", "auto"));
        assert!(!eq("z-index", "3", "auto"));
    }

    #[test]
    fn equivalent_defaults_are_paired_but_real_values_still_differ() {
        assert!(eq("justify-content", "flex-start", "normal"));
        assert!(!eq("justify-content", "center", "normal"));
        assert!(eq("max-width", "auto", "none"));
        assert!(eq("letter-spacing", "0px", "normal"));
        assert!(eq("background-image", "url(\"\")", "none"));
    }

    #[test]
    fn min_size_auto_is_not_equivalent_to_zero() {
        // flex item 上 `min-width: auto` 是内容最小尺寸，与 `0px` 不同。
        assert!(!eq("min-width", "auto", "0px"));
        // 但它是引擎默认值差异，报告里会单独标出来。
        assert!(engine_default("min-width", "auto", "0px"));
    }

    #[test]
    fn unset_offsets_are_equivalent_only_without_positioning() {
        assert!(eq_with(
            "top",
            "0px",
            "auto",
            &[("position", "relative")],
            &[("position", "static")]
        ));
        // absolute 上 top:0px 与 top:auto 位置完全不同。
        assert!(!eq_with(
            "top",
            "0px",
            "auto",
            &[("position", "absolute")],
            &[("position", "static")]
        ));
        assert!(!eq_with(
            "left",
            "20px",
            "auto",
            &[("position", "relative")],
            &[("position", "static")]
        ));
    }

    #[test]
    fn unitless_line_height_folds_against_font_size() {
        assert!(eq_with(
            "line-height",
            "1.2",
            "16.7695px",
            &[("font-size", "14px")],
            &[("font-size", "14px")]
        ));
        // 1.2 与 1.236 差 3%，不能被 0.5px 的绝对容差吞掉。
        assert!(!eq_with(
            "line-height",
            "1.2",
            "17.304px",
            &[("font-size", "14px")],
            &[("font-size", "14px")]
        ));
        // 右端给无单位值：用右端的 font-size 折算。
        assert!(eq_with(
            "line-height",
            "16.8px",
            "1.2",
            &[("font-size", "14px")],
            &[("font-size", "14px")]
        ));
        assert!(eq("line-height", "18px", "17.9883px"));
    }

    #[test]
    fn skipped_properties_report_reason() {
        assert!(matches!(policy_for("font-family"), Policy::Skip(_)));
        assert!(matches!(policy_for("vertical-align"), Policy::Skip(_)));
        assert!(matches!(policy_for("transform"), Policy::Skip(_)));
        assert_eq!(policy_for("display"), Policy::Compare);
        assert_eq!(policy_for("color"), Policy::Color);
    }

    #[test]
    fn engine_defaults_are_labeled_not_suppressed() {
        assert!(engine_default("position", "relative", "static"));
        assert!(engine_default("box-sizing", "border-box", "content-box"));
        assert!(engine_default("display", "block", "inline"));
        assert!(!engine_default("display", "flex", "block"));
        assert!(!engine_default("color", "rgb(0,0,0)", "rgb(255,0,0)"));
    }
}
