// 把一次性的抓取转储（<name>-sky-<page>.json / <name>-wv-<page>.json）转成
// skylint 的快照格式，作为 `visual compare` 的离线输入。
//
// 用法：
//   node tools/visual/from-dump.js --dir <dump 目录> --prefixes mt7,mt3 --out <快照目录>
//
// 多个前缀按顺序优先：同名页面先用靠前的转储，缺哪一侧就整体回退到下一份。
// 转储里的 `sig` 形如 "index/pages/tabs/index.#0/view.nav#2"，每层是「标签.#序号」；
// `#N` 只是同名兄弟里的序号，单看会撞车（不同标签的 #1 一样），所以整段原样作为
// 快照 `path` 的一段。
const fs = require('fs')
const path = require('path')

const SCHEMA_VERSION = 1

const args = process.argv.slice(2)
const opt = (name, fallback) => {
  const i = args.indexOf(`--${name}`)
  return i === -1 ? fallback : args[i + 1]
}
const dir = opt('dir', '.tmp')
const prefixes = opt('prefixes', opt('prefix', 'mt7')).split(',')
const out = opt('out')

if (!out) {
  console.error('缺少 --out')
  process.exit(2)
}

// 与 src/computed_style/snapshot.rs 的 paths_from_depths 同一套规则。
const pathsFromDepths = nodes => {
  const levels = [] // 每层：{ path, children: Map<tag, count> }
  const rootChildren = new Map()
  return nodes.map(node => {
    const depth = node.depth - 1
    if (depth > levels.length) throw new Error(`节点 ${node.tag} 深度跳变：${depth}`)
    levels.length = depth
    const parent = levels[levels.length - 1]
    const counters = parent ? parent.children : rootChildren
    const index = counters.get(node.tag) || 0
    counters.set(node.tag, index + 1)
    const path = [...(parent ? parent.path : []), `${node.tag}#${index}`]
    levels.push({ path, children: new Map() })
    return path
  })
}

const files = fs.readdirSync(dir)
// slug → 选中的 (sky, wv) 文件，按 prefixes 顺序第一次凑齐为准。
const slugs = new Map()
for (const prefix of prefixes) {
  for (const f of files) {
    const m = f.match(new RegExp(`^${prefix}-sky-(.+)\\.json$`))
    if (!m || slugs.has(m[1])) continue
    const sky = `${prefix}-sky-${m[1]}.json`
    const wv = `${prefix}-wv-${m[1]}.json`
    if (files.includes(wv)) slugs.set(m[1], { sky, wv })
  }
}

let pages = 0
for (const [slug, chosen] of slugs) {
  fs.mkdirSync(path.join(out, 'sky'), { recursive: true })
  fs.mkdirSync(path.join(out, 'wv'), { recursive: true })
  for (const [side, file] of [['sky', chosen.sky], ['wv', chosen.wv]]) {
    const dump = JSON.parse(fs.readFileSync(path.join(dir, file), 'utf8'))
    const paths = pathsFromDepths(dump.nodes)
    const snapshot = {
      schemaVersion: SCHEMA_VERSION,
      renderer: side === 'sky' ? 'skyline' : 'webview',
      page: dump.page,
      route: dump.route,
      nodes: dump.nodes.map((n, i) => ({
        path: paths[i],
        tag: n.tag,
        class: n.cls || '',
        styles: n.styles,
      })),
    }
    fs.writeFileSync(path.join(out, side, `${slug}.json`), JSON.stringify(snapshot, null, 2))
  }
  pages++
}
console.log(`写出 ${pages} 页快照到 ${out}`)
