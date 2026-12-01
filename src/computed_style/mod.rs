//! 跨渲染器的计算样式对比。
//!
//! 名字刻意不叫 visual：仓库里 `tools/visual` 那套比的是**像素**（截图 diff），
//! 这里比的是**计算样式**（`getComputedStyle` 的键值）。两者是并列能力，不是同一层。
//!
//! 这一层只做两件事：读[`snapshot::Snapshot`]、按[`policy`]判定两端的差异。
//! 它不读工程、不起外部进程，能在 CI 里对着一批录好的快照跑，也能在单测里直接
//! 构造输入。
//!
//! 采集（[`devtools`] + [`rpc`]）是另一件事：它需要连开发者工具的自动化端点，只
//! 负责把页面变成快照。比较永远不碰网络，采集永远不碰规则与工程。

pub mod compare;
pub mod devtools;
pub mod policy;
pub mod report;
pub mod rpc;
pub mod snapshot;

pub use compare::{Comparison, PageDiff, PropertyDiff, ValuePair};
pub use snapshot::{Node, Renderer, Snapshot};
