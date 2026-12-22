import {enginePath,browserCommand} from './platform.mjs'
import {access,constants} from 'node:fs/promises'
import { terminal } from './terminal.mjs'
import http from 'node:http'
import { spawn } from 'node:child_process'
import { mkdtemp, open, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { createInterface } from 'node:readline'

const root = fileURLToPath(new URL('../', import.meta.url))
const exe=enginePath(root)
try {await access(exe,constants.X_OK)}
catch {throw Error('无法执行 '+exe+'，请构建 release 版本或设置 DATASYSTEM_ENGINE。')}
const example = 'SELECT id FROM samples WHERE id IN (3, 5001, 9000);'
const directory = process.env.DATASYSTEM_DATA ? resolve(process.env.DATASYSTEM_DATA) : join(root, 'data')

function execute(sql, compare = false, db = directory, mode = '--workbench-json') {
  return runEngine(sql, [mode, ...(compare ? ['--compare'] : []), db], mode === '--workbench-json')
}

function runEngine(input, args, tableOutput = false) {
  return new Promise((resolve, reject) => {
    const child = spawn(exe, args, { windowsHide: true })
    const lines = []
    let count = 0
    let stderr = ''
    const timer = setTimeout(() => child.kill(), 120000)
    createInterface({ input: child.stdout }).on('line', line => {
      count++
      if (lines.length < 502) lines.push(line)
    })
    child.stderr.setEncoding('utf8').on('data', chunk => { stderr = (stderr + chunk).slice(-8000) })
    child.on('error', error => { clearTimeout(timer); reject(error) })
    child.stdin.on('error', () => {})
    child.on('close', code => {
      clearTimeout(timer)
      if (code !== 0) return reject(new Error(stderr.trim() || '执行中断或超时'))
      try {
        resolve(tableOutput && lines[0] === 'RESULT_JSON'
          ? { columns: JSON.parse(lines[1]), rows: lines.slice(2).map(line => JSON.parse(line)), total: count - 2 }
          : { text: lines.join('\n'), warning: [stderr.trim(), count > lines.length ? '输出已截断' : ''].filter(Boolean).join('\n') })
      } catch (error) { reject(error) }
    })
    child.stdin.end(input)
  })
}

async function comparePlans(sql, db) {
  const { text } = await execute(sql, true, db)
  const [auto, full] = text.split('\nPLAN_SEPARATOR\n')
  if (full === undefined) throw new Error('执行计划输出不完整')
  return { auto: { text: auto }, full: { text: full } }
}

const assets = {
  '/': ['index.html', 'text/html'],
  '/style.css': ['style.css', 'text/css'],
  '/app.js': ['app.js', 'text/javascript'],
  '/transport.js': ['transport.js', 'text/javascript'],
  '/files.js': ['files.js', 'text/javascript'],
}

const uploadLimit = 32 * 1024 * 1024
async function uploadedFile(req, params) {
  const ext = params.get('ext')
  const action = params.get('action')
  if (!['csv','json','xls','xlsx'].includes(ext) || !['preview','import','sheets'].includes(action)) throw new Error('文件格式或操作无效')
  const temp = await mkdtemp(join(tmpdir(), 'datasystem-import-'))
  try {
    const path = join(temp, 'input.' + ext)
    const file = await open(path, 'wx')
    try {
      let size = 0
      for await (const chunk of req) {
        size += chunk.length
        if (size > uploadLimit) throw Object.assign(new Error('文件超过 32 MiB'), {status:413})
        await file.writeFile(chunk)
      }
    } finally { await file.close() }
    const db = resolve(params.get('database')?.trim() || directory)
    const args = action === 'import' ? ['--import-file', db, params.get('table') || '', path]
      : [action === 'preview' ? '--preview-file' : '--file-sheets', path]
    if (params.has('sheet')) args.push(params.get('sheet'))
    const { text } = await runEngine('', args)
    return JSON.parse(text)
  } finally { await rm(temp, {recursive:true, force:true}) }
}

const server = http.createServer(async (req, res) => {
  const host = '127.0.0.1:' + server.address().port
  const reply = (status, data, type = 'application/json; charset=utf-8') => {
    res.writeHead(status, { 'Content-Type': type, 'X-Content-Type-Options': 'nosniff' })
    res.end(type.startsWith('application/json') ? JSON.stringify(data) : data)
  }
  if (req.headers.host !== host) return reply(403, { error: '无效的本地地址' })
  try {
    if (req.method === 'GET' && assets[req.url]) {
      const [name, type] = assets[req.url]
      return reply(200, await readFile(new URL(name, import.meta.url)), type + '; charset=utf-8')
    }
    const url = new URL(req.url, 'http://' + host)
    if (req.method === 'POST' && url.pathname === '/file') {
      if (req.headers.origin !== 'http://' + host || req.headers['content-type'] !== 'application/octet-stream') return reply(403, {error:'仅接受本地工作台请求'})
      return reply(200, await uploadedFile(req, url.searchParams))
    }
    if (req.method !== 'POST' || !['/run','/script','/simulate','/compare','/demo','/terminal','/discover'].includes(req.url)) return reply(404, { error: '地址不存在' })
    if (req.headers.origin !== 'http://' + host || !req.headers['content-type']?.startsWith('application/json')) {
      return reply(403, { error: '仅接受本地工作台请求' })
    }
    req.setEncoding('utf8')
    let raw = ''
    let bytes = 0
    for await (const chunk of req) {
      bytes += Buffer.byteLength(chunk)
      if (bytes > (['/script','/simulate'].includes(req.url) ? uploadLimit * 2 + 1024 : 1048576)) return reply(413, { error: '请求内容过大' })
      raw += chunk
    }
    const { sql, previewSql, database, session, selection } = JSON.parse(raw)
    const target = typeof database === 'string' && database.trim() ? database.trim() : directory
    if (req.url === '/simulate') {
      if (typeof previewSql !== 'string' || !previewSql.trim()) throw new Error('请输入模拟脚本')
      const result = await runEngine(previewSql, ['--simulate', resolve(target)])
      return reply(200, {result, database:target})
    }
    if (req.url === '/discover') {
      const result = await execute(JSON.stringify(selection ?? null), false, target, '--discover')
      return reply(200, JSON.parse(result.text))
    }
    if (req.url === '/demo') {
      const next = await mkdtemp(join(tmpdir(), 'datasystem-nexus-'))
      await execute('CREATE TABLE samples (id INT, amount INT);', false, next)
      const records = Array.from({ length: 10000 }, (_, i) => '(' + (i + 1) + ',' + ((i + 1) * 3) + ')')
      await execute('INSERT INTO samples VALUES ' + records.join(',') + ';', false, next)
      await execute('CREATE INDEX samples_id ON samples(id);', false, next)
      await execute("CREATE TABLE shipments (id INT, zone INT, batch TEXT);", false, next)
      await execute("INSERT INTO shipments VALUES (103,2,'Q7'),(404,2,'A1'),(519,2,'Q7'),(812,1,'A1'),(2407,2,'Q7');", false, next)
      const result = await execute(example, false, next)
      const { auto, full } = await comparePlans(example, next)
      return reply(200, { sql: example, database: next, result, auto, full })
    }
    if (typeof sql !== 'string' || !sql.trim()) throw new Error('请输入一条 SQL')
    if (req.url === '/script') return reply(200, {result:await runEngine(sql, [resolve(target)]), database:target})
    if (req.url === '/terminal') return reply(200, await terminal(exe, target, session, sql))
    if (req.url === '/run') return reply(200, { result: await execute(sql, false, target), database: target })
    return reply(200, { ...await comparePlans(sql, target), database: target })
  } catch (error) { reply(error.code === 'SESSION_CLOSED' ? 410 : error.status || 400, { error: error.message }) }
})
server.listen(Number(process.env.DATASYSTEM_GUI_PORT || 0), '127.0.0.1', () => {
  const url = 'http://127.0.0.1:' + server.address().port
  console.log(url)
  if (!process.argv.includes('--no-open')) {
    const [command,...args]=browserCommand(url)
    if(command) spawn(command,args,{windowsHide:true,stdio:'ignore'}).on('error',()=>console.warn('请在浏览器中打开 '+url))
  }
})
