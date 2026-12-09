# skylint

Skyline 小程序迁移检查工具：WebView 迁到 Skyline 会在哪坏，或者 Skyline 退回 WebView 会静默丢什么。

> [!NOTE]
> 规则基于小程序源码工程图、glass-easel 模板编译器与 CSS Parser 分析，不做正则匹配。项目在快速迭代中。

## 安装

```bash
cargo install skylint
mise use -g github:wechat-miniprogram/skylint
```

从源码构建：`cargo build --release`。

## 使用

```bash
skylint                    # 检查当前目录
skylint ../my-miniapp      # 指定工程根
skylint page.wxml          # 只检查一个文件
skylint --json             # 机器可读（CI / Agent）
skylint --ignore skyline/no-pseudo    # 跳过规则（可重复）
skylint --only skyline/box-sizing     # 只跑指定规则
```

默认按 Skyline 口径检查；反向适配用 `--target webview`。

### 收窄范围

以下开关都在全量分析之后过滤诊断，跨文件规则仍然看到完整工程：

```bash
skylint --unit pages/detail/index       # 只看某个页面 / 组件
skylint --include '**/components/**'    # 只看路径匹配的诊断
skylint --changed --since origin/main   # 只看改动影响的单元
skylint --min-severity error            # 只保留该级别及以上
```

依赖关系只看 `usingComponents`，不跑规则：

```bash
skylint graph              # 页面 → 组件 → 组件，模板 / 样式文件用 `⇢` 挂出来
skylint graph --reverse    # 反着看：某个组件 / 模板 / 样式被哪些页面、组件引用
skylint graph --json       # 节点、deps / used / templates / styles / consumers
```

app 级 `usingComponents` 挂在 `app.json` 节点上，不摊到每个页面：「页面能用哪些组件」
与「页面声明了哪些组件」是两件事。模板（`<import>` / `<include>`）与样式（`@import`）
是**文件级**引用，闭包已展开；反向落在这些节点上就是「改这个文件影响哪些页面」。

JSON 里 `deps` 是**声明**（`usingComponents` + `componentGenerics` 默认实现 +
`componentPlaceholder`），`used` 是 **wxml 里真的出现的**（标签与 `generic:*` 传的实现）；
两者差集就是「声明了但没渲染」，全局组件按页面实际写的标签归到页面。
`used` 恒在「本单元声明 ∪ app 级声明」之内：泛型值只认声明的标签名，
写成路径不算依赖（平台文法里它就是标签名）。

从代码中导出的全部规则见 [docs/RULES.md](docs/RULES.md)。

### 跨渲染器计算样式对比

同一个页面用 Skyline 和 WebView 各渲染一次，逐节点比计算样式。没有「应该是什么」的预期，
产出的是差异报告加对账；采集与比较是分开的，**比较只读快照，不碰工程也不联网**：

```bash
# 采集：端点由调用方提供（cli auto --project <dir> --auto-port <port>）
skylint computed-style capture --endpoint ws://127.0.0.1:9520 \
  --out ./snap/skyline --renderer skyline --page /pages/index/index

# 能力自检：这个版本的工具还支持哪些方法
skylint computed-style probe --endpoint ws://127.0.0.1:9520

# 比较：只读快照，按 page 配对
skylint computed-style compare ./snap/skyline ./snap/webview
skylint computed-style compare ./snap/skyline ./snap/webview --json   # 机器可读
```

`--renderer` 会与运行时实际渲染器核对（页面实例的 `renderer`），对不上直接失败，
避免把 skyline 的快照贴成 webview。差异是常态（两端实现本来就不同），有差异仍然退出 0；
「一个可比节点都没有」（参数传反、快照撞车、位置编码对不上）退出 2，避免空报告被读成
两端一致。拿差异做门禁要等 `verify`。

上手步骤（准备两份工程、起端点、采集、读报告、进 CI）见
[docs/COMPUTED-STYLE-USAGE.md](docs/COMPUTED-STYLE-USAGE.md)；快照格式、三道可比性
门槛与属性口径见 [docs/COMPUTED-STYLE.md](docs/COMPUTED-STYLE.md)。

### 运行期检查

静态检查读源码 WXML，读不到运行期才生成的结构（Taro 的页面 WXML 只有一行 `taro_tmpl`）。`runtime` 连上开发者工具的自动化端点，把每页真正要渲染的元素树抓下来，连同页面 wxss 合成一份普通工程，之后按常规检查：

```bash
skylint runtime --endpoint ws://127.0.0.1:9520 \
  --pages pages.json --routes mock/routes \
  --project ./my-miniapp --out dumps

skylint dumps/wxml
```

`--pages` 是页面路径数组；`--routes` 是 query 参数（单个 JSON 或目录）。`--out` 下 `*.json` 是每页的抓取证据，`report.json` 是每页结局，`wxml/` 是合成工程——dump 还在就能离线复跑。抓不到树的页会逐条列出，不静默跳过。

拿到的是渲染后的树（`wx:if` 已结算、循环已展开），适合看实际差异，不适合反推源码结构。

### 抑制

```html
<!-- skylint-disable-next-line -->
<!-- skylint-disable-next-line skyline/no-pseudo -->
```

WXSS 里用 `/* skylint-disable-next-line */`。

退出码：`0` 通过，`1` 达到失败阈值（默认有 error），`2` 加载失败；阈值可用 `--fail-on warning`、`--max-warnings N` 调整。

作为库使用见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## License

MIT
