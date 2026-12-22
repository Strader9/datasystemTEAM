// Exhaustive comparison for signed multi-choice streams, including a fixed
// rival, independent components, and choices that bridge both components.
import assert from 'node:assert/strict'
import { mkdtemp, writeFile, rm } from 'node:fs/promises'
import { spawnSync } from 'node:child_process'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'
const exe=fileURLToPath(new URL('../target/release/datasystem_team'+(process.platform==='win32'?'.exe':''),import.meta.url))
const root=await mkdtemp(join(tmpdir(),'scale-mixed-'))
let seed=87261, feasible=0, split=0
function rand(){
  seed=(Math.imul(seed,1664525)+1013904223)>>>0
  return seed%5-2
}
try{
  for(let t=0;t<48;t++){
    const vars=Array.from({length:6},(_,i)=>[-2,1].map(delta=>{
      const effects=[0,0,0,0,0]
      effects[i%2]=rand()
      effects[i%2+2]=rand()
      if(t%3===0&&i===5) effects[0]=1
      return {effects,delta}
    }))
    const target=[rand(),rand(),rand(),rand(),rand()]
    const rank=1+t%4
    const spec={shared_first:t%2===1,exact:target.slice(0,1),minimum:target.slice(1,2),gaps:target.slice(2),rank}
    const valid=r=>r[0]===0&&r[1]<=0&&1+r.slice(2).filter(x=>x>0).length===rank
    const apply=(r,c)=>r.map((x,i)=>x-c.effects[i])
    let best=Infinity
    function search(i,r,cost){
      if(i===vars.length){
        if(valid(r)) best=Math.min(best,cost)
        return
      }
      search(i+1,r,cost)
      for(const c of vars[i]) search(i+1,apply(r,c),cost+100+Math.abs(c.delta))
    }
    search(0,target,0)
    const file=join(root,'model.jsonl')
    await writeFile(file,[spec,...vars].map(x=>JSON.stringify(x)).join('\n'))
    const out=spawnSync(exe,['--solve-stream',file,join(root,String(t))],{windowsHide:true,encoding:'utf8',
      env:{...process.env,DATASYSTEM_SOLVER_STATES:t%5?'100000':'2'}})
    if(!Number.isFinite(best)){
      assert.notEqual(out.status,0)
      assert.match(out.stderr,/infeasible stream/)
      continue
    }
    assert.equal(out.status,0,out.stderr+' case '+t)
    const {edits,movement,components}=JSON.parse(out.stdout)
    if(components>1) split++
    feasible++
    let rest=target,total=0
    const used=new Set()
    for(const [id,d] of edits){
      assert.ok(!used.has(id))
      used.add(id)
      rest=apply(rest,vars[id].find(c=>c.delta===d))
      total+=Math.abs(d)
    }
    assert.ok(valid(rest))
    assert.equal(total,movement)
    assert.equal(edits.length*100+total,best)
  }
  assert.ok(split>0&&feasible>split&&feasible<48)
  console.log({models:48,assignments:48*3**6,feasible,split})
}finally{await rm(root,{recursive:true,force:true})}
