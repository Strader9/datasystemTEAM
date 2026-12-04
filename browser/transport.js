let worker, serial=0
const waiting=new Map()
export function request(url,{body}) {
  if(!worker){
    worker=new Worker(new URL('./worker.js',import.meta.url),{type:'module'})
    worker.onmessage=({data:{id,status,data}})=>{
      waiting.get(id)?.resolve({status,ok:status===200,json:async()=>data});waiting.delete(id)
    }
    worker.onerror=()=>{
      for(const task of waiting.values())task.reject(Error('浏览器引擎加载失败，请刷新页面。'))
      waiting.clear();worker.terminate();worker=null
    }
  }
  return new Promise((resolve,reject)=>{
    const id=++serial;waiting.set(id,{resolve,reject});worker.postMessage({id,url,body})
  })
}
export function closeTerminal(){worker?.terminate();worker=null}
if('serviceWorker' in navigator) navigator.serviceWorker.register('./sw.js').catch(console.warn)

const nameField=document.getElementById('db')
const storageKey='datasystem.selectedDatabase'
try {nameField.value=localStorage.getItem(storageKey)??''} catch {}
window.addEventListener('pagehide',()=>{try {localStorage.setItem(storageKey,nameField.value)} catch {}})
