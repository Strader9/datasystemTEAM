// Node 18+. Exercise a large target where limiting by the raw gap wastes space.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
const exe=fileURLToPath(new URL('../target/release/datasystem_team'+
  (process.platform==='win32'?'.exe':''),import.meta.url))
const root=mkdtempSync(join(tmpdir(),'scale-budget-'))
function run(sql,threshold=4096) {
  const path=join(root,'batch.sql')
  writeFileSync(path,sql)
  return execFileSync(exe,[join(root,'db'),path],{encoding:'utf8',windowsHide:true,
    env:{...process.env,DATASYSTEM_SORT_MAX_ROWS:String(threshold)}}).trimEnd().replaceAll('\r','')
}
try{
  const rows=50000, target=2000000
  const tuples=Array.from({length:rows},(_,i)=>'('+[i,i%2,(i%5)-2]+')')
  run("CREATE TABLE policy(id INT PRIMARY KEY,zone TEXT,hi INT); INSERT INTO policy VALUES (0,'A',1000),(1,'A',1250);"+
    'CREATE TABLE ledger(id INT PRIMARY KEY,p INT,v INT); INSERT INTO ledger VALUES '+tuples.join(',')+';')
  const query="SELECT SOLVE_SUM(p.zone,l.v,'A',"+target+",-10,p.hi) FROM ledger l JOIN policy p ON l.p=p.id;"
  const reference=run(query,rows+1)
  const start=performance.now()
  const actual=run(query)
  const ms=Math.round(performance.now()-start)
  assert.ok(actual===reference)
  const lines=actual.split('\n')
  const edits=lines.length-1
  assert.equal(edits,Math.ceil(target/1252))
  assert.equal(Number(lines.at(-1).split('\t')[5]),target)
  console.log({rows,edits,ms,plan:run('EXPLAIN ANALYZE '+query)})
}finally{rmSync(root,{recursive:true,force:true})}
