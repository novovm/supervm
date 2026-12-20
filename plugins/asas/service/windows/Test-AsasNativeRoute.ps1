# Exercise the launcher's real event loop without starting or configuring a node.
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$adapter = [guid]::NewGuid()
$timeouts = [Collections.Generic.List[int]]::new()
function Get-NetAdapter {
    param([switch]$Physical)
    if ($timeouts.Count -gt 0) {
        [pscustomobject]@{InterfaceGuid=$adapter.ToString('B');Status='Up';ifIndex=1}
    }
}
function Get-NetIPAddress {
    param($InterfaceIndex,$AddressFamily,$ErrorAction)
    [pscustomobject]@{AddressState='Preferred';IPAddress='fe80::1';SuffixOrigin='Link'}
    if ($timeouts.Count -ge 8) {
        [pscustomobject]@{AddressState='Preferred';IPAddress='2001:db8::1';SuffixOrigin='Link'}
        [pscustomobject]@{AddressState='Preferred';IPAddress='2600::2';SuffixOrigin='Random'}
        [pscustomobject]@{AddressState='Preferred';IPAddress='2600::3';SuffixOrigin='Dhcp'}
    }
}
function Wait-Event {
    param([int]$Timeout)
    if (!$Timeout) { throw 'Indefinite wait without an eligible address' }
    if ($timeouts.Count -ge 8) { throw 'Missed address recovery' }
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
    # Stop at the native command boundary. Reject relative paths just like the CLI.
    $probe = Join-Path $root 'policy-check.ps1'
    [IO.File]::WriteAllText($probe, @'
if ($args.Count -ne 3 -or $args[0] -ne '--set-self-owned-native') { throw 'Unexpected native call' }
foreach ($path in $args[1..2]) {
    if (![IO.Path]::IsPathRooted($path) -or !(Test-Path -LiteralPath $path)) { throw 'Expected absolute CLI path' }
}
throw 'Finished route observation'
'@)
    Push-Location -LiteralPath $root
    try {
        & "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable $probe -Root '.' -AdapterId $adapter -Port 12345
        throw 'Launcher ended unexpectedly'
    } catch {
        if ($_.Exception.Message -ne 'Finished route observation') { throw }
    } finally { Pop-Location }
    if (($timeouts -join ',') -ne '2,4,8,16,32,60,60,60') { throw "Incorrect backoff: $timeouts" }
    $spec = Get-Content -LiteralPath (Join-Path $root 'native-listener.json') -Raw | ConvertFrom-Json
    if ($spec.listen -ne '[2600::3]:12345' -or $spec.advertised -ne $spec.listen) { throw 'Wrong recovered address' }
    $lines = @(Get-Content (Join-Path $root 'diagnostics/native-address.log'))
    if ($lines.Count -ne 1 -or $lines[0] -notmatch 'waiting for eligible IPv6') { throw 'Incorrect waiting log' }
    'Missing adapter, link-local retry and recovery to absolute listener policy passed'
} finally {
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
