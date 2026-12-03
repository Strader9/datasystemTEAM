$ErrorActionPreference = 'Stop'
$project = $PSScriptRoot
$database = Join-Path ([IO.Path]::GetTempPath()) ("datasystem-index-" + [guid]::NewGuid().ToString('N'))

function Invoke-Query([string] $Sql, [switch] $NoIndex) {
    $arguments = @($database)
    if ($NoIndex) {
        $arguments = @('--no-index', $database)
    }
    $output = $Sql | & $executable @arguments
    if ($LASTEXITCODE -ne 0) {
        throw "The DBMS exited with code $LASTEXITCODE."
    }
    $output
}

Push-Location $project
try {
    cargo build --locked
    if ($LASTEXITCODE -ne 0) {
        throw 'Cargo build failed.'
    }
    $executable = Join-Path $project 'target/debug/datasystem_team.exe'
    Invoke-Query 'CREATE TABLE orders (id INT, amount INT);'
    $values = (1..10000 | ForEach-Object { "($_, $_)" }) -join ','
    Invoke-Query "INSERT INTO orders VALUES $values, (5001, 100), (5001, 200);"
    Invoke-Query 'CREATE INDEX orders_id ON orders (id);'

    $query = 'SELECT COUNT(*), SUM(amount) FROM orders WHERE 5000 <= id AND id < 5003;'
    $indexed = Invoke-Query $query
    $sequential = Invoke-Query $query -NoIndex
    if (($indexed -join '|') -ne ($sequential -join '|') -or $indexed[-1] -ne "5`t15303") {
        throw 'The indexed and sequential results should both be 5 and 15303.'
    }
    $indexed
    $indexedPlan = Invoke-Query "EXPLAIN ANALYZE $query"
    $sequentialPlan = Invoke-Query "EXPLAIN ANALYZE $query" -NoIndex
    $indexedPlan
    $sequentialPlan

    $indexScan = $indexedPlan | Select-String 'B\+ Tree Scan.*data_pages=(\d+) index_pages=(\d+)'
    $fullScan = $sequentialPlan | Select-String 'Sequential Scan.*data_pages=(\d+)'
    if (!$indexScan -or !$fullScan) {
        throw 'Expected a B+ tree scan and a sequential scan.'
    }
    $match = $indexScan.Matches[0]
    $indexTotal = [int]$match.Groups[1].Value + [int]$match.Groups[2].Value
    if ($indexTotal -ge [int]$fullScan.Matches[0].Groups[1].Value) {
        throw 'Expected the indexed plan to read fewer pages.'
    }
    $scattered = 'SELECT COUNT(*) FROM orders WHERE id IN (9000, 3, 4, 5001, 9000, 20000);'
    $hits = Invoke-Query $scattered
    $reference = Invoke-Query $scattered -NoIndex
    if (($hits -join '|') -ne ($reference -join '|') -or $hits[-1] -ne '6') {
        throw 'Expected six matches from the scattered keys.'
    }
    if (!(Invoke-Query "EXPLAIN ANALYZE $scattered" | Select-String 'Index Only Scan.*data_pages=0.*index_probes=5 decoded_rows=0')) {
        throw 'Expected five index probes and no table reads for the covered count.'
    }
    $withResidual = $scattered.TrimEnd(';') + ' AND amount > 0;'
    if (!(Invoke-Query "EXPLAIN ANALYZE $withResidual" | Select-String 'B\+ Tree Scan.*index_probes=5 decoded_rows=6')) {
        throw 'Expected row-level lookup for a filter needing another column.'
    }
    Invoke-Query 'INSERT INTO orders VALUES (5001, 400);'
    Invoke-Query 'UPDATE orders SET id = 5004 WHERE id = 5001 AND amount = 100;'
    Invoke-Query 'DELETE FROM orders WHERE id = 5001 AND amount = 200;'
    $indexed = Invoke-Query $query
    $sequential = Invoke-Query $query -NoIndex
    if (($indexed -join '|') -ne ($sequential -join '|') -or $indexed[-1] -ne "4`t15403") {
        throw 'Expected both plans to return 4 and 15403 after the modifications.'
    }
    $modifiedPlan = Invoke-Query "EXPLAIN ANALYZE $query"
    if (!($modifiedPlan | Select-String 'B\+ Tree Scan')) {
        throw 'Expected the index to remain usable after the modifications.'
    }
    $indexed
    $modifiedPlan
    $moved = 'SELECT id, amount FROM orders WHERE id = 5004 AND amount = 100;'
    if ((Invoke-Query $moved)[-1] -ne "5004`t100") { throw 'Updated index key is missing.' }
    $old = 'SELECT COUNT(*) FROM orders WHERE id = 5001;'
    if ((Invoke-Query $old)[-1] -ne '2') { throw 'Covered scan returned a removed key version.' }
    Invoke-Query 'BEGIN; DELETE FROM orders WHERE id = 5004; ROLLBACK;'
    if ((Invoke-Query $moved)[-1] -ne "5004`t100") { throw 'Rollback lost the updated record.' }
    "Demo database directory: $database"
} finally {
    Pop-Location
}
