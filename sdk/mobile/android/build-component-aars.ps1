param(
    [Parameter(Mandatory)][string]$NdkRoot,
    [Parameter(Mandatory)][string]$JdkRoot,
    [Parameter(Mandatory)][string]$OutputDir,
    [string]$LinkedWalletProducer,
    [switch]$NovonetOnly,
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$sdk = Split-Path -Parent $PSScriptRoot
$output = [IO.Path]::GetFullPath($OutputDir)
$tools = Join-Path $NdkRoot 'toolchains/llvm/prebuilt/windows-x86_64/bin'
$cache = if (Test-Path 'D:/WEB3_AI/SUPERVM') { 'D:/DevCache/NOVOVM/cargo/mobile-wallet-components-arm64' } else { Join-Path $sdk 'target/mobile-wallet-components-arm64' }
$oldTarget = $env:CARGO_TARGET_DIR
$oldLinker = $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER
$oldBuild = $env:CARGO_BUILD_BUILD_DIR
try {
$env:CARGO_TARGET_DIR = $cache
$env:CARGO_BUILD_BUILD_DIR = $cache
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = (Get-Item -LiteralPath (Join-Path $tools 'aarch64-linux-android24-clang.cmd')).FullName
$javac = (Get-Item -LiteralPath (Join-Path $JdkRoot 'bin/javac.exe')).FullName
$jar = (Get-Item -LiteralPath (Join-Path $JdkRoot 'bin/jar.exe')).FullName
$target = 'aarch64-linux-android'
$components = @(
    @{ package='novovm-wallet'; dir='wallet'; java='org.novovm.wallet.WalletSdk'; library='libnovovm_wallet.so' },
    @{ package='novovm-wallet-cold'; dir='wallet-cold'; java='org.novovm.wallet.cold.ColdWalletSdk'; library='libnovovm_wallet_cold.so' }
)

if ($NovonetOnly) {
    $components = @(
        @{ package='novovm-novonet'; dir='novonet'; java='org.novovm.novonet.NovonetSdk'; library='libnovovm_novonet.so' }
    )
}
foreach ($item in $components) {
    $cargoArgs = @('+1.100.1','rustc','--locked','--release','--manifest-path',(Join-Path $sdk 'Cargo.toml'),
        '--target',$target,'-p',$item.package,'--lib','--crate-type','cdylib')
    if ($Offline) { $cargoArgs += '--offline' }
    & cargo @cargoArgs
    if ($LASTEXITCODE) { throw 'Rust component build failed' }
    $name = $item.java.Replace('.', '/')
    $namespace = $item.java.Substring(0, $item.java.LastIndexOf('.'))
    $stage = Join-Path $output "$($item.dir)/aar"
    $classes = Join-Path $output "$($item.dir)/classes"
    $jni = Join-Path $stage 'jni/arm64-v8a'
    foreach ($path in @($classes, $jni)) { [void][IO.Directory]::CreateDirectory($path) }

    $sources = @((Join-Path $sdk "packages/$($item.dir)/android/$name.java"))
    $entries = @('-C', $classes, "$name.class")
    $keep = @("-keep class $($item.java) { *; }")
    if ($item.dir -eq 'wallet') {
        $sources += Join-Path $sdk 'packages/wallet/android/org/novovm/wallet/AssetDisplay.java'
        foreach ($suffix in @('', '$Read', '$State')) {
            $entries += @('-C', $classes, "org/novovm/wallet/AssetDisplay$suffix.class")
        }
        $keep += '-keep class org.novovm.wallet.AssetDisplay** { *; }'
    }
    & $javac --release 8 -Xlint:-options -d $classes @sources
    if ($LASTEXITCODE) { throw 'Java compilation or JAR creation failed' }
    & $jar --create --file (Join-Path $stage 'classes.jar') @entries
    if ($LASTEXITCODE) { throw 'Java compilation or JAR creation failed' }
    Copy-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR "$target/release/$($item.library)") -Destination $jni
    Set-Content -LiteralPath (Join-Path $stage 'AndroidManifest.xml') -Encoding utf8 -Value @"
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="$namespace">
  <uses-sdk android:minSdkVersion="24" />
</manifest>
"@
    Set-Content -LiteralPath (Join-Path $stage 'proguard.txt') -Encoding utf8 -Value $keep
    $package = Join-Path $output "$($item.package)-android-arm64-0.1.0.aar"
    $walletAssets = @()
    if ($item.dir -eq 'wallet' -and $LinkedWalletProducer) {
        # Package only the pinned public circuit asset. No wallet or transaction inputs.
        $asset = 'assets/novovm/linked-v2-arm64.bin'
        $producer = (Get-Item -LiteralPath $LinkedWalletProducer).FullName
        & python -B (Join-Path $sdk '../../research/uca-account-payment/delivery/wallet_pack.py') $producer (Join-Path $stage $asset)
        if ($LASTEXITCODE) { throw 'Wallet proving asset generation failed' }
        $walletAssets = @('-C', $stage, $asset)
    }
    & $jar --create --no-manifest --file "$package.pending" -C $stage AndroidManifest.xml -C $stage classes.jar -C $stage jni -C $stage proguard.txt @walletAssets
    if ($LASTEXITCODE) { throw 'AAR creation failed' }
    & "$PSScriptRoot/verify-aar.ps1" $package (Join-Path $jni $item.library)
    Get-FileHash -Algorithm SHA256 -LiteralPath $package
}
} finally {
    $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $oldLinker
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:CARGO_BUILD_BUILD_DIR = $oldBuild
}
