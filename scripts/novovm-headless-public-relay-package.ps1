param(
  [string]$PackageDir = "artifacts\network-overlay-gate\novovm-public-relay-v0",
  [string]$BindAddr = "0.0.0.0:8443",
  [string]$NodeId = "public-relay-1",
  [string]$RelayMode = "wss-tls-public-relay",
  [switch]$Release
)

$ErrorActionPreference = "Stop"

$repo = Resolve-Path (Join-Path $PSScriptRoot "..")
Push-Location $repo
try {
  $cache=if(Test-Path 'D:/WEB3_AI/SUPERVM'){'D:/DevCache/NOVOVM/cargo/headless-relay'}else{Join-Path $repo 'target/headless-relay'}
  $profile=if($Release){'release'}else{'debug'}
  $saved=$env:CARGO_BUILD_BUILD_DIR
  try {
    $env:CARGO_BUILD_BUILD_DIR=$cache
    $flags=@('--locked','--target-dir',$cache)
    if($Release){$flags+='--release'}
    cargo build -q -p novovm-node --bin supervm-network-overlay-gate @flags
    if($LASTEXITCODE){throw 'Relay build failed'}
  } finally {$env:CARGO_BUILD_BUILD_DIR=$saved}
  $binary = Join-Path $cache "$profile/supervm-network-overlay-gate.exe"

  if (!(Test-Path $binary)) {
    throw "relay binary missing: $binary"
  }

  New-Item -ItemType Directory -Force -Path $PackageDir | Out-Null

  $env:NOVOVM_OVERLAY_GATE_MODE = "headless-public-relay-deploy-package-matrix"
  $env:NOVOVM_HEADLESS_RELAY_PACKAGE_DIR = $PackageDir
  $env:NOVOVM_HEADLESS_RELAY_BIND_ADDR = $BindAddr
  $env:NOVOVM_HEADLESS_RELAY_NODE_ID = $NodeId
  $env:NOVOVM_HEADLESS_RELAY_MODE = $RelayMode
  $env:NOVOVM_OVERLAY_GATE_REPORT_PATH = Join-Path $PackageDir "reports\headless-package-matrix.json"

  & $binary
  if($LASTEXITCODE -or !(Test-Path -LiteralPath $env:NOVOVM_OVERLAY_GATE_REPORT_PATH)){throw 'Relay matrix failed'}
  $published=Join-Path $PackageDir 'supervm-network-overlay-gate.exe'
  if((Get-FileHash -LiteralPath $published).Hash -ne (Get-FileHash -LiteralPath $binary).Hash){throw 'Relay binary mismatch'}
}
finally {
  Pop-Location
}
