import {request as localRequest} from './transport.js'
const $ = id => document.getElementById(id)
const limit = 32 * 1024 * 1024

export function setupFiles({show, clearDiscovery, drawTargets, hasTransaction}) {
  const picker = $('file-picker'), sheet = $('file-sheet'), state = $('file-state')
  let current, revision = 0, importing = false, imported

  function reset() {
    imported = null
    $('file-next').hidden = $('import-controls').hidden = true
    $('file-preview').replaceChildren()
  }
  async function request(action, params = {}) {
    const query = new URLSearchParams({action, ext:current.name.split('.').pop().toLowerCase(), ...params})
    const response = await localRequest('/file?' + query, {method:'POST', headers:{'Content-Type':'application/octet-stream'}, body:current})
    const data = await response.json()
    if (!response.ok) throw Error(data.error)
    return data
  }
  function sheetParam() {
    return $('sheet-field').hidden ? {} : {sheet: sheet.value}
  }
  function renderPreview(data) {
    const table = document.createElement('table')
    const header = table.createTHead().insertRow()
    for (const col of data.columns) {
      const cell = document.createElement('th')
      cell.textContent = col.name + ' · ' + col.kind.toUpperCase()
      header.append(cell)
    }
    const body = table.createTBody()
    for (const values of data.rows) {
      const row = body.insertRow()
      for (const value of values) row.insertCell().textContent = value
    }
    $('file-preview').replaceChildren(table)
  }
  let columns = []
  async function preview(ticket) {
    reset()
    state.textContent = '正在读取文件并推断列类型…'
    const data = await request('preview', sheetParam())
    if (ticket !== revision) return
    columns = data.columns
    renderPreview(data)
    $('import-controls').hidden = false
    state.textContent = current.name + ' · 共 ' + data.count + ' 行，预览 ' + data.rows.length + ' 行。'
  }
  async function choose(file) {
    if (!file || importing) return
    const ticket = ++revision
    current = file
    show('files')
    reset()
    $('sheet-field').hidden = true
    sheet.replaceChildren()
    try {
      if (file.size > limit) throw Error('浏览器单文件上限为 32 MiB，可在命令行导入更大的文件。')
      const ext = file.name.split('.').pop().toLowerCase()
      if (ext === 'sql') {
        const sql = new TextDecoder('utf-8',{fatal:true}).decode(await file.arrayBuffer())
        if (ticket !== revision) return
        $('sql').value = sql
        show('query')
        $('status').textContent = '已打开 ' + file.name + '。检查后点击「运行整份脚本」。需要整份回滚时，请使用 BEGIN 和 COMMIT。'
        state.textContent = '已在 SQL 编辑器打开 ' + file.name
        return
      }
      if (!['xls','xlsx','json','csv'].includes(ext)) throw Error('请选择 SQL、CSV、Excel 或 JSON 文件。')
      $('file-table').value = file.name.replace(/\.[^.]+$/, '')
      if (ext === 'xls' || ext === 'xlsx') {
        state.textContent = '正在读取工作表列表…'
        const names = await request('sheets')
        if (ticket !== revision) return
        if (!names.length) throw Error('工作簿没有工作表')
        for (const name of names) sheet.add(new Option(name,name))
        $('sheet-field').hidden = false
      }
      await preview(ticket)
    } catch (error) { if (ticket === revision) state.textContent = error.message }
  }
  picker.onchange = () => { choose(picker.files[0]); picker.value = '' }
  sheet.onchange = async () => {
    const ticket = ++revision
    try { await preview(ticket) } catch (error) { if (ticket === revision) state.textContent = error.message }
  }
  for (const type of ['dragover','drop']) {
    window.addEventListener(type, event => {
      if (!event.dataTransfer.types.includes('Files')) return
      event.preventDefault()
      if (type === 'drop') choose(event.dataTransfer.files[0])
    })
  }
  $('file-import').onclick = async () => {
    if (importing) return
    if (hasTransaction()) { state.textContent = '请先提交或回滚终端中的事务。'; return }
    const table = $('file-table').value.trim(), database = $('db').value
    if (!table) { state.textContent = '请输入新表名称。'; return }
    importing = true
    const controls = [picker,sheet,$('file-import'),$('file-table')]
    controls.forEach(el => el.disabled = true)
    state.textContent = '正在事务中导入…'
    try {
      const result = await request('import',{...sheetParam(),table,database})
      imported = {table,database,key:columns.find(col=>col.kind==='Int' && col.name.toLowerCase()==='id') ?? columns.find(col=>col.kind==='Int')}
      $('import-controls').hidden = true
      $('file-next').hidden = false
      $('file-discover').disabled = !imported.key
      state.textContent = '已导入 ' + result.count + ' 行到 ' + table + '。'
    } catch (error) { state.textContent = error.message }
    finally { importing = false; controls.forEach(el=>el.disabled=false) }
  }
  function connect() {
    $('db').value = imported.database
    clearDiscovery()
  }
  $('file-query').onclick = () => {
    connect()
    $('sql').value = 'SELECT * FROM "' + imported.table.replaceAll('"','""') + '" LIMIT 100;'
    show('query')
  }
  $('file-discover').onclick = () => {
    connect()
    $('discovery-table').value = imported.table
    $('discovery-key').value = imported.key.name
    $('discovery-ids').value = ''
    drawTargets()
    show('discover')
    $('discovery-ids').focus()
  }
}
