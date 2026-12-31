# Exercise the launcher's real event loop without starting or configuring a node.
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$adapter = [guid]::NewGuid()
$alternate = [guid]::NewGuid()
$alternateReady = $true
$timeouts = [Collections.Generic.List[int]]::new()
$ipv4Only = $false
$reservedV6 = $false
$providerFailure = $false
function Get-CimInstance {
    param($Namespace,$ClassName,$Filter,$ErrorAction)
    if ($Namespace -ne 'root/StandardCimv2') { throw 'Unexpected namespace' }
    if ($ClassName -eq 'MSFT_NetAdapter' -and $Filter -eq "InterfaceGuid='$($alternate.ToString('B'))' AND HardwareInterface=TRUE AND InterfaceOperationalStatus=1") {
        if ($alternateReady) { [pscustomobject]@{InterfaceIndex=2} }
        return
    }
    if ($ClassName -eq 'MSFT_NetIPAddress' -and $Filter -eq 'InterfaceIndex=2') {
        foreach ($ip in '169.254.2.1','10.2.0.1','10.2.0.2') {
            [pscustomobject]@{AddressFamily=2;AddressState=4;IPAddress=$ip;SuffixOrigin=3;SkipAsSource=($ip -eq '10.2.0.1')}
        }
        return
    }
    if ($ClassName -eq 'MSFT_NetAdapter') {
        if ($Filter -ne "InterfaceGuid='$($adapter.ToString('B'))' AND HardwareInterface=TRUE AND InterfaceOperationalStatus=1") { throw 'Wrong adapter filter' }
        if ($timeouts.Count -gt 0) { [pscustomobject]@{InterfaceIndex=1} }
        return
    }
    if ($ClassName -ne 'MSFT_NetIPAddress' -or $Filter -ne 'InterfaceIndex=1') { throw 'Unexpected address query' }
    if ($providerFailure) { throw 'Provider offline' }
    $currentV4 = if ($pairCheck -and $pairCheck.moved) { '192.168.1.9' } else { '192.168.1.8' }
    foreach ($address in '169.254.1.1','10.1.1.2',$currentV4) {
        [pscustomobject]@{AddressFamily=2;AddressState=4;IPAddress=$address;SuffixOrigin=3;SkipAsSource=($address -eq '10.1.1.2')}
    }
    [pscustomobject]@{AddressFamily=2;AddressState=3;SkipAsSource=$false;IPAddress='10.1.1.3';SuffixOrigin=3}
    [pscustomobject]@{AddressFamily=2;AddressState=4;SkipAsSource=$false;IPAddress='10.1.1.4';SuffixOrigin=5}
    if ($switch -is [hashtable] -and $switch.flap) {
        $switch.flap++
        # The new IPv6 address disappears between selection and recycle.
        if ($switch.flap -eq 3) { return }
    }
    [pscustomobject]@{AddressFamily=23;AddressState=4;SkipAsSource=$false;IPAddress='fe80::1';SuffixOrigin=4}
    if ($reservedV6) {
        foreach ($address in '2001:0db8::1','2001:1ff::1','2002::1','3fff:fff::1','2600::5%1') {
            [pscustomobject]@{AddressFamily=23;AddressState=4;SkipAsSource=$false;IPAddress=$address;SuffixOrigin=3}
        }
    }
    if ($timeouts.Count -ge 8 -and !$ipv4Only) {
        [pscustomobject]@{AddressFamily=23;AddressState=4;SkipAsSource=$false;IPAddress='2001:db8::1';SuffixOrigin=4}
        [pscustomobject]@{AddressFamily=23;AddressState=4;SkipAsSource=$false;IPAddress='2600::2';SuffixOrigin=5}
        [pscustomobject]@{AddressFamily=23;AddressState=4;SkipAsSource=$false;IPAddress='2600::3';SuffixOrigin=3}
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
    if ($lines.Count -ne 1 -or $lines[0] -notmatch 'waiting for eligible address') { throw 'Incorrect waiting log' }
    $ipv4Only = $true
    $socketOwner = 0
    function Get-NetUDPEndpoint {
        if ($socketOwner -lt 0) { throw 'No access' }
        [pscustomobject]@{LocalAddress='192.168.1.9';LocalPort=12345;OwningProcess=1}
        [pscustomobject]@{LocalAddress='192.168.1.8';LocalPort=12346;OwningProcess=1}
        if ($socketOwner) {
            [pscustomobject]@{LocalAddress='192.168.1.8';LocalPort=12345;OwningProcess=$socketOwner}
        }
    }
    function Get-NetFirewallApplicationFilter {
        param($PolicyStore,$Program,$ErrorAction)
        if ($PolicyStore -ne 'ActiveStore' -or $Program -ne $probe) { throw 'Unexpected policy query' }
        $Program
    }
    function Get-NetFirewallRule {
        process {
            foreach ($action in 'Block','Allow') {
                [pscustomobject]@{Enabled='True';Direction='Inbound';Action=$action}
            }
        }
    }
    function Get-NetFirewallPortFilter {
        process {
            [pscustomobject]@{Protocol='UDP';LocalPort='Any'}
            [pscustomobject]@{Protocol='UDP';LocalPort='12340-12350'}
            [pscustomobject]@{Protocol='17';LocalPort=@('22','12345-12350')}
            [pscustomobject]@{Protocol='Any';LocalPort='22, 12340-12345'}
            [pscustomobject]@{Protocol='UDP';LocalPort='12345'}
            [pscustomobject]@{Protocol='UDP';LocalPort='12346-12349'}
            [pscustomobject]@{Protocol='UDP';LocalPort='12340-12344'}
            [pscustomobject]@{Protocol='TCP';LocalPort='Any'}
            [pscustomobject]@{Protocol='UDP';LocalPort='12346'}
        }
    }
    function Read-TestRoute {
        param([switch]$Dynamic)
        function Get-Process {
            param($Id)
            if ($Id -eq 1) { return [pscustomobject]@{Path=$probe} }
            [pscustomobject]@{Path='other.exe'}
        }
        if ($Dynamic) {
            return (& "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable $probe -Root $root -AdapterId $adapter -InspectOnly)
        }
        & "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable $probe -Root $root -AdapterId $adapter -Port 12345 -InspectOnly
    }
    [IO.File]::WriteAllText((Join-Path $root 'novonet/node.json'),(@{root=$root} | ConvertTo-Json))
    if ((Read-TestRoute).endpoint) { throw 'Unexpected fallback without discovery' }
    [IO.File]::WriteAllText((Join-Path $root 'asas-discovery.json'),'{}')
    if ((Read-TestRoute).endpoint -ne '192.168.1.8:12345') { throw 'Incorrect IPv4 fallback' }
    $providerFailure = $true
    if ((Read-TestRoute).endpoint) { throw 'Reused stale address after provider failure' }
    $providerFailure = $false
    if ((Read-TestRoute).endpoint -ne '192.168.1.8:12345') { throw 'No recovery after provider failure' }
    'Provider recovery, deprecated, random and skipped sources checked'
    $reservedV6 = $true
    if ((Read-TestRoute).endpoint -ne '192.168.1.8:12345') { throw 'Unusable IPv6 shadowed IPv4' }
    $reservedV6 = $false
    $installed = Join-Path $root 'Start-AsasNativeRoute.ps1'
    if ($null -ne (Read-TestRoute).rootLauncherMatches) { throw 'Missing launcher reported as verified' }
    [IO.File]::WriteAllText($installed,'throw "Never execute installed script during inspection"')
    if ((Read-TestRoute).rootLauncherMatches -ne $false) { throw 'Stale launcher missed' }
    Copy-Item -LiteralPath "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Destination $installed -Force
    if ((Read-TestRoute).rootLauncherMatches -ne $true) { throw 'Identical launcher mismatch' }
    if ((Read-TestRoute).selectedListenerOwned -ne $false) { throw 'Address without listener' }
    if ((Read-TestRoute -Dynamic).endpoint -ne '192.168.1.8:12346') { throw 'Dynamic listener missing' }
    $socketOwner = 2
    if ((Read-TestRoute).selectedListenerOwned -ne $false) { throw 'Wrong UDP owner' }
    $socketOwner = 1
    if ((Read-TestRoute).selectedListenerOwned -ne $true) { throw 'Missing live listener' }
    $socketOwner = -1
    if ($null -ne (Read-TestRoute).selectedListenerOwned) { throw 'Inaccessible sockets misreported' }
    if ((Read-TestRoute).programUdpBlockCandidates -ne 5) { throw 'Incorrect program UDP block coverage' }
    function Get-NetFirewallApplicationFilter { throw 'Policy unavailable' }
    if ($null -ne (Read-TestRoute).programUdpBlockCandidates) { throw 'Unknown policy reported as clear' }
    $taskFile = Join-Path $root 'tasks/tasks/route-test.json'
    foreach ($json in '{"status":"running"}','{"status":"needs_recovery"}','{"status":','{"status":["completed"]}','{}') {
        [IO.File]::WriteAllText($taskFile,$json)
        if ((Read-TestRoute).idle) { throw 'Route recycle allowed for unfinished or unreadable task' }
    }
    foreach ($status in 'completed','failed','cancelled') {
        [IO.File]::WriteAllText($taskFile,(@{status=$status} | ConvertTo-Json))
        if (!(Read-TestRoute).idle) { throw "Route blocked after $status" }
    }
    'Task protection and terminal status checks passed'
    $ipv4Only = $false
    if ((Read-TestRoute).endpoint -ne '[2600::3]:12345') { throw 'IPv6 preference lost' }
    if ((Read-TestRoute).pairedIPv4Candidate) { throw 'Unexpected second socket for fixed port' }
    $choice = Join-Path $root 'paired-ipv4-adapter.txt'
    function Read-Alternate {
        & "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable $probe -Root $root -AdapterId $adapter -AlternateIPv4AdapterId $alternate -InspectOnly
    }
    [IO.File]::WriteAllText($choice,$alternate.ToString())
    if ((Read-TestRoute -Dynamic).pairedIPv4Candidate -ne '192.168.1.8') { throw 'Alternate not enabled' }
    $selected = Read-Alternate
    if ($selected.endpoint -ne '[2600::3]:0' -or $selected.pairedIPv4Candidate -ne '10.2.0.2') { throw 'Wrong alternate' }
    $alternateReady = $false
    if ((Read-Alternate).pairedIPv4Candidate -ne '192.168.1.8') { throw 'Missing original fallback' }
    $alternateReady = $true
    [IO.File]::WriteAllText($choice,[guid]::NewGuid().ToString())
    if ((Read-Alternate).pairedIPv4Candidate -ne '192.168.1.8') { throw 'Unapproved interface' }
    [IO.File]::Delete($choice)
    'Explicit paired adapter selection and fallback passed'
    $dual = Read-TestRoute -Dynamic
    if ($dual.endpoint -ne '[2600::3]:0' -or $dual.pairedIPv4Candidate -ne '192.168.1.8') {
        throw 'Dual-stack launcher missed the same physical IPv4 interface'
    }
    try {
        & "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable $probe -Root $root -AdapterId $adapter
        throw 'Unexpected dual-stack launch'
    } catch {
        if ($_.Exception.Message -ne 'Finished route observation') { throw }
    }
    $spec = Get-Content -LiteralPath (Join-Path $root 'native-listener.json') -Raw | ConvertFrom-Json
    if ($spec.listen -ne '[2600::3]:0' -or $spec.advertised -ne $spec.listen -or
        $spec.paired_ipv4 -ne '192.168.1.8') { throw 'Private IPv4 must not replace the advertised route' }
    'Paired IPv4 selected alongside public IPv6 for dynamic ASAS sockets'
    'Discovery-gated IPv4 fallback and IPv6 preference passed'
    'Missing adapter, link-local retry and recovery to absolute listener policy passed'

    if ($IsWindows) {
        $pairCheck = @{ moved=$false; calls=0; peer=$null }
        [IO.File]::WriteAllText($probe,'exit 0')
        $beforePipe = $env:NOVONET_ASAS_PAIRED_PIPE
        function Start-Process {
            if ($pairCheck.peer) { throw 'Replaced listener during paired update' }
            $pairCheck.peer = [IO.Pipes.NamedPipeClientStream]::new('.', "novonet-asas-$env:NOVONET_ASAS_PAIRED_PIPE",[IO.Pipes.PipeDirection]::InOut,[IO.Pipes.PipeOptions]::Asynchronous)
            $pairCheck.peer.Connect(2000)
            $pairCheck.wire = [byte[]]::new(8)
            $pairCheck.read = $pairCheck.peer.ReadExactlyAsync([Memory[byte]]::new($pairCheck.wire)).AsTask()
            $pairCheck.reply = $pairCheck.peer.WriteAsync([byte[]]@(0,1),0,2)
            $pairCheck.process = Microsoft.PowerShell.Management\Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile -Command Start-Sleep -Seconds 20' -WindowStyle Hidden -PassThru
            Get-Process -Id $pairCheck.process.Id
        }
        function Wait-Event {
            param([int]$Timeout)
            if ($child.HasExited) { throw 'Child stopped during paired update' }
            $pairCheck.calls++
            if ($pairCheck.calls -eq 1) {
                if (!$pairWait.Wait(2000)) { throw 'No control pipe' }
                $pairCheck.moved = $true
                return New-Event -SourceIdentifier asas.ip
            }
            if ($pairCheck.calls -eq 2) {
                if ($boundV4 -ne '192.168.1.8' -or !$pending) { throw 'Failed bind replaced the previous listener' }
                return
            }
            if ($pending -or $boundV4 -ne '192.168.1.9') { throw 'Missing successful rebind' }
            if (!$pairCheck.reply.Wait(2000)) { throw 'Reply not received' }
            if (!$pairCheck.read.Wait(2000)) { throw 'Control frame not received' }
            $wire = $pairCheck.wire
            if (($wire -join '.') -ne '192.168.1.9.192.168.1.9') { throw 'Wrong paired address bytes' }
            throw 'Paired update observed'
        }
        try {
            & "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable $probe -Root $root -AdapterId $adapter
            throw 'Expected paired update'
        } catch {
            if ($_.Exception.Message -ne 'Paired update observed') { throw }
        } finally {
            if ($pairCheck.peer) { $pairCheck.peer.Dispose() }
            if ($pairCheck.process) {
                if (!$pairCheck.process.HasExited) { $pairCheck.process.Kill(); $pairCheck.process.WaitForExit() }
                $pairCheck.process.Dispose()
            }
            $pairCheck = $null
        }
        if ($beforePipe -ne $env:NOVONET_ASAS_PAIRED_PIPE) { throw 'Launcher environment leaked' }
        'Paired control pipe kept the same child through conflict and recovery'
    }

    # Keep a real disposable process alive while suppressing task-file events.
    $switch = @{child=$null; waits=0; flap=0}
    $ipv4Only = $true
    [IO.File]::WriteAllText($taskFile,'{"status":"running"}')
    [IO.File]::WriteAllText($probe, @'
if ($switch.child) { throw 'Replacement requested' }
exit 0
'@)
    function Start-Process {
        if ($switch.child) { throw 'Duplicate launch' }
        $switch.child = Microsoft.PowerShell.Management\Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile -Command Start-Sleep -Seconds 15' -WindowStyle Hidden -PassThru
        $switch.child
    }
    function Wait-Event {
        param([int]$Timeout)
        if ($switch.child.HasExited) { throw 'Listener interrupted while running' }
        $switch.waits++
        if ($switch.waits -eq 1) {
            if ($files.EnableRaisingEvents) { throw 'Stable route watching task writes' }
            $script:ipv4Only = $false
            $null = New-Event -SourceIdentifier asas.ip
            $null = New-Event -SourceIdentifier asas.Changed
            return New-Event -SourceIdentifier asas.ip
        }
        if (!$files.EnableRaisingEvents) { throw 'Pending route missed task watcher' }
        if (Get-Event | Where-Object SourceIdentifier -in 'asas.ip','asas.Changed') { throw 'Unconsumed route burst' }
        if ($switch.waits -eq 3) {
            if (!$Timeout -or $switch.flap -ne 3) { throw 'Lost retry after transient address loss' }
            return
        }
        if ($switch.waits -ne 2 -or $Timeout -ne 2) { throw 'Pending route lost its timed retry' }
        $files.EnableRaisingEvents = $false
        [IO.File]::WriteAllText($taskFile,'{"status":"completed"}')
        $files.EnableRaisingEvents = $true
        $switch.flap = 1
    }
    try {
        & "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable $probe -Root $root -AdapterId $adapter -Port 12345
        throw 'Missing replacement'
    } catch {
        if ($_.Exception.Message -ne 'Replacement requested') { throw }
    }
    $spec = Get-Content -LiteralPath (Join-Path $root 'native-listener.json') -Raw | ConvertFrom-Json
    if ($switch.waits -ne 3 -or $spec.listen -ne '[2600::3]:12345') { throw 'Failed switch after missed event or transient address loss' }
    'Active task survived address change and timed retry recovered after completion'

    # The listener can survive a failed application driver without creating a
    # broker lock. Exercise the real supervisor against a disposable process.
    $switch = @{child=$null; waits=0; flap=0}
    $ipv4Only = $false
    $ownerDir = [IO.Directory]::CreateDirectory((Join-Path $root 'owner')).FullName
    $appReport = Join-Path $ownerDir 'asas-status.json'
    [IO.File]::WriteAllText((Join-Path $root 'novonet/node.json'),(@{root=$ownerDir} | ConvertTo-Json))
    [IO.File]::WriteAllText($taskFile,'{"status":"running"}')
    function Wait-Event {
        param([int]$Timeout)
        $switch.waits++
        if ($switch.child.HasExited) { throw 'Driver recovery interrupted active work' }
        if ($switch.waits -eq 1) {
            $switch.observed = [Diagnostics.Process]::GetProcessById($switch.child.Id)
            [IO.File]::WriteAllText($appReport,'{"version":1,"phase":"failed_closed","remoteRouteReady":false}')
        } elseif ($switch.waits -eq 2) {
            [IO.File]::WriteAllText($taskFile,'{"status":"completed"}')
        } else { throw 'Failed ASAS driver left listening indefinitely' }
    }
    try {
        & "$PSScriptRoot/Start-AsasNativeRoute.ps1" -Executable $probe -Root $root -AdapterId $adapter -Port 12345
        throw 'No recovery after driver failure'
    } catch {
        if ($_.Exception.Message -ne 'Replacement requested') { throw }
    }
    $log = Get-Content -LiteralPath (Join-Path $root 'diagnostics/native-address.log') -Raw
    try {
        if ($switch.waits -ne 2) { throw 'Restart happened before completing work' }
        if (!$switch.observed.HasExited) { throw 'Failed driver process still running' }
        if (!$log.Contains("pid=$($switch.observed.Id) failed_closed")) { throw 'No matching failure record' }
    } finally { if ($switch.observed) { $switch.observed.Dispose() } }
    'Fresh driver failure recovered only after task completion'
} finally {
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
