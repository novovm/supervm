#Requires -Version 5.1
# Local host provisioning only. No service restarts, IP forwarding, firewall or UCA writes.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory,ParameterSetName='Runtime')][string]$InstallRuntimeFrom,
    [Parameter(Mandatory,ParameterSetName='Pair')][Parameter(Mandatory,ParameterSetName='Remove')]
    [ValidateSet('client','service')][string]$Role,
    [Parameter(Mandatory,ParameterSetName='Pair')][Parameter(Mandatory,ParameterSetName='Remove')]
    [string]$LocalPeer,
    [Parameter(Mandatory,ParameterSetName='Pair')][Parameter(Mandatory,ParameterSetName='Remove')]
    [string]$RemotePeer,
    [Parameter(Mandatory,ParameterSetName='Pair')][string]$ClientEndpoint,
    [Parameter(Mandatory,ParameterSetName='Pair')][string]$ServiceEndpoint,
    [Parameter(Mandatory,ParameterSetName='Remove')][switch]$Remove
)
$ErrorActionPreference = 'Stop'
if (![Environment]::Is64BitProcess -or $env:OS -ne 'Windows_NT') { throw 'Windows x64 required' }
$admin = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (!$admin.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Requires local administrator provisioning. Do not elevate Acode.' }
$root = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\Microsoft\Windows\CurrentVersion')
try { $base = $root.GetValue('ProgramFilesDir') } finally { $root.Dispose() }
if (!$base -or ![IO.Path]::IsPathRooted($base)) { throw 'Invalid Windows program directory' }
$policy = 'SOFTWARE\NOVONET\ASAS\VirtualNic\v1'
$expected = [ordered]@{
    'Wintun-LICENSE.txt' = '183ADAC21E7D96C508C8FD34D394B7B6708BC81564AD1BAD61AB66143A008CD2'
    'wintun.dll' = 'E5DA8447DC2C320EDC0FC52FA01885C103DE8C118481F683643CACC3220DAFCE'
}
function Confirm-AsasDriverFile([string]$File,[string]$Name) {
    $item = Get-Item -LiteralPath $File -Force
    if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash -ne $expected[$Name]) { throw "Unexpected $Name" }
    if ($Name -eq 'wintun.dll') {
        $sig = Get-AuthenticodeSignature -LiteralPath $File
        if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch '^CN=WireGuard LLC,') { throw 'Wintun signer check failed' }
    }
}
function ConvertTo-AsasHostNumber([string]$Ip) {
    $octets = [Net.IPAddress]::Parse($Ip).GetAddressBytes()
    if ($octets.Length -ne 4) { throw 'IPv4 required' }
    [Array]::Reverse($octets)
    [BitConverter]::ToUInt32($octets,0)
}
function Get-AsasEndpointNumber([string]$Endpoint) {
    if ($Endpoint -cnotmatch '^((?:10\.|172\.(?:1[6-9]|2[0-9]|3[01])\.|192\.168\.)[0-9.]+):([1-9][0-9]{0,4})$' -or
        [int]$Matches[2] -gt 65535 -or [Net.IPAddress]::Parse($Matches[1]).ToString() -cne $Matches[1]) { throw 'Expected a private IPv4 endpoint and nonzero port' }
    ConvertTo-AsasHostNumber $Matches[1]
}
if ($PSCmdlet.ParameterSetName -ne 'Runtime') {
    if ($LocalPeer -cnotmatch '^novovm-mldsa65:[0-9a-f]{64}$' -or $RemotePeer -cnotmatch '^novovm-mldsa65:[0-9a-f]{64}$' -or
        $LocalPeer -eq $RemotePeer) { throw 'Two distinct verified transport IDs required' }
    $slot = $Role.ToLowerInvariant()+'.'+$LocalPeer.Split(':')[1]+'.'+$RemotePeer.Split(':')[1]
    if ($Remove) {
        if ($PSCmdlet.ShouldProcess("local $Role policy",'Remove this pair only')) {
            $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($policy,$true)
            if ($key) { try { $key.DeleteValue($slot,$false) } finally { $key.Dispose() } }
        }
        return
    }
    $first = Get-AsasEndpointNumber $ClientEndpoint
    $second = Get-AsasEndpointNumber $ServiceEndpoint
    if (($first -band 3) -ne 1 -or $first+1 -ne $second) { throw 'Expected the two hosts of one private /30 in order' }
    $routes = @(Get-NetRoute -AddressFamily IPv4 -ErrorAction Stop)
    if (!$routes.Count) { throw 'Cannot verify local routes' }
    foreach ($row in $routes) {
        $ip,$bits = $row.DestinationPrefix.Split('/')
        if ([int]$bits -eq 0) { continue }
        $shift = 32 - [Math]::Min(30,[int]$bits)
        if (((ConvertTo-AsasHostNumber $ip) -shr $shift) -eq ($first -shr $shift)) { throw 'Virtual subnet overlaps a local route' }
    }
    $used = @(Get-NetUDPEndpoint -ErrorAction Stop)
    $bind = if ($Role -eq 'client') { $ClientEndpoint } else { $ServiceEndpoint }
    $localIp,$port = $bind.Split(':')
    if ($used | Where-Object { $_.LocalPort -eq [int]$port -and $_.LocalAddress -in @('0.0.0.0','::',$localIp) }) { throw 'Local port in use' }
} else {
    foreach ($name in $expected.Keys) { Confirm-AsasDriverFile (Join-Path $InstallRuntimeFrom $name) $name }
}
$target = $base
foreach ($segment in @('NOVONET','ASAS','Wintun','amd64')) {
    $target = Join-Path $target $segment
    if (!(Test-Path -LiteralPath $target)) {
        if ($PSCmdlet.ParameterSetName -ne 'Runtime') { throw 'Install the approved runtime first' }
        if (!$PSCmdlet.ShouldProcess($target,'Create runtime directory')) { return }
        [void][IO.Directory]::CreateDirectory($target)
    }
    $item = Get-Item -LiteralPath $target -Force
    if (!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unexpected runtime path' }
}
foreach ($name in $expected.Keys) {
    $file = Join-Path $target $name
    if (!(Test-Path -LiteralPath $file) -and $PSCmdlet.ParameterSetName -eq 'Runtime') {
        if (!$PSCmdlet.ShouldProcess($file,'Install verified runtime file')) { return }
        [IO.File]::Copy((Join-Path $InstallRuntimeFrom $name),$file,$false)
    }
    Confirm-AsasDriverFile $file $name
}
if ($PSCmdlet.ParameterSetName -eq 'Runtime') { return }
if ($PSCmdlet.ShouldProcess("local $Role policy",'Provision a single approved pair')) {
    $key = [Microsoft.Win32.Registry]::LocalMachine.CreateSubKey($policy)
    try {
        $record = "$ClientEndpoint $ServiceEndpoint"
        $old = $key.GetValue($slot)
        if ($null -ne $old -and $old -cne $record) { throw 'Existing pair differs. Review and remove explicitly before changing it.' }
        foreach ($name in $key.GetValueNames()) {
            if ($slot -eq $name) { continue }
            $other = [string]$key.GetValue($name)
            if ($other.Split(':')[0] -eq $ClientEndpoint.Split(':')[0]) { throw 'Another peer owns this subnet' }
        }
        if ($null -eq $old) { $key.SetValue($slot,$record,[Microsoft.Win32.RegistryValueKind]::String) }
        if ($key.GetValue($slot) -cne $record) { throw 'Policy verification failed' }
    } finally { $key.Dispose() }
}
