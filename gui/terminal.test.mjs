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

test('independent writers merge, stale reads and overlapping writes abort', {timeout:30000}, async t => {
  const db=await mkdtemp(join(tmpdir(),'datasystem-writers-'))
  const sessions=[]
  t.after(async()=>{
    await Promise.all(sessions.map(id=>terminal(exe,db,id,'.quit')))
    await rm(db,{recursive:true,force:true})
  })
  const open=async sql=>{
    const {session,output}=await terminal(exe,db,null,sql)
    sessions.push(session)
    assert.doesNotMatch(output,/错误|回滚/)
    return async stmt=>(await terminal(exe,db,session,stmt)).output
  }
  const a=await open('CREATE TABLE a(id INT); CREATE TABLE b(id INT); INSERT INTO a VALUES(1); INSERT INTO b VALUES(2); CREATE INDEX ix ON a(id);')
  const b=await open('BEGIN; UPDATE b SET id=id+10;')
  const reader=await open('BEGIN READ ONLY;')
  assert.equal(await a('BEGIN; UPDATE a SET id=id+10;'),'BEGIN\nUPDATE 1')
  assert.deepEqual(await Promise.all([a('COMMIT;'),b('COMMIT;')]),['COMMIT','COMMIT'])
  assert.equal(await reader('SELECT id FROM a; SELECT id FROM b;'),'id\n1\nid\n2')
  assert.equal(await reader('COMMIT;'),'COMMIT')
  assert.equal(await reader('SELECT id FROM a WHERE id=11; SELECT id FROM b;'),'id\n11\nid\n12')
  await Promise.all([a('BEGIN; UPDATE a SET id=id+1;'),b('BEGIN; UPDATE a SET id=id+1;')])
  const results=await Promise.all([a('COMMIT;'),b('COMMIT;')])
  assert.equal(results.filter(x=>x==='COMMIT').length,1)
  assert.equal(results.filter(x=>x.includes('40001')).length,1)
  assert.equal(await reader('SELECT id FROM a;'),'id\n12')
  await a('BEGIN; SELECT * FROM b; INSERT INTO a VALUES(99);')
  await b('UPDATE b SET id=80;')
  assert.match(await a('COMMIT;'),/40001/)
  assert.equal(await reader('SELECT id FROM a;'),'id\n12')
  await a('BEGIN; UPDATE b SET id=id+1; SAVEPOINT safe;')
  assert.match(await a('UPDATE b SET id=id/0;'),/division by zero/)
  assert.match(await a('COMMIT;'),/25P02/)
  assert.equal(await a('ROLLBACK TO safe; COMMIT;'),'ROLLBACK TO\nCOMMIT')
  assert.equal(await reader('SELECT id FROM b;'),'id\n81')
  await a('CREATE TABLE account(id INT PRIMARY KEY, balance INT); INSERT INTO account VALUES (1,100),(2,100); CREATE INDEX ix ON account(id);')
  await a('BEGIN; SELECT balance FROM account WHERE id=1; UPDATE account SET balance=balance+1 WHERE id=1;')
  await b('BEGIN; UPDATE account SET balance=balance-5 WHERE id=2;')
  assert.deepEqual(await Promise.all([a('COMMIT;'),b('COMMIT;')]),['COMMIT','COMMIT'])
  assert.equal(await reader('SELECT balance FROM account WHERE id IN (1,2) ORDER BY id;'),'balance\n101\n95')
  await a('BEGIN; SELECT balance FROM account WHERE id=1; UPDATE account SET balance=balance+1 WHERE id=1;')
  await b('UPDATE account SET balance=0 WHERE id=1;')
  assert.match(await a('COMMIT;'),/40001/)
  await a('BEGIN; INSERT INTO account VALUES (3,50);')
  await b('INSERT INTO account VALUES (4,60);')
  assert.equal(await a('COMMIT;'),'COMMIT')
  assert.equal(await reader('SELECT id FROM account ORDER BY id;'),'id\n1\n2\n3\n4')
  await a('BEGIN; SELECT COUNT(*) FROM account; DELETE FROM account WHERE id=3;')
  await b('INSERT INTO account VALUES(5,10);')
  assert.match(await a('COMMIT;'),/40001/)
  await a('BEGIN; SELECT balance FROM account WHERE id=2; UPDATE account SET balance=3 WHERE id=1;')
  await b('UPDATE account SET balance=51 WHERE id=2;')
  assert.match(await a('COMMIT;'),/40001/)
  await a('BEGIN; SELECT * FROM account WHERE id=19; UPDATE account SET balance=4 WHERE id=1;')
  await b('INSERT INTO account VALUES(19,10);')
  assert.match(await a('COMMIT;'),/40001/)
})
