import {reconcile} from './commit.js'
import {runtime} from './engine.js'
const module = fetch(new URL('./engine.wasm',import.meta.url)).then(r=>r.arrayBuffer()).then(bytes=>WebAssembly.compile(bytes))
function sessionId(){
  if(crypto.randomUUID) return crypto.randomUUID()
  return Array.from(crypto.getRandomValues(new Uint8Array(16)),x=>x.toString(16).padStart(2,'0')).join('')
}
let connection
function database(){
  if(connection) return connection
  connection=new Promise((resolve,reject)=>{
  if(!self.indexedDB) return reject(Error('当前环境无法使用 IndexedDB，请允许网站存储。'))
  const open = indexedDB.open('datasystem-workbench',1)
  open.onupgradeneeded = () => open.result.createObjectStore('databases')
  open.onsuccess = () => {
    const db=open.result
    db.onclose=()=>{connection=undefined}
    db.onversionchange=()=>{db.close();connection=undefined}
    resolve(db)
  }
  open.onerror = () => reject(open.error)
  }).catch(error=>{connection=undefined;throw error})
  return connection
}
async function load(name) {
  const db = await database()
  return new Promise((resolve,reject)=>{
    const req = db.transaction('databases').objectStore('databases').get(name)
    req.onsuccess = () => resolve(req.result ?? {version:0,files:[]})
    req.onerror = () => reject(req.error)
  })
}
async function save(name, snapshot, files, access) {
  if (!files) return
  const db = await database()
  const saved = await new Promise((resolve,reject)=>{
    const tx = db.transaction('databases','readwrite')
    const store = tx.objectStore('databases')
    const read = store.get(name)
    let next, failure
    read.onsuccess = () => {
      const current = read.result ?? {version:0,files:[]}
      try {
        next = {version:current.version+1,files:reconcile(snapshot,current,files,access)}
        store.put(next,name)
      } catch (error) { failure=error; tx.abort() }
    }
    tx.oncomplete = () => resolve(next)
    tx.onabort = () => reject(failure ?? tx.error ?? Error('保存失败，事务未提交。'))
  })
  Object.assign(snapshot,saved)
}
function text(result) {return result.lines.join('\n')}
function formatted(r) {
  if (r.lines[0] === 'RESULT_JSON') return {columns:JSON.parse(r.lines[1]),rows:r.lines.slice(2).map(line=>JSON.parse(line)),total:r.count-2}
  return {text:text(r), warning:r.count>r.lines.length?'输出已截断':''}
}
let terminal
async function dispatch(url, body) {
  const {pathname,searchParams:p} = new URL(url,'https://local.invalid')
  const q = pathname==='/file'?{}:JSON.parse(body)
  const name = pathname==='/demo'?'示例-'+sessionId().slice(0,8):(p.get('database')??q.database)?.trim() || '默认数据库'
  const snapshot = await load(name)
  const wasm = await module
  async function run(args,input='',upload) {
    const r = (await runtime(wasm,snapshot.files,args,input,upload)).run()
    await save(name,snapshot,r.files)
    if (r.code) throw Error(r.error || '执行失败')
    return r
  }
  if (pathname==='/terminal') {
    if (q.session && terminal?.id!==q.session) throw Object.assign(Error('终端会话已失效'),{status:410})
    if (['.quit','.exit'].includes(q.sql.trim())) {terminal=null;return {output:'会话已关闭。'}}
    if (!terminal) terminal={id:sessionId(),name}
    if (terminal.name!==name) throw Error('请先关闭旧会话。')
    try {
      if (!terminal.vm) {
        terminal.snapshot=snapshot
        terminal.vm=await runtime(wasm,snapshot.files,[])
      }
      const changed = snapshot.version !== terminal.snapshot.version
      const r=terminal.vm.step(q.sql, changed ? snapshot.files : undefined)
      if (changed) terminal.snapshot=snapshot
      await save(name,terminal.snapshot,r.files,r.access)
      if (!r.transaction) {terminal.vm=null;terminal.snapshot=null}
      return {session:terminal.id,transaction:r.transaction,output:text(r),truncated:r.count>r.lines.length}
    } catch(error) {terminal=null;throw Object.assign(error,{status:410})}
  }
  if (pathname==='/file') {
    const file='input.'+p.get('ext'), path='/'+file
    const args=p.get('action')==='import'?['--import-file','/db',p.get('table'),path]:[p.get('action')==='sheets'?'--file-sheets':'--preview-file',path]
    if(p.has('sheet'))args.push(p.get('sheet'))
    return JSON.parse(text(await run(args,'',{name:file,bytes:await body.arrayBuffer()})))
  }
  if (pathname==='/discover') return JSON.parse(text(await run(['--discover','/db'],JSON.stringify(q.selection))))
  if (pathname==='/simulate') {
    if (typeof q.previewSql!=='string' || !q.previewSql.trim()) throw Error('请输入模拟脚本')
    // The preview bypasses the persistence path entirely.
    const r = (await runtime(wasm,snapshot.files,['--simulate','/db'],q.previewSql)).run()
    if (r.code || r.files) throw Error(r.error || '模拟失败，未保存更改')
    return {result:formatted(r),database:name}
  }
  let sql=q.sql
  if (pathname==='/demo') {
    const records=Array.from({length:10000},(_,i)=>'('+ (i+1)+','+(i+1)*3+')')
    await run(['/db'],"BEGIN; CREATE TABLE samples(id INT,amount INT); INSERT INTO samples VALUES "+records.join(',')+"; CREATE INDEX samples_id ON samples(id); CREATE TABLE shipments(id INT,zone INT,batch TEXT); INSERT INTO shipments VALUES(103,2,'Q7'),(404,2,'A1'),(519,2,'Q7'),(812,1,'A1'),(2407,2,'Q7'); COMMIT;")
    sql='SELECT id FROM samples WHERE id IN (3, 5001, 9000);'
  }
  const response={database:name}
  if(pathname==='/demo')response.sql=sql
  if(pathname!=='/compare')response.result=formatted(await run(pathname==='/script'?['/db']:['--workbench-json','/db'],sql))
  if(pathname==='/demo'||pathname==='/compare'){
    const [auto,full]=text(await run(['--compare','/db'],sql)).split('\nPLAN_SEPARATOR\n')
    response.auto={text:auto};response.full={text:full}
  }
  return response
}
let queue=Promise.resolve()
self.onmessage=({data:{id,url,body}})=>{
  queue=queue.then(async()=>{
    try{self.postMessage({id,data:await dispatch(url,body),status:200})}
    catch(error){self.postMessage({id,data:{error:error.message},status:error.status??400})}
  })
}
