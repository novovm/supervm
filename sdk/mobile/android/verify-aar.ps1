param([string]$Package,[string]$Library)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$pending="$Package.pending"
$zip=[IO.Compression.ZipFile]::OpenRead($pending)
try {
    foreach($name in @('AndroidManifest.xml','classes.jar','proguard.txt',"jni/arm64-v8a/$([IO.Path]::GetFileName($Library))")){
        $entries=@($zip.Entries | Where-Object FullName -eq $name)
        if($entries.Count -ne 1 -or !$entries[0].Length){throw "Invalid AAR entry $name"}
        $stream=$entries[0].Open()
        try {$hash=(Get-FileHash -InputStream $stream -Algorithm SHA256).Hash} finally {$stream.Dispose()}
        $source=Join-Path (Split-Path (Split-Path (Split-Path $Library))) $name
        if($hash -ne (Get-FileHash -LiteralPath $source).Hash){throw "AAR mismatch $name"}
    }
} finally {$zip.Dispose()}
if(Test-Path -LiteralPath $Package){
    if((Get-Item -LiteralPath $Package).Attributes -band 1024){throw 'Redirected AAR'}
    [IO.File]::Open($Package,'Open','Read','None').Dispose()
    [IO.File]::Replace($pending,$Package,[NullString]::Value)
}else{
    [IO.File]::Move($pending,$Package)
}
Get-FileHash -Algorithm SHA256 -LiteralPath $Library
if(Get-Command python -ErrorAction SilentlyContinue){
    & python -B "$PSScriptRoot/../../../scripts/verified_retention.py" aar (Split-Path $Package) (Split-Path $Package -Leaf)
}
# Remove only the verified staging copy, never the shared Cargo target.
if($Library -match '[\\/]aar[\\/]jni[\\/]arm64-v8a[\\/]libnovovm_(uca_sdk|wallet|wallet_cold)\.so$'){
    $d=Get-Item -LiteralPath $Library
    if($d.Attributes -band 1024){return}
    $d=$d.Directory
    while($d){if($d.Attributes -band 1024){return};$d=$d.Parent}
    if((Get-FileHash -LiteralPath $Library).Hash -eq $hash){Remove-Item -LiteralPath $Library}
}
