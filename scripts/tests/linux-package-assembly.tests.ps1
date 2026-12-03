# Run the ORIGINAL packager end to end with synthetic inputs and external-tool
# stubs. This tests assembly, not Linux compilation or executable qualification.
# Keep all generated evidence; never touch a real package, runtime or database.
param([ValidateSet('x86_64-unknown-linux-gnu', 'x86_64-pc-windows-msvc')][string]$Target = 'x86_64-unknown-linux-gnu')
$ErrorActionPreference = 'Stop'
$windowsPackage = $Target -eq 'x86_64-pc-windows-msvc'
$platform = if ($windowsPackage) { 'windows' } else { 'linux' }
$platformId = "$platform-x86_64"
$expectedBinaryCount = if ($windowsPackage) { 11 } else { 10 }
$coreName = if ($windowsPackage) { 'aoem_ffi.dll' } else { 'libaoem_ffi.so' }
$binarySuffix = if ($windowsPackage) { '.exe' } else { '' }
$source = (Resolve-Path (Join-Path $PSScriptRoot '../novovm-package-product-linux.ps1')).Path
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$fixture = Join-Path $repo ('artifacts/audit/linux-package-assembly-' + [Guid]::NewGuid().ToString('N'))
foreach ($directory in @('scripts', 'docs', "aoem/$platform/core/bin", 'aoem/manifest', 'aoem/config', 'crates/novovm-node/src', 'build')) {
  New-Item -ItemType Directory -Path (Join-Path $fixture $directory) -Force | Out-Null
}
$packager = Join-Path $fixture 'scripts/novovm-package-product-linux.ps1'
Copy-Item -LiteralPath $source -Destination $packager
$tokens = $null
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($source, [ref]$tokens, [ref]$parseErrors)
if ($parseErrors.Count) { throw $parseErrors }
foreach ($name in @('metadataFiles', 'packageDocs', 'platformResources')) {
  $assignments = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.AssignmentStatementAst] -and
      $node.Left.Extent.Text -eq ('$' + $name)
  }, $true))
  if ($assignments.Count -ne 1) { throw "Expected one $name input list" }
  . ([scriptblock]::Create($assignments[0].Extent.Text))
}
foreach ($name in $metadataFiles) {
  [IO.File]::WriteAllText((Join-Path $fixture "aoem/$name"), 'synthetic metadata')
}
foreach ($name in $packageDocs) {
  [IO.File]::WriteAllText((Join-Path $fixture "docs/$name"), "synthetic document: $name")
}
foreach ($name in $platformResources) {
  $resourceTarget = Join-Path $fixture $name
  New-Item -ItemType Directory -Path ([IO.Path]::GetDirectoryName($resourceTarget)) -Force | Out-Null
  Copy-Item -LiteralPath (Join-Path $repo $name) -Destination $resourceTarget
}
$core = Join-Path $fixture "aoem/$platform/core/bin/$coreName"
$artifactBytes = if ($windowsPackage) {
  $peBytes = [byte[]]::new(90)
  $peBytes[0]=0x4d; $peBytes[1]=0x5a; $peBytes[60]=64
  $peBytes[64]=0x50; $peBytes[65]=0x45; $peBytes[68]=0x64; $peBytes[69]=0x86
  $peBytes[88]=0x0b; $peBytes[89]=0x02
  $peBytes
} else {
  $elfBytes = [byte[]]::new(20)
  $elfBytes[0]=0x7f; $elfBytes[1]=0x45; $elfBytes[2]=0x4c; $elfBytes[3]=0x46
  $elfBytes[4]=2; $elfBytes[5]=1; $elfBytes[18]=62
  $elfBytes
}
[IO.File]::WriteAllBytes($core, $artifactBytes)
$coreSha = (Get-FileHash -LiteralPath $core -Algorithm SHA256).Hash.ToLowerInvariant()
$aoemPlatformRoot = Join-Path $fixture "aoem/$platform"
$aoemPlatformManifest = Join-Path $aoemPlatformRoot 'manifest.json'
$aoemSourceCommit = 'abcdef0123456789abcdef0123456789abcdef01'
$aoemLockSha256 = 'd' * 64
[IO.File]::WriteAllText($aoemPlatformManifest, (@{
  profile='fullmax'; platform=$platform; source_commit=$aoemSourceCommit
  source=@{commit=$aoemSourceCommit;dirty=$false}; cargo_lock_sha256=$aoemLockSha256
  proof_scope='native-uca-v1'; sample_signing_providers_included=$false
} | ConvertTo-Json))
$novovmLock = Join-Path $fixture 'Cargo.lock'
[IO.File]::WriteAllText($novovmLock, 'version = 4')
$aoemPlatformManifestSha = (Get-FileHash -LiteralPath $aoemPlatformManifest).Hash.ToLowerInvariant()
[IO.File]::WriteAllLines((Join-Path $aoemPlatformRoot 'CHECKSUMS.sha256'),
  [string[]]@("$coreSha  core/bin/$coreName", "$aoemPlatformManifestSha  manifest.json"))
[IO.File]::WriteAllText((Join-Path $fixture 'aoem/aoem-sdk-manifest.json'),
  (@{platforms=@{$platformId=@{library_sha256=$coreSha}}} | ConvertTo-Json -Depth 4))
foreach ($name in @('aoem/manifest/aoem-manifest.json', 'aoem/config/aoem-runtime-profile.json')) {
  [IO.File]::WriteAllText((Join-Path $fixture $name), '{}')
}
[IO.File]::WriteAllText((Join-Path $fixture 'crates/novovm-node/src/product_delivery_journal.rs'), 'novovm-product-delivery-journal/v1')
$fixtureState = @{commit='1234567890123456789012345678901234567890';root=$fixture;buildCalls=0;contracts=@();qualificationCalls=0;qualificationMode='valid'}
$fixtureState.nodeServiceMode = 'valid'
$fixtureState.clientProfileMode = 'valid'
function git {
  $global:LASTEXITCODE = 0
  if ($args[0] -eq 'status') { return }
  if ($args[0] -eq 'rev-parse' -and $args[1] -eq 'HEAD') { return $fixtureState.commit }
  throw "Unexpected git call: $args"
}
function rustup {
  $global:LASTEXITCODE = 0
  if (($args -join ' ') -ne 'target list --installed') { throw "Unexpected rustup call: $args" }
  $Target
}
function cargo {
  $global:LASTEXITCODE = 0
  if ($args[0] -eq 'metadata') {
    @{packages=@(@('novovm-node', 'novovm-relay', 'novovmctl', 'novovm-exec') | ForEach-Object {
      @{name=$_;id="path+file://fixture#$_@0.1.0"}
    })} | ConvertTo-Json -Depth 4 -Compress
    return
  }
  $fixtureState.buildCalls++
  $index = [Array]::IndexOf($args, '--bin')
  if ($index -lt 0) { throw "Unexpected cargo call: $args" }
  $name = $args[$index + 1]
  $package = $args[[Array]::IndexOf($args, '-p') + 1]
  $featureIndex = [Array]::IndexOf($args, '--features')
  $features = if ($featureIndex -ge 0) { @($args[$featureIndex + 1].Split(',')) } else { @() }
  $fixtureState.contracts += @{package=$package;binary=$name;features=$features}
  $artifact = Join-Path $fixtureState.root "build/$name$binarySuffix"
  $alias = $artifact + '.deps'
  [IO.File]::WriteAllBytes($alias, $artifactBytes)
  if (!(Test-Path -LiteralPath $artifact)) {
    New-Item -ItemType HardLink -Path $artifact -Target $alias | Out-Null
  }
  if ($fixtureState.tamper -and $fixtureState.buildCalls -eq 10) {
    # Another write through Cargo's deps alias after the first hash was pinned.
    [IO.File]::WriteAllBytes((Join-Path $fixtureState.root "build/novovm-node$binarySuffix.deps"), [byte[]]@(1, 2, 3, 4))
  }
  @{reason='compiler-artifact';package_id="path+file://fixture#$package@0.1.0";features=$features;target=@{name=$name;kind=@('bin')};executable=$artifact} | ConvertTo-Json -Compress
}
# Only this synthetic command path is stubbed. The production packager still
# invokes its exact Cargo-reported ctl, with no skip/injection option.
$runtimeFixtureCommand = Join-Path $fixture "build/novovmctl$binarySuffix"
$clientFixtureCommand = Join-Path $fixture "build/novovm-native-client$binarySuffix"
$clientProfilePreflight = {
  param([Parameter(ValueFromRemainingArguments)]$ClientArguments)
  if ($ClientArguments.Count -ne 3 -or $ClientArguments[1] -cne 'check-installed-profile' -or
      (Get-FileHash -LiteralPath $ClientArguments[0]).Hash -ne $ClientArguments[2]) {
    throw 'Profile validation must use the native Client and exact pinned profile'
  }
  if ($ClientArguments[0] -match '[\\/]\.?(?:[^\\/]+)\.staging\.[a-f0-9]+[\\/]') {
    $stagedDiscovery = Split-Path -Parent $ClientArguments[0]
    $stagedProfile = Get-Content -LiteralPath $ClientArguments[0] -Raw | ConvertFrom-Json
    $stagedLibrary = Join-Path $stagedDiscovery $stagedProfile.library
    if ((Split-Path -Leaf $ClientArguments[0]) -cne 'installed-discovery.json' -or
        (Get-FileHash -LiteralPath $stagedLibrary).Hash -ne $stagedProfile.library_sha256) {
      throw 'Native preflight must see the portable profile and its copied runtime'
    }
    foreach ($locator in @($stagedProfile.seeds | Where-Object locator | ForEach-Object locator)) {
      if ((Get-FileHash -LiteralPath (Join-Path $stagedDiscovery $locator)).Hash -ne
          (Get-FileHash -LiteralPath (Join-Path $fixtureState.root $locator)).Hash) {
        throw 'Native preflight must see the exact copied locator bytes'
      }
    }
  } elseif ($fixtureState.clientProfileMode -ne 'install-reject') {
    throw 'Package preflight must run in staging before publication'
  }
  $global:LASTEXITCODE = if ($fixtureState.clientProfileMode -eq 'valid') { 0 } else { 22 }
}
Set-Item -LiteralPath ('Function:\global:' + $clientFixtureCommand) -Value $clientProfilePreflight
if ($windowsPackage) {
  $nodeFixtureCommand = Join-Path $fixture "build/novovm-node$binarySuffix"
  Set-Item -LiteralPath ('Function:\global:' + $nodeFixtureCommand) -Value {
    param([Parameter(ValueFromRemainingArguments)]$NodeArguments)
    if ($NodeArguments.Count -ne 1 -or $NodeArguments[0] -cne '--service-contract') {
      throw 'Node service preflight must be an offline contract query of the actual built executable'
    }
    $global:LASTEXITCODE = 0
    if ($fixtureState.nodeServiceMode -eq 'nonzero') { $global:LASTEXITCODE = 19; return '{}' }
    $contract = @{schema_version=1;contract='windows-scm-existing-v1';platform='windows';supported=$true;entry='native_execution_tick';start_mode='existing';service_started=$false;database_opened=$false;custody_accessed=$false}
    if ($fixtureState.nodeServiceMode -eq 'wrong-contract') { $contract.contract = 'not-a-service' }
    if ($fixtureState.nodeServiceMode -eq 'side-effect') { $contract.database_opened = $true }
    $contract | ConvertTo-Json -Compress
  }
}
Set-Item -LiteralPath ('Function:\global:' + $runtimeFixtureCommand) -Value {
  param([Parameter(ValueFromRemainingArguments)]$RuntimeArguments)
  $fixtureState.qualificationCalls++
  if ($RuntimeArguments.Count -ne 6 -or $RuntimeArguments[0] -cne 'native-identity' -or
      $RuntimeArguments[1] -cne 'qualify-runtime' -or $RuntimeArguments[2] -cne '--library' -or
      $RuntimeArguments[3] -ne $core -or
      $RuntimeArguments[4] -cne '--library-sha256' -or $RuntimeArguments[5] -cne $coreSha) {
    throw 'Original runtime preflight must consume the exact built ctl, selected core and independent pin'
  }
  $global:LASTEXITCODE = 0
  if ($fixtureState.qualificationMode -eq 'nonzero') {
    $global:LASTEXITCODE = 17
    return '{}'
  }
  $report = @{
    ok=$true; command='native-identity'; data=@{
      action='qualify-runtime'; qualification='ml-dsa-65-native-verification-owner'; algorithm='ML-DSA-65';
      signature_suite=65; library=$RuntimeArguments[3]; library_sha256=$RuntimeArguments[5];
      verification_qualified=$true; scalar_verification_kat_passed=$true;
      unified_semantic_verification_kat_passed=$true; mixed_batch_verification_kat_passed=$true;
      primitive_sign_interface_size_checked=$true; signing_tested=$false; keygen_tested=$false;
      protected_key_created=$false; custody_accessed=$false; database_created=$false;
      service_started=$false; whole_node_post_quantum_qualified=$false
    }
  }
  if ($windowsPackage -and [IO.Path]::DirectorySeparatorChar -eq '\') {
    # Match the real Rust canonicalize() report, not only PowerShell's DOS path.
    $report.data.library = '\\?\' + $RuntimeArguments[3]
  }
  switch ($fixtureState.qualificationMode) {
    'missing' { $report.Remove('data') }
    'wrong-hash' { $report.data.library_sha256 = '0' * 64 }
    'wrong-library' { $report.data.library = Join-Path $fixture "build/novovm-node$binarySuffix" }
    'wrong-scope' { $report.data.qualification = 'capability-bit-only' }
    'missing-batch' { $report.data.Remove('mixed_batch_verification_kat_passed') }
    'false-batch' { $report.data.mixed_batch_verification_kat_passed = $false }
  }
  $report | ConvertTo-Json -Depth 4 -Compress
}
$unlisted = Join-Path $aoemPlatformRoot 'private-fixture.dmp'
[IO.File]::WriteAllText($unlisted, 'unlisted synthetic diagnostic fixture')
try {
  & $packager -Target $Target
  throw 'Packaging accepted a file outside the AOEM platform inventory'
} catch { if ($_.Exception.Message -notlike '*files differ from the checksum inventory*') { throw } }
finally { Move-Item -LiteralPath $unlisted -Destination $fixture }
$alteredCore = $artifactBytes.Clone()
$alteredCore[-1] = $alteredCore[-1] -bxor 1
try {
  [IO.File]::WriteAllBytes($core, $alteredCore)
  & $packager -Target $Target
  throw 'Packaging accepted a listed AOEM file with changed bytes'
} catch { if ($_.Exception.Message -notlike '*AOEM platform checksum mismatch*') { throw } }
finally { [IO.File]::WriteAllBytes($core, $artifactBytes) }
if ($fixtureState.buildCalls -ne 0) { throw 'Invalid AOEM inventory must stop packaging before Cargo' }
$unlistedShared = 'aoem/config/private-fixture.key'
[IO.File]::WriteAllText((Join-Path $fixture $unlistedShared), 'unlisted synthetic configuration fixture')
$beforeReleaseBuild = $fixtureState.buildCalls
foreach ($pins in @(
    @{ReleaseCommit = ('f' * 40); ReleaseAoemCommit = $aoemSourceCommit},
    @{ReleaseCommit = $fixtureState.commit; ReleaseAoemCommit = ('f' * 40)}
)) {
  $rejected = $false
  try { & $packager -Target $Target @pins } catch {
    if ($_.Exception.Message -notlike '*pinned release commit*') { throw }
    $rejected = $true
  }
  if (!$rejected -or $fixtureState.buildCalls -ne $beforeReleaseBuild) {
    throw 'A cross-source release must be rejected before Cargo runs.'
  }
}
$inventoryPath = Join-Path $aoemPlatformRoot 'CHECKSUMS.sha256'
$cleanManifest = [IO.File]::ReadAllBytes($aoemPlatformManifest)
$cleanInventory = [IO.File]::ReadAllBytes($inventoryPath)
$dirtySource = [Text.Encoding]::UTF8.GetString($cleanManifest) | ConvertFrom-Json -AsHashtable
$dirtySource.source.dirty = $true
$rejected = $false
try {
  [IO.File]::WriteAllText($aoemPlatformManifest, ($dirtySource | ConvertTo-Json))
  $dirtyPin = (Get-FileHash $aoemPlatformManifest).Hash.ToLowerInvariant()
  [IO.File]::WriteAllLines($inventoryPath, [string[]]@("$coreSha  core/bin/$coreName", "$dirtyPin  manifest.json"))
  & $packager -Target $Target -ReleaseCommit $fixtureState.commit -ReleaseAoemCommit $aoemSourceCommit
} catch {
  if ($_.Exception.Message -notlike '*record a clean source and lockfile*') { throw }
  $rejected = $true
} finally {
  [IO.File]::WriteAllBytes($aoemPlatformManifest, $cleanManifest)
  [IO.File]::WriteAllBytes($inventoryPath, $cleanInventory)
}
if (!$rejected -or $fixtureState.buildCalls -ne $beforeReleaseBuild) {
  throw 'A dirty AOEM release source must be rejected even if the inventory matches.'
}
$oldScope = [Text.Encoding]::UTF8.GetString($cleanManifest) | ConvertFrom-Json -AsHashtable
$oldScope.Remove('proof_scope')
$rejected = $false
try {
  [IO.File]::WriteAllText($aoemPlatformManifest, ($oldScope | ConvertTo-Json))
  $oldPin = (Get-FileHash $aoemPlatformManifest).Hash.ToLowerInvariant()
  [IO.File]::WriteAllLines($inventoryPath, [string[]]@("$coreSha  core/bin/$coreName", "$oldPin  manifest.json"))
  & $packager -Target $Target -ReleaseCommit $fixtureState.commit -ReleaseAoemCommit $aoemSourceCommit
} catch {
  if ($_.Exception.Message -notlike '*production native UCA proof and signing scope*') { throw }
  $rejected = $true
} finally {
  [IO.File]::WriteAllBytes($aoemPlatformManifest, $cleanManifest)
  [IO.File]::WriteAllBytes($inventoryPath, $cleanInventory)
}
if (!$rejected -or $fixtureState.buildCalls -ne $beforeReleaseBuild) {
  throw 'The old AOEM scope must be rejected even if the inventory and source pins match.'
}
& $packager -Target $Target -ReleaseCommit $fixtureState.commit -ReleaseAoemCommit $aoemSourceCommit
$output = Join-Path $fixture "artifacts/product-overlay/$platform-x86_64"
if (Test-Path -LiteralPath (Join-Path $output $unlistedShared)) {
  throw 'Packaging included a file outside the approved shared AOEM configuration'
}
Write-Output "PASS: $Target rejects unlisted platform files and edited AOEM bytes and copies only approved shared configuration"
$manifest = Get-Content -LiteralPath (Join-Path $output 'release-manifest.json') -Raw | ConvertFrom-Json
if ($manifest.git_commit -ne $fixtureState.commit -or $fixtureState.buildCalls -ne $expectedBinaryCount -or
    $manifest.aoem_runtime.sha256 -ne $coreSha -or $manifest.native_release_http_listener -ne $false) {
  throw 'Package manifest, build count or native boundary differs from inputs'
}
if ($manifest.release_source.novovm_commit -cne $fixtureState.commit -or
    $manifest.release_source.aoem_commit -cne $aoemSourceCommit -or
    $manifest.release_source.novovm_cargo_lock_sha256 -ne (Get-FileHash $novovmLock).Hash -or
    $manifest.release_source.aoem_cargo_lock_sha256 -cne $aoemLockSha256 -or
    $manifest.release_source.aoem_platform_inventory_sha256 -ne (Get-FileHash (Join-Path $aoemPlatformRoot 'CHECKSUMS.sha256')).Hash) {
  throw 'Strict release manifest must bind both source commits, lockfiles and the validated AOEM inventory.'
}
if ($fixtureState.qualificationCalls -ne 1 -or !$manifest.aoem_runtime.verification_qualified -or
    $manifest.aoem_runtime.verification_qualification_scope -ne 'ml-dsa-65-native-verification-owner' -or
    $manifest.aoem_runtime.qualification_report -ne 'reports/native-identity-runtime-qualification.json' -or
    $manifest.aoem_runtime.signing_tested_by_preflight -ne $false -or
    $manifest.aoem_runtime.keygen_tested_by_preflight -ne $false -or
    $manifest.aoem_runtime.performance_qualified -ne $false) {
  throw 'Mock preflight call/report must be recorded with its verification-only scope, never runtime/signing/TPS acceptance'
}
$qualification = Get-Content -LiteralPath (Join-Path $output $manifest.aoem_runtime.qualification_report) -Raw | ConvertFrom-Json
if ($qualification.data.library_sha256 -cne $coreSha -or !$qualification.data.mixed_batch_verification_kat_passed) {
  throw 'The original runtime qualification output must be retained for the exact selected core'
}
if ($windowsPackage -and [IO.Path]::DirectorySeparatorChar -eq '\' -and
    !$qualification.data.library.StartsWith('\\?\', [StringComparison]::Ordinal)) {
  throw 'Windows assembly must exercise the real Rust extended canonical path report'
}
$expectedScope = if ($windowsPackage) { 'novovm_unified_windows_release_v1' } else { 'novovm_unified_linux_release_v3' }
if ($manifest.scope -ne $expectedScope -or $manifest.target -ne $Target -or $manifest.build_contracts.Count -ne $expectedBinaryCount -or
    $manifest.deployment.auto_start -ne $false -or $manifest.deployment.new_chain_created -ne $false -or
    $manifest.deployment.existing_services_modified -ne $false -or $manifest.deployment.services_configured -ne $false -or
    $manifest.capabilities.service_settlement_to_provider_uca -ne 'unavailable' -or
    $manifest.capabilities.general_content_replication_and_repair -ne 'unavailable') {
  throw 'Unified manifest must record actual builds without claiming activation or unavailable capabilities'
}
foreach ($contract in $manifest.build_contracts) {
  $called = @($fixtureState.contracts | Where-Object binary -eq $contract.binary)
  if ($called.Count -ne 1 -or $called[0].package -ne $contract.package -or $contract.sha256 -ne $coreSha -or
      $contract.cargo_package_id -ne "path+file://fixture#$($contract.package)@0.1.0" -or
      ($called[0].features -join ',') -ne ($contract.cargo_features -join ',')) {
    throw "Build contract does not match actual Cargo invocation/artifact: $($contract.binary)"
  }
}
foreach ($bin in @('novovm-rendezvous-service', 'supervm-relay')) {
  $contract = @($manifest.build_contracts | Where-Object binary -eq $bin)[0]
  if ($contract.package -ne 'novovm-relay' -or $contract.features -notcontains 'iroh-transport' -or
      $contract.features -notcontains 'tls-transport') { throw "Communication feature contract missing: $bin" }
}
foreach ($bin in @('novovm-node', 'novovm-native-client')) {
  $contract = @($manifest.build_contracts | Where-Object binary -eq $bin)[0]
  if ($contract.package -ne 'novovm-node' -or $contract.cargo_features -notcontains 'iroh-transport') {
    throw "Packaged binary must include its NOVONET carrier feature: $bin"
  }
}
$ctlContract = @($manifest.build_contracts | Where-Object binary -eq 'novovmctl')[0]
if ($ctlContract.package -ne 'novovmctl') {
  throw 'Existing management binary must be built from its original crate'
}
if ($ctlContract.cargo_features -notcontains 'iroh-transport') {
  throw 'Management tooling must validate the packaged node transport fallback configuration'
}
foreach ($entry in $manifest.artifacts) {
  if ($entry.path.Contains('\') -or [IO.Path]::IsPathRooted($entry.path)) { throw 'Nonportable checksum path' }
  $file = Join-Path $output $entry.path
  if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant() -ne $entry.sha256 -or
      (Get-Item -LiteralPath $file).Length -ne $entry.bytes) { throw "Artifact mismatch: $file" }
}
$lines = @(Get-Content -LiteralPath (Join-Path $output 'CHECKSUMS.sha256'))
if ($lines.Count -ne $manifest.artifacts.Count) { throw 'Checksum inventory differs from manifest' }
foreach ($entry in $manifest.artifacts) {
  if ($lines -cnotcontains "$($entry.sha256)  $($entry.path)") { throw "Missing checksum: $($entry.path)" }
}
$stagedPaths = @(Get-ChildItem -LiteralPath $output -File -Recurse -Force | ForEach-Object {
  [IO.Path]::GetRelativePath($output, $_.FullName).Replace('\', '/')
} | Where-Object { $_ -notin @('CHECKSUMS.sha256', 'release-manifest.json') })
if ($manifest.artifacts.path -cnotcontains "aoem/$platform/CHECKSUMS.sha256" -or
    (Compare-Object $stagedPaths @($manifest.artifacts.path) -CaseSensitive)) {
  throw 'The outer package inventory must cover every payload file, including the nested AOEM checksum table'
}
foreach ($file in @(Get-ChildItem (Join-Path $output 'config') -File -Recurse) +
    @(Get-ChildItem (Join-Path $output 'systemd') -File -Recurse) +
    @(Get-ChildItem (Join-Path $output 'resources') -File -Recurse) +
    @(Get-ChildItem (Join-Path $output 'compatibility') -File -Recurse)) {
  if ([IO.File]::ReadAllText($file.FullName).Contains("`r")) { throw 'Linux template contains CR' }
}
if (!(Test-Path (Join-Path $output "bin/novovm-native-client$binarySuffix"))) { throw 'Native client missing' }
if ($windowsPackage -and !(Test-Path (Join-Path $output 'bin/novovm-uca-signer.exe'))) { throw 'Windows isolated UCA signer missing' }
$managerConfig = Get-Content -LiteralPath (Join-Path $output 'config/unified-node.json.example') -Raw | ConvertFrom-Json
if ($managerConfig.schema_version -ne 1 -or $managerConfig.services.Count -ne 0 -or
    $managerConfig.expected_release_manifest_sha256 -notlike 'REVIEW_*') {
  throw 'Deployment example must remain explicitly unconfigured, not fake credentials/services'
}
foreach ($resource in $platformResources) {
  $expected = [IO.File]::ReadAllText((Join-Path $repo $resource)).Replace("`r`n", "`n")
  if ([IO.File]::ReadAllText((Join-Path $output "resources/$resource")) -cne $expected) {
    throw "Original platform resource was altered: $resource"
  }
}
if (!$windowsPackage) {
$relayUnit = Get-Content -LiteralPath (Join-Path $output 'systemd/supervm-relay.service') -Raw
if ($relayUnit -notmatch 'ExecStart=/opt/novovm/bin/supervm-relay --runtime duplex-v2 /etc/novovm/relay.json' -or
    (Test-Path (Join-Path $output 'systemd/novovm-product-relay.service')) -or
    !(Test-Path (Join-Path $output 'compatibility/novovm-product-relay.service'))) {
  throw 'Legacy positional relay must not be the unified default'
}
$mailboxUnit = Get-Content -LiteralPath (Join-Path $output 'systemd/novonet-mailbox.service') -Raw
if ($mailboxUnit -notmatch 'LoadCredentialEncrypted=owner-key:' -or $mailboxUnit -notmatch '/opt/novonet-mailbox/current/') {
  throw 'Original owner credential and installation requirements were lost'
}
foreach ($unit in Get-ChildItem -LiteralPath (Join-Path $output 'systemd') -File) {
  $text = Get-Content -LiteralPath $unit.FullName -Raw
  if ($text -match '(?m)^Exec(StartPre|StartPost|Stop|StopPost|Reload|Condition)=') {
    throw "Active unit contains an unsupported executable hook: $($unit.Name)"
  }
}
$nodeUnit = Get-Content -LiteralPath (Join-Path $output 'systemd/novovm-node.service') -Raw
if ($nodeUnit -notmatch '(?m)^LoadCredentialEncrypted=owner-key:/etc/novovm/credentials/node-owner-key\.cred$') {
  throw 'Node must bind its own encrypted owner credential, not borrow the mailbox owner'
}
$nativeConfig = Get-Content -LiteralPath (Join-Path $output 'config/native-node.json.example') -Raw | ConvertFrom-Json
if ($nativeConfig.key_storage -ne 'protected_v1' -or
    $nativeConfig.signing_key_file -eq $nativeConfig.transport_key_file -or
    $nativeConfig.transport_key_file -ne '/var/lib/novovm/keys/transport.sealed') {
  throw 'Native package must require independent protected validator and transport custody'
}
$packageReadme = Get-Content -LiteralPath (Join-Path $output 'README.md') -Raw
if ($packageReadme -notmatch 'ML-DSA-65 validator public key \(1952 bytes\)' -or
    $packageReadme -notmatch 'transport_public_key \(1952 bytes\)' -or
    $packageReadme -notmatch 'with NVPK0003 envelopes' -or
    $packageReadme -notmatch '\-\-library-sha256' -or
    $packageReadme -match 'transport/consensus still have Ed25519') {
  throw 'Unified package must document the current ML-DSA-65 validator contract and refuse old custody'
}
}
$expectedLibrary = if ($windowsPackage) { 'C:/ProgramData/NOVOVM/releases/REVIEW_FIXED_RELEASE/aoem/windows/core/bin/aoem_ffi.dll' } else { '/opt/novovm/aoem/linux/core/bin/libaoem_ffi.so' }
foreach ($name in @('relay', 'peer-sender', 'peer-receiver', 'native-nat', 'mailbox-node')) {
  $example = Get-Content -LiteralPath (Join-Path $output "config/$name.json.example") -Raw | ConvertFrom-Json
  if ($example.chain_id -ne 'REVIEW_APPROVED_CHAIN_ID' -or
      $example.library -ne $expectedLibrary -or
      $example.library_sha256 -cne $coreSha) {
    throw "Transport example must pin the actual bundled core and require approved chain configuration: $name"
  }
  $keyPath = switch ($name) {
    'relay' { $example.relay_identity_key_path }
    'mailbox-node' { $example.transport_identity_path }
    default { $example.identity_key_path }
  }
  if ($keyPath -notlike '*.sealed') { throw "Protected transport purpose key required: $name" }
}
$natExample = Get-Content -LiteralPath (Join-Path $output 'config/native-nat.json.example') -Raw | ConvertFrom-Json
$mailboxExample = Get-Content -LiteralPath (Join-Path $output 'config/mailbox-node.json.example') -Raw | ConvertFrom-Json
if ($windowsPackage -and $mailboxExample.transport_identity_path -ne "$($mailboxExample.root)/transport.sealed") {
  throw 'Windows first installation must put its transport key inside the private mailbox owner root'
}
if ($natExample.version -ne 2 -or $natExample.peer_public_key -ne 'REVIEW_REPLACE_WITH_FULL_1952_BYTE_MLDSA65_PUBLIC_KEY_ARRAY' -or
    $mailboxExample.version -ne 3 -or $mailboxExample.allowed_clients.Count -ne 0 -or
    $manifest.compatibility_tools.delivery_journal_schema -ne 'novovm-product-delivery-journal/v1') {
  throw 'Current identity/journal contracts require explicit full-width public pins, not a fake 32-byte fixture or legacy config'
}
if ($manifest.compatibility_tools.PSObject.Properties.Name -contains 'product_overlay_ack_wire') {
  throw 'Retired WSS mainchain ACK must not remain a package compatibility claim'
}
foreach ($name in @('relay', 'peer-sender', 'peer-receiver', 'native-nat')) {
  $text = Get-Content -LiteralPath (Join-Path $output "config/$name.json.example") -Raw
  if ($text -match 'ed25519|APPROVED_AOEM_CORE_SHA256') { throw "Old identity or unsubstituted library pin in $name" }
}
if ($natExample.expected_peer_id -notlike 'novovm-mldsa65:*') {
  throw 'Peer IDs must name the canonical ML-DSA-65 digest representation, not use the digest as a public key'
}
foreach ($retired in @('config/node-mainline-overlay.json.example', 'config/topology-plan.json.example', "bin/novovm-product-topology$binarySuffix")) {
  if (Test-Path -LiteralPath (Join-Path $output $retired)) { throw "Retired WSS mainchain entry must not ship: $retired" }
}
if (@($manifest.build_contracts | Where-Object binary -eq 'novovm-product-topology').Count -ne 0) {
  throw 'Retired WSS mainchain topology must not remain a package build contract'
}
if (!$windowsPackage) {
if ($nodeUnit -notmatch '(?m)^StateDirectory=novovm novovm/state novovm/reports$' -or
    $relayUnit -notmatch '(?m)^StateDirectory=novovm-relay novovm-relay/reports$') {
  throw 'Active units must declare their persistent directories without execution hooks'
}
$relayConfig = Get-Content -LiteralPath (Join-Path $output 'config/relay.json.example') -Raw | ConvertFrom-Json
if ($relayUnit -notmatch '(?m)^WorkingDirectory=/var/lib/novovm-relay$' -or
    $relayUnit -notmatch '(?m)^ReadWritePaths=/var/lib/novovm-relay$' -or
    $relayConfig.report_path -ne '/var/lib/novovm-relay/reports/relay.json') {
  throw 'Fresh relay protected data must not overlap node or mailbox owner data'
}
} else {
  if (@(Get-ChildItem -LiteralPath (Join-Path $output 'systemd') -File).Count -ne 0 -or
      $manifest.aoem_runtime.platform -ne 'windows-x86_64' -or
      $manifest.aoem_runtime.path -ne 'aoem/windows/core/bin/aoem_ffi.dll') {
    throw 'Windows candidate must contain its own runtime and no Linux startup units'
  }
  $clientInstaller = Join-Path $output 'resources/scripts/windows/install-novovm-client.ps1'
  $clientProfile = Join-Path $fixture 'issued profile.json'
  [IO.File]::WriteAllText($clientProfile, '{}')
  $profilePin = (Get-FileHash -LiteralPath $clientProfile).Hash.ToLowerInvariant()
  $manifestPin = (Get-FileHash -LiteralPath (Join-Path $output 'release-manifest.json')).Hash
  $plan = & $clientInstaller -Action Plan -ProfilePath $clientProfile -ProfileSha256 $profilePin `
    -ReleaseManifestSha256 $manifestPin | ConvertFrom-Json
  $clientBinary = Join-Path $output 'bin/novovm-native-client.exe'
  if ($plan.program -ne $clientBinary -or $plan.startup -ne 'current-user-logon' -or
      $plan.arguments -cne ('"' + $clientProfile + '" follow-state ' + $profilePin)) {
    throw 'Windows automatic Client plan lost the pinned profile or its native package entry'
  }
  try {
    & $clientInstaller -Action Plan -ProfilePath $clientProfile -ProfileSha256 ('0' * 64) `
      -ReleaseManifestSha256 $manifestPin | Out-Null
    throw 'Windows automatic Client accepted a mismatched profile pin'
  } catch {
    if ($_.Exception.Message -notlike '*differs from its pinned hash*') { throw }
  }
  foreach ($entry in $manifest.build_contracts) {
    if (!(Test-Path (Join-Path $output "bin/$($entry.binary).exe"))) { throw 'Windows Cargo executable extension lost' }
  }
  $nativeConfig = Get-Content -LiteralPath (Join-Path $output 'config/native-node.json.example') -Raw | ConvertFrom-Json
  if ($nativeConfig.library -ne $expectedLibrary -or $nativeConfig.key_storage -ne 'protected_v1' -or
      $nativeConfig.signing_key_file -eq $nativeConfig.transport_key_file -or
      $managerConfig.package_root -notlike 'C:/ProgramData/NOVOVM/releases/REVIEW_FIXED_RELEASE*') {
    throw 'Windows templates must retain protected purpose separation and explicit release paths'
  }
  $windowsReadme = Get-Content -LiteralPath (Join-Path $output 'README.md') -Raw
  if ($windowsReadme -notmatch 'NVPK0003' -or $windowsReadme -notmatch 'does not execute them' -or
      $windowsReadme -notmatch 'SCM/task acceptance is separate') { throw 'Windows packaging must not claim installation/activation' }
  $scmUnit = Get-Content -Raw -LiteralPath (Join-Path $output 'config/NOVOVMNativeNode.json.example') | ConvertFrom-Json
  if ($scmUnit.schema_version -ne 1 -or
      $scmUnit.config -ne 'C:/ProgramData/NOVOVM/config/native-node.json' -or
      $scmUnit.account_name -ne 'REVIEW_EXPLICIT_SERVICE_ACCOUNT' -or
      $manifest.native_node_service_contract -ne 'windows-scm-existing-v1' -or
      !(Test-Path (Join-Path $output 'reports/native-node-service-contract.json'))) {
    throw 'Windows SCM must retain an explicit unconfigured account and the actual binary contract query'
  }
  foreach ($mode in @('nonzero', 'wrong-contract', 'side-effect')) {
    $fixtureState.nodeServiceMode = $mode
    $rejected = $false
    try { & $packager -Target $Target -PackageDir "artifacts/product-overlay/rejected-scm-$mode" } catch {
      if ($_.Exception.Message -notlike '*Native SCM*') { throw }
      $rejected = $true
    }
    if (!$rejected -or (Test-Path (Join-Path $fixture "artifacts/product-overlay/rejected-scm-$mode"))) {
      throw "SCM contract refusal must precede publication: $mode"
    }
  }
  $fixtureState.nodeServiceMode = 'valid'
}
$fixtureState.buildCalls = 0
$fixtureState.tamper = $true
$rejected = $false
  try { & $packager -Target $Target -PackageDir 'artifacts/product-overlay/changed-artifact' } catch {
  if ($_.Exception.Message -notlike '*Cargo executable changed before/during copying*') { throw }
  $rejected = $true
}
if (!$rejected -or (Test-Path (Join-Path $fixture 'artifacts/product-overlay/changed-artifact'))) {
  throw 'Changed Cargo artifact must fail before package publication'
}
if ((Get-FileHash (Join-Path $output "bin/novovm-node$binarySuffix") -Algorithm SHA256).Hash.ToLowerInvariant() -ne $coreSha) {
  throw 'Package copy still aliases mutable Cargo source'
}
$fixtureState.tamper = $false
foreach ($mode in @('nonzero', 'missing', 'wrong-hash', 'wrong-library', 'wrong-scope', 'missing-batch', 'false-batch')) {
  $fixtureState.qualificationMode = $mode
  $callsBefore = $fixtureState.qualificationCalls
  $originalManifestSha = (Get-FileHash -LiteralPath (Join-Path $output 'release-manifest.json') -Algorithm SHA256).Hash
  $rejected = $false
  try { & $packager -Target $Target -PackageDir "artifacts/product-overlay/rejected-qualification-$mode" } catch {
    if ($_.Exception.Message -notlike '*Native identity runtime qualification*') { throw }
    $rejected = $true
  }
  if (!$rejected -or $fixtureState.qualificationCalls -ne ($callsBefore + 1) -or
      (Test-Path (Join-Path $fixture "artifacts/product-overlay/rejected-qualification-$mode")) -or
      (Get-FileHash -LiteralPath (Join-Path $output 'release-manifest.json') -Algorithm SHA256).Hash -ne $originalManifestSha) {
    throw "Runtime qualification rejection must stop publication and preserve the prior package: $mode"
  }
}
$fixtureState.qualificationMode = 'valid'
foreach ($case in @(
    @{root=(Join-Path $fixture 'aoem'); pin=''; message='*requires an independently pinned*'},
    @{root=''; pin=$coreSha; message='*requires AoemPackageRoot*'},
    @{root=(Join-Path $fixture 'aoem'); pin=('0' * 64); message='*does not match the independently pinned*'}
)) {
  $rejected = $false
  try {
    & $packager -Target $Target -PackageDir 'artifacts/product-overlay/rejected-runtime' -AoemPackageRoot $case.root -AoemCoreSha256 $case.pin
  } catch {
    if ($_.Exception.Message -notlike $case.message) { throw }
    $rejected = $true
  }
  if (!$rejected -or (Test-Path (Join-Path $fixture 'artifacts/product-overlay/rejected-runtime'))) {
    throw 'An isolated runtime must require a matching independent pin before publishing'
  }
}
& $packager -Target $Target -PackageDir 'artifacts/product-overlay/isolated-runtime' -AoemPackageRoot (Join-Path $fixture 'aoem') -AoemCoreSha256 $coreSha
$isolated = Get-Content -Raw -LiteralPath (Join-Path $fixture 'artifacts/product-overlay/isolated-runtime/release-manifest.json') | ConvertFrom-Json
if (!$isolated.aoem_runtime.isolated_package_input -or $isolated.aoem_runtime.sha256 -ne $coreSha) {
  throw 'The original assembly must bind and record its explicit isolated AOEM input'
}
if ($windowsPackage) {
  $profileFile = Join-Path $fixture 'portable-client.json'
  $discoveryConfig = @{
    library = '../../aoem/windows/core/bin/aoem_ffi.dll'
    library_sha256 = $coreSha
    verification = @{ trusted_parent = @{height=0} }
    seeds = @(@{locator='bootstrap-first.json'}, @{locator='bootstrap-second.json'})
  }
  [IO.File]::WriteAllText((Join-Path $fixture 'bootstrap-first.json'), 'isolated locator fixture 1')
  [IO.File]::WriteAllText((Join-Path $fixture 'bootstrap-second.json'), 'isolated locator fixture 2')
  $firstContact = @{endpoint_key=@(1);direct=@('127.0.0.1:43111');relays=@()}
  $secondContact = @{endpoint_key=@(2);direct=@('127.0.0.1:43112');relays=@()}
  foreach ($present in @('none', 'first', 'second')) {
    $null = $discoveryConfig.seeds[0].Remove('contact')
    $null = $discoveryConfig.seeds[1].Remove('contact')
    if ($present -eq 'first') { $discoveryConfig.seeds[0].contact = $firstContact }
    if ($present -eq 'second') { $discoveryConfig.seeds[1].contact = $secondContact }
    [IO.File]::WriteAllText($profileFile, ($discoveryConfig | ConvertTo-Json -Depth 6))
    $profilePin = (Get-FileHash -LiteralPath $profileFile).Hash.ToLowerInvariant()
    $rejectedName = "artifacts/product-overlay/windows-client-missing-contact-$present"
    try {
      & $packager -Target $Target -PackageDir $rejectedName -WindowsClientProfile $profileFile -WindowsClientProfileSha256 $profilePin
      throw "Assembly accepted a Windows release without two fixed bootstrap contacts ($present)"
    } catch {
      if ($_.Exception.Message -notlike '*requires two pinned bootstrap contacts*') { throw }
    }
    if (Test-Path -LiteralPath (Join-Path $fixture $rejectedName)) {
      throw 'Missing bootstrap contacts left a published package'
    }
  }
  Write-Output 'PASS: issued Windows profiles without two pinned bootstrap contacts fail before publication'
  $discoveryConfig.seeds[0].contact = $firstContact
  $discoveryConfig.seeds[1].contact = $secondContact
  [IO.File]::WriteAllText($profileFile, ($discoveryConfig | ConvertTo-Json -Depth 6))
  $profilePin = (Get-FileHash -LiteralPath $profileFile).Hash.ToLowerInvariant()
  $bundledName = 'artifacts/product-overlay/windows-client-bundled'
  $acodeName = 'artifacts/product-overlay/windows-acode-client'
  & $packager -Target $Target -PackageDir $acodeName -WindowsClientProfile $profileFile `
    -WindowsClientProfileSha256 $profilePin -WindowsAcodeClientOnly
  $acodeRoot = Join-Path $fixture $acodeName
  $acodeManifest = Get-Content -LiteralPath (Join-Path $acodeRoot 'release-manifest.json') -Raw | ConvertFrom-Json
  $acodeSigner = @($acodeManifest.artifacts | Where-Object path -ceq 'bin/novovm-uca-signer.exe')
  if ($acodeManifest.scope -ne 'novovm_windows_acode_client_v1' -or $acodeSigner.Count -ne 1 -or
      $acodeSigner[0].sha256 -ne (Get-FileHash (Join-Path $acodeRoot 'bin/novovm-uca-signer.exe')).Hash) {
    throw 'The Windows Acode Client package must carry a pinned isolated UCA signer'
  }
  try {
    & $packager -Target $Target -PackageDir $bundledName -WindowsClientProfile $profileFile -WindowsClientProfileSha256 ('0' * 64)
    throw 'Assembly accepted a wrong issuer profile digest'
  } catch {
    if ($_.Exception.Message -notlike '*differs from its pinned SHA-256*') { throw }
  }
  $fixtureState.clientProfileMode = 'reject'
  $rejected = $false
  try {
    & $packager -Target $Target -PackageDir $bundledName -WindowsClientProfile $profileFile -WindowsClientProfileSha256 $profilePin
  } catch {
    if ($_.Exception.Message -notlike '*Native Client rejected the issued discovery profile*') { throw }
    $rejected = $true
  } finally {
    $fixtureState.clientProfileMode = 'valid'
  }
  if (!$rejected -or (Test-Path -LiteralPath (Join-Path $fixture $bundledName))) {
    throw 'A native profile validation failure must prevent release publication'
  }
  & $packager -Target $Target -PackageDir $bundledName -WindowsClientProfile $profileFile -WindowsClientProfileSha256 $profilePin
  $bundled = Join-Path $fixture $bundledName
  $installer = Join-Path $bundled 'resources/scripts/windows/install-novovm-client.ps1'
  $pin = (Get-FileHash -LiteralPath (Join-Path $bundled 'release-manifest.json')).Hash.ToLowerInvariant()
  $plan = & $installer -Action Plan -ReleaseManifestSha256 $pin | ConvertFrom-Json
  $installed = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) "NOVOVM/client-releases/$pin"
  $bundledProfile = Join-Path $bundled 'config/discovery/installed-discovery.json'
  if ($plan.installed_release -ne $installed -or $plan.program -ne (Join-Path $installed 'bin/novovm-native-client.exe') -or
      $plan.arguments -cne ('"' + (Join-Path $installed 'config/discovery/installed-discovery.json') + '" follow-state ' + $profilePin) -or
      (Get-FileHash -LiteralPath $bundledProfile).Hash -ne $profilePin -or (Test-Path -LiteralPath $installed)) {
    throw 'Bundled installer plan lost the portable Client, verified issuer bytes or no-write behavior'
  }
  $residentPlan = & $installer -Action Plan -ReleaseManifestSha256 $pin `
    -PublicReadSnapshotHeight 42 -PublicReadMaxStateNodes 19 | ConvertFrom-Json
  if ($residentPlan.task -ne $plan.task -or $residentPlan.program -ne $plan.program -or
      $residentPlan.arguments -cne ('"' + (Join-Path $installed 'config/discovery/installed-discovery.json') +
      '" run-public-read-snapshot ' + $profilePin + ' 42 19 "' + $residentPlan.public_read_stop_marker + '"') -or
      $plan.PSObject.Properties['public_read_stop_marker'] -or
      (Test-Path -LiteralPath $residentPlan.public_read_stop_marker) -or
      (Test-Path -LiteralPath $installed)) {
    throw 'Explicit public read plan must use the same task and pinned installation without writing files'
  }
  $combinedPlan = & $installer -Action Plan -ReleaseManifestSha256 $pin -PublicReadMaxStateNodes 19 |
    ConvertFrom-Json
  if ($combinedPlan.task -ne $plan.task -or $combinedPlan.program -ne $plan.program -or
      $combinedPlan.arguments -cne ($plan.arguments + ' --public-read-max-state-nodes 19 "' +
      $combinedPlan.public_read_stop_marker + '"') -or
      (Test-Path -LiteralPath $combinedPlan.public_read_stop_marker) -or
      (Test-Path -LiteralPath $installed)) {
    throw 'Combined plan must reuse the installed follower and add the exact public-read arguments'
  }
  $partialOptInRejected = $false
  try {
    & $installer -Action Plan -ReleaseManifestSha256 $pin -PublicReadSnapshotHeight 42 | Out-Null
  } catch {
    if ($_.Exception.Message -notlike '*requires a positive state node limit*') { throw }
    $partialOptInRejected = $true
  }
  if (!$partialOptInRejected) { throw 'Partial public read opt-in was accepted' }
  $installedFixtureCommand = Join-Path $bundled "bin/novovm-native-client$binarySuffix"
  Set-Item -LiteralPath ('Function:\global:' + $installedFixtureCommand) -Value $clientProfilePreflight
  $fixtureState.clientProfileMode = 'install-reject'
  & {
    function Get-ScheduledTask { throw 'An invalid profile reached the task subsystem' }
    try {
      & $installer -Action Install -ReleaseManifestSha256 $pin | Out-Null
      throw 'Installer proceeded after native profile validation failed'
    } catch {
      if ($_.Exception.Message -notlike '*Native Client rejected the issued discovery profile*') { throw }
    }
  }
  $fixtureState.clientProfileMode = 'valid'
  if (Test-Path -LiteralPath $installed) { throw 'Native profile failure left installed release files' }
  [IO.File]::AppendAllText((Join-Path $bundled 'config/discovery/bootstrap-first.json'), 'tampered')
  try {
    & $installer -Action Plan -ReleaseManifestSha256 $pin | Out-Null
    throw 'Installer accepted a modified bundled bootstrap locator'
  } catch {
    if ($_.Exception.Message -notlike '*differs from its pinned hash*bootstrap-first.json*') { throw }
  }
  Write-Output 'PASS: packaged Windows Client selects a pinned portable profile without caller-supplied paths and rejects a changed locator'
  $discoveryConfig.seeds = @(
    @{contact=$firstContact},
    @{contact=$secondContact}
  )
  [IO.File]::WriteAllText($profileFile, ($discoveryConfig | ConvertTo-Json -Depth 6))
  $profilePin = (Get-FileHash -LiteralPath $profileFile).Hash.ToLowerInvariant()
  $contactName = 'artifacts/product-overlay/windows-client-contact-only'
  & $packager -Target $Target -PackageDir $contactName -WindowsClientProfile $profileFile -WindowsClientProfileSha256 $profilePin
  $contactBundle = Join-Path $fixture $contactName
  $contactPin = (Get-FileHash -LiteralPath (Join-Path $contactBundle 'release-manifest.json')).Hash
  $contactInstaller = Join-Path $contactBundle 'resources/scripts/windows/install-novovm-client.ps1'
  $contactPlan = & $contactInstaller -Action Plan -ReleaseManifestSha256 $contactPin | ConvertFrom-Json
  if (@(Get-ChildItem -LiteralPath (Join-Path $contactBundle 'config/discovery') -File).Count -ne 1 -or
      !$contactPlan.arguments.EndsWith($profilePin, [StringComparison]::Ordinal)) {
    throw 'Bundled contacts must start without separate locator files'
  }
  Write-Output 'PASS: Windows package and installer support contact-only discovery profiles'

  $repeatArgs = @{
    ReleaseManifestSha256 = $contactPin
    ProfilePath = Join-Path $contactBundle 'config/discovery/installed-discovery.json'
    ProfileSha256 = $profilePin
  }
  $repeatPlan = & $contactInstaller -Action Plan @repeatArgs | ConvertFrom-Json
  Set-Item -LiteralPath ('Function:\global:' + $repeatPlan.program) -Value {
    param([Parameter(ValueFromRemainingArguments)]$NativeArguments)
    if ($NativeArguments.Count -ne 3 -or $NativeArguments[1] -cne 'check-installed-profile' -or
        (Get-FileHash -LiteralPath $NativeArguments[0]).Hash -ne $NativeArguments[2]) {
      throw 'Repeat install must still preflight the pinned profile'
    }
    $global:LASTEXITCODE = 0
  }
  & {
    $task = [pscustomobject]@{
      TaskName = $repeatPlan.task
      State = 'Running'
      Principal = [pscustomobject]@{ UserId = 'fixture-short-account'; LogonType = 3; RunLevel = 0 }
      Actions = @([pscustomobject]@{
        Execute = $repeatPlan.program
        WorkingDirectory = $repeatPlan.working_directory
        Arguments = $repeatPlan.arguments
      })
      Triggers = @([pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskLogonTrigger' } })
    }
    function Get-ScheduledTask { $task }
    function Export-ScheduledTask {
      param($TaskName, $TaskPath)
      if ($TaskName -ne $task.TaskName -or $TaskPath -ne '\') {
        throw 'Export must read the registered definition by exact task name and path'
      }
      "<Task xmlns='http://schemas.microsoft.com/windows/2004/02/mit/task'><Principals><Principal>$userXml</Principal></Principals></Task>"
    }
    function Register-ScheduledTask { throw 'Repeat install must not register a task' }
    function Set-ScheduledTask { throw 'Repeat install must not modify a task' }
    function Start-ScheduledTask { throw 'Repeat install must not restart a running task' }

    $userXml = "<UserId>$($repeatPlan.principal_sid)</UserId>"
    $repeated = & $contactInstaller -Action Install @repeatArgs | ConvertFrom-Json
    if ($repeated.program -ne $repeatPlan.program -or $repeated.task -ne $task.TaskName) {
      throw 'Repeat install did not preserve the running task and program'
    }
    $otherSid = if ($repeatPlan.principal_sid -eq 'S-1-5-18') { 'S-1-5-19' } else { 'S-1-5-18' }
    $userXml = "<UserId>$otherSid</UserId>"
    try {
      & $contactInstaller -Action Install @repeatArgs
      throw 'Repeat install accepted another user SID in the task definition'
    } catch { if ($_.Exception.Message -notlike '*Existing task uses different startup settings*') { throw } }
    $userXml = '<GroupId>S-1-5-32-545</GroupId>'
    try {
      & $contactInstaller -Action Install @repeatArgs
      throw 'Repeat install accepted a task without a user ID'
    } catch { if ($_.Exception.Message -notlike '*single verifiable user principal*') { throw } }
  }
  Write-Output 'PASS: Windows repeat install checks the exported task owner and preserves the running task'
}
if (!$windowsPackage) {
  $profileFile = Join-Path $fixture 'linux-client.json'
  $issued = @{
    library = '../../aoem/linux/core/bin/libaoem_ffi.so'
    library_sha256 = $coreSha
    seeds = @(@{contact=@{endpoint_key=@(1)}}, @{contact=@{endpoint_key=@(2)};locator='linux-seed.json'})
    verification = @{trusted_parent=@{height=0}}
  }
  [IO.File]::WriteAllText((Join-Path $fixture 'linux-seed.json'), 'isolated Linux locator fixture')
  [IO.File]::WriteAllText($profileFile, ($issued | ConvertTo-Json -Depth 6))
  $profilePin = (Get-FileHash -LiteralPath $profileFile).Hash
  $name = 'artifacts/product-overlay/linux-client-bundled'
  try {
    & $packager -Target $Target -PackageDir $name -LinuxClientProfile $profileFile -LinuxClientProfileSha256 ('0' * 64)
    throw 'Linux package accepted a wrong discovery profile pin'
  } catch { if ($_.Exception.Message -notlike '*differs from its pinned SHA-256*') { throw } }
  & $packager -Target $Target -PackageDir $name -LinuxClientProfile $profileFile -LinuxClientProfileSha256 $profilePin
  $bundle = Join-Path $fixture $name
  if ((Get-FileHash -LiteralPath (Join-Path $bundle 'config/discovery/installed-discovery.json')).Hash -ne $profilePin -or
      !(Test-Path -LiteralPath (Join-Path $bundle 'resources/scripts/linux/install-novovm-client.py'))) {
    throw 'Linux Client discovery bytes or installer missing'
  }
  $readInstaller = 'scripts/linux/install-novovm-certified-read-role.py'
  $packagedReadInstaller = Join-Path $bundle "resources/$readInstaller"
  if (!(Test-Path -LiteralPath $packagedReadInstaller) -or
      (Get-FileHash -LiteralPath $packagedReadInstaller).Hash -cne
        (Get-FileHash -LiteralPath (Join-Path $repo $readInstaller)).Hash) {
    throw 'Linux certified read-role installer is missing or differs from the reviewed source'
  }
  Write-Output 'PASS: pinned Linux discovery profile, original AOEM, bootstrap locator and user installer'

}
$outputPin = (Get-FileHash -LiteralPath (Join-Path $output 'release-manifest.json')).Hash
$reissue = 'artifacts/product-overlay/rejected-base-reissue'
$reissueArgs = @{
  Target = $Target; PackageDir = $reissue; VerifiedBasePackageRoot = $output
}
$platformProfileArg = if ($windowsPackage) { 'WindowsClientProfile' } else { 'LinuxClientProfile' }
$reissueArgs[$platformProfileArg] = $profileFile
$reissueArgs["${platformProfileArg}Sha256"] = $profilePin
$buildCallsBefore = $fixtureState.buildCalls
try {
  & $packager @reissueArgs -VerifiedBaseManifestSha256 ('0' * 64)
  throw 'Profile issuance accepted an incorrect base manifest pin'
} catch { if ($_.Exception.Message -notlike '*Base package manifest differs from its pinned SHA-256*') { throw } }

$crossTargetArgs = @{
  Target = if ($windowsPackage) { 'x86_64-unknown-linux-gnu' } else { 'x86_64-pc-windows-msvc' }
  PackageDir = $reissue; VerifiedBasePackageRoot = $output
}
$crossProfileArg = if ($windowsPackage) { 'LinuxClientProfile' } else { 'WindowsClientProfile' }
$crossTargetArgs[$crossProfileArg] = $profileFile
$crossTargetArgs["${crossProfileArg}Sha256"] = $profilePin
try {
  & $packager @crossTargetArgs -VerifiedBaseManifestSha256 $outputPin
  throw 'Profile issuance accepted a verified base for another target'
} catch { if ($_.Exception.Message -notlike '*requires a standard base manifest for the selected target*') { throw } }

$readme = Join-Path $output 'README.md'
$originalReadme = [IO.File]::ReadAllBytes($readme)
$changedReadme = $originalReadme.Clone()
$changedReadme[0] = $changedReadme[0] -bxor 1
try {
  [IO.File]::WriteAllBytes($readme, $changedReadme)
  & $packager @reissueArgs -VerifiedBaseManifestSha256 $outputPin
  throw 'Profile issuance accepted a same-size unverified base artifact'
} catch { if ($_.Exception.Message -notlike '*Base package artifact differs from its manifest: README.md*') { throw } }
finally { [IO.File]::WriteAllBytes($readme, $originalReadme) }
if ($fixtureState.buildCalls -ne $buildCallsBefore -or (Test-Path -LiteralPath (Join-Path $fixture $reissue))) {
  throw 'Invalid base issuance invoked Cargo or published a release'
}
Write-Output "PASS: $Target base issuance rejects altered manifest, wrong target and edited payload before build or publication"
Write-Output "PASS: original unified assembly ($expectedBinaryCount binary contracts), verification-only runtime preflight plus 7 failure propagation cases, manifest, checksums, original resources, unconfigured management, explicit duplex default, WSS-mainchain retirement and changed-hardlink rejection. Synthetic artifacts only; retained: $fixture"
