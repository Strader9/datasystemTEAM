const playwright=require('playwright')
const engine=process.argv[2]||'webkit'
assertEngine()
function assertEngine(){
 if(!['webkit','firefox','chromium'].includes(engine)) throw Error('expected webkit, firefox or chromium')
}
const assert=require('node:assert/strict')
const {once}=require('node:events')
async function main(){
 const {serve}=await import('./serve.mjs')
 const server=serve(0)
 await once(server,'listening')
 const origin='http://127.0.0.1:'+server.address().port+'/'
 let browser
 try{
  browser=await playwright[engine].launch({headless:true,channel:engine==='chromium'?process.env.SCALE_CHROMIUM_CHANNEL:undefined})
  for(const [width,height] of [[375,667],[390,844],[820,1180],[1024,768]]){
   const page=await browser.newPage({viewport:{width,height},isMobile:engine!=='firefox',hasTouch:true})
   page.setDefaultTimeout(12000)
   page.on('pageerror',e=>console.error(e.message))
   await page.goto(origin)
   const check=async()=>{
    const bounds=await page.evaluate(()=>[document.documentElement.scrollWidth,innerWidth])
    assert.ok(bounds[0]<=width+1,JSON.stringify({width,bounds}))
   }
   async function query(sql,button){
    await page.locator('nav [data-view=query]').tap()
    await check()
    await page.locator('#sql').fill(sql)
    await page.locator(button).tap()
    await page.waitForSelector('#status[data-busy=false]',{state:'attached'})
    assert.equal(await page.locator('#status').getAttribute('data-error'),'false',await page.locator('#status').textContent())
    await check()
   }
   await check()
   await query("CREATE TABLE t(id INT PRIMARY KEY,v TEXT); INSERT INTO t VALUES(1,'触控');",'#script')
   // Trigger the visibility lifecycle deterministically without OS suspension.
   await page.evaluate(()=>{
    Object.defineProperty(document,'hidden',{configurable:true,value:true})
    document.dispatchEvent(new Event('visibilitychange'))
    delete document.hidden
    document.dispatchEvent(new Event('visibilitychange'))
   })
   await query('SELECT v FROM t WHERE id=1;','#run')
   assert.match(await page.locator('#results').innerText(),/触控/)
   if(engine==='chromium'){
    await page.waitForFunction(()=>navigator.serviceWorker.controller!==null)
    await page.context().setOffline(true)
   }
   await page.reload()
   await query('SELECT v FROM t WHERE id=1;','#run')
   assert.match(await page.locator('#results').innerText(),/触控/)
   for(const view of ['files','terminal','plans','discover']){
    await page.locator('nav [data-view='+view+']').tap()
    await check()
   }
   await page.close()
   console.log(engine,'touch, SQL, reload and layout passed',width,height)
  }
 }finally{await browser?.close();server.close()}
}
main().catch(e=>{console.error(e);process.exitCode=1})
