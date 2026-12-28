$errors=$null
$ErrorActionPreference = 'Stop'
$source = Join-Path $PSScriptRoot 'Start-AsasNativeRoute.ps1'
$tree = [Management.Automation.Language.Parser]::ParseFile($source,[ref]$null,[ref]$errors)
if ($errors) { throw $errors[0] }
$fn = $tree.Find({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Restore-BrokerLock'},$true)
. ([scriptblock]::Create($fn.Extent.Text))
$watch = $tree.Find({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Test-BrokerGone'},$true)
. ([scriptblock]::Create($watch.Extent.Text))
$dir = [IO.Directory]::CreateDirectory((Join-Path $env:TEMP ([guid]::NewGuid().ToString()))).FullName
$path = Join-Path $dir 'owner.lock'
try {
    if ((Test-BrokerGone $path $false) -or !(Test-BrokerGone $path $true)) { throw 'startup' }
    if (!(Restore-BrokerLock $path)) { throw 'clean' }
    [IO.File]::WriteAllText($path,'{"pid":'+$PID+'}')
    if ((Test-BrokerGone $path $true) -or (Restore-BrokerLock $path)) { throw 'live' }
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
    Get-ChildItem $dir -Filter 'owner.lock*' -File | Remove-Item
    Remove-Item -LiteralPath $dir
}
