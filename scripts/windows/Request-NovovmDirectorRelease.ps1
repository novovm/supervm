#Requires -Version 7.4
# Original user's host. No command accepts signing material or a consent bit.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Review,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ReviewSha256,
    [Parameter(Mandatory)][string]$SignerDirectory,
    [Parameter(Mandatory)][string]$Runtime,
    [Parameter(Mandatory)][System.Collections.IDictionary]$InstalledPins
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![Environment]::UserInteractive -or
    ([Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Use the original non-elevated desktop' }

$chain = [uint64]4342385803560443
$genesis = '831e497a8eceec46c0f562d434054e3b0d09e24df85672cf626b6f2f9f88bcfe'
$director = '9045484ad67146d3109302b47edaf735e0394500b8aead135b225dc2b818b995'
$store = [IO.Path]::GetFullPath("$env:LOCALAPPDATA/NOVOVM/$chain/technical-director")
$vault = [IO.Path]::GetFullPath("$store/uca-registration")
$name = [Text.Encoding]::UTF8.GetBytes($vault.ToLowerInvariant() + "`0" + $chain + "`0" + $genesis)
$appId = 'Acode.Uca.' + [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($name)).ToLowerInvariant().Substring(0,32)

function Get-PinnedPath([string]$Path, [string]$Name) {
    $pin = $InstalledPins[$Name]
    if ($pin -isnot [string] -or $pin -notmatch '^[0-9a-fA-F]{64}$' -or ![IO.Path]::IsPathFullyQualified($Path) -or
        (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $pin) { throw "Untrusted $Name" }
    return [IO.Path]::GetFullPath($Path)
}

$owner = Get-Content -Raw -LiteralPath (Get-PinnedPath "$store/identity.public.json" 'identity.public.json') | ConvertFrom-Json
$key = [Convert]::FromHexString($owner.public_key_hex)
$ref = [Security.Cryptography.SHA256]::HashData([byte[]]([Text.Encoding]::ASCII.GetBytes("uca-primary-key-ref-v2mldsa65`0") + $key))
if ($key.Length -ne 1952 -or [Convert]::ToHexString($ref) -ne $director -or $owner.identity -cne "uca:$director" -or
    !$owner.backup_verified -or !$owner.appcontainer -or !$owner.network_blocked -or
    !(Test-Path -LiteralPath "$env:LOCALAPPDATA/Packages/$appId" -PathType Container)) { throw 'Missing original protected director identity' }

$launcher = Get-PinnedPath "$SignerDirectory/uca-appcontainer.exe" 'uca-appcontainer.exe'
$start = [Diagnostics.ProcessStartInfo]::new($launcher)
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardInput = $start.RedirectStandardOutput = $start.RedirectStandardError = $true
$start.ArgumentList.Add($appId)
foreach ($file in 'novovm-uca-signer.exe','signer-runtime.dll','vcruntime140.dll','vcruntime140_1.dll','msvcp140.dll') {
    $path = if ($file -eq 'signer-runtime.dll') { $Runtime } else { "$SignerDirectory/$file" }
    $verified = Get-PinnedPath $path $file
    if ($file -in 'novovm-uca-signer.exe','signer-runtime.dll') { $start.ArgumentList.Add($verified) }
    $start.ArgumentList.Add($InstalledPins[$file].ToLowerInvariant())
}

# Hold a single review open across confirmation. A second launch cannot race a
# pending response for the same review. Keep the separate signed file immutable.
$inputFile = [IO.File]::Open($Review,'Open','Read','None')
try {
    $issued = Join-Path ([IO.Path]::GetDirectoryName($inputFile.Name)) 'DirectorRelease.json'
    if ((Test-Path -LiteralPath $issued) -or
        (Get-Process novovm-uca-signer,uca-appcontainer,novovm-enrollment -ErrorAction SilentlyContinue)) {
        throw 'Existing issuance or pending owner operation. Reconcile before continuing.'
    }
    if ($inputFile.Length -gt 65536 -or
        [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($inputFile)) -ne $ReviewSha256) {
        throw 'Review digest or size mismatch'
    }
    $inputFile.Position = 0
    $proposal = [Text.Json.Nodes.JsonNode]::Parse($inputFile)
    $reviewed = $proposal.ToJsonString() | ConvertFrom-Json
    if ($reviewed.issuer -cne '3012600' -or $reviewed.status -cne 'unsigned_review' -or
        $reviewed.upgrade_sha256 -cnotmatch '^[0-9a-f]{64}$' -or
        $reviewed.verified -isnot [bool] -or $reviewed.verified -or
        $reviewed.upgrade_review.previous -ne 16 -or $reviewed.upgrade_review.next -ne 17) {
        throw 'Expected a V16 to V17 package review'
    }
    $payload = [ordered]@{
        chain_id = $chain
        genesis = [int[]][Convert]::FromHexString($genesis)
        runtime_sha256 = $InstalledPins['signer-runtime.dll'].ToLowerInvariant()
        upgrade_review = $reviewed.upgrade_review
    } | ConvertTo-Json -Depth 16 -Compress
    if ([Text.Encoding]::UTF8.GetByteCount($payload) -gt 16384) { throw 'Oversized signer request' }

    $proc = [Diagnostics.Process]::Start($start)
    try {
        $out = $proc.StandardOutput.ReadToEndAsync()
        $err = $proc.StandardError.ReadToEndAsync()
        $proc.StandardInput.Write($payload)
        $proc.StandardInput.Close()
        $proc.WaitForExit()
        if ($proc.ExitCode) { throw "AppContainer exited $($proc.ExitCode)" }
        $response = $out.GetAwaiter().GetResult() | ConvertFrom-Json
        if ($response.ok -ne $true) {
            if ($response.error -match 'upgrade cancelled') { throw 'Owner cancelled upgrade' }
            throw 'Director request rejected'
        }
    } finally { $proc.Dispose() }

    $data = $response.data
    if (($data.psobject.Properties.Name | Sort-Object) -join ',' -cne 'public_key,signature,upgrade' -or
        $data.signature.Length -ne 3309 -or [Convert]::ToHexString([byte[]]$data.public_key) -ne $owner.public_key_hex -or
        ![Text.Json.Nodes.JsonNode]::DeepEquals($proposal['upgrade_review'],
            [Text.Json.Nodes.JsonNode]::Parse(($data.upgrade | ConvertTo-Json -Depth 16 -Compress)))) {
        throw 'Unexpected signer response'
    }
    $bytes = [Text.Encoding]::UTF8.GetBytes(($data | ConvertTo-Json -Depth 16 -Compress))
    $file = [IO.File]::Open($issued,'CreateNew','Write','None')
    try { $file.Write($bytes); $file.Flush($true) } finally { $file.Dispose() }
    # Only the independent release verifier can mark this response as verified.
    Get-FileHash -LiteralPath $issued -Algorithm SHA256
} finally { $inputFile.Dispose() }
