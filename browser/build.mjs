import { mkdir, copyFile, readFile, writeFile, readdir } from 'node:fs/promises'
import { createHash } from 'node:crypto'
import { fileURLToPath } from 'node:url'
process.chdir(fileURLToPath(new URL('../',import.meta.url)))
await mkdir('dist/vendor/wasi',{recursive:true})
const assets=[]
async function copy(from,to){await copyFile(from,'dist/'+to);assets.push(to)}
for(const name of ['app.js','files.js','style.css'])await copy('gui/'+name,name)
for(const name of ['engine.js','commit.js','worker.js','transport.js'])await copy('browser/'+name,name)
for(const name of await readdir('browser/vendor/wasi'))if(name.endsWith('.js')||name==='LICENSE')await copy('browser/vendor/wasi/'+name,'vendor/wasi/'+name)
await copy('target/wasm32-wasip1/release/datasystem_team.wasm','engine.wasm')
const html=(await readFile('gui/index.html','utf8')).replaceAll('数据库目录','浏览器数据库').replace('默认 · data','默认数据库').replace('SQL WORKBENCH','LOCAL WORKBENCH').replaceAll('="/','="./')
await writeFile('dist/index.html',html);assets.push('index.html')
const hash=createHash('sha256')
for(const file of assets)hash.update(await readFile('dist/'+file))
const sw=await readFile('browser/sw.js','utf8')
await writeFile('dist/sw.js',sw.replace('ASSET_LIST',JSON.stringify(assets)).replace('VERSION_HASH',hash.digest('hex').slice(0,16)))
