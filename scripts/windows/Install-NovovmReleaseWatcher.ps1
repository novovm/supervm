#requires -Version 7.3
# Run a reviewed local copy as the deployment owner, beside the protected
# seat configuration. The archive is untrusted data. Never extract by name.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][ValidateSet('A','C','D')][string]$Seat,
    [Parameter(Mandatory)][string]$Python,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$PythonHash,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$SiteHash,
    [switch]$PrepareOnly
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Seat = $Seat.ToUpperInvariant()
$site = Join-Path $PSScriptRoot "$Seat-site.json"
$folder = Join-Path $PSScriptRoot 'receipts'
foreach ($path in @($PSScriptRoot,$site,$folder,$Python)) {
    if ($path -notmatch '^[a-z]:[\\/]' -or [IO.DriveInfo]::new($path.Substring(0,1)).DriveType -ne 'Fixed') {
        throw 'Use the protected local installation'
    }
    for ($p = $path; $p; $p = [IO.Path]::GetDirectoryName($p)) {
        if ([IO.File]::GetAttributes($p) -band [IO.FileAttributes]::ReparsePoint) { throw "Linked path: $p" }
    }
}
if ((Get-FileHash -LiteralPath $site).Hash -ne $SiteHash -or
    (Get-FileHash -LiteralPath $Python).Hash -ne $PythonHash) { throw 'Local deployment pin mismatch' }
$config = Get-Content -LiteralPath $site -Raw | ConvertFrom-Json
if ($config.fleet_receipts -ne $folder -or ![IO.Directory]::Exists($folder) -or
    $config.validator_id -cnotmatch '^[0-9a-f]{64}$') { throw 'Check local receipt directory and validator ID' }

# Byte digests of the four unmodified 4464b7d8 blobs.
$pins = [ordered]@{
    'novovm-upgrade.py' = '6865BD3B9075FF0B26DF90A3927F923CDF2F7698F1C6D524EB647F767125F11C'
    'novovm-verify-release.py' = '1752E5C232EFF25B08FFC20658986766EFA63B1627A19E58285C00DA02E66CFE'
    'novovm-v17.json' = '1D67B7E4434F4AC00F14CAFDEC7F6BD3BEAF34F2DE2E9911A52FF44DFBA69CC9'
    'Watch-NovovmRelease.ps1' = '0B7C020A97A8D35E20B4297403AEA3291FD86B0C99E9C4E553018EF13320DD75'
}
$files = @{}
$zip = [IO.Compression.ZipFile]::OpenRead($Archive)
try {
    if ($zip.Entries.Count -ne $pins.Count) { throw 'Unexpected installer contents' }
    foreach ($name in $pins.Keys) {
        $entry = $zip.GetEntry($name)
        if (!$entry -or $entry.Length -gt 1MB) { throw "Invalid installer entry: $name" }
        $stream = $entry.Open()
        $bytes = [byte[]]::new($entry.Length)
        try {
            $stream.ReadExactly($bytes, 0, $bytes.Length)
            if ($stream.ReadByte() -ne -1) { throw "Unexpected trailing data: $name" }
        } finally { $stream.Dispose() }
        $dest = Join-Path $PSScriptRoot $name
        if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)) -ne $pins[$name]) {
            throw "Installer digest mismatch: $name"
        }
        if (Test-Path -LiteralPath $dest) {
            if (([IO.File]::GetAttributes($dest) -band [IO.FileAttributes]::ReparsePoint) -or
                (Get-FileHash -LiteralPath $dest).Hash -ne $pins[$name]) { throw "Conflicting file: $name" }
        } else { $files[$dest] = $bytes }
    }
} finally { $zip.Dispose() }

$job = "NOVOVM-4342385803560443-confirm-$($config.validator_id)"
if (!$PrepareOnly) {
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    $task = $scheduler.GetFolder('\').GetTask($job)
    $actions = $task.Definition.Actions
    # TASK_STATE_READY, single TASK_ACTION_EXEC
    if ($task.State -ne 3 -or $actions.Count -ne 1 -or $actions.Item(1).Type -ne 0 -or
        $actions.Item(1).Path -ne $Python -or $actions.Item(1).Arguments -notmatch '\sacknowledge\s') {
        throw 'Reconcile the original on-demand validator job before installation'
    }
}
$operation = if ($PrepareOnly) { 'prepare without notification' } else { 'start the original watcher' }
if (!$PSCmdlet.ShouldProcess($site, "Install $($files.Count) missing files and $operation")) { return }
$guard = [IO.File]::Open((Join-Path $PSScriptRoot 'watcher.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
try {
    if (Test-Path -LiteralPath (Join-Path $PSScriptRoot "prepare-$Seat.json")) { throw "Already prepared" }
    foreach ($dest in $files.Keys) {
        $tmp = Join-Path $PSScriptRoot ([IO.Path]::GetRandomFileName())
        $output = [IO.File]::Open($tmp, 'CreateNew', 'Write', 'None')
        try {
            try { $output.Write($files[$dest], 0, $files[$dest].Length); $output.Flush($true) } finally { $output.Dispose() }
            [IO.File]::Move($tmp, $dest)
        } finally { if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) } }
    }
    if ($PrepareOnly) {
        # The original prepare derives the job name before the task exists.
        # Never pass --fleet/--notify or write a watcher receipt here.
        $raw = & $Python -IB (Join-Path $PSScriptRoot 'novovm-upgrade.py') prepare --site $site
        if ($LASTEXITCODE -ne 0) { throw "Preparation failed ($LASTEXITCODE)" }
        $result = $raw | ConvertFrom-Json
        if ($result.action -ne 'prepare' -or $result.notified -isnot [bool] -or $result.notified -or
            $result.validator_id -cne $config.validator_id -or $result.confirmation_job -cne $job -or
            $result.missing.Count -ne 0) { throw 'Incomplete non-signing preparation' }
        $raw
        return
    }
    & (Join-Path $PSScriptRoot 'Watch-NovovmRelease.ps1') -Seat $Seat -Python $Python -PythonHash $PythonHash -SiteHash $SiteHash
} finally { $guard.Dispose() }
