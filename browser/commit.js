// Called inside one IndexedDB readwrite transaction. A standalone COMMIT
// supplies the exact table dependencies from Rust. For arbitrary batches
// only a matching whole-database version is safe.
export function reconcile(snapshot, current, files, access) {
  if (current.version === snapshot.version) return files
  const conflict = () => {throw Error('40001：并发更新冲突，修改未保存。请重新执行整个事务。')}
  if (!access || current.version < snapshot.version) conflict()
  const [reads, writes, catalogRead] = access
  const catalog = entries => entries.map(([name]) => name).filter(n => n.endsWith('.schema')).sort().join(',')
  if (catalog(snapshot.files) !== catalog(current.files) &&
      (catalogRead || current.files.some(([name])=>name.endsWith('.rules')))) conflict()
  const before = new Map(snapshot.files)
  const after = new Map(current.files)
  for (const table of new Set([...reads,...writes])) {
    const key = table + '.revision'
    const a = before.get(key), b = after.get(key)
    if (!a && !b) {
      // A pre-upgrade table has no revision. Compare its bytes conservatively.
      const prefix = table + '.'
      for (const [name,data] of before) {
        if (!name.startsWith(prefix)) continue
        const other = after.get(name)
        if (other?.length !== data.length || data.some((byte,i) => byte !== other[i])) conflict()
      }
      for (const name of after.keys()) if (name.startsWith(prefix) && !before.has(name)) conflict()
    } else if (a?.length !== 8 || b?.length !== 8 || a.some((byte,i) => byte !== b[i])) conflict()
  }
  const changed = new Set(writes)
  const dirty = ([name]) => changed.has(name.split('.')[0])
  return [...current.files.filter(entry => !dirty(entry)), ...files.filter(dirty)]
}
