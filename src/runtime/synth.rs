//! 把 dump 合成成一份「像原生小程序」的工程，交给现有规则。
//!
//! 为什么不是直接对树跑规则：规则全部按「工程 → 单元 → WXML 文档」组织，还依赖
//! 页面自己的 wxss 做级联。合成一份真工程比给每条规则加一条「从树出发」的入口
//! 便宜得多，也让 dump 能被离线复跑。
//!
//! dump 里的树已经是渲染后的结构（组件已展开、`wx:if` 已结算），所以合成时不再
//! 需要知道框架：标签、class、inline style 都是运行期真值。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

use super::dump::{DumpNode, PageDump};

/// 合成结果。`pages` 用于把诊断的 `pN/index.wxml` 映射回原页面。
pub struct Built {
    pub dir: PathBuf,
    /// 合成出来的页面（路径与原工程一致）。
    pub pages: Vec<String>,
    pub skipped: Vec<(String, String)>,
}

const VOID_LIKE: &[&str] = &[
    "image",
    "input",
    "textarea",
    "web-view",
    "map",
    "canvas",
    "video",
    "slot",
    "page-meta",
];

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_attr(text: &str) -> String {
    escape_text(text).replace('"', "&quot;")
}

/// 一条合法标签：不含 `/`（组件路径节点）与转义字符。
fn usable_tag(tag: &str) -> bool {
    !tag.is_empty()
        && !tag.starts_with('#')
        && !tag.contains('/')
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn emit(node: &DumpNode, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    if let Some(text) = &node.text
        && !text.trim().is_empty()
    {
        out.push_str(&pad);
        out.push_str(&escape_text(text));
        out.push('\n');
    }
    if let Some(tag) = &node.tag {
        if !usable_tag(tag) {
            // 页面/组件路径节点只承载子节点。
            for kid in &node.kids {
                emit(kid, depth, out);
            }
            return;
        }
        out.push_str(&pad);
        out.push('<');
        out.push_str(tag);
        if !node.cls.is_empty() {
            out.push_str(" class=\"");
            out.push_str(&escape_attr(&node.cls));
            out.push('"');
        }
        if !node.st.is_empty() {
            out.push_str(" style=\"");
            out.push_str(&escape_attr(&node.st));
            out.push('"');
        }
        out.push('>');
        if node.kids.is_empty() && VOID_LIKE.contains(&tag.as_str()) {
            // 空的自闭合语义组件写成成对标签，WXML 规范里两者等价。
        }
        out.push('\n');
        for kid in &node.kids {
            emit(kid, depth + 1, out);
        }
        out.push_str(&pad);
        out.push_str("</");
        out.push_str(tag);
        out.push_str(">\n");
    }
}

/// 递归内联 `@import`，得到一份自洽的 wxss。
///
/// 运行期树只有 class/style，没有样式表；规则要用到选择器与声明，所以要回原工程
/// 取页面 wxss。`@import` 链按 CSS 语义展开（页面 → 分包 app.wxss → 主包 app.wxss）。
fn inline_wxss(path: &Path, seen: &mut HashSet<PathBuf>) -> String {
    if !path.is_file() || !seen.insert(path.to_path_buf()) {
        return String::new();
    }
    let Ok(source) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let mut out = String::new();
    let mut rest = source.as_str();
    while let Some(at) = rest.find("@import") {
        out.push_str(&rest[..at]);
        let after = &rest[at + "@import".len()..];
        let Some(start) = after.find('"').or_else(|| after.find('\'')) else {
            rest = after;
            break;
        };
        let quote = after.as_bytes()[start] as char;
        let Some(len) = after[start + 1..].find(quote) else {
            rest = &after[start..];
            break;
        };
        let target = &after[start + 1..start + 1 + len];
        let resolved = path
            .parent()
            .map(|dir| dir.join(target))
            .unwrap_or_else(|| PathBuf::from(target));
        out.push_str(&inline_wxss(&resolved, seen));
        let consumed = start + 1 + len + 1;
        rest = &after[consumed..];
        if let Some(stripped) = rest.strip_prefix(';') {
            rest = stripped;
        }
    }
    out.push_str(rest);
    out
}

fn inherit_app_config(project_root: &Path) -> serde_json::Map<String, serde_json::Value> {
    let mut keep = serde_json::Map::new();
    let Ok(source) = std::fs::read_to_string(project_root.join("app.json")) else {
        return keep;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&source) else {
        return keep;
    };
    // rendererOptions / lazyCodeLoading / componentFramework 决定规则的触发口径：
    // 不带过来会把「工程已开兼容开关」的情况报成问题。
    for key in ["rendererOptions", "lazyCodeLoading", "componentFramework"] {
        if let Some(value) = json.get(key) {
            keep.insert(key.to_string(), value.clone());
        }
    }
    keep
}

pub fn build(project_root: &Path, dumps: &Path) -> Result<Built> {
    let dir = dumps.join("wxml");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).ok();
    }
    std::fs::create_dir_all(&dir)?;

    let mut dumps_found = Vec::new();
    for entry in std::fs::read_dir(dumps)? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        // 同目录下的两份元数据不是页面 dump。
        if path.file_name().is_some_and(|name| name == "report.json") {
            continue;
        }
        let source = std::fs::read_to_string(&path)?;
        let dump: PageDump = serde_json::from_str(&source)
            .with_context(|| format!("{} 不是运行期 dump", path.display()))?;
        dumps_found.push(dump);
    }
    if dumps_found.is_empty() {
        return Err(anyhow!(
            "{} 里没有 dump（先跑 `skylint runtime`）",
            dumps.display()
        ));
    }
    dumps_found.sort_by(|a, b| a.page.cmp(&b.page));

    let mut pages = Vec::new();
    let mut skipped = Vec::new();
    let mut synth_pages = Vec::new();
    for dump in dumps_found.iter() {
        let wxss = project_root.join(format!("{}.wxss", dump.page));
        if !wxss.is_file() {
            skipped.push((dump.page.clone(), "缺少页面 wxss".into()));
            continue;
        }
        let mut wxml = String::new();
        emit(&dump.root, 0, &mut wxml);
        // 合成页沿用原页面路径：诊断里的文件路径就是可读、可打开的页面路径。
        let page_path = std::path::Path::new(&dump.page);
        let (Some(parent), Some(stem)) = (page_path.parent(), page_path.file_name()) else {
            skipped.push((dump.page.clone(), "页面路径不合法".into()));
            continue;
        };
        let page_dir = dir.join(parent);
        std::fs::create_dir_all(&page_dir)?;
        let target = page_dir.join(stem);
        std::fs::write(target.with_extension("wxml"), wxml)?;
        let mut seen = HashSet::new();
        std::fs::write(target.with_extension("wxss"), inline_wxss(&wxss, &mut seen))?;
        // 合成页声明 skyline：dump 本身就是运行期渲染结果，按 skyline 口径检查才有意义。
        std::fs::write(
            target.with_extension("json"),
            serde_json::to_string(&serde_json::json!({
                "navigationStyle": "custom",
                "renderer": "skyline",
            }))?,
        )?;
        synth_pages.push(dump.page.clone());
        pages.push(dump.page.clone());
    }
    if synth_pages.is_empty() {
        return Err(anyhow!("没有可合成的页面（页面 wxss 都缺失？）"));
    }

    let mut app = serde_json::Map::new();
    app.insert("pages".into(), serde_json::json!(synth_pages));
    for (key, value) in inherit_app_config(project_root) {
        app.insert(key, value);
    }
    // 合成工程自己声明渲染器与框架：不写会把「我们的合成配置」报成工程问题。
    app.entry("componentFramework")
        .or_insert_with(|| serde_json::json!("glass-easel"));
    std::fs::write(
        dir.join("app.json"),
        serde_json::to_string_pretty(&serde_json::Value::Object(app))?,
    )?;
    std::fs::write(dir.join("app.wxss"), "")?;
    std::fs::write(dir.join("app.js"), "App({});")?;
    std::fs::write(
        dir.join("project.config.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "appid": "wxsynth000000000",
            "compileType": "miniprogram",
            "miniprogramRoot": "./",
        }))?,
    )?;

    Ok(Built {
        dir,
        pages,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(tag: Option<&str>, cls: &str, st: &str, kids: Vec<DumpNode>) -> DumpNode {
        DumpNode {
            tag: tag.map(str::to_string),
            cls: cls.to_string(),
            st: st.to_string(),
            text: None,
            id: None,
            kids,
        }
    }

    #[test]
    fn emit_skips_path_nodes_and_keeps_attrs() {
        // 页面/组件路径节点（含 `/`）只承载子节点，不能当标签写出去。
        let root = node(
            Some("pages/a/index"),
            "",
            "",
            vec![node(Some("view"), "box", "height: 10px;", vec![])],
        );
        let mut out = String::new();
        emit(&root, 0, &mut out);
        assert_eq!(
            out.trim(),
            "<view class=\"box\" style=\"height: 10px;\">\n</view>"
        );
    }

    #[test]
    fn emit_escapes_text_and_attributes() {
        let mut text = node(None, "", "", vec![]);
        text.text = Some("a < b & c".into());
        let root = node(Some("view"), "a\"b", "", vec![text]);
        let mut out = String::new();
        emit(&root, 0, &mut out);
        assert!(out.contains("class=\"a&quot;b\""));
        assert!(out.contains("a &lt; b &amp; c"));
    }

    #[test]
    fn inline_wxss_expands_relative_import() {
        let dir = crate::fixture_root("skylint-runtime-wxss", "import");
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::write(dir.join("pkg/app.wxss"), ".a{color:red}").unwrap();
        std::fs::write(
            dir.join("pkg/page.wxss"),
            "@import \"./app.wxss\";\n.b{color:blue}",
        )
        .unwrap();
        let mut seen = HashSet::new();
        let merged = inline_wxss(&dir.join("pkg/page.wxss"), &mut seen);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(merged.contains(".a{color:red}"), "{merged}");
        assert!(merged.contains(".b{color:blue}"), "{merged}");
        assert!(!merged.contains("@import"), "{merged}");
    }

    #[test]
    fn inline_wxss_survives_import_cycle() {
        let dir = crate::fixture_root("skylint-runtime-wxss", "cycle");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.wxss"), "@import \"./b.wxss\";\n.a{}").unwrap();
        std::fs::write(dir.join("b.wxss"), "@import \"./a.wxss\";\n.b{}").unwrap();
        let mut seen = HashSet::new();
        let merged = inline_wxss(&dir.join("a.wxss"), &mut seen);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(merged.contains(".b{}"), "{merged}");
        assert_eq!(merged.matches(".a{}").count(), 1, "{merged}");
    }
}

#[cfg(test)]
mod build_tests {
    use super::*;

    #[test]
    fn build_from_dump_dir() {
        let root = crate::fixture_root("skylint-runtime-build", "dump");
        let dumps = root.join("dumps");
        let project = root.join("project");
        std::fs::create_dir_all(dumps.join("wxml")).unwrap();
        std::fs::create_dir_all(project.join("pages/a")).unwrap();
        std::fs::write(project.join("pages/a/index.wxss"), ".a{color:red}").unwrap();
        std::fs::write(
            project.join("app.json"),
            r#"{"rendererOptions":{"skyline":{"defaultContentBox":true}}}"#,
        )
        .unwrap();
        let dump = serde_json::json!({
            "page": "pages/a/index",
            "renderer": "skyline",
            "source": "inspectee",
            "root": { "tag": "pages/a/index", "kids": [{ "tag": "view", "cls": "a", "kids": [] }] }
        });
        std::fs::write(dumps.join("pages__a__index.json"), dump.to_string()).unwrap();
        let built = build(&project, &dumps).expect("应能合成");
        assert_eq!(built.pages, vec!["pages/a/index".to_string()]);
        let wxml = std::fs::read_to_string(dumps.join("wxml/pages/a/index.wxml")).unwrap();
        assert!(wxml.contains("class=\"a\""), "{wxml}");
        let app = std::fs::read_to_string(dumps.join("wxml/app.json")).unwrap();
        assert!(app.contains("defaultContentBox"), "{app}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
