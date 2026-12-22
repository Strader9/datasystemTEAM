import test from 'node:test'
import assert from 'node:assert/strict'
import {resolve} from 'node:path'
import {enginePath,browserCommand} from './platform.mjs'
test('native GUI handles target directory, spaces, overrides and headless sessions',()=>{
 const url='http://127.0.0.1:8765'
 assert.equal(enginePath('root','win32',{}),resolve('root/target/release/datasystem_team.exe'))
 for(const os of ['darwin','linux','freebsd','android']){
   assert.equal(enginePath('root',os,{CARGO_TARGET_DIR:'build dir'}),resolve('root/build dir/release/datasystem_team'))
 }
 assert.equal(enginePath('root','linux',{DATASYSTEM_ENGINE:'a b/引擎'}),resolve('a b/引擎'))
 assert.deepEqual(browserCommand(url,'darwin',{}),['open',url])
 assert.deepEqual(browserCommand(url,'linux',{}),[])
 assert.deepEqual(browserCommand(url,'linux',{WAYLAND_DISPLAY:'wayland-1'}),['xdg-open',url])
 assert.deepEqual(browserCommand(url,'android',{}),['termux-open-url',url])
})
