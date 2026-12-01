# skylint

Skyline 小程序迁移检查工具。适合 Webview 小程序使用 Agent 一轮迁移到 Skyline 渲染、或存量 Skyline 小程序反向适配 PC 端等不支持 Skyline 的环境到 Webview 渲染。

> [!NOTE]
> 本工具已完全重写。极大程度增加了规则条目数量；同时通过引入小程序源码工程图解析、glass-easel 模板编译器和 CSS Parser 提高了规则的准确性。
>
> 项目在快速迭代中。

## 构建

```bash
cargo build --release       
```

## 安装

```bash
# 使用 cargo
cargo install skylint

# 使用 mise
mise use -g github:wechat-miniprogram/skylint
mise use -g cargo:skylint
```

## 使用

```bash
# 默认检查当前目录
skylint

# 指定项目根
skylint ../my-miniapp

# 只检查一个文件
skylint page.wxml
skylint app.wxss

# 机器可读输出（CI / Agent 使用）
skylint --json

# 跳过某些规则（可重复）
skylint --ignore skyline/no-pseudo --ignore skyline/flex-direction

# 只跑某几条规则（写规则、回归时用）
skylint --only skyline/box-sizing
```

### 收窄范围

默认检查整个工程。以下开关都在**全量分析之后**过滤诊断，所以跨文件规则
（组件是否注册、样式继承、共享样式）仍然看到完整工程：

```bash
# 只看某个页面 / 组件（`unit:` 前缀与 `.wxml` 后缀都可省）
skylint --unit pages/detail/index
skylint --unit unit:pages/detail/index.wxml --unit components/card/card

# 只看路径匹配的诊断（glob：`*` 跨 `/`）
skylint --include '**/components/**' --exclude '**/vendor/**'

# 只看 git 里改过的文件所影响的单元（默认对比 HEAD，含未跟踪新文件）
skylint --changed
skylint --changed --since origin/main

# 只保留不低于某级别的诊断
skylint --min-severity error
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

### 抑制单行

注释紧贴在被抑制行的上一行：

```html
<!-- skylint-disable-next-line -->
<view>{{a}}<image/></view>

<!-- 只抑制指定规则 -->
<!-- skylint-disable-next-line skyline/no-pseudo -->
<view class="a b" />
```

WXSS 里用 `/* skylint-disable-next-line */` 同样有效。

退出码：`0` 没有问题，`1` 达到失败阈值（默认有 error），`2` 项目加载失败。
阈值可用 `--fail-on warning` 收紧、或用 `--max-warnings 20` 给 warning 留额度。

只想要检查结果、不要 CLI 依赖时，直接依赖库 `skylint`；分层与用法见
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## License

MIT
