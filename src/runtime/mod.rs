//! 运行期 lint：把「真在跑的页面」抓成结构再检查。
//!
//! 静态检查的盲区是「结构在运行期才生成」的框架（Taro 的页面 wxml 只有一行
//! `taro_tmpl`）；运行期的元素树由自动化协议的 `App.CDPCommand` 提供，对框架与
//! 渲染器都不需要特判。
//!
//! 两步刻意分开，但只对外一个命令：
//!
//! - [`dump`]：连开发者工具的自动化端点抓树，落盘成与工程无关的 dump；
//! - [`synth`]：把 dump 合成工程项目（`<dumps>/wxml`），交给现成的规则。
//!
//! 分开的理由是 dump 本身就是证据、且带工程信息就能重合成：检查阶段不需要
//! 跑着宿主，所以 `skylint <dumps>/wxml` 可以进 CI。

pub mod dump;
pub mod synth;

pub use dump::{DumpOptions, PageDump, PageOutcome, Summary};
pub use synth::Built;
