#requires -Version 7.0
param([switch] $SmokeTest, [switch] $WindowTest)

$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'target/release/datasystem_team.exe'
$demo = 'SELECT id FROM samples WHERE id IN (3, 5001, 9000);'

function Start-Query($Directory, $Sql, [bool] $FullScan = $false) {
    $start = [Diagnostics.ProcessStartInfo]::new($exe)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    if ($FullScan) { $start.ArgumentList.Add('--no-index') }
    $start.ArgumentList.Add('--workbench')
    $start.ArgumentList.Add($Directory)
    $start.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    $start.StandardErrorEncoding = [Text.Encoding]::UTF8
    $process = [Diagnostics.Process]::Start($start)
    $path = [IO.Path]::GetTempFileName()
    $file = [IO.File]::Create($path)
    $result = [pscustomobject]@{
        Process = $process
        Input = $process.StandardInput.WriteAsync($Sql)
        Output = $process.StandardOutput.BaseStream.CopyToAsync($file)
        Error = $process.StandardError.ReadToEndAsync()
        File = $file
        Path = $path
        InputClosed = $false
    }
    $result
}

function Close-Query($Job) {
    if (!$Job.Process.HasExited) { $Job.Process.Kill(); $Job.Process.WaitForExit() }
    try { [void]$Job.Output.GetAwaiter().GetResult() } catch {}
    $Job.File.Dispose()
    $Job.Process.Dispose()
    [IO.File]::Delete($Job.Path)
}

function Read-Query($Job) {
    if (!$Job.InputClosed -and $Job.Input.IsCompleted) {
        try { [void]$Job.Input.GetAwaiter().GetResult() } finally {
            $Job.Process.StandardInput.Close()
            $Job.InputClosed = $true
        }
    }
    if (!$Job.Process.HasExited -or !$Job.Output.IsCompleted -or !$Job.Error.IsCompleted) { return }
    [void]$Job.Output.GetAwaiter().GetResult()
    $Job.File.Dispose()
    $reader = [IO.File]::OpenText($Job.Path)
    try {
        $lines = [Collections.Generic.List[string]]::new()
        while ($lines.Count -lt 502 -and ($line = $reader.ReadLine()) -ne $null) {
            $lines.Add($line)
        }
        [pscustomobject]@{
            Lines = $lines
            Truncated = !$reader.EndOfStream
            Error = $Job.Error.GetAwaiter().GetResult()
            Code = $Job.Process.ExitCode
        }
    } finally { $reader.Dispose() }
}

if (!(Test-Path -LiteralPath $exe)) {
    throw 'Run cargo build --release --locked in the repository first.'
}

if ($SmokeTest) {
    $directory = Join-Path ([IO.Path]::GetTempPath()) ('dbms-gui-smoke-' + [guid]::NewGuid())
    function Check-Query($sql, [bool] $full = $false) {
        $job = Start-Query $directory $sql $full
        try {
            do { $result = Read-Query $job; if (!$result) { Start-Sleep -Milliseconds 25 } } until ($result)
            if ($result.Code) { throw $result.Error }
            $result.Lines
        } finally { Close-Query $job }
    }
    Check-Query 'CREATE TABLE samples (id INT, amount INT);'
    $values = (1..10000 | ForEach-Object { "($_, $_)" }) -join ','
    Check-Query "INSERT INTO samples VALUES $values;"
    Check-Query 'CREATE INDEX samples_id ON samples(id);'
    if ((Check-Query $demo) -join '|' -ne 'RESULT_TABLE|id|3|5001|9000') { throw 'Unexpected result table.' }
    if (!(Check-Query "EXPLAIN ANALYZE $demo" | Select-String 'Index Only Scan')) { throw 'Expected index.' }
    if (!(Check-Query "EXPLAIN ANALYZE $demo" $true | Select-String 'Sequential Scan')) { throw 'Expected full scan.' }
    'Workbench integration passed.'
    return
}

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[Windows.Forms.Application]::EnableVisualStyles()

$form = [Windows.Forms.Form]::new()
$form.Text = 'DataSystem SQL 工作台'
$form.Size = [Drawing.Size]::new(1130, 780)
$form.MinimumSize = [Drawing.Size]::new(900, 650)
$form.StartPosition = 'CenterScreen'
$form.Font = [Drawing.Font]::new('Microsoft YaHei UI', 10)
function Color($hex) { [Drawing.ColorTranslator]::FromHtml($hex) }
$ink = Color '#182439'
$muted = Color '#50617a'
$accent = Color '#2456d3'
$paper = Color '#ffffff'
$canvas = Color '#eef2f8'
$line = Color '#d6dfed'
$form.BackColor = $canvas
$form.ForeColor = $ink

$layout = [Windows.Forms.TableLayoutPanel]::new()
$layout.Dock = 'Fill'
$layout.Padding = [Windows.Forms.Padding]::new(16)
$layout.ColumnCount = 1
$layout.RowCount = 7
foreach ($height in @(72, 46, 42, 48, 30)) {
    [void]$layout.RowStyles.Add([Windows.Forms.RowStyle]::new('Absolute', $height))
}
[void]$layout.RowStyles.Add([Windows.Forms.RowStyle]::new('Percent', 36))
[void]$layout.RowStyles.Add([Windows.Forms.RowStyle]::new('Percent', 64))
$form.Controls.Add($layout)

$header = [Windows.Forms.Panel]::new()
$header.Dock = 'Fill'
$header.BackColor = Color '#162640'
$headerTitle = [Windows.Forms.Label]::new()
$headerTitle.Text = 'DataSystem  /  SQL 工作台'
$headerTitle.AutoSize = $true
$headerTitle.ForeColor = $paper
$headerTitle.Font = [Drawing.Font]::new('Microsoft YaHei UI', 19, [Drawing.FontStyle]::Bold)
$headerTitle.Location = [Drawing.Point]::new(16, 10)
$header.Controls.Add($headerTitle)
$headerCaption = [Windows.Forms.Label]::new()
$headerCaption.Text = '运行查询并比较索引与全表扫描的读页数'
$headerCaption.AutoSize = $true
$headerCaption.ForeColor = Color '#c3d4f0'
$headerCaption.Location = [Drawing.Point]::new(18, 45)
$header.Controls.Add($headerCaption)
$layout.Controls.Add($header, 0, 0)

$toolbar = [Windows.Forms.FlowLayoutPanel]::new()
$toolbar.Dock = 'Fill'
$toolbar.WrapContents = $false
$label = [Windows.Forms.Label]::new()
$label.Text = '数据库目录'
$label.AutoSize = $true
$label.Margin = [Windows.Forms.Padding]::new(3, 8, 6, 0)
$directory = [Windows.Forms.TextBox]::new()
$directory.Width = 470
$directory.Text = Join-Path $PSScriptRoot 'data'
$toolbar.Controls.AddRange(@($label, $directory))
$layout.Controls.Add($toolbar, 0, 2)
$actions = [Windows.Forms.FlowLayoutPanel]::new()
$actions.Dock = 'Fill'
$actions.WrapContents = $false
$layout.Controls.Add($actions, 0, 3)

function New-Button($text, $parent) {
    $button = [Windows.Forms.Button]::new()
    $button.Text = $text
    $button.AutoSize = $true
    $button.Height = 34
    $button.Padding = [Windows.Forms.Padding]::new(8, 0, 8, 0)
    $button.FlatStyle = 'Flat'
    $button.FlatAppearance.BorderColor = $line
    $button.BackColor = $paper
    $button.ForeColor = $ink
    $button.Cursor = [Windows.Forms.Cursors]::Hand
    $parent.Controls.Add($button)
    $button
}
$browse = New-Button '选择目录' $toolbar
$run = New-Button '运行 SQL  ·  Ctrl+Enter' $actions
$compare = New-Button '对照执行计划' $actions
$welcome = [Windows.Forms.FlowLayoutPanel]::new()
$welcome.Dock = 'Fill'
$welcome.WrapContents = $false
$layout.Controls.Add($welcome, 0, 1)
$sample = New-Button '开始演示' $welcome
$sample.BackColor = $accent
$sample.ForeColor = $paper
$sample.FlatAppearance.BorderSize = 0
$guide = [Windows.Forms.Label]::new()
$guide.AutoSize = $true
$guide.ForeColor = $muted
$guide.Margin = [Windows.Forms.Padding]::new(10, 10, 0, 0)
$guide.Text = '首次使用？开始演示，自动准备数据、运行查询并生成对照。'
$welcome.Controls.Add($guide)
$status = [Windows.Forms.Label]::new()
$status.AutoSize = $true
$status.Margin = [Windows.Forms.Padding]::new(10, 9, 0, 0)
$status.Text = '就绪'
$actions.Controls.Add($status)
$status.ForeColor = $muted
$run.BackColor = $accent
$run.ForeColor = $paper
$run.FlatAppearance.BorderSize = 0

$editorTitle = [Windows.Forms.Label]::new()
$editorTitle.Text = 'SQL 编辑器'
$editorTitle.Dock = 'Fill'
$editorTitle.Font = [Drawing.Font]::new('Microsoft YaHei UI', 10, [Drawing.FontStyle]::Bold)
$layout.Controls.Add($editorTitle, 0, 4)

function New-TextArea {
    $box = [Windows.Forms.TextBox]::new()
    $box.Multiline = $true
    $box.ScrollBars = 'Both'
    $box.WordWrap = $false
    $box.Dock = 'Fill'
    $box.BackColor = $paper
    $box.ForeColor = $ink
    $box.BorderStyle = 'FixedSingle'
    $box.Font = [Drawing.Font]::new('Consolas', 11)
    $box
}
$editor = New-TextArea
$editor.AccessibleName = 'SQL 编辑器'
$editor.AcceptsReturn = $true
$editor.AcceptsTab = $true
$editor.Text = $demo
$layout.Controls.Add($editor, 0, 5)
$tabs = [Windows.Forms.TabControl]::new()
$tabs.Dock = 'Fill'
$layout.Controls.Add($tabs, 0, 6)
$resultTab = [Windows.Forms.TabPage]::new('查询结果')
$planTab = [Windows.Forms.TabPage]::new('执行计划')
$logTab = [Windows.Forms.TabPage]::new('消息')
$tabs.TabPages.AddRange(@($resultTab, $planTab, $logTab))

$grid = [Windows.Forms.DataGridView]::new()
$grid.Dock = 'Fill'
$grid.ReadOnly = $true
$grid.AllowUserToAddRows = $false
$grid.AllowUserToDeleteRows = $false
$grid.RowHeadersVisible = $false
$grid.AutoSizeColumnsMode = 'Fill'
$grid.BackgroundColor = $paper
$grid.BorderStyle = 'None'
$grid.GridColor = $line
$grid.EnableHeadersVisualStyles = $false
$grid.ColumnHeadersDefaultCellStyle.BackColor = Color '#dfe9fb'
$grid.ColumnHeadersDefaultCellStyle.ForeColor = $ink
$grid.ColumnHeadersHeight = 34
$grid.RowTemplate.Height = 28
$grid.AlternatingRowsDefaultCellStyle.BackColor = Color '#f3f7ff'
$resultTab.Controls.Add($grid)
$log = New-TextArea
$log.ReadOnly = $true
$logTab.Controls.Add($log)
$plans = [Windows.Forms.TableLayoutPanel]::new()
$plans.Dock = 'Fill'
$plans.ColumnCount = 2
$plans.RowCount = 3
[void]$plans.ColumnStyles.Add([Windows.Forms.ColumnStyle]::new('Percent', 50))
[void]$plans.ColumnStyles.Add([Windows.Forms.ColumnStyle]::new('Percent', 50))
[void]$plans.RowStyles.Add([Windows.Forms.RowStyle]::new('Absolute', 26))
[void]$plans.RowStyles.Add([Windows.Forms.RowStyle]::new('Absolute', 34))
[void]$plans.RowStyles.Add([Windows.Forms.RowStyle]::new('Percent', 100))
$planTab.Controls.Add($plans)
$metrics = @(0, 1 | ForEach-Object {
    $metric = [Windows.Forms.Label]::new()
    $metric.Dock = 'Fill'
    $metric.ForeColor = $accent
    $metric.BackColor = Color '#e7efff'
    $metric.TextAlign = 'MiddleLeft'
    $plans.Controls.Add($metric, $_, 1)
    $metric
})
$planBoxes = @(0, 1 | ForEach-Object {
    $title = [Windows.Forms.Label]::new()
    $title.Text = @('自动索引', '强制全表扫描')[$_]
    $title.Dock = 'Fill'
    $plans.Controls.Add($title, $_, 0)
    $box = New-TextArea
    $box.ReadOnly = $true
    $box.WordWrap = $true
    $box.ScrollBars = 'Vertical'
    $plans.Controls.Add($box, $_, 2)
    $box
})

$state = @{ Job = $null; Queue = [Collections.Generic.Queue[object]]::new(); Item = $null }
$controls = @($run, $compare, $sample, $browse, $directory)
function Set-Busy([bool] $busy) {
    foreach ($control in $controls) { $control.Enabled = !$busy }
}
function Next-Query {
    if ($state.Queue.Count -eq 0) {
        Set-Busy $false
        return
    }
    $state.Item = $state.Queue.Dequeue()
    $state.Job = Start-Query $directory.Text $state.Item.Sql ($state.Item.Mode -eq 'full')
    $status.Text = '执行中…'
}
function Show-Failure($message) {
    $state.Queue.Clear()
    $log.Text = $message
    $tabs.SelectedTab = $logTab
    $status.Text = '执行失败'
    Set-Busy $false
}
function Begin-Queries($items) {
    if ($state.Job) { return }
    try {
        if ([string]::IsNullOrWhiteSpace($directory.Text)) { throw '请选择数据库目录。' }
        foreach ($item in $items) { $state.Queue.Enqueue($item) }
        Set-Busy $true
        Next-Query
    } catch { Show-Failure $_.ToString() }
}
$timer = [Windows.Forms.Timer]::new()
$timer.Interval = 60
$timer.Add_Tick({
    if (!$state.Job) { return }
    try {
        $result = Read-Query $state.Job
        if (!$result) { return }
        Close-Query $state.Job
        $state.Job = $null
        if ($result.Code) { throw $result.Error }
        $lines = $result.Lines
        switch ($state.Item.Mode) {
            { $_ -in 'auto', 'full' } {
                $planBoxes[[int]($_ -eq 'full')].Text = $lines -join [Environment]::NewLine
                $slot = [int]($_ -eq 'full')
                $dataPages = 0
                $indexPages = 0
                $decoded = 0
                foreach ($entry in $lines) {
                    if ($entry -match 'data_pages=(\d+) index_pages=(\d+).*decoded_rows=(\d+)') {
                        $dataPages += [long]$Matches[1]
                        $indexPages += [long]$Matches[2]
                        $decoded += [long]$Matches[3]
                    }
                }
                $metrics[$slot].Text = "  数据页 $dataPages     索引页 $indexPages     解码行 $decoded"
                if (!$state.Item.Quiet) { $tabs.SelectedTab = $planTab }
            }
            'run' {
                if ($lines.Count -ge 2 -and $lines[0] -eq 'RESULT_TABLE') {
                    $grid.Rows.Clear()
                    $grid.Columns.Clear()
                    foreach ($heading in $lines[1].Split([char]9)) {
                        [void]$grid.Columns.Add("c$($grid.Columns.Count)", $heading)
                    }
                    for ($i = 2; $i -lt $lines.Count; $i++) {
                        [void]$grid.Rows.Add([object[]]$lines[$i].Split([char]9))
                    }
                    $tabs.SelectedTab = $resultTab
                    $status.Text = if ($result.Truncated) { '已显示前 500 行' } else { "返回 $($grid.Rows.Count) 行" }
                } else {
                    $log.Text = ($lines -join [Environment]::NewLine) + $result.Error
                    $tabs.SelectedTab = $logTab
                    $status.Text = '执行完成'
                }
            }
        }
        if ($state.Item.Mode -eq 'full') {
            $status.Text = if ($state.Item.Quiet) { '演示完成 · 可查看执行计划' } else { '对照完成' }
        }
        Next-Query
    } catch {
        if ($state.Job) { Close-Query $state.Job; $state.Job = $null }
        Show-Failure $_.ToString()
    }
})
$run.Add_Click({ Begin-Queries @(@{Mode='run'; Sql=$editor.Text}) })
$editor.Add_KeyDown({
    if ($_.Control -and $_.KeyCode -eq 'Enter' -and $run.Enabled) {
        $_.SuppressKeyPress = $true
        $run.PerformClick()
    }
})
$compare.Add_Click({
    if ($state.Job) { return }
    foreach ($box in $planBoxes) { $box.Clear() }
    foreach ($metric in $metrics) { $metric.Text = '' }
    Begin-Queries @(@{Mode='auto'; Sql="EXPLAIN ANALYZE $($editor.Text)"}, @{Mode='full'; Sql="EXPLAIN ANALYZE $($editor.Text)"})
})
$browse.Add_Click({
    $picker = [Windows.Forms.FolderBrowserDialog]::new()
    try {
        if ($picker.ShowDialog($form) -eq 'OK') { $directory.Text = $picker.SelectedPath }
    } finally { $picker.Dispose() }
})
$sample.Add_Click({
    if ($state.Job) { return }
    $directory.Text = Join-Path ([IO.Path]::GetTempPath()) ('datasystem-demo-' + [guid]::NewGuid())
    $values = (1..10000 | ForEach-Object { "($_, $_)" }) -join ','
    $editor.Text = $demo
    Begin-Queries @(
        @{Mode='setup'; Sql='CREATE TABLE samples (id INT, amount INT);'},
        @{Mode='setup'; Sql="INSERT INTO samples VALUES $values;"},
        @{Mode='setup'; Sql='CREATE INDEX samples_id ON samples(id);'},
        @{Mode='run'; Sql=$demo},
        @{Mode='auto'; Sql="EXPLAIN ANALYZE $demo"; Quiet=$true},
        @{Mode='full'; Sql="EXPLAIN ANALYZE $demo"; Quiet=$true}
    )
})
$form.Add_FormClosed({ $timer.Stop(); if ($state.Job) { Close-Query $state.Job } })
$timer.Start()
if ($WindowTest) {
    $check = [Windows.Forms.Timer]::new()
    $check.Interval = 100
    $test = @{ Stage = 0; Error = 'Window test timed out.'; Deadline = [DateTime]::UtcNow.AddSeconds(20) }
    $check.Add_Tick({
        if ([DateTime]::UtcNow -gt $test.Deadline -or $status.Text -eq '执行失败') {
            if ($log.Text) { $test.Error = $log.Text }
            $form.Close()
        } elseif ($test.Stage -eq 0) {
            $test.Stage = 1
            $sample.PerformClick()
        } elseif ($test.Stage -eq 1 -and $run.Enabled) {
            if ($grid.Rows.Count -ne 3 -or [string]$grid.Rows[1].Cells[0].Value -ne '5001') {
                $test.Error = 'Unexpected result grid.'
                $form.Close()
            } else {
                $test.Stage = 2
                $compare.PerformClick()
            }
        } elseif ($test.Stage -eq 2 -and $run.Enabled) {
            $test.Error = if ($planBoxes[0].Text -match 'Index Only Scan' -and
                $planBoxes[1].Text -match 'Sequential Scan' -and $metrics[0].Text -match '数据页 0') { $null } else { 'Unexpected plan panes.' }
            $form.Close()
        }
    })
    $check.Start()
}
[void]$form.ShowDialog()
if ($WindowTest) {
    $check.Dispose()
    if ($test.Error) { throw $test.Error }
    'Workbench window and controls passed.'
}
