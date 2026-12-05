param(
    [Parameter(Mandatory)][string]$Library,
    [Parameter(Mandatory)][string]$ExpectedSha256,
    [Parameter(Mandatory)][string]$AoemRoot,
    [Parameter(Mandatory)][string]$AoemCommit,
    [Parameter(Mandatory)][string]$OutputDir,
    [switch]$Qualification
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$libraryPath = (Get-Item -LiteralPath $Library).FullName
$actual = (Get-FileHash -LiteralPath $libraryPath).Hash.ToLowerInvariant()
if ($ExpectedSha256 -notmatch '^[0-9a-fA-F]{64}$' -or $actual -ine $ExpectedSha256) {
    throw 'AOEM Android library SHA-256 mismatch'
}
$embedded = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($libraryPath))
$qualificationOnly = $embedded.Contains('aoem-nov-b2-wallet-qualification-only-v1')
$productionDisabled = $embedded.Contains('aoem-nov-b2-wallet-production-disabled-v1')
if ($Qualification) {
    if (-not $qualificationOnly -or $productionDisabled) { throw 'AOEM library lacks the isolated B2 wallet qualification marker' }
    $walletScope = 'qualification-only'
} else {
    if (-not $productionDisabled -or $qualificationOnly) { throw 'Release requires a B2 verification-only AOEM library' }
    $walletScope = 'verification-only'
}
$source = (git -C $AoemRoot rev-parse HEAD).Trim()
if ($source -ne $AoemCommit) { throw 'AOEM header checkout differs from the supplied commit' }
$header = 'crates/ffi/aoem-ffi/include/aoem.h'
git -C $AoemRoot diff --quiet $source -- $header

$stage = Join-Path ([IO.Path]::GetFullPath($OutputDir)) 'aoem-crypto-android-arm64-0.1.0'
$include = Join-Path $stage 'include'
$abi = Join-Path $stage 'jni/arm64-v8a'
foreach ($dir in @($include,$abi)) { [void][IO.Directory]::CreateDirectory($dir) }
Copy-Item -LiteralPath $libraryPath -Destination (Join-Path $abi 'libaoem_ffi.so')
Copy-Item -LiteralPath (Join-Path $AoemRoot $header) -Destination (Join-Path $include 'aoem.h')
[ordered]@{
    module = 'AOEM Crypto SDK'
    version = '0.1.0'
    source_commit = $source
    platform = 'android'
    abi = 'arm64-v8a'
    api = 24
    library_sha256 = $actual
    nov_b2_wallet_scope = $walletScope
    header_sha256 = (Get-FileHash -LiteralPath (Join-Path $include 'aoem.h')).Hash.ToLowerInvariant()
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $stage 'manifest.json') -Encoding utf8

$zip = if ($Qualification) { "$stage.qualification.zip" } else { "$stage.zip" }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -Force
Get-FileHash -LiteralPath $zip
