import assert from 'node:assert/strict'
import { once } from 'node:events'
import { spawn } from 'node:child_process'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import test from 'node:test'

test('workbench isolates simulated edits from normal runs', {timeout:30000}, async t => {
  const database = await mkdtemp(join(tmpdir(),'scale-http-'))
  const server = spawn(process.execPath, [fileURLToPath(new URL('server.mjs',import.meta.url)),'--no-open'],
    {windowsHide:true,env:{...process.env,DATASYSTEM_GUI_PORT:'0'}})
  t.after(async () => {
    if (server.exitCode===null && server.signalCode===null) {
      const closed = once(server,'close')
      server.kill()
      await closed
    }
    await rm(database,{recursive:true,force:true})
  })
  const origin = String((await once(server.stdout,'data'))[0]).trim()
  assert.match(origin,/^http:\/\/127\.0\.0\.1:\d+$/)
  async function post(path, payload, expected=200) {
    const r = await fetch(origin+path,{method:'POST',headers:{Origin:origin,'Content-Type':'application/json'},
      body:JSON.stringify({database,...payload})})
    const response = await r.json()
    assert.equal(r.status,expected,JSON.stringify(response))
    return response.result
  }
  const page = await (await fetch(origin+'/')).text()
  assert.match(page,/id="simulate"/)
  await post('/script',{sql:'CREATE TABLE t(id INT PRIMARY KEY, v INT); INSERT INTO t VALUES(1,8);'})
  const preview = await post('/simulate',{previewSql:'UPDATE t SET v=99; SELECT v FROM t;'})
  assert.match(preview.text,/99\nSIMULATION ROLLBACK/)
  await post('/simulate',{previewSql:'DELETE FROM t; COMMIT;'},400)
  await post('/simulate',{sql:'DELETE FROM t;'},400)
  const actual = await post('/run',{sql:'SELECT v FROM t;'})
  assert.deepEqual(actual.rows,[['8']])
})
