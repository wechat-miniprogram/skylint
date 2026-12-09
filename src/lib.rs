//! Skyline 小程序迁移检查工具。
//!
//! 一个 crate，两层职责：
//!
//! - **引擎**：工程加载（[`project`]）、模板/样式/脚本输入（[`input`]）、选择器匹配
//!   （[`matcher`]）、运行时父子关系（[`wxml_graph`]）、全部规则（[`rules`]）、诊断与
//!   报告数据（[`diag`] / [`report`]）、抑制（[`suppress`]），以及迁移工具用的
//!   [`inspect`] / [`migrate`] 事实层。它自己提供「事实」（文件在哪、配置是什么、
//!   组件闭包、元素的计算值）与「判断」（Skyline 支持什么、语义差在哪、怎么报），
//!   不依赖编译器实现，也不做终端渲染。
//! - **集成**：终端渲染（[`render`]，miette）与 `skylint` 二进制（clap）。
//!
//! 唯一的对外口径是 [`Registry::builtin().run`]：给它一个 [`Project`]，拿回一组
//! [`Diagnostic`]。需要单个元素的计算值时走 [`rules::wxml`] 里的取值函数，不必自己
//! 重算级联。

pub mod computed_style;
pub mod config;
pub mod diag;
pub mod graph;
pub mod input;
pub mod inspect;
pub mod matcher;
pub mod migrate;
pub mod project;
pub mod render;
pub mod report;
pub mod rules;
pub mod runtime;
pub mod suppress;
pub mod wxml_graph;

pub use config::Excludes;
pub use diag::{Diagnostic, Severity};
pub use graph::{DependencyGraph, GraphNode};
pub use inspect::{
    AncestorView, Ancestors, CascadeView, Facts, HandlerFunction, HandlerView, LayoutFacts,
    LoadedDoc, Renderer, UnitFacts, UnitKind, UsageView,
};
pub use migrate::{Anchor, Baseline, Finding, Job, Ledger, Plan, PlanUnit, Status, VerifyReport};
pub use project::{ComponentUnit, PageUnit, Project};
pub use report::Report;
pub use rules::{Registry, Rule, RuleMeta, Target};

/// 测试夹具目录。并发跑测试时同一进程里多个测试会同时建夹具，`name` 相同时会互相
/// 删目录（曾让两条选择器规则的单测随机失败），所以带上测试线程名——Rust 的测试
/// 线程名就是完整用例路径，天然唯一。
#[cfg(test)]
pub(crate) fn fixture_root(prefix: &str, name: &str) -> std::path::PathBuf {
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("shared").replace("::", "-");
    std::env::temp_dir().join(format!("{prefix}-{name}-{test}-{}", std::process::id()))
}
