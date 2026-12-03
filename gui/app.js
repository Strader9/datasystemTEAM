const $ = id => document.getElementById(id)
const motion = !matchMedia('(prefers-reduced-motion: reduce)').matches
const node = (tag, text, className) => {
  const element = document.createElement(tag)
  if (text !== undefined) element.textContent = text
  if (className) element.className = className
  return element
}

function result(data) {
  const host = $('table')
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
    card.append(metrics, track, node('pre', text))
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
  busy = true
  const status = $('status')
  const buttons = [...document.querySelectorAll('button')]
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
    if (data.auto) compare(data.auto, data.full)
    status.textContent = kind === 'demo' ? '示例完成 · 结果与计划已生成' : '执行完成'
    $(kind === 'compare' ? 'plans' : 'results').scrollIntoView({ block: 'nearest' })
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
