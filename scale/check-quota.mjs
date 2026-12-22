// Exercise a real on-disk binary domain. Costs permute [0,rows), so the
// optimum is independently known without sorting a second copy of the data.
import assert from 'node:assert/strict'
import { mkdtemp, open, rm, readdir } from 'node:fs/promises'
import { once } from 'node:events'
import { setTimeout as delay } from 'node:timers/promises'
import { spawnSync, spawn } from 'node:child_process'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'

const rows=Number(process.argv[2]??100000000)
assert.ok([10000000,100000000].includes(rows))
const k=4096, block=2**20, blocks=Math.ceil(rows/block)
const exe=fileURLToPath(new URL('../target/release/datasystem_team'+(process.platform==='win32'?'.exe':''),import.meta.url))
const root=await mkdtemp(join(tmpdir(),'scale-quota-'))
const input=join(root,'costs.u32'), dir=join(root,'checkpoints')
const indices=Array(k)
const times={}
function solve(label,workers,hits){
  const start=performance.now()
  const result=spawnSync(exe,['--solve-quota',input,String(k),dir,String(workers)],{encoding:'utf8',windowsHide:true})
  times[label]=Math.round(performance.now()-start)
  assert.equal(result.status,0,result.stderr)
  const out=JSON.parse(result.stdout)
  assert.equal(out.rows,rows)
  assert.equal(out.blocks,blocks)
  assert.equal(out.workers,workers)
  assert.equal(out.cost,k*(k-1)/2)
  assert.deepEqual(out.selected,indices)
  assert.equal(out.reused,hits)
}
try{
  const f=await open(input,'wx')
  try{
    let cost=971
    const buf=Buffer.alloc(block*4)
    for(let offset=0;offset<rows;offset+=block){
      const n=Math.min(rows-offset,block)
      for(let i=0;i<n;i++){
        if(cost<k) indices[cost]=offset+i
        buf.writeUInt32LE(cost,i*4)
        cost=(cost+15485863)%rows
      }
      await f.writeFile(buf.subarray(0,n*4))
    }
  }finally{await f.close()}
  solve('fresh',4,0)
  const files=await readdir(dir)
  assert.equal(files.length,blocks)
  // Simulate losing the second half of a batch before checkpoint publication.
  for(const file of files.slice(blocks>>1)) await rm(join(dir,file))
  solve('partial',2,blocks>>1)
  solve('warm',1,blocks)
  let recovered=0
  if(rows===100000000){
    // Interrupt only the child started for this test. Count complete runs
    // after it exits, as it may finish another block during termination.
    for(const file of await readdir(dir)) await rm(join(dir,file))
    const child=spawn(exe,['--solve-quota',input,String(k),dir,'1'],{windowsHide:true,stdio:'ignore',timeout:60000})
    const closed=once(child,'close')
    const completed=async()=> (await readdir(dir)).filter(f=>f.endsWith('.run')).length
    try{
      while(child.exitCode===null && child.signalCode===null && await completed()<4) await delay(2)
    }finally{
      child.kill()
      await closed
    }
    recovered=await completed()
    assert.ok(recovered>=4 && recovered<blocks)
    solve('restart',4,recovered)
  }
  console.log({rows,k,blocks,recovered,cost:k*(k-1)/2,ms:times})
}finally{
  await rm(root,{recursive:true,force:true})
}
