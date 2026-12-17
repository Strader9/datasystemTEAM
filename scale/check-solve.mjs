// Exhaust all permitted edits to three rows, then compare each reachable target
// with Scale's plan. No production database is opened.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
const exe = fileURLToPath(new URL('../target/release/datasystem_team' +
  (process.platform === 'win32' ? '.exe' : ''), import.meta.url))
const root = mkdtempSync(join(tmpdir(), 'scale-solve-'))
function run(sql, simulate = false) {
  const path = join(root, 'batch.sql')
  writeFileSync(path, sql)
  return execFileSync(exe, [...(simulate ? ['--simulate'] : []),join(root,'db'),path], {
    encoding:'utf8',windowsHide:true,maxBuffer:16*1024*1024
  }).trimEnd().replaceAll('\r','').split('\n')
}
const sum = rows => rows.reduce((a,b) => a+b,0)
try {
  const values = [], queries = [], cases = []
  for (let g=0; g<64; g++) {
    const before = [g%4,(g>>2)%4,g>>4]
    before.forEach((v,i) => values.push('('+[g,i,v]+')'))
    for (const cap of [1,2,3]) {
      const best = new Map()
      function enumerate(i, total, changed) {
        if (i === before.length) {
          best.set(total,Math.min(changed,best.get(total) ?? Infinity))
          return
        }
        for (let v=Math.max(0,before[i]-cap); v<=before[i]+cap; v++) {
          enumerate(i+1,total+v,changed+Number(v!==before[i]))
        }
      }
      enumerate(0,0,0)
      for (const [target,minimum] of best) {
        cases.push({g,before,cap,target,minimum})
        queries.push('SELECT SOLVE_SUM(g,v,'+g+','+target+','+cap+') FROM t;')
      }
    }
  }
  run('CREATE TABLE t(g INT,id INT,v INT,PRIMARY KEY(g,id)); INSERT INTO t VALUES ' +
    values.join(',')+'; CREATE INDEX ig ON t(g);')
  const lines = run(queries.join('\n'))
  let cursor=0
  const previews = []
  for (const {g,before,cap,target,minimum} of cases) {
    assert.ok(lines[cursor++].startsWith('step\tgroup_key\t'))
    const after=before.slice(), touched=new Set()
    for (let i=1; i<=minimum; i++) {
      const [step,key,old,delta,value,total,goal,group,id]=lines[cursor++].split('\t').map(Number)
      assert.equal(step,i)
      assert.equal(key,g)
      assert.equal(group,g)
      assert.equal(goal,target)
      assert.equal(old,before[id])
      assert.ok(!touched.has(id) && value>=0 && delta!==0 && Math.abs(delta)<=cap)
      touched.add(id)
      assert.equal(old+delta,value)
      after[id]=value
      assert.equal(sum(after),total)
    }
    assert.equal(sum(after),target)
    if (cap===2 && target===sum(before)+3) {
      for (const id of touched) previews.push('UPDATE t SET v='+after[id]+' WHERE g='+g+' AND id='+id+';')
    }
  }
  assert.equal(cursor,lines.length)
  const totals='SELECT g,SUM(v) AS n FROM t GROUP BY g ORDER BY g;'
  const original=run(totals)
  const result=run(previews.join('\n')+'\n'+totals,true)
  assert.equal(result.at(-1),'SIMULATION ROLLBACK')
  assert.deepEqual(result.slice(-65,-1),original.slice(1).map(line=>{
    const [g,n]=line.split('\t').map(Number)
    return g+'\t'+(n+3)
  }))
  assert.deepEqual(run(totals),original)
  console.log(cases.length+' minimal plans verified, 64 groups rehearsed and rolled back')
} finally {
  rmSync(root,{recursive:true,force:true})
}
