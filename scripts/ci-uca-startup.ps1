# Qualification only. CI pins independent artifacts with H0_{WINDOWS,LINUX}_{URL,SHA256}.
$ErrorActionPreference = 'Stop'
function Invoke-StartupTest([string]$Features, [string]$Name) {
    $options = @('test', '-p', 'novovm-node', '--features', $Features, '--lib', $Name, '--locked', '--', '--ignored')
    $listed = & cargo @options --list
    if ($LASTEXITCODE -ne 0 -or @($listed -like "*::${Name}: test").Count -ne 1) {
        throw "Missing or ambiguous startup test $Name"
    }
    & cargo @options --test-threads=1 --nocapture
    if ($LASTEXITCODE -ne 0) { throw "Startup test failed $Name" }
}

Invoke-StartupTest 'iroh-transport' 'actual_uca_startup_rejects_manifest_only_before_database_open'
if ($env:H0_URL -or $env:H0_DIGEST) {
    if ($env:H0_DIGEST -notmatch '^[a-f0-9]{64}$' -or $env:H0_URL -notmatch '^https://') {
        throw 'Invalid H0 artifact configuration'
    }
    $path = Join-Path $env:RUNNER_TEMP $(if ($IsWindows) { 'qualification.dll' } else { 'libqualification.so' })
    Invoke-WebRequest -Uri $env:H0_URL -OutFile $path
    $env:NOV_H0_TEST_SHA256 = $env:H0_DIGEST.ToUpperInvariant()
} else {
    if ($env:H0_BUILD_DIGEST -notmatch '^[a-f0-9]{64}$') { throw 'Missing H0 build digest or independent artifact pin' }
    $name = if ($IsWindows) { 'genesis_pair_qualification.dll' } else { 'libgenesis_pair_qualification.so' }
    $path = Join-Path $env:RUNNER_TEMP "h0/$name"
    $env:NOV_H0_TEST_SHA256 = $env:H0_BUILD_DIGEST.ToUpperInvariant()
}
if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -cne $env:NOV_H0_TEST_SHA256) {
    throw 'H0 qualification artifact digest mismatch'
}
$env:NOV_H0_TEST_DLL = $path
$features = 'iroh-transport,genesis-pair-qualification'
Invoke-StartupTest $features 'actual_uca_startup_three_pins_reopen_and_legacy_asset_rejection'
if ($IsWindows) {
    Invoke-StartupTest $features 'actual_uca_startup_protected_windows_keys_and_cold_reopen'
}
