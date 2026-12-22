import { join,resolve } from 'node:path'
export function enginePath(root,platform=process.platform,env=process.env){
  if(env.DATASYSTEM_ENGINE) return resolve(env.DATASYSTEM_ENGINE)
  return join(resolve(root,env.CARGO_TARGET_DIR||'target'),'release',
    platform==='win32'?'datasystem_team.exe':'datasystem_team')
}
export function browserCommand(url,platform=process.platform,env=process.env){
  if(platform==='win32') return ['rundll32.exe','url.dll,FileProtocolHandler',url]
  if(platform==='darwin') return ['open',url]
  if(platform==='android'||env.TERMUX_VERSION) return ['termux-open-url',url]
  if(env.DISPLAY||env.WAYLAND_DISPLAY) return ['xdg-open',url]
  return []
}
