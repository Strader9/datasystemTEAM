// Compare both execution modes against all 3^4 assignments per model.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
const bin = process.platform === 'win32' ? 'datasystem_team.exe' : 'datasystem_team'
const exe = fileURLToPath(new URL('../target/release/'+bin,import.meta.url))
let seed=20261217
function number(n){
  seed=(Math.imul(seed,1664525)+1013904223)>>>0
  return seed%n
}
const vector=()=>Array.from({length:3},()=>number(7)-3)
let feasible=0, spills=0
for(let i=0;i<48;i++){
  const goal=['exact','at_least','rank'][i%3]
  const rank=goal==='rank'?1+i%4:undefined
  const variables=Array.from({length:4},()=>[-1,2].map(delta=>({delta,effects:vector()})))
  const target=i%6===0?variables[0][0].effects.map((x,j)=>x+variables[2][1].effects[j]):vector()
  const input=JSON.stringify({goal,rank,target,variables})
  function valid(rest){
    if(goal==='rank') return rest.filter(x=>x>0).length+1===rank
    return rest.every(x=>goal==='exact'?x===0:x<=0)
  }
  let best=Infinity
  function visit(k,rest,cost){
    if(k===variables.length){
      if(valid(rest)) best=Math.min(best,cost)
      return
    }
    visit(k+1,rest,cost)
    for(const {delta,effects} of variables[k])
      visit(k+1,rest.map((x,j)=>x-effects[j]),cost+10+Math.abs(delta))
  }
  visit(0,target,0)
  if(isFinite(best)) feasible++
  for(const limit of ['100000','2']){
    const out=spawnSync(exe,['--solve-model'],{input,encoding:'utf8',windowsHide:true,
      env:{...process.env,DATASYSTEM_SOLVER_DOMAIN_CELLS:limit,DATASYSTEM_SOLVER_STATES:limit}})
    if(!isFinite(best)){
      assert.notEqual(out.status,0)
      assert.match(out.stderr,/no feasible rejoin adjustment/)
      continue
    }
    assert.equal(out.status,0,out.stderr+input)
    const {edits,movement,spill_bytes}=JSON.parse(out.stdout)
    if(spill_bytes>0) spills++
    const seen=new Set()
    let rest=target, total=0
    for(const [id,d] of edits){
      assert.ok(!seen.has(id))
      seen.add(id)
      const choice=variables[id].find(c=>c.delta===d)
      rest=rest.map((x,j)=>x-choice.effects[j])
      total+=Math.abs(d)
    }
    assert.ok(valid(rest),input)
    assert.equal(total,movement)
    assert.equal(10*edits.length+total,best,input)
  }
}
assert.ok(spills>0)
console.log({models:48,feasible,spills})
// Removing B because nobody can offset its third coordinate makes A
// impossible on the next pass. The single expansion budget is insufficient
// to discover this by enumerating both choices of A.
const cascade=spawnSync(exe,['--solve-model'],{encoding:'utf8',windowsHide:true,
  env:{...process.env,DATASYSTEM_SOLVER_STEPS:'1'},
  input:JSON.stringify({goal:'exact',target:[1,0,0],variables:[
    [{delta:1,effects:[1,1,0]}],[{delta:1,effects:[0,-1,1]}]
  ]})})
assert.notEqual(cascade.status,0)
assert.match(cascade.stderr,/no feasible rejoin adjustment/)
