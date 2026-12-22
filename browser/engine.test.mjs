import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { reconcile } from './commit.js'
import { runtime } from './engine.js'

test('Rust WASM imports, queries, and isolates transactions', async () => {
  const bytes = await readFile(new URL('../dist/engine.wasm', import.meta.url))
  const module = await WebAssembly.compile(bytes)
  const upload = {name:'input.csv', bytes:new TextEncoder().encode('id,tag\n1,蓝\n2,绿')}
  const load = await runtime(module, [], ['--import-file','/db','items','/input.csv'], '', upload)
  const imported = load.run()
  assert.equal(imported.code,0,imported.error)
  const shell = await runtime(module,imported.files,[])
  assert.equal(shell.step('BEGIN; DELETE FROM items WHERE id=1;').transaction,true)
  assert.equal(shell.step('ROLLBACK;').files,undefined)
  const result = (await runtime(module,imported.files,['--workbench-json','/db'],'SELECT * FROM items;')).run()
  assert.deepEqual(result.lines.slice(2).map(JSON.parse), [['1','蓝'],['2','绿']])
})

test('browser sessions validate dependencies before merging disjoint commits',async()=>{
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const seed=(await runtime(module,[],['/db'],'CREATE TABLE a(id INT); CREATE TABLE b(id INT); INSERT INTO a VALUES(1); INSERT INTO b VALUES(2);')).run()
  assert.equal(seed.code,0,seed.error)
  const snapshot={version:1,files:seed.files}
  async function change(sql){
    const vm=await runtime(module,seed.files,[])
    const started=vm.step('BEGIN; '+sql)
    assert.equal(started.transaction,true,started.lines.join(' '))
    const r=vm.step('COMMIT;')
    assert.deepEqual(r.lines,['COMMIT'])
    assert.ok(r.access)
    return r
  }
  const left=await change('SAVEPOINT s; DELETE FROM a; ROLLBACK TO s; UPDATE a SET id=id+10;')
  const right=await change('UPDATE b SET id=id+10;')
  const stale=await change('SELECT * FROM a; DELETE FROM b;')
  const current={version:2,files:left.files}
  const files=reconcile(snapshot,current,right.files,right.access)
  const check=(await runtime(module,files,['/db'],'SELECT * FROM a; SELECT * FROM b;')).run()
  assert.deepEqual(check.lines,['id','11','id','12'])
  assert.throws(()=>reconcile(snapshot,current,stale.files,stale.access),/40001/)
  assert.throws(()=>reconcile(snapshot,current,left.files,left.access),/40001/)
  assert.throws(()=>reconcile(snapshot,current,right.files),/40001/)
  const reader=await runtime(module,files,[])
  const r=reader.step('BEGIN READ ONLY; SELECT DISTINCT id FROM a ORDER BY id; COMMIT;')
  assert.deepEqual(r.lines,['BEGIN','id','11','COMMIT'])
  assert.equal(r.files,undefined)
  const session=await runtime(module,files,[])
  assert.equal(session.step('BEGIN; SAVEPOINT retry; UPDATE a SET id=id/0;').transaction,true)
  assert.match(session.step('COMMIT;').lines[0],/25P02/)
  assert.deepEqual(session.step('ROLLBACK TO retry; SELECT MAX(id) AS n FROM a HAVING COUNT(*)=1; COMMIT;').lines,['ROLLBACK TO','n','11','COMMIT'])
})

test('WASM preserves pinned versions and merges separate primary keys',async()=>{
  const wasm=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const seed=(await runtime(wasm,[],['/db'],'CREATE TABLE t(id INT PRIMARY KEY,v INT); INSERT INTO t VALUES (1,0),(2,0);')).run()
  assert.equal(seed.code,0,seed.error)
  const writer=async key=>{
    const vm=await runtime(wasm,seed.files,[])
    assert.deepEqual(vm.step('BEGIN; UPDATE t SET v=v+10 WHERE id='+key+';').lines,['BEGIN','UPDATE 1'])
    return vm
  }
  const x=await writer(1), y=await writer(2), z=await writer(1)
  const first=x.step('COMMIT;')
  const second=y.step('COMMIT;',first.files)
  assert.deepEqual(second.lines,['COMMIT'])
  const stale=z.step('COMMIT;',second.files)
  assert.match(stale.lines[0],/40001/)
  assert.equal(stale.files,undefined)
  const result=(await runtime(wasm,second.files,['/db'],'SELECT SUM(v) AS n FROM t;')).run()
  assert.deepEqual(result.lines,['n','20'])
})

test('browser validates foreign keys and runs indexed analytics',async()=>{
  const wasm=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const run=async(files,sql)=>(await runtime(wasm,files,['/db'],sql)).run()
  const seed=await run([],'BEGIN; CREATE TABLE p(id INT PRIMARY KEY); CREATE TABLE c(pid INT REFERENCES p(id)); INSERT INTO p VALUES(1),(2); INSERT INTO c VALUES(2); CREATE INDEX idx ON p(id); ANALYZE TABLE p; COMMIT;')
  assert.equal(seed.code,0,seed.error)
  const bad=await run(seed.files,'DELETE FROM p WHERE id=2;')
  assert.match(bad.error,/23503/)
  const r=await run(seed.files,'SELECT p.id, c.pid, RANK() OVER(ORDER BY p.id) AS r FROM p LEFT JOIN c ON p.id=c.pid WHERE p.id IN (SELECT id FROM p) ORDER BY r;')
  assert.deepEqual(r.lines,['p.id\tc.pid\tr','1\tNULL\t1','2\t2\t2'])
})

test('range validation detects phantoms without conflicting on unrelated writes',async()=>{
  const wasm=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const run=async(files,sql)=>(await runtime(wasm,files,['/db'],sql)).run()
  const seed=await run([],'CREATE TABLE t(x INT,v INT); INSERT INTO t VALUES (1,1),(2,1),(10,3);')
  const edit=async()=>{
    const vm=await runtime(wasm,seed.files,[])
    assert.deepEqual(vm.step('BEGIN; UPDATE t SET v=v+1 WHERE x BETWEEN 1 AND 5;').lines,['BEGIN','UPDATE 2'])
    return vm
  }
  const ok=await edit(), bad=await edit()
  const a=await run(seed.files,'UPDATE t SET v=9 WHERE x>5;')
  const b=ok.step('COMMIT;',a.files)
  assert.deepEqual(b.lines,['COMMIT'])
  assert.deepEqual((await run(b.files,'SELECT SUM(v) AS n FROM t;')).lines,['n','13'])
  const c=await run(seed.files,'INSERT INTO t VALUES (4,0);')
  assert.match(bad.step('COMMIT;',c.files).lines[0],/40001/)
})

test('WASM reorders joins without changing logical columns',async()=>{
  const wasm=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const run=async(files,sql)=>(await runtime(wasm,files,['/db'],sql)).run()
  const seed=await run([],'BEGIN; CREATE TABLE a(x INT,y INT); CREATE TABLE b(v INT); INSERT INTO a VALUES(1,1),(1,2),(1,3),(1,4); INSERT INTO b VALUES(2); ANALYZE TABLE a; ANALYZE TABLE b; COMMIT;')
  assert.equal(seed.code,0,seed.error)
  const sql='SELECT p.y,q.y,r.v FROM a p JOIN a q ON p.x=q.x JOIN b r ON q.y=r.v WHERE p.y>=3 ORDER BY p.y;'
  assert.deepEqual((await run(seed.files,sql)).lines,['p.y\tq.y\tr.v','3\t2\t2','4\t2\t2'])
  assert.match((await run(seed.files,'EXPLAIN ANALYZE '+sql)).lines.join(' '),/Join Order method=dp/)
  const range='SELECT p.y,r.v,q.v FROM a p LEFT JOIN b r ON p.y=r.v LEFT JOIN b q ON q.v>p.y ORDER BY p.y;'
  assert.deepEqual((await run(seed.files,range)).lines,['p.y\tr.v\tq.v','1\tNULL\t2','2\t2\tNULL','3\tNULL\tNULL','4\tNULL\tNULL'])
  assert.match((await run(seed.files,'EXPLAIN ANALYZE '+range)).lines.join(' '),/Sorted Range Join/)
})

test('Scale stability reports a minimum withdrawal witness without writing', async () => {
  const module = await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm', import.meta.url)))
  const seed = (await runtime(module, [], ['/db'],
    "CREATE TABLE t(id INT PRIMARY KEY, g TEXT, v INT); INSERT INTO t VALUES(1,'a',50),(2,'a',40),(3,'b',89);")).run()
  assert.equal(seed.code, 0, seed.error)
  const result = (await runtime(module, seed.files, ['--workbench-json','/db'],
    'SELECT STABILITY(g,v) FROM t;')).run()
  assert.equal(result.code, 0, result.error)
  assert.deepEqual(result.lines.slice(2).map(JSON.parse),
    [['LEADING','a','90','b','89','1','1','50','[[1]]']])
})

test('Scale computes targets, simulations and complete withdrawal paths in WASM', async () => {
  const module = await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm', import.meta.url)))
  const seed = (await runtime(module, [], ['/db'],
    "CREATE TABLE t(id INT PRIMARY KEY, g TEXT, v INT); INSERT INTO t VALUES(1,'a',50),(2,'a',40),(3,'b',89);")).run()
  assert.equal(seed.code, 0, seed.error)
  async function rows(expr) {
    const r = (await runtime(module, seed.files, ['--workbench-json','/db'], 'SELECT ' + expr + ' FROM t;')).run()
    assert.equal(r.code, 0, r.error)
    return r.lines.slice(2).map(JSON.parse)
  }
  assert.deepEqual((await rows('RANK_TARGETS(g,v,1)'))[1], ['b','89','2','1','2','2'])
  assert.deepEqual((await rows("WHAT_IF(g,v,'b',2)"))[0], ['b','89','2','2','91','1','0'])
  assert.deepEqual((await rows('WHAT_IF_EACH(g,v,v*id)'))[0], ['b','89','2','178','267','1','0'])
  assert.deepEqual(await rows('STABILITY_PATH(g,v)'), [['1','a','50','50','40','-49','1']])
})

test('sum provenance, exact adjustments and private simulations in WASM', async () => {
  const module = await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm', import.meta.url)))
  const seed = (await runtime(module, [], ['/db'],
    'CREATE TABLE t(id INT PRIMARY KEY, g INT, v INT); INSERT INTO t VALUES(1,1,7),(2,2,2),(3,2,3);')).run()
  assert.equal(seed.code, 0, seed.error)
  async function query(expr) {
    const r = (await runtime(module,seed.files,['--workbench-json','/db'],'SELECT '+expr+' FROM t;')).run()
    assert.equal(r.code,0,r.error)
    return r.lines.slice(2).map(JSON.parse)
  }
  assert.deepEqual((await query('TRACE_SUM(g,v,2)'))[0],['1','2','3','3','5','2','3'])
  const plan = await query('SOLVE_LEAD(g,v,2,2)')
  assert.deepEqual(plan,await query('SOLVE_SUM(g,v,2,8,2)'))
  const sql = plan.map(row => 'UPDATE t SET v='+row[4]+' WHERE id='+row[7]+';').join('') +
    'SELECT SUM(v) AS n FROM t WHERE g=2;'
  const preview = (await runtime(module,seed.files,['--simulate','/db'],sql)).run()
  assert.equal(preview.code,0,preview.error)
  assert.ok(preview.lines.includes('8'))
  assert.equal(preview.lines.at(-1),'SIMULATION ROLLBACK')
  assert.equal(preview.files,undefined)
  assert.deepEqual(await query('SOLVE_LEAD(g,v,2,2)'),plan)
})

test('joined signed amounts, row bounds and transaction assertions in WASM', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=name=>readFile(new URL('../scale/'+name+'.sql',import.meta.url),'utf8')
  const seed=(await runtime(module,[],['/db'],await sql('net-orders'))).run()
  assert.equal(seed.code,0,seed.error)
  const simulate=async input=>(await runtime(module,seed.files,['--simulate','/db'],input)).run()
  const ok=await simulate(await sql('net-simulation'))
  assert.equal(ok.code,0,ok.error)
  assert.equal(ok.lines.filter(s=>s==='ASSERT OK').length,4)
  assert.ok(ok.lines.includes('1\tEast\t-15\t7\t-8\t2\t2\t2'))
  assert.equal(ok.files,undefined)
  const bad=await simulate("UPDATE items SET amount=0; ASSERT (SELECT SUM(amount) FROM items)=10 AS 'wrong total';")
  assert.notEqual(bad.code,0)
  assert.match(bad.error,/wrong total/)
  assert.equal(bad.files,undefined)
})

test('overlapping rules count each source primary key once', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=await readFile(new URL('../scale/overlap.sql',import.meta.url),'utf8')
  const r=(await runtime(module,[],['/db'],sql)).run()
  assert.equal(r.code,0,r.error)
  assert.ok(r.lines.includes('A\t8\t-9\t24\t3\t0\t3\t3'))
  assert.ok(r.lines.includes('2\tA\t5\t2\t7\t20\t20\t1'))
})

test('shared edits compensate other groups in a private simulation', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=name=>readFile(new URL('../scale/'+name+'.sql',import.meta.url),'utf8')
  const seed=(await runtime(module,[],['/db'],await sql('shared'))).run()
  assert.equal(seed.code,0,seed.error)
  const r=(await runtime(module,seed.files,['--simulate','/db'],await sql('shared-preview'))).run()
  assert.equal(r.code,0,r.error)
  assert.ok(r.lines.includes('B\t15\t0\t15\t2'))
  assert.equal(r.lines.filter(s=>s==='ASSERT OK').length,6)
  assert.equal(r.files,undefined)
})

test('threshold migration counts entrants and exits without publishing edits', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=name=>readFile(new URL('../scale/'+name+'.sql',import.meta.url),'utf8')
  const seed=(await runtime(module,[],['/db'],await sql('thresholds'))).run()
  assert.equal(seed.code,0,seed.error)
  const r=(await runtime(module,seed.files,['--simulate','/db'],await sql('threshold-preview'))).run()
  assert.equal(r.code,0,r.error)
  assert.ok(r.lines.includes('B\t11\t1\t12\t2\t1\t1'))
  assert.equal(r.lines.filter(s=>s==='ASSERT OK').length,4)
  assert.equal(r.files,undefined)
})

test('rejoin simulation traces departures, arrivals and new ranks', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=name=>readFile(new URL('../scale/'+name+'.sql',import.meta.url),'utf8')
  const seed=(await runtime(module,[],['/db'],await sql('rejoin'))).run()
  assert.equal(seed.code,0,seed.error)
  const r=(await runtime(module,seed.files,['--simulate','/db'],await sql('rejoin-preview'))).run()
  assert.equal(r.code,0,r.error)
  assert.ok(r.lines.includes('A\t4\t7\t11\t1\t1\t0\t2\t1'))
  assert.ok(r.lines.includes('1\tA\tENTER\t0\t7\t7\t1'))
  assert.ok(r.lines.includes('1\tB\tEXIT\t5\t0\t-5\t1'))
  assert.equal(r.files,undefined)
})

test('compound joins preserve exact rank and trace in simulation', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=name=>readFile(new URL('../scale/'+name+'.sql',import.meta.url),'utf8')
  const seed=(await runtime(module,[],['/db'],await sql('ranks'))).run()
  assert.equal(seed.code,0,seed.error)
  const r=(await runtime(module,seed.files,['--simulate','/db'],await sql('ranks-preview'))).run()
  assert.equal(r.code,0,r.error)
  assert.ok(r.lines.includes('A\t4\t3\t7\t1\t0\t0\t3\t2'))
  assert.ok(r.lines.includes('1\tA\tSTAY\t4\t7\t3\t1'))
  assert.equal(r.files,undefined)
})

test('outer joins preserve missing matches and trace middle-table edits', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=name=>readFile(new URL('../scale/'+name+'.sql',import.meta.url),'utf8')
  const seed=(await runtime(module,[],['/db'],await sql('outer'))).run()
  assert.equal(seed.code,0,seed.error)
  const r=(await runtime(module,seed.files,['--simulate','/db'],await sql('outer-preview'))).run()
  assert.equal(r.code,0,r.error)
  assert.ok(r.lines.includes('A\t0\t6\t6\t1\t1\t0\t2\t1'))
  assert.ok(r.lines.includes('1\tA\tENTER\t0\t7\t7\t10'))
  assert.equal(r.lines.filter(x=>x==='ASSERT OK').length,3)
  assert.equal(r.files,undefined)
})

test('joint plans distinguish physical tables and roll back both edits', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=name=>readFile(new URL('../scale/'+name+'.sql',import.meta.url),'utf8')
  const seed=(await runtime(module,[],['/db'],await sql('joint'))).run()
  assert.equal(seed.code,0,seed.error)
  const r=(await runtime(module,seed.files,['--simulate','/db'],await sql('joint-preview'))).run()
  assert.equal(r.code,0,r.error)
  assert.ok(r.lines.includes('A\t4\t5\t9\t2\t0\t0\t2\t1'))
  assert.ok(r.lines.some(line=>line.endsWith('\twages\t1')))
  assert.ok(r.lines.some(line=>line.endsWith('\tbonuses\t1')))
  assert.equal(r.lines.filter(line=>line==='ASSERT OK').length,4)
  assert.equal(r.files,undefined)
})

test('coupled aliases replay passive cells and roll back both keys', async () => {
  const module=await WebAssembly.compile(await readFile(new URL('../dist/engine.wasm',import.meta.url)))
  const sql=name=>readFile(new URL('../scale/'+name+'.sql',import.meta.url),'utf8')
  const seed=(await runtime(module,[],['/db'],await sql('coupled'))).run()
  assert.equal(seed.code,0,seed.error)
  const r=(await runtime(module,seed.files,['--simulate','/db'],await sql('coupled-preview'))).run()
  assert.equal(r.code,0,r.error)
  assert.ok(r.lines.includes('A\t0\t12\t12\t2\t2\t0'))
  assert.ok(r.lines.includes('0\tA\tENTER\t0\t4\t4\tinvoices\t1\tamount'))
  assert.equal(r.lines.filter(line=>line==='ASSERT OK').length,4)
  assert.equal(r.files,undefined)
})
