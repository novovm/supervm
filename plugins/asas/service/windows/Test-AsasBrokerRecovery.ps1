$errors=$null
$ErrorActionPreference = 'Stop'
$source = Join-Path $PSScriptRoot 'Start-AsasNativeRoute.ps1'
$tree = [Management.Automation.Language.Parser]::ParseFile($source,[ref]$null,[ref]$errors)
if ($errors) { throw $errors[0] }
$fn = $tree.Find({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Restore-BrokerLock'},$true)
. ([scriptblock]::Create($fn.Extent.Text))
$watch = $tree.Find({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Test-BrokerGone'},$true)
. ([scriptblock]::Create($watch.Extent.Text))
foreach ($name in 'Read-BrokerPid','Get-BrokerProcess','Get-AsasFailure','Get-RouteRecoveryReason','Test-RouteIdle') {
    $fn = $tree.Find({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq $name},$true)
    . ([scriptblock]::Create($fn.Extent.Text))
}
$dir = [IO.Directory]::CreateDirectory((Join-Path $env:TEMP ([guid]::NewGuid().ToString()))).FullName
$path = Join-Path $dir 'owner.lock'
$report = Join-Path $dir 'asas-status.json'
$tasks = [IO.Directory]::CreateDirectory((Join-Path $dir 'tasks')).FullName
$jobFile = Join-Path $tasks 'active.json'
try {
    if ((Test-BrokerGone $path $false) -or !(Test-BrokerGone $path $true)) { throw 'startup' }
    if (!(Restore-BrokerLock $path)) { throw 'clean' }
    [IO.File]::WriteAllText($path,'{"pid":'+$PID+'}')
    if ((Test-BrokerGone $path $true) -or (Restore-BrokerLock $path)) { throw 'live' }
    $writer = [IO.File]::Open($path,'Open','Write','ReadWrite, Delete')
    try {
        $live = Get-BrokerProcess $path
        if (!$live -or $live.Id -ne $PID -or (Test-BrokerGone $path $true) -or (Restore-BrokerLock $path)) {
            throw 'live writer must remain observable and exclusively owned'
        }
        if (Get-RouteRecoveryReason $report ([datetime]::UtcNow) "$path.missing" $true $live) {
            throw 'lock disappearance alone must not recycle a known running broker'
        }
        $live.Dispose()
    } finally { $writer.Dispose() }
    $started = [datetime]::UtcNow.AddMinutes(-1)
    foreach ($body in @(
        '{',
        '{"version":1,"phase":"native_route_bound","remoteRouteReady":true}',
        '{"version":1,"phase":"failed_closed","remoteRouteReady":true}',
        '{"version":1,"phase":"failed_closed"}',
        '{"version":true,"phase":"failed_closed","remoteRouteReady":false}',
        '{"version":1,"phase":"stopped","remoteRouteReady":false}',
        '{"version":1,"phase":"local_worker_ready","remoteRouteReady":false}'
    )) {
        [IO.File]::WriteAllText($report,$body)
        if (Get-RouteRecoveryReason $report $started $path $true) { throw 'invalid recovery trigger' }
    }
    foreach ($phase in 'failed_closed','route_unavailable') {
        [IO.File]::WriteAllText($report,'{"version":1,"phase":"'+$phase+'","remoteRouteReady":false}')
        $stamp = [IO.File]::GetLastWriteTimeUtc($report)
        if (Get-RouteRecoveryReason $report $stamp $path $true) { throw 'stale report' }
        foreach ($state in 'running','queued','unknown') {
            [IO.File]::WriteAllText($jobFile,'{"status":"'+$state+'"}')
            if (Get-RouteRecoveryReason $report $started $path $true) { throw 'busy recovery' }
        }
        [IO.File]::WriteAllText($jobFile,'{')
        if (Get-RouteRecoveryReason $report $started $path $true) { throw 'unreadable task' }
        [IO.File]::WriteAllText($jobFile,'{"status":"completed"}')
        if ((Get-RouteRecoveryReason $report $started $path $true) -cne $phase) { throw 'idle driver failure missed' }
    }
    'live broker with failed driver, stale, malformed, busy and healthy reports PASS'
    $proc = Start-Process powershell.exe -ArgumentList '-NoProfile -Command exit' -WindowStyle Hidden -PassThru -Wait
    $data = '{"pid":'+$proc.Id+'}'
    [IO.File]::WriteAllText($path,$data)
    if (!(Test-BrokerGone $path $true)) { throw 'dead worker' }
    $f = [IO.File]::OpenRead($path)
    try { if (Restore-BrokerLock $path) { throw 'held' } } finally { $f.Dispose() }
    if (!(Restore-BrokerLock $path) -or (Test-Path $path)) { throw 'orphan' }
    $copy = Get-ChildItem $dir -Filter 'owner.lock.orphan-*'
    if ([IO.File]::ReadAllText($copy.FullName) -cne $data) { throw 'archive' }
    [IO.File]::WriteAllText($path,'{}')
    try { Restore-BrokerLock $path; throw 'accepted' } catch { if ($_.Exception.Message -ne 'Invalid lock owner') { throw } }
    'clean live held orphan archive invalid PASS'
} finally {
    foreach ($file in $report,$jobFile) { if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file } }
    Remove-Item -LiteralPath $tasks
    Get-ChildItem $dir -Filter 'owner.lock*' -File | Remove-Item
    Remove-Item -LiteralPath $dir
}
