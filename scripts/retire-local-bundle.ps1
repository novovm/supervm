param([Parameter(Mandatory)][string]$Current,[switch]$Apply)
$ErrorActionPreference='Stop'
if($env:OS -ne 'Windows_NT'){return}
$dir=Get-Item -LiteralPath $Current
$root=$dir.Parent.FullName
$aoem=$root -eq 'D:\WEB3_AI\AOEM\artifacts\ffi-bundles\fullmax\windows'
if(!$aoem -and $root -ne 'D:\WEB3_AI\SUPERVM\artifacts\product-overlay'){return}
$d=$dir
while($d){if($d.Attributes -band 1024){throw 'redirect'}; $d=$d.Parent}
$manifest=if($aoem){'manifest.json'}else{'release-manifest.json'}
function Read-ValidatedBundle($folder){
  $items=@(Get-ChildItem -LiteralPath $folder -Force -Recurse)
  if($items | Where-Object {($_.Attributes -band 1024) -or $_.Name -match '\.(dmp|log|sqlite|db|jsonl|etl)$|^(evidence|diagnostics|reports|state|logs)$'}){return}
  $m=Get-Content -LiteralPath "$folder\$manifest" -Raw -Encoding UTF8 | ConvertFrom-Json
  $map=@{}
  if($aoem){
    if($m.platform -ne 'windows' -or $m.validation.unified_compute_smoke -ne 'passed' -or !$m.proof_scope){return}
    foreach($prop in $m.artifacts.psobject.Properties){$map[$prop.Name]=$prop.Value.sha256}
  }else{
    if(!$m.scope -or !$m.target -or $m.client_profile_issuance -or $m.aoem_runtime.verification_qualified -ne $true){return}
    foreach($entry in $m.artifacts){$map[$entry.path]=$entry.sha256}
  }
  $files=@($items | Where-Object {!$_.PSIsContainer -and $_.FullName -notin @("$folder\$manifest","$folder\CHECKSUMS.sha256")})
  if(!$map.Count -or $files.Count -ne $map.Count){return}
  foreach($file in $files){
    $key=$file.FullName.Substring($folder.Length+1).Replace('\','/')
    if(!$map.ContainsKey($key) -or (Get-FileHash -LiteralPath $file.FullName).Hash -ne $map[$key]){return}
  }
  return $m
}
$new=Read-ValidatedBundle $dir.FullName
if(!$new){return}
foreach($old in Get-ChildItem -LiteralPath $root -Directory){
  if($old.Attributes -band 1024){continue}
  if($aoem){
    if($dir.Name -notmatch '^\d{8}-\d{6}$' -or $old.Name -notmatch '^\d{8}-\d{6}$' -or $old.Name -ge $dir.Name){continue}
  }elseif($old.Name -notmatch ('^'+[regex]::Escape($dir.Name)+'\.previous\.[a-f0-9]{32}$')){continue}
  $p=$old.FullName
  if((Resolve-Path -LiteralPath $p).Path -ne $p -or $old.Parent.FullName -ne $root){throw 'path'}
  if(!(Test-Path -LiteralPath "$p\$manifest")){continue}
  $prior=Read-ValidatedBundle $p
  if(!$prior){continue}
  if($aoem){
    if($prior.proof_scope -ne $new.proof_scope -or $prior.release_version -ne $new.release_version){continue}
  }elseif($prior.target -ne $new.target -or $prior.scope -ne $new.scope -or
    [datetimeoffset]$prior.generated_at_utc -ge [datetimeoffset]$new.generated_at_utc){continue}
  if(Get-CimInstance Win32_Process | Where-Object {$_.ProcessId -ne $PID -and ($_.ExecutablePath -like "$p\*" -or $_.CommandLine -like "*$p*")}){continue}
  if(Get-CimInstance Win32_Service | Where-Object {$_.PathName -like "*$p*"}){continue}
  $p
  if($Apply){
    $archive=Join-Path $root 'retired-manifests'
    [void][IO.Directory]::CreateDirectory($archive)
    if((Get-Item -LiteralPath $archive).Attributes -band 1024){throw 'redirect'}
    foreach($name in @($manifest,'CHECKSUMS.sha256')){
      [IO.File]::Copy("$p\$name","$archive\$($old.Name).$name",$false)
    }
    Remove-Item -LiteralPath $p -Recurse -Force
  }
}
