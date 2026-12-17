import http from 'node:http'
import {execFileSync,spawn} from 'node:child_process'
import {mkdtempSync,readFileSync,existsSync,rmSync} from 'node:fs'
import {tmpdir} from 'node:os'
import {join} from 'node:path'
import {fileURLToPath} from 'node:url'

const root=fileURLToPath(new URL('.',import.meta.url))
const bin=process.platform==='win32'?'datasystem_lite.exe':'datasystem_lite'
const exe=[join(root,bin),join(root,'target/release',bin)].find(existsSync)
if(!exe) throw Error('Build Lite first with cargo build --release --locked')
const page=readFileSync(join(root,'index.html'))
const db=mkdtempSync(join(tmpdir(),'datasystem-lite-'))
process.on('exit',()=>rmSync(db,{recursive:true,force:true}))
process.on('SIGINT',()=>process.exit())
execFileSync(exe,[db,join(root,'demo.sql')],{stdio:'pipe',windowsHide:true})
const server=http.createServer(async(req,res)=>{
  const host='127.0.0.1:'+server.address().port
  function send(code,body,type='application/json'){
    res.writeHead(code,{'Content-Type':type+'; charset=utf-8','Cache-Control':'no-store','X-Frame-Options':'DENY','X-Content-Type-Options':'nosniff'})
    res.end(type==='application/json'?JSON.stringify(body):body)
  }
  if(req.headers.host!==host)return send(403,{error:'Invalid host'})
  if(req.method==='GET' && req.url==='/')return send(200,page,'text/html')
  if(req.method!=='POST'||req.url!=='/query'||req.headers.origin!=='http://'+host||req.headers['content-type']!=='text/plain;charset=UTF-8')return send(403,{error:'Local requests only'})
  try{
    let sql=''
    req.setEncoding('utf8')
    for await(const part of req){
      sql+=part
      if(sql.length>65536)return send(413,{error:'SQL 超过 64K 字符'})
    }
    const start=performance.now()
    const child=spawn(exe,[db],{windowsHide:true,timeout:15000,env:{...process.env,DATASYSTEM_LITE_GUI:'1'}})
    let output='',trace=''
    child.stdout.setEncoding('utf8').on('data',s=>{output+=s;if(output.length>4000000)child.kill()})
    child.stderr.setEncoding('utf8').on('data',s=>{trace+=s})
    child.stdin.on('error',()=>{})
    child.stdin.end(sql)
    const status=await new Promise((ok,fail)=>{child.once('error',fail);child.once('close',ok)})
    if(status!==0)return send(400,{error:trace.trim()||'执行超时或输出过大'})
    const data=output.startsWith('{')?JSON.parse(output):{message:output.trim()}
    send(200,{...data,trace:trace.trim(),ms:Math.round(performance.now()-start)})
  }catch(e){send(400,{error:e.message})}
})
server.listen(0,'127.0.0.1',()=>{
  const url='http://127.0.0.1:'+server.address().port
  console.log(url)
  if(process.platform==='win32'&&!process.argv.includes('--no-open'))spawn('rundll32.exe',['url.dll,FileProtocolHandler',url],{windowsHide:true})
})
