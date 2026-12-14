param(
    [Parameter(Mandatory)][string]$NdkRoot,
    [Parameter(Mandatory)][string]$JdkRoot,
    [Parameter(Mandatory)][string]$OutputDir,
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$sdk = Split-Path -Parent $PSScriptRoot
$output = [IO.Path]::GetFullPath($OutputDir)
$tools = Join-Path $NdkRoot 'toolchains/llvm/prebuilt/windows-x86_64/bin'
$clang = (Get-Item -LiteralPath (Join-Path $tools 'aarch64-linux-android24-clang.cmd')).FullName
$javac = (Get-Item -LiteralPath (Join-Path $JdkRoot 'bin/javac.exe')).FullName
$jar = (Get-Item -LiteralPath (Join-Path $JdkRoot 'bin/jar.exe')).FullName
$target = 'aarch64-linux-android'
$cache = if (Test-Path 'D:/WEB3_AI/SUPERVM') { 'D:/DevCache/NOVOVM/cargo/mobile-uca-arm64' } else { Join-Path $sdk 'target/mobile-uca-arm64' }
$oldTarget = $env:CARGO_TARGET_DIR
$oldLinker = $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER
$oldBuild = $env:CARGO_BUILD_BUILD_DIR
try {
$env:CARGO_TARGET_DIR = $cache
$env:CARGO_BUILD_BUILD_DIR = $cache
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $clang
$cargoArgs = @('+1.100.1', 'rustc', '--locked', '--release', '--manifest-path',
    (Join-Path $sdk 'Cargo.toml'), '--target', $target, '--lib', '--crate-type', 'cdylib')
if ($Offline) { $cargoArgs += '--offline' }
& cargo @cargoArgs
if ($LASTEXITCODE -ne 0) { throw "Android Rust build failed: $LASTEXITCODE" }

$stage = Join-Path $output 'aar'
$classes = Join-Path $output 'classes'
$jni = Join-Path $stage 'jni/arm64-v8a'
foreach ($path in @($classes, $jni)) { [void][IO.Directory]::CreateDirectory($path) }
& $javac --release 8 -d $classes (Join-Path $PSScriptRoot 'src/org/novovm/uca/UcaSdk.java')
if ($LASTEXITCODE -ne 0) { throw "Java build failed: $LASTEXITCODE" }
& $jar --create --file (Join-Path $stage 'classes.jar') -C $classes org/novovm/uca/UcaSdk.class
if ($LASTEXITCODE -ne 0) { throw "classes.jar build failed: $LASTEXITCODE" }
Copy-Item -LiteralPath (Join-Path $env:CARGO_TARGET_DIR "$target/release/libnovovm_uca_sdk.so") -Destination $jni
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'AndroidManifest.xml') -Destination $stage
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'proguard.txt') -Destination $stage
$package = Join-Path $output 'novovm-uca-android-arm64-0.1.0.aar'
& $jar --create --no-manifest --file "$package.pending" -C $stage AndroidManifest.xml -C $stage classes.jar -C $stage jni -C $stage proguard.txt
if ($LASTEXITCODE -ne 0) { throw "AAR build failed: $LASTEXITCODE" }
& "$PSScriptRoot/verify-aar.ps1" $package (Join-Path $jni 'libnovovm_uca_sdk.so')
Get-FileHash -Algorithm SHA256 -LiteralPath $package
} finally {
    $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $oldLinker
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:CARGO_BUILD_BUILD_DIR = $oldBuild
}
