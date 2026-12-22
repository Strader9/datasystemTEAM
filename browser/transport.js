let worker, serial=0, terminalOpen=false
const waiting=new Map()

function release(){
  worker?.terminate()
  worker=null
  terminalOpen=false
}
function releaseIdle(){
  if(document.hidden && !terminalOpen && !waiting.size) release()
}
function failed(){
  for(const task of waiting.values()) task.reject(Error('浏览器引擎已中断。请先核对提交结果再重试。'))
  waiting.clear()
  release()
}
export function request(url,{body}) {
  if(!worker){
    const current=new Worker(new URL('./worker.js',import.meta.url),{type:'module'})
    worker=current
    current.onmessage=({data:{id,status,data}})=>{
      const task=waiting.get(id)
      if(!task || current!==worker) return
      if(task.terminal && (status===200 || status===410)) terminalOpen=Boolean(data.session)
      waiting.delete(id)
      task.resolve({status,ok:status===200,json:async()=>data})
      releaseIdle()
    }
    current.onerror=current.onmessageerror=()=>{if(current===worker) failed()}
  }
  return new Promise((resolve,reject)=>{
    const id=++serial
    waiting.set(id,{resolve,reject,terminal:url==='/terminal'})
    try{worker.postMessage({id,url,body})}
    catch(error){waiting.delete(id);reject(error);releaseIdle()}
  })
}
export function closeTerminal(){
  if(waiting.size) return
  release()
}
if('serviceWorker' in navigator) navigator.serviceWorker.register('./sw.js').catch(console.warn)

const nameField=document.getElementById('db')
const storageKey='datasystem.selectedDatabase'
try {nameField.value=localStorage.getItem(storageKey)??''} catch {}
function remember(){try {localStorage.setItem(storageKey,nameField.value)} catch {}}
document.addEventListener('visibilitychange',()=>{
  if(document.hidden){remember();releaseIdle()}
})
window.addEventListener('pagehide',remember)
