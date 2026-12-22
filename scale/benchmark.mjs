// Node 18+. No benchmark data are written to the user's database.
import assert from 'node:assert/strict'
import { mkdtemp, open, rm } from 'node:fs/promises'
import { spawnSync } from 'node:child_process'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { tmpdir } from 'node:os'
import { existsSync } from 'node:fs'

const rows = Number(process.argv[2] ?? 1000000)
if (!Number.isSafeInteger(rows) || rows < 10000 || rows > 100000000) throw Error('Expected 10000..100000000 rows')
const bin = process.platform === 'win32' ? 'datasystem_team.exe' : 'datasystem_team'
const exe = [new URL('../target/release/'+bin,import.meta.url), new URL('../'+bin,import.meta.url)].map(x=>fileURLToPath(x)).find(existsSync)
if (!exe) throw Error('Build Scale with cargo build --release --locked')
const root = await mkdtemp(join(tmpdir(),'datasystem-scale-'))
const db = join(root,'db'), csv = join(root,'orders.csv')
const ms = {}
const started=performance.now()
function execute(name,args,input=''){
  const start = performance.now()
  const result = spawnSync(exe,args,{input,encoding:'utf8',windowsHide:true})
  if(result.status!==0) throw result.error ?? Error(result.stderr)
  ms[name] = Math.round(performance.now()-start)
  console.error(name,ms[name]+' ms')
  return result.stdout.trim().replaceAll('\r','')
}
try{
  const file = await open(csv,'wx')
  try {
    await file.writeFile('id,amount\n')
    for(let first=1;first<=rows;first+=20000){
      const lines=[]
      for(let i=first;i<first+20000 && i<=rows;i++) lines.push(i+','+(i%991)+'\n')
      await file.writeFile(lines.join(''))
    }
  }finally{await file.close()}
  ms.generate=Math.round(performance.now()-started)
  assert.equal(JSON.parse(execute('import',['--import-file',db,'orders',csv])).count,rows)
  execute('index',[db],'CREATE INDEX ix ON orders(id);')
  assert.equal(execute('count',[db],'SELECT COUNT(*) AS n FROM orders;'),'n\n'+rows)
  const tail=rows%991
  const sum=Math.floor(rows/991)*991*990/2+tail*(tail+1)/2
  assert.equal(execute('checksum',[db],'SELECT SUM(id) AS ids,SUM(amount) AS amounts FROM orders;'),
    'ids\tamounts\n'+rows*(rows+1)/2+'\t'+sum)
  let seed=20261217
  const ids=new Set()
  while(ids.size<70){
    seed=(Math.imul(seed,1664525)+1013904223)>>>0
    ids.add(1+Math.floor(seed/4294967296*rows))
  }
  const keys=[...ids].sort((a,b)=>a-b)
  const sql='SELECT id,amount FROM orders WHERE id IN ('+keys.join(',')+') ORDER BY id;'
  const expected=['id\tamount',...keys.map(x=>x+'\t'+x%991)].join('\n')
  for(const [name,args] of [['indexed',[db]],['scan',['--no-index',db]]]){
    assert.equal(execute(name,args,sql),expected)
  }
  const plan=execute('plan',[db],'EXPLAIN ANALYZE '+sql)
  assert.match(plan,/B\+ Tree/)
  assert.equal(execute('scrub',['--recover',db]),'RECOVER repaired_files=0')
  console.log(JSON.stringify({rows,matched:keys.length,sum,ms,plan},null,2))
}finally{
  await rm(root,{recursive:true,force:true})
}
