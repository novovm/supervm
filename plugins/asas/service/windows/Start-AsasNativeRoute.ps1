# Run under the existing ASAS profile. Never grant the worker firewall privileges.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Root,
    [Parameter(Mandatory)][guid]$AdapterId,
    [ValidateRange(0,65535)][int]$Port = 0,
    [guid]$AlternateIPv4AdapterId,
    [switch]$Managed,
    [switch]$InspectOnly
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path -LiteralPath $Root).ProviderPath
$exe = (Resolve-Path -LiteralPath $Executable).Path
$config = (Resolve-Path -LiteralPath (Join-Path $Root 'novonet/node.json')).Path
$tasks = (Resolve-Path -LiteralPath (Join-Path $Root 'tasks/tasks')).Path
$logs = (Resolve-Path -LiteralPath (Join-Path $Root 'diagnostics')).Path
$policy = Join-Path $Root 'native-listener.json'

# Match the IPv6 exclusions in endpoint_observation::is_public_observed_endpoint_v2.
# IPv4 can still bind locally for authenticated NAT observation.
function Test-PublicRouteV6([ipaddress]$Address) {
    if ($Address.AddressFamily -ne 'InterNetworkV6' -or $Address.ScopeId -ne 0) { return $false }
    $bytes = $Address.GetAddressBytes()
    $first = 256 * $bytes[0] + $bytes[1]
    $second = 256 * $bytes[2] + $bytes[3]
    return $first -ge 0x2000 -and $first -le 0x3fff -and $first -ne 0x2002 -and
        !($first -eq 0x2001 -and ($second -lt 0x0200 -or $second -eq 0x0db8)) -and
        !($first -eq 0x3fff -and $second -lt 0x1000)
}

# An explicit second physical NIC can carry the paired UDP socket. The
# selector contains no address and cannot enroll an arbitrary interface.
$selection = Join-Path $Root 'paired-ipv4-adapter.txt'
function Get-RouteEndpoint {
    $script:tentative = $false
    $script:pairedIPv4 = $null
    # Query the same StandardCimv2 providers directly. Resolve both families
    # from one snapshot, without loading the NetAdapter/NetTCPIP modules.
    $id = $AdapterId.ToString('B')
    try {
        $nic = @(Get-CimInstance -Namespace root/StandardCimv2 -ClassName MSFT_NetAdapter -ErrorAction Stop -Filter "InterfaceGuid='$id' AND HardwareInterface=TRUE AND InterfaceOperationalStatus=1")
        if ($nic.Count -ne 1 -or $nic[0].InterfaceIndex -le 0) { return }
        $index = [uint32]$nic[0].InterfaceIndex
        $rows = @(Get-CimInstance -Namespace root/StandardCimv2 -ClassName MSFT_NetIPAddress -ErrorAction Stop -Filter "InterfaceIndex=$index")
    } catch {
        # An unavailable provider is not evidence that the old binding changed.
        $script:tentative = $true
        return
    }
    # NL_DAD_STATE tentative=1, preferred=4. Stable suffix origins are
    # Manual, WellKnown, DHCP and Link. Exclude random and skipped sources.
    $eligible = $rows | Where-Object {
        if ([int]$_.AddressState -eq 1) { $script:tentative = $true }
        [int]$_.AddressState -eq 4 -and $_.SkipAsSource -eq $false -and
            [int]$_.SuffixOrigin -in 1,2,3,4
    } | Sort-Object IPAddress
    $ip = $eligible | Where-Object {
        [int]$_.AddressFamily -eq 23 -and (Test-PublicRouteV6 $_.IPAddress)
    } | Select-Object -First 1
    $primary = if ($ip) { "[$($ip.IPAddress)]:$Port" }
    # Explicit port policies keep their original single binding.
    if ($primary -and $Port) { return $primary }
    # Only the enrolled discovery owner can observe the bound UDP socket and
    # publish its public mapping. Never substitute an arbitrary virtual adapter.
    $ownerRoot = (Get-Content -LiteralPath $config -Raw -Encoding UTF8 | ConvertFrom-Json).root
    if (!$ownerRoot -or ![IO.Path]::IsPathRooted($ownerRoot) -or
        !(Test-Path -LiteralPath (Join-Path $ownerRoot 'asas-discovery.json') -PathType Leaf)) { return $primary }
    if ($primary -and $AlternateIPv4AdapterId -and $AlternateIPv4AdapterId -ne $AdapterId) {
        try {
            $chosen = if ([IO.File]::Exists($selection)) {
                [guid]([IO.File]::ReadAllText($selection).Trim())
            } else { $AdapterId }
            if ($chosen -eq $AlternateIPv4AdapterId) {
                $other = $chosen.ToString('B')
                $alt = @(Get-CimInstance -Namespace root/StandardCimv2 -ClassName MSFT_NetAdapter -ErrorAction Stop -Filter "InterfaceGuid='$other' AND HardwareInterface=TRUE AND InterfaceOperationalStatus=1")
                if ($alt.Count -eq 1 -and $alt[0].InterfaceIndex -gt 0) {
                    $idx = [uint32]$alt[0].InterfaceIndex
                    $addr = Get-CimInstance -Namespace root/StandardCimv2 -ClassName MSFT_NetIPAddress -ErrorAction Stop -Filter "InterfaceIndex=$idx"
                    $candidate = $addr | Where-Object {
                        [int]$_.AddressState -eq 4 -and $_.SkipAsSource -eq $false -and
                            [int]$_.SuffixOrigin -in 1,2,3,4 -and [int]$_.AddressFamily -eq 2 -and
                            $_.IPAddress -notmatch '^(0\.|127\.|169\.254\.|22[4-9]\.|2[3-5]\d\.)'
                    } | Sort-Object IPAddress | Select-Object -First 1
                    if ($candidate) {
                        $script:pairedIPv4 = [string]$candidate.IPAddress
                        return $primary
                    }
                }
                # DHCP may lag a link change. Use the original NIC in the interim.
                $script:tentative = $true
            }
        } catch { $script:tentative = $true }
    }
    $v4 = $eligible | Where-Object {
        [int]$_.AddressFamily -eq 2 -and
            $_.IPAddress -notmatch '^(0\.|127\.|169\.254\.|22[4-9]\.|2[3-5]\d\.)'
    } | Select-Object -First 1
    if ($primary) {
        if ($v4) { $script:pairedIPv4 = [string]$v4.IPAddress }
        return $primary
    }
    if ($v4) { return "$($v4.IPAddress):$Port" }
}

function Test-RouteIdle {
    try {
        foreach ($item in Get-ChildItem -LiteralPath $tasks -Filter '*.json' -File) {
            $record = Get-Content -LiteralPath $item.FullName -Raw -Encoding UTF8 | ConvertFrom-Json
            if ($record -isnot [pscustomobject] -or $record.status -isnot [string] -or
                $record.status -cnotin 'completed','failed','cancelled') {
                return $false
            }
        }
        return $true
    } catch { return $false }
}

if ($InspectOnly) {
    function Test-LocalPortCoverage($ports) {
        foreach ($item in $ports) {
            foreach ($part in ([string]$item -split ',')) {
                $value = $part.Trim()
                if ($value -eq 'Any' -or $value -eq "$Port") { return $true }
                if ($value -match '^([0-9]{1,5})\s*-\s*([0-9]{1,5})$' -and
                    [int]$Matches[1] -le $Port -and $Port -le [int]$Matches[2]) { return $true }
            }
        }
        return $false
    }
    # A previous run's status.json survives power loss. Inspect the current
    # socket owner instead of treating a selected address as a live listener.
    $endpoint = Get-RouteEndpoint
    $matchedPort = $null
    $listening = $false
    if ($endpoint) {
        try {
            foreach ($socket in Get-NetUDPEndpoint -ErrorAction Stop) {
                if ($Port -and $socket.LocalPort -ne $Port) { continue }
                $ip = [ipaddress]$socket.LocalAddress
                $actual = if ($ip.AddressFamily -eq 'InterNetworkV6') { "[$ip]:$Port" } else { "$($ip):$Port" }
                if ($actual -ne $endpoint) { continue }
                $ownerPath = (Get-Process -Id $socket.OwningProcess -ErrorAction Stop).Path
                if (!$ownerPath) { $listening = $null; continue }
                if ($ownerPath -eq $exe) {
                    if ($matchedPort) { $matchedPort = $null; $listening = $null; break }
                    $matchedPort = $socket.LocalPort
                    $listening = $true
                }
            }
        } catch { $listening = $null }
    }
    if ($matchedPort -and $listening) {
        $Port = $matchedPort
        $endpoint = $endpoint -replace ':\d+$', ":$Port"
    }
    # Report candidate rules, not effective reachability. Profiles, addresses
    # and interface scopes still need checking. Never change firewall policy.
    $blocks = $null
    if ($Port) { try {
        $blocks = @(Get-NetFirewallApplicationFilter -PolicyStore ActiveStore -Program $exe -ErrorAction Stop |
            Get-NetFirewallRule -ErrorAction Stop |
            Where-Object { $_.Enabled -eq 'True' -and $_.Direction -eq 'Inbound' -and $_.Action -eq 'Block' } |
            Get-NetFirewallPortFilter -ErrorAction Stop |
            Where-Object { $_.Protocol -in 'UDP','17','Any' -and
                (Test-LocalPortCoverage $_.LocalPort) }).Count
    } catch { $blocks = $null } }
    # A staged preflight may select IPv4 even though the task still calls an
    # older launcher under Root. Compare files only, not running process state.
    $installed = Join-Path $Root 'Start-AsasNativeRoute.ps1'
    $sameLauncher = $null
    if ($PSCommandPath) {
        try {
            $sameLauncher = (Get-FileHash -LiteralPath $installed -Algorithm SHA256 -ErrorAction Stop).Hash -eq
                (Get-FileHash -LiteralPath $PSCommandPath -Algorithm SHA256 -ErrorAction Stop).Hash
        } catch { $sameLauncher = $null }
    }
    [pscustomobject]@{endpoint=$endpoint; pairedIPv4Candidate=$script:pairedIPv4; idle=Test-RouteIdle; programUdpBlockCandidates=$blocks; selectedListenerOwned=$listening; rootLauncherMatches=$sameLauncher}
    return
}

# The Node broker holds this file open for its whole lifetime. A competing
# broker uses exclusive create, so it cannot replace a stale file in place.
function Restore-BrokerLock([string]$Path) {
    if (!(Test-Path -LiteralPath $Path)) { return $true }
    if ((Get-Item -Force -LiteralPath $Path).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Unexpected lock link' }
    try { $stream = [IO.File]::Open($Path,'Open','Read','None') }
    catch [IO.IOException] { return $false }
    try {
        if ($stream.Length -gt 64) { throw 'Invalid lock length' }
        $reader = [IO.StreamReader]::new($stream)
        if ($reader.ReadToEnd() -cnotmatch '\A\{"pid":([1-9][0-9]*)\}\z') { throw 'Invalid lock owner' }
        $ownerId = [int]$Matches[1]
        try {
            $owner = [Diagnostics.Process]::GetProcessById($ownerId)
            $owner.Dispose()
            return $false
        } catch [ArgumentException] { } # Only a missing PID permits recovery.
    } finally { $stream.Dispose() }
    [IO.File]::Move($Path, "$Path.orphan-$ownerId-$([guid]::NewGuid())")
    return $true
}

function Read-BrokerPid([string]$Path) {
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { return }
    # Node keeps a writable handle. File.ReadAllText only shares reads on
    # Windows, so it can see the PID only after the broker has already died.
    $stream = [IO.File]::Open($Path,'Open','Read','ReadWrite, Delete')
    try {
        if ($stream.Length -gt 64) { return }
        $reader = [IO.StreamReader]::new($stream)
        if ($reader.ReadToEnd() -cmatch '\A\{"pid":([1-9][0-9]*)\}\z') {
            return [int]$Matches[1]
        }
    } finally { $stream.Dispose() }
}

# A listening route can outlive the Node broker.
function Test-BrokerGone([string]$Path, [bool]$Seen) {
    try {
        if (!(Test-Path -LiteralPath $Path)) { return $Seen }
        $ownerId = Read-BrokerPid $Path
        if (!$ownerId) { return $false }
        try {
            $owner = [Diagnostics.Process]::GetProcessById($ownerId)
            $owner.Dispose()
            return $false
        } catch [ArgumentException] { return $true }
    } catch { return $false }
}

# The network owner deliberately keeps unrelated mailbox work running if
# the ASAS driver stops. Its process and even the broker lock can stay live.
# Trust only an explicit terminal ASAS report written during this launch.
function Get-AsasFailure([string]$Path, [datetime]$StartedUtc) {
    if (!$Path) { return }
    try {
        $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
        if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            $item.Length -gt 4096 -or $item.LastWriteTimeUtc -le $StartedUtc) { return }
        $report = [IO.File]::ReadAllText($item.FullName) | ConvertFrom-Json -ErrorAction Stop
        if ($report -is [pscustomobject] -and ($report.version -is [int] -or $report.version -is [long]) -and
            $report.version -eq 1 -and $report.remoteRouteReady -is [bool] -and
            !$report.remoteRouteReady -and $report.phase -is [string] -and
            $report.phase -cin 'failed_closed','route_unavailable') { return $report.phase }
    } catch { return }
}

function Get-RouteRecoveryReason([string]$ReportPath, [datetime]$StartedUtc, [string]$LockPath, [bool]$Seen,
                                 [Diagnostics.Process]$Broker = $null) {
    # A confirmed live handle is stronger evidence than a missing lock file.
    # When it exits, PID reuse cannot silently transfer ownership.
    if ($Broker) {
        if ($Broker.HasExited) { return 'broker gone' }
    } elseif (Test-BrokerGone $LockPath $Seen) { return 'broker gone' }
    $phase = Get-AsasFailure $ReportPath $StartedUtc
    if ($phase -and (Test-RouteIdle)) { return $phase }
}

function Set-PairedAddress([IO.Pipes.NamedPipeServerStream]$Pipe,[IPAddress]$Address) {
    $bytes = $Address.GetAddressBytes()
    if ($bytes.Length -ne 4) { throw 'Expected IPv4 address' }
    $reply = [byte[]]::new(1)
    $deadline = [Threading.CancellationTokenSource]::new([TimeSpan]::FromSeconds(2))
    try {
        $null = $Pipe.WriteAsync($bytes,0,4,$deadline.Token).GetAwaiter().GetResult()
        $read = $Pipe.ReadAsync($reply,0,1,$deadline.Token).GetAwaiter().GetResult()
        if ($read -ne 1 -or $reply[0] -gt 1) { throw 'Missing paired listener acknowledgement' }
        return $reply[0] -eq 1
    } finally { $deadline.Dispose() }
}

# The tray owns the only writer. EOF is a stop request, including if the
# desktop session ends. Never use a stale status file to restart a manual stop.
$stopRead = $null
if ($Managed) {
    if (!$IsWindows -or ![Console]::IsInputRedirected) { throw 'Missing ASAS tray input' }
    $control = [Console]::OpenStandardInput()
    $stopRead = $control.ReadAsync([byte[]]::new(1),0,1)
}
function Wait-Restart([int]$Seconds) {
    if ($Managed) { [void]$stopRead.AsyncWaitHandle.WaitOne($Seconds * 1000) }
    else { Start-Sleep -Seconds $Seconds }
}
function Stop-OwnedRoute {
    if ($lifePipe) { $lifePipe.Dispose() }
    if (!$child -or $child.HasExited) { return }
    # Only the supervised CLI has a drain handle. Allow the existing worker
    # shutdown budget, then end only the launcher's own unresponsive process.
    if ($Managed -and $child.WaitForExit(35000)) { return }
    if (!$child.HasExited) {
        if ($Managed) {
            "$([DateTime]::UtcNow.ToString('o')) pid=$($child.Id) drain timeout" |
                Add-Content (Join-Path $logs 'native-address.log')
        }
        $child.Kill()
    }
    $child.WaitForExit()
}
function Get-BrokerProcess([string]$Path) {
    try {
        $ownerId = Read-BrokerPid $Path
        if ($ownerId) {
            $process = [Diagnostics.Process]::GetProcessById($ownerId)
            # Retain the handle while it is alive so ExitCode remains available.
            [void]$process.Handle
            return $process
        }
    } catch { return }
}
$brokerLock = Join-Path $Root 'tasks/owner.lock'
$brokerProcess = $null
$lifePipe = $null
$ready = $false
$restartDelay = 1
$files = [IO.FileSystemWatcher]::new($tasks,'*.json')
$child = $null
$pairPipe = $null
$selectorWatcher = $null
$pairWait = $null
$bound = $null
$boundV4 = $null
try {
    $guard = [IO.File]::Open((Join-Path $Root '.route-supervisor'),'OpenOrCreate','ReadWrite','None')
    Register-ObjectEvent ([Net.NetworkInformation.NetworkChange]) NetworkAddressChanged -SourceIdentifier asas.ip
    foreach ($kind in 'Changed','Created','Renamed','Deleted') {
        Register-ObjectEvent $files $kind -SourceIdentifier "asas.$kind"
    }
    if ($AlternateIPv4AdapterId -and $AlternateIPv4AdapterId -ne $AdapterId) {
        $selectorWatcher = [IO.FileSystemWatcher]::new($Root,[IO.Path]::GetFileName($selection))
        foreach ($kind in 'Changed','Created','Renamed','Deleted') {
            Register-ObjectEvent $selectorWatcher $kind -SourceIdentifier "asas.selection.$kind"
        }
        Register-ObjectEvent $selectorWatcher Error -SourceIdentifier 'asas.selection.Error'
        $selectorWatcher.EnableRaisingEvents = $true
    }
    $pending = $false
    $retrySeconds = 2
    $waiting = $false
    :supervision while ($true) {
        if ($Managed -and $stopRead.IsCompleted -and (!$child -or (Test-RouteIdle))) { break }
        $next = Get-RouteEndpoint
        $nextV4 = $script:pairedIPv4
        # A link-up notification can precede DHCP/DAD completion. Don't depend
        # on a second notification, or let unrelated task writes defer the retry.
        $retry = !$next -or $script:tentative
        if (!$next -and !$waiting) {
            "$([DateTime]::UtcNow.ToString('o')) waiting for eligible address adapter=$AdapterId" |
                Add-Content (Join-Path $logs 'native-address.log')
        }
        $waiting = !$next
        $pending = $child -and $next -and ($bound -ne $next -or $boundV4 -ne $nextV4)
        # Arm before checking idle so completion cannot fall between the two.
        # Normal task writes need no wakeups on a stable route.
        $files.EnableRaisingEvents = [bool]$pending
        if ($pending -and (Test-RouteIdle)) {
            # Only recycle this launcher's own route on confirmed address replacement.
            # Reading the task history can outlast a DHCP or IPv6 change.
            # Keep the current owner and timed retry if the target vanished.
            if ((Get-RouteEndpoint) -eq $next -and $script:pairedIPv4 -eq $nextV4 -and
                (Test-RouteIdle) -and !$child.HasExited) {
                # Only the private secondary IPv4 moved. The primary and
                # authenticated relay must stay alive during the bind.
                if ($bound -eq $next -and $boundV4 -and $nextV4 -and
                    $pairPipe -and $pairWait.IsCompletedSuccessfully -and $pairPipe.IsConnected) {
                    try {
                        $changed = Set-PairedAddress $pairPipe $nextV4
                        if ($changed) {
                            $boundV4 = $nextV4
                            $pending = $false
                            $files.EnableRaisingEvents = $false
                            "$([DateTime]::UtcNow.ToString('o')) pid=$($child.Id) paired IPv4 rebound" |
                                Add-Content (Join-Path $logs 'native-address.log')
                        } else {
                            # Keep the known listener and retry after a bind conflict.
                            $retry = $true
                        }
                    } catch {
                        # An incomplete ack cannot authorize another exchange
                        # on this byte stream. Use normal idle recovery below.
                        $pairPipe.Dispose()
                        $pairPipe = $null
                    }
                }
                if ($pending -and !$retry -and (Test-RouteIdle) -and !$child.HasExited) {
                    Stop-OwnedRoute
                    Unregister-Event asas.exit
                    $child.Dispose()
                    $child = $null
                    $pending = $false
                    $files.EnableRaisingEvents = $false
                }
            }
        }
        # A locked task file or a dropped watcher event must not strand the
        # old route forever. Keep event wakeups and back off while busy.
        $retry = $retry -or $pending
        if ($retry) {
            $elapsed = [Diagnostics.Stopwatch]::StartNew()
        } else { $retrySeconds = 2 }
        if (!$child -and $next) {
            if ($Managed -and $stopRead.IsCompleted) { break }
            if (!(Restore-BrokerLock $brokerLock)) {
                Wait-Restart $restartDelay
                $restartDelay = [Math]::Min(60, 2 * $restartDelay)
                continue
            }
            $seenBroker = $false
            if ($brokerProcess) { $brokerProcess.Dispose(); $brokerProcess = $null }
            if ($Managed) { [Console]::WriteLine('starting') }
            $ready = $false
            $uptime = [Diagnostics.Stopwatch]::StartNew()
            $settings = @{version=1; listen=$next; advertised=$next}
            if ($nextV4) { $settings.paired_ipv4 = $nextV4 }
            $spec = $settings | ConvertTo-Json -Compress
            [IO.File]::WriteAllText($policy,$spec)
            & $exe --set-self-owned-native $config $policy | Out-Null
            if ($LASTEXITCODE -ne 0) { throw 'Native listener policy rejected' }
            $ownerRoot = (Get-Content -LiteralPath $config -Raw -Encoding UTF8 | ConvertFrom-Json).root
            $reportPath = if ($ownerRoot -and [IO.Path]::IsPathRooted($ownerRoot)) {
                Join-Path $ownerRoot 'asas-status.json'
            }
            $bound = $next
            $boundV4 = $nextV4
            if ($pairPipe) { $pairPipe.Dispose(); $pairPipe = $null }
            $previousPipe = $env:NOVONET_ASAS_PAIRED_PIPE
            try {
                $env:NOVONET_ASAS_PAIRED_PIPE = $null
                if ($nextV4 -and $IsWindows) {
                    $name = [guid]::NewGuid().ToString('N')
                    $options = [IO.Pipes.PipeOptions]::CurrentUserOnly -bor [IO.Pipes.PipeOptions]::Asynchronous
                    $pairPipe = [IO.Pipes.NamedPipeServerStream]::new("novonet-asas-$name",
                        [IO.Pipes.PipeDirection]::InOut,1,[IO.Pipes.PipeTransmissionMode]::Byte,$options)
                    $pairWait = $pairPipe.WaitForConnectionAsync()
                    $env:NOVONET_ASAS_PAIRED_PIPE = $name
                }
                $arguments = '--foreground "'+$config+'"'
                if ($Managed) {
                    if ($lifePipe) { $lifePipe.Dispose() }
                    $token = [guid]::NewGuid().ToString('N')
                    $options = [IO.Pipes.PipeOptions]::CurrentUserOnly -bor [IO.Pipes.PipeOptions]::Asynchronous
                    $lifePipe = [IO.Pipes.NamedPipeServerStream]::new("novonet-asas-life-$token",
                        [IO.Pipes.PipeDirection]::InOut,1,[IO.Pipes.PipeTransmissionMode]::Byte,$options)
                    $lifeWait = $lifePipe.WaitForConnectionAsync()
                    $arguments = '--supervised-asas "'+$config+'" '+$token
                }
                $child = Start-Process -FilePath $exe -ArgumentList $arguments `
                    -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $logs 'route.stdout.log') `
                    -RedirectStandardError (Join-Path $logs 'route.stderr.log')
            } finally { $env:NOVONET_ASAS_PAIRED_PIPE = $previousPipe }
            $startedUtc = try { $child.StartTime.ToUniversalTime() } catch { [datetime]::MaxValue }
            Register-ObjectEvent $child Exited -SourceIdentifier asas.exit
            $child.EnableRaisingEvents = $true
            "$( [DateTime]::UtcNow.ToString('o') ) pid=$($child.Id) bound=$bound" |
                Add-Content (Join-Path $logs 'native-address.log')
        }
        do {
            if ($Managed -and $stopRead.IsCompleted) {
                if (!$child -or $child.HasExited -or (Test-RouteIdle)) { break supervision }
                [Console]::WriteLine('draining')
            }
            if ($child -and $child.HasExited) {
                $code = $child.ExitCode
                "$([DateTime]::UtcNow.ToString('o')) pid=$($child.Id) exit=$code" |
                    Add-Content (Join-Path $logs 'native-address.log')
                Unregister-Event asas.exit
                $child.Dispose()
                $child = $null
                if ($uptime.Elapsed.TotalSeconds -ge 60) { $restartDelay = 1 }
                if ($Managed) { [Console]::WriteLine('recovering') }
                Wait-Restart $restartDelay
                $restartDelay = [Math]::Min(60, 2 * $restartDelay)
                break
            }
            if ($child) {
                if (!$brokerProcess) { $brokerProcess = Get-BrokerProcess $brokerLock }
                if ($Managed -and !$ready -and $brokerProcess -and !$brokerProcess.HasExited -and
                    $lifeWait.IsCompletedSuccessfully -and $lifePipe.IsConnected -and $reportPath) {
                    try {
                        $reportItem = Get-Item -LiteralPath $reportPath -ErrorAction Stop
                        if ($reportItem.LastWriteTimeUtc -gt $startedUtc -and $reportItem.Length -le 4096) {
                            $report = [IO.File]::ReadAllText($reportPath) | ConvertFrom-Json -ErrorAction Stop
                            if ($report.phase -ceq 'native_route_bound' -and $report.remoteRouteReady -is [bool] -and $report.remoteRouteReady) {
                                $ready = $true
                                [Console]::WriteLine('ready')
                            }
                        }
                    } catch { } # An atomic status replacement can race this read.
                }
                $reason = Get-RouteRecoveryReason $reportPath $startedUtc $brokerLock $seenBroker $brokerProcess
                if ($reason) {
                    Start-Sleep -Milliseconds 250
                    if (!$child.HasExited -and
                        (Get-RouteRecoveryReason $reportPath $startedUtc $brokerLock $seenBroker $brokerProcess) -ceq $reason) {
                        $detail = if ($brokerProcess -and $brokerProcess.HasExited) {
                            ' brokerPid={0} brokerExit=0x{1:X8}' -f $brokerProcess.Id,$brokerProcess.ExitCode
                        } elseif ($reason -eq 'broker gone') { ' brokerExit=unobserved' }
                        "$([DateTime]::UtcNow.ToString('o')) pid=$($child.Id) $reason$detail" |
                            Add-Content (Join-Path $logs 'native-address.log')
                        if ($Managed) { [Console]::WriteLine('recovering') }
                        Stop-OwnedRoute
                        continue
                    }
                } elseif (Test-Path -LiteralPath $brokerLock) { $seenBroker = $true }
            }
            if ($retry) {
                $remaining = [int][Math]::Ceiling($retrySeconds - $elapsed.Elapsed.TotalSeconds)
                $eventItem = if ($remaining -gt 0) {
                    if ($Managed -and $remaining -gt 1) {
                        $tick = Wait-Event -Timeout 1
                        if ($tick) { $tick }
                    } else { Wait-Event -Timeout $remaining }
                }
                if (!$eventItem) {
                    if ($Managed -and $remaining -gt 1) { continue }
                    $retrySeconds = [Math]::Min(60, $retrySeconds * 2)
                    break
                }
            } else {
                $eventItem = Wait-Event -Timeout 2
                if (!$eventItem) { continue }
            }
            Remove-Event -EventIdentifier $eventItem.EventIdentifier
            if ($eventItem.SourceIdentifier -eq 'asas.exit') { continue }
            if ($eventItem.SourceIdentifier -like 'asas.selection.*') {
                $retrySeconds = 2
                break
            }
            if ($eventItem.SourceIdentifier -eq 'asas.ip' -or $pending) {
                if ($eventItem.SourceIdentifier -eq 'asas.ip') { $retrySeconds = 2 }
                # Coalesce Windows duplicate address detection and atomic task-file renames.
                Start-Sleep -Milliseconds 600
                # The next pass reads current addresses and task state. Consume
                # the whole burst once, keeping process-exit notifications.
                foreach ($queued in @(Get-Event | Where-Object {
                    $_.SourceIdentifier -in 'asas.ip','asas.Changed','asas.Created','asas.Renamed','asas.Deleted'
                })) {
                    if ($queued.SourceIdentifier -eq 'asas.ip') { $retrySeconds = 2 }
                    Remove-Event -EventIdentifier $queued.EventIdentifier
                }
                break
            }
        } while ($true)
    }
} finally {
    if ($Managed) {
        Stop-OwnedRoute
        if ($control) { $control.Dispose() }
        if ($stopRead.IsCompleted) {
            "$([DateTime]::UtcNow.ToString('o')) supervisor stopped by controller" |
                Add-Content (Join-Path $logs 'native-address.log')
        }
    }
    if ($brokerProcess) { $brokerProcess.Dispose() }
    Get-EventSubscriber | Where-Object SourceIdentifier -like 'asas.*' | Unregister-Event
    if ($pairPipe) { $pairPipe.Dispose() }
    if ($selectorWatcher) { $selectorWatcher.Dispose() }
    $files.Dispose()
    if ($guard) { $guard.Dispose() }
    if ($child) { $child.Dispose() }
}
