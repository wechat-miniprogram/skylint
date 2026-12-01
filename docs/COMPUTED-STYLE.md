# 跨渲染器计算样式对比

上手步骤见 [COMPUTED-STYLE-USAGE.md](./COMPUTED-STYLE-USAGE.md)。

同一个页面用 Skyline 和 WebView 各渲染一次，逐节点比计算样式。它不是规则：没有
「应该是什么」的预期，产出的是一份差异报告加一份对账，用来看两端到底哪里不一样。

名字刻意不叫 visual：仓库里 `tools/visual` 那套比的是**像素**（截图 diff），这里比的是
**计算样式**（`getComputedStyle` 的键值）。两者是并列能力。

能力切成两半：

| | 命令 | 需要什么 |
| --- | --- | --- |
| 采集 | `skylint computed-style capture` | 一个能说 JSON-RPC 的 ws 端点（开发者工具的自动化端口） |
| 比较 | `skylint computed-style compare` | 两份快照，**不碰工程、不联网** |

所以 CI 里跑比较不需要开发者工具、不需要登录、不需要真机：快照入库后，两端口径有
没有变化变成了一次纯文本比较。

## 采集

端点由调用方提供，skylint 不启动工具、不管端口分配、不管登录态：

```bash
# 端子 A：起工具，拿到自动化端口
cli auto --project ../app-skyline --auto-port 9520

# 端子 B：采集
skylint computed-style capture \
  --endpoint ws://127.0.0.1:9520 \
  --out .visual/sky \
  --renderer skyline \
  --page /pages/tabs/index --page /pages/mine/mine

# WebView 那一侧通常是另一个工程（页面 json 里 renderer 不同）
cli auto --project ../app-webview --auto-port 9521
skylint computed-style capture --endpoint ws://127.0.0.1:9521 --out .visual/wv --renderer webview --page /pages/tabs/index
```

`--props` 可以覆盖默认属性集；`--wait-ms` 是切页后的等待（默认 2500）；`--viewport
375x667@2` 会把视口记进快照，比较时视口不一致会给出警告。

`capture` 会核对 `--renderer`：用 `App.callFunction` 问运行时

```js
() => { const p = getCurrentPages(); return p.length ? p[p.length - 1].renderer : null }
```

页面实例上的 `renderer` 是 `onAppRoute` 写入的运行时事实（不需要为基础库加字段），
与参数不符就直接失败退 2、不写快照。宿主没实现 `App.callFunction` 时只提示「未经校验」。

**夹具别依赖 app 级与页面级 renderer 的冲突。** 踩过一次：`pages/index/index.json`
留着 `"renderer": "skyline"` 的页面级覆盖，`app.json` 又写了 `renderer: "webview"`，
结果一个宿主按页面级配置渲染成 skyline，另一个按 app 级渲染成 webview —— 同一份工程
两边跑的不是同一个渲染器。这类冲突不同宿主的取舍可能不同（实测），页面级 renderer
显式写成目标值即可，上面的 `--renderer` 核对会拦住贴错的标签。

工具版本会变，协议方法不是公开契约。`probe` 把用得到的方法各发一次，看这个版本还
支持哪些：

```bash
skylint computed-style probe --endpoint ws://127.0.0.1:9520
# Tool.getInfo                     ok
# Element.getStyles               ok
# Element.getChildren             unimplemented
```

## 比较

```bash
skylint computed-style compare <SKYLINE> <WEBVIEW>   # 目录或单个文件，按 page 配对
skylint computed-style compare sky wv --json         # 机器可读
skylint computed-style compare sky wv --top 20       # 每页列多少条有差异的属性
```

退出码：0 = 比出了结论（有差异也是 0，差异是常态）；2 = **没比出结论**（参数传反、
同一页两份快照、位置编码撞车、一个可比节点都没有）。后者必须失败，否则 CI 会把空
报告读成「两端一致」。

## 快照

```jsonc
{
  "schemaVersion": 1,
  "renderer": "skyline",
  "page": "/pages/index/index",
  "route": "/pages/index/index",
  "viewport": { "width": 375, "height": 667, "dpr": 2 },
  "engine": { "devtools": "2.06.2611262", "sdk": "3.18.0" },
  "state": { "dataHash": "fnv1a:9d3c…" },
  "nodes": [
    { "path": ["view#0", "view#1"], "tag": "view", "class": "page", "styles": { "display": "flex" } }
  ]
}
```

`path` 每层一段 `标签#同名兄弟序号`，段带标签是因为只按序号会在换层后撞车（不同标签
的 `#1` 落到同一个路径）。协议没有父子关系 API，采集侧靠「文档顺序 + 每节点深度」
重建：`Page.getElements("* * *")` 这类后代选择器能问出深度，深度加文档顺序足以还原
出唯一路径。

`viewport` / `engine` / `state` 不是比较对象，是「这两份数据能不能比」的证据：视口
不同则 px 值整体不可比，基础库版本不同则属性集合可能不同，数据指纹不同则两端不是
同一个状态。

## 三道门槛

被排除的节点必须计数并带原因，否则「差异变少」和「数据变少」看起来一样。

| 顺序 | 门槛 | 判据 | 处理 |
| --- | --- | --- | --- |
| 1 | 路径未配对 | 一侧有、另一侧没有 | 该路径排除 |
| 2 | class 不一致 | 同一路径的 class 串不同 | **整棵子树**排除 |
| 3 | 未渲染子树 | 自身或祖先 `display: none` | **整棵子树**排除 |

class 由框架按数据生成，两端数据相同则必然相同；不同说明两个实例的状态不一样
（选中项、展开项、组件内部状态），同一路径指向的不是同一个节点——所以不是「这个
节点不可比」，而是这棵子树都不可信。

## 属性口径

表在 `src/computed_style/policy.rs`，与 [RULE-VISUAL.md](RULE-VISUAL.md) 的实测结论一致。

- **归一**：颜色（alpha 0~255 ↔ 0~1）、长度的亚像素差（0.5px）、圆角双值（只对
  `*-radius` 生效，因为别处的 `100% 100%` 与 `100%` 语义不同）、无单位行高（按
  `font-size` 折算，1% 相对容差）、`z-index` 的科学计数法。
- **等价对**：命中任一对判等，写了真值仍然算差异——`justify-content: flex-start ↔
  normal`、`align-content: auto ↔ normal`、`max-width/height: auto ↔ none`、
  `letter-spacing: 0px ↔ normal`、`background-image: url("") ↔ none`、
  `top/left/right/bottom: 0px ↔ auto`（**只在 static/relative 上成立**，定位元素上
  两者位置完全不同）。
- **不比**：两端不是同一个量，或序列化差异尚未收敛——`font-family`（WebView 部分
  页面回落到系统默认）、`vertical-align` / `transform-origin`（WebView 给 used px）、
  `transform` / `box-shadow` / `text-shadow`（序列化顺序不同）、`filter`
  （Skyline 只应用第一个函数）。跳过连同原因进报告。

`min-width/height: auto ↔ 0px` **不算等价**：flex item 上 `auto` 是内容最小尺寸，
正是文本截断的分界线。它作为「引擎默认值」单独统计。

`width` / `height` 只在**已布局**的盒子上比：inline / none 的节点 Skyline 报 `0px`、
WebView 报 `auto` 或上次布局值，这类节点计入 `skipped` 而不是差异。

## 引擎默认值

有一类差异真实存在但每条都是常数项，会把用户代码的差异淹没：`position` 默认
`relative` vs `static`、`box-sizing` 默认 `border-box` vs `content-box`、`<text>`
算出 `block` vs `inline`、`min-*` 默认 `auto` vs `0px`。它们照常算差异，另记
`knownDefault` 计数，报告里单独一行列出，不占差异榜。

## 已知噪音

- **内置组件的 UA 样式**：两套内置组件实现同一效果的方式不同（Skyline 的 button
  用 flex + `justify-content: center` 居中，WebView 用 `text-align: center`），
  所以内置组件节点上的 `justify-content` / `align-items` 差异不是用户代码问题。
- **`width` / `height` 的真实差异**：文本节点的固有宽度受字体渲染影响，两端会差
  几个百分点；这类差异是真实的，需要在报告里人工判断是否值得处理。

## 从历史转储生成快照

`capture` 之前留下的抓取转储也能转成快照：

```bash
node tools/computed-style/from-dump.js --dir ./dumps --prefixes sky,wv --out ./snap
skylint computed-style compare ./snap/sky ./snap/wv
```
