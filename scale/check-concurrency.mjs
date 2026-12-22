import assert from 'node:assert/strict'
import { mkdtemp, rm } from 'node:fs/promises'
import { execFile } from 'node:child_process'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { tmpdir } from 'node:os'

const bin = process.platform === 'win32' ? 'datasystem_team.exe' : 'datasystem_team'
const exe = fileURLToPath(new URL('../target/release/'+bin,import.meta.url))
const root = await mkdtemp(join(tmpdir(),'scale-contention-'))
const db = join(root,'db')
function run(sql,args=[db]){
  return new Promise((resolve,reject)=>{
    const child = execFile(exe,args,{windowsHide:true,timeout:120000},(err,out,stderr)=>{
      if(err || stderr) reject(err ?? Error(stderr))
      else resolve(out.trim().replaceAll('\r',''))
    })
    child.stdin.on('error',reject)
    child.stdin.end(sql)
  })
}
const writers=16, rounds=6, readers=8, samples=100
const cycles=Number(process.argv[2]??1)
assert.ok(Number.isSafeInteger(cycles)&&cycles>=1)
const read='SELECT a,b FROM balances;\n'
try {
  await run('CREATE TABLE balances(id INT PRIMARY KEY,a INT,b INT); INSERT INTO balances VALUES(1,0,100);')
  const started=performance.now()
  for(let cycle=1;cycle<=cycles;cycle++){
    const jobs=Array.from({length:writers},async()=>{
      assert.equal(await run('UPDATE balances SET a=a+1,b=b-1 WHERE id=1;\n'.repeat(rounds)),
        'UPDATE 1\n'.repeat(rounds).trim())
    })
    for(let i=0;i<readers;i++) jobs.push((async()=>{
      const lines=(await run(read.repeat(samples))).split('\n')
      assert.equal(lines.length,2*samples)
      let last=(cycle-1)*writers*rounds
      for(let j=0;j<lines.length;j+=2){
        assert.equal(lines[j],'a\tb')
        const [a,b]=lines[j+1].split('\t').map(Number)
        assert.equal(a+b,100)
        assert.ok(a>=last && a<=cycle*writers*rounds)
        last=a
      }
    })())
    for(const job of await Promise.allSettled(jobs)) if(job.status==='rejected') throw job.reason
    const n=cycle*writers*rounds
    assert.equal(await run(read),'a\tb\n'+n+'\t'+(100-n))
    assert.equal(await run('',['--recover',db]),'RECOVER repaired_files=0')
    assert.match(await run('',['--verify',db]),/^VERIFY files=\d+$/)
    console.log({cycle,writers,updates:n,readers,snapshots:cycle*readers*samples,elapsedMs:Math.round(performance.now()-started)})
  }
} finally {
  await rm(root,{recursive:true,force:true})
}
