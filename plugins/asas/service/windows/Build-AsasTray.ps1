# WinExe starts without a console, even when opened from Explorer.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
$csc = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
$dest = [IO.Directory]::CreateDirectory($OutputDirectory).FullName
$output = Join-Path $dest 'AsasTray.exe'
& $csc /nologo /noconfig /target:winexe /platform:x64 /optimize+ /codepage:65001 /warnaserror+ "/out:$output" /reference:System.dll /reference:System.Drawing.dll /reference:System.Windows.Forms.dll (Join-Path $PSScriptRoot 'AsasTray.cs')
if ($LASTEXITCODE) { throw "ASAS tray build failed ($LASTEXITCODE)" }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Start-AsasNativeRoute.ps1') -Destination $dest -Force
Get-FileHash -LiteralPath $output
