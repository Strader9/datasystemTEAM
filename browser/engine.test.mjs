import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { runtime } from './engine.js'

test('Rust WASM imports, queries, and isolates transactions', async () => {
  const bytes = await readFile(new URL('../dist/engine.wasm', import.meta.url))
  const module = await WebAssembly.compile(bytes)
  const upload = {name:'input.csv', bytes:new TextEncoder().encode('id,tag\n1,蓝\n2,绿')}
  const load = await runtime(module, [], ['--import-file','/db','items','/input.csv'], '', upload)
  const imported = load.run()
  assert.equal(imported.code,0,imported.error)
  const shell = await runtime(module,imported.files,[])
  assert.equal(shell.step('BEGIN; DELETE FROM items WHERE id=1;').transaction,true)
  assert.equal(shell.step('ROLLBACK;').files,undefined)
  const result = (await runtime(module,imported.files,['--workbench-json','/db'],'SELECT * FROM items;')).run()
  assert.deepEqual(result.lines.slice(2).map(JSON.parse), [['1','蓝'],['2','绿']])
})
