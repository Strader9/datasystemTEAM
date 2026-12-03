import assert from 'node:assert/strict'
import { mkdtemp, readdir, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { terminal } from './terminal.mjs'

const exe = fileURLToPath(new URL('../target/release/datasystem_team' +
  (process.platform === 'win32' ? '.exe' : ''), import.meta.url))

test('closing a terminal rolls back and removes the staged generation before replying', async t => {
  const db = await mkdtemp(join(tmpdir(), 'datasystem-terminal-test-'))
  t.after(() => rm(db, { recursive: true, force: true }))
  const run = (session, sql) => terminal(exe, db, session, sql)
  const first = await run(null, 'BEGIN; CREATE TABLE draft (id INT);')
  t.after(() => run(first.session, '.quit'))
  assert.equal(first.transaction, true)
  assert.match((await run(first.session, '.tables')).output, /draft/)
  await run(first.session, '.quit')
  assert.deepEqual((await readdir(db)).filter(name => name.startsWith('.generation-')), [])
  await assert.rejects(run(first.session, '.tables'), { code: 'SESSION_CLOSED' })
  const next = await run(null, '.tables')
  t.after(() => run(next.session, '.quit'))
  assert.equal(next.output, '')
  assert.equal((await run(next.session, 'CREATE TABLE saved (id INT);')).output, 'CREATE TABLE')
  await run(next.session, '.quit')
})
