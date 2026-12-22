import {request as localRequest, closeTerminal} from './transport.js'
import { setupFiles } from './files.js'
const $ = id => document.getElementById(id)
const motion = !matchMedia('(prefers-reduced-motion: reduce)').matches
const node = (tag, text, className) => {
  const element = document.createElement(tag)
  if (text !== undefined) element.textContent = text
  if (className) element.className = className
  return element
}

const views = { query: '查询工作台', files: '本地文件', results: '查询结果', plans: '执行计划', terminal: 'SQL 终端', discover: '条件发现' }
let lastPlans
function show(view) {
  if (!Object.prototype.hasOwnProperty.call(views, view)) return
  for (const name of Object.keys(views)) $(name).hidden = name !== view
  for (const item of document.querySelectorAll('nav [data-view]')) {
    if (item.dataset.view === view) item.setAttribute('aria-current', 'page')
    else item.removeAttribute('aria-current')
  }
  $('viewTitle').textContent = views[view]
  if (motion && $(view).animate) $(view).animate(
    [{ opacity: .35, transform: 'translateY(12px)' }, { opacity: 1, transform: 'translateY(0)' }],
    { duration: 280, easing: 'cubic-bezier(.22,1,.36,1)' }
  )
  if (view === 'plans' && lastPlans) compare(...lastPlans)
  if (view === 'terminal') {
    terminalLabel()
    $('terminal-input').focus()
  }
}
document.querySelectorAll('[data-view]').forEach(item => {
  item.onclick = () => show(item.dataset.view)
})

function result(data) {
  const host = $('table')
  $('navCount').textContent = data.columns ? data.total : ''
  $('rowcount').textContent = data.columns
    ? (data.total > data.rows.length ? '显示前 ' + data.rows.length + ' 行 / 共 ' + data.total + ' 行' : data.total + ' 行')
    : ''
  if (!data.columns) return host.replaceChildren(node('pre', [data.text, data.warning].filter(Boolean).join('\n'), 'empty enter'))
  const table = node('table', undefined, 'enter')
  const head = table.createTHead().insertRow()
  data.columns.forEach(text => head.append(node('th', text)))
  const body = table.createTBody()
  for (const row of data.rows) {
    const tr = body.insertRow()
    row.forEach(text => tr.append(node('td', text)))
  }
  host.replaceChildren(table)
}
function stats(text) {
  const counts = [0, 0, 0]
  for (const hit of text.matchAll(/data_pages=(\d+) index_pages=(\d+).*decoded_rows=(\d+)/g)) {
    counts.forEach((_, index) => counts[index] += Number(hit[index + 1]))
  }
  return counts
}
function compare(auto, full, sql, database) {
  const pair = node('div', undefined, 'pair enter')
  const plans = [auto.text, full.text]
  const totals = plans.map(stats)
  const max = Math.max(1, ...totals.map(([a, b]) => a + b))
  plans.forEach((text, index) => {
    const card = node('article', undefined, 'plan')
    card.append(node('h3', ['自动索引', '强制全表扫描'][index]))
    const metrics = node('div', undefined, 'metrics')
    totals[index].forEach((value, i) => {
      const label = ['数据页', '索引页', '解码行'][i]
      const item = node('span', label + ' ' + value.toLocaleString())
      metrics.append(item)
      if (motion) {
        const start = performance.now()
        const frame = now => {
          const progress = Math.min(1, (now - start) / 520)
          item.textContent = label + ' ' + Math.round(value * (1 - (1 - progress) ** 3)).toLocaleString()
          if (progress < 1) requestAnimationFrame(frame)
        }
        requestAnimationFrame(frame)
      }
    })
    const track = node('div', undefined, 'track')
    const fill = node('div', undefined, 'fill')
    track.append(fill)
    const details = node('details')
    details.open = true
    details.append(node('summary', '算子树'), node('pre', text))
    card.append(metrics, track, details)
    pair.append(card)
    const width = 100 * (totals[index][0] + totals[index][1]) / max + '%'
    if (motion) requestAnimationFrame(() => requestAnimationFrame(() => { fill.style.width = width }))
    else fill.style.width = width
  })
  const source = node('details', undefined, 'plan-source')
  source.append(node('summary', '查看生成此计划的查询'), node('pre', database + '\n' + sql))
  $('comparison').replaceChildren(source, pair)
}
let busy = false
async function submit(kind) {
  if (busy) return
  if ((kind === 'run' || kind === 'script' || kind === 'simulate') && terminalTransaction) {
    show('terminal')
    terminalLine('请在终端中提交或回滚当前事务，再从编辑器执行 SQL。')
    return
  }
  busy = true
  const status = $('status')
  const buttons = ['demo', 'run', 'script', 'simulate', 'compare'].map($)
  buttons.forEach(button => button.disabled = true)
  status.dataset.busy = 'true'
  status.dataset.error = 'false'
  status.textContent = { demo: '正在创建示例数据库并运行对照…', run: 'SQL 执行中…', script: '正在执行整份脚本…', simulate: '正在私有事务中模拟，结束后自动回滚…', compare: '正在运行两种扫描方案…' }[kind]
  const sql = $('sql').value
  const database = $('db').value
  try {
    const response = await localRequest('/' + kind, {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(kind === 'simulate' ? { previewSql: sql, database } : { sql, database }),
    })
    const data = await response.json()
    if (!response.ok) throw new Error(data.error)
    if (data.sql) $('sql').value = data.sql
    if (data.database && data.database !== $('db').value) {
      $('db').value = data.database
      clearDiscovery()
    }
    if (data.result) result(data.result)
    if (data.auto) lastPlans = [data.auto, data.full, data.sql ?? sql, data.database ?? database]
    status.textContent = kind === 'demo' ? '示例完成 · 结果与计划已生成' : kind === 'simulate' ? '模拟完成 · 已回滚，原表未修改' : '执行完成'
    show(kind === 'demo' && !$('discover').hidden ? 'discover' : kind === 'compare' ? 'plans' : 'results')
    if (kind === 'demo' && !$('discover').hidden) {
      $('discovery-table').value = 'shipments'
      $('discovery-key').value = 'id'
      $('discovery-ids').value = '103, 519, 2407'
      drawTargets()
      await discoverRule(false)
    }
  } catch (error) {
    status.dataset.error = 'true'
    status.textContent = error.message
  } finally {
    busy = false
    status.dataset.busy = 'false'
    buttons.forEach(button => button.disabled = false)
  }
}
for (const kind of ['demo', 'run', 'script', 'simulate', 'compare']) $(kind).onclick = () => submit(kind)
$('sql').onkeydown = event => {
  if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
    event.preventDefault()
    submit('run')
  }
}

let terminalSession = null
let terminalDatabase = ''
let terminalTransaction = false
let terminalBusy = false

function terminalLabel() {
  const directory = terminalSession ? terminalDatabase : $('db').value
  $('terminal-db').textContent = directory || '默认数据库目录 · data'
}
function terminalLine(text) {
  const output = $('terminal-output')
  output.append(document.createTextNode('\n' + text))
  while (output.childNodes.length > 80) output.firstChild.remove()
  output.scrollTop = output.scrollHeight
}
async function terminalRun(sql) {
  if (terminalBusy || !sql.trim()) return
  terminalBusy = true
  const reset = $('terminal-reset')
  const input = $('terminal-input')
  const go = $('terminal-form').querySelector('button')
  reset.disabled = go.disabled = true
  const database = terminalSession ? terminalDatabase : $('db').value
  terminalLine($('terminal-prompt').textContent + ' ' + sql)
  try {
    const response = await localRequest('/terminal', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ sql, database, session: terminalSession }),
    })
    const data = await response.json()
    if (response.status === 410) {
      terminalSession = null
      terminalTransaction = false
    }
    if (!response.ok) throw new Error(data.error)
    terminalSession = data.session || null
    terminalDatabase = terminalSession ? database : ''
    terminalTransaction = Boolean(data.transaction)
    if (data.output) terminalLine(data.output)
    if (data.truncated) terminalLine('输出已截断。')
  } catch (error) {
    terminalLine(error.message)
  } finally {
    $('terminal-prompt').textContent = terminalTransaction ? 'tx>' : 'db>'
    terminalLabel()
    terminalBusy = false
    go.disabled = false
    reset.disabled = !terminalSession
    if (!$('terminal').hidden) input.focus()
  }
}
$('terminal-form').onsubmit = event => {
  event.preventDefault()
  if (terminalBusy) return
  const input = $('terminal-input')
  const sql = input.value
  input.value = ''
  terminalRun(sql)
}
$('terminal-input').onkeydown = event => {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
    event.preventDefault()
    $('terminal-form').requestSubmit()
  }
}
$('terminal-reset').onclick = () => terminalRun('.quit')

window.addEventListener('pagehide', event => {
  if (event.persisted || !terminalSession) return
  const body = JSON.stringify({ session: terminalSession, sql: '.quit' })
  closeTerminal(body)
})

let discovery
let discoveryRequest = 0
const discoveryForm = $('discovery-form')
const report = $('discovery-report')
const recheck = $('discovery-check')
const openQuery = $('discovery-open')
function selection() {
  return {
    table: $('discovery-table').value.trim(),
    key: $('discovery-key').value.trim(),
    ids: $('discovery-ids').value.trim().split(/[\s,，]+/).filter(Boolean),
  }
}
function clearDiscovery() {
  discoveryRequest++
  discovery = null
  discoveryForm.querySelector('button').disabled = false
  recheck.disabled = openQuery.disabled = true
  report.textContent = '等待发现条件。'
}
discoveryForm.oninput = clearDiscovery
$('db').addEventListener('input', clearDiscovery)
async function discoverRule(check) {
  const request = ++discoveryRequest
  const database = $('db').value
  const target = selection()
  const payload = check ? { ...target, rule: discovery.rule } : target
  const button = discoveryForm.querySelector('button')
  button.disabled = recheck.disabled = openQuery.disabled = true
  report.textContent = check ? '正在检查最新数据…' : '正在比较候选条件…'
  try {
    const response = await localRequest('/discover', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ selection: payload, database }),
    })
    const data = await response.json()
    if (request !== discoveryRequest) return
    if (database !== $('db').value || JSON.stringify(target) !== JSON.stringify(selection())) return clearDiscovery()
    if (!response.ok) throw new Error(data.error)
    if (!check) discovery = data
    const { matched, extra, missing, extra_example, missing_example } = data.audit
    const metrics = node('div', undefined, 'audit-metrics')
    for (const [label, value] of [['命中目标', matched], ['多选行', extra], ['漏选目标', missing]]) {
      const cell = node('div')
      cell.append(node('strong', String(value)), node('span', label))
      metrics.append(cell)
    }
    const lines = []
    if (extra) lines.push('多选示例 ID：' + extra_example)
    if (missing) lines.push('漏选示例 ID：' + missing_example)
    if (!check && discovery.counterexample) {
      const rejected = discovery.counterexample
      lines.push('已排除 ' + rejected.rule + '，它还会选中 ID ' + rejected.audit.extra_example + '。')
    }
    report.replaceChildren(node('code', discovery.rule), metrics, node('p', lines.join('\n')))
  } catch (error) {
    if (request !== discoveryRequest) return
    if (!check) discovery = null
    report.textContent = error.message
  } finally {
    if (request === discoveryRequest) {
      button.disabled = false
      recheck.disabled = openQuery.disabled = !discovery
    }
  }
}
discoveryForm.onsubmit = event => {
  event.preventDefault()
  discoverRule(false)
}
recheck.onclick = () => discoverRule(true)
openQuery.onclick = () => {
  $('sql').value = discovery.sql
  show('query')
}

function drawTargets() {
  const ids = selection().ids.filter(id => /^-?\d{1,19}$/.test(id)).slice(0, 256).map(BigInt)
  const sorted = [...new Set(ids)].sort((a, b) => a < b ? -1 : a > b ? 1 : 0)
  const min = sorted[0], max = sorted[sorted.length-1]
  $('target-count').textContent = sorted.length + ' 个目标'
  $('target-min').textContent = min?.toString() ?? '—'
  $('target-max').textContent = max?.toString() ?? '—'
  const marks = sorted.map(id => {
    const marker = node('i')
    marker.style.left = (min === max ? 50 : Number((id - min) * 10000n / (max - min)) / 100) + '%'
    marker.title = id.toString()
    return marker
  })
  $('target-plot').replaceChildren(...marks)
}
$('discovery-ids').addEventListener('input', drawTargets)
drawTargets()
setupFiles({ show, clearDiscovery, drawTargets, hasTransaction: () => terminalTransaction })
