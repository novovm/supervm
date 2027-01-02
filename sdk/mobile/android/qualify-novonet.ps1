param(
    [Parameter(Mandatory)][string]$Aar,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$Sha256,
    [Parameter(Mandatory)][string]$AndroidSdk,
    [Parameter(Mandatory)][string]$JdkRoot,
    [Parameter(Mandatory)][string]$OutputDir
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ((Get-FileHash -LiteralPath $Aar).Hash -ne $Sha256) { throw 'AAR digest mismatch' }
$adb = Join-Path $AndroidSdk 'platform-tools/adb.exe'
$devices = @(& $adb devices | Where-Object { $_ -match '\sdevice$' })
if ($devices.Count -ne 1) { throw 'Connect exactly one authorized Android test device' }
$serial = ($devices[0] -split '\s+')[0]
function Invoke-NovonetDevice {
    $response = & $adb -s $serial @args
    if ($LASTEXITCODE) { throw 'ADB operation failed' }
    $response
}
$abi = Invoke-NovonetDevice shell getprop ro.product.cpu.abi
$api = Invoke-NovonetDevice shell getprop ro.build.version.sdk
if ($abi -ne 'arm64-v8a' -or [int]$api -lt 24) { throw 'Require ARM64 at API 24+' }
$out = (New-Item -ItemType Directory -Path $OutputDir).FullName
Add-Type -AssemblyName System.IO.Compression.FileSystem
$so = 'libnovovm_novonet.so'
$archive = [IO.Compression.ZipFile]::OpenRead((Get-Item -LiteralPath $Aar).FullName)
try {
    foreach ($entry in 'classes.jar',"jni/arm64-v8a/$so") {
        $files = @($archive.Entries | Where-Object FullName -CEQ $entry)
        if ($files.Count -ne 1) { throw "Unexpected AAR layout for $entry" }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($files[0], (Join-Path $out $files[0].Name))
    }
} finally { $archive.Dispose() }
$tools = Get-ChildItem (Join-Path $AndroidSdk 'build-tools') -Directory |
    Where-Object { $_.Name -match '^\d+\.\d+\.\d+$' } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
& "$JdkRoot/bin/javac.exe" --release 8 -Xlint:-options -cp "$out/classes.jar" -d $out "$PSScriptRoot/NovonetBridgeCheck.java"
if ($LASTEXITCODE) { throw 'javac failed' }
& "$JdkRoot/bin/java.exe" -cp "$($tools.FullName)/lib/d8.jar" com.android.tools.r8.D8 --min-api 24 --output "$out/check.jar" "$out/classes.jar" "$out/NovonetBridgeCheck.class"
if ($LASTEXITCODE) { throw 'D8 failed' }
$remote = Invoke-NovonetDevice shell mktemp -d /data/local/tmp/novonet-jni.XXXXXXXX
if ($remote -cnotmatch '^/data/local/tmp/novonet-jni\.[A-Za-z0-9]{8}$') { throw 'Invalid temporary directory' }
try {
    foreach ($file in $so,'check.jar') {
        Invoke-NovonetDevice push "$out/$file" "$remote/$file" | Out-Null
        $actual = (Invoke-NovonetDevice shell sha256sum "$remote/$file") -split '\s+'
        if ($actual[0] -ne (Get-FileHash "$out/$file").Hash) { throw "Mismatched device $file" }
        Invoke-NovonetDevice shell chmod 444 "$remote/$file"
    }
    $result = Invoke-NovonetDevice shell dalvikvm64 "-Djava.library.path=$remote" -cp "$remote/check.jar" NovonetBridgeCheck
    if (@($result) -cnotcontains 'NOVONET JNI verified') { throw 'No ART success receipt' }
} finally {
    Invoke-NovonetDevice shell rm -f "$remote/check.jar" "$remote/$so"
    Invoke-NovonetDevice shell rmdir $remote
}
[ordered]@{
    utc = [datetime]::UtcNow.ToString('o')
    aar = $Sha256
    native = (Get-FileHash "$out/$so").Hash
    abi = $abi
    api = [int]$api
    jni = 'NOVONET JNI verified'
    networkTested = $false
} | ConvertTo-Json | Tee-Object -FilePath "$out/receipt.json"
