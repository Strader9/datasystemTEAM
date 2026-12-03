import http from 'node:http'
import { spawn } from 'node:child_process'
import { mkdtemp, readFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { createInterface } from 'node:readline'

const root = fileURLToPath(new URL('../', import.meta.url))
const exe = join(root, 'target/release/datasystem_team.exe')
const example = 'SELECT id FROM samples WHERE id IN (3, 5001, 9000);'
let directory = join(root, 'data')
let busy = false

function execute(sql, full = false, db = directory) {
  return new Promise((resolve, reject) => {
    const child = spawn(exe, [...(full ? ['--no-index'] : []), '--workbench', db], { windowsHide: true })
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
      resolve(lines[0] === 'RESULT_TABLE'
        ? { columns: lines[1].split('\t'), rows: lines.slice(2).map(line => line.split('\t')), total: count - 2 }
        : { text: lines.join('\n'), warning: stderr.trim() })
    })
    child.stdin.end(sql)
  })
}

const assets = {
  '/': ['index.html', 'text/html'],
  '/style.css': ['style.css', 'text/css'],
  '/app.js': ['app.js', 'text/javascript'],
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
    if (req.method !== 'POST' || !['/run','/compare','/demo'].includes(req.url)) return reply(404, { error: '地址不存在' })
    if (req.headers.origin !== 'http://' + host || !req.headers['content-type']?.startsWith('application/json')) {
      return reply(403, { error: '仅接受本地工作台请求' })
    }
    if (busy) return reply(409, { error: '另一条查询正在执行' })
    busy = true
    try {
      req.setEncoding('utf8')
      let raw = ''
      for await (const chunk of req) {
        raw += chunk
        if (raw.length > 1048576) throw new Error('SQL 输入超过 1 MiB')
      }
      const { sql, database } = JSON.parse(raw)
      const target = typeof database === 'string' && database.trim() ? database.trim() : directory
      if (req.url === '/demo') {
        const next = await mkdtemp(join(tmpdir(), 'datasystem-nexus-'))
        await execute('CREATE TABLE samples (id INT, amount INT);', false, next)
        const records = Array.from({ length: 10000 }, (_, i) => '(' + (i + 1) + ',' + ((i + 1) * 3) + ')')
        await execute('INSERT INTO samples VALUES ' + records.join(',') + ';', false, next)
        await execute('CREATE INDEX samples_id ON samples(id);', false, next)
        const result = await execute(example, false, next)
        const auto = await execute('EXPLAIN ANALYZE ' + example, false, next)
        const full = await execute('EXPLAIN ANALYZE ' + example, true, next)
        directory = next
        return reply(200, { sql: example, database: next, result, auto, full })
      }
      if (typeof sql !== 'string' || !sql.trim()) throw new Error('请输入一条 SQL')
      if (req.url === '/run') return reply(200, { result: await execute(sql, false, target), database: target })
      const explain = 'EXPLAIN ANALYZE ' + sql
      return reply(200, { auto: await execute(explain, false, target), full: await execute(explain, true, target), database: target })
    } finally { busy = false }
  } catch (error) { reply(400, { error: error.message }) }
})
server.listen(Number(process.env.DATASYSTEM_GUI_PORT || 0), '127.0.0.1', () => {
  const url = 'http://127.0.0.1:' + server.address().port
  console.log(url)
  if (!process.argv.includes('--no-open')) {
    spawn('rundll32.exe', ['url.dll,FileProtocolHandler', url], { windowsHide: true }).on('error', console.error)
  }
})
