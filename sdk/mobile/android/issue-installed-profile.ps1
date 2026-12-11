param(
    [Parameter(Mandatory)][string]$BaseProfile,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$BaseProfileSha256,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$AndroidAoemSha256,
    [Parameter(Mandatory)][string]$OutputDir
)

$ErrorActionPreference = 'Stop'
$source = Get-Item -LiteralPath $BaseProfile
if ((Get-FileHash -LiteralPath $source.FullName -Algorithm SHA256).Hash -ine $BaseProfileSha256) {
    throw 'Base installed profile differs from its independently pinned digest.'
}
$profile = Get-Content -Raw -LiteralPath $source.FullName | ConvertFrom-Json -AsHashtable -Depth 32
if (!$profile.verification -or @($profile.seeds).Count -ne 2 -or @($profile.seeds | Where-Object { !$_.contact }).Count) {
    throw 'The base profile must contain chain verification and two pinned bootstrap contacts.'
}
$locators = @($profile.seeds | Where-Object locator | ForEach-Object locator)
if (@($locators | Sort-Object -Unique).Count -ne $locators.Count -or
    @($locators | Where-Object { $_ -notmatch '^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}\.json$' -or $_ -ieq 'installed-discovery.json' }).Count) {
    throw 'The base profile must use distinct portable locator filenames.'
}
foreach ($locator in $locators) {
    $null = Get-Item -LiteralPath (Join-Path $source.DirectoryName $locator)
}

$destination = [IO.Path]::GetFullPath($OutputDir)
if (Test-Path -LiteralPath $destination) { throw 'Use a new profile output directory.' }
$discovery = Join-Path $destination 'config/discovery'
$null = New-Item -ItemType Directory -Path $discovery
$profile.library = 'runtime/libaoem_ffi.so'
$profile.library_sha256 = $AndroidAoemSha256.ToLowerInvariant()
$path = Join-Path $discovery 'installed-discovery.json'
$profile | ConvertTo-Json -Depth 32 -WarningAction Stop | Set-Content -Encoding utf8NoBOM -LiteralPath $path
foreach ($locator in $locators) {
    Copy-Item -LiteralPath (Join-Path $source.DirectoryName $locator) -Destination $discovery
}
$files = @(Get-ChildItem -LiteralPath $discovery -File | Sort-Object Name | ForEach-Object {
    [ordered]@{
        path = "config/discovery/$($_.Name)"
        sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
})
$profileSha256 = ($files | Where-Object { $_.path -ceq 'config/discovery/installed-discovery.json' }).sha256
$receipt = [ordered]@{
    platform = 'android-arm64-v8a'
    chain_id = $profile.chain_id
    client_profile_issuance = [ordered]@{
        base_profile_sha256 = $BaseProfileSha256.ToLowerInvariant()
        profile_sha256 = $profileSha256
    }
    aoem_library = $profile.library
    aoem_sha256 = $profile.library_sha256
    artifacts = $files
}
$receipt | ConvertTo-Json -Depth 6 | Set-Content -Encoding utf8NoBOM -LiteralPath (Join-Path $destination 'android-profile-issuance.json')
Get-FileHash -LiteralPath $path -Algorithm SHA256
