// Run after cargo build --release --locked. No database directory is required.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const exe = fileURLToPath(new URL('../target/release/datasystem_team' +
  (process.platform === 'win32' ? '.exe' : ''), import.meta.url))
const root = mkdtempSync(join(tmpdir(), 'scale-scenarios-'))
function run(sql) {
  const path = join(root, 'query.sql')
  writeFileSync(path, sql)
  return execFileSync(exe, [join(root, 'db'), path], { encoding:'utf8', windowsHide:true,
    maxBuffer: 16 * 1024 * 1024 }).trimEnd().replaceAll('\r','').split('\n')
}

// Use direct comparisons and trial additions rather than the engine's ranking algorithm.
const rank = (totals, i) => 1 + totals.filter(n => n > totals[i]).length
function needed(totals, i, strict) {
  for (let add = 0; ; add++) {
    if (totals.every((v, j) => i === j || (strict ? totals[i] + add > v : totals[i] + add >= v))) return add
  }
}
const order = totals => [0,1,2,3].sort((a,b) => totals[b]-totals[a] || a-b)
try {
  const values = [], queries = [], expected = []
  for (let sample=0; sample<256; sample++) {
    const sums = [0,1,2,3].map(i => (sample >> (2*i)) & 3)
    const adjusted = sums.map((v,i) => v + (i === 1 ? 2 : i === 3 ? 1 : 0))
    const repriced = sums.map((v,i) => v*(i+1))
    sums.forEach((v,i) => {
      values.push('(' + [sample,i,v >> 1] + ')', '(' + [sample,i,v - (v >> 1)] + ')')
    })
    for (const expr of ['RANK_TARGETS(g,v,2)','WHAT_IF(g,v,1,2,3,1)','WHAT_IF_EACH(g,v,v*(g+1))']) {
      queries.push('SELECT ' + expr + ' FROM t WHERE sample=' + sample + ';')
    }
    for (const i of order(sums)) {
      const lead = needed(sums,i,true)
      expected.push([i,sums[i],rank(sums,i),needed(sums,i,false),lead,Math.ceil(lead/2)])
    }
    for (const totals of [adjusted,repriced]) {
      for (const i of order(totals)) {
        expected.push([i,sums[i],rank(sums,i),totals[i]-sums[i],totals[i],rank(totals,i),needed(totals,i,true)])
      }
    }
  }
  run('CREATE TABLE t(sample INT,g INT,v INT); INSERT INTO t VALUES ' + values.join(',') +
    '; CREATE INDEX ix ON t(sample);')
  const actual = run(queries.join('\n')).filter(line => !line.startsWith('group_key\t'))
  assert.equal(actual.length, expected.length)
  expected.forEach((row,i) => assert.equal(actual[i],row.join('\t'),'sample '+Math.floor(i/12)+' row '+i%12))
  console.log(actual.length + ' result rows verified across 256 four-group cases')
} finally {
  rmSync(root,{recursive:true,force:true})
}
