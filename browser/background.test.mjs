import test from 'node:test'
import assert from 'node:assert/strict'

test('background releases idle workers but pins pending writes and sessions',async()=>{
 const events={}, workers=[]
 const globals={document:{hidden:false,getElementById:()=>({value:'测试'}),
   addEventListener:(name,fn)=>{events[name]=fn}},
   window:{addEventListener:()=>{}},Worker:class{
    constructor(){workers.push(this)}
    postMessage({id}){this.id=id}
    answer(data){this.onmessage({data:{id:this.id,status:200,data}})}
    terminate(){this.closed=true}
   }}
 const saved=new Map()
 for(const [k,v] of Object.entries(globals)){
   saved.set(k,Object.getOwnPropertyDescriptor(globalThis,k))
   Object.defineProperty(globalThis,k,{value:v,configurable:true})
 }
 try{
   const {request}=await import('./transport.js')
   const pending=request('/script',{body:'{}'})
   document.hidden=true
   events.visibilitychange()
   assert.ok(!workers[0].closed)
   workers[0].answer({})
   await pending
   assert.ok(workers[0].closed)
   document.hidden=false
   const start=request('/terminal',{body:'{}'})
   workers[1].answer({session:'id'})
   await start
   document.hidden=true
   events.visibilitychange()
   assert.ok(!workers[1].closed)
   const quit=request('/terminal',{body:'{}'})
   workers[1].answer({})
   await quit
   assert.ok(workers[1].closed)
 }finally{
  for(const [k,value] of saved) if(value) Object.defineProperty(globalThis,k,value)
  else delete globalThis[k]
 }
})
