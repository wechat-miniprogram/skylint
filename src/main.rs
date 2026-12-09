use std::collections::{HashMap, HashSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use skylint::config::glob_match;
use skylint::graph::DependencyGraph;
use skylint::migrate::{self, Plan, PlanUnit};
use skylint::render::{self, Style};
use skylint::rules::{RuleFilter, Target};
use skylint::{Project, Registry, Report, Severity};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum TargetArg {
    /// WebView 代码迁到 Skyline 时哪里会坏（默认）
    Skyline,
    /// 按 Skyline 写的代码退回 WebView 渲染时哪些能力静默降级
    Webview,
}

impl From<TargetArg> for Target {
    fn from(arg: TargetArg) -> Self {
        match arg {
            TargetArg::Skyline => Self::Skyline,
            TargetArg::Webview => Self::Webview,
        }
    }
}

#[derive(Debug, Parser)]
#[command(name = "skylint", version, about = "Skyline 小程序迁移检查工具")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// 项目根目录（含 project.config.json），或单个 .wxml / .wxss / .js 文件
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,

    /// 输出 JSON（机器可读）
    #[arg(long)]
    json: bool,

    #[command(flatten)]
    ignored: IgnoreRules,

    /// 检查方向
    #[arg(long, value_enum, default_value = "skyline")]
    target: TargetArg,

    #[command(flatten)]
    scope: ScopeArgs,

    #[command(flatten)]
    exit: ExitArgs,
}

// 顶层只有两类命令：不带子命令是 lint，`migration` 下面全是迁移。
// 迁移命令的使用者是 agent，名字长短不重要；把它们和 lint 分开，是为了让
// `skylint --help` 一眼看出「这是个 linter，附带一套迁移工具」。
#[derive(Debug, Subcommand)]
enum Command {
    /// 迁移：单元清单 / 作业单 / 门禁 / 台账（Agent 调用）
    #[command(subcommand)]
    Migration(MigrationCommand),
    /// 依赖图：页面与组件之间通过 usingComponents 形成的引用关系
    Graph(GraphArgs),
    /// 跨渲染器的计算样式对比：只读快照，不碰工程、不联网（Agent / CI 调用）
    #[command(name = "computed-style", subcommand)]
    ComputedStyle(ComputedStyleCommand),
    /// 运行期抓取：抓真在跑的页面结构，并合成可直接检查的工程
    Runtime(RuntimeArgs),
}

/// `skylint graph`：只读 `usingComponents`，不跑规则。
#[derive(Debug, Args)]
struct GraphArgs {
    /// 项目根目录
    #[arg(default_value = ".", value_name = "PATH")]
    path: PathBuf,
    /// 输出 JSON（机器可读）
    #[arg(long)]
    json: bool,
    /// 反着看：每个组件被哪些页面 / 组件引用
    #[arg(long)]
    reverse: bool,
}

/// 跨渲染器计算样式对比：采集与比较分开，`compare` 只读快照。
#[derive(Debug, Subcommand)]
enum ComputedStyleCommand {
    /// 对比两份快照（目录或单个文件），按 page 字段配对
    Compare(ComputedStyleCompareArgs),
    /// 能力自检：这个版本的工具还支持哪些方法
    Probe(ProbeArgs),
    /// 采集：切页、抓计算样式、写快照
    Capture(CaptureArgs),
}

/// 端点由调用方提供，skylint 不启动工具、不管端口分配与登录态。
#[derive(Debug, Args)]
struct EndpointArgs {
    /// 开发者工具的自动化端点
    #[arg(long, value_name = "URL", default_value = "ws://127.0.0.1:9520")]
    endpoint: String,
    /// 单次请求的超时
    #[arg(long, value_name = "MS", default_value_t = 30000)]
    timeout_ms: u64,
}

#[derive(Debug, Args)]
struct ProbeArgs {
    #[command(flatten)]
    endpoint: EndpointArgs,
    /// 输出 JSON（机器可读）
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct CaptureArgs {
    #[command(flatten)]
    endpoint: EndpointArgs,
    /// 快照输出目录
    #[arg(long, value_name = "DIR")]
    out: PathBuf,
    /// 这一侧用的渲染器
    #[arg(long, value_enum)]
    renderer: RendererArg,
    /// 要采集的页面路由（可重复），例如 /pages/index/index
    #[arg(long = "page", value_name = "ROUTE", required = true)]
    pages: Vec<String>,
    /// 计算样式的属性名，逗号分隔（默认内置一套）
    #[arg(long, value_name = "A,B")]
    props: Option<String>,
    /// 切页后的等待时间
    #[arg(long, value_name = "MS", default_value_t = 2500)]
    wait_ms: u64,
    /// 视口，写成 375x667@2；不写则不记录
    #[arg(long, value_name = "WxH@DPR")]
    viewport: Option<String>,
}

#[derive(Debug, Args)]
struct ComputedStyleCompareArgs {
    /// Skyline 侧的快照目录或文件
    #[arg(value_name = "SKYLINE")]
    skyline: PathBuf,
    /// WebView 侧的快照目录或文件
    #[arg(value_name = "WEBVIEW")]
    webview: PathBuf,
    /// 每页最多列多少条有差异的属性
    #[arg(long, value_name = "N", default_value_t = 12)]
    top: usize,
    /// 输出 JSON（机器可读）
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum MigrationCommand {
    /// 生成单元清单（plan.json）：有哪些单元、什么顺序、各有多少问题
    Plan(PlanArgs),
    /// 生成单个单元的作业单（job.json）：改什么、怎么算过
    Job(JobArgs),
    /// 查看单元与元素事实
    Facts(FactsArgs),
    /// 冻结基线：当前全部诊断的稳定身份
    Baseline(BaselineArgs),
    /// 门禁：与基线对比，新增 error/warning 即失败
    Verify(VerifyArgs),
    /// 台账：看迁移进度
    Ledger(LedgerArgs),
    /// 记一条单元状态
    Record(RecordArgs),
    /// 记一道门禁结果（只记录事实，不改变判定）
    Gate(GateArgs),
    /// 逐条豁免诊断：认定不需要处理，机械判定里当它已解决
    Waive(WaiveArgs),
    /// 下一个该做的单元
    Next(NextArgs),
}

/// 迁移子命令都接受的「看哪个工程、怎么输出」。
#[derive(Debug, Args)]
struct Projection {
    /// 项目根目录
    #[arg(default_value = ".", value_name = "PATH")]
    path: PathBuf,
    /// 输出 JSON（机器可读）
    #[arg(long)]
    json: bool,
}

/// `--ignore`：跳过的规则 id（可重复）。
#[derive(Debug, Args)]
struct IgnoreRules {
    /// 跳过的规则 id（可重复）
    #[arg(long = "ignore", value_name = "RULE")]
    ignore: Vec<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SeverityArg {
    Info,
    Warning,
    Error,
}

impl From<SeverityArg> for Severity {
    fn from(arg: SeverityArg) -> Self {
        match arg {
            SeverityArg::Info => Self::Info,
            SeverityArg::Warning => Self::Warning,
            SeverityArg::Error => Self::Error,
        }
    }
}

/// 输出范围的收窄：先跑全量分析，再按这几档条件过滤诊断。
///
/// 全部做成过滤而不是「只加载那几页」，因为跨文件规则（组件是否注册、
/// 样式继承、共享样式）必须看到完整工程才能得出正确结论。
#[derive(Debug, Args)]
struct ScopeArgs {
    /// 只跑这些规则 id（可重复；与 --ignore 同时给时取交集）
    #[arg(long = "only", value_name = "RULE")]
    only: Vec<String>,
    /// 只保留不低于该级别的诊断
    #[arg(long = "min-severity", value_name = "SEVERITY", value_enum)]
    min_severity: Option<SeverityArg>,
    /// 只报告这些单元的诊断；`unit:` 前缀可省，也可写 wxml 路径或目录（可重复）
    #[arg(long = "unit", value_name = "UNIT")]
    unit: Vec<String>,
    /// 只保留匹配该 glob 的诊断路径（可重复）
    #[arg(long = "include", value_name = "GLOB")]
    include: Vec<String>,
    /// 丢掉匹配该 glob 的诊断路径（可重复）
    #[arg(long = "exclude", value_name = "GLOB")]
    exclude: Vec<String>,
    /// 只看 git 里改过的文件所影响的单元（未提交改动）
    #[arg(long)]
    changed: bool,
    /// `--changed` 的对比基准（默认 HEAD）
    #[arg(long, value_name = "REF")]
    since: Option<String>,
}

/// 退出码策略。
#[derive(Debug, Args)]
struct ExitArgs {
    /// 出现该级别及以上的诊断就以非零退出（默认 error）
    #[arg(long = "fail-on", value_name = "SEVERITY", value_enum)]
    fail_on: Option<SeverityArg>,
    /// warning 超过这个数量就失败
    #[arg(long = "max-warnings", value_name = "N")]
    max_warnings: Option<usize>,
}

#[derive(Debug, Args)]
struct PlanArgs {
    #[command(flatten)]
    project: Projection,
    /// 写入文件（等价于 `--json > FILE`）
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
    /// 基线报告，用于对账
    #[arg(long, value_name = "FILE")]
    baseline: Option<PathBuf>,
    /// 只看这个分包（`root` 或 `name`）
    #[arg(long, value_name = "PACKAGE")]
    package: Option<String>,
    /// 只看页面或只看组件
    #[arg(long, value_enum)]
    kind: Option<KindArg>,
    /// 只看某个渲染器下的单元
    #[arg(long, value_enum)]
    renderer: Option<RendererArg>,
    #[command(flatten)]
    ignored: IgnoreRules,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum KindArg {
    Page,
    Component,
}

impl KindArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Component => "component",
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RendererArg {
    Skyline,
    Webview,
}

impl RendererArg {
    fn as_str(self) -> &'static str {
        match self {
            Self::Skyline => "skyline",
            Self::Webview => "webview",
        }
    }
}

#[derive(Debug, Args)]
struct JobArgs {
    #[command(flatten)]
    project: Projection,
    /// 单元 id（`unit:components/btn/btn`）或 WXML 路径
    #[arg(long, value_name = "UNIT")]
    unit: String,
    /// 写入文件
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
    /// 基线报告
    #[arg(long, value_name = "FILE")]
    baseline: Option<PathBuf>,
    #[command(flatten)]
    ignored: IgnoreRules,
}

#[derive(Debug, Args)]
struct BaselineArgs {
    #[command(flatten)]
    project: Projection,
    /// 写入位置（默认 `<PATH>/.skylint/baseline.json`）
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
    /// 在已有基线上增量吸收「冻结后新增规则」的诊断（`--out` 必须指向已存在的基线）
    #[arg(long)]
    augment: bool,
    #[command(flatten)]
    ignored: IgnoreRules,
}

#[derive(Debug, Args)]
struct VerifyArgs {
    #[command(flatten)]
    project: Projection,
    /// 基线文件（`skylint migration baseline` 生成）
    #[arg(long, value_name = "FILE")]
    baseline: PathBuf,
    /// 只看这个单元（id 或 WXML 路径）
    #[arg(long, value_name = "UNIT")]
    unit: Option<String>,
    #[command(flatten)]
    ignored: IgnoreRules,
}

#[derive(Debug, Args)]
struct LedgerArgs {
    #[command(flatten)]
    project: Projection,
    /// 删掉计划里已不存在的单元（改名/删除组件后的陈旧条目）
    #[arg(long)]
    prune: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum StatusArg {
    Pending,
    Planned,
    Migrated,
    Verified,
    Accepted,
    Blocked,
    Skipped,
}

impl From<StatusArg> for migrate::Status {
    fn from(arg: StatusArg) -> Self {
        match arg {
            StatusArg::Pending => Self::Pending,
            StatusArg::Planned => Self::Planned,
            StatusArg::Migrated => Self::Migrated,
            StatusArg::Verified => Self::Verified,
            StatusArg::Accepted => Self::Accepted,
            StatusArg::Blocked => Self::Blocked,
            StatusArg::Skipped => Self::Skipped,
        }
    }
}

#[derive(Debug, Args)]
struct RecordArgs {
    /// 项目根目录
    #[arg(default_value = ".", value_name = "PATH")]
    path: PathBuf,
    /// 单元 id 或 WXML 路径
    #[arg(long, value_name = "UNIT")]
    unit: String,
    /// 新状态
    #[arg(long, value_enum)]
    status: StatusArg,
    /// 卡在哪道门禁（配合 `--reason`，表示这次尝试失败了）
    #[arg(long, value_name = "GATE")]
    gate: Option<String>,
    /// 失败原因；给了就记一次失败
    #[arg(long, value_name = "TEXT")]
    reason: Option<String>,
    /// 备注
    #[arg(long, value_name = "TEXT")]
    note: Option<String>,
}

#[derive(Debug, Args)]
struct WaiveArgs {
    /// 项目根目录
    #[arg(default_value = ".", value_name = "PATH")]
    path: PathBuf,
    /// 诊断 id（`migration job --json` / `verify --json` 里的 `id`）
    #[arg(long, value_name = "ID")]
    finding: Option<String>,
    /// 为什么不处理（必填，写进台账供复核）
    #[arg(long, value_name = "TEXT")]
    reason: Option<String>,
    /// 撤销一条豁免
    #[arg(long, value_name = "ID")]
    undo: Option<String>,
    /// 列出当前全部豁免
    #[arg(long)]
    list: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum GateArg {
    #[value(name = "l0")]
    L0,
    #[value(name = "l1")]
    L1,
    #[value(name = "l2")]
    L2,
    #[value(name = "l3")]
    L3,
    #[value(name = "l4")]
    L4,
    #[value(name = "l5")]
    L5,
}

impl From<GateArg> for migrate::Gate {
    fn from(arg: GateArg) -> Self {
        match arg {
            GateArg::L0 => Self::L0,
            GateArg::L1 => Self::L1,
            GateArg::L2 => Self::L2,
            GateArg::L3 => Self::L3,
            GateArg::L4 => Self::L4,
            GateArg::L5 => Self::L5,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum GateResultArg {
    Pass,
    Fail,
    Skip,
}

impl From<GateResultArg> for migrate::GateResult {
    fn from(arg: GateResultArg) -> Self {
        match arg {
            GateResultArg::Pass => Self::Pass,
            GateResultArg::Fail => Self::Fail,
            GateResultArg::Skip => Self::Skip,
        }
    }
}

#[derive(Debug, Args)]
struct GateArgs {
    #[command(flatten)]
    project: Projection,
    /// 单元 id 或 WXML 路径
    #[arg(long, value_name = "UNIT")]
    unit: String,
    /// 哪道门禁
    #[arg(long, value_enum)]
    gate: GateArg,
    /// 执行结果
    #[arg(long, value_enum)]
    result: GateResultArg,
    /// 备注
    #[arg(long, value_name = "TEXT")]
    note: Option<String>,
    /// 证据位置（截图、构建日志等）
    #[arg(long, value_name = "TEXT")]
    evidence: Option<String>,
    /// 记录时间，由调用方给出（台账不取时钟）
    #[arg(long, value_name = "TEXT")]
    at: Option<String>,
}

#[derive(Debug, Args)]
struct NextArgs {
    #[command(flatten)]
    project: Projection,
    /// 顺便生成这个单元的作业单
    #[arg(long, value_name = "FILE")]
    job_out: Option<PathBuf>,
    /// 基线报告
    #[arg(long, value_name = "FILE")]
    baseline: Option<PathBuf>,
    #[command(flatten)]
    ignored: IgnoreRules,
}

#[derive(Debug, Args)]
struct FactsArgs {
    /// 项目根目录
    #[arg(value_name = "PATH")]
    path: PathBuf,
    /// 单元 WXML（项目相对，可带插件前缀）
    #[arg(value_name = "WXML")]
    unit: String,
    /// 元素位置 `行:列`（1-based，按包含关系取最深元素；输出 span 是该元素的范围）
    #[arg(long, value_name = "LINE:COL")]
    element: Option<String>,
    /// 只看某个属性（配合 `--element`）
    #[arg(long, value_name = "PROPERTY")]
    property: Option<String>,
    /// 输出 JSON（机器可读）
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    let mut cli = Cli::parse();
    match cli.command.take() {
        Some(Command::Migration(command)) => run_migration(command),
        Some(Command::Graph(args)) => run_graph(args),
        Some(Command::ComputedStyle(command)) => run_computed_style(command),
        Some(Command::Runtime(args)) => run_runtime(args),
        None => run_check(cli),
    }
}

fn run_computed_style(command: ComputedStyleCommand) -> ExitCode {
    match command {
        ComputedStyleCommand::Compare(args) => run_computed_style_compare(args),
        ComputedStyleCommand::Probe(args) => run_computed_style_probe(args),
        ComputedStyleCommand::Capture(args) => run_computed_style_capture(args),
    }
}

fn connect(endpoint: &EndpointArgs) -> Result<skylint::computed_style::rpc::Client, ExitCode> {
    let timeout = std::time::Duration::from_millis(endpoint.timeout_ms);
    skylint::computed_style::rpc::Client::connect(&endpoint.endpoint, timeout).map_err(|err| {
        eprintln!("skylint: 连不上自动化端点：{err:#}");
        ExitCode::from(2)
    })
}

fn run_computed_style_probe(args: ProbeArgs) -> ExitCode {
    let mut client = match connect(&args.endpoint) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let capabilities = match skylint::computed_style::devtools::probe(&mut client) {
        Ok(capabilities) => capabilities,
        Err(err) => {
            eprintln!("skylint: 自检失败：{err:#}");
            return ExitCode::from(2);
        }
    };
    if args.json {
        let rows: Vec<_> = capabilities
            .iter()
            .map(|capability| {
                let (status, detail) = match &capability.status {
                    skylint::computed_style::devtools::Status::Ok => ("ok", None),
                    skylint::computed_style::devtools::Status::Unimplemented => {
                        ("unimplemented", None)
                    }
                    skylint::computed_style::devtools::Status::Failed(detail) => {
                        ("failed", Some(detail.as_str()))
                    }
                };
                serde_json::json!({ "method": capability.method, "status": status, "detail": detail })
            })
            .collect();
        println!("{}", serde_json::json!({ "methods": rows }));
    } else {
        for capability in &capabilities {
            let status = match &capability.status {
                skylint::computed_style::devtools::Status::Ok => "ok".to_owned(),
                skylint::computed_style::devtools::Status::Unimplemented => {
                    "unimplemented".to_owned()
                }
                skylint::computed_style::devtools::Status::Failed(detail) => {
                    format!("failed: {detail}")
                }
            };
            println!("{:<32} {status}", capability.method);
        }
    }
    client.close();
    ExitCode::SUCCESS
}

fn run_computed_style_capture(args: CaptureArgs) -> ExitCode {
    let viewport = match args.viewport.as_deref().map(parse_viewport) {
        Some(Ok(viewport)) => Some(viewport),
        Some(Err(err)) => {
            eprintln!("skylint: --viewport 写成 375x667@2 这种形式：{err}");
            return ExitCode::from(2);
        }
        None => None,
    };
    let props = match &args.props {
        Some(list) => list
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
        None => skylint::computed_style::devtools::default_props(),
    };

    let mut client = match connect(&args.endpoint) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let options = skylint::computed_style::devtools::Options {
        renderer: match args.renderer {
            RendererArg::Skyline => skylint::computed_style::Renderer::Skyline,
            RendererArg::Webview => skylint::computed_style::Renderer::Webview,
        },
        out: args.out,
        routes: args.pages,
        props,
        wait: std::time::Duration::from_millis(args.wait_ms),
        viewport,
    };
    match skylint::computed_style::devtools::capture(&mut client, &options) {
        Ok(files) => {
            eprintln!("共写出 {} 份快照", files.len());
            client.close();
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("skylint: 采集失败：{err:#}");
            ExitCode::from(2)
        }
    }
}

fn parse_viewport(text: &str) -> Result<skylint::computed_style::snapshot::Viewport, String> {
    let (size, dpr) = text.split_once('@').ok_or_else(|| "缺少 @dpr".to_owned())?;
    let (width, height) = size.split_once('x').ok_or_else(|| "缺少 x".to_owned())?;
    let width = width
        .trim()
        .parse::<f64>()
        .map_err(|_| "宽度不是数字".to_owned())?;
    let height = height
        .trim()
        .parse::<f64>()
        .map_err(|_| "高度不是数字".to_owned())?;
    let dpr = dpr
        .trim()
        .parse::<f64>()
        .map_err(|_| "dpr 不是数字".to_owned())?;
    Ok(skylint::computed_style::snapshot::Viewport { width, height, dpr })
}

/// 差异是常态（两端实现本来就不同），所以 `compare` 不拿差异量做退出码；
/// 门禁留给后续的 `verify`（比基线，而不是要求归零）。
fn run_computed_style_compare(args: ComputedStyleCompareArgs) -> ExitCode {
    let load = |path: &Path, label: &str| {
        skylint::computed_style::Snapshot::load_dir(path).map_err(|err| {
            eprintln!("skylint: {label} 侧快照读不出来：{err:#}");
            ExitCode::from(2)
        })
    };
    let skyline = match load(&args.skyline, "skyline") {
        Ok(snapshots) => snapshots,
        Err(code) => return code,
    };
    let webview = match load(&args.webview, "webview") {
        Ok(snapshots) => snapshots,
        Err(code) => return code,
    };

    let comparison = match skylint::computed_style::compare::run(&skyline, &webview) {
        Ok(comparison) => comparison,
        Err(err) => {
            eprintln!("skylint: 两份快照没法比：{err:#}");
            return ExitCode::from(2);
        }
    };
    if args.json {
        match serde_json::to_string_pretty(&comparison) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!("skylint: 序列化结果失败：{err}");
                return ExitCode::from(2);
            }
        }
    } else {
        print!(
            "{}",
            skylint::computed_style::report::text(&comparison, args.top)
        );
    }
    // 「什么都没比」不能当成功：CI 会把空报告读成两端一致。
    if comparison.comparable() == 0 {
        eprintln!("skylint: 没有可比节点，这次比较不产生结论");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

fn run_graph(args: GraphArgs) -> ExitCode {
    if args.path.is_file() {
        eprintln!(
            "skylint: 依赖图要工程根目录（它读 app.json 与各单元 json 的 usingComponents），不能只传一个文件"
        );
        return ExitCode::from(2);
    }
    let projects = match load(&args.path) {
        Ok(projects) => projects,
        Err(code) => return code,
    };
    let graph = DependencyGraph::of(&projects);
    if graph.nodes.is_empty() {
        eprintln!(
            "skylint: 没有可解析的单元——依赖图只读工程配置里的 usingComponents，需要工程根目录"
        );
    }
    if args.json {
        println!("{}", graph.to_json());
    } else {
        print!("{}", graph.to_text(args.reverse));
    }
    ExitCode::SUCCESS
}

fn run_migration(command: MigrationCommand) -> ExitCode {
    match command {
        MigrationCommand::Plan(args) => run_plan(args),
        MigrationCommand::Job(args) => run_job(args),
        MigrationCommand::Facts(args) => run_facts(args),
        MigrationCommand::Baseline(args) => run_baseline(args),
        MigrationCommand::Verify(args) => run_verify(args),
        MigrationCommand::Ledger(args) => run_ledger(args),
        MigrationCommand::Record(args) => run_record(args),
        MigrationCommand::Gate(args) => run_gate(args),
        MigrationCommand::Waive(args) => run_waive(args),
        MigrationCommand::Next(args) => run_next(args),
    }
}

fn run_check(cli: Cli) -> ExitCode {
    let path = cli.path.unwrap_or_else(|| PathBuf::from("."));
    let registry = Registry::builtin().for_target(cli.target.into());
    let projects = match load(&path) {
        Ok(projects) => projects,
        Err(code) => return code,
    };

    let ignored: HashSet<String> = cli.ignored.ignore.into_iter().collect();
    let only: HashSet<String> = cli.scope.only.iter().cloned().collect();
    let only = (!only.is_empty()).then_some(&only);
    let views: Vec<&Project> = projects.iter().collect();
    let diagnostics = registry.run_views(&views, RuleFilter::new(&ignored, only));
    let mut report = Report::from_views(&projects, diagnostics);

    if let Err(message) = narrow(&projects, &mut report, &cli.scope) {
        eprintln!("skylint: {message}");
        return ExitCode::from(2);
    }

    if cli.json {
        println!("{}", report.to_json());
    } else {
        print!(
            "{}",
            render::text(
                &report,
                |path| {
                    // 宿主路径相对 miniprogramRoot、插件路径相对项目根，
                    // project.config.json 这类配置又在项目根，依次回落。
                    projects
                        .iter()
                        .find_map(|project| std::fs::read_to_string(project.abs(path)).ok())
                        .or_else(|| std::fs::read_to_string(projects[0].root.join(path)).ok())
                },
                Style {
                    colored: std::io::stdout().is_terminal(),
                    // 片段折行阈值；没有 COLUMNS 时给一个宽于常见终端的值
                    width: std::env::var("COLUMNS")
                        .ok()
                        .and_then(|c| c.parse().ok())
                        .unwrap_or(100),
                }
            )
        );
    }

    verdict(&report, &cli.exit)
}

/// 按 `--include` / `--exclude` / `--unit` / `--changed` / `--min-severity`
/// 依次收窄报告。顺序无副作用：都是单纯的保留 / 丢弃。
fn narrow(projects: &[Project], report: &mut Report, scope: &ScopeArgs) -> Result<(), String> {
    if !scope.exclude.is_empty() {
        report.retain_diagnostics(|d| !scope.exclude.iter().any(|p| glob_match(p, &d.path)));
    }
    if !scope.include.is_empty() {
        report.retain_diagnostics(|d| scope.include.iter().any(|p| glob_match(p, &d.path)));
    }
    if let Some(files) = scope_files(projects, report, scope)? {
        report.retain_diagnostics(|d| files.contains(&d.path));
    }
    if let Some(min) = scope.min_severity {
        report.retain_diagnostics(|d| d.severity >= Severity::from(min));
    }
    Ok(())
}

/// `--unit` / `--changed` 共同决定了「哪些文件算在范围内」。
///
/// 返回 `None` 表示没有限制。两者同时给时取交集（「这几个单元里、又改过的」）。
fn scope_files(
    projects: &[Project],
    report: &Report,
    scope: &ScopeArgs,
) -> Result<Option<HashSet<String>>, String> {
    if scope.unit.is_empty() && !scope.changed {
        return Ok(None);
    }
    let plan = migrate::plan(projects, report, None);

    let mut scope_files: HashSet<String> = HashSet::new();
    for needle in &scope.unit {
        let unit = find_unit(&plan, needle).ok_or_else(|| {
            format!("找不到单元 `{needle}`（先跑 `skylint migration plan` 看清单）")
        })?;
        scope_files.extend(unit.files.iter().cloned());
    }

    if scope.changed {
        let root = projects
            .first()
            .map(|project| project.root.clone())
            .ok_or("没有可检查的工程")?;
        let changed = git_changed(&root, scope.since.as_deref())?;
        let touched: HashSet<String> = plan
            .units
            .iter()
            .filter(|unit| {
                std::iter::once(&unit.fs_path)
                    .chain(unit.files.iter())
                    .any(|path| changed.iter().any(|file| file_ends_with(file, path)))
            })
            .flat_map(|unit| unit.files.iter().cloned())
            .collect();
        scope_files = if scope.unit.is_empty() {
            touched
        } else {
            scope_files.intersection(&touched).cloned().collect()
        };
    }

    Ok(Some(scope_files))
}

/// `git diff` 的路径相对工程根，诊断路径相对视图根（宿主视图是 `miniprogramRoot`，
/// 插件视图另带前缀），所以按后缀比：`miniprogram/pages/a/a.wxml` 匹配 `pages/a/a.wxml`。
fn file_ends_with(changed: &str, path: &str) -> bool {
    changed == path || changed.ends_with(&format!("/{path}"))
}

/// 当前（或相对 `since`）改动过的文件，工程根相对、`/` 分隔。
///
/// 未给 `since` 时对比 `HEAD`，并把未跟踪的新文件也算上（`git diff HEAD` 不列它们）。
fn git_changed(root: &Path, since: Option<&str>) -> Result<Vec<String>, String> {
    let run = |args: &[&str]| -> Result<String, String> {
        let output = std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .map_err(|err| format!("跑不了 git（`--changed` 需要 git）：{err}"))?;
        if !output.status.success() {
            return Err(format!(
                "git {} 失败：{}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };

    let mut paths: Vec<String> = match since {
        Some(reference) => run(&["diff", "--name-only", &format!("{reference}...HEAD")])?,
        None => run(&["diff", "--name-only", "HEAD"])?,
    }
    .lines()
    .filter(|line| !line.is_empty())
    .map(str::to_string)
    .collect();

    if since.is_none() {
        paths.extend(
            run(&["ls-files", "--others", "--exclude-standard"])?
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_string),
        );
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// 退出码：`--fail-on` 及以上级别有任何一条就失败，`--max-warnings` 超限也失败。
fn verdict(report: &Report, exit: &ExitArgs) -> ExitCode {
    let threshold = Severity::from(exit.fail_on.unwrap_or(SeverityArg::Error));
    let failing = report
        .diagnostics
        .iter()
        .filter(|d| d.severity >= threshold)
        .count();
    let too_many = exit
        .max_warnings
        .is_some_and(|limit| report.summary.warnings > limit);
    if failing > 0 || too_many {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_plan(args: PlanArgs) -> ExitCode {
    let (projects, report) = match analyse(&args.project.path, &args.ignored.ignore) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let report = apply_waivers(&projects, report, &waived_ids(&args.project.path));
    let baseline = baseline_ref(args.baseline.as_deref(), report.diagnostics.len());
    let mut plan = migrate::plan(&projects, &report, baseline);
    if let Err(message) = narrow_plan(&mut plan, &args, &projects) {
        eprintln!("skylint: {message}");
        return ExitCode::from(2);
    }

    if args.project.json || args.out.is_some() {
        let json = migrate::to_json(&plan);
        if let Some(out) = args.out {
            if let Err(err) = write_out(&out, &json) {
                eprintln!("skylint: {err}");
                return ExitCode::from(2);
            }
            eprintln!("wrote {}", out.display());
        } else {
            println!("{json}");
        }
    } else {
        print_plan(&plan);
    }
    ExitCode::SUCCESS
}

/// `plan` 的分包 / 类型 / 渲染器过滤。三个维度同时给时取交集。
fn narrow_plan(plan: &mut Plan, args: &PlanArgs, projects: &[Project]) -> Result<(), String> {
    if args.package.is_none() && args.kind.is_none() && args.renderer.is_none() {
        return Ok(());
    }
    let root = match args.package.as_deref() {
        Some(package) => {
            let project = projects.first().ok_or("没有可检查的工程")?;
            Some(
                package_root(project, package)
                    .ok_or_else(|| format!("app.json 里没有分包 `{package}`"))?,
            )
        }
        None => None,
    };
    plan.units.retain(|unit| {
        let in_package = root.as_ref().is_none_or(|root| {
            unit.path
                .starts_with(&format!("{}/", root.trim_end_matches('/')))
        });
        in_package
            && args.kind.is_none_or(|kind| unit.kind == kind.as_str())
            && args
                .renderer
                .is_none_or(|renderer| unit.renderer == renderer.as_str())
    });
    plan.rebuild();
    Ok(())
}

/// 分包名或 root 都接受：`subPackages[].name` 是可选字段，没写时就是 root。
/// root 允许带首尾 `/`，与页面路由的口径一致后再比。
fn package_root(project: &Project, package: &str) -> Option<String> {
    let wanted = package.trim_matches('/');
    let packages = ["subPackages", "subpackages"]
        .iter()
        .find_map(|key| project.app_json.get(*key)?.as_array())?;
    packages.iter().find_map(|entry| {
        let entry = entry.as_object()?;
        let root = entry.get("root")?.as_str()?.trim_matches('/');
        let name = entry
            .get("name")
            .and_then(|value| value.as_str())
            .unwrap_or(root);
        (name == wanted || root == wanted).then(|| root.to_string())
    })
}

fn run_job(args: JobArgs) -> ExitCode {
    let (projects, report) = match analyse(&args.project.path, &args.ignored.ignore) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let report = apply_waivers(&projects, report, &waived_ids(&args.project.path));
    let baseline = baseline_ref(args.baseline.as_deref(), report.diagnostics.len());
    let plan = migrate::plan(&projects, &report, baseline.clone());

    let Some(unit) = find_unit(&plan, &args.unit) else {
        eprintln!(
            "skylint: 找不到单元 `{}`（先跑 `skylint migration plan` 看清单）",
            args.unit
        );
        return ExitCode::from(1);
    };
    let Some(job) = build_job(&projects, &report, &plan, unit, baseline) else {
        eprintln!("skylint: 单元 `{}` 不属于任何视图", unit.id);
        return ExitCode::from(1);
    };

    if args.project.json || args.out.is_some() {
        let json = migrate::to_json(&job);
        if let Some(out) = args.out {
            if let Err(err) = write_out(&out, &json) {
                eprintln!("skylint: {err}");
                return ExitCode::from(2);
            }
            eprintln!("wrote {}", out.display());
        } else {
            println!("{json}");
        }
    } else {
        print_job(&job);
    }
    ExitCode::SUCCESS
}

fn run_facts(args: FactsArgs) -> ExitCode {
    let projects = match load(&args.path) {
        Ok(projects) => projects,
        Err(code) => return code,
    };
    let Some((project, rel)) = migrate::find_view(&projects, &args.unit) else {
        eprintln!("skylint: `{}` 不属于任何视图", args.unit);
        return ExitCode::from(1);
    };
    let rel = rel.to_string();

    let element = match args.element.as_deref() {
        Some(spec) => match parse_position(spec) {
            Some(position) => Some(position),
            None => {
                eprintln!("skylint: `--element` 要写成 `行:列`，例如 `87:3`");
                return ExitCode::from(2);
            }
        },
        None => None,
    };

    match element {
        Some((line, column)) => {
            let Some(detail) =
                migrate::element_detail(project, &rel, line, column, args.property.as_deref())
            else {
                eprintln!("skylint: `{rel}` 在 {line}:{column} 没有元素");
                return ExitCode::from(1);
            };
            if args.json {
                println!("{}", migrate::to_json(&detail));
            } else {
                print_element(&detail);
            }
        }
        None => {
            let Some(doc) = migrate::facts_doc(project, &rel) else {
                eprintln!("skylint: 读不到 `{rel}`");
                return ExitCode::from(1);
            };
            if args.json {
                println!("{}", migrate::to_json(&doc));
            } else {
                print_facts(&doc);
            }
        }
    }
    ExitCode::SUCCESS
}

fn run_baseline(args: BaselineArgs) -> ExitCode {
    let (projects, report) = match analyse(&args.project.path, &args.ignored.ignore) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let plan = migrate::plan(&projects, &report, None);
    let identified = migrate::identify(&projects, &plan, &report);

    if args.augment {
        return run_augment(args, &identified);
    }

    let baseline = migrate::baseline(&identified);
    let json = migrate::to_json(&baseline);
    // 默认落在工程根下，不落在当前目录——否则从别处调就会写错地方。
    let out = args
        .out
        .unwrap_or_else(|| args.project.path.join(".skylint/baseline.json"));

    if let Err(err) = write_out(&out, &json) {
        eprintln!("skylint: {err}");
        return ExitCode::from(2);
    }
    if args.project.json {
        println!("{json}");
    } else {
        eprintln!(
            "wrote {}（{} 条：e{} w{} i{}）",
            out.display(),
            baseline.summary.total,
            baseline.summary.error,
            baseline.summary.warning,
            baseline.summary.info
        );
    }
    ExitCode::SUCCESS
}

/// 在已有基线上只吸收「新规则」的诊断，不重算整份基线。
fn run_augment(args: BaselineArgs, identified: &[migrate::Identified]) -> ExitCode {
    let Some(out) = args.out else {
        eprintln!("skylint: --augment 需要 --out 指向已存在的基线文件");
        return ExitCode::from(2);
    };
    let text = match std::fs::read_to_string(&out) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("skylint: 读不到基线 {}: {err}", out.display());
            return ExitCode::from(2);
        }
    };
    let mut baseline = match migrate::Baseline::load(&text) {
        Ok(baseline) => baseline,
        Err(err) => {
            eprintln!("skylint: 基线格式不对 {}: {err}", out.display());
            return ExitCode::from(2);
        }
    };

    // 写回前自检：追加逻辑正确时，拿新基线再跑一遍 verify，新增必须是零；
    // fixed / changed 只能来自基线冻结后的代码/规则变化，augment 不能增加它们。
    let before = migrate::verify(&baseline, identified, None, Some(out.display().to_string()));
    let report = migrate::augment(&mut baseline, identified);
    let check = migrate::verify(&baseline, identified, None, Some(out.display().to_string()));
    if check.new != 0
        || check.new_info != 0
        || check.fixed != before.fixed
        || check.changed != before.changed
    {
        eprintln!(
            "skylint: augment 自检失败（new {} / newInfo {} / fixed {} → {} / changed {} → {}），未写回基线",
            check.new, check.new_info, before.fixed, check.fixed, before.changed, check.changed
        );
        print_verify(&check, &[]);
        return ExitCode::FAILURE;
    }

    let json = migrate::to_json(&baseline);
    if let Err(err) = write_out(&out, &json) {
        eprintln!("skylint: {err}");
        return ExitCode::from(2);
    }
    print_augment(&out, &report, &before, &check);
    if args.project.json {
        println!("{json}");
    }
    ExitCode::SUCCESS
}

fn print_augment(
    out: &Path,
    report: &migrate::AugmentReport,
    before: &migrate::VerifyReport,
    check: &migrate::VerifyReport,
) {
    eprintln!(
        "augment {}：吸收 {} 条，基线共 {} 条",
        out.display(),
        report.added,
        report.total
    );
    for rule in &report.rules {
        let files = rule.files.join("、");
        let more = if rule.file_count > rule.files.len() {
            format!("，等 {} 个文件", rule.file_count)
        } else {
            String::new()
        };
        eprintln!("  {}  {} 条  {files}{more}", rule.rule, rule.count);
    }
    eprintln!(
        "自检 verify：new {} / newInfo {} / fixed {}（augment 前 {}）/ changed {}（augment 前 {}）",
        check.new, check.new_info, check.fixed, before.fixed, check.changed, before.changed
    );
}

fn run_verify(args: VerifyArgs) -> ExitCode {
    let text = match std::fs::read_to_string(&args.baseline) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("skylint: 读不到基线 {}: {err}", args.baseline.display());
            return ExitCode::from(2);
        }
    };
    let baseline: migrate::Baseline = match migrate::Baseline::load(&text) {
        Ok(baseline) => baseline,
        Err(err) => {
            eprintln!("skylint: 基线格式不对 {}: {err}", args.baseline.display());
            return ExitCode::from(2);
        }
    };

    let (projects, report) = match analyse(&args.project.path, &args.ignored.ignore) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let plan = migrate::plan(&projects, &report, None);

    // `--unit` 既可以是 id，也可以是 WXML 路径。
    let unit = match args.unit.as_deref() {
        Some(needle) => match find_unit(&plan, needle) {
            Some(unit) => Some(unit.id.clone()),
            None => {
                eprintln!("skylint: 找不到单元 `{needle}`（先跑 `skylint migration plan` 看清单）");
                return ExitCode::from(1);
            }
        },
        None => None,
    };

    let identified = migrate::identify(&projects, &plan, &report);
    let waived = waived_ids(&args.project.path);
    let waived_refs: std::collections::BTreeSet<&str> = waived.iter().map(String::as_str).collect();
    let result = migrate::verify_with(
        &baseline,
        &identified,
        unit.as_deref(),
        Some(args.baseline.display().to_string()),
        &waived_refs,
    );
    let unknown = migrate::unknown_rules(&baseline, &migrate::builtin_rule_ids());

    // 豁免跟着 id 走；代码/规则一变就可能对不上，不能默默失效。
    let stale: Vec<&str> = waived
        .iter()
        .map(String::as_str)
        .filter(|id| !identified.iter().any(|finding| finding.id == *id))
        .collect();
    if !stale.is_empty() {
        eprintln!(
            "⚠ {} 条豁免对不上当前诊断（id 变了或诊断已消失）：{}",
            stale.len(),
            stale.join("、")
        );
    }

    if args.project.json {
        println!("{}", migrate::to_json(&result));
    } else {
        print_verify(&result, &unknown);
    }

    if result.blocks() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_ledger(args: LedgerArgs) -> ExitCode {
    let (projects, report) = match analyse(&args.project.path, &[]) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let report = apply_waivers(&projects, report, &waived_ids(&args.project.path));
    let plan = migrate::plan(&projects, &report, None);
    let path = ledger_path(&args.project.path);
    let mut ledger = match load_ledger(&path) {
        Ok(ledger) => ledger,
        Err(err) => {
            eprintln!("skylint: {err}");
            return ExitCode::from(2);
        }
    };

    if args.prune {
        let removed = ledger.prune(&plan);
        if let Err(err) = save_ledger(&path, &ledger) {
            eprintln!("skylint: {err}");
            return ExitCode::from(2);
        }
        eprintln!("清理了 {removed} 个计划里已不存在的单元");
    }

    if args.project.json {
        println!(
            "{}",
            migrate::to_json(&migrate::LedgerReport {
                ledger: &ledger,
                shared: &plan.shared,
            })
        );
    } else {
        print_ledger(&plan, &ledger);
    }
    ExitCode::SUCCESS
}

fn run_record(args: RecordArgs) -> ExitCode {
    let (projects, report) = match analyse(&args.path, &[]) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let plan = migrate::plan(&projects, &report, None);
    let Some(unit) = find_unit(&plan, &args.unit) else {
        eprintln!(
            "skylint: 计划里没有单元 `{}`（先跑 `skylint migration plan`，或 `skylint migration ledger --prune`）",
            args.unit
        );
        return ExitCode::from(1);
    };

    let path = ledger_path(&args.path);
    let mut ledger = match load_ledger(&path) {
        Ok(ledger) => ledger,
        Err(err) => {
            eprintln!("skylint: {err}");
            return ExitCode::from(2);
        }
    };

    let failure = args.reason.map(|reason| migrate::Failure {
        gate: args.gate.clone(),
        reason,
    });
    ledger.record(&unit.id.clone(), args.status.into(), failure, args.note);

    if let Err(err) = save_ledger(&path, &ledger) {
        eprintln!("skylint: {err}");
        return ExitCode::from(2);
    }
    let state = ledger.units.get(&unit.id).cloned().unwrap_or_default();
    eprintln!(
        "{} → {}（失败 {} 次）",
        unit.id,
        state.status.as_str(),
        state.failures
    );
    ExitCode::SUCCESS
}

fn run_gate(args: GateArgs) -> ExitCode {
    let path = ledger_path(&args.project.path);
    let mut ledger = match load_ledger(&path) {
        Ok(ledger) => ledger,
        Err(err) => {
            eprintln!("skylint: {err}");
            return ExitCode::from(2);
        }
    };

    // 单元是否存在只需查台账：跑 analyse() 会把整个工程 lint 一遍，而门禁只记事实、
    // 不看诊断，批量回填时这点开销是纯浪费（几十个单元要跑几个小时）。
    // 台账里查不到时才退回全量分析，确认单元确实存在（首次记录时常见）。
    let unit_id = match resolve_unit_id(&ledger, &args.unit) {
        Some(id) => id,
        None => {
            let (projects, report) = match analyse(&args.project.path, &[]) {
                Ok(pair) => pair,
                Err(code) => return code,
            };
            let plan = migrate::plan(&projects, &report, None);
            let Some(unit) = find_unit(&plan, &args.unit) else {
                eprintln!(
                    "skylint: 计划里没有单元 `{}`（先跑 `skylint migration plan`，或 `skylint migration ledger --prune`）",
                    args.unit
                );
                return ExitCode::from(1);
            };
            unit.id.clone()
        }
    };

    let record = migrate::GateRecord {
        gate: args.gate.into(),
        result: args.result.into(),
        note: args.note,
        evidence: args.evidence,
        at: args.at,
    };
    let (gate, result) = (record.gate, record.result);
    ledger.record_gate(&unit_id, record);

    if let Err(err) = save_ledger(&path, &ledger) {
        eprintln!("skylint: {err}");
        return ExitCode::from(2);
    }
    let state = ledger.units.get(&unit_id).cloned().unwrap_or_default();
    eprintln!(
        "{unit_id} 门禁 {gate}={result}（已记 {} 道）",
        state.gates.len()
    );
    if args.project.json {
        println!("{}", migrate::to_json(&state));
    }
    ExitCode::SUCCESS
}

/// 台账里的单元 id 就是 `unit:<wxml 路径去掉后缀>`；同时接受 wxml 路径与路径后缀。
fn resolve_unit_id(ledger: &migrate::Ledger, needle: &str) -> Option<String> {
    let base = needle.strip_suffix(".wxml").unwrap_or(needle);
    let id = if base.starts_with("unit:") {
        base.to_string()
    } else {
        format!("unit:{base}")
    };
    ledger.units.contains_key(&id).then_some(id).or_else(|| {
        ledger
            .units
            .keys()
            .find(|key| key.ends_with(needle))
            .cloned()
    })
}

fn run_waive(args: WaiveArgs) -> ExitCode {
    let path = ledger_path(&args.path);
    let mut ledger = match load_ledger(&path) {
        Ok(ledger) => ledger,
        Err(err) => {
            eprintln!("skylint: {err}");
            return ExitCode::from(2);
        }
    };

    if args.list {
        print_waivers(&ledger);
        return ExitCode::SUCCESS;
    }

    if let Some(id) = args.undo {
        let Some(reason) = ledger.unwaive(&id) else {
            eprintln!("skylint: 台账里没有诊断 `{id}` 的豁免");
            return ExitCode::from(1);
        };
        return match save_ledger(&path, &ledger) {
            Ok(()) => {
                eprintln!("撤销豁免 {id}（原理由：{reason}）");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("skylint: {err}");
                ExitCode::from(2)
            }
        };
    }

    let Some(finding) = args.finding else {
        eprintln!("skylint: 要 `--finding <ID> --reason <TEXT>`，或者 `--undo <ID>` / `--list`");
        return ExitCode::from(2);
    };
    let Some(reason) = args.reason.filter(|reason| !reason.trim().is_empty()) else {
        eprintln!("skylint: --reason 必填——豁免是人的判断，没有理由的豁免等于静默忽略");
        return ExitCode::from(2);
    };

    let (projects, report) = match analyse(&args.path, &[]) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let plan = migrate::plan(&projects, &report, None);
    let identified = migrate::identify(&projects, &plan, &report);
    let Some(hit) = identified.iter().find(|found| found.id == finding) else {
        eprintln!(
            "skylint: 当前诊断里没有 id `{finding}`（id 会随代码与规则集变化，\n  先跑 `migration job --json` 或 `migration verify --json` 拿现在的 id）"
        );
        return ExitCode::from(1);
    };

    ledger.waive(
        &hit.unit,
        migrate::Waiver {
            id: hit.id.clone(),
            rule: hit.rule.clone(),
            path: hit.path.clone(),
            reason,
        },
    );
    if let Err(err) = save_ledger(&path, &ledger) {
        eprintln!("skylint: {err}");
        return ExitCode::from(2);
    }
    eprintln!(
        "{} 豁免一条：{}  {}  {}",
        hit.unit, hit.id, hit.rule, hit.path
    );
    ExitCode::SUCCESS
}

fn print_waivers(ledger: &migrate::Ledger) {
    let total = ledger.waived_count();
    if total == 0 {
        println!("没有豁免");
        return;
    }
    println!("豁免 {total} 条（不参与排队与门禁）");
    for (unit, state) in &ledger.units {
        for waiver in &state.waived {
            println!("  {unit}");
            println!("    {}  {}  {}", waiver.rule, waiver.path, waiver.id);
            println!("    理由：{}", waiver.reason);
        }
    }
}

fn run_next(args: NextArgs) -> ExitCode {
    let (projects, report) = match analyse(&args.project.path, &args.ignored.ignore) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let report = apply_waivers(&projects, report, &waived_ids(&args.project.path));
    let baseline = baseline_ref(args.baseline.as_deref(), report.diagnostics.len());
    let plan = migrate::plan(&projects, &report, baseline.clone());
    let path = ledger_path(&args.project.path);
    let ledger = match load_ledger(&path) {
        Ok(ledger) => ledger,
        Err(err) => {
            eprintln!("skylint: {err}");
            return ExitCode::from(2);
        }
    };

    let next = migrate::next_unit(&plan, &ledger);

    if let (Some(unit), Some(out)) = (&next.unit, &args.job_out) {
        let Some(job) = build_job(&projects, &report, &plan, unit, baseline) else {
            eprintln!("skylint: 单元 `{}` 不属于任何视图", unit.id);
            return ExitCode::from(1);
        };
        if let Err(err) = write_out(out, &migrate::to_json(&job)) {
            eprintln!("skylint: {err}");
            return ExitCode::from(2);
        }
        eprintln!("wrote {}", out.display());
    }

    if args.project.json {
        println!("{}", migrate::to_json(&next));
    } else {
        print_next(&next);
    }
    ExitCode::SUCCESS
}

fn build_job(
    projects: &[Project],
    report: &Report,
    plan: &Plan,
    unit: &PlanUnit,
    baseline: Option<migrate::BaselineRef>,
) -> Option<migrate::Job> {
    let (project, rel) = migrate::find_view(projects, &unit.path)?;
    let diagnostics = migrate::diagnostics_for(plan, unit, report);
    Some(migrate::job(
        project,
        rel,
        plan,
        unit,
        &diagnostics,
        baseline,
    ))
}

fn ledger_path(root: &Path) -> PathBuf {
    root.join(".skylint/ledger.json")
}

/// 台账里的逐条豁免。读不到台账就当没有——它不是门禁输入，只是人的判断记录。
fn waived_ids(root: &Path) -> std::collections::BTreeSet<String> {
    load_ledger(&ledger_path(root))
        .map(|ledger| {
            ledger
                .waived_ids()
                .into_iter()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 把豁免从报告里摘掉：之后所有产物（plan / job / next）都当它不存在。
///
/// 必须按 `diagnostic_ids` 的同一工具算 id——豁免的粒度是稳定身份，不是行列。
fn apply_waivers(
    projects: &[Project],
    mut report: Report,
    waived: &std::collections::BTreeSet<String>,
) -> Report {
    if waived.is_empty() {
        return report;
    }
    let mut keep = migrate::diagnostic_ids(projects, &report)
        .into_iter()
        .map(|id| !waived.contains(&id));
    report.retain_diagnostics(|_| keep.next().unwrap_or(true));
    report
}

fn load_ledger(path: &Path) -> Result<migrate::Ledger, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => migrate::from_json(&text)
            .map_err(|err| format!("台账格式不对 {}: {err}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(migrate::Ledger::default()),
        Err(err) => Err(format!("读不到台账 {}: {err}", path.display())),
    }
}

fn save_ledger(path: &Path, ledger: &migrate::Ledger) -> Result<(), String> {
    write_out(path, &format!("{}\n", migrate::to_json(ledger)))
        .map_err(|err| format!("写不了台账 {}: {err}", path.display()))
}

fn print_ledger(plan: &Plan, ledger: &migrate::Ledger) {
    let progress = migrate::next_unit(plan, ledger).progress;
    println!(
        "需要迁移 {} 个：accepted {} / 待接受 {} / 进行中 {} / pending {} / blocked {} / skipped {}",
        progress.total,
        progress.accepted,
        progress.verified,
        progress.in_progress(),
        progress.pending,
        progress.blocked,
        progress.skipped
    );
    if progress.not_needed > 0 {
        println!("另有 {} 个单元无诊断，不需要迁移", progress.not_needed);
    }
    let waived = ledger.waived_count();
    if waived > 0 {
        println!("已豁免 {waived} 条诊断（不参与排队与门禁，`waive --list` 看理由）");
    }
    if progress.shared > 0 {
        println!(
            "共享资源上还有 {} 条诊断（`unit:shared`），不自动排队，需单独审批",
            progress.shared
        );
        if let Some(files) = plan.shared.files_summary() {
            println!("  文件：{files}");
        }
        println!(
            "  只含不属于任何单元的文件；被多个单元引用的文件（如 styles/common.wxss）按 `shared: true` 记在各单元作业单里，不在其中"
        );
    }
    for (index, batch) in plan.batches.iter().enumerate() {
        println!("\nbatch {index}");
        for id in batch {
            let Some(unit) = plan.units.iter().find(|unit| &unit.id == id) else {
                continue;
            };
            if unit.diagnostics.total == 0 || unit.kind == "shared" {
                continue;
            }
            let status = ledger.state(&unit.id);
            let mark = match status {
                migrate::Status::Accepted => "✓",
                migrate::Status::Verified => "~",
                migrate::Status::Migrated => "~",
                migrate::Status::Planned => "~",
                migrate::Status::Blocked => "✗",
                migrate::Status::Skipped => "-",
                migrate::Status::Pending => "·",
            };
            let state = ledger.units.get(&unit.id);
            let failures = state.map(|state| state.failures).unwrap_or(0);
            let tail = if failures > 0 {
                format!("  失败 {failures} 次")
            } else {
                String::new()
            };
            println!(
                "  {mark} {:<48} {:<9} {} 条{tail}",
                unit.path,
                status.as_str(),
                unit.diagnostics.total
            );
            if let Some(state) = state.filter(|state| !state.gates.is_empty()) {
                let summary: Vec<String> = state
                    .gates
                    .iter()
                    .map(|record| format!("{}={}", record.gate, record.result))
                    .collect();
                println!("    gates: {}", summary.join(" "));
            }
        }
    }
}

fn print_next(next: &migrate::Next) {
    match &next.unit {
        Some(unit) => {
            println!(
                "下一个：{}（batch {}，{} 条诊断）",
                unit.id, unit.batch, unit.diagnostics.total
            );
            println!("  {}", unit.path);
            if next.failures > 0 {
                println!("  已失败 {} 次", next.failures);
                if let Some(failure) = &next.last_failure {
                    println!(
                        "  上次：{}{}",
                        failure
                            .gate
                            .as_deref()
                            .map(|gate| format!("[{gate}] "))
                            .unwrap_or_default(),
                        failure.reason
                    );
                }
            }
        }
        None => println!("全部完成"),
    }
    let progress = &next.progress;
    println!(
        "进度：accepted {} / 待接受 {} / 进行中 {} / pending {} / blocked {} / skipped {}（共 {}）",
        progress.accepted,
        progress.verified,
        progress.in_progress(),
        progress.pending,
        progress.blocked,
        progress.skipped,
        progress.total
    );
    if progress.shared > 0 {
        println!(
            "共享资源另有 {} 条诊断（`unit:shared`），需单独审批",
            progress.shared
        );
    }
}

// ---------------------------------------------------------------- 共用

fn load(path: &Path) -> Result<Vec<Project>, ExitCode> {
    // 传文件时走单文件视图：不要求工程结构，但跨文件规则也没东西可比。
    let loaded = if path.is_file() {
        Project::single_file(path).map(|project| vec![project])
    } else {
        // 插件工程的宿主与插件是两套页面，各自一个视图。
        Project::load_views(path)
    };
    loaded.map_err(|err| {
        eprintln!("skylint: {err}");
        ExitCode::from(2)
    })
}

fn analyse(path: &Path, ignore: &[String]) -> Result<(Vec<Project>, Report), ExitCode> {
    let projects = load(path)?;
    let registry = Registry::builtin().for_target(Target::Skyline);
    let ignored: HashSet<String> = ignore.iter().cloned().collect();
    let views: Vec<&Project> = projects.iter().collect();
    let diagnostics = registry.run_views(&views, &ignored);
    let report = Report::from_views(&projects, diagnostics);
    Ok((projects, report))
}

fn baseline_ref(path: Option<&Path>, diagnostics: usize) -> Option<migrate::BaselineRef> {
    path.map(|path| migrate::BaselineRef {
        file: Some(path.display().to_string()),
        diagnostics,
    })
}

fn write_out(path: &Path, json: &str) -> std::io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, json)
}

/// 单元定位：`unit:` 前缀与 `.wxml` 后缀都可省，也接受路径尾部（`a/a`）。
/// 尾部匹配必须落在 `/` 边界上，否则 `a` 会命中 `pages/a/a`。
fn find_unit<'a>(plan: &'a Plan, needle: &str) -> Option<&'a PlanUnit> {
    let bare = needle.strip_prefix("unit:").unwrap_or(needle);
    let base = bare.strip_suffix(".wxml").unwrap_or(bare);
    let id = format!("unit:{base}");
    plan.units
        .iter()
        .find(|unit| unit.id == needle || unit.id == id)
        .or_else(|| {
            plan.units.iter().find(|unit| {
                let path = unit.path.strip_suffix(".wxml").unwrap_or(&unit.path);
                path == base || path.ends_with(&format!("/{base}"))
            })
        })
}

fn parse_position(spec: &str) -> Option<(u32, u32)> {
    let (line, column) = spec.split_once(':')?;
    Some((line.trim().parse().ok()?, column.trim().parse().ok()?))
}

// ---------------------------------------------------------------- 人读输出

fn print_plan(plan: &Plan) {
    println!(
        "{} 个单元，{} 个有诊断（共 {} 条）",
        plan.summary.units, plan.summary.with_diagnostics, plan.summary.diagnostics
    );
    if let Some(baseline) = &plan.baseline {
        println!(
            "基线：{}（{} 条）",
            baseline.file.as_deref().unwrap_or("-"),
            baseline.diagnostics
        );
    }
    for (index, batch) in plan.batches.iter().enumerate() {
        println!("\nbatch {index}（{} 个）", batch.len());
        for id in batch {
            let Some(unit) = plan.units.iter().find(|unit| &unit.id == id) else {
                continue;
            };
            let counts = &unit.diagnostics;
            let marker = if counts.total == 0 {
                String::new()
            } else {
                format!(
                    "  {} 条（e{} w{} i{}）",
                    counts.total, counts.error, counts.warning, counts.info
                )
            };
            println!(
                "  {:<52} {:<9} {:<8}{marker}",
                unit.path, unit.kind, unit.renderer
            );
        }
    }
}

fn print_job(job: &migrate::Job) {
    println!("{}", job.unit.id);
    println!(
        "  {}  {}  {}  {} 条诊断",
        job.unit.kind,
        job.unit.renderer,
        job.unit.path,
        job.findings.len()
    );
    for (index, finding) in job.findings.iter().enumerate() {
        println!(
            "\n  {}. [{}] {}  {}:{}:{}",
            index + 1,
            finding.severity,
            finding.rule,
            job.unit.path,
            finding.span.line,
            finding.span.column
        );
        println!("     {}", finding.message);
        if let Some(help) = &finding.help {
            println!("     → {help}");
        }
    }
}

fn print_facts(doc: &migrate::FactsDoc) {
    println!(
        "{}  {}  {}  {}",
        doc.unit.id, doc.unit.kind, doc.unit.renderer, doc.unit.reach
    );
    println!("  {} 个元素", doc.elements.len());
    for element in &doc.elements {
        println!(
            "  {:>5}:{:<4} {:<16} {}",
            element.span.line,
            element.span.column,
            element.tag,
            element.classes.join(".")
        );
    }
}

fn print_element(detail: &migrate::ElementDetail) {
    println!(
        "<{}> {}  @{}:{}",
        detail.tag,
        detail.classes.join("."),
        detail.span.line,
        detail.span.column
    );
    println!(
        "  display={:?} position={:?} out_of_flow={} definite_height={}",
        detail.layout.display,
        detail.layout.position,
        detail.layout.out_of_flow,
        detail.layout.definite_height
    );
    for (property, entries) in &detail.cascade {
        println!("  {property}:");
        for entry in entries {
            println!(
                "    {}  (spec {}{}{})  {}:{}",
                entry.value,
                entry.specificity,
                if entry.important { " !important" } else { "" },
                if entry.inline { " inline" } else { "" },
                entry.stylesheet.as_deref().unwrap_or("-"),
                entry
                    .line
                    .map(|line| line.to_string())
                    .unwrap_or_else(|| "-".to_string())
            );
        }
    }
    if !detail.ancestors.nodes.is_empty() {
        let chain: Vec<&str> = detail
            .ancestors
            .nodes
            .iter()
            .map(|node| node.tag.as_str())
            .collect();
        println!(
            "  ancestors: {}{}",
            chain.join(" < "),
            if detail.ancestors.open { " …" } else { "" }
        );
    }
    for handler in &detail.handlers {
        println!(
            "  {} → {}{}",
            handler.attribute,
            handler.name.as_deref().unwrap_or("<dynamic>"),
            handler
                .function
                .as_ref()
                .map(|function| format!("  {}:{}", function.script, function.line))
                .unwrap_or_default()
        );
    }
}

fn print_verify(report: &migrate::VerifyReport, unknown_rules: &[String]) {
    if report.version_mismatch {
        eprintln!("⚠ 基线与当前 skylint 版本不同：规则集可能变了，新增/修复的数量要人看一眼");
    }
    println!(
        "新增 {} 条（error+warning），新增 info {} 条，修复 {} 条，调档 {} 条（变严 {} / 变松 {}）",
        report.new,
        report.new_info,
        report.fixed,
        report.changed,
        report.changed_up,
        report.changed_down
    );
    if let Some(unit) = &report.unit {
        println!("只看：{unit}");
    }
    if report.waived > 0 {
        println!(
            "豁免 {} 条：不计入新增也不计入修复（`migration waive --list` 看理由）",
            report.waived
        );
    }
    for finding in &report.findings {
        let sign = match finding.kind {
            "new" => "+",
            "fixed" => "-",
            // `changed`：方向由当前 severity 与基线里的 previousSeverity 比较得出。
            _ => match finding.previous_severity {
                Some(previous) if finding.severity > previous => "↑",
                Some(_) => "↓",
                None => "~",
            },
        };
        println!(
            "  {sign} [{}] {}  {}:{}:{}",
            finding.severity, finding.rule, finding.path, finding.span.line, finding.span.column
        );
        if let Some(message) = &finding.message {
            println!("     {message}");
        }
    }
    if !unknown_rules.is_empty() {
        println!(
            "基线冻结时还没有 {} 条规则（{}），这些规则的命中可以用 baseline --augment 吸收",
            unknown_rules.len(),
            unknown_rules.join("、")
        );
    }
}

#[derive(Debug, Args)]
struct RuntimeArgs {
    /// 自动化端点：`cli auto --auto-port <port>` 或宿主提供的 `/automator`
    #[arg(long, value_name = "URL", default_value = "ws://127.0.0.1:9520")]
    endpoint: String,

    /// 页面清单：JSON 数组，元素是页面路径（`pages/a/b/c`）
    #[arg(long, value_name = "FILE")]
    pages: PathBuf,

    /// 路由参数：单个 JSON 文件，或装满 JSON 的目录
    #[arg(long, value_name = "PATH")]
    routes: Option<PathBuf>,

    /// dump 输出目录
    #[arg(long, value_name = "DIR", default_value = "dumps")]
    out: PathBuf,

    /// 每页等多久再抓树（毫秒）；页面首屏慢就调大
    #[arg(long, default_value_t = 9000)]
    wait: u64,

    /// 单次请求的超时（毫秒）
    #[arg(long, value_name = "MS", default_value_t = 30000)]
    timeout: u64,

    /// 工程根目录（取页面 wxss 与 app.json 的兼容开关）
    #[arg(long, value_name = "DIR")]
    project: PathBuf,

    /// 输出 JSON（机器可读）：报告抓取结局
    #[arg(long)]
    json: bool,
}

fn read_pages(path: &Path) -> Result<Vec<String>, String> {
    let source = std::fs::read_to_string(path)
        .map_err(|error| format!("读取页面清单 {} 失败：{error}", path.display()))?;
    let pages: Vec<String> = serde_json::from_str(&source)
        .map_err(|error| format!("{} 不是字符串数组：{error}", path.display()))?;
    if pages.is_empty() {
        return Err(format!("{} 是空的", path.display()));
    }
    Ok(pages)
}

fn read_routes(path: Option<&Path>) -> HashMap<String, serde_json::Value> {
    let mut routes = HashMap::new();
    let Some(path) = path else {
        return routes;
    };
    if path.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return routes;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        // 目录里的文件名即优先级（`a.json` 先于 `b.json`），与构建脚本口径一致。
        files.sort();
        for file in files {
            merge_routes(&mut routes, &file);
        }
    } else {
        merge_routes(&mut routes, path);
    }
    routes
}

fn merge_routes(routes: &mut HashMap<String, serde_json::Value>, path: &Path) {
    let Ok(source) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&source) else {
        return;
    };
    let Some(map) = value.as_object() else {
        return;
    };
    for (page, params) in map {
        routes.insert(page.clone(), params.clone());
    }
}

fn run_runtime(args: RuntimeArgs) -> ExitCode {
    let pages = match read_pages(&args.pages) {
        Ok(pages) => pages,
        Err(error) => {
            eprintln!("skylint: {error}");
            return ExitCode::from(2);
        }
    };
    let options = skylint::runtime::DumpOptions {
        endpoint: args.endpoint.clone(),
        pages,
        routes: read_routes(args.routes.as_deref()),
        out: args.out.clone(),
        wait: std::time::Duration::from_millis(args.wait),
        timeout: std::time::Duration::from_millis(args.timeout),
    };
    let summary = match skylint::runtime::dump::run(options) {
        Ok(summary) => summary,
        Err(error) => {
            eprintln!("skylint: {error}");
            return ExitCode::from(2);
        }
    };
    if args.json {
        match serde_json::to_string_pretty(&summary) {
            Ok(text) => println!("{text}"),
            Err(error) => {
                eprintln!("skylint: 序列化失败：{error}");
                return ExitCode::from(2);
            }
        }
    }
    let failed: Vec<&skylint::runtime::PageOutcome> = summary
        .outcomes
        .iter()
        .filter(|outcome| outcome.status != "ok")
        .collect();
    if !failed.is_empty() {
        eprintln!("skylint: {} 页没抓到树：", failed.len());
        for outcome in &failed {
            let reason = outcome.reason.as_deref().unwrap_or(outcome.status.as_str());
            eprintln!("  · {} — {reason}", outcome.page);
        }
    }
    if failed.len() == summary.outcomes.len() {
        eprintln!("skylint: 一页都没抓到：确认 --cdp 指向运行中的小程序，且页面能渲染");
        return ExitCode::from(2);
    }

    // 抓完顺手合成：之后直接 `skylint <out>/wxml` 就是一次普通检查。
    let built = match skylint::runtime::synth::build(&args.project, &args.out) {
        Ok(built) => built,
        Err(error) => {
            eprintln!("skylint: 合成工程失败：{error}");
            return ExitCode::from(2);
        }
    };
    if !built.skipped.is_empty() {
        eprintln!("skylint: {} 页没合成：", built.skipped.len());
        for (page, reason) in &built.skipped {
            eprintln!("  · {page} — {reason}");
        }
    }
    if built.pages.is_empty() {
        eprintln!("skylint: 没有可合成的页面");
        return ExitCode::from(2);
    }
    println!(
        "合成工程：{}（{} 页）→ 直接检查：skylint {}",
        built.dir.display(),
        built.pages.len(),
        built.dir.display()
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline_args(extra: &[&str]) -> BaselineArgs {
        let mut argv = vec!["skylint", "migration", "baseline", "."];
        argv.extend_from_slice(extra);
        match Cli::try_parse_from(argv).expect("参数应合法").command {
            Some(Command::Migration(MigrationCommand::Baseline(args))) => args,
            other => panic!("不是 baseline 命令：{other:?}"),
        }
    }

    /// `--augment` 必须显式给出；不给时仍走整份重算。
    #[test]
    fn baseline_augment_is_opt_in() {
        let plain = baseline_args(&["--out", "b.json"]);
        assert!(!plain.augment);
        assert_eq!(plain.out.as_deref(), Some(Path::new("b.json")));

        let augment = baseline_args(&["--out", "b.json", "--augment"]);
        assert!(augment.augment);
    }

    fn lint_args(extra: &[&str]) -> Cli {
        let mut argv = vec!["skylint", "."];
        argv.extend_from_slice(extra);
        Cli::try_parse_from(argv).expect("参数应合法")
    }

    #[test]
    fn scope_flags_parse() {
        let cli = lint_args(&[
            "--only",
            "skyline/box-sizing",
            "--only",
            "skyline/no-pseudo",
            "--min-severity",
            "error",
            "--unit",
            "pages/a/a",
            "--include",
            "**/components/**",
            "--exclude",
            "**/vendor/**",
            "--changed",
            "--since",
            "origin/main",
        ]);
        assert_eq!(cli.scope.only.len(), 2);
        assert_eq!(
            cli.scope.min_severity.map(Severity::from),
            Some(Severity::Error)
        );
        assert_eq!(cli.scope.unit, vec!["pages/a/a".to_string()]);
        assert!(cli.scope.changed);
        assert_eq!(cli.scope.since.as_deref(), Some("origin/main"));
        // 默认仍按 error 判失败，行为与旧版一致。
        assert!(cli.exit.fail_on.is_none());
    }

    #[test]
    fn unit_needle_ignores_prefix_and_suffix() {
        let mut plan = Plan {
            schema_version: 1,
            generator: migrate::Generator::default(),
            baseline: None,
            units: vec![unit("pages/a/a"), unit("components/card/card")],
            batches: Vec::new(),
            summary: migrate::PlanSummary {
                units: 2,
                with_diagnostics: 0,
                diagnostics: 0,
            },
            shared: migrate::SharedFiles::default(),
        };
        plan.rebuild();

        for needle in [
            "pages/a/a",
            "pages/a/a.wxml",
            "unit:pages/a/a",
            "unit:pages/a/a.wxml",
            "a/a",
        ] {
            let found = find_unit(&plan, needle).unwrap_or_else(|| panic!("{needle}"));
            assert_eq!(found.id, "unit:pages/a/a", "{needle}");
        }
        assert!(find_unit(&plan, "pages/b/b").is_none());
    }

    fn unit(wxml: &str) -> PlanUnit {
        PlanUnit {
            id: format!("unit:{wxml}"),
            path: format!("{wxml}.wxml"),
            fs_path: format!("{wxml}.wxml"),
            files: vec![format!("{wxml}.wxml")],
            kind: "page",
            renderer: "skyline",
            reach: "direct",
            batch: 0,
            usages: 1,
            diagnostics: migrate::DiagCounts::default(),
            rule_families: Vec::new(),
        }
    }
}
