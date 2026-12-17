// Stress the ranking pipeline with both many input rows and many distinct groups.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, openSync, closeSync, writeFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const exe = fileURLToPath(new URL('../target/release/datasystem_team' +
  (process.platform === 'win32' ? '.exe' : ''), import.meta.url))
const root = mkdtempSync(join(tmpdir(), 'scale-spill-'))
const db = join(root, 'db')
const file = join(root, 'sales.csv')
const groups = 100000
const rows = 1000000
const sql = 'SELECT WHAT_IF_EACH(region,amount,amount+region%7) FROM sales;'
const run = (input,limit) => execFileSync(exe,[db],{
  encoding:'utf8', input, windowsHide:true, maxBuffer:32*1024*1024,
  env:{...process.env,DATASYSTEM_GROUP_MAX_ACTIVE:String(limit),DATASYSTEM_SORT_MAX_ROWS:String(limit)}
})
try {
  const fd = openSync(file,'wx')
  try {
    writeFileSync(fd,'region,amount\n')
    for (let i=0; i<rows; i+=10000) {
      const lines = []
      for (let j=i; j<i+10000; j++) lines.push(j%groups+','+j%997+'\n')
      writeFileSync(fd,lines.join(''))
    }
  } finally { closeSync(fd) }
  const imported = execFileSync(exe,['--import-file',db,'sales',file],{encoding:'utf8',windowsHide:true})
  assert.equal(JSON.parse(imported).count,rows)
  const start=performance.now()
  const reference=run(sql,groups+1)
  const middle=performance.now()
  const external=run(sql,8192)
  const end=performance.now()
  assert.ok(reference===external,'disk and memory results differ')
  assert.equal(reference.trimEnd().split('\n').length,groups+1)
  const plan=run('EXPLAIN ANALYZE '+sql,8192)
  assert.match(plan,/spill_bytes=[1-9]/)
  console.log({rows,groups,memoryMs:Math.round(middle-start),externalMs:Math.round(end-middle),plan})
} finally {
  rmSync(root,{recursive:true,force:true})
}
