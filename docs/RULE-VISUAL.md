# 规则视觉用例

给每条「两端渲染有差异」的规则配一份最小 WXML/WXSS，同一份源码分别用 Skyline 与 WebView 渲染并截图，
用像素/几何证据证明规则主张成立。它不替代单测：单测证明「规则会报」，视觉用例证明「报的是真的」。

```
cargo test --lib                      # 规则单测（含每条用例必须真的触发本规则）
tools/visual/run.sh                   # 全批采集 + 判定 + 出报告
RESUME=1 tools/visual/run.sh          # 断点续跑（只补缺失/失败页）
open .tmp/visual/report.html          # 逐条对照截图与度量
```

## 用例写在哪儿

用例挨着规则源码放，与 `Rule::check` 同文件（`#[cfg(test)]` 之外，理由见「覆盖率门禁」）。

```rust
static VISUAL_CASES: &[VisualCase] = &[VisualCase {
    wxml: r#"<view class="wrap"><text id="target">甲</text></view>"#,
    wxss: ".wrap { padding: 20px; }\n",
    js: None,
    expect: VisualExpect::Differ,
    note: "一句话说明两端差在哪、差多大",
    target: "#target",
}];

impl Rule for X {
    fn visual_cases(&self) -> &'static [VisualCase] { VISUAL_CASES }
}
```

- `target` 非空：元素模式。取该选择器在两端 `boundingClientRect`，按各自截图尺度换到像素坐标，
  在两侧 bbox 的**交集**里算像素差（`rectPixelDiffPctOwn`）。
- `target` 为空串：整页模式，按整页像素差判定。组件内部节点从页面层查不到（选择器不跨组件边界），
  需要观察组件内部时用这个模式，并在 `note` 里写明证据强度弱于元素模式。
- `expect`：`Differ`（两端必须不同）或 `Same`（阴性对照，两端必须一致）。
### 计算样式比对（元素模式）

像素能证明「两端不一样」，但证明不了「差在哪个属性」。规则想直接主张属性值差时，实现
`visual_style_props`：

```rust
fn visual_style_props(&self) -> VisualStyleProps {
    &[("#target", &["box-sizing", "width", "height"])]
}
```

- 键是用例的 `target` 选择器，值是要在两端取 computed style 的属性名，写 CSS 的 kebab-case
  （`box-sizing`、`padding-left`；与 `SKYLINE_COMPUTED_PROPERTIES` 一致，注册表测试会挡 camelCase）。
- 采集器对这些用例在两端各调一次 `fields({ computedStyle })`，**按属性值判定**
  (`differ` = 至少一个不同，`same` = 全部相同)，像素结论降级为旁证（`pixelVerdict`）。
- 值比较带归一化：颜色按 rgba（alpha 归一到 0~1）、px 长度容差 0.5px（rpx 换算的亚像素差），
  其余按原值严格比对；报告里逐属性列出两端原值。
- 只对元素模式生效。整页模式没有节点身份，不做属性比对。

### 「Skyline 侧不该有这个属性」

属性本身不被 Skyline 实现（`text-transform` / `float` / `text-indent` / `outline-*` …）时，
没法比「值」，改成断言「有没有」：

```rust
fn visual_style_absent_props(&self) -> VisualStyleProps {
    &[("#target", &["text-transform", "float", "text-indent"])]
}
```

采集器要求 **Skyline 侧取不到值（空串）、WebView 侧有值**，两个条件都成立才算差异证据。
任一侧不满足直接记 `error` 并打出两端原值——这样三种情况都会立刻暴露而不是静默通过：

- 属性名拼错：两端都空；
- 属性其实已经实现：Skyline 侧有值；
- 属性写成开发者侧 camelCase：两端都空（`tests/registry.rs` 还要求全小写 kebab）。

`styleAbsent` 只对 `differ` 用例有意义（`same` 用例要求两端一致，与「Skyline 取不到」矛盾），
注册表测试会拦。
- **前提：差异必须发生在解析阶段**。Skyline 把不支持的值整条丢弃或改写时（`position: sticky` →
  `relative`、多层 `background-image` → `none`、属性选择器整条丢），computed 能看出；
  但**解析成功、在布局或绘制阶段才降级**的属性，computed 会原样回显声明值，两端相同。
  实测两例：`word-break: keep-all`（两端都报 `keep-all`，Skyline 按 `normal` 排版）、
  `filter: grayscale(1) invert(1)`（两端都报完整串，Skyline 只应用第一个函数）。
  这类规则不要声明属性，保留像素判定。

`Same` 用来证明框架
  不会把「一致」误判成「不同」，至少为每条机制保留一份。

### 哪些属性可以比

真实工程实测（美团工程 8 页 / 1554 个配对节点，同视口 375×667、两端都用 Electron 宿主）：
两侧 computed 里同名的属性有 58 个，其中只有约三分之一能直接按值比较。声明前先按下表排除，
否则用例会因为**引擎口径**而不是**代码差异**失败。

**一、同值不同串（要做归一化，或干脆不比）**

| 属性 | Skyline | WebView |
|---|---|---|
| 颜色 | `rgba(r, g, b, 255)`，alpha 0~255 | `rgb(r, g, b)` / `rgba(..., 0.5)`，0~1 |
| `border-*-radius` | `0px 0px` / `50% 50%` | `0px` / `50%` |
| `font-family` | 每个族带引号 | 只给必需的族加引号 |
| `background-image` | 无图时 `url("")` | `none` |
| `transform` | 保留 `translate(0px, 3px)` | 归一成 `matrix(1, 0, 0, 1, 0, 2.98828)` |
| `box-shadow` | 颜色在参数前、无展开长度 | 颜色在前、补齐第四位长度 |
| `z-index` | 大数走科学计数（`1e+09`） | `999999999` |
| `vertical-align` | 保留关键字 `baseline` | 给 used value，如 `1.99219px` |

采集器当前只归一化颜色 alpha 与 px 容差，上面其余各项按原值严格比对，因此这些属性不要声明成
`visual_style_props`，除非同时补归一化。

**二、默认值不同但语义等价（不能当差异）**

`justify-content` `flex-start` vs `normal`、`align-content` `auto` vs `normal`（flex 容器上等价）、
`min-width`/`min-height` `auto` vs `0px`、`max-width`/`max-height` `auto` vs `none`、
`letter-spacing` `0px` vs `normal`、`z-index` `0` vs `auto`。
`line-height` 在声明为无单位值时不只默认值不同：Skyline 回 `1.2`，WebView 回 used value
`16.7695px`——任何按 px 解析 `line-height` 的断言在 Skyline 侧会拿到非 px 值。

**三、读了也不可信**

- **`width` / `height` 只在块级/弹性盒上可比**。差异不是布局，是口径：Skyline 对 `display: inline`
  和 `display: none` 的元素报 `0px`，WebView 报 `auto`（或保留上一次布局值）——同一个工程实测
  35 个 inline 节点、7 个 none 节点全是这个模式。block / flex 盒子上两端完全可比（collections 页
  63 个配对节点的 `width` 差异全部落在 0.1px 内）。用例的目标元素要么是块级盒，要么先确认
  `display` 不是 inline / none。
- **两端必须是同一个页面状态**。真实页面的激活项、懒加载完成度每轮都可能不同（tabs 页两轮
  抓到的激活 tab 不是同一个），而配对是按「祖先链 + 同级序号」做的，状态一变就会把两个不同元素
  配在一起。本清单里 `flex-shrink`、`font-weight`、`border: 0.5px`、`display: none` 的假发现全部
  来自这一类错位。采集后先比节点总数，再用「标签 + 完整 class 串 + bbox 相近」过滤，最后仍要
  抽几个人工核对。
- **内置组件的宿主与内部节点不要断言属性**。两套内置组件用不同写法达成同一视觉效果：`button`
  在 Skyline 是 `display: flex; justify-content: center`、在 WebView 是块级 + `text-align: center`；
  `text` 是 `block` 对 `inline`。这些差异已由 `inline-run`、`text-box-property`、
  `image-block-layout` 覆盖，新规则不要重复报。
- **`font-family` 不可比**：部分页面的 WebView 侧连页面根都回落成系统默认（`"PingFang SC"`），
  Skyline 侧保留 `app.wxss` 的字体栈；而同一条 `page{}` 里的 `height: 100%` 在 WebView 侧是生效的，
  机制未查实，不能作为可比属性。
- **整宽容器的 `width` 会差一个滚动条**（Skyline 375、WebView 360），属宿主环境差异。

实测过的「看起来可疑、其实一致」的三项，别再重复排查：`flex-shrink`（8 组用例两端逐项相等，
包括 `flex: 1` / `flex: none` / `flex: 0 0 auto` 的 shorthand 解析）、`border: 0.5px solid`
（两端都是 `0.5px` / `solid`）、`font-weight`（源码 `css/css_properties/font_weight.cc` 把数值
四舍五入到百位、序列化 W100~W900，数值字重完全支持）。三者在工程页面上出现差异都是状态错位。


规则级夹具（不是用例级）：

```rust
fn visual_components(&self) -> &'static [VisualComponent] { ... }   // 挂到本规则每个用例页面
fn visual_files(&self) -> &'static [VisualFile] { ... }             // 写到页面目录，如 "probe.wxs"
fn visual_actions(&self) -> &'static [VisualAction] { ... }         // Tap / Swipe / Wait，截图前执行
fn visual_case_actions(&self, index: usize) -> &'static [VisualAction] { ... } // 单条用例的覆盖
```

它们都是默认空实现的 trait 方法，所以给 `VisualCase` 加字段不会逼着所有既有字面量一起改；
代价是同一规则的多条用例只能共享同一组组件与附属文件。动作默认整条规则共用一串，
确实需要不同注入点时（例如阴性对照的滑动打在容器上、阳性用例必须打在滚动内容上）
再覆盖 `visual_case_actions`。

需要真实输入的规则（WXS 里用事件处理器第二参数做同步查询、`scroll-view` 与祖先 `touchmove` 抢手势）
用 `visual_files` 写真实 `.wxs`（内联 `<wxs>` 不进编译产物）、用 `visual_actions` 注入 `Tap` / `Swipe`。

页面 json 与 app json 都不得写 `rendererOptions`——`defaultContentBox` / `defaultDisplayBlock`
保持缺省是 `box-sizing`、`flex-direction`、`default-layout-drift` 与三条 `fixed-*` 用例成立的
前提。确实要逐工程控制 app 级配置的规则（例如 `renderer-options`）改走证据用例。

## 判定口径

| 字段 | 含义 | 用途 |
|---|---|---|
| `rectPixelDiffPctOwn` | 两侧 bbox 交集区域的像素差（每侧先按自己的截图尺度裁剪） | **判定依据** |
| `rectPixelDiffPctUnion` | 两侧 bbox 并集区域的像素差 | 仅参考；邻居移进并集会稀释/污染 |
| `bboxEdgeDiffDevice` | 两侧 bbox 任一边差的设备像素 | **判定依据**（纯位移差异的唯一证据） |
| `scaleSky` / `scaleWv` | 截图宽 / (视口宽 × dpr)，正常为 1 | 任一轴偏差 > 0.01 直接判 `error`，不按错尺度裁剪 |
| `inkPctSky` / `inkPctWv` | 非背景像素（与纯白任一通道差 > 8）占比 | 判「该侧是不是真的没画东西」；< 0.01% 才算空白 |
| `weakEvidence` | 判为 `differ` 但像素差 < 1%，或两端都空白 | 人工复核入口 |

判定：`Differ` 成立当且仅当 `rectPixelDiffPctOwn ≥ 1%` **或** `bboxEdgeDiffDevice ≥ 4`；
`Same` 成立要求两者都在容差内。阈值不设成「像素差足够小」的原因是系统性色差：容差 1 个单位
就会把 2 个单位的偏色放大成整页 70% 的差异。

纯位移的差异在交集里接近 0%，只能靠 bbox 边差兜底——当前有 5 条用例完全依赖它：

```
box-sizing 0.00%(bbox 80)   box-sizing-2 0.00%(bbox 80)   value-degraded 0.20%(bbox 120)
calc-min-max 0.00%(bbox 160)   default-layout-drift 0.00%(bbox 40)
```

另有 3 条处于 1%–2% 的边缘（`text-hard-break-ellipsis` 1.88%、`text-decoration-target` 1.83%、
`text-overflow-ellipsis` 1.28%），报告会单列为 `nearThreshold`，复核时优先看这三条。

`error` 不等于 `fail`：截图尺度不对、bbox 取不到、`reLaunch` 超时、serve 掉线都记 `error`，
必须解决后重跑，不能当「规则不成立」。

## 采集链路

1. `cargo run --example rule_visual_cases -- --renderer {skyline|webview} --out <dir>`：
   按 registry 遍历，一个 case 一页写成小程序工程，页面/组件 json 各自写 `renderer`，
   并输出 `cases.json`。
2. `minidev sim build` 两份工程（构建期串行，避免争编译缓存）。
3. 起两个 `sim serve`（默认 9783/9784，只绑 127.0.0.1）：Skyline 侧由 serve 托管 Electron，
   Skyline 引擎只活在开发者工具整包里；WebView 侧显式传 `--browser`。
4. `probe.js` 逐页 `reLaunch` → 等 `WAIT_MS`（默认 8000）→ 执行 `actions`（每个动作后 300ms，
   全部结束再等 500ms）→ 取 bbox → 两侧各自截图 → 判定。
   每页开始前做一次 CDP 健康检查；任何一步失败只写该页 `error`，不中断整批。
5. `run.sh` 按 `CHUNK_SIZE`（默认 8）分块，块前检查 serve 健康、挂了就按记录的 pid 重启，
   块间把结果并回 `results.jsonl`；全部跑完再统一 `--report-only` 出报告。

`MINIDEV_BIN` 必须指向**已构建的二进制**（`target/debug/minidev`），不要指向「先编译再 exec」的包装脚本：
采集时每页都要 spawn 一次 `sim shot`，包装脚本会让每次调用都去抢编译锁，30 秒后子进程超时，
整批表现为随机的 `error` 与反复重试。先 `cargo build -p daemon --bin minidev`，再指向二进制。

serve 的端点分层（旧版本只有 `/cdp`）：`/automator` 是协议层、`/browser-cdp` 是浏览器层、
`/inspectee-cdp` 是框架层。健康检查与截图都走 `/browser-cdp`。

清理只 kill 自己记录的 pid，禁止 `pkill -f`（会连带杀掉别的实例与开发者工具）。
并发上限 3 个实例，每个实例不同 `--dist` + 不同 `--port`。

## 覆盖现状

两套用例合计：**76 个截图用例覆盖 51 条规则 + 32 个证据用例覆盖 13 条规则**（`scroll-view-family`、
`worklet-data-freeze` 两类都有），合计覆盖 62 条；注册表共 66 条，其余 4 条进白名单。

截图部分（已采 75 条，另 1 条编译失败默认跳过）：68 条 `Differ`（其中 63 条像素差 ≥1%、
5 条完全靠 bbox 边差）+ 7 条阴性对照；其中 1 条是对照里**故意失败**的
（`skyline/text-box-property` 的第二条：实测两端宽度必然不同，用它标注「这类阴性对照不成立」）。

证据部分（产物 / 构建日志 / 运行期取值）：`component-framework`、`navigation-style`、
`lazy-code-loading`、`worklet-compile-setting`、`worklet-directive`、`autoprefix-build`、
`scroll-view-family`、`config-ignored`、`scroll-context`、`worklet-api-scope`、`lib-version`、
`renderer-options`、`worklet-data-freeze`。

覆盖率门禁 `rules_have_cases` 已启用（不再 `#[ignore]`）：每条规则无论检查方向是
`Skyline`、`Webview` 还是 `Both`，都必须至少有一条截图用例或证据用例，否则测试失败。
目前只豁免 4 条，每条都带实测理由：

| 规则 | 为什么无可自动用例 |
|---|---|
| `route-type` | 差异只在跨页转场的过渡帧上，单页 `reLaunch` 表达不了 |
| `share-element-key` | 共享元素转场同样跨页，且转场结束态两端一致，只有中间帧不同 |
| `draggable-sheet-scroll-to` | sheet 几何不随 `scrollTo({size|pixels})` 变化，且传 `pixels` 会把 appservice 事件循环卡死 |
| `webview/tabbar-renderer` | 存在 custom tabBar 时 automator 的 `App.callFunction` / `evaluate` 都不返回，Runtime 与 Console 两条取证通道都采不到样；非法 renderer 又直接让首页路由抛错，截图也归因不到 |

`skyline/scroll-context` 的 `enhanced` / `refresher-*` 分支同样不可观测：模拟器不实现「未开
`enhanced` → 告警并返回 false」，两种配置的返回值、告警与滚动行为都没差异。这条规则因此**不**进
白名单——它靠 ref 那三条证据用例过门禁，`enhanced` 分支只有文档 / 源码级判定，规则源码里写明了
证据边界，不要给它补截图用例。

另有一条**用例存在但默认跳过**：`skyline/selector-subset` 的第三条用例（slug
`skyline-selector-subset-3`）在 WXSS 里写 `*`，编译器报 `unexpected token '*'` 并让
整个工程构建失败（不是规则不生效，是一份 WXSS 编不出来）。全批默认
`--skip skyline-selector-subset-3`；只跳过编译失败的那一页，同规则前两条属性选择器
用例照常采集。「生产构建是否同样拒绝」尚未确认，结论未定前不进报告。

## 读图复核

自动判定只能证明「两端不一样」，不能证明「是它声称的那种不一样」。合并前那批 70 对截图已逐张读过一遍；
合并后新产生 / 改名的 20 对（九组合并与 `transparent-background`、三条 `webview/*` 新用例）也逐对读过，
结论是 16 A / 4 B / 0 C / 0 D，四条 B 的（文案与画面错位）已按实测改写。
（按 slug 分五组，每组由独立审计写 `.tmp/visual/audit-L*.md`），对每一对判定：差异是否存在、位置与形态
是否就是规则主张。结果：**56 条可信、10 条描述与像素不符、3 条机制不成立、1 条差异不可判读**——
自动口径当时是「全绿」。

据此做了三类修正：

- **描述不准**：按实测改写。例如 `filter-limit` 不是「两端颜色不同」，而是两端都变灰、Skyline 只应用
  第一个滤镜函数；`calc-min-max` 不是「求值为 0」，而是整条 `width` 失效、回落 `auto`（反而更宽）；
  `page-scroll-api` 的 `<page-meta>` 用例三个数字全错（滚动被钳到 533、`#target` 在 67／333.5）。
- **机制不成立**：改用例或换证据形式。`renderer-options` 与 `worklet-data-freeze` 改成证据用例
  （前者截图批次做不到两臂——app.json 是规则级共享、页面 json 又被 schema 拒绝 `null`；
  后者原先两端都在 worklet 里抛 TypeError，`setData` 根本没执行）；`transition-animation-conflict`
  面板原本整片 `rgba(0,0,0,5)` 不可判读，改为冲突只落在 `transform`、背景保持不透明。
- **盒模型污染**：Skyline 默认 `border-box`、WebView 默认 `content-box`，5 条 fixture 同时写
  `width/height` + `padding`，差异里混进 +16/+20/+24px 的盒模型差（其中一条还因此改变了截断点）。
  统一改为 fixture 级显式 `box-sizing: content-box`。不能改用工程级 `defaultContentBox`——
  `box-sizing` 规则自己的两条用例正是靠这个默认值差异制造差异。

复核也留下了两处**已知偏弱**的证据，已在对应 note 里写明，不要当成强证据：

- `text-hard-break-ellipsis`：own 1.713% 刚过 1% 判定线，结论靠 44 设备 px 的 bbox 差；
  且两端都没画省略号，像素差只体现为「第三行只出现在 WebView」。
- `scroll-gesture-conflict` 的 Same：只是「内容溢出但同色、位移不可见」，不是机制级阴性对照——
  本模拟器里溢出 + `scroll-view` 的真阴性对照做不出来。

## 口径与局限

- **两端都强制 `componentFramework: "glass-easel"`。** WebView 侧当初这么做是为了绕开旧 exparser
  在模拟器上的断言崩溃，但这意味着**截图里的 WebView 不等于生产默认 WebView**。凡机制依赖组件框架
  的规则（例如未注册标签：glass-easel 下是未知行内元素，旧 exparser 下退化为无模板默认组件、子树
  不显示），这条用例只代表 glass-easel 分支，落地前需另找证据。
- **Skyline 截图是视口尺寸的窗口导出**（窗口逻辑尺寸 × dpr），当页高超过视口时被压的是**布局**
  （Skyline 页面根是定高 flex 列，子项被等比压缩），不是截图像素。两者要分清：布局压缩是真实差异，
  截图缩放才是度量错误（由 `scale*` 判 `error`）。scroll 类用例的数值因此只能同口径比较。
- **1% 阈值会漏掉真实但细小的差异**（下划线 1–2px、单个字形），这类用例要么放大元素、要么改元素模式，
  不要靠调低阈值通过——阈值一松，系统性色差就会变成假阳性。
- **报告里的 diff% 含系统性色差与整页位移，只作参考**。偏色方向已确认是 WebView 侧偏，
  不是 Skyline 侧；判读时以 bbox 与区域像素分布为主。
- **注入的手势不等于真机手势。** `Swipe` 由宿主按 touchstart/move/end 注入，Skyline 的原生滚动
  控件不消费这串序列（列表 `top` 不动、事件照常冒泡给祖先），而 WebView 的 `scroll-view` 会滚动并
  阻止冒泡。`scroll-gesture-conflict` 的 Differ 正是这个终态差，它证明的是「两端对同一串触摸的反应不同」，
  不等于真机上「原生滚动与 JS `touchmove` 并行」的手感；真机结论仍需单独验证。
- **证据用例证明的是「事实成立」，不等于「后果成立」。** 例如 `worklet-compile-setting` 只能证明
  `compileWorklet` 开关决定产物里有没有 `__workletHash`，不能证明动画在运行期真的生效；
  `autoprefix-build` 只能证明「该配置下构建会注入前缀」，而规则主张里的「dev 构建跳过」在本工具链
  上无法验证（`sim build` 没有 dev/prod 开关）。
- **模拟器自身的实现缺口会让「无差异」变成假结论。** 已确认三处：`disableScroll` 在本机 WebView 上
  根本不实现（app 级与页面级都一样能滚，因此 `config-ignored` 的证据只能证明「写不写都没差异」）；
  工程 `libVersion` 不参与选库（运行时恒为 vendor 版本）；给 `scroll-view` 一份有效 ref 后调
  `scrollTo` 会把 appservice 事件循环卡死。凡指望这些行为出差异的断言，都要先确认模拟器实现了它。
- 视觉用例证明的是「两端在这份最小源码上不同」，不证明「真实工程里一定出现」。规则在真实工程
  是否命中、命中后修法是否两端一致，仍按原有流程验证。

## 覆盖率门禁

`rules::tests::rules_have_cases`（已启用）要求每条规则（`Skyline` / `Webview` / `Both`）
至少有一条截图用例或证据用例，否则测试失败。无法自动证的规则必须写进白名单并附实测理由——
理由为空同样失败，不允许无理由豁免。

## 证据用例（构建 / 日志 / 运行期）

两端本来就没有视觉差异的规则（构建期校验、产物改写、运行期告警）不能靠截图证明。
它们用 `EvidenceCase`：一份完整最小工程 + 一次构建或一次页面加载 + 一组字面断言。

```text
cargo run --example rule_evidence_cases -- --out .tmp/evidence-run   # 只生成工程与清单
MINIDEV_BIN=<已构建二进制> MINIDEV_SDK=<sdk/minidev-automator> tools/evidence/run.sh
open .tmp/evidence-run/report.html
```

`MINIDEV_BIN` 同样必须指向已构建二进制，理由见上一节。serve 类用例每条一个独立工程、
一个独立 serve（默认端口 9791），串行执行；端口先确认空闲，清理只 kill 自己记录的 pid。

用例与规则源码同文件（`fn evidence_cases`），接口见 `src/rules/mod.rs`：

| `run` | 做什么 | 可配的 `expect` |
|---|---|---|
| `Build` | `sim build --project <case> --out <case>/dist` | `BuildOk` / `BuildFails` / `BuildLog` / `Artifact` |
| `Serve { page }` | 构建 → 起 serve → reLaunch 页面 | `Console` / `Runtime` |

判定口径：

- 所有 `must` / `must_not` 是字面子串，不是正则；文案改了断言必须跟着改，避免静默通过。
- `pass` = 全部断言成立；`fail` = 证据取到了但断言不成立（exit 码不对、文案不匹配、
  不该出现的日志出现了）；`error` = 证据取不到（构建没跑、dist 文件缺失、serve 连不上、
  console 通道不通、evaluate 抛错）。`error` 不是 `fail`，不能当结论。
- `Console` 在 reLaunch 后先注入一条 `__EVIDENCE_READY_*__` 握手日志：没收到它说明
  `App.logAdded` 通道不可用，直接 `error`——否则「日志为空」会被误判成「没有告警」。
- 每条规则至少一条阴性对照：构建类用「只补缺键即构建通过」，运行期类用「不写触发值
  即不出现该日志」。

当前覆盖：

- `skyline/lazy-code-loading`：缺 `lazyCodeLoading` 时构建 exit 1、stderr 含
  `lazyCodeLoading` 与 `requiredComponents`；补齐后 `BuildOk`。
- `skyline/scroll-view-family`：`type="default"` 的页面日志出现
  `Do not support the attribute default in scroll-view`；不写 `type` 的对照页不出现。
- `skyline/config-ignored`：app.json `window.disableScroll: true` 时
  `wx.pageScrollTo({scrollTop:200})` 仍把页面滚到 200；不写该键的对照页同样 200。
- `skyline/scroll-context`：不 `.ref()` 时同一调用打
  `scrollTo: fail invalid parameter ref` 且 `scrollTop` 保持 0；拿到 ref 的对照页不再打这行。
- `skyline/worklet-api-scope`：worklet 内 `wx.getStorageSync` 静默返回 `undefined`，
  JS 线程读同一 key 得到 `probe-value`（证据强度低于报错类：没有崩溃，只有返回值失效）。
- `skyline/lib-version`：`libVersion: "2.20.0"` 构建 exit 0；运行时 `SDKVersion` 与
  `3.3.0` 的对照工程同为 vendor `3.17.3`。

尚未迁移：`draggable-sheet-scroll-to` 与 `route-type`。前者在本机模拟器上取不到能归因的读数：
`scrollTo` 不影响页面侧几何、`pixels` 还会卡死 appservice；两条都在规则源码里写明了不可自动证的
结论。`skyline/scroll-context` 的 `enhanced` 分支同一原因没有用例（见上文豁免表后的说明）。
`route-type` 仍需要跨页转场。
