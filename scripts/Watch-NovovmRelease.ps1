# Run from the deployment owner's protected installation, never a checkout or share.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Python,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$PythonHash,
    [Parameter(Mandatory)][ValidateSet('A','C','D')][string]$Seat,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$SiteHash
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (![IO.Path]::IsPathFullyQualified($Python) -or $Python.StartsWith('\\')) { throw 'Local interpreter required' }
$site = Join-Path $PSScriptRoot "$Seat-site.json"
$tool = Join-Path $PSScriptRoot 'novovm-upgrade.py'
$folder = Join-Path $PSScriptRoot 'receipts'
$pins = @{
    $Python = $PythonHash
    $site = $SiteHash
    $tool = '6865bd3b9075ff0b26df90a3927f923cdf2f7698f1c6d524eb647f767125f11c'
    (Join-Path $PSScriptRoot 'novovm-verify-release.py') = '1752e5c232eff25b08ffc20658986766efa63b1627a19e58285c00da02e66cfe'
    (Join-Path $PSScriptRoot 'novovm-v17.json') = '1d67b7e4434f4ac00f14cafdec7f6bd3beaf34f2de2e9911a52ff44dfba69cc9'
}
$watch = [IO.FileSystemWatcher]::new($folder, '*.json')
$watch.NotifyFilter = [IO.NotifyFilters]::FileName
$events = 'Created','Renamed','Error'
try {
    foreach ($kind in $events) {
        Register-ObjectEvent -InputObject $watch -EventName $kind -SourceIdentifier "fleet.$kind" | Out-Null
    }
    $watch.EnableRaisingEvents = $true
    do {
        foreach ($file in $pins.Keys) {
            if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $pins[$file]) {
                throw 'Deployment input changed'
            }
        }
        $raw = & $Python -IB $tool prepare --site $site --fleet $folder
        if ($LASTEXITCODE -ne 0) { throw "Preparation failed ($LASTEXITCODE)" }
        $result = $raw | ConvertFrom-Json
        if ($result.action -ne 'prepare') { throw 'Unexpected deployment receipt' }
        $next = Join-Path $PSScriptRoot "prepare-$Seat-$PID.tmp"
        [IO.File]::WriteAllText($next, $raw)
        [IO.File]::Move($next, (Join-Path $PSScriptRoot "prepare-$Seat.json"), $true)
        if ($result.notified -or $result.fleet_state -ne 'waiting') { break }
        $arrival = Wait-Event
        if ($arrival.SourceIdentifier -notin 'fleet.Created','fleet.Renamed') { throw 'Watch interrupted' }
        Remove-Event -EventIdentifier $arrival.EventIdentifier
    } while ($true)
} finally {
    $watch.Dispose()
    foreach ($kind in $events) { Unregister-Event -SourceIdentifier "fleet.$kind" -ErrorAction SilentlyContinue }
}
