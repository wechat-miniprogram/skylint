//! 快照对比：配对、排除不可比节点、按属性口径判等、聚合差异。
//!
//! 三道门槛（顺序即优先级，每个被排除的节点只记一个原因）：
//!
//! 1. **路径未配对**：一侧有、另一侧没有。页面结构不同，这条路径没有对应物。
//! 2. **class 不一致**：class 由框架按数据生成，两端数据相同则必然相同；不同说明
//!    两个实例的状态不一样（选中项、展开项、组件内部状态），同一路径指向的不是
//!    同一个节点。该路径**整棵子树**排除。
//! 3. **未渲染子树**：`display: none` 的节点两端都不布局，属性值没有可比性。同样
//!    按子树排除。
//!
//! 排除必须计数并带原因：否则「差异变少」和「数据变少」看起来一样。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::policy::{self, Policy, Side};
use super::snapshot::{Node, Renderer, Snapshot};

/// 只在「两端都渲染了」的节点上有意义的属性：inline / none 的盒子上 width/height
/// 两端口径不同（Skyline 报 0px，WebView 报 auto 或上一次布局值）。
const LAYOUT_SIZE_PROPERTIES: &[&str] = &["width", "height"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub pages: Vec<PageDiff>,
    /// 只在某一侧出现的页面。
    pub unpaired_pages: Vec<UnpairedPage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnpairedPage {
    pub page: String,
    /// 出现在哪一侧。
    pub renderer: String,
    pub nodes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageDiff {
    pub page: String,
    pub skyline_nodes: usize,
    pub webview_nodes: usize,
    /// 路径在两端都存在的节点数。
    pub paired: usize,
    /// 通过全部门槛、真正参与了属性比较的节点数。
    pub comparable: usize,
    pub excluded: Excluded,
    /// 数据来源不一致的提示（视口 / 版本 / 节点数），不参与判定但影响结论可信度。
    pub notes: Vec<String>,
    pub properties: Vec<PropertyDiff>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Excluded {
    /// 只出现在 Skyline 侧的路径数。
    pub unmatched_skyline: usize,
    /// 只出现在 WebView 侧的路径数。
    pub unmatched_webview: usize,
    /// 两端都有但 class 不同：状态不一致，连子树一起排除。
    pub class_mismatch: usize,
    /// 落在 `display: none` 子树里。
    pub hidden: usize,
    /// 祖先落在 class 不一致的子树里，整棵子树排除。
    pub under_dirty: usize,
}

impl Excluded {
    pub fn total(&self) -> usize {
        self.unmatched_skyline
            + self.unmatched_webview
            + self.class_mismatch
            + self.hidden
            + self.under_dirty
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyDiff {
    pub property: String,
    /// 参与比较的节点数（两者都取到了该属性）。
    pub compared: usize,
    /// 判为不同的节点数（含引擎默认值）。
    pub differing: usize,
    /// 其中属于引擎默认值的部分（`position` relative/static 之类）。
    pub known_default: usize,
    /// 按值组合聚合，数量多的在前。
    pub values: Vec<ValuePair>,
    /// 该属性在一侧取不到（例如 Skyline 没有 `float`）。
    pub missing_skyline: usize,
    pub missing_webview: usize,
    /// 被口径表跳过的节点数与原因。
    pub skipped: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValuePair {
    pub skyline: String,
    pub webview: String,
    pub count: usize,
    /// 这一组值属于引擎默认值差异（`relative` vs `static` 之类）。
    pub known_default: bool,
}

impl Comparison {
    /// 全部页面的差异总数（含引擎默认值）。
    pub fn differing(&self) -> usize {
        self.pages
            .iter()
            .flat_map(|page| &page.properties)
            .map(|property| property.differing)
            .sum()
    }

    /// 去掉引擎默认值之后的差异数：用户代码真正要关心的量。
    pub fn unexplained(&self) -> usize {
        self.pages
            .iter()
            .flat_map(|page| &page.properties)
            .map(|property| property.differing - property.known_default)
            .sum()
    }

    pub fn comparable(&self) -> usize {
        self.pages.iter().map(|page| page.comparable).sum()
    }
}

/// 配对两份快照并按页面比较。页面按 `page` 字段配对。
pub fn run(skyline: &[Snapshot], webview: &[Snapshot]) -> Result<Comparison> {
    check_sides(skyline, Renderer::Skyline, "Skyline")?;
    check_sides(webview, Renderer::Webview, "WebView")?;

    let sky_by_page = by_page(skyline, "skyline")?;
    let wv_by_page = by_page(webview, "webview")?;

    let mut pages = Vec::new();
    for (page, sky) in &sky_by_page {
        if let Some(wv) = wv_by_page.get(page) {
            pages.push(compare_page(page, sky, wv)?);
        }
    }
    let mut unpaired_pages = Vec::new();
    for (page, sky) in &sky_by_page {
        if !wv_by_page.contains_key(page) {
            unpaired_pages.push(UnpairedPage {
                page: (*page).to_owned(),
                renderer: Renderer::Skyline.as_str().to_owned(),
                nodes: sky.nodes.len(),
            });
        }
    }
    for (page, wv) in &wv_by_page {
        if !sky_by_page.contains_key(page) {
            unpaired_pages.push(UnpairedPage {
                page: (*page).to_owned(),
                renderer: Renderer::Webview.as_str().to_owned(),
                nodes: wv.nodes.len(),
            });
        }
    }
    Ok(Comparison {
        pages,
        unpaired_pages,
    })
}

/// 传反了、或者同一目录传两次，都会让报告看起来正常却毫无意义。
fn check_sides(snapshots: &[Snapshot], expected: Renderer, label: &str) -> Result<()> {
    for snapshot in snapshots {
        if snapshot.renderer != expected {
            bail!(
                "{} 侧收到了 {} 的快照（page = {}），两个参数传反了？",
                label,
                snapshot.renderer.as_str(),
                snapshot.page
            );
        }
    }
    Ok(())
}

fn by_page<'a>(snapshots: &'a [Snapshot], side: &str) -> Result<BTreeMap<&'a str, &'a Snapshot>> {
    let mut map = BTreeMap::new();
    for snapshot in snapshots {
        if let Some(previous) = map.insert(snapshot.page.as_str(), snapshot) {
            bail!(
                "{} 侧有同一页的两份快照（{}）：一份是 {} 个节点、另一份是 {} 个节点。\
                 采集时每次只写一份，出现两份说明状态不同，先删掉再比",
                side,
                snapshot.page,
                previous.nodes.len(),
                snapshot.nodes.len()
            );
        }
    }
    Ok(map)
}

fn compare_page(page: &str, sky: &Snapshot, wv: &Snapshot) -> Result<PageDiff> {
    let sky_index = index(sky, page, "skyline")?;
    let wv_index = index(wv, page, "webview")?;

    let mut excluded = Excluded::default();

    // 门槛 1：路径配对。
    for path in sky_index.keys() {
        if !wv_index.contains_key(path) {
            excluded.unmatched_skyline += 1;
        }
    }
    for path in wv_index.keys() {
        if !sky_index.contains_key(path) {
            excluded.unmatched_webview += 1;
        }
    }

    // 门槛 2：class 一致性。不一致说明两端状态不同，子树整体不可信。
    let mut dirty: Vec<Vec<String>> = Vec::new();
    for (path, sky_node) in &sky_index {
        if let Some(wv_node) = wv_index.get(path)
            && sky_node.class != wv_node.class
        {
            excluded.class_mismatch += 1;
            dirty.push(path.clone());
        }
    }

    // 门槛 3：未渲染子树。
    let sky_hidden = hidden_roots(&sky_index);
    let wv_hidden = hidden_roots(&wv_index);
    let hidden = |path: &[String]| under_any(path, &sky_hidden) || under_any(path, &wv_hidden);

    let mut comparable: Vec<(&Vec<String>, &Node, &Node)> = Vec::new();
    for (path, sky_node) in &sky_index {
        let Some(wv_node) = wv_index.get(path) else {
            continue;
        };
        if sky_node.class != wv_node.class {
            continue;
        }
        if hidden(path) {
            excluded.hidden += 1;
            continue;
        }
        if under_any(path, &dirty) {
            excluded.under_dirty += 1;
            continue;
        }
        comparable.push((path, sky_node, wv_node));
    }

    let paired = sky_index
        .keys()
        .filter(|path| wv_index.contains_key(*path))
        .count();

    // 属性集合取两端全部节点（含被排除的）：只在被排除节点上出现的属性也要能在
    // 报告里看到它「没参与比较」，否则会静默消失。
    let mut props: BTreeSet<&str> = BTreeSet::new();
    for node in sky.nodes.iter().chain(wv.nodes.iter()) {
        props.extend(node.styles.keys().map(String::as_str));
    }

    let mut properties: Vec<PropertyDiff> = props
        .into_iter()
        .map(|prop| diff_property(prop, &comparable))
        .collect();
    properties.sort_by(|a, b| {
        b.differing
            .cmp(&a.differing)
            .then_with(|| b.compared.cmp(&a.compared))
            .then_with(|| a.property.cmp(&b.property))
    });

    Ok(PageDiff {
        page: page.to_owned(),
        skyline_nodes: sky.nodes.len(),
        webview_nodes: wv.nodes.len(),
        paired,
        comparable: comparable.len(),
        excluded,
        notes: notes(sky, wv, paired),
        properties,
    })
}

/// 这些都不参与判定，但会让结论不可信，必须说出来。
fn notes(sky: &Snapshot, wv: &Snapshot, paired: usize) -> Vec<String> {
    let mut notes = Vec::new();
    if sky.nodes.len() != wv.nodes.len() {
        notes.push(format!(
            "节点数不同（{} vs {}）：位置编码可能错位，未配对的部分不算差异",
            sky.nodes.len(),
            wv.nodes.len()
        ));
    } else if paired == 0 && !sky.nodes.is_empty() {
        notes.push("一条路径都没对上：两份快照的位置编码不是同一套".to_owned());
    }
    if let (Some(a), Some(b)) = (&sky.viewport, &wv.viewport)
        && !a.same_as(b)
    {
        notes.push(format!(
            "视口不一致（{}×{}@{} vs {}×{}@{}），px 值整体不可比",
            a.width, a.height, a.dpr, b.width, b.height, b.dpr
        ));
    }
    if let (Some(a), Some(b)) = (&sky.engine, &wv.engine)
        && a.sdk != b.sdk
    {
        notes.push(format!(
            "基础库版本不一致（{:?} vs {:?}），属性集合可能不同",
            a.sdk, b.sdk
        ));
    }
    if let (Some(a), Some(b)) = (&sky.state, &wv.state)
        && a.data_hash != b.data_hash
    {
        notes.push("页面数据指纹不一致，两端可能不是同一个状态".to_owned());
    }
    notes
}

fn diff_property(prop: &str, comparable: &[(&Vec<String>, &Node, &Node)]) -> PropertyDiff {
    let policy = policy::policy_for(prop);
    let mut values: HashMap<(String, String, bool), usize> = HashMap::new();
    let mut compared = 0;
    let mut differing = 0;
    let mut known_default = 0;
    let mut skipped = 0;
    let mut missing_skyline = 0;
    let mut missing_webview = 0;

    for (_, sky_node, wv_node) in comparable {
        let (Some(sky_value), Some(wv_value)) =
            (sky_node.styles.get(prop), wv_node.styles.get(prop))
        else {
            if sky_node.styles.contains_key(prop) {
                missing_webview += 1;
            } else if wv_node.styles.contains_key(prop) {
                missing_skyline += 1;
            }
            continue;
        };

        if matches!(policy, Policy::Skip(_)) {
            skipped += 1;
            continue;
        }
        // 未渲染 / 行内盒子上 width/height 两端口径不同。
        if LAYOUT_SIZE_PROPERTIES.contains(&prop)
            && (matches!(Side::new(&sky_node.styles).display(), "inline" | "none")
                || matches!(Side::new(&wv_node.styles).display(), "inline" | "none"))
        {
            skipped += 1;
            continue;
        }

        compared += 1;
        let sky_side = Side::new(&sky_node.styles);
        let wv_side = Side::new(&wv_node.styles);
        if !policy::equal(prop, sky_value, wv_value, &sky_side, &wv_side) {
            differing += 1;
            let default = policy::engine_default(prop, sky_value, wv_value);
            if default {
                known_default += 1;
            }
            *values
                .entry((sky_value.clone(), wv_value.clone(), default))
                .or_default() += 1;
        }
    }

    let mut values: Vec<ValuePair> = values
        .into_iter()
        .map(|((skyline, webview, known_default), count)| ValuePair {
            skyline,
            webview,
            count,
            known_default,
        })
        .collect();
    values.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.skyline.cmp(&b.skyline))
    });

    PropertyDiff {
        property: prop.to_owned(),
        compared,
        differing,
        known_default,
        values,
        missing_skyline,
        missing_webview,
        skipped,
        skip_reason: match policy {
            Policy::Skip(reason) => Some(reason.to_owned()),
            _ => None,
        },
    }
}

fn index<'a>(
    snapshot: &'a Snapshot,
    page: &str,
    side: &str,
) -> Result<BTreeMap<Vec<String>, &'a Node>> {
    let mut map = BTreeMap::new();
    for node in &snapshot.nodes {
        if let Some(previous) = map.insert(node.path.clone(), node) {
            bail!(
                "{} 侧的 {} 有两条记录撞在同一个位置 {:?}（{} 与 {}）：位置编码不唯一，\
                 采集端要保证每层段内带标签",
                side,
                page,
                node.path,
                previous.tag,
                node.tag
            );
        }
    }
    Ok(map)
}

/// 自身 `display: none` 的路径，作为子树排除的根。
fn hidden_roots(index: &BTreeMap<Vec<String>, &Node>) -> Vec<Vec<String>> {
    index
        .iter()
        .filter(|(_, node)| node.styles.get("display").is_some_and(|d| d == "none"))
        .map(|(path, _)| path.clone())
        .collect()
}

fn under_any(path: &[String], roots: &[Vec<String>]) -> bool {
    roots
        .iter()
        .any(|root| path.len() >= root.len() && path[..root.len()] == root[..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computed_style::snapshot::SCHEMA_VERSION;

    fn node(path: &[&str], class: &str, styles: &[(&str, &str)]) -> Node {
        Node {
            path: path.iter().map(|s| (*s).to_owned()).collect(),
            tag: "view".to_owned(),
            class: class.to_owned(),
            id: None,
            styles: styles
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    fn snapshot(renderer: Renderer, page: &str, nodes: Vec<Node>) -> Snapshot {
        Snapshot {
            schema_version: SCHEMA_VERSION,
            renderer,
            page: page.to_owned(),
            route: None,
            viewport: None,
            engine: None,
            state: None,
            nodes,
        }
    }

    fn page(sky: Vec<Node>, wv: Vec<Node>) -> PageDiff {
        run(
            &[snapshot(Renderer::Skyline, "p", sky)],
            &[snapshot(Renderer::Webview, "p", wv)],
        )
        .unwrap()
        .pages
        .remove(0)
    }

    fn property<'a>(page: &'a PageDiff, name: &str) -> &'a PropertyDiff {
        page.properties
            .iter()
            .find(|p| p.property == name)
            .unwrap_or_else(|| panic!("{name} 应出现在报告里"))
    }

    #[test]
    fn identical_nodes_have_no_diffs() {
        let diff = page(
            vec![node(
                &["0"],
                "a",
                &[("display", "flex"), ("color", "rgba(0,0,0,255)")],
            )],
            vec![node(
                &["0"],
                "a",
                &[("display", "flex"), ("color", "rgb(0,0,0)")],
            )],
        );
        assert_eq!(diff.comparable, 1);
        assert_eq!(property(&diff, "color").differing, 0);
    }

    #[test]
    fn class_mismatch_excludes_whole_subtree() {
        let diff = page(
            vec![
                node(&["view#0"], "root", &[("display", "block")]),
                node(&["view#0", "view#0"], "active", &[("color", "rgb(0,0,0)")]),
                node(
                    &["view#0", "view#0", "text#0"],
                    "leaf",
                    &[("color", "rgb(0,0,0)")],
                ),
            ],
            vec![
                node(&["view#0"], "root", &[("display", "block")]),
                node(&["view#0", "view#0"], "default", &[("color", "rgb(0,0,0)")]),
                node(
                    &["view#0", "view#0", "text#0"],
                    "leaf",
                    &[("color", "rgb(0,0,0)")],
                ),
            ],
        );
        assert_eq!(diff.excluded.class_mismatch, 1);
        assert_eq!(diff.excluded.under_dirty, 1);
        assert_eq!(diff.comparable, 1, "只有 root 可比");
        assert_eq!(property(&diff, "color").differing, 0);
    }

    #[test]
    fn hidden_subtree_is_excluded_with_reason() {
        let diff = page(
            vec![
                node(&["view#0"], "root", &[("display", "block")]),
                node(&["view#0", "view#0"], "panel", &[("display", "none")]),
                node(
                    &["view#0", "view#0", "text#0"],
                    "leaf",
                    &[("color", "rgb(0,0,0)")],
                ),
            ],
            vec![
                node(&["view#0"], "root", &[("display", "block")]),
                node(&["view#0", "view#0"], "panel", &[("display", "none")]),
                node(
                    &["view#0", "view#0", "text#0"],
                    "leaf",
                    &[("color", "rgb(255,0,0)")],
                ),
            ],
        );
        assert_eq!(diff.excluded.hidden, 2);
        assert_eq!(diff.comparable, 1);
        assert_eq!(
            property(&diff, "color").differing,
            0,
            "隐藏子树里的差异不算"
        );
    }

    #[test]
    fn class_mismatch_wins_over_hidden() {
        // 同一个节点既在 class 不一致的子树里、自己又是 display:none：
        // 按「class 不一致优先」记成 class 那两个原因，而不是 hidden。
        let diff = page(
            vec![
                node(&["view#0"], "root", &[("display", "block")]),
                node(&["view#0", "view#0"], "a", &[("display", "none")]),
            ],
            vec![
                node(&["view#0"], "root", &[("display", "block")]),
                node(&["view#0", "view#0"], "b", &[("display", "none")]),
            ],
        );
        assert_eq!(diff.excluded.class_mismatch, 1);
        assert_eq!(diff.excluded.hidden, 0);
        assert_eq!(diff.comparable, 1);
    }

    #[test]
    fn unmatched_paths_are_counted_per_side() {
        let diff = page(
            vec![
                node(&["view#0"], "root", &[("display", "block")]),
                node(&["view#1"], "extra", &[("display", "block")]),
            ],
            vec![node(&["view#0"], "root", &[("display", "block")])],
        );
        assert_eq!(diff.excluded.unmatched_skyline, 1);
        assert_eq!(diff.excluded.unmatched_webview, 0);
        assert_eq!(diff.paired, 1);
    }

    #[test]
    fn inline_boxes_do_not_compare_size() {
        let diff = page(
            vec![node(
                &["0"],
                "t",
                &[("display", "inline"), ("width", "0px")],
            )],
            vec![node(
                &["0"],
                "t",
                &[("display", "inline"), ("width", "auto")],
            )],
        );
        let width = property(&diff, "width");
        assert_eq!(width.differing, 0);
        assert_eq!(width.skipped, 1);
    }

    #[test]
    fn missing_properties_are_reported_separately() {
        let diff = page(
            vec![node(
                &["0"],
                "n",
                &[("display", "block"), ("float", "left")],
            )],
            vec![node(&["0"], "n", &[("display", "block")])],
        );
        let float = property(&diff, "float");
        assert_eq!(float.missing_webview, 1);
        assert_eq!(float.differing, 0);
    }

    #[test]
    fn skipped_properties_carry_reason() {
        let diff = page(
            vec![node(&["0"], "n", &[("font-family", "\"PingFang SC\"")])],
            vec![node(
                &["0"],
                "n",
                &[("font-family", "PingFang SC, sans-serif")],
            )],
        );
        let font = property(&diff, "font-family");
        assert_eq!(font.differing, 0);
        assert_eq!(font.skipped, 1);
        assert!(font.skip_reason.is_some());
    }

    #[test]
    fn engine_defaults_are_counted_but_separated() {
        let diff = page(
            vec![node(&["0"], "n", &[("position", "relative")])],
            vec![node(&["0"], "n", &[("position", "static")])],
        );
        let position = property(&diff, "position");
        assert_eq!(position.differing, 1);
        assert_eq!(position.known_default, 1, "引擎默认值仍算差异，但单独计数");
    }

    #[test]
    fn unpaired_pages_are_listed() {
        let comparison = run(&[snapshot(Renderer::Skyline, "only-sky", vec![])], &[]).unwrap();
        assert_eq!(comparison.unpaired_pages.len(), 1);
        assert_eq!(comparison.unpaired_pages[0].renderer, "skyline");
    }

    #[test]
    fn swapped_sides_are_rejected() {
        let sky = snapshot(Renderer::Webview, "p", vec![]);
        let err = run(&[sky], &[]).unwrap_err().to_string();
        assert!(err.contains("传反"), "{err}");
    }

    #[test]
    fn duplicate_pages_or_paths_are_rejected() {
        let one = snapshot(Renderer::Skyline, "p", vec![node(&["0"], "a", &[])]);
        let two = snapshot(Renderer::Skyline, "p", vec![]);
        assert!(run(&[one, two], &[]).is_err(), "同一页两份快照要报错");

        let dup = snapshot(
            Renderer::Skyline,
            "p",
            vec![node(&["0"], "a", &[]), node(&["0"], "b", &[])],
        );
        let peer = snapshot(Renderer::Webview, "p", vec![node(&["0"], "a", &[])]);
        assert!(run(&[dup], &[peer]).is_err(), "同一份快照里位置撞车要报错");
    }

    #[test]
    fn paths_are_rebuilt_from_document_order_and_depth() {
        let items = vec![
            ("view".to_owned(), 0),
            ("view".to_owned(), 1),
            ("text".to_owned(), 2),
            ("view".to_owned(), 1),
        ];
        let paths = Node::paths_from_depths(&items).unwrap();
        assert_eq!(
            paths,
            vec![
                vec!["view#0".to_owned()],
                vec!["view#0".to_owned(), "view#0".to_owned()],
                vec![
                    "view#0".to_owned(),
                    "view#0".to_owned(),
                    "text#0".to_owned()
                ],
                vec!["view#0".to_owned(), "view#1".to_owned()],
            ]
        );
    }

    #[test]
    fn paths_reject_depth_jumps() {
        let items = vec![("view".to_owned(), 0), ("view".to_owned(), 3)];
        assert!(Node::paths_from_depths(&items).is_err());
    }
}
