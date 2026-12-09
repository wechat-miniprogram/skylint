//! 开发者工具自动化协议里我们用到的那些方法。
//!
//! 方法名与参数形状是非公开契约（从官方 automator 客户端实现和实测反推的），所以
//! 全部集中在这个文件里：协议一变，改这一处。`probe` 子命令把这张表跑一遍，就是
//! 「这个版本的工具还能不能采集」的自检。
//!
//! 协议本身的能力边界（实测，2.06.2611262 / SDK 3.17.3）：
//!
//! - 能枚举一页的全部元素（`Page.getElements` 的 `*`），但没有父子关系
//!   （`Element.getChildren` / `getParent` 未实现），所以位置编码用文档序号。
//! - 计算样式走 `Element.getStyles`，一次可传多个属性名，返回同序数组。

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use super::rpc::Client;
use super::snapshot::{Engine, Node, Renderer, SCHEMA_VERSION, Snapshot, State, Viewport};

const TOOL_INFO: &str = "Tool.getInfo";
const CURRENT_PAGE: &str = "App.getCurrentPage";
const CALL_WX_METHOD: &str = "App.callWxMethod";
const CALL_FUNCTION: &str = "App.callFunction";
const PAGE_DATA: &str = "Page.getData";
const PAGE_ELEMENTS: &str = "Page.getElements";
const ELEMENT_ATTRIBUTES: &str = "Element.getAttributes";
const ELEMENT_STYLES: &str = "Element.getStyles";
const CDP_ENABLE: &str = "App.CDPEnable";
const CDP_COMMAND: &str = "App.CDPCommand";

/// 采集的默认属性集：覆盖布局、排版、绘制、定位四类，够判断「两端哪里不一样」。
/// 需要更多时用 `--props` 覆盖（Skyline 固定 108 条 longhand，WebView 是浏览器实际
/// 枚举到的全部 longhand，两端取交集后才有意义）。
pub const DEFAULT_PROPS: &[&str] = &[
    "display",
    "position",
    "box-sizing",
    "top",
    "right",
    "bottom",
    "left",
    "width",
    "height",
    "min-width",
    "min-height",
    "max-width",
    "max-height",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
    "color",
    "background-color",
    "background-image",
    "font-family",
    "font-size",
    "font-weight",
    "line-height",
    "letter-spacing",
    "text-align",
    "text-decoration-color",
    "vertical-align",
    "flex-direction",
    "flex-wrap",
    "flex-grow",
    "flex-shrink",
    "flex-basis",
    "justify-content",
    "align-items",
    "align-self",
    "align-content",
    "gap",
    "overflow-x",
    "overflow-y",
    "opacity",
    "visibility",
    "z-index",
    "transform",
    "transform-origin",
];

/// `probe` 自检的方法表：每组是「方法名 + 需要的参数种类」。
const PROBE_METHODS: &[&str] = &[
    TOOL_INFO,
    CURRENT_PAGE,
    CALL_WX_METHOD,
    CALL_FUNCTION,
    PAGE_DATA,
    PAGE_ELEMENTS,
    ELEMENT_ATTRIBUTES,
    ELEMENT_STYLES,
    "Element.getDOMProperties",
    "Element.getOffset",
    "Element.getBoundingClientRect",
    "Element.getChildren",
    "Element.getParent",
    "Page.getWXML",
    "App.captureScreenshot",
    CDP_ENABLE,
    CDP_COMMAND,
];

#[derive(Debug, Clone, Default)]
pub struct ToolInfo {
    pub version: Option<String>,
    pub sdk: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PageRef {
    pub page_id: u64,
    pub route: String,
}

#[derive(Debug, Clone)]
pub struct Element {
    pub element_id: String,
    pub tag: String,
}

pub fn tool_info(client: &mut Client) -> Result<ToolInfo> {
    let info = client.call(TOOL_INFO, json!({}))?;
    Ok(ToolInfo {
        version: text(&info, "version"),
        sdk: text(&info, "SDKVersion").or_else(|| text(&info, "sdkVersion")),
    })
}

pub fn current_page(client: &mut Client) -> Result<PageRef> {
    let result = client.call(CURRENT_PAGE, json!({}))?;
    // 不同版本要么把页面信息平铺在 result 上，要么包一层 `page`。
    let page = result.get("page").unwrap_or(&result);
    let page_id = page
        .get("pageId")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("App.getCurrentPage 没给出 pageId：{result}"))?;
    let route = page
        .get("route")
        .and_then(Value::as_str)
        .or_else(|| page.get("path").and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned();
    Ok(PageRef { page_id, route })
}

/// 当前页实际使用的渲染器。
///
/// 这是基础库本来就有的运行时事实（`getCurrentPages()` 末项的 `renderer`，由
/// `onAppRoute` 写入），不需要为基础库加字段；宿主没实现 `App.callFunction`
/// 时返回 `None`，由调用方降级成「未校验」。
pub fn page_renderer(client: &mut Client) -> Option<String> {
    let result = client
        .call(
            CALL_FUNCTION,
            json!({
                "functionDeclaration":
                    "() => { const p = getCurrentPages(); return p.length ? p[p.length - 1].renderer : null }",
                "args": [],
            }),
        )
        .ok()?;
    result
        .get("result")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// 切页。协议里没有导航 API，走 `wx.reLaunch`。
pub fn relaunch(client: &mut Client, url: &str) -> Result<()> {
    let result = client.call(
        CALL_WX_METHOD,
        json!({ "method": "reLaunch", "args": [{ "url": url }] }),
    )?;
    let err_msg = find_key(&result, "errMsg")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !err_msg.is_empty() && !err_msg.ends_with("ok") {
        bail!("reLaunch {url} 失败：{err_msg}");
    }
    Ok(())
}

/// 整个文档的节点树（`DOM.getDocument`，`depth: -1` 一次抓全）。
///
/// 走 `App.CDPCommand` 而不是宿主的调试端口：开发者工具与 minidev 的自动化端点
/// 都实现了这条命令，所以抓树与采集共用同一个入口，也不要求宿主导出 CDP。
/// 返回的节点带 `nodeId`，可以继续拿去做 `DOM.getBoxModel` 之类的查询。
pub fn document(client: &mut Client) -> Result<Value> {
    client.call(CDP_ENABLE, json!({}))?;
    let result = client.call(
        CDP_COMMAND,
        json!({ "domain": "DOM", "method": "getDocument", "params": { "depth": -1 } }),
    )?;
    result.get("root").cloned().ok_or_else(|| {
        anyhow!(
            "DOM.getDocument 没返回 root：{}",
            short(&result.to_string())
        )
    })
}

pub fn elements(client: &mut Client, page_id: u64) -> Result<Vec<Element>> {
    elements_with(client, page_id, "*")
}

fn elements_with(client: &mut Client, page_id: u64, selector: &str) -> Result<Vec<Element>> {
    let result = client.call(
        PAGE_ELEMENTS,
        json!({ "pageId": page_id, "selector": selector }),
    )?;
    let list = result
        .get("elements")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("Page.getElements 没给出 elements 数组：{result}"))?;
    Ok(list
        .iter()
        .filter_map(|element| {
            Some(Element {
                element_id: element.get("elementId")?.as_str()?.to_owned(),
                tag: element
                    .get("tagName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            })
        })
        .collect())
}

/// 每个节点的深度。
///
/// 协议没有父子关系 API（`getChildren` / `getParent` 都未实现），但后代选择器可以
/// 问出「这个节点有几个祖先」：`* *` 是深度 ≥ 1、`* * *` 是深度 ≥ 2……一个节点在
/// 第 k 次查询里出现，就说明它的深度 ≥ k，取最大值即它的深度。深度加文档顺序足以
/// 还原出唯一的位置编码（见 [`Node::paths_from_depths`]）。
fn depths(
    client: &mut Client,
    page_id: u64,
    elements: &[Element],
) -> Result<std::collections::HashMap<String, usize>> {
    const MAX_DEPTH: usize = 64;
    let mut depths: std::collections::HashMap<String, usize> =
        elements.iter().map(|e| (e.element_id.clone(), 0)).collect();
    let mut selector = String::from("*");
    for level in 1..MAX_DEPTH {
        selector.push_str(" *");
        let found = elements_with(client, page_id, &selector)?;
        if found.is_empty() {
            break;
        }
        for element in found {
            depths.insert(element.element_id, level);
        }
    }
    Ok(depths)
}

/// 一次取多个名字的取值，返回同序数组；没取到的位置是空串。
fn values_of(
    client: &mut Client,
    method: &str,
    page_id: u64,
    element_id: &str,
    names: &[&str],
    field: &str,
) -> Result<Vec<String>> {
    let result = client.call(
        method,
        json!({ "pageId": page_id, "elementId": element_id, "names": names }),
    )?;
    let list = result
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("{method} 没给出 {field} 数组：{result}"))?;
    Ok(list
        .iter()
        .map(|value| match value {
            Value::String(text) => text.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .collect())
}

/// 页面数据的指纹：去掉内部字段后序列化再哈希。
///
/// 用 FNV-1a 而不是 `DefaultHasher`：后者的输出不保证跨 Rust 版本稳定，而快照会
/// 入库、跨版本比较。
pub fn data_hash(client: &mut Client, page_id: u64) -> Result<String> {
    let result = client.call(PAGE_DATA, json!({ "pageId": page_id }))?;
    let data = result.get("data").cloned().unwrap_or(Value::Null);
    let pruned = prune_internal(data);
    Ok(format!(
        "fnv1a:{:016x}",
        fnv1a(pruned.to_string().as_bytes())
    ))
}

fn prune_internal(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(key, _)| !key.starts_with("__"))
                .map(|(key, value)| (key, prune_internal(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(prune_internal).collect()),
        other => other,
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Ok,
    /// 方法存在但没有实现（协议对未实现方法的固定答复）。
    Unimplemented,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct Capability {
    pub method: &'static str,
    pub status: Status,
}

/// 能力自检：把用得到的方法各发一次，记录能不能用。
pub fn probe(client: &mut Client) -> Result<Vec<Capability>> {
    let page = current_page(client).ok();
    let page_id = page.as_ref().map(|p| p.page_id).unwrap_or_default();
    let element_id = page
        .as_ref()
        .and_then(|p| elements(client, p.page_id).ok())
        .and_then(|list| list.first().map(|e| e.element_id.clone()))
        .unwrap_or_default();

    let mut capabilities = Vec::new();
    for method in PROBE_METHODS {
        let params = match *method {
            TOOL_INFO | CURRENT_PAGE => json!({}),
            CALL_WX_METHOD => json!({ "method": "getSystemInfoSync", "args": [] }),
            CALL_FUNCTION => json!({ "functionDeclaration": "() => 1", "args": [] }),
            PAGE_DATA => json!({ "pageId": page_id }),
            PAGE_ELEMENTS | "Page.getWXML" | "App.captureScreenshot" => {
                json!({ "pageId": page_id, "selector": "*", "type": "inner" })
            }
            _ => json!({ "pageId": page_id, "elementId": element_id, "names": ["display"] }),
        };
        let status = match client.call(method, params) {
            Ok(_) => Status::Ok,
            Err(err) => {
                let text = err.to_string();
                if text.contains("unimplemented") {
                    Status::Unimplemented
                } else {
                    Status::Failed(short(&text))
                }
            }
        };
        capabilities.push(Capability { method, status });
    }
    Ok(capabilities)
}

/// 采集一页 : 切页 → 枚举节点 → 逐节点取 class 与计算样式。
pub struct Options {
    pub renderer: Renderer,
    pub out: PathBuf,
    pub routes: Vec<String>,
    pub props: Vec<String>,
    pub wait: Duration,
    pub viewport: Option<Viewport>,
}

pub fn capture(client: &mut Client, options: &Options) -> Result<Vec<PathBuf>> {
    let mut info = tool_info(client).unwrap_or_default();
    // `Tool.getInfo` 的 SDKVersion 在不同宿主里含义不同（开发者工具给基础库版本，
    // minidev 给协议版本），所以再问一次应用自己的 `wx.getSystemInfoSync()`。
    if let Ok(result) = client.call(
        CALL_WX_METHOD,
        json!({ "method": "getSystemInfoSync", "args": [] }),
    ) && let Some(sdk) = find_key(&result, "SDKVersion").and_then(Value::as_str)
    {
        info.sdk = Some(sdk.to_owned());
    }
    let props: Vec<&str> = options.props.iter().map(String::as_str).collect();
    let name_props = ["class", "id"];
    std::fs::create_dir_all(&options.out)
        .with_context(|| format!("建不了输出目录 {}", options.out.display()))?;

    let mut written = Vec::new();
    for route in &options.routes {
        relaunch(client, route)?;
        std::thread::sleep(options.wait);
        let page = current_page(client)?;
        // `--renderer` 是声明，宿主要是能回答就核对一次：贴错标签的快照比没采到更糟。
        match page_renderer(client).as_deref() {
            Some(actual) if actual != options.renderer.as_str() => bail!(
                "{route} 实际用 {actual} 渲染，但 --renderer 写的是 {}；\
                 检查页面 json 里的 renderer 覆盖（页面级优先于 app 级）",
                options.renderer.as_str()
            ),
            None => eprintln!(
                "提示：这个宿主不支持 App.callFunction，--renderer={} 未经校验",
                options.renderer.as_str()
            ),
            _ => {}
        }
        let list = elements(client, page.page_id)?;
        let depth_of = depths(client, page.page_id, &list)?;
        let paths = Node::paths_from_depths(
            &list
                .iter()
                .map(|element| (element.tag.clone(), depth_of[&element.element_id]))
                .collect::<Vec<_>>(),
        )?;
        let mut nodes = Vec::with_capacity(list.len());
        for (element, path) in list.iter().zip(paths) {
            let names = values_of(
                client,
                ELEMENT_ATTRIBUTES,
                page.page_id,
                &element.element_id,
                &name_props,
                "attributes",
            )
            .unwrap_or_default();
            let styles = values_of(
                client,
                ELEMENT_STYLES,
                page.page_id,
                &element.element_id,
                &props,
                "styles",
            )
            .unwrap_or_default();
            let mut map = std::collections::BTreeMap::new();
            for (name, value) in props.iter().zip(styles) {
                if !value.is_empty() {
                    map.insert((*name).to_owned(), value);
                }
            }
            nodes.push(Node {
                path,
                tag: element.tag.clone(),
                class: names.first().cloned().unwrap_or_default(),
                id: names.get(1).filter(|s| !s.is_empty()).cloned(),
                styles: map,
            });
        }

        let snapshot = Snapshot {
            schema_version: SCHEMA_VERSION,
            renderer: options.renderer,
            page: if page.route.is_empty() {
                route.clone()
            } else {
                page.route
            },
            route: Some(route.clone()),
            viewport: options.viewport,
            engine: Some(Engine {
                devtools: info.version.clone(),
                sdk: info.sdk.clone(),
            }),
            state: data_hash(client, page.page_id).ok().map(|hash| State {
                data_hash: Some(hash),
            }),
            nodes,
        };
        let file = options.out.join(format!("{}.json", slug(route)));
        std::fs::write(&file, serde_json::to_string_pretty(&snapshot)?)
            .with_context(|| format!("写不了 {}", file.display()))?;
        eprintln!(
            "{} {} 个节点 → {}",
            route,
            snapshot.nodes.len(),
            file.display()
        );
        written.push(file);
    }
    Ok(written)
}

fn slug(route: &str) -> String {
    route.trim_start_matches('/').replace('/', "_")
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// 在任意嵌套里找第一个同名键（不同版本把同一信息包在不同层）。
fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|v| find_key(v, key))),
        Value::Array(items) => items.iter().find_map(|v| find_key(v, key)),
        _ => None,
    }
}

fn short(text: &str) -> String {
    const LIMIT: usize = 120;
    if text.chars().count() <= LIMIT {
        return text.to_owned();
    }
    text.chars().take(LIMIT).collect::<String>() + "…"
}

/// 端点自带的默认属性集（`--props` 不给时用）。
pub fn default_props() -> Vec<String> {
    DEFAULT_PROPS.iter().map(|s| (*s).to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_flattens_route() {
        assert_eq!(slug("/pages/a/index"), "pages_a_index");
        assert_eq!(slug("pages/a/index"), "pages_a_index");
    }

    #[test]
    fn prunes_internal_keys_recursively() {
        let value = json!({
            "__internal": 1,
            "a": { "__wx": true, "b": [ { "c": 2, "__d": 3 } ] }
        });
        assert_eq!(
            prune_internal(value),
            json!({ "a": { "b": [ { "c": 2 } ] } })
        );
    }

    #[test]
    fn data_hash_is_stable_and_ignores_internal_keys() {
        let one = prune_internal(json!({ "a": 1, "__x": 1 })).to_string();
        let two = prune_internal(json!({ "a": 1, "__y": 2 })).to_string();
        assert_eq!(fnv1a(one.as_bytes()), fnv1a(two.as_bytes()));
        assert_eq!(format!("{:016x}", fnv1a(b"")), "cbf29ce484222325");
    }

    #[test]
    fn finds_keys_in_nested_envelopes() {
        let value = json!({ "result": { "result": { "errMsg": "reLaunch:ok" } } });
        assert_eq!(
            find_key(&value, "errMsg").and_then(Value::as_str),
            Some("reLaunch:ok")
        );
    }
}
