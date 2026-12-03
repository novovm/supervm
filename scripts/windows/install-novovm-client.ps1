[CmdletBinding()]
param(
    [string]$ProfilePath,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ProfileSha256,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ReleaseManifestSha256,
    [ValidateSet('Install','Plan','StopPublicRead','RegisterAcode')][string]$Action = 'Install',
    [string]$PackageRoot = (Join-Path $PSScriptRoot '..\..\..'),
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$RenewProfileFromManifestSha256,
    [UInt64]$PublicReadSnapshotHeight,
    [UInt64]$PublicReadMaxStateNodes
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-ArtifactPin($Manifest, [string]$RelativePath) {
    $entry = @($Manifest.artifacts | Where-Object path -ceq $RelativePath)
    if ($entry.Count -ne 1 -or $entry[0].sha256 -cnotmatch '^[a-f0-9]{64}$') {
        throw "Client release manifest must identify exactly one artifact: $RelativePath"
    }
    return $entry[0].sha256
}

function Assert-ClientFile([string]$Base, [string]$RelativePath, [string]$Pin) {
    $file = Join-Path $Base $RelativePath
    if (!(Test-Path -LiteralPath $file -PathType Leaf) -or (Get-FileHash -LiteralPath $file).Hash -ne $Pin) {
        throw "Client release artifact differs from its pinned hash: $RelativePath"
    }
}

function Install-ClientFiles([string]$Source, [string]$Destination, $Files) {
    if (!(Test-Path -LiteralPath $Destination -PathType Container)) {
        $staging = $Destination + '.pending.' + [guid]::NewGuid().ToString('N')
        New-Item -ItemType Directory -Path $staging -Force | Out-Null
        try {
            foreach ($entry in $Files.GetEnumerator()) {
                $target = Join-Path $staging $entry.Key
                New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force | Out-Null
                Copy-Item -LiteralPath (Join-Path $Source $entry.Key) -Destination $target
                Assert-ClientFile $staging $entry.Key $entry.Value
            }
            try { [IO.Directory]::Move($staging, $Destination) }
            catch [IO.IOException] {
                if (!(Test-Path -LiteralPath $Destination -PathType Container)) { throw }
            }
        } finally {
            if (Test-Path -LiteralPath $staging) {
                $resolved = Get-Item -LiteralPath $staging -Force
                if ($resolved.FullName -ne $staging -or
                    ($resolved.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                    throw 'Unexpected Client staging directory during cleanup.'
                }
                Remove-Item -LiteralPath $resolved.FullName -Recurse -Force
            }
        }
    }
    foreach ($entry in $Files.GetEnumerator()) {
        Assert-ClientFile $Destination $entry.Key $entry.Value
    }
}

function Get-PreviousFollower([string]$Release, [string]$Pin, $Files, $Document, [string]$EntryPoint, [string]$ProfileEntry) {
    Assert-ClientFile $Release 'release-manifest.json' $Pin
    $previous = Get-Content -Raw -LiteralPath (Join-Path $Release 'release-manifest.json') | ConvertFrom-Json
    if ($previous.target -cne 'x86_64-pc-windows-msvc') { throw 'Previous release is not a Windows x64 Client.' }
    $previousRuntime = @($previous.artifacts | Where-Object path -clike 'aoem/windows/core/bin/*')
    if ($previousRuntime.Count -ne @($Files.Keys | Where-Object { $_ -clike 'aoem/windows/core/bin/*' }).Count) {
        throw 'Profile renewal requires the same AOEM runtime inventory.'
    }
    $previousProfilePin = Get-ArtifactPin $previous $ProfileEntry
    Assert-ClientFile $Release $ProfileEntry $previousProfilePin
    foreach ($name in $Files.Keys) {
        if ($name -in @('release-manifest.json', $ProfileEntry)) { continue }
        if ((Get-ArtifactPin $previous $name) -ne $Files[$name]) {
            throw 'Profile renewal requires the installed Client, AOEM and locator files.'
        }
    }
    $profile = Join-Path $Release $ProfileEntry
    $before = Get-Content -Raw -LiteralPath $profile | ConvertFrom-Json
    $oldCheckpoint = $before.verification.minimum_finalized_checkpoint
    $newCheckpoint = $Document.verification.minimum_finalized_checkpoint
    $oldExpiry = $oldCheckpoint.valid_until_unix_ms
    $newExpiry = $newCheckpoint.valid_until_unix_ms
    if ($oldExpiry -isnot [ValueType] -or $newExpiry -isnot [ValueType] -or $newExpiry -le $oldExpiry) {
        throw 'Profile renewal requires a later expiry for the same pinned checkpoint.'
    }
    $oldCheckpoint.valid_until_unix_ms = $newExpiry
    if (($before | ConvertTo-Json -Depth 100 -Compress) -cne ($Document | ConvertTo-Json -Depth 100 -Compress)) {
        throw 'Profile renewal must only extend the same pinned checkpoint.'
    }
    $program = Join-Path $Release $EntryPoint
    [pscustomobject]@{
        Execute = $program
        WorkingDirectory = Split-Path -Parent $program
        Arguments = '"' + $profile + '" follow-state ' + $previousProfilePin
    }
}

$root = (Resolve-Path -LiteralPath $PackageRoot).ProviderPath
$manifestPath = Join-Path $root 'release-manifest.json'
$manifestBytes = [IO.File]::ReadAllBytes($manifestPath)
$sha = [Security.Cryptography.SHA256]::Create()
try { $manifestHash = [BitConverter]::ToString($sha.ComputeHash($manifestBytes)).Replace('-','') }
finally { $sha.Dispose() }
if ($manifestHash -ne $ReleaseManifestSha256) {
    throw 'Release manifest differs from its pinned hash.'
}
$manifest = [Text.Encoding]::UTF8.GetString($manifestBytes).TrimStart([char]0xfeff) | ConvertFrom-Json
if ($manifest.target -cne 'x86_64-pc-windows-msvc') { throw 'Windows x64 Client release required.' }
$entryPoint = 'bin/novovm-native-client.exe'
$files = @{ $entryPoint = (Get-ArtifactPin $manifest $entryPoint) }
Assert-ClientFile $root $entryPoint $files[$entryPoint]
if ([bool]$ProfilePath -ne [bool]$ProfileSha256) {
    throw 'Explicit discovery profile path and SHA-256 must be supplied together.'
}

$installedRelease = $null
$program = Join-Path $root $entryPoint
if ($ProfilePath) {
    $profile = (Resolve-Path -LiteralPath $ProfilePath).ProviderPath
    if ((Get-FileHash -LiteralPath $profile).Hash -ne $ProfileSha256) {
        throw 'Discovery profile differs from its pinned hash.'
    }
} else {
    $profileEntry = 'config/discovery/installed-discovery.json'
    $runtime = 'aoem/windows/core/bin/aoem_ffi.dll'
    $ProfileSha256 = Get-ArtifactPin $manifest $profileEntry
    Assert-ClientFile $root $profileEntry $ProfileSha256
    $document = Get-Content -Raw -LiteralPath (Join-Path $root $profileEntry) | ConvertFrom-Json
    $runtimePin = Get-ArtifactPin $manifest $runtime
    if ($document.library -cne '../../aoem/windows/core/bin/aoem_ffi.dll' -or
        $document.library_sha256 -cne $runtimePin) {
        throw 'Bundled discovery profile does not pin the packaged AOEM runtime.'
    }
    $bootstrap = @($document.seeds)
    if ($bootstrap.Count -ne 2 -or @($bootstrap | Where-Object {
        $locator = $_.PSObject.Properties['locator']
        $contact = $_.PSObject.Properties['contact']
        (!$locator -or !$locator.Value) -and (!$contact -or !$contact.Value)
    }).Count) {
        throw 'Bundled discovery profile requires two bootstrap sources with a locator or contact.'
    }
    $seeds = @($bootstrap | ForEach-Object {
        $locator = $_.PSObject.Properties['locator']
        if ($locator -and $locator.Value) { $locator.Value }
    })
    if (@($seeds | Sort-Object -Unique).Count -ne $seeds.Count -or
        @($seeds | Where-Object { $_ -notmatch '^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}\.json$' -or
            $_ -ieq 'installed-discovery.json' }).Count) {
        throw 'Bundled discovery profile requires distinct portable locator filenames.'
    }
    $files[$profileEntry] = $ProfileSha256
    $files['release-manifest.json'] = $manifestHash
    $runtimeEntries = @($manifest.artifacts | Where-Object { $_.path -clike 'aoem/windows/core/bin/*' })
    foreach ($entry in $runtimeEntries) {
        if ($entry.path -cnotmatch '^aoem/windows/core/bin/[a-zA-Z0-9][a-zA-Z0-9._-]*$' -or
            $files.ContainsKey($entry.path)) { throw 'Ambiguous or invalid Client runtime manifest path.' }
        $files[$entry.path] = Get-ArtifactPin $manifest $entry.path
    }
    foreach ($seed in $seeds) {
        $locator = "config/discovery/$seed"
        $files[$locator] = Get-ArtifactPin $manifest $locator
    }
    foreach ($entry in $files.GetEnumerator()) {
        Assert-ClientFile $root $entry.Key $entry.Value
    }
    $local = [Environment]::GetFolderPath('LocalApplicationData')
    if (![IO.Path]::IsPathRooted($local)) { throw 'Current user LocalAppData directory required.' }
    $installedRelease = Join-Path $local ('NOVOVM/client-releases/' + $manifestHash.ToLowerInvariant())
    $profile = Join-Path $installedRelease $profileEntry
    $program = Join-Path $installedRelease $entryPoint
}

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$taskName = 'NOVOVM-Native-Client-' + $identity.User.Value
$profilePin = $ProfileSha256.ToLowerInvariant()
$followArguments = '"' + $profile + '" follow-state ' + $profilePin
$fixedStart = $PSBoundParameters.ContainsKey('PublicReadSnapshotHeight')
$publicRead = $PSBoundParameters.ContainsKey('PublicReadMaxStateNodes')
if (($fixedStart -and (!$publicRead -or !$PublicReadSnapshotHeight)) -or
    ($publicRead -and !$PublicReadMaxStateNodes)) {
    throw 'Public reading requires a positive state node limit and, if specified, a positive finalized height.'
}
if ($Action -eq 'StopPublicRead' -and !$publicRead) { throw 'Specify the installed public read settings.' }
if ($RenewProfileFromManifestSha256 -and (!$installedRelease -or $publicRead -or
    $Action -eq 'StopPublicRead' -or $RenewProfileFromManifestSha256 -eq $manifestHash)) {
    throw 'Profile renewal requires a distinct installed ordinary Client and a bundled profile.'
}
$arguments = $followArguments
$stopMarker = $null
if ($publicRead) {
    $local = [Environment]::GetFolderPath('LocalApplicationData')
    if (![IO.Path]::IsPathRooted($local)) { throw 'Current user LocalAppData directory required.' }
    $stopMarker = Join-Path $local "NOVOVM/client-control/public-read-$profilePin.stop"
    $budget = $PublicReadMaxStateNodes.ToString([Globalization.CultureInfo]::InvariantCulture)
    if ($fixedStart) {
        $height = $PublicReadSnapshotHeight.ToString([Globalization.CultureInfo]::InvariantCulture)
        $arguments = '"' + $profile + '" run-public-read-snapshot ' + $profilePin + ' ' +
            $height + ' ' + $budget + ' "' + $stopMarker + '"'
    } else {
        $arguments = $followArguments + ' --public-read-max-state-nodes ' + $budget + ' "' + $stopMarker + '"'
    }
}
$directory = Split-Path -Parent $program
$plan = [ordered]@{ task = $taskName; startup = 'current-user-logon'; program = $program;
    arguments = $arguments; working_directory = $directory; principal_sid = $identity.User.Value;
    installed_release = $installedRelease }
if ($publicRead) { $plan.public_read_stop_marker = $stopMarker }
if ($Action -eq 'Plan') { $plan | ConvertTo-Json; return }

if ($Action -eq 'RegisterAcode') {
    if (!$installedRelease -or $RenewProfileFromManifestSha256 -or $publicRead -or $fixedStart) {
        throw 'Acode registration requires a release with a bundled issued discovery profile.'
    }
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Run Acode registration provisioning as a Windows administrator.'
    }
    $native = Join-Path $root $entryPoint
    $help = (& $native --help 2>&1 | Out-String)
    if ($help -notmatch '(?<![\w-])submit-installed-registration(?![\w-])' -or
        $help -notmatch '(?<![\w-])installed-registration-status(?![\w-])') {
        throw 'This release does not support authenticated automatic UCA registration.'
    }
    $checked = & $native (Join-Path $root $profileEntry) check-installed-profile $profilePin
    if ($LASTEXITCODE -ne 0) { throw 'Native Client rejected the issued discovery profile.' }
    $checked = ($checked -join "`n") | ConvertFrom-Json
    if ($checked.kind -cne 'validated-installed-discovery-profile' -or $checked.chain_id -ne $document.chain_id) {
        throw 'Native Client returned an unexpected chain.'
    }

    $programFiles = if ($env:ProgramW6432) { $env:ProgramW6432 } else { [Environment]::GetFolderPath('ProgramFiles') }
    $target = Join-Path $programFiles 'NOVOVM/Acode'
    New-Item -ItemType Directory -Path $target -Force | Out-Null
    foreach ($path in @($target, (Split-Path -Parent $target))) {
        if ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Acode trust directory must not be redirected.'
        }
    }
    $signer = 'bin/novovm-uca-signer.exe'
    $hasSigner = @($manifest.artifacts | Where-Object { $_.path -ceq $signer }).Count -gt 0
    if ($hasSigner) {
        $files[$signer] = Get-ArtifactPin $manifest $signer
        Assert-ClientFile $root $signer $files[$signer]
    }
    $release = Join-Path $target $manifestHash.ToLowerInvariant()
    Install-ClientFiles $root $release $files
    $descriptor = [ordered]@{
        version = 1
        chain_id = $document.chain_id
        genesis = -join @($document.genesis | ForEach-Object { ([byte]$_).ToString('x2') })
        client = @{ path = (Join-Path $release $entryPoint); sha256 = $files[$entryPoint] }
        discovery_profile = @{ path = (Join-Path $release $profileEntry); sha256 = $profilePin }
    }
    $descriptors = [ordered]@{ 'uca-registration.json' = $descriptor }
    if ($hasSigner) {
        $descriptors['uca-signer.json'] = @{
            version = 1
            signer = @{ path = (Join-Path $release $signer); sha256 = $files[$signer].ToLowerInvariant() }
            runtime = @{ path = (Join-Path $release $runtime); sha256 = $files[$runtime].ToLowerInvariant() }
        }
    }
    foreach ($entry in $descriptors.GetEnumerator()) {
        $file = Join-Path $target $entry.Key
        if ((Test-Path -LiteralPath $file) -and
            ((Get-Item -LiteralPath $file -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Acode trust descriptor must not be redirected.'
        }
        $tempDescriptor = $file + '.pending.' + [guid]::NewGuid().ToString('N')
        try {
            $entry.Value | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $tempDescriptor -Encoding utf8NoBOM
            [IO.File]::Move($tempDescriptor, $file, $true)
        } finally {
            if (Test-Path -LiteralPath $tempDescriptor) { Remove-Item -LiteralPath $tempDescriptor }
        }
    }
    [pscustomobject]@{ action = 'register_acode'; chain_id = $descriptor.chain_id;
        descriptor = (Join-Path $target 'uca-registration.json'); signer_registered = $hasSigner;
        release_manifest_sha256 = $manifestHash.ToLowerInvariant() } | ConvertTo-Json
    return
}

if ($Action -eq 'Install') {
    $sourceProfile = if ($installedRelease) { Join-Path $root $profileEntry } else { $profile }
    & (Join-Path $root $entryPoint) $sourceProfile check-installed-profile $ProfileSha256 | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw 'Native Client rejected the issued discovery profile before installation.'
    }
}

$existing = Get-ScheduledTask -TaskName $taskName -TaskPath '\' -ErrorAction SilentlyContinue
if ($RenewProfileFromManifestSha256 -and !$existing) { throw 'Installed Client task is required for profile renewal.' }
$switchToPublicRead = $false
$previousAction = $null
if ($existing) {
    # CIM can abbreviate the account name, even when exported by InputObject.
    # Export by name and path to read the registered principal identifier.
    $definition = [xml](Export-ScheduledTask -TaskName $taskName -TaskPath '\')
    $namespaces = [System.Xml.XmlNamespaceManager]::new($definition.NameTable)
    $namespaces.AddNamespace('task', 'http://schemas.microsoft.com/windows/2004/02/mit/task')
    $principals = $definition.SelectNodes('/task:Task/task:Principals/task:Principal', $namespaces)
    if ($principals.Count -ne 1) {
        throw 'Existing task must have a single verifiable user principal.'
    }
    $users = $principals[0].SelectNodes('task:UserId', $namespaces)
    if ($users.Count -ne 1 -or [string]::IsNullOrWhiteSpace($users[0].InnerText)) {
        throw 'Existing task must have a single verifiable user principal.'
    }
    $user = $users[0].InnerText
    $sid = if ($user -match '^S-1-') { $user } else {
        [Security.Principal.NTAccount]::new($user).Translate([Security.Principal.SecurityIdentifier]).Value
    }
    if ($sid -ne $identity.User.Value -or [int]$existing.Principal.LogonType -ne 3 -or
        [int]$existing.Principal.RunLevel -ne 0 -or @($existing.Actions).Count -ne 1 -or
        @($existing.Triggers).Count -ne 1 -or
        $existing.Triggers[0].CimClass.CimClassName -ne 'MSFT_TaskLogonTrigger') {
        throw 'Existing task uses different startup settings. Preserve and review it before replacing it.'
    }
    $currentAction = $existing.Actions[0]
    if ($currentAction.Execute -ne $program -or $currentAction.WorkingDirectory -ne $directory) {
        if (!$RenewProfileFromManifestSha256 -or $existing.State -notin @('Ready','Running')) {
            throw 'Existing task uses different startup settings. Preserve and review it before replacing it.'
        }
        $previousRelease = Join-Path (Split-Path -Parent $installedRelease) $RenewProfileFromManifestSha256.ToLowerInvariant()
        $previousAction = Get-PreviousFollower $previousRelease $RenewProfileFromManifestSha256 $files $document $entryPoint $profileEntry
        if ($currentAction.Execute -ne $previousAction.Execute -or
            $currentAction.WorkingDirectory -ne $previousAction.WorkingDirectory -or
            $currentAction.Arguments -cne $previousAction.Arguments) {
            throw 'Existing task does not match the pinned previous ordinary Client.'
        }
    } elseif ($currentAction.Arguments -cne $arguments) {
        $switchToPublicRead = $Action -eq 'Install' -and $publicRead -and
            $existing.State -eq 'Ready' -and $existing.Actions[0].Arguments -ceq $followArguments
        if (!$switchToPublicRead) {
            throw 'Existing task uses different arguments. Stop a running sync task before opting in.'
        }
    }
}
$marker = if ($stopMarker) { Get-Item -LiteralPath $stopMarker -Force -ErrorAction SilentlyContinue }
if ($marker -and ($marker.PSIsContainer -or ($marker.Attributes -band [IO.FileAttributes]::ReparsePoint))) {
    throw 'Invalid public read stop marker.'
}
if ($Action -eq 'StopPublicRead') {
    if (!$existing) { throw 'Installed public read task was not found.' }
    if (!$marker) {
        New-Item -ItemType Directory -Path (Split-Path -Parent $stopMarker) -Force | Out-Null
        $file = [IO.File]::Open($stopMarker, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
        $file.Dispose()
    }
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ((Get-ScheduledTask -TaskName $taskName -TaskPath '\').State -eq 'Running') {
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Public read task has not yet acknowledged stop.' }
        Start-Sleep -Milliseconds 250
    }
    $plan | ConvertTo-Json
    return
}
if ($marker) {
    if ($existing -and $existing.State -eq 'Running') { throw 'Public read stop is still pending.' }
    Remove-Item -LiteralPath $stopMarker
}
if ($installedRelease) { Install-ClientFiles $root $installedRelease $files }
if (!$existing -or $switchToPublicRead -or $previousAction) {
    $nativeAction = New-ScheduledTaskAction -Execute $program -Argument $arguments -WorkingDirectory $directory
}
if ($previousAction) {
    if ($existing.State -eq 'Running') { Stop-ScheduledTask -TaskName $taskName -TaskPath '\' }
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    do {
        $current = Get-ScheduledTask -TaskName $taskName -TaskPath '\'
        if ($current.State -ne 'Running') { break }
        if ([DateTime]::UtcNow -ge $deadline) { throw 'The previous Client did not stop for profile renewal.' }
        Start-Sleep -Milliseconds 250
    } while ($true)
    if ($current.State -ne 'Ready' -or @($current.Actions).Count -ne 1 -or
        $current.Actions[0].Execute -ne $previousAction.Execute -or
        $current.Actions[0].WorkingDirectory -ne $previousAction.WorkingDirectory -or
        $current.Actions[0].Arguments -cne $previousAction.Arguments) {
        throw 'The previous Client task changed during profile renewal.'
    }
}
if ($switchToPublicRead -or $previousAction) {
    Set-ScheduledTask -TaskName $taskName -TaskPath '\' -Action $nativeAction | Out-Null
}
if (!$existing) {
    $principal = New-ScheduledTaskPrincipal -UserId $identity.Name -LogonType Interactive -RunLevel Limited
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $identity.Name
    $settings = New-ScheduledTaskSettingsSet -Hidden -StartWhenAvailable -AllowStartIfOnBatteries `
        -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew `
        -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
    Register-ScheduledTask -TaskName $taskName -TaskPath '\' -Action $nativeAction -Trigger $trigger `
        -Principal $principal -Settings $settings -Description 'NOVOVM installed-client verified state synchronization' | Out-Null
}
if (-not $existing -or $existing.State -ne 'Running' -or $previousAction) {
    Start-ScheduledTask -TaskName $taskName -TaskPath '\'
}
$plan | ConvertTo-Json
