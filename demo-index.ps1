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
    "Demo database directory: $database"
} finally {
    Pop-Location
}
