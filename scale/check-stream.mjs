// Independent oracle enumerates multiplicities, never runs the DP.
import assert from 'node:assert/strict'
import { mkdtemp, writeFile, open, rm } from 'node:fs/promises'
import { spawnSync } from 'node:child_process'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'
const rows=Number(process.argv[2]??100000000)
assert.ok(Number.isInteger(rows)&&rows>=64&&rows<=100000000&&rows%16===0)
const exe=fileURLToPath(new URL('../target/release/datasystem_team'+(process.platform==='win32'?'.exe':''),import.meta.url))
const root=await mkdtemp(join(tmpdir(),'scale-stream-'))
const facts=join(root,'facts.bin'),spec=join(root,'model.jsonl')
let dir=join(root,'fresh')
const links=[5,2,0,6,3,4,1,7,1,6,4,7,2,5,0,3]
const profiles=Array.from({length:8},(_,i)=>{
  const v=Array(12).fill(0),g=i>>1
  v[g]=1
  v[g+4]=1+i%2
  v[g+8]=1-i%2
  return [1+(i%2===0?1:0),...v]
})
const model={shared_first:true,exact:[17,3,3,3,3],minimum:[4,4,4,4],gaps:[2,2,2,2],rank:3,links,profiles}
const ids=profiles.map(()=>[])
// A stride coprime to rows permutes costs. Because rows is a multiple
// of 16, the 32 lowest costs include exactly four rows of each profile.
function gcd(a,b){while(b) [a,b]=[b,a%b];return a}
let stride=15485863
while(gcd(stride,rows)!==1) stride+=2
const costOf=id=>(id*stride+971)%rows+1
// Permute complete (key,cost) pairs. The baseline logical row j has
// key j%16 and cost rows-j. This keeps the optimization problem unchanged.
const keyOf=cost=>(rows-cost)%16
let best=Infinity
function enumerate(group,ahead,cost,shared){
  if(group===4){
    if(ahead===2&&shared===17) best=Math.min(best,cost)
    return
  }
  for(let a=0;a<=3;a++){
    const b=3-a
    if(a+2*b<4) continue
    const selected=[...ids[group*2].slice(0,a),...ids[group*2+1].slice(0,b)]
    enumerate(group+1,ahead+(a<2),cost+selected.reduce((s,i)=>s+costOf(i),0),shared+2*a+b)
  }
}
function run(env={}){
  return spawnSync(exe,['--solve-stream',spec,dir,facts],{encoding:'utf8',windowsHide:true,env:{...process.env,...env}})
}
function verify(label,minLayers){
  const start=performance.now()
  const r=run()
  assert.equal(r.status,0,r.stderr)
  const out=JSON.parse(r.stdout)
  assert.equal(out.rows,rows)
  assert.equal(out.components,4)
  assert.equal(out.variables,24)
  assert.ok(out.resumed_layers>=minLayers)
  assert.equal(out.edits.length,12)
  assert.equal(out.movement,best)
  const totals=Array(13).fill(0),seen=new Set()
  let sum=0
  for(const [id,d] of out.edits){
    assert.ok(id>=0&&id<rows&&!seen.has(id))
    seen.add(id)
    assert.equal(d,costOf(id))
    sum+=d
    profiles[links[keyOf(d)]].forEach((x,i)=>totals[i]+=x)
  }
  assert.equal(sum,best)
  assert.deepEqual(totals.slice(0,5),model.exact)
  assert.ok(totals.slice(5,9).every(x=>x>=4))
  assert.equal(1+totals.slice(9).filter(x=>x<2).length,3)
  console.log({label,ms:Math.round(performance.now()-start),...out})
  return out
}
try{
  await writeFile(spec,JSON.stringify(model))
  const f=await open(facts,'wx')
  try{
    const buf=Buffer.alloc(8*65536)
    for(let start=0;start<rows;start+=65536){
      const n=Math.min(rows-start,65536)
      for(let i=0;i<n;i++){
        const cost=costOf(start+i)
        const key=keyOf(cost)
        buf.writeUInt32LE(key,i*8)
        if(cost<=32) ids[links[key]].push(start+i)
        buf.writeUInt32LE(cost,i*8+4)
      }
      await f.writeFile(buf.subarray(0,n*8))
    }
  }finally{await f.close()}
  for(const group of ids){
    assert.equal(group.length,4)
    group.sort((a,b)=>costOf(a)-costOf(b))
  }
  enumerate(0,0,0,0)
  const fresh=verify('fresh',0)
  dir=join(root,'crashed')
  const crash=run({DATASYSTEM_TEST_FAILPOINT:'after_solver_checkpoint'})
  assert.equal(crash.status,86,crash.stderr)
  assert.deepEqual(verify('after-crash',1).edits,fresh.edits)
  dir=join(root,'state')
  const stopped=run({DATASYSTEM_SOLVER_STEPS:'5'})
  assert.notEqual(stopped.status,0)
  assert.match(stopped.stderr,/search budget/)
  const resumed=verify('resumed',1)
  assert.deepEqual(fresh.edits,resumed.edits)
  const warm=verify('warm',24)
  assert.deepEqual(warm.edits,resumed.edits)
  assert.equal(warm.steps,0)
}finally{await rm(root,{recursive:true,force:true})}
