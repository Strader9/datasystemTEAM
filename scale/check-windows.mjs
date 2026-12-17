// Node 24+, after cargo build --release --locked.
import assert from 'node:assert/strict'
import { DatabaseSync } from 'node:sqlite'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const exe = fileURLToPath(new URL('../target/release/datasystem_team' +
  (process.platform === 'win32' ? '.exe' : ''), import.meta.url))
const reference = new DatabaseSync(':memory:')
const root = mkdtempSync(join(tmpdir(), 'scale-window-'))
const run = input => execFileSync(exe, [join(root, 'db')], {
  input, encoding: 'utf8', windowsHide: true
}).trimEnd().replaceAll('\r', '').split('\n').slice(1)

try {
  const data = Array.from({length: 257}, (_, i) =>
    '(' + [i, i % 11, (i * 37) % 13 - 6, "'v" + (i % 7) + "'"].join(',') + ')')
  const setup = 'CREATE TABLE t(id INT, g INT, v INT, tag TEXT); INSERT INTO t VALUES ' + data.join(',') + ';'
  reference.exec(setup)
  run(setup)
  let checked = 0
  function check(functions, spec) {
    const expressions = functions.map((fn, i) => fn + ' OVER (' + spec + ') AS c' + i)
    const sql = 'SELECT id,' + expressions.join(',') + ' FROM t ORDER BY id;'
    const expected = reference.prepare(sql).all().map(row =>
      Object.values(row).map(v => v ?? 'NULL').join('\t'))
    const actual = run(sql)
    assert.equal(actual.length, expected.length)
    actual.forEach((row, i) => assert.equal(row, expected[i], spec + ' row ' + i))
    checked += actual.length
  }
  const aggregates = ['SUM(v)', 'COUNT(*)', 'COUNT(v)', 'MIN(tag)', 'MAX(v)']
  check(aggregates, 'PARTITION BY g')
  check([...aggregates, 'RANK()', 'DENSE_RANK()'], 'PARTITION BY g ORDER BY v')
  for (const order of ['ORDER BY id', 'PARTITION BY g ORDER BY v DESC, id']) {
    check(['ROW_NUMBER()', 'NTILE(7)', 'NTILE(300)', 'LAG(v,0)', 'LEAD(tag,3)', 'LAG(v,4,-8)'], order)
    for (const frame of ['UNBOUNDED PRECEDING', 'CURRENT ROW',
      'BETWEEN 4 PRECEDING AND 2 PRECEDING', 'BETWEEN 2 PRECEDING AND 5 FOLLOWING',
      'BETWEEN 3 FOLLOWING AND 6 FOLLOWING', 'BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING']) {
      check([...aggregates, 'FIRST_VALUE(tag)', 'LAST_VALUE(v)'], order + ' ROWS ' + frame)
    }
  }
  console.log(checked + ' window result rows match SQLite')
} finally {
  reference.close()
  rmSync(root, {recursive:true, force:true})
}
