# Windows qualification only. The original Rust fixture owns all timing and transactions.
param(
    [Parameter(Mandatory)][string]$Driver,
    [Parameter(Mandatory)][string]$Library,
    [Parameter(Mandatory)][string]$ExpectedLibraryHash,
    [Parameter(Mandatory)][string]$Evidence,
    [switch]$ExperimentalAdaptiveReads,
    [switch]$Preflight,
    # Historical controls only. Supply the original run's external sha256.txt
    # (node, driver, AOEM in that order), never a fresh inventory of the binaries.
    [string]$FrozenReleaseRoot,
    [string]$FrozenManifest,
    [switch]$VerifyArtifactsOnly
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Set-Location "$PSScriptRoot/.."
$frozen = $PSBoundParameters.ContainsKey('FrozenReleaseRoot')
if ($frozen -ne $PSBoundParameters.ContainsKey('FrozenManifest')) {
    throw 'FrozenReleaseRoot and FrozenManifest are required together'
}
if ($frozen) {
    $release = (Get-Item -LiteralPath $FrozenReleaseRoot).FullName.TrimEnd('\')
    $pins = (Get-Item -LiteralPath $FrozenManifest).FullName
    if ($pins.StartsWith("$release\", [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Use a separately retained run manifest outside the frozen directory'
    }
    $expected = @(Get-Content -LiteralPath $pins)
    if ($expected.Count -ne 3 -or @($expected -notmatch '^[0-9a-f]{64}$').Count) {
        throw 'Expected exactly three SHA-256 lines in the historical manifest'
    }
} else {
    $release = (Resolve-Path target/runtime-rebuild/release).Path
}
$driver = (Resolve-Path -LiteralPath $Driver).Path
if (!$driver.StartsWith("$release\", [StringComparison]::OrdinalIgnoreCase)) { throw 'Release driver required' }
$node = (Resolve-Path -LiteralPath "$release/novovm-node.exe").Path
$library = (Resolve-Path -LiteralPath $Library).Path
$manifest = @($node,$driver,$library) | ForEach-Object { (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant() }
if ($manifest[2] -ne $ExpectedLibraryHash) { throw 'Unexpected AOEM hash' }
if ($frozen) {
    foreach ($i in 0..2) {
        if ($expected[$i] -ne $manifest[$i]) { throw "Frozen artifact hash mismatch at manifest line $($i+1)" }
    }
}
if ($VerifyArtifactsOnly) {
    [pscustomobject]@{ frozen_control=$frozen; sha256=$manifest; workload_started=$false } | ConvertTo-Json
    return
}
$power = @(Get-CimInstance -Namespace root/wmi -ClassName BatteryStatus)
if (!$power.Count -or ($power | Where-Object { !$_.PowerOnline })) { throw 'AC required' }
$dir = New-Item -ItemType Directory -Path $Evidence
if ($frozen) {
    Write-Warning 'Historical control only. Not a current mainline release result.'
    [pscustomobject]@{ frozen_control=$true; release_eligible=$false; source_manifest=$pins; sha256=$manifest } |
        ConvertTo-Json | Set-Content -LiteralPath "$dir/frozen-control.json"
}
$manifest | Set-Content "$dir/sha256.txt"
$env:NOVOVM_RESIDENT_NODE_BINARY = $node
$env:NOVOVM_AOEM_TEST_LIBRARY = $library
$env:NOVOVM_RESIDENT_TEST_EXECUTION_BACKEND = 'cpu_callbacks'
$env:NOVOVM_NATIVE_LOAD_TRANSACTIONS = if ($Preflight) {'1024'} else {'65536'}
$env:NOVOVM_NATIVE_LOAD_BATCH_SIZE = '1024'
$env:NOVOVM_NATIVE_ADAPTIVE_READS = if ($ExperimentalAdaptiveReads) { '1' } else { '0' }
$env:NOVOVM_NATIVE_QUERY_BATCH = '128'
Remove-Item Env:NOVOVM_PROFILE_STAGES,Env:NOVOVM_NATIVE_LOAD_DIAGNOSTICS,Env:NOVOVM_NATIVE_EXECUTION_PIPELINE_PROGRESS_REPORT_INTERVAL_MS,Env:AOEM_SEMANTIC_GRAPH_V2_WORKERS -ErrorAction SilentlyContinue
& $driver original_native_sdk_65536_final_receipts_and_cold_economics --ignored --nocapture --test-threads=1 *> "$dir/load.log"
$code = $LASTEXITCODE
$line = Select-String -Path "$dir/load.log" -Pattern 'native original-tick load artifacts=(.+)$'
if (!$line) { throw 'Missing fixture output' }
$source = $line.Matches[0].Groups[1].Value.Trim()
if (!(Test-Path -LiteralPath "$source/report.json")) { throw "No report from fixture ($code), see $dir/load.log" }
Copy-Item -LiteralPath "$source/report.json" -Destination "$dir/report.json"
if ($code) { throw "Fixture failed ($code), see $dir/load.log" }
$r = Get-Content "$dir/report.json" -Raw | ConvertFrom-Json
if ($r.transport -ne 'native_novorudp_apfl' -or $r.signature_generation_timed -or !$r.passed -or !$r.cold_recovery_pass -or !$r.receipt_nonce_sequence_verified -or
    !$r.account_amount_and_receipt_fee_conservation -or $r.transactions_not_receipt_query_observed_on_all_four -ne 0 -or
    $r.counts.successful_transactions -ne [int]$env:NOVOVM_NATIVE_LOAD_TRANSACTIONS -or $r.counts.business_failed_transactions -ne 0 -or
    $r.real_processes -ne 4 -or $r.real_machines -ne 1 -or $r.diagnostics_enabled -or
    $r.backend -ne 'cpu_callbacks' -or $r.window -ne 8192 -or $r.query_batch -ne 128 -or $r.batch_size -ne 1024 -or
    $r.binary_sha256 -ne "0x$($manifest[0])" -or $r.aoem_sha256 -ne "0x$($manifest[2])") { throw 'Invalid sample' }
if ($ExperimentalAdaptiveReads -and !$r.adaptive_reads) { throw 'Driver lacks experimental read policy' }
if ($Preflight) { Write-Output 'Preflight only'; return }
if (!$r.full_65536_workload -or $r.transactions -ne 65536 -or $r.latency_us.sample_count -ne 65536 -or $r.receipt_fee_total -ne '2949120') { throw 'Incomplete load' }
$history = Get-Content artifacts/audit/native-tps-forward-progress-20261024/samepath-measurements.json -Raw | ConvertFrom-Json
$base = @($history.runs | Where-Object label -like 'samepath-final-*')
if ($base.Count -ne 2) { throw 'Historical pair missing' }
$reference = ($base | Measure-Object success -Sum).Sum / ($base | Measure-Object seconds -Sum).Sum
$r | Select-Object successful_tps,elapsed_seconds,latency_us,cold_recovery_pass | ConvertTo-Json
if ($ExperimentalAdaptiveReads) { throw 'Experimental evidence only. Frozen polling policy required for release.' }
if ($frozen) { throw 'Historical control recorded. A frozen run cannot qualify the current release.' }
if ($r.successful_tps -lt $reference) { throw "Below $reference client TPS. Hold freeze for comparison." }
