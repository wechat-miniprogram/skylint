//! 快照：一次采集（一个页面 × 一个渲染器）的不可变记录。
//!
//! 采集端与离线转储都写这一种格式，因此比较逻辑只有一份。字段里没有「工程」概念：
//! 比较两侧只按 `page` 配对，其余信息（版本、视口、状态指纹）都是用来判断
//! **这两份数据能不能比**的证据，不是比较的对象。

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// 格式版本。字段有破坏性变化时递增，读入旧版本直接报错而不是尽力解析。
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Renderer {
    Skyline,
    Webview,
}

impl Renderer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skyline => "skyline",
            Self::Webview => "webview",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub schema_version: u32,
    pub renderer: Renderer,
    /// 页面标识，两侧按它配对（通常就是路由）。
    pub page: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<Viewport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
    pub nodes: Vec<Node>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
    pub dpr: f64,
}

impl Viewport {
    /// 视口不同意味着 rpx 换算基准不同，所有 px 值都会整体缩放，直接判不可比。
    pub fn same_as(&self, other: &Self) -> bool {
        (self.width - other.width).abs() < 0.5
            && (self.height - other.height).abs() < 0.5
            && (self.dpr - other.dpr).abs() < 0.01
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Engine {
    /// 开发者工具版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devtools: Option<String>,
    /// 基础库版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// 页面数据的摘要（采集端排除内部字段后算），两侧不一致说明不是同一个状态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    /// 位置编码：每层一段 `标签#同名兄弟序号`（`view#1` = 这层第 2 个 `view`），
    /// 段带标签是因为只按序号会在换层后撞车（不同标签的 `#1` 落到同一个路径）。
    ///
    /// 采集侧用「文档顺序 + 每节点深度」重建出这棵树：开发者工具没有父子关系 API，
    /// 但 `Page.getElements("* * *")` 这类后代选择器能问出每个节点的深度，深度加文档
    /// 顺序足以还原出唯一路径。比较侧只做相等与前缀判断，不解释编码含义。
    pub path: Vec<String>,
    pub tag: String,
    #[serde(default)]
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
    pub styles: BTreeMap<String, String>,
}

impl Node {
    /// 在「文档顺序 + 每节点深度」的序列上重建位置编码。
    ///
    /// 深度从 0 开始、连续（子节点深度 = 父 + 1）；每层维护「该层里各标签已出现几次」，
    /// 段就是 `标签#序号`。深度跳变说明数据不自洽，直接报错，不猜父节点。
    pub fn paths_from_depths(items: &[(String, usize)]) -> Result<Vec<Vec<String>>> {
        struct Level {
            path: Vec<String>,
            children: HashMap<String, usize>,
        }

        let mut levels: Vec<Level> = Vec::new();
        let mut root_children: HashMap<String, usize> = HashMap::new();
        let mut paths = Vec::with_capacity(items.len());

        for (tag, depth) in items {
            if *depth > levels.len() {
                bail!(
                    "节点 {tag} 的深度是 {depth}，但当前只到第 {} 层",
                    levels.len()
                );
            }
            levels.truncate(*depth);
            let mut path = levels
                .last()
                .map(|level| level.path.clone())
                .unwrap_or_default();
            let counters = match levels.last_mut() {
                Some(level) => &mut level.children,
                None => &mut root_children,
            };
            let index = counters.entry(tag.clone()).or_insert(0);
            path.push(format!("{tag}#{index}"));
            *index += 1;
            levels.push(Level {
                path: path.clone(),
                children: HashMap::new(),
            });
            paths.push(path);
        }
        Ok(paths)
    }
}

impl Snapshot {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读不到快照：{}", path.display()))?;
        let snapshot: Self = serde_json::from_str(&text)
            .with_context(|| format!("快照格式不对：{}", path.display()))?;
        if snapshot.schema_version != SCHEMA_VERSION {
            bail!(
                "快照 {} 是 schema {} 写的，当前只认 {}",
                path.display(),
                snapshot.schema_version,
                SCHEMA_VERSION
            );
        }
        Ok(snapshot)
    }

    /// 目录下的全部快照；单个文件也接受。
    pub fn load_dir(path: &Path) -> Result<Vec<Self>> {
        if path.is_file() {
            return Ok(vec![Self::load(path)?]);
        }
        let mut paths = Vec::new();
        for entry in
            std::fs::read_dir(path).with_context(|| format!("读不到目录：{}", path.display()))?
        {
            let entry = entry?;
            let p = entry.path();
            if p.extension().is_some_and(|ext| ext == "json") {
                paths.push(p);
            }
        }
        paths.sort();
        if paths.is_empty() {
            bail!("{} 里没有 .json 快照", path.display());
        }
        paths.iter().map(|p| Self::load(p)).collect()
    }
}
