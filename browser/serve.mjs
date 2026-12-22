// Static-only loopback server. Keep the port stable for IndexedDB.
import {createServer} from 'node:http'
import {readFile} from 'node:fs/promises'
import {pathToFileURL} from 'node:url'
const mime={html:'text/html; charset=utf-8',js:'text/javascript',css:'text/css',wasm:'application/wasm',webmanifest:'application/manifest+json'}
export function serve(port=8765){
  const server=createServer(async(req,res)=>{
    if(req.headers.host!=='127.0.0.1:'+server.address().port||req.method!=='GET'){
      res.writeHead(403);res.end();return
    }
    const path=req.url.split('?')[0]
    const file=path==='/'?'index.html':path.slice(1)
    if(!/^(vendor\/wasi\/)?[a-zA-Z0-9_-]+\.(js|html|wasm|webmanifest|css)$/.test(file)&&file!=='vendor/wasi/LICENSE'){
      res.writeHead(404);res.end();return
    }
    try{
      const data=await readFile(new URL('../dist/'+file,import.meta.url))
      res.writeHead(200,{'Content-Type':mime[file.split('.').pop()]||'text/plain','Cache-Control':'no-cache','X-Content-Type-Options':'nosniff'})
      res.end(data)
    }catch{res.writeHead(404);res.end()}
  })
  return server.listen(port,'127.0.0.1')
}
if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href){
  const server=serve(Number(process.env.DATASYSTEM_WEB_PORT||8765))
  server.on('listening',()=>console.log('http://127.0.0.1:'+server.address().port+'/'))
}
