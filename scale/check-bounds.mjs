// Compare exact plans with all legal assignments for small signed ledgers.
// Each joined rate row defines a different interval, including locked entries.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
const exe=fileURLToPath(new URL('../target/release/datasystem_team'+
  (process.platform==='win32'?'.exe':''),import.meta.url))
const root=mkdtempSync(join(tmpdir(),'scale-bounds-'))
function run(sql,preview=false) {
  const path=join(root,'batch.sql')
  writeFileSync(path,sql)
  return execFileSync(exe,[...(preview?['--simulate']:[]),join(root,'db'),path],{
    encoding:'utf8',windowsHide:true,maxBuffer:16*1024*1024
  }).trimEnd().replaceAll('\r','').split('\n')
}
try {
  const entries=[],limits=[],queries=[],cases=[]
  const source=' FROM ledger l JOIN limits b ON l.id=b.id'
  for(let g=0;g<64;g++) {
    const rows=[0,1,2].map(i=>{
      const v=((g>>(2*i))&3)-2
      const lo=v-(g+i)%3, hi=v+(g+2*i)%4
      const id=3*g+i
      entries.push('('+[id,g,v]+')')
      limits.push('('+[id,lo,hi]+')')
      return {id,v,lo,hi}
    })
    const optimum=new Map()
    function search(i,total,cost) {
      if(i===rows.length) {
        optimum.set(total,Math.min(cost,optimum.get(total)??Infinity))
        return
      }
      const row=rows[i]
      for(let v=row.lo;v<=row.hi;v++)search(i+1,total+v,cost+Number(v!==row.v))
    }
    search(0,0,0)
    for(const [target,cost] of optimum) {
      cases.push({g,rows,target,cost})
      queries.push('SELECT SOLVE_SUM(l.g,l.v,'+g+','+target+',b.lo,b.hi)'+source+';')
    }
  }
  run('CREATE TABLE ledger(id INT PRIMARY KEY,g INT,v INT); CREATE TABLE limits(id INT PRIMARY KEY,lo INT,hi INT);'+
      'INSERT INTO ledger VALUES '+entries.join(',')+'; INSERT INTO limits VALUES '+limits.join(',')+'; CREATE INDEX ig ON ledger(g);')
  const output=run(queries.join('\n'))
  // Split each interval into two wider, overlapping policies. Their intersection
  // must yield exactly the same plan, including ties and unchanged targets.
  const rules = cases.filter((c,i)=>!i || cases[i-1].g!==c.g).flatMap(c=>c.rows.flatMap(({id,lo,hi})=>[
    '('+[id*2,id,lo,hi+1]+')','('+[id*2+1,id,lo-1,hi]+')'
  ]))
  run('CREATE TABLE policy(pid INT PRIMARY KEY,id INT,lo INT,hi INT); INSERT INTO policy VALUES '+rules.join(',')+';')
  const repeated=queries.map(sql=>sql.replace('SOLVE_SUM(', 'SOLVE_SUM_ONCE(').replace('JOIN limits','JOIN policy'))
  assert.deepEqual(run(repeated.join('\n')),output)
  console.log(cases.length+' overlapping-policy plans match single-policy results')
  let cursor=0, checks=0
  const batch=[],rehearsed=new Set()
  for(const {g,rows,target,cost} of cases) {
    assert.equal(output[cursor++],'step\tgroup_key\told_amount\tdelta\tnew_amount\trunning_total\ttarget\tkey_l_id')
    let sum=rows.reduce((s,r)=>s+r.v,0)
    const edits=[],seen=new Set()
    for(let i=1;i<=cost;i++) {
      const [step,key,old,delta,value,running,goal,id]=output[cursor++].split('\t').map(Number)
      const row=rows.find(r=>r.id===id)
      assert.ok(row && !seen.has(id) && delta!==0 && row.lo<=value && value<=row.hi)
      seen.add(id)
      sum+=delta
      assert.deepEqual([step,key,old,value,running,goal],[i,g,row.v,old+delta,sum,target])
      edits.push('UPDATE ledger SET v='+value+' WHERE id='+id+' AND v='+old+';')
    }
    assert.equal(sum,target)
    if(cost && !rehearsed.has(g)){
      rehearsed.add(g)
      batch.push(...edits,'ASSERT (SELECT SUM(l.v)'+source+' WHERE l.g='+g+')='+target+';')
      checks++
    }
  }
  assert.equal(output.length,cursor)
  const read='SELECT id,v FROM ledger ORDER BY id;'
  const original=run(read)
  batch.push('ASSERT NOT EXISTS (SELECT l.id'+source+' WHERE l.v<b.lo OR l.v>b.hi);')
  const preview=run(batch.join('\n'),true)
  assert.equal(preview.filter(s=>s==='ASSERT OK').length,checks+1)
  assert.equal(preview.at(-1),'SIMULATION ROLLBACK')
  assert.deepEqual(run(read),original)
  console.log(cases.length+' signed minimum-edit plans verified, '+checks+' groups simulated and rolled back')
} finally { rmSync(root,{recursive:true,force:true}) }
