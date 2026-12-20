# Exercise the launcher's real event loop without starting or configuring a node.
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$adapter = [guid]::NewGuid()
$timeouts = [Collections.Generic.List[int]]::new()
function Get-NetAdapter {
    param([switch]$Physical)
    if ($timeouts.Count -ge 8) { throw 'Finished route observation' }
    if ($timeouts.Count -gt 0) {
        [pscustomobject]@{InterfaceGuid=$adapter.ToString('B');Status='Up';ifIndex=1}
    }
}
function Get-NetIPAddress {
    param($InterfaceIndex,$AddressFamily,$ErrorAction)
    [pscustomobject]@{AddressState='Preferred';IPAddress='fe80::1';SuffixOrigin='Link'}
}
function Wait-Event {
    param([int]$Timeout)
    if (!$Timeout) { throw 'Indefinite wait without an eligible address' }
    if (!$timeouts.Count) {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $signal = Microsoft.PowerShell.Utility\Wait-Event -Timeout $Timeout
        if ($signal) { return $signal }
        if ($timer.ElapsedMilliseconds -lt 1800) { throw 'Initial retry spun without waiting' }
    }
    $timeouts.Add($Timeout)
}
try {
    foreach ($dir in 'novonet','tasks/tasks','diagnostics') {
        [void][IO.Directory]::CreateDirectory((Join-Path $root $dir))
    }
    [IO.File]::WriteAllText((Join-Path $root 'novonet/node.json'),'{}')
    try {
        & "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable (Join-Path $root 'novonet/node.json') -Root $root -AdapterId $adapter -Port 12345
        throw 'Launcher ended unexpectedly'
    } catch {
        if ($_.Exception.Message -ne 'Finished route observation') { throw }
    }
    if (($timeouts -join ',') -ne '2,4,8,16,32,60,60,60') { throw "Incorrect backoff: $timeouts" }
    if (Test-Path (Join-Path $root 'native-listener.json')) { throw 'Unexpected listener configuration' }
    $lines = @(Get-Content (Join-Path $root 'diagnostics/native-address.log'))
    if ($lines.Count -ne 1 -or $lines[0] -notmatch 'waiting for eligible IPv6') { throw 'Incorrect waiting log' }
    'Missing adapter and link-local address retry passed'
} finally {
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
