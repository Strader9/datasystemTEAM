import {WASI, PreopenDirectory, Directory, File, OpenFile, ConsoleStdout} from './vendor/wasi/index.js'

const encoder = new TextEncoder()
const decoder = new TextDecoder()

export async function runtime(module, files, args, input = '', upload) {
  const db = new Directory(files.map(([name,bytes]) => [name,new File(bytes)]))
  const root = new PreopenDirectory('/', [['db',db], ['tmp',new Directory([])]])
  if (upload) root.dir.contents.set(upload.name, new File(upload.bytes))
  let lines = [], count = 0, error = ''
  const wasi = new WASI(['datasystem', ...args], ['TMPDIR=/tmp'], [
    new OpenFile(new File(encoder.encode(input))),
    ConsoleStdout.lineBuffered(line => {count++; if (lines.length < 502) lines.push(line)}),
    ConsoleStdout.lineBuffered(line => {error = (error + line + '\n').slice(-8192)}),root,
  ], {debug:false})
  const instance = await WebAssembly.instantiate(module,{wasi_snapshot_preview1:wasi.wasiImport})
  wasi.initialize(instance)
  let previous
  function result(code, transaction = false) {
    const pointer = db.contents.get('current-generation')
    let files
    if (pointer && pointer !== previous) {
      const published = db.contents.get(decoder.decode(pointer.data))
      files = [...published.contents].map(([name,file])=>[name,file.data])
      previous = pointer
    }
    const accessFile = root.dir.contents.get('access')
    const access = accessFile && JSON.parse(decoder.decode(accessFile.data))
    root.dir.contents.delete('access')
    const value = {code, lines, count, error:error.trim(), files, transaction, access}
    lines = []; count = 0; error = ''
    return value
  }
  return {
    run: () => result(wasi.start(instance)),
    step(sql,latest) {
      // Active transactions read their private .snapshot directory. Refresh
      // only the committed base for validation when another tab has published.
      if (latest) {
        for (const [name,entry] of db.contents) {
          if (entry instanceof File && !name.endsWith('.lock')) db.contents.delete(name)
        }
        for (const [name,bytes] of latest) db.contents.set(name,new File(bytes))
        previous=undefined
      }
      root.dir.contents.set('command', new File(encoder.encode(sql)))
      return result(0, Boolean(instance.exports.browser_step()))
    }
  }
}
