#requires -Version 7.3
# Deployment owner only. Supply independently approved local paths and hashes.
# Creates no service, credentials, scheduled task or signing request.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][ValidateSet('A','C','D')][string]$Seat,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-f]{64}$')][string]$ValidatorId,
    [Parameter(Mandatory)][hashtable]$Paths,
    [Parameter(Mandatory)][hashtable]$Pins
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Seat = $Seat.ToUpperInvariant()
$id = $ValidatorId.ToLowerInvariant()
$site = [ordered]@{validator_id=$id;fleet_receipts=(Join-Path $PSScriptRoot 'receipts')}
$dirs = 'root','source','outbox','confirmation_mirror'
$inputs = 'node_config','trusted_aoem','anchor','preceding_parent','profile'
foreach ($name in ($dirs + $inputs + 'progress')) {
    $path = [string]$Paths[$name]
    if ($path -notmatch '^[a-z]:[\\/]' -or [IO.Path]::GetFullPath($path) -ne $path) {
        throw "Expected canonical absolute path for $name"
    }
    $site[$name] = $path
    if ($name -in $inputs) {
        $pin = [string]$Pins[$name]
        if ($pin -notmatch '^[a-f0-9]{64}$' -or (Get-FileHash -LiteralPath $path).Hash -ne $pin) {
            throw "Missing or mismatched deployment pin for $name"
        }
        $site["$($name)_sha256"] = $pin.ToLowerInvariant()
    }
}
if (![IO.File]::Exists($site.progress)) { throw 'Missing resident progress report' }
$folders = @($PSScriptRoot,$site.fleet_receipts,(Join-Path $site.confirmation_mirror $id))
foreach ($name in $dirs) { $folders += $site[$name] }
foreach ($path in ($folders + @($site.progress) + @($inputs | ForEach-Object { $site[$_] }))) {
    if ([IO.DriveInfo]::new($path.Substring(0,1)).DriveType -ne 'Fixed') { throw 'Local storage required' }
    for ($p=$path; $p; $p=[IO.Path]::GetDirectoryName($p)) {
        if ([IO.File]::GetAttributes($p) -band [IO.FileAttributes]::ReparsePoint) { throw "Linked path: $p" }
    }
    if ($path -in $folders -and ![IO.Directory]::Exists($path)) { throw "Missing directory: $path" }
}
$file = Join-Path $PSScriptRoot "$Seat-site.json"
$bytes = [Text.Encoding]::UTF8.GetBytes(($site | ConvertTo-Json -Compress))
$hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
if (Test-Path -LiteralPath $file) {
    if (([IO.File]::GetAttributes($file) -band [IO.FileAttributes]::ReparsePoint) -or
        (Get-FileHash -LiteralPath $file).Hash -ne $hash) { throw 'Existing site differs' }
} elseif ($PSCmdlet.ShouldProcess($file, 'Create local site for independent review')) {
    $tmp = Join-Path $PSScriptRoot ([IO.Path]::GetRandomFileName())
    $output = [IO.File]::Open($tmp,'CreateNew','Write','None')
    try {
        try { $output.Write($bytes,0,$bytes.Length); $output.Flush($true) } finally { $output.Dispose() }
        [IO.File]::Move($tmp,$file)
    } finally { if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) } }
}
[pscustomobject]@{Site=$file;ReviewSha256=$hash;Installed=[IO.File]::Exists($file)}
