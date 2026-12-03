import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { createInterface } from 'node:readline'

const sessions = new Map()
const idle = 5 * 60_000

async function close(id) {
  const state = sessions.get(id)
  if (!state) return
  sessions.delete(id)
  state.child.stdin.end()
  await state.closed
}

setInterval(() => {
  for (const [id, state] of sessions) {
    if (!state.pending && Date.now() - state.touched > idle) close(id)
  }
}, 30_000).unref()

function start(exe, database) {
  if (sessions.size >= 16) throw new Error('终端会话已满，请关闭闲置会话')
  const id = randomUUID()
  const child = spawn(exe, ['--gui-shell', database], { windowsHide: true })
  const closed = new Promise(resolve => child.once('close', resolve))
  const state = { child, closed, database, touched: Date.now(), pending: null, error: '' }
  sessions.set(id, state)
  function failed(error) {
    if (state.pending) {
      clearTimeout(state.pending.timer)
      state.pending.reject(Object.assign(new Error(error.message), { code: 'SESSION_CLOSED' }))
      state.pending = null
    }
    sessions.delete(id)
  }
  child.stderr.setEncoding('utf8').on('data', chunk => { state.error = (state.error + chunk).slice(-4000) })
  child.on('error', failed)
  child.stdin.on('error', failed)
  child.on('close', () => failed(new Error(state.error.trim() || '终端已关闭，请重新连接')))
  createInterface({ input: child.stdout }).on('line', line => {
    const wait = state.pending
    if (!wait) return
    if (line === wait.token + ' tx' || line === wait.token + ' db') {
      clearTimeout(wait.timer)
      state.pending = null
      state.touched = Date.now()
      wait.resolve({ session: id, transaction: line.endsWith(' tx'), output: wait.output.join('\n'), truncated: wait.truncated })
    } else if (wait.characters + line.length < 160_000 && !wait.truncated) {
      wait.output.push(line)
      wait.characters += line.length + 1
    } else {
      wait.truncated = true
    }
  })
  return id
}

export async function terminal(exe, database, session, sql) {
  if (sql.trim() === '.quit' || sql.trim() === '.exit') {
    await close(session)
    return { closed: true, output: '会话已关闭，未提交的事务已回滚。' }
  }
  if (session && !sessions.has(session)) {
    throw Object.assign(new Error('终端会话已失效，请重新连接'), { code: 'SESSION_CLOSED' })
  }
  const id = session || start(exe, database)
  const state = sessions.get(id)
  if (state.database !== database) throw new Error('数据库目录已变更，请先关闭旧终端会话')
  if (state.pending) throw new Error('上一条终端命令仍在执行')
  return new Promise((resolve, reject) => {
    const token = randomUUID()
    const timer = setTimeout(() => {
      sessions.delete(id)
      state.child.kill()
      reject(Object.assign(new Error('终端命令超时，会话已关闭'), { code: 'SESSION_CLOSED' }))
    }, 120_000)
    state.pending = { token, output: [], characters: 0, truncated: false, resolve, reject, timer }
    state.child.stdin.write(JSON.stringify({ id: token, sql }) + '\n')
  })
}
