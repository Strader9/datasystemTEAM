const $ = id => document.getElementById(id)
const motion = !matchMedia('(prefers-reduced-motion: reduce)').matches
const node = (tag, text, className) => {
  const element = document.createElement(tag)
  if (text !== undefined) element.textContent = text
  if (className) element.className = className
  return element
}

const views = { query: '查询工作台', results: '查询结果', plans: '执行计划', terminal: 'SQL 终端' }
let lastPlans
function show(view) {
  if (!Object.hasOwn(views, view)) return
  for (const name of Object.keys(views)) $(name).hidden = name !== view
  for (const item of document.querySelectorAll('nav [data-view]')) {
    if (item.dataset.view === view) item.setAttribute('aria-current', 'page')
    else item.removeAttribute('aria-current')
  }
  $('viewTitle').textContent = views[view]
  if (motion) $(view).animate(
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
function compare(auto, full) {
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
  $('comparison').replaceChildren(pair)
}
let busy = false
async function submit(kind) {
  if (busy) return
  if (kind === 'run' && terminalTransaction) {
    show('terminal')
    terminalLine('请在终端中提交或回滚当前事务，再从编辑器执行 SQL。')
    return
  }
  busy = true
  const status = $('status')
  const buttons = ['demo', 'run', 'compare'].map($)
  buttons.forEach(button => button.disabled = true)
  status.dataset.busy = 'true'
  status.dataset.error = 'false'
  status.textContent = { demo: '正在创建示例数据库并运行对照…', run: 'SQL 执行中…', compare: '正在运行两种扫描方案…' }[kind]
  try {
    const response = await fetch('/' + kind, {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ sql: $('sql').value, database: $('db').value }),
    })
    const data = await response.json()
    if (!response.ok) throw new Error(data.error)
    if (data.sql) $('sql').value = data.sql
    if (data.database) $('db').value = data.database
    if (data.result) result(data.result)
    if (data.auto) lastPlans = [data.auto, data.full]
    status.textContent = kind === 'demo' ? '示例完成 · 结果与计划已生成' : '执行完成'
    show(kind === 'compare' ? 'plans' : 'results')
  } catch (error) {
    status.dataset.error = 'true'
    status.textContent = error.message
  } finally {
    busy = false
    status.dataset.busy = 'false'
    buttons.forEach(button => button.disabled = false)
  }
}
for (const kind of ['demo', 'run', 'compare']) $(kind).onclick = () => submit(kind)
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
    const response = await fetch('/terminal', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ sql, database, session: terminalSession }),
    })
    const data = await response.json()
    if (!response.ok) throw new Error(data.error)
    terminalSession = data.session || null
    terminalDatabase = terminalSession ? database : ''
    terminalTransaction = Boolean(data.transaction)
    if (data.output) terminalLine(data.output)
    if (data.truncated) terminalLine('输出已截断。')
  } catch (error) {
    terminalLine(error.message)
    if (error.message.includes('会话')) {
      terminalSession = null
      terminalTransaction = false
    }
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
