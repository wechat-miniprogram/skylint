//! 运行期抓取：把当前页面「真正要渲染的元素树」抓成 dump。
//!
//! 数据来源是自动化协议的 `App.CDPCommand`（`DOM.getDocument`）：开发者工具与
//! minidev 的 `/automator` 端点都实现这条命令，宿主不需要开放调试端口。因此这里对
//! 框架、渲染器都不需要特判：Taro、原生、任何自绘框架拿到的都是同一棵树。
//!
//! 约束（见 [`Summary`] 里的失败项）：页面必须真的渲染出来；`wx:if` 只留命中
//! 分支、循环已展开——这是「渲染后的树」，不是源码结构。

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::computed_style::{devtools, rpc::Client};

/// 一个元素节点。`#text` 落到 [`DumpNode::text`]，`#shadow-root` 在抓取侧展开。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DumpNode {
    /// 标签名；缺省表示这是容器（页面/组件路径节点）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cls: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub st: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 调试协议里的 nodeId，可拿去做 `CSS.getComputedStyleForNode`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default)]
    pub kids: Vec<DumpNode>,
}

impl DumpNode {
    pub fn count(&self) -> usize {
        1 + self.kids.iter().map(Self::count).sum::<usize>()
    }
}

/// 一页的抓取结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageDump {
    pub page: String,
    pub renderer: String,
    pub source: String,
    pub root: DumpNode,
}

/// 一页的结局。抓取失败的页不写 dump，但要在报告里留痕（页面停在错误态时树很小，
/// 静默跳过会让人以为这页没问题）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageOutcome {
    pub page: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub struct DumpOptions {
    pub endpoint: String,
    pub pages: Vec<String>,
    pub routes: HashMap<String, Value>,
    pub out: PathBuf,
    pub wait: Duration,
    pub timeout: Duration,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Summary {
    pub outcomes: Vec<PageOutcome>,
}

impl DumpOptions {
    pub fn new(endpoint: String, pages: Vec<String>, out: PathBuf) -> Self {
        Self {
            endpoint,
            pages,
            routes: HashMap::new(),
            out,
            wait: Duration::from_millis(9000),
            timeout: Duration::from_secs(30),
        }
    }
}

fn attr(node: &Value, key: &str) -> String {
    let Some(attrs) = node.get("attributes").and_then(Value::as_array) else {
        return String::new();
    };
    attrs
        .chunks(2)
        .find(|pair| pair.first().and_then(Value::as_str) == Some(key))
        .and_then(|pair| pair.get(1).and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned()
}

/// `DOM.getDocument` 的节点转成 dump 节点。
///
/// `#text`（nodeType 3）落 `text`；`#shadow-root`（nodeType 11）不是元素，子节点
/// 直接升到父级；注释与文档壳节点丢掉（页面节点以下的树里本来就该没有）。
fn push_children(node: &Value, out: &mut Vec<DumpNode>) {
    let kids = node.get("children").and_then(Value::as_array);
    for kid in kids.into_iter().flatten() {
        match kid.get("nodeType").and_then(Value::as_u64) {
            Some(3) => out.push(DumpNode {
                text: Some(
                    kid.get("nodeValue")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                ),
                ..Default::default()
            }),
            Some(1) => {
                let mut element = DumpNode {
                    tag: Some(
                        kid.get("nodeName")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    ),
                    cls: attr(kid, "class"),
                    st: attr(kid, "style"),
                    id: kid.get("nodeId").and_then(Value::as_u64),
                    ..Default::default()
                };
                push_children(kid, &mut element.kids);
                out.push(element);
            }
            Some(11) => push_children(kid, out),
            _ => {}
        }
    }
}

fn find_page<'a>(node: &'a Value, page: &str) -> Option<&'a Value> {
    if node.get("nodeName").and_then(Value::as_str) == Some(page) {
        return Some(node);
    }
    let kids = node.get("children").and_then(Value::as_array);
    kids.into_iter()
        .flatten()
        .find_map(|kid| find_page(kid, page))
}

fn convert(root: &Value, page: &str) -> Result<DumpNode> {
    let page_node = find_page(root, page)
        .with_context(|| format!("文档里没有节点 {page}（路由还没落定？）"))?;
    let mut dump = DumpNode {
        tag: Some(page.to_owned()),
        ..Default::default()
    };
    push_children(page_node, &mut dump.kids);
    Ok(dump)
}

fn slug(page: &str) -> String {
    page.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c
            } else {
                '\u{0}'
            }
        })
        .collect::<String>()
        .split('\u{0}')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("__")
}

fn query_for(routes: &HashMap<String, Value>, page: &str) -> String {
    let Some(value) = routes.get(page) else {
        return String::new();
    };
    let Some(map) = value.as_object() else {
        return String::new();
    };
    let pairs: Vec<String> = map
        .iter()
        .map(|(key, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            format!("{}={}", url_encode(key), url_encode(&text))
        })
        .collect();
    if pairs.is_empty() {
        String::new()
    } else {
        format!("?{}", pairs.join("&"))
    }
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn run(options: DumpOptions) -> Result<Summary> {
    std::fs::create_dir_all(&options.out)
        .with_context(|| format!("创建 dump 目录失败：{}", options.out.display()))?;
    let mut client = Client::connect(&options.endpoint, options.timeout)?;
    // CDP 要显式开通一次，之后的 `App.CDPCommand` 才有效；有的宿主是空实现。
    if let Err(error) = client.call("App.CDPEnable", json!({})) {
        eprintln!("提示：App.CDPEnable 失败（{error}），继续尝试抓树");
    }
    let mut outcomes = Vec::new();

    for page in &options.pages {
        let url = format!("/{page}{}", query_for(&options.routes, page));
        if let Err(error) = devtools::relaunch(&mut client, &url) {
            outcomes.push(PageOutcome {
                page: page.clone(),
                status: "navigate-failed".into(),
                nodes: None,
                reason: Some(error.to_string()),
            });
            continue;
        }
        std::thread::sleep(options.wait);

        // 页面可能自己 redirect 到别处，截到的就不是这页了。
        let landed = devtools::current_page(&mut client).map(|page| page.route);
        let actual = landed.unwrap_or_default();
        if !actual.is_empty() && actual.trim_start_matches('/') != page.as_str() {
            outcomes.push(PageOutcome {
                page: page.clone(),
                status: "route-mismatch".into(),
                nodes: None,
                reason: Some(actual),
            });
            continue;
        }

        let document = match devtools::document(&mut client) {
            Ok(root) => root,
            Err(error) => {
                outcomes.push(PageOutcome {
                    page: page.clone(),
                    status: "capture-failed".into(),
                    nodes: None,
                    reason: Some(error.to_string()),
                });
                continue;
            }
        };
        let root = match convert(&document, page) {
            Ok(root) => root,
            Err(error) => {
                outcomes.push(PageOutcome {
                    page: page.clone(),
                    status: "page-node-missing".into(),
                    nodes: None,
                    reason: Some(error.to_string()),
                });
                continue;
            }
        };

        let nodes = root.count();
        let dump = PageDump {
            page: page.clone(),
            renderer: devtools::page_renderer(&mut client).unwrap_or_else(|| "webview".into()),
            source: "inspectee".into(),
            root,
        };
        let path = options.out.join(format!("{}.json", slug(page)));
        std::fs::write(&path, serde_json::to_string_pretty(&dump)?)
            .with_context(|| format!("写入 {} 失败", path.display()))?;
        println!("{nodes:>5} 节点 {page}");
        outcomes.push(PageOutcome {
            page: page.clone(),
            status: "ok".into(),
            nodes: Some(nodes),
            reason: None,
        });
    }

    let summary = Summary { outcomes };
    std::fs::write(
        options.out.join("report.json"),
        serde_json::to_string_pretty(&summary)?,
    )?;
    let ok = summary.outcomes.iter().filter(|o| o.status == "ok").count();
    println!(
        "抓取完成 {ok}/{} 页 → {}",
        summary.outcomes.len(),
        options.out.display()
    );
    // 0 页成功不算致命错误：逐页结局已经记在 summary 里，交给调用方报出去比在这里
    // 吞掉原因更有用。
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_flattens_paths() {
        assert_eq!(slug("pages/a/b/index"), "pages__a__b__index");
        assert_eq!(slug("/pages/a/index"), "pages__a__index");
    }

    #[test]
    fn query_encodes_values() {
        let mut routes = HashMap::new();
        routes.insert(
            "pages/a/index".to_string(),
            json!({ "sku": "100 1", "n": 3 }),
        );
        let query = query_for(&routes, "pages/a/index");
        assert!(query.starts_with('?'), "{query}");
        assert!(query.contains("sku=100%201"), "{query}");
        assert!(query.contains("n=3"), "{query}");
        assert_eq!(query_for(&routes, "pages/b/index"), "");
    }

    #[test]
    fn count_walks_children() {
        let leaf = DumpNode {
            tag: Some("view".into()),
            cls: String::new(),
            st: String::new(),
            text: None,
            id: None,
            kids: vec![],
        };
        let root = DumpNode {
            tag: None,
            kids: vec![leaf.clone(), leaf],
            ..Default::default()
        };
        assert_eq!(root.count(), 3);
    }
}
