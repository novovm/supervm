param(
  [string]$Target = "x86_64-unknown-linux-gnu",
  [string]$PackageDir = "artifacts\product-overlay\linux-x86_64",
  [string]$AoemPackageRoot,
  [string]$AoemCoreSha256,
  [string]$WindowsClientProfile,
  [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$WindowsClientProfileSha256,
  [string]$LinuxClientProfile,
  [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$LinuxClientProfileSha256,
  [string]$VerifiedBasePackageRoot,
  [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$VerifiedBaseManifestSha256,
  [ValidatePattern('^[a-f0-9]{40}$')][string]$ReleaseCommit,
  [ValidatePattern('^[a-f0-9]{40}$')][string]$ReleaseAoemCommit,
  # Opt in only on a matching Windows host so release builds can reuse
  # the native dependency cache. The default explicit target is unchanged.
  [switch]$NativeWindowsHost,
  [switch]$WindowsAcodeClientOnly,
  [switch]$Force
)

$ErrorActionPreference = "Stop"

function Assert-PlainPackagePath([string]$Path, [switch]$Tree, [switch]$AllowFileHardLink) {
  # Reject redirects before traversing them, including the output directory's
  # ancestors. Do not use recursive enumeration, which can follow links.
  $leaf = [IO.Path]::GetFullPath($Path)
  $cursor = $leaf
  $ancestors = [Collections.Generic.Stack[string]]::new()
  while ($cursor) {
    $ancestors.Push($cursor)
    $parent = [IO.Path]::GetDirectoryName($cursor)
    if ($parent -eq $cursor) { break }
    $cursor = $parent
  }
  while ($ancestors.Count) {
    $cursor = $ancestors.Pop()
    $item = $null
    try { $item = Get-Item -LiteralPath $cursor -Force -ErrorAction Stop }
    catch [System.Management.Automation.ItemNotFoundException] { }
    if ($item) {
      # Cargo may hardlink its reported ELF to release/deps. Only that explicit
      # file leaf may share an inode; ancestors and package trees stay strict.
      $allowedHardLink = $AllowFileHardLink -and $cursor -eq $leaf -and
        !$item.PSIsContainer -and $item.LinkType -eq 'HardLink'
      if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -or
          ($item.LinkType -and !$allowedHardLink)) {
        throw "Package paths cannot traverse links/reparse points: $cursor"
      }
    }
  }
  if ($Tree -and (Test-Path -LiteralPath $Path)) {
    $pending = [Collections.Generic.Queue[string]]::new()
    $pending.Enqueue($Path)
    while ($pending.Count) {
      foreach ($item in Get-ChildItem -LiteralPath $pending.Dequeue() -Force) {
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -or $item.LinkType) {
          throw "Package trees cannot contain links/reparse points: $($item.FullName)"
        }
        if ($item.PSIsContainer) { $pending.Enqueue($item.FullName) }
      }
    }
  }
}

function Get-VerifiedAoemInventorySha256([string]$PlatformRoot, [string]$CorePath) {
  $PlatformRoot = [IO.Path]::GetFullPath($PlatformRoot)
  Assert-PlainPackagePath $PlatformRoot -Tree
  $tableName = 'CHECKSUMS.sha256'
  $bytes = [IO.File]::ReadAllBytes((Join-Path $PlatformRoot $tableName))
  $expected = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
  foreach ($line in ([Text.Encoding]::UTF8.GetString($bytes) -split '\r?\n')) {
    if (!$line) { continue }
    if ($line -notmatch '^([a-f0-9]{64})  ([A-Za-z0-9._-]+(?:/[A-Za-z0-9._-]+)*)$') {
      throw 'Invalid AOEM platform checksum row.'
    }
    $hash = $Matches[1]
    $member = $Matches[2]
    $parts = $member.Split('/')
    if ($member -ieq $tableName -or $parts -contains '.' -or
        $parts -contains '..' -or !$expected.TryAdd($member, $hash)) {
      throw "Invalid or duplicate AOEM platform checksum member: $member"
    }
  }
  if (!$expected.ContainsKey($CorePath) -or !$expected.ContainsKey('manifest.json')) {
    throw 'AOEM platform checksum inventory must cover the core and platform manifest.'
  }
  $files = @(Get-ChildItem -LiteralPath $PlatformRoot -File -Recurse -Force |
    Where-Object { $_.FullName -cne (Join-Path $PlatformRoot $tableName) })
  if ($files.Count -ne $expected.Count) {
    throw 'AOEM platform files differ from the checksum inventory.'
  }
  foreach ($file in $files) {
    $member = [IO.Path]::GetRelativePath($PlatformRoot, $file.FullName).Replace('\', '/')
    if (!$expected.ContainsKey($member)) {
      throw "AOEM platform file is absent from the checksum inventory: $member"
    }
    if ((Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash -ne $expected[$member]) {
      throw "AOEM platform checksum mismatch: $member. Restore the original SDK files, including Git LFS objects, before packaging."
    }
  }
  return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
}

function Resolve-PackageDestination([string]$Repository, [string]$Directory) {
  if ([string]::IsNullOrWhiteSpace($Directory)) { throw "PackageDir cannot be empty." }
  $outputRoot = [IO.Path]::GetFullPath((Join-Path $Repository "artifacts/product-overlay"))
  $candidate = if ([IO.Path]::IsPathRooted($Directory)) { $Directory } else { Join-Path $Repository $Directory }
  $candidate = [IO.Path]::GetFullPath($candidate).TrimEnd([IO.Path]::DirectorySeparatorChar, [IO.Path]::AltDirectorySeparatorChar)
  $comparison = if ([IO.Path]::DirectorySeparatorChar -eq '\') { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal }
  # A single named package below the dedicated root, never the root or an
  # arbitrary subtree such as source, a database, or a sibling repository.
  if (![string]::Equals([IO.Path]::GetDirectoryName($candidate), $outputRoot, $comparison) -or
      [IO.Path]::GetFileName($candidate) -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]*$') {
    throw "PackageDir must name one package directly below $outputRoot"
  }
  Assert-PlainPackagePath $candidate -Tree
  if ((Test-Path -LiteralPath $candidate) -and !(Test-Path -LiteralPath $candidate -PathType Container)) {
    throw "Package destination is not a directory: $candidate"
  }
  return $candidate
}

function Get-ClientJoinInputs([string]$Path, [string]$ProfileSha256, [string]$AoemSha256, [string]$Library) {
  $profilePath = (Resolve-Path -LiteralPath $Path).ProviderPath
  Assert-PlainPackagePath $profilePath
  if ((Get-FileHash -LiteralPath $profilePath).Hash -ne $ProfileSha256) {
    throw 'The issued Client profile differs from its pinned SHA-256.'
  }
  $profile = Get-Content -Raw -LiteralPath $profilePath | ConvertFrom-Json
  if ($profile.library -cne $Library -or
      $profile.library_sha256 -cne $AoemSha256 -or !$profile.verification) {
    throw 'The issued Client profile must pin the packaged AOEM and chain verification.'
  }
  $bootstrap = @($profile.seeds)
  if ($bootstrap.Count -ne 2 -or @($bootstrap | Where-Object { !$_.contact }).Count) {
    throw 'The issued Client profile requires two pinned bootstrap contacts that survive locator expiry.'
  }
  $seeds = @($bootstrap | Where-Object locator | ForEach-Object locator)
  if (@($seeds | Sort-Object -Unique).Count -ne $seeds.Count -or
      @($seeds | Where-Object { $_ -notmatch '^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}\.json$' -or
        $_ -ieq 'installed-discovery.json' }).Count) {
    throw 'The issued Client profile requires distinct portable locator filenames.'
  }
  $inputs = @([pscustomobject]@{
    source = $profilePath; path = 'config/discovery/installed-discovery.json'; sha256 = $ProfileSha256
  })
  foreach ($name in $seeds) {
    $locator = Join-Path (Split-Path -Parent $profilePath) $name
    Assert-PlainPackagePath $locator
    $inputs += [pscustomobject]@{
      source = $locator; path = "config/discovery/$name"; sha256 = (Get-FileHash -LiteralPath $locator).Hash
    }
  }
  return $inputs
}

function Set-ClientJoinInputs([string]$Package, [object[]]$Inputs, [string]$Client, [string]$ProfilePin) {
  New-Item -ItemType Directory -Path (Join-Path $Package 'config/discovery') | Out-Null
  foreach ($inputFile in $Inputs) {
    Assert-PlainPackagePath $inputFile.source
    $destinationFile = Join-Path $Package $inputFile.path
    Copy-Item -LiteralPath $inputFile.source -Destination $destinationFile
    if ((Get-FileHash -LiteralPath $destinationFile).Hash -ne $inputFile.sha256) {
      throw "Issued Client discovery input changed during packaging: $($inputFile.path)"
    }
  }
  & $Client (Join-Path $Package $Inputs[0].path) check-installed-profile $ProfilePin | Out-Null
  if ($LASTEXITCODE -ne 0) {
    throw 'Native Client rejected the issued discovery profile; no package was published.'
  }
}

function Write-PackageInventory([string]$Package, [object[]]$Entries) {
  $lines = @($Entries | ForEach-Object { "$($_.sha256)  $($_.path)" })
  [IO.File]::WriteAllText((Join-Path $Package 'CHECKSUMS.sha256'),
    [string]::Join("`n", $lines) + "`n", [Text.UTF8Encoding]::new($false))
}

function Get-ComparableRuntimeLibraryPath([string]$Path, [bool]$WindowsPath) {
  # Rust canonicalize() uses extended Windows paths. Preserve the file identity
  # while comparing the same DOS/UNC path chosen by the PowerShell owner.
  if ($WindowsPath) {
    if ($Path.StartsWith('\\?\UNC\', [StringComparison]::OrdinalIgnoreCase)) {
      $Path = '\\' + $Path.Substring(8)
    } elseif ($Path -cmatch '^\\\\\?\\[A-Za-z]:\\') {
      $Path = $Path.Substring(4)
    }
  }
  return [IO.Path]::GetFullPath($Path)
}

function Get-CargoExecutable([object[]]$Messages, [string]$Binary, [string]$ExpectedTarget = 'x86_64-unknown-linux-gnu') {
  $artifacts = @($Messages | ForEach-Object {
    $message = $_ | ConvertFrom-Json
    if ($message.reason -eq 'compiler-artifact' -and $message.target.name -eq $Binary -and
        $message.target.kind -contains 'bin' -and $message.executable) { $message.executable }
  } | Select-Object -Unique)
  if ($artifacts.Count -ne 1) { throw "Cargo did not identify exactly one executable for '$Binary'." }
  $executable = [IO.Path]::GetFullPath($artifacts[0])
  if (!(Test-Path -LiteralPath $executable -PathType Leaf)) { throw "Cargo executable missing: $executable" }
  Assert-PlainPackagePath $executable -AllowFileHardLink
  $stream = [IO.BinaryReader]::new([IO.File]::OpenRead($executable))
  try {
    if ($ExpectedTarget -eq 'x86_64-pc-windows-msvc') {
      if ($stream.BaseStream.Length -lt 64 -or $stream.ReadUInt16() -ne 0x5a4d) {
        throw "Cargo executable is not an AMD64 PE32+ Windows artifact: $executable"
      }
      $stream.BaseStream.Position = 0x3c
      $peOffset = $stream.ReadUInt32()
      if ($peOffset -gt ($stream.BaseStream.Length - 26)) {
        throw "Cargo executable has an invalid Windows PE header: $executable"
      }
      $stream.BaseStream.Position = $peOffset
      if ($stream.ReadUInt32() -ne 0x4550 -or $stream.ReadUInt16() -ne 0x8664) {
        throw "Cargo executable is not an AMD64 PE32+ Windows artifact: $executable"
      }
      $stream.BaseStream.Position = $peOffset + 24
      if ($stream.ReadUInt16() -ne 0x20b) { throw "Cargo executable is not PE32+: $executable" }
    } elseif ($ExpectedTarget -eq 'x86_64-unknown-linux-gnu') {
      $header = $stream.ReadBytes(20)
      if ($header.Length -ne 20 -or [BitConverter]::ToString($header, 0, 4) -ne '7F-45-4C-46' -or
          $header[4] -ne 2 -or $header[5] -ne 1 -or $header[18] -ne 62 -or $header[19] -ne 0) {
        throw "Cargo executable is not an x86_64 ELF Linux artifact: $executable"
      }
    } else {
      throw "Unsupported package target: $ExpectedTarget"
    }
  } finally { $stream.Dispose() }
  return $executable
}

function Publish-LinuxPackage([string]$Repository, [string]$Staged, [string]$Destination, [switch]$Replace) {
  # Preserve the previous package until publication and local package checks succeed.
  $Destination = Resolve-PackageDestination $Repository $Destination
  $Staged = Resolve-PackageDestination $Repository $Staged
  if ($Staged -eq $Destination -or !(Test-Path -LiteralPath $Staged -PathType Container)) {
    throw "A distinct completed staging directory is required."
  }
  $previous = $null
  if (Test-Path -LiteralPath $Destination) {
    if (!$Replace) { throw "Package directory already exists: $Destination. Use -Force for intentional replacement." }
    $previous = Resolve-PackageDestination $Repository ($Destination + '.previous.' + [Guid]::NewGuid().ToString('N'))
    [IO.Directory]::Move($Destination, $previous)
  }
  try {
    [IO.Directory]::Move($Staged, $Destination)
  } catch {
    if ($previous -and !(Test-Path -LiteralPath $Destination)) {
      Assert-PlainPackagePath $previous -Tree
      [IO.Directory]::Move($previous, $Destination)
    }
    throw
  }
  if ($env:OS -eq 'Windows_NT') {
    try { & "$PSScriptRoot/retire-local-bundle.ps1" -Current $Destination -Apply | Out-Host }
    catch { Write-Warning "Package cleanup deferred: $_" }
    if ($Repository -eq 'D:\WEB3_AI\SUPERVM' -and (Test-Path -LiteralPath "$Repository/.vscode/retire-libraries.ps1")) {
      try { & "$Repository/.vscode/retire-libraries.ps1" -Apply | Out-Host }
      catch { Write-Warning "Library cleanup deferred: $_" }
    }
  }
}

function Publish-ProfileFromVerifiedBase(
    [string]$Repository, [string]$Base, [string]$BasePin, [string]$Destination,
    [string]$Profile, [string]$ProfilePin, [string]$ExpectedTarget, [switch]$Replace) {
  $Base = Resolve-PackageDestination $Repository $Base
  if ($Base -eq $Destination -or !(Test-Path -LiteralPath $Base -PathType Container)) {
    throw 'Profile issuance requires a distinct existing base package.'
  }
  $manifestName = 'release-manifest.json'
  $inventoryName = 'CHECKSUMS.sha256'
  $baseBytes = [IO.File]::ReadAllBytes((Join-Path $Base $manifestName))
  $actualBasePin = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($baseBytes)).ToLowerInvariant()
  if ($actualBasePin -ne $BasePin) { throw 'Base package manifest differs from its pinned SHA-256.' }
  $manifest = [Text.Encoding]::UTF8.GetString($baseBytes).TrimStart([char]0xfeff) | ConvertFrom-Json -AsHashtable
  $windows = $ExpectedTarget -ceq 'x86_64-pc-windows-msvc'
  $platform = if ($windows) { 'windows' } else { 'linux' }
  $scope = if ($windows) { 'novovm_unified_windows_release_v1' } else { 'novovm_unified_linux_release_v3' }
  $core = if ($windows) { 'aoem/windows/core/bin/aoem_ffi.dll' } else { 'aoem/linux/core/bin/libaoem_ffi.so' }
  $client = if ($windows) { 'bin/novovm-native-client.exe' } else { 'bin/novovm-native-client' }
  if ($manifest.scope -cne $scope -or
      $manifest.target -cne $ExpectedTarget -or
      $manifest.git_commit -cnotmatch '^[a-f0-9]{40}$' -or
      $manifest.aoem_runtime.path -cne $core -or !$manifest.aoem_runtime.verification_qualified) {
    throw 'Profile issuance requires a standard base manifest for the selected target with qualified AOEM.'
  }

  $entries = @{}
  foreach ($entry in $manifest.artifacts) {
    $name = $entry.path
    if ($name -isnot [string] -or $name -cnotmatch '^[A-Za-z0-9._-]+(/[A-Za-z0-9._-]+)*$' -or
        @($name -split '/' | Where-Object { $_ -in @('.', '..') }).Count -or
        $name -in @($manifestName, $inventoryName) -or $entries.ContainsKey($name) -or
        $entry.sha256 -cnotmatch '^[a-f0-9]{64}$') {
      throw "Invalid base package artifact entry: $name"
    }
    if ($name -like 'config/discovery/*') { throw 'The verified base must have no issued discovery profile.' }
    if (($name -like 'aoem/manifest/*' -or $name -like 'aoem/config/*') -and
        $name -cnotin @('aoem/manifest/aoem-manifest.json', 'aoem/config/aoem-runtime-profile.json')) {
      throw "Base package contains an unapproved shared AOEM file: $name"
    }
    $entries.Add($name, $entry)
  }
  if (!$entries.ContainsKey($client) -or !$entries.ContainsKey($core) -or
      $entries[$core].sha256 -cne $manifest.aoem_runtime.sha256 -or
      !(Test-Path -LiteralPath (Join-Path $Base $inventoryName) -PathType Leaf) -or
      @(Get-ChildItem -LiteralPath $Base -Force -File -Recurse).Count -ne ($entries.Count + 2)) {
    throw 'Base package files differ from its manifest inventory.'
  }
  $inputs = @(Get-ClientJoinInputs $Profile $ProfilePin $entries[$core].sha256 "../../$core")
  $stage = Resolve-PackageDestination $Repository ($Destination + '.staging.' + [Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $stage | Out-Null
  foreach ($entry in $manifest.artifacts) {
    $source = Join-Path $Base $entry.path
    Assert-PlainPackagePath $source
    $copied = Join-Path $stage $entry.path
    New-Item -ItemType Directory -Path (Split-Path -Parent $copied) -Force | Out-Null
    Copy-Item -LiteralPath $source -Destination $copied
    if ((Get-Item -LiteralPath $copied).Length -ne $entry.bytes -or
        (Get-FileHash -LiteralPath $copied).Hash -ne $entry.sha256) {
      throw "Base package artifact differs from its manifest: $($entry.path)"
    }
  }
  $corePath = $core.Substring(("aoem/$platform/").Length)
  $null = Get-VerifiedAoemInventorySha256 (Join-Path $stage "aoem/$platform") $corePath

  Set-ClientJoinInputs $stage $inputs (Join-Path $stage $client) $ProfilePin
  foreach ($inputFile in $inputs) {
    $entries.Add($inputFile.path, [ordered]@{
      path = $inputFile.path
      sha256 = $inputFile.sha256.ToLowerInvariant()
      bytes = (Get-Item -LiteralPath (Join-Path $stage $inputFile.path)).Length
    })
  }
  $manifest.artifacts = @($entries.Values | Sort-Object { $_.path })
  $manifest.generated_at_utc = [DateTime]::UtcNow.ToString('o')
  $manifest.client_profile_issuance = [ordered]@{
    base_manifest_sha256 = $actualBasePin
    profile_sha256 = $ProfilePin.ToLowerInvariant()
  }
  Write-PackageInventory $stage $manifest.artifacts
  $manifest | ConvertTo-Json -Depth 8 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $stage $manifestName)
  Publish-LinuxPackage $Repository $stage $Destination -Replace:$Replace
  Write-Host "Issued $platform Client profile from verified base package: $Destination"
}

$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$priorTarget=$env:CARGO_TARGET_DIR
$priorBuild=$env:CARGO_BUILD_BUILD_DIR
Push-Location $repo
try {
  if ($Target -eq 'x86_64-pc-windows-msvc' -and !$PSBoundParameters.ContainsKey('PackageDir')) {
    $PackageDir = 'artifacts/product-overlay/windows-x86_64'
  }
  $destination = Resolve-PackageDestination $repo $PackageDir
  if ((Test-Path -LiteralPath $destination) -and !$Force) {
    throw "Package directory already exists: $destination. Use -Force only for an intentional replacement."
  }
  $windowsPackage = $Target -eq 'x86_64-pc-windows-msvc'
  if (!$windowsPackage -and $Target -ne 'x86_64-unknown-linux-gnu') { throw "Unsupported package target: $Target" }
  if ([bool]$WindowsClientProfile -ne [bool]$WindowsClientProfileSha256 -or
      ($WindowsClientProfile -and !$windowsPackage)) {
    throw 'The optional issued Client profile and its SHA-256 belong together in a Windows package.'
  }
  if ([bool]$LinuxClientProfile -ne [bool]$LinuxClientProfileSha256 -or ($LinuxClientProfile -and $windowsPackage)) {
    throw 'The optional issued Linux Client profile and its SHA-256 belong together in a Linux package.'
  }
  $issuedProfile = if ($windowsPackage) { $WindowsClientProfile } else { $LinuxClientProfile }
  $issuedProfilePin = if ($windowsPackage) { $WindowsClientProfileSha256 } else { $LinuxClientProfileSha256 }
  if ($WindowsAcodeClientOnly -and (!$windowsPackage -or !$issuedProfile -or
      $VerifiedBasePackageRoot -or $VerifiedBaseManifestSha256 -or !$PSBoundParameters.ContainsKey('PackageDir'))) {
    throw 'Acode client packaging requires Windows x64, an explicit package destination, and an issued discovery profile.'
  }
  $platform = if ($windowsPackage) { 'windows' } else { 'linux' }
  if (!$priorTarget -and $env:OS -eq 'Windows_NT' -and (Test-Path 'D:/WEB3_AI/SUPERVM')) {
    $variant = if ($WindowsAcodeClientOnly) { 'acode' } else { 'standard' }
    $env:CARGO_TARGET_DIR="D:/DevCache/NOVOVM/cargo/product-$Target-$variant"
    $env:CARGO_BUILD_BUILD_DIR=$env:CARGO_TARGET_DIR
  }
  $platformId = "$platform-x86_64"
  $coreName = if ($windowsPackage) { 'aoem_ffi.dll' } else { 'libaoem_ffi.so' }
  $packageScope = if ($windowsPackage) { 'novovm_unified_windows_release_v1' } else { 'novovm_unified_linux_release_v3' }
  $dirty = @(git status --porcelain=v1 --untracked-files=all)
  if ($LASTEXITCODE -ne 0) {
    throw "Unable to verify the Git worktree before packaging."
  }
  if ($dirty.Count -ne 0) {
    throw "Release packaging requires a clean Git worktree so binaries and git_commit describe the same source. Commit or remove local changes first."
  }
  if ([bool]$ReleaseCommit -ne [bool]$ReleaseAoemCommit) {
    throw 'Release builds require both the NOVOVM and AOEM source commits.'
  }
  if ($VerifiedBasePackageRoot -or $VerifiedBaseManifestSha256) {
    if ($ReleaseCommit) { throw 'Release source pins apply to the base build, before profile issuance.' }
    if (!$issuedProfile -or !$VerifiedBasePackageRoot -or
        !$VerifiedBaseManifestSha256 -or $AoemPackageRoot -or $AoemCoreSha256) {
      throw 'Verified-base issuance requires a target Client profile and a base package with its pinned manifest. AOEM comes from that base.'
    }
    Publish-ProfileFromVerifiedBase $repo $VerifiedBasePackageRoot $VerifiedBaseManifestSha256 `
      $destination $issuedProfile $issuedProfilePin $Target -Replace:$Force
    return
  }
  $commit = (git rev-parse HEAD).Trim()
  if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($commit)) {
    throw "Unable to identify the package source commit."
  }
  if ($ReleaseCommit -and $commit -cne $ReleaseCommit) {
    throw 'NOVOVM source differs from the pinned release commit.'
  }
  $aoemRoot = if ([string]::IsNullOrWhiteSpace($AoemPackageRoot)) {
    if ($AoemCoreSha256) { throw 'AoemCoreSha256 requires AoemPackageRoot.' }
    Join-Path $repo "aoem"
  } else {
    if ($AoemCoreSha256 -notmatch '^[a-fA-F0-9]{64}$') {
      throw 'An isolated AoemPackageRoot requires an independently pinned AoemCoreSha256.'
    }
    $resolvedRoot = (Resolve-Path -LiteralPath $AoemPackageRoot -ErrorAction Stop).Path
    Assert-PlainPackagePath $resolvedRoot -Tree
    $resolvedRoot
  }

  $aoemPlatform = Join-Path $aoemRoot $platform
  $aoemCore = Join-Path $aoemPlatform "core/bin/$coreName"
  $aoemManifest = Join-Path $aoemRoot 'manifest/aoem-manifest.json'
  $aoemProfile = Join-Path $aoemRoot 'config/aoem-runtime-profile.json'
  foreach ($required in @($aoemManifest, $aoemProfile)) {
    Assert-PlainPackagePath $required
    if (!(Test-Path -LiteralPath $required -PathType Leaf)) {
      throw "Required bundled AOEM FULLMAX runtime path is missing: $required"
    }
  }
  $aoemInventorySha256 = Get-VerifiedAoemInventorySha256 $aoemPlatform "core/bin/$coreName"
  $releaseSource = $null
  if ($ReleaseCommit) {
    $source = Get-Content -LiteralPath (Join-Path $aoemPlatform 'manifest.json') -Raw | ConvertFrom-Json -AsHashtable
    if ($source.profile -cne 'fullmax' -or $source.platform -cne $platform -or
        $source.source_commit -cne $ReleaseAoemCommit -or $source.source.commit -cne $ReleaseAoemCommit -or
        $source.source.dirty -isnot [bool] -or $source.source.dirty -or
        $source.cargo_lock_sha256 -cnotmatch '^[a-f0-9]{64}$') {
      throw 'AOEM FULLMAX must match the pinned release commit and record a clean source and lockfile.'
    }
    if ($source.proof_scope -cne 'native-uca-v1' -or
        $source.sample_signing_providers_included -isnot [bool] -or $source.sample_signing_providers_included) {
      throw 'AOEM FULLMAX must declare the production native UCA proof and signing scope.'
    }
    $releaseSource = [ordered]@{
      novovm_commit = $commit
      novovm_cargo_lock_sha256 = (Get-FileHash -LiteralPath (Join-Path $repo 'Cargo.lock')).Hash.ToLowerInvariant()
      aoem_commit = $source.source_commit
      aoem_cargo_lock_sha256 = $source.cargo_lock_sha256
      aoem_platform_inventory_sha256 = $aoemInventorySha256
    }
  }

  $installedTargets = @(rustup target list --installed)
  if ($LASTEXITCODE -ne 0) {
    throw "Unable to determine installed Rust targets. A Linux package was not generated."
  }
  if ($installedTargets -notcontains $Target) {
    throw "Rust target '$Target' is not installed. Install it with: rustup target add $Target. A Linux package was not generated."
  }

  $targetArgs = @('--target', $Target)
  if ($NativeWindowsHost) {
    $version = @(rustc -vV)
    if ($LASTEXITCODE -ne 0 -or !$windowsPackage -or !$IsWindows -or
        $version -cnotcontains "host: $Target" -or $env:CARGO_BUILD_TARGET) {
      throw 'Native Windows packaging requires the selected Windows compiler host without a target override.'
    }
    $targetArgs = @()
  }

  $nodeBins = @(
    "novovm-node",
    "novovm-native-client",
    "novovm-product-relay",
    "novovm-product-node-overlay",
    "novovm-product-nat",
    "novovm-product-peer",
    "novovm-product-evidence"
  )
  # One original package, using the real crate/feature contracts. These are
  # service adapters, not another network, account or execution implementation.
  # The planner and activation reviewer validate the original resident config.
  # Both platforms must accept the packaged node's NOVONET fallback.
  $ctlFeatures = @('iroh-transport')
  $buildContracts = @($nodeBins | ForEach-Object {
    # The resident node and native Client share the product discovery carrier.
    $nodeFeatures = if ($_ -in @('novovm-node', 'novovm-native-client')) { @('iroh-transport') } else { @() }
    [PSCustomObject]@{ package = 'novovm-node'; binary = $_; features = @($nodeFeatures); default_features = $true }
  }) + @(
    [PSCustomObject]@{ package = 'novovm-relay'; binary = 'novovm-rendezvous-service'; features = @('iroh-transport', 'tls-transport'); default_features = $true },
    [PSCustomObject]@{ package = 'novovm-relay'; binary = 'supervm-relay'; features = @('iroh-transport', 'tls-transport'); default_features = $true },
    [PSCustomObject]@{ package = 'novovmctl'; binary = 'novovmctl'; features = @($ctlFeatures); default_features = $true }
  )
  if ($windowsPackage) {
    $buildContracts += [PSCustomObject]@{ package = 'novovm-exec'; binary = 'novovm-uca-signer'; features = @(); default_features = $true }
  }
  if ($WindowsAcodeClientOnly) {
    $buildContracts = @($buildContracts | Where-Object binary -in @('novovm-native-client', 'novovmctl', 'novovm-uca-signer'))
  }
  $bins = @($buildContracts | ForEach-Object binary)
  $metadataOutput = @(cargo metadata --locked --no-deps --format-version 1)
  if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed; package identities cannot be verified.' }
  $workspaceMetadata = ($metadataOutput -join "`n") | ConvertFrom-Json
  foreach ($contract in $buildContracts) {
    $packages = @($workspaceMetadata.packages | Where-Object name -eq $contract.package)
    if ($packages.Count -ne 1 -or [string]::IsNullOrWhiteSpace($packages[0].id)) {
      throw "Cargo metadata must identify exactly one package '$($contract.package)'."
    }
    $contract | Add-Member -NotePropertyName expected_cargo_package_id -NotePropertyValue $packages[0].id
  }
  $executables = @{}
  $executableHashes = @{}
  foreach ($contract in $buildContracts) {
    $bin = $contract.binary
    $featureArgs = if ($contract.features.Count) { @('--features', ($contract.features -join ',')) } else { @() }
    $buildMessages = @(cargo build --locked -p $contract.package --release @targetArgs --bin $bin @featureArgs --message-format=json-render-diagnostics)
    if ($LASTEXITCODE -ne 0) {
      throw "Build failed for '$bin'; refusing to package possibly stale binaries."
    }
    # Cargo reports the actual artifact, including .cargo/config.toml and any
    # CARGO_TARGET_DIR override. Never guess a path or accept an old namesake.
    $executables[$bin] = Get-CargoExecutable $buildMessages $bin $Target
    $executableHashes[$bin] = (Get-FileHash -LiteralPath $executables[$bin] -Algorithm SHA256).Hash
    $artifact = @($buildMessages | ForEach-Object { $_ | ConvertFrom-Json } |
      Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq $bin -and $_.executable })[-1]
    if ([string]::IsNullOrWhiteSpace($artifact.package_id)) { throw "Cargo package identity missing for '$bin'." }
    if ($artifact.package_id -cne $contract.expected_cargo_package_id) {
      throw "Cargo artifact package identity mismatch for '$bin'."
    }
    foreach ($feature in $contract.features) {
      if (@($artifact.features) -notcontains $feature) { throw "Cargo did not enable required feature '$feature' for '$bin'." }
    }
    $contract | Add-Member -NotePropertyName cargo_package_id -NotePropertyValue $artifact.package_id -Force
    $contract | Add-Member -NotePropertyName cargo_features -NotePropertyValue @($artifact.features) -Force
    $contract | Add-Member -NotePropertyName sha256 -NotePropertyValue $executableHashes[$bin].ToLowerInvariant() -Force
  }

  $platformManifest = Get-Content -Raw -LiteralPath (Join-Path $aoemPlatform "manifest.json") | ConvertFrom-Json
  if ($platformManifest.profile -ne "fullmax" -or $platformManifest.platform -ne $platform) {
    throw "Bundled AOEM runtime is not the selected $platform FULLMAX package."
  }
  $expectedAoemSha = (
    Get-Content -Raw -LiteralPath (Join-Path $aoemRoot "aoem-sdk-manifest.json") |
      ConvertFrom-Json
  ).platforms.$platformId.library_sha256
  $actualAoemSha = (Get-FileHash -LiteralPath $aoemCore -Algorithm SHA256).Hash.ToLowerInvariant()
  if ([string]::IsNullOrWhiteSpace($expectedAoemSha) -or $actualAoemSha -ne $expectedAoemSha.ToLowerInvariant()) {
    throw "Bundled AOEM FULLMAX core checksum does not match the SDK manifest."
  }
  if ($AoemCoreSha256 -and $actualAoemSha -ne $AoemCoreSha256.ToLowerInvariant()) {
    throw 'Isolated AOEM core does not match the independently pinned checksum.'
  }
  $clientJoinInputs = @()
  if ($issuedProfile) {
    $clientJoinInputs = @(Get-ClientJoinInputs $issuedProfile $issuedProfilePin $actualAoemSha "../../aoem/$platform/core/bin/$coreName")
  }
  # A manifest hash/capability bit cannot prove the current native contract.
  # Run the just-built original owner before creating any package staging.
  $runtimeQualificationOutput = @(& $executables['novovmctl'] native-identity qualify-runtime `
    --library $aoemCore --library-sha256 $actualAoemSha)
  if ($LASTEXITCODE -ne 0) {
    throw 'Native identity runtime qualification failed; no package was published.'
  }
  $runtimeQualification = ($runtimeQualificationOutput -join "`n") | ConvertFrom-Json
  $runtimeData = $runtimeQualification.data
  $runtimeQualificationScope = 'ml-dsa-65-native-verification-owner'
  $runtimeLibraryMatches = $false
  if ($runtimeData.library -is [string] -and ![string]::IsNullOrWhiteSpace($runtimeData.library) -and
      [IO.Path]::IsPathFullyQualified($runtimeData.library)) {
    $reportedLibrary = Get-ComparableRuntimeLibraryPath $runtimeData.library $windowsPackage
    $selectedLibrary = Get-ComparableRuntimeLibraryPath $aoemCore $windowsPackage
    $pathComparison = if ($windowsPackage) { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal }
    $runtimeLibraryMatches = [string]::Equals($reportedLibrary, $selectedLibrary, $pathComparison) -and
      (Test-Path -LiteralPath $reportedLibrary -PathType Leaf)
  }
  if ($runtimeQualification.ok -isnot [bool] -or !$runtimeQualification.ok -or
      $runtimeQualification.command -cne 'native-identity' -or
      $runtimeData.action -cne 'qualify-runtime' -or
      $runtimeData.qualification -cne $runtimeQualificationScope -or
      $runtimeData.algorithm -cne 'ML-DSA-65' -or
      $runtimeData.signature_suite -isnot [long] -or $runtimeData.signature_suite -ne 65 -or
      $runtimeData.library_sha256 -cne $actualAoemSha -or
      !$runtimeLibraryMatches) {
    throw 'Native identity runtime qualification report does not match the built owner and pinned core.'
  }
  foreach ($field in @('verification_qualified', 'scalar_verification_kat_passed',
      'unified_semantic_verification_kat_passed', 'mixed_batch_verification_kat_passed',
      'primitive_sign_interface_size_checked')) {
    if ($runtimeData.$field -isnot [bool] -or !$runtimeData.$field) {
      throw "Native identity runtime qualification report lacks the required result: $field"
    }
  }
  foreach ($field in @('signing_tested', 'keygen_tested', 'protected_key_created',
      'custody_accessed', 'database_created', 'service_started', 'whole_node_post_quantum_qualified')) {
    if ($runtimeData.$field -isnot [bool] -or $runtimeData.$field) {
      throw "Native identity runtime qualification report exceeds its read-only scope: $field"
    }
  }
  if ($WindowsAcodeClientOnly) {
    $stage = Resolve-PackageDestination $repo ($destination + '.staging.' + [Guid]::NewGuid().ToString('N'))
    foreach ($directory in @('bin', 'aoem/windows/core/bin', 'resources/scripts/windows', 'reports')) {
      New-Item -ItemType Directory -Path (Join-Path $stage $directory) -Force | Out-Null
    }
    $binary = Join-Path $stage 'bin/novovm-native-client.exe'
    Copy-Item -LiteralPath $executables['novovm-native-client'] -Destination $binary
    if ((Get-FileHash -LiteralPath $binary).Hash -ne $executableHashes['novovm-native-client']) {
      throw 'Native Client changed during packaging.'
    }
    $signer = Join-Path $stage 'bin/novovm-uca-signer.exe'
    Copy-Item -LiteralPath $executables['novovm-uca-signer'] -Destination $signer
    if ((Get-FileHash -LiteralPath $signer).Hash -ne $executableHashes['novovm-uca-signer']) {
      throw 'Isolated UCA signer changed during packaging.'
    }
    $coreBin = Join-Path $aoemPlatform 'core/bin'
    $stagedCore = Join-Path $stage 'aoem/windows/core/bin'
    foreach ($file in Get-ChildItem -LiteralPath $coreBin -Force -File) {
      Assert-PlainPackagePath $file.FullName
      $pin = (Get-FileHash -LiteralPath $file.FullName).Hash
      Copy-Item -LiteralPath $file.FullName -Destination $stagedCore
      if ((Get-FileHash -LiteralPath (Join-Path $stagedCore $file.Name)).Hash -ne $pin) {
        throw "AOEM runtime changed during packaging: $($file.Name)"
      }
    }
    if ((Get-FileHash -LiteralPath (Join-Path $stagedCore $coreName)).Hash -ne $actualAoemSha -or
        (Get-VerifiedAoemInventorySha256 $aoemPlatform "core/bin/$coreName") -cne $aoemInventorySha256) {
      throw 'AOEM runtime inventory changed during packaging.'
    }
    $qualification = 'reports/native-identity-runtime-qualification.json'
    $runtimeQualificationOutput -join "`n" | Set-Content -Encoding utf8 -LiteralPath (Join-Path $stage $qualification)
    Copy-Item -LiteralPath (Join-Path $repo 'scripts/windows/install-novovm-client.ps1') `
      -Destination (Join-Path $stage 'resources/scripts/windows/install-novovm-client.ps1')
    Set-ClientJoinInputs $stage $clientJoinInputs $executables['novovm-native-client'] $issuedProfilePin
    $entries = @(Get-ChildItem -LiteralPath $stage -Force -File -Recurse | Sort-Object FullName | ForEach-Object {
      [ordered]@{
        path = [IO.Path]::GetRelativePath($stage, $_.FullName).Replace('\', '/')
        bytes = $_.Length
        sha256 = (Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant()
      }
    })
    $manifest = [ordered]@{
      scope = 'novovm_windows_acode_client_v1'; target = $Target; git_commit = $commit
      release_source = $releaseSource; generated_at_utc = [DateTime]::UtcNow.ToString('o')
      build_contracts = $buildContracts
      aoem_runtime = [ordered]@{path = "aoem/windows/core/bin/$coreName"; sha256 = $actualAoemSha;
        verification_qualified = $true; qualification_report = $qualification}
      artifacts = $entries
    }
    Write-PackageInventory $stage $entries
    $manifest | ConvertTo-Json -Depth 8 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $stage 'release-manifest.json')
    Publish-LinuxPackage $repo $stage $destination -Replace:$Force
    Write-Host "Packaged Windows Acode Client: $destination"
    return
  }
  $nativeNodeServiceContract = $null
  if ($windowsPackage) {
    $serviceContractOutput = @(& $executables['novovm-node'] --service-contract)
    if ($LASTEXITCODE -ne 0) { throw 'Native SCM entry contract query failed; no package was published.' }
    $serviceContract = ($serviceContractOutput -join "`n") | ConvertFrom-Json
    if ($serviceContract.schema_version -ne 1 -or
        $serviceContract.contract -cne 'windows-scm-existing-v1' -or
        $serviceContract.platform -cne 'windows' -or
        $serviceContract.supported -isnot [bool] -or !$serviceContract.supported -or
        $serviceContract.entry -cne 'native_execution_tick' -or $serviceContract.start_mode -cne 'existing') {
      throw 'Native SCM entry contract mismatch; non-SCM executables cannot be packaged as node services.'
    }
    foreach ($field in @('service_started', 'database_opened', 'custody_accessed')) {
      if ($serviceContract.$field -isnot [bool] -or $serviceContract.$field) {
        throw "Native SCM contract query exceeded offline scope: $field"
      }
    }
    $nativeNodeServiceContract = $serviceContract.contract
  }
  $metadataFiles = @(
    "aoem-sdk-manifest.json", "INSTALL-INFO.txt", "README.md",
    "RELEASE-NOTES.md", "RUNTIME-BASELINE.md"
  )
  $packageDocs = @(
    "NOVOVM_NATIVE_OPERATOR_CLIENT.md",
    "NOVOVM_UCA_V2.md",
    "NOVOVM_MULTI_HOST_NUAS_HANDOFF.md",
    "NOVOVM_PURPOSE_IDENTITY_PREPARATION.md",
    "NOVOVM_DELIVERY_ALIGNMENT.md",
    "NOVONET_TRANSPORT_POLICY_V1.md",
    "NOVOVM_RENDEZVOUS_ENTRY.md",
    "NOVOVM_MAINNET_OPERATOR_PRIMER.zh-CN.txt",
    "NOVOVM_JULY_MAIN_INTEGRATION_MAP.md",
    "NOVOVM_PRODUCT_DURABLE_RECIPIENT_ACK_DELIVERY_JOURNAL_V1.md",
    "novovm-product-relay-daemon-v1.md",
    "novovm-product-node-overlay-v1.md", "novovm-product-nat-runtime-v1.md",
    "novovm-product-peer-runtime-v1.md", "novovm-product-evidence-v1.md",
    "novovm-product-relay-client-v1.md", "NOVOVM_PRODUCT_RELAY_ADMISSION_RESOURCE_BOUNDS_V1.md",
    "NOVOVM_PRODUCT_OVERLAY_MESH_PEER_ERROR_DOMAIN_V1.md"
  )
  # Existing platform resources are copied without executing or reprovisioning
  # them. In particular B's owner/credential/SQLite identity must remain intact.
  $platformResources = if ($windowsPackage) { @(
    'scripts/windows/install-novovm-client.ps1',
    'scripts/windows/install-novovm-relay.ps1',
    'scripts/windows/NovovmRelayFirewall.psm1',
    'scripts/windows/install-novovm-rendezvous.ps1',
    'scripts/windows/rendezvous-user-install.ps1'
  ) } else { @(
    'config/rendezvous-linux/novonet-mailbox.service',
    'scripts/linux/install-novovm-client.py',
    'scripts/linux/install-novovm-certified-read-role.py',
    'config/rendezvous-linux/README.md',
    'scripts/linux/install-owned-mailbox.sh',
    'config/relay/supervm-relay.service',
    'config/relay/relay.example.json',
    'config/relay/nginx-location.conf'
  ) }
  foreach ($inputPath in @($metadataFiles | ForEach-Object { Join-Path $aoemRoot $_ }) +
      @($packageDocs | ForEach-Object { Join-Path $repo "docs/$_" }) +
      @($platformResources | ForEach-Object { Join-Path $repo $_ })) {
    if (!(Test-Path -LiteralPath $inputPath -PathType Leaf)) { throw "Package input missing: $inputPath" }
    Assert-PlainPackagePath $inputPath
  }

  # All builds and runtime inputs validated. Generate a separate complete bundle
  # before any existing package is moved. Failed stages are retained, not erased.
  $packagePath = Resolve-PackageDestination $repo ($destination + '.staging.' + [Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $packagePath | Out-Null
  foreach ($directory in @('bin', 'config', 'reports', 'systemd', 'docs', 'aoem', 'compatibility', 'resources')) {
    New-Item -ItemType Directory -Path (Join-Path $packagePath $directory) | Out-Null
  }
  $packageRoot = $packagePath
  $runtimeQualificationReport = 'reports/native-identity-runtime-qualification.json'
  $runtimeQualificationOutput -join "`n" | Set-Content -Encoding utf8 `
    -LiteralPath (Join-Path $packagePath $runtimeQualificationReport)
  if ($windowsPackage) {
    $serviceContractOutput -join "`n" | Set-Content -Encoding utf8 `
      -LiteralPath (Join-Path $packagePath 'reports/native-node-service-contract.json')
  }
  foreach ($bin in $bins) {
    Assert-PlainPackagePath $executables[$bin] -AllowFileHardLink
    $binaryFileName = [IO.Path]::GetFileName($executables[$bin])
    $copiedExecutable = Join-Path $packagePath "bin/$binaryFileName"
    Copy-Item -LiteralPath $executables[$bin] -Destination $copiedExecutable
    Assert-PlainPackagePath $copiedExecutable
    if ((Get-FileHash -LiteralPath $copiedExecutable -Algorithm SHA256).Hash -ne $executableHashes[$bin]) {
      throw "Cargo executable changed before/during copying: $bin; existing package remains untouched."
    }
  }
  Copy-Item -LiteralPath $aoemPlatform -Destination (Join-Path $packagePath "aoem") -Recurse
  $stagedAoem = Join-Path $packagePath 'aoem'
  if ((Get-VerifiedAoemInventorySha256 (Join-Path $stagedAoem $platform) "core/bin/$coreName") -cne $aoemInventorySha256) {
    throw 'AOEM platform inventory changed while packaging.'
  }
  New-Item -ItemType Directory -Path (Join-Path $stagedAoem 'manifest'), (Join-Path $stagedAoem 'config') | Out-Null
  Copy-Item -LiteralPath $aoemManifest -Destination (Join-Path $stagedAoem 'manifest')
  Copy-Item -LiteralPath $aoemProfile -Destination (Join-Path $stagedAoem 'config')
  foreach ($metadata in $metadataFiles) {
    Copy-Item -LiteralPath (Join-Path $aoemRoot $metadata) -Destination (Join-Path $packagePath "aoem\$metadata")
  }
  foreach ($resource in $platformResources) {
    $copiedResource = Join-Path $packagePath "resources/$resource"
    New-Item -ItemType Directory -Path ([IO.Path]::GetDirectoryName($copiedResource)) -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $repo $resource) -Destination $copiedResource
  }

  @'
{
  "bind_addr": "127.0.0.1:45172",
  "tls_cert_path": "/etc/novovm/tls/fullchain.pem",
  "tls_key_path": "/etc/novovm/tls/privkey.pem",
  "relay_identity_key_path": "/etc/novovm/keys/relay-transport.sealed",
  "chain_id": "REVIEW_APPROVED_CHAIN_ID",
  "library": "/opt/novovm/aoem/linux/core/bin/libaoem_ffi.so",
  "library_sha256": "APPROVED_AOEM_CORE_SHA256",
  "report_path": "/var/lib/novovm-relay/reports/relay.json",
  "report_interval_ms": 5000,
  "max_connections": 512,
  "handshake_timeout_ms": 5000,
  "max_sessions": 256,
  "max_tracked_sources": 1024,
  "session_queue_capacity": 256,
  "session_queue_bytes": 8388608,
  "active_queue_total": 16384,
  "active_queue_bytes_total": 268435456,
  "offline_queue_per_peer": 512,
  "offline_queue_bytes_per_peer": 16777216,
  "offline_queue_per_source": 1024,
  "offline_queue_bytes_per_source": 33554432,
  "offline_queue_total": 16384,
  "offline_queue_bytes_total": 268435456,
  "offline_queue_ttl_ms": 60000,
  "session_ttl_ms": 45000,
  "rate_limit_frames": 4096,
  "max_frames_per_window": 65536,
  "rate_limit_window_ms": 1000,
  "source_bytes_per_minute": 67108864,
  "max_bytes_per_minute": 1073741824
}
'@.Replace('APPROVED_AOEM_CORE_SHA256', $actualAoemSha) | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "config\relay.json.example")

  @'
{
  "role": "sender",
  "identity_key_path": "/etc/novovm/keys/peer-a-transport.sealed",
  "chain_id": "REVIEW_APPROVED_CHAIN_ID",
  "library": "/opt/novovm/aoem/linux/core/bin/libaoem_ffi.so",
  "library_sha256": "APPROVED_AOEM_CORE_SHA256",
  "relay": {
    "endpoint": "wss://relay.example/novovm",
    "expected_relay_peer_id": "novovm-mldsa65:<64-lowercase-hex-SHA256-of-full-relay-public-key>",
    "tls_trust": "native_web_pki"
  },
  "target_peer_id": "novovm-mldsa65:<64-lowercase-hex-SHA256-of-full-peer-b-public-key>",
  "payload_paths": ["/var/lib/novovm/outbound/operator-provided-payload.bin"],
  "report_path": "/var/lib/novovm/reports/peer-a.json"
}
'@.Replace('APPROVED_AOEM_CORE_SHA256', $actualAoemSha) | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "config\peer-sender.json.example")

  @'
{
  "role": "receiver",
  "identity_key_path": "/etc/novovm/keys/peer-b-transport.sealed",
  "chain_id": "REVIEW_APPROVED_CHAIN_ID",
  "library": "/opt/novovm/aoem/linux/core/bin/libaoem_ffi.so",
  "library_sha256": "APPROVED_AOEM_CORE_SHA256",
  "relay": {
    "endpoint": "wss://relay.example/novovm",
    "expected_relay_peer_id": "novovm-mldsa65:<64-lowercase-hex-SHA256-of-full-relay-public-key>",
    "tls_trust": "native_web_pki"
  },
  "expected_source_peer_id": "novovm-mldsa65:<64-lowercase-hex-SHA256-of-full-peer-a-public-key>",
  "expected_frame_count": 1,
  "report_path": "/var/lib/novovm/reports/peer-b.json"
}
'@.Replace('APPROVED_AOEM_CORE_SHA256', $actualAoemSha) | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "config\peer-receiver.json.example")

  @'
{
  "version": 2,
  "mode": "observed_endpoint_probe",
  "bind_addr": "0.0.0.0:0",
  "identity_key_path": "/etc/novovm/keys/transport.sealed",
  "chain_id": "REVIEW_APPROVED_CHAIN_ID",
  "library": "/opt/novovm/aoem/linux/core/bin/libaoem_ffi.so",
  "library_sha256": "APPROVED_AOEM_CORE_SHA256",
  "peer_public_key": "REVIEW_REPLACE_WITH_FULL_1952_BYTE_MLDSA65_PUBLIC_KEY_ARRAY",
  "peer_addr": "REVIEW_REACHABLE_OBSERVER_ADDRESS:43174",
  "expected_peer_id": "novovm-mldsa65:<64-lowercase-hex-SHA256-of-full-observer-public-key>",
  "timeout_ms": 10000,
  "run_for_ms": 10000,
  "report_path": "/var/lib/novovm/reports/native-nat.json"
}
'@.Replace('APPROVED_AOEM_CORE_SHA256', $actualAoemSha) | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "config\native-nat.json.example")

  # Deployment JSON is not a transaction carrier. No fixture genesis, validator
  # identity, allocation or HTTP listener is invented by the packaging script.
  @'
{
  "profile": "native_execution_tick",
  "library": "/opt/novovm/aoem/linux/core/bin/libaoem_ffi.so",
  "database": "/var/lib/novovm/state/validator.rocksdb",
  "signing_key_file": "/var/lib/novovm/keys/validator.sealed",
  "transport_key_file": "/var/lib/novovm/keys/transport.sealed",
  "key_storage": "protected_v1",
  "udp_addr": "0.0.0.0:41000",
  "peers": [],
  "native_client_limit": 16,
  "genesis": null,
  "workers": 4,
  "execution_backend": "cpu_callbacks",
  "batch_size": 1024
}
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "config\native-node.json.example")

  @'
NOVOVM_NODE_MODE=native_execution_tick
NOVOVM_NATIVE_EXECUTION_CONFIG=/etc/novovm/native-node.json
# Normal service/restart must open the original database, never recreate it.
NOVOVM_NATIVE_EXECUTION_START=existing
NOVOVM_NATIVE_EXECUTION_TICK_MAX_TICKS=0
NOVOVM_NATIVE_EXECUTION_TICK_INTERVAL_MS=1
NOVOVM_NATIVE_EXECUTION_PIPELINE_PROGRESS_REPORT_PATH=/var/lib/novovm/reports/node-progress.json
NOVOVM_NATIVE_EXECUTION_PIPELINE_SUMMARY_REPORT_PATH=/var/lib/novovm/reports/node-summary.json
# The authenticated native owner supplies transport, signer, genesis and store.
# Do not enable PRODUCT_MAINLINE_OVERLAY, historical-http or a second owner.
NOVOVM_AOEM_VARIANT=core
NOVOVM_AOEM_ROOT=/opt/novovm/aoem
NOVOVM_AOEM_DLL=/opt/novovm/aoem/linux/core/bin/libaoem_ffi.so
NOVOVM_AOEM_MANIFEST=/opt/novovm/aoem/manifest/aoem-manifest.json
NOVOVM_AOEM_RUNTIME_PROFILE=/opt/novovm/aoem/config/aoem-runtime-profile.json
NOVOVM_AOEM_PLUGIN_DIR=/opt/novovm/aoem/linux/core/plugins
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "config\novovm-node.env.example")

  if (!$windowsPackage) {
  @'
[Unit]
Description=NOVOVM Product WSS Relay
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=novovm
Group=novovm
WorkingDirectory=/var/lib/novovm
StateDirectory=novovm
ExecStartPre=/usr/bin/mkdir -p /var/lib/novovm/reports
ExecStart=/opt/novovm/bin/novovm-product-relay /etc/novovm/relay.json
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/novovm

[Install]
WantedBy=multi-user.target
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "compatibility\novovm-product-relay.service")

  # Native binary duplex relay is explicit. The positional legacy-json unit
  # above is retained only as a labelled compatibility resource, never default.
  @'
[Unit]
Description=NOVOVM NOVONET binary duplex relay
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=novovm
Group=novovm
WorkingDirectory=/var/lib/novovm-relay
StateDirectory=novovm-relay novovm-relay/reports
StateDirectoryMode=0700
ExecStart=/opt/novovm/bin/supervm-relay --runtime duplex-v2 /etc/novovm/relay.json
Restart=on-failure
RestartSec=5
UMask=0077
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/novovm-relay

[Install]
WantedBy=multi-user.target
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "systemd\supervm-relay.service")

  Copy-Item -LiteralPath (Join-Path $repo 'config/rendezvous-linux/novonet-mailbox.service') `
    -Destination (Join-Path $packagePath 'systemd/novonet-mailbox.service')
  }

  # Public configuration shapes only. They fail closed until the operator
  # supplies approved trust/listener information; no fake key or public host.
  @'
{
  "version": 3,
  "root": "/var/lib/novonet-mailbox",
  "transport_identity_path": "/etc/novonet-mailbox/transport.sealed",
  "chain_id": "REVIEW_APPROVED_CHAIN_ID",
  "library": "/opt/novovm/aoem/linux/core/bin/libaoem_ffi.so",
  "library_sha256": "APPROVED_AOEM_CORE_SHA256",
  "allowed_clients": [],
  "relays": [],
  "nameserver": "REVIEW_LOCAL_DNS_ADDRESS",
  "bind_address": "0.0.0.0:43173",
  "relay_only": false,
  "record_id": "REVIEW_HOST_RECORD_ID"
}
'@.Replace('APPROVED_AOEM_CORE_SHA256', $actualAoemSha) | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath 'config/mailbox-node.json.example')
  @'
{
  "version": 1,
  "listen": "0.0.0.0:43171",
  "advertised": "REVIEW_REACHABLE_HOST:43171",
  "max_connections": 16,
  "max_bytes_per_minute": 67108864
}
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath 'config/mailbox-native.json.example')
  @'
{
  "version": 1,
  "listen": "0.0.0.0:43172",
  "advertised": "REVIEW_REACHABLE_HOST:43172",
  "max_connections": 4,
  "native_mailbox_v8": true
}
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath 'config/mailbox-tls.json.example')

  @'
{
  "schema_version": 1,
  "host_id": "REVIEW_HOST_LABEL",
  "package_root": "/opt/novovm/REVIEW_FIXED_RELEASE",
  "expected_release_manifest_sha256": "REVIEW_RELEASE_MANIFEST_SHA256",
  "services": []
}
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath 'config/unified-node.json.example')

  if (!$windowsPackage) {
  @'
[Unit]
Description=NOVOVM Native NovoRUDP/APFL Validator
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=novovm
Group=novovm
EnvironmentFile=/etc/novovm/novovm-node.env
LoadCredentialEncrypted=owner-key:/etc/novovm/credentials/node-owner-key.cred
WorkingDirectory=/var/lib/novovm
StateDirectory=novovm novovm/state novovm/reports
StateDirectoryMode=0700
ExecStart=/opt/novovm/bin/novovm-node
Restart=always
RestartSec=5
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/novovm

[Install]
WantedBy=multi-user.target
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "systemd\novovm-node.service")
  }

  foreach ($document in $packageDocs) {
    Copy-Item -LiteralPath (Join-Path $repo "docs/$document") -Destination (Join-Path $packagePath "docs")
  }

  @'
# NOVOVM / NOVONET Unified Node Linux Package

This is one headless bundle of the existing node, native client, communication
mailbox owner, relay and novovmctl management adapters. It contains no Rust
toolchain, IDE, Codex installation, genesis, private key or runtime database.
Packaging is not installation, startup, multi-host acceptance or mainnet launch.

1. Verify `CHECKSUMS.sha256` and the externally pinned release-manifest.json hash
   before deployment. build_contracts records Cargo crate, features and binary
   hashes. Keep each fixed release immutable; do not overwrite an active binary.
2. Review config/unified-node.json.example for:
   novovmctl lifecycle --deployment-manifest HOST.json --action status
   Its empty services and placeholders are intentionally unusable. Enumerate
   only reviewed role/manager/unit/binary/config pins and original protected data
   paths. Use --action plan for no service-manager calls; --apply is explicit.
   Default status performs read-only service observation. Install only
   registers reviewed platform units; it does not create accounts, credentials,
   authorize genesis, start services or manufacture economic capabilities.
3. Keep purpose-isolated identities, private key files, databases, signing
   journals and ciphertext under their ORIGINAL owner. Asset signing is
   ML-DSA-65; consensus proposals/votes/QC also require ML-DSA-65. Transport
   uses its own protected ML-DSA-65 key (1952-byte public key), not a validator
   or asset key. This signature migration is not post-quantum key agreement
   or platform/runtime acceptance.
4. systemd/novonet-mailbox.service is the existing self-owned owner unit with
   its ORIGINAL /opt/novonet-mailbox/current, /etc/novonet-mailbox, private data
   and systemd owner-key credential paths. resources/config/rendezvous-linux
   documents these requirements. Mailbox templates are intentionally incomplete;
   allowed_clients=[] does not mean open admission and missing state is not a
   request to create a replacement identity.
   resources/scripts/linux/install-owned-mailbox.sh is FIRST INSTALL ONLY; it
   provisions and starts that one service. The unified adapter does NOT invoke
   it. NEVER run it to adopt or upgrade B's existing owner. Existing deployments
   require exact existing unit/config/binary pins with existing=true. Admission,
   native-v8 carrier and protected policy are not silently changed by packaging.
   Current unified path validation rejects symlink/reparse ancestors, including
   B's /opt/novonet-mailbox/current alias. Do not rewrite B's unit or move its data
   to bypass this: reviewed alias-to-release adoption is still NOT IMPLEMENTED.
   systemd/supervm-relay.service explicitly selects --runtime duplex-v2. Its
   loopback example is not proof of public reachability. Existing B relay is not
   converted by this template: resources/config/relay preserves its original
   resources for reviewed adoption. compatibility/novovm-product-relay.service
   is historical positional legacy-json, NOT a unified default or fallback.
5. Read `docs/NOVOVM_MAINNET_OPERATOR_PRIMER.zh-CN.txt` before signing or genesis.
   Install a reviewed `native-node.json` and `novovm-node.env`. The config example
   is deliberately incomplete: replace `genesis: null` with the common verified
   GenesisConfig, pin its protocol/genesis commitments, populate every remote
   ML-DSA-65 validator public key (1952 bytes)/address and its committed
   ML-DSA-65 transport_public_key (1952 bytes). Prepare
   TWO independent protected purpose keys for this node (validator and transport)
   using novovmctl native-identity under the eventual service account. Configure
   key_storage=protected_v1 with NVPK0003 envelopes; old NVPK0001/NVPK0002/raw
   key material is rejected. Both purpose generate/inspect operations require the
   approved AOEM --library path and independently pinned --library-sha256.
   The node unit requires its OWN encrypted systemd owner-key credential at
   /etc/novovm/credentials/node-owner-key.cred. Prepare it with the existing
   credential procedure under a node-specific owner; NEVER reuse mailbox/Relay
   credentials. Include that source directory in the node protected_paths.
   Before activation, run both native-identity inspect commands with the SAME
   service account and credential. Lifecycle plan validates paths and pins but
   reports custody_verified=false: it does not decrypt or generate private keys.
   See docs/NOVOVM_PURPOSE_IDENTITY_PREPARATION.md for the offline handoff.
   Transport examples pin this package's actual AOEM core hash. Their
   REVIEW_APPROVED_CHAIN_ID and full-1952-byte-public-key-array strings are
   intentionally invalid typed values until replaced with approved public
   configuration. Peer labels use novovm-mldsa65:<lowercase SHA256 of the full
   public key>; that 32-byte digest is NOT the public key itself. The native NAT
   example uses the same authenticated NativeEndpoint, not an echo/raw-UDP test.
   Do not use fixture keys, invent allocation values, or copy another node's DB.
   There is no HTTP/JSON-RPC listener. JSON here is deployment configuration only;
   native transaction/query traffic uses NovoRUDP/APFL.
6. Keep the bundled generic AOEM FULLMAX runtime under `/opt/novovm/aoem`;
   `novovm-node.env` pins its core, manifest, profile, and sidecar paths.
7. Normal service startup uses `NOVOVM_NATIVE_EXECUTION_START=existing`. Only
   after an operator approves a new empty test chain, load the reviewed env and
   run the node once in the foreground with START=create. Stop it normally
   before enabling the existing-mode service. Retain the original database and
   signing journal across every restart; create is not a recovery command.
8. Product relay/peer/overlay tools remain for their explicit communication
   callers. They are NOT the native validator owner and must not be enabled
   beside native CONFIG. The retired WSS mainchain topology tool and node-overlay
   configuration are not shipped. Communication preflight/evidence does not
   qualify native finality or automatic NAT routing.
9. Check actual native query responses, AOEM-backed ledger readability, peer and
   recovery state, mailbox signed readiness and real communication separately.
   PID or listener status alone is not healthy delivery. A mailbox health check
   does not fabricate traffic, consume ciphertext or settle funds. Missing
   configuration is NOT_CONFIGURED; service settlement and general content
   replication remain unavailable. Generate signed post-run evidence with the
   existing `novovm-product-evidence` after actual acceptance.
10. Record source commit, executable and actual loaded AOEM hashes on each host.
    This package's checksums are not production, multi-host TPS, GPU or ZK signoff.
    Do not reuse a different DLL/SO's benchmark as this bundle's qualification.
    Rolling mixed-version operation is not claimed by this package.
    Windows SCM/task apply is NOT IMPLEMENTED by this Linux management adapter.
    Unified upgrade/rollback remain fail-closed until data/protocol compatibility
    is established; no --force override, clearing state or rollback of journals.
    An old package retained by -Force is not a safe service/data rollback by itself.

New installation and adoption are separate operations. Full installation does
not enroll validators or give equal workloads to all machines; the original
four-validator set still needs 3/4. Content custody/TTL is not generic replicated
storage. Funded service obligations are not rewards for being online; the test
NOV custody/retrieval -> specific UCA payout -> respend integration is NOT enabled.
This package must not change B's mailbox/relay/phone identities or C's App work.

The packager accepts only named directories under artifacts/product-overlay.
It stages validated artifacts first; -Force renames the old package to a unique
.previous directory instead of deleting it. Failed staging directories and old
packages remain recoverable and require separate intentional housekeeping.

The native validator uses its authenticated NovoRUDP owner; the communication
owner reuses native UDP/V8TLS and supported carriers. Neither TLS nor a CA is
the NOVOVM asset authority. No HTTP/JSON-RPC transaction listener is installed.

AOEM is a bundled third-party, domain-neutral execution engine. NOVOVM
authentication, transaction semantics, overlay routing, and product policy
remain in the host; no NOVOVM-specific business logic is added to AOEM.

For a Linux ordinary Client release issued with -LinuxClientProfile and
-LinuxClientProfileSha256, verify the installer against an independently
authenticated release manifest before running it as the intended Linux user:
  python3 resources/scripts/linux/install-novovm-client.py --release-manifest-sha256 HEX --plan
  python3 resources/scripts/linux/install-novovm-client.py --release-manifest-sha256 HEX
This starts novovm-native-client.service in the user's systemd manager and
enables it on user login. The installer returns receipt_command, the absolute
path of the receipt command bound to that release and device state.
Run the returned path with TX_HASH and optionally --height N or --lookup-height
to verify a receipt using the installed device's existing transport identity.
Only --lookup-height discloses the transaction hash to the authenticated archive.
The release goes under XDG_DATA_HOME, the unit under
XDG_CONFIG_HOME, and the Client retains custody and checkpoints under XDG_STATE_HOME.
For an already synchronized device, stop the matching follower with
systemctl --user stop novovm-native-client.service, then add both
--public-read-snapshot-height HEIGHT and --public-read-max-state-nodes LIMIT
to the installer command to serve that verified height in the same unit.
Add --plan to preview, or --stop-public-read to leave a persistent stop marker
and wait for the matching unit to exit. Repeat the same opt-in to resume.
A different release or modified unit requires an explicit cutover: review the
old unit, disable it with systemctl --user disable --now novovm-native-client.service,
remove only the reviewed unit file and reload the user manager before installing.
Keep the private XDG_DATA_HOME/NOVOVM/client-credentials directory with the
device's backups. The installer creates its owner-key on first install and
reuses it when opening the protected local transport identity. Restoring a
device requires both that credential and its original XDG_STATE_HOME state.
Preserve the local state and old release for recovery. Logout/boot availability
depends on the user's systemd session and the host's existing linger policy.
## NOVONET authenticated discovery bootstrap
Run the packaged novovm-native-client (novovm-native-client.exe on Windows)
with <bootstrap-config.json> run-discovery-bootstrap <config-sha256>. The JSON
requires chain_id, 32-byte genesis and protocol arrays, absolute library and
state_directory paths, library_sha256, and nameserver. For automatic UDP port
selection, omit bind and advertised_direct and configure approved HTTPS Iroh
relays. The signed locator then lists connected relays. For public UDP
publication, specify bind and advertised_direct with the same fixed IPv4 UDP
port. Use an existing dedicated private state directory and
the package's matching AOEM library. Windows uses the running account's DPAPI
and requires a directory ACL restricted to that account and administrators.
Linux uses the existing owner credential via CREDENTIALS_DIRECTORY and mode
0700 state. Preserve the directory and account across restarts. This role
accepts authenticated discovery and signed read referrals; it owns no voting
key, database, or read-query service. No listener is installed by default.

'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath "README.md")

  if ($windowsPackage) {
    @'
{
  "schema_version": 1,
  "config": "C:/ProgramData/NOVOVM/config/native-node.json",
  "account_name": "REVIEW_EXPLICIT_SERVICE_ACCOUNT"
}
'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath 'config/NOVOVMNativeNode.json.example')
    # The same public templates and package owner use platform paths. Unknown
    # identity/chain values remain deliberately unconfigured on both platforms.
    foreach ($template in Get-ChildItem -LiteralPath (Join-Path $packagePath 'config') -File) {
      $content = [IO.File]::ReadAllText($template.FullName).
        Replace('/opt/novovm/aoem/linux', 'C:/ProgramData/NOVOVM/releases/REVIEW_FIXED_RELEASE/aoem/windows').
        Replace('/opt/novovm', 'C:/ProgramData/NOVOVM/releases/REVIEW_FIXED_RELEASE').
        Replace('/etc/novonet-mailbox', 'C:/ProgramData/NOVOVM/Mailbox/config').
        Replace('/var/lib/novonet-mailbox', 'C:/ProgramData/NOVOVM/Mailbox/state').
        Replace('/etc/novovm', 'C:/ProgramData/NOVOVM/config').
        Replace('/var/lib/novovm-relay', 'C:/ProgramData/NOVOVM/Relay/state').
        Replace('/var/lib/novovm', 'C:/ProgramData/NOVOVM/Node/state').
        Replace('libaoem_ffi.so', 'aoem_ffi.dll')
      if ($template.Name -eq 'mailbox-node.json.example') {
        $content = $content.Replace('/Mailbox/config/transport.sealed', '/Mailbox/state/transport.sealed')
      }
      [IO.File]::WriteAllText($template.FullName, $content, [Text.UTF8Encoding]::new($false))
    }
    @'
# NOVOVM / NOVONET Unified Windows x64 Candidate

This is the SAME original packager, 11 Cargo binary contracts and verification
preflight used for the Linux candidate. It is not an installed/running fleet.
Verify release-manifest.json and CHECKSUMS.sha256 against independently pinned
hashes. Preserve the actual AOEM provenance; scalar/mixed-batch verification
qualification does not qualify every sidecar, signing, GPU, TPS or deployment.

The original Windows adapters are under resources/scripts/windows, including
their firewall module dependency. Packaging does not execute them, change a
firewall/service/task, create credentials, start a validator or activate genesis.
The relay installer only installs the original relay binary/firewall binding;
it is not a new process supervisor. The rendezvous SCM/user-session adapters
retain their original distinct ownership and custody requirements. Do not run
them against an existing installation without an approved exact upgrade plan.
For a new native APFL mailbox use install-novovm-rendezvous.ps1 with
-UserSession -Action Install -NativeMailboxListener and both verified binary
hashes. The adapter can prepare protected local custody before its first bind
and start the existing task with -Start. See docs/NOVOVM_RENDEZVOUS_ENTRY.md.

For an ordinary Windows device with a bundled issued profile, run
resources/scripts/windows/install-novovm-client.ps1 with the independently pinned
ReleaseManifestSha256. The installer verifies and copies the Client, runtime and
issued discovery profile and any listed locator files to the current user's LocalAppData. The task uses that
installed copy at logon and starts during installation. Packages assembled without
the issued profile can still take an explicit ProfilePath and ProfileSha256.
The Client keeps its local key and follows independently verified state.

All config examples remain unconfigured. Replace REVIEW_APPROVED_CHAIN_ID,
REVIEW_FIXED_RELEASE and full 1952-byte public-key-array placeholders with the
approved per-host configuration. Each machine needs its OWN protected transport
and validator keys, generated/inspected via original novovmctl native-identity
with explicit qualified --library and --library-sha256. NVPK0003 custody is tied
to purpose, chain and runtime account. Never copy another host's private key or
replace a live identity with a generated example. Old key/config versions reject.

Native transfers use the original NovoRUDP/APFL path; this package creates no
HTTP transaction listener. Do not enable another execution owner beside the
native configuration. No systemd unit is a Windows startup contract. The unified
lifecycle manifest stays services=[]; current SCM/task acceptance is separate.
The native node now exposes --service CONFIG --service-name NAME on Windows;
its SCM host selects only the original existing-state tick and drains the same
owners on stop. novovmctl lifecycle plans/inspects/installs that pinned native
node through the original Windows SCM, not a replacement daemon or sc wrapper.
The config/NOVOVMNativeNode.json.example descriptor is NOT executable as-is:
bind the approved native config, explicit runtime account and protected paths,
rename it to the exact service name plus .json and pin it in the original
deployment manifest. Install does not start the service. The descriptor
defaults to demand startup. Set "start_type": "automatic" explicitly for a
resident validator. SCM restarts the native existing-state entry after the
first and second consecutive failures (5 and 15 seconds), with no action
from the third failure and a one-day failure-counter reset interval. Windows
applies the recovery flag for reported service errors after the next boot.
Password-free built-in/virtual account creation is separate from the ability to
decrypt purpose materials: current-user DPAPI keys do not become service-account
keys. Existing named-account services require exact owner adoption. Windows
tasks, automatic upgrades, service logs and real SCM/custody acceptance are not
qualified by packaging or offline tests. No new common genesis, deployment key,
balance distribution, billing, service installation or launch is authorized.

Keep existing identities, protected policy, databases, signing history and NOVOCHAT
data. Windows local EXE authentication results do not qualify C/D installation
or A/B/C/D external routes/reconnect. B's services remain outside this package.
ML-DSA-65 identity authentication is not post-quantum key agreement.
## NOVONET authenticated discovery bootstrap
Run the packaged novovm-native-client (novovm-native-client.exe on Windows)
with <bootstrap-config.json> run-discovery-bootstrap <config-sha256>. The JSON
requires chain_id, 32-byte genesis and protocol arrays, absolute library and
state_directory paths, library_sha256, and nameserver. For automatic UDP port
selection, omit bind and advertised_direct and configure approved HTTPS Iroh
relays. The signed locator then lists connected relays. For public UDP
publication, specify bind and advertised_direct with the same fixed IPv4 UDP
port. Use an existing dedicated private state directory and
the package's matching AOEM library. Windows uses the running account's DPAPI
and requires a directory ACL restricted to that account and administrators.
Linux uses the existing owner credential via CREDENTIALS_DIRECTORY and mode
0700 state. Preserve the directory and account across restarts. This role
accepts authenticated discovery and signed read referrals; it owns no voting
key, database, or read-query service. No listener is installed by default.

'@ | Set-Content -NoNewline -Encoding ascii (Join-Path $packagePath 'README.md')
  }

  # Windows source checkouts may have CRLF. Linux env/unit files must not carry
  # a trailing CR into configuration values or a manually sourced START mode.
  foreach ($template in @(
      @(Get-ChildItem -LiteralPath (Join-Path $packagePath 'config') -File -Recurse) +
      @(Get-ChildItem -LiteralPath (Join-Path $packagePath 'systemd') -File -Recurse) +
      @(Get-ChildItem -LiteralPath (Join-Path $packagePath 'resources') -File -Recurse) +
      @(Get-ChildItem -LiteralPath (Join-Path $packagePath 'compatibility') -File -Recurse) +
      @(Get-Item -LiteralPath (Join-Path $packagePath 'README.md')))) {
    $content = [IO.File]::ReadAllText($template.FullName).Replace("`r`n", "`n")
    [IO.File]::WriteAllText($template.FullName, $content, [Text.UTF8Encoding]::new($false))
  }
  # Issuer bytes are already pinned. Keep them separate from template normalization.
  if ($clientJoinInputs.Count) {
    Set-ClientJoinInputs $packagePath $clientJoinInputs $executables['novovm-native-client'] $issuedProfilePin
  }
  # Only the outer inventory and manifest are self-referential. Runtime
  # distributions may carry their own checksum tables as regular artifacts.
  $outerInventory = Join-Path $packagePath 'CHECKSUMS.sha256'
  $outerManifest = Join-Path $packagePath 'release-manifest.json'
  $entries = Get-ChildItem -LiteralPath $packagePath -File -Recurse -Force |
    Where-Object { $_.FullName -notin @($outerInventory, $outerManifest) } |
    ForEach-Object {
      $relative = $_.FullName.Substring($packageRoot.Length).TrimStart([IO.Path]::DirectorySeparatorChar, [IO.Path]::AltDirectorySeparatorChar).Replace([IO.Path]::DirectorySeparatorChar, [char]'/')
      $hash = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
      [PSCustomObject]@{ path = $relative; sha256 = $hash; bytes = $_.Length }
    } | Sort-Object path
  Write-PackageInventory $packagePath $entries
  $endCommit = (git rev-parse HEAD).Trim()
  if ($LASTEXITCODE -ne 0 -or $endCommit -ne $commit) {
    throw "Source commit changed while packaging; existing package remains untouched."
  }
  $dirty = @(git status --porcelain=v1 --untracked-files=all)
  if ($LASTEXITCODE -ne 0 -or $dirty.Count -ne 0) {
    throw "Source worktree changed while packaging; existing package remains untouched."
  }
  $copiedAoem = Join-Path $packagePath "aoem/$platform/core/bin/$coreName"
  if ((Get-FileHash -LiteralPath $copiedAoem -Algorithm SHA256).Hash.ToLowerInvariant() -ne $actualAoemSha) {
    throw "Copied AOEM runtime differs from its validated source; existing package remains untouched."
  }
  $journalSchema = "novovm-product-delivery-journal/v1"
  $journalSource = Get-Content -Raw -LiteralPath (Join-Path $repo "crates\novovm-node\src\product_delivery_journal.rs")
  if (-not $journalSource.Contains($journalSchema)) {
    throw "Release manifest journal schema does not match the delivery-journal source."
  }
  [PSCustomObject]@{
    scope = $packageScope
    target = $Target
    git_commit = $commit
    release_source = $releaseSource
    generated_at_utc = [DateTime]::UtcNow.ToString("o")
    node_entry = "native_execution_tick/NOVOVM_NATIVE_EXECUTION_CONFIG"
    native_release_http_listener = $false
    native_node_service_contract = $nativeNodeServiceContract
    build_contracts = $buildContracts
    deployment = [PSCustomObject]@{
      schema_version = 1
      manifest_template = 'config/unified-node.json.example'
      manager = 'novovmctl lifecycle --deployment-manifest'
      services_configured = $false
      auto_start = $false
      new_chain_created = $false
      existing_services_modified = $false
      cross_version_upgrade_qualified = $false
      mailbox_owner_provisioned = $false
    }
    capabilities = [PSCustomObject]@{
      native_node_and_uca_spend = 'included_requires_approved_configuration_and_runtime_acceptance'
      mailbox_encrypted_object_custody = 'included_requires_existing_or_explicitly_provisioned_owner'
      relay_duplex_v2 = 'included_explicit_selection_no_legacy_fallback'
      full_stack_runtime_acceptance = 'not_performed_by_packaging'
      service_settlement_to_provider_uca = 'unavailable'
      general_content_replication_and_repair = 'unavailable'
      full_transport_and_consensus_mldsa = 'unavailable'
      business_proof_finality = 'unavailable'
    }
    aoem_runtime = [PSCustomObject]@{
      path = "aoem/$platform/core/bin/$coreName"
      sha256 = $actualAoemSha
      platform = $platformId
      isolated_package_input = ![string]::IsNullOrWhiteSpace($AoemPackageRoot)
      verification_qualified = $true
      verification_qualification_scope = $runtimeQualificationScope
      qualification_report = $runtimeQualificationReport
      signing_tested_by_preflight = $false
      keygen_tested_by_preflight = $false
      performance_qualified = $false
    }
    compatibility_tools = [PSCustomObject]@{
      active_validator_owner = $false
      delivery_journal_schema = $journalSchema
    }
    mixed_version_rolling_upgrade_supported = $false
    signed_evidence_included = $false
    note = "Generate signed runtime evidence after deployment; this build manifest is checksum-only."
    artifacts = $entries
  } | ConvertTo-Json -Depth 8 | Set-Content -Encoding utf8 $outerManifest
  Publish-LinuxPackage $repo $packagePath $destination -Replace:$Force
  Write-Host "Unified $platform artifacts assembled, not installed or started: $destination"
}
finally {
  $env:CARGO_TARGET_DIR=$priorTarget
  $env:CARGO_BUILD_BUILD_DIR=$priorBuild
  Pop-Location
}
