# 计算样式对比使用指南

把同一个页面在 **Skyline** 和 **WebView** 下各渲染一次，逐节点比 `getComputedStyle`
的值：哪些属性不同、具体差在哪、涉及多少个节点。

它回答「算出来的值一不一样」，不回答「画出来一不一样」——像素比对是另一条通道
（`tools/visual`）。属性口径、三道可比性门槛与快照格式见
[COMPUTED-STYLE.md](./COMPUTED-STYLE.md)。

---

## 快速开始

假设两份工程已经准备好（见第一节），下文用 `cli` 指代
`/Applications/wechatwebdevtools.app/Contents/MacOS/cli`：

```bash
# 1. 两个工程各起一个自动化端点
cli auto --project ./myapp          --auto-port 9520 &
cli auto --project ./myapp-webview  --auto-port 9521 &

# 2. 各采一次（同一路由、同一视口）
skylint computed-style capture --endpoint ws://127.0.0.1:9520 --renderer skyline \
  --out ./snap/skyline --page /pages/index/index --viewport 375x667@2
skylint computed-style capture --endpoint ws://127.0.0.1:9521 --renderer webview \
  --out ./snap/webview --page /pages/index/index --viewport 375x667@2

# 3. 比
skylint computed-style compare ./snap/skyline ./snap/webview
```

## 一、准备两份工程

同一份代码，只有渲染器配置不同。两份工程的内容必须一致，否则差异来自代码而不是渲染器。

```bash
cp -R myapp myapp-webview
```

**Skyline 侧**（`myapp`）

- `app.json` → `"renderer": "skyline"`
- 页面 json 里如果写了 `"renderer"`，保持一致

**WebView 侧**（`myapp-webview`）

- `app.json` → `"renderer": "webview"`（或删掉这一项）
- **页面 json 里的 `"renderer": "skyline"` 要一起改掉**——页面级配置优先于 app 级，
  漏改会让这一页其实还是 Skyline 在渲染

配错不会悄悄采错，采集时会核对运行时实际渲染器：

```
skylint: 采集失败：/pages/index/index 实际用 skyline 渲染，但 --renderer 写的是 webview
```

前置条件：开发者工具已登录，且当前账号是这个小程序的开发者（`touristappid` 之类
不能用于自动化）。

## 二、启动自动化端点

```bash
/Applications/wechatwebdevtools.app/Contents/MacOS/cli auto \
  --project /path/to/myapp --auto-port 9520
```

- 每个工程一个端口，两条命令分别执行（如 9520 / 9521）
- 命令会占用终端；后台跑时把输出重定向到文件，报错才看得见
- 首次打开某个工程可用 `--trust-project` 免去人工确认

## 三、自检能力（可选）

```bash
skylint computed-style probe --endpoint ws://127.0.0.1:9520
```

```
Tool.getInfo                     ok
App.getCurrentPage               ok
App.callFunction                 ok
Page.getElements                 ok
Element.getStyles                ok
Element.getChildren              unimplemented
```

四个 `unimplemented`（`getChildren` / `getParent` / `getBoundingClientRect` /
`Page.getWXML`）是协议本身没实现，这套工具不需要它们。工具升级后跑一次就知道有没有
少方法。

## 四、采集

```bash
skylint computed-style capture --endpoint ws://127.0.0.1:9520 \
  --renderer skyline --out ./snap/skyline \
  --page /pages/index/index --page /pages/detail/index \
  --viewport 375x667@2
```

| 参数 | 说明 |
|---|---|
| `--endpoint` | 自动化端点，`ws://host:port` |
| `--renderer` | `skyline` / `webview`，会与运行时实际渲染器核对 |
| `--out` | 快照输出目录，每页一个 JSON（`pages_index_index.json`） |
| `--page` | 页面路由，可重复 |
| `--props` | 只抓关心的属性，逗号分隔，kebab-case；默认一套 61 条 |
| `--wait-ms` | 切页后等待，默认 2500ms |
| `--viewport` | 记录视口，写成 `宽x高@像素比` |

几点要注意：

- 每页 3–10 秒（切页 + 逐元素取样式），页数多时耐心等
- **两个工程用同一种模拟器机型**。`--viewport` 只做记录与告警，两侧不一致时报告会提示
  「px 值整体不可比」
- 页面依赖登录态或接口时，先确认两端渲染的是同一页——数据不同、节点数不同，比的就不是
  同一个东西
- 切页走 `wx.reLaunch`，页面栈会被重置；路由写全（带前导 `/`）

## 五、比较

```bash
skylint computed-style compare ./snap/skyline ./snap/webview
```

只读快照：不联网、不启动工具，可以直接进 CI。

```
/pages/index/index  skyline 40 / webview 40 节点，配对 40，可比 40
  注意：页面数据指纹不一致，两端可能不是同一个状态
  left                       24/40 不同
    ×10   skyline 20px  |  webview auto
  引擎默认值差异：box-sizing 38/40、position 37/40
  未参与比较：
    font-family 跳过 40 个（Skyline 按声明输出带引号的字体栈…）
共 218 处属性差异，其中 148 处是引擎默认值，70 处需要看代码。
```

报告分四块，别只看最后一行数字：

| 区块 | 读法 |
|---|---|
| 页头 | 两侧节点数、配对数、可比数；配对多而可比少说明排除得多 |
| 排除 | 未配对 / class 不一致 / 未渲染子树 / 脏子树，逐项计数 |
| 注意 | 数据指纹、基础库版本、视口不一致等可信度提示 |
| 差异 / 引擎默认值 / 未参与比较 | 三类分开列，不混在一起 |

`--top N` 控制每页列多少条属性（默认 12），`--json` 给机器读。

退出码：

| 码 | 含义 |
|---|---|
| 0 | 比完了（有差异也是 0） |
| 2 | 没比成：参数传反、没有可比节点、快照读不到 |

## 六、怎么判断一条差异

| 现象 | 处理 |
|---|---|
| 列在「引擎默认值」 | 两端初始值本来就不同（`position`、`box-sizing`、`display`…），不用管 |
| 颜色 `rgba(…,255)` vs `rgb(…)`、圆角双值、`transform` 写法 | 已归一；仍出现在报告里说明口径没覆盖到 |
| 内置组件节点上的 `justify-content` / `align-items` | 内置组件自身样式，不是用户代码问题 |
| `width` / `height` 差几个百分点 | 文本固有宽度受字体渲染影响 |
| `width` 差 15px | 滚动条占位 |
| 定位、偏移、可见性、层叠顺序 | 真差异，优先看 |

判断标准只有一条：**这条差异能不能落到用户可见的布局或视觉变化上**。落不上就是噪声。

## 七、常见问题

**「没有可比节点」**

- 两个目录传反了（工具会提示）
- 两次采集的页面状态不同，节点路径对不上
- 页面没渲染出内容（白屏、报错、跳转到别处）

**「页面数据指纹不一致」**

两次采集时页面数据不同（登录态、时间、随机内容）。差异照算，但可信度打折；要让结论
站得住，先让两端进入同一状态。

**采集中卡住**

某次调用没回包，默认 30 秒超时会报错。`--wait-ms` 太小则会抓到页面还没稳定的样式。

## 八、放进 CI

采集需要开发者工具，比较不需要：

```bash
# 本地或定时任务：采集
skylint computed-style capture --endpoint ws://127.0.0.1:9520 \
  --renderer skyline --out ./snap/skyline --page /pages/index/index
skylint computed-style capture --endpoint ws://127.0.0.1:9521 \
  --renderer webview --out ./snap/webview --page /pages/index/index

# CI：只比快照
skylint computed-style compare ./snap/skyline ./snap/webview --json
```

差异数是观测指标，不建议直接做「必须为 0」的门禁——两端实现本来就不同，差异是常态。
