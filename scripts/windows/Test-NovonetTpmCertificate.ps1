#Requires -Version 7.4
# Offline hardware provenance check only. No enrollment, key creation,
# machine-wide trust changes or disclosure of the per-device certificate.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$IntelCaDirectory,
    [Parameter(Mandatory)][string]$RevocationDirectory,
    [Parameter(Mandatory)][string]$OpenSsl,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$OpenSslSha256
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![IO.Path]::IsPathFullyQualified($OpenSsl) -or
    (Get-FileHash -LiteralPath $OpenSsl -Algorithm SHA256).Hash -ne $OpenSslSha256) {
    throw 'Expected an explicitly pinned Windows OpenSSL 3 executable'
}
$tpm = Get-Tpm
if (!$tpm.TpmPresent -or !$tpm.TpmReady -or $tpm.ManufacturerIdTxt.Trim() -ne 'INTC') {
    throw 'No ready Intel TPM'
}
$ek = Get-TpmEndorsementKeyInfo -HashAlgorithm SHA256
$matching = @($ek.ManufacturerCertificates | Where-Object {
    $raw = $_.PublicKey.EncodedKeyValue.RawData
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($raw)) -eq $ek.PublicKeyHash -and
        [Convert]::ToBase64String($raw) -ceq [Convert]::ToBase64String($ek.PublicKey.RawData)
})
if (!$ek.IsPresent -or $matching.Count -ne 1) { throw 'No unique matching EK certificate' }
$leaf = $matching[0]
$eku = $leaf.Extensions['2.5.29.37']
if (!$eku -or '2.23.133.8.1' -notin $eku.EnhancedKeyUsages.Value) { throw 'Missing TCG EK usage' }

# Platform Crypto Provider returns a certificate store handle. This property
# contains only public intermediate CAs, never an endorsement private key.
if (!('Novonet.PcpCaStore' -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Security.Cryptography.X509Certificates;
namespace Novonet {
    public static class PcpCaStore {
        [DllImport("ncrypt.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
        static extern int NCryptOpenStorageProvider(out IntPtr h, string name, int flags);
        [DllImport("ncrypt.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
        static extern int NCryptGetProperty(IntPtr h, string name, out IntPtr store, int len, out int used, int flags);
        [DllImport("ncrypt.dll")] static extern int NCryptFreeObject(IntPtr h);
        [DllImport("crypt32.dll")] static extern bool CertCloseStore(IntPtr s, int flags);
        public static X509Certificate2Collection Read() {
            if (NCryptOpenStorageProvider(out var h, "Microsoft Platform Crypto Provider", 0) != 0)
                throw new InvalidOperationException("PCP unavailable");
            try {
                if (NCryptGetProperty(h, "PCP_INTERMEDIATE_CA_EKCERT", out var s,
                    IntPtr.Size, out int used, 0) != 0 || used != IntPtr.Size || s == IntPtr.Zero)
                    throw new InvalidOperationException("Missing platform intermediates");
                try { using (var certs = new X509Store(s)) return certs.Certificates; }
                finally { CertCloseStore(s, 0); }
            } finally { NCryptFreeObject(h); }
        }
    }
}
"@
}
function ConvertTo-NovPublicPem([string]$Kind, [byte[]]$Bytes) {
    [Security.Cryptography.PemEncoding]::WriteString($Kind, $Bytes)
}
# This root is the Intel OnDie self-signed root from Microsoft's signed
# TrustedTpm.cab. Never trust all files in RootCA, which includes intermediates.
$anchor = [IO.File]::ReadAllBytes((Join-Path $IntelCaDirectory 'RootCA/OnDie_CA_RootCA_Certificate.cer'))
if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($anchor)) -ne
    'BEB40BB7507B33967226AA80E084749FBB6593893C642E818D682E9A8D07FC24') {
    throw 'Unrecognized Intel OnDie trust anchor'
}
$intermediates = @(
    foreach ($issuer in [Novonet.PcpCaStore]::Read()) {
        ConvertTo-NovPublicPem 'CERTIFICATE' $issuer.RawData
    }
    foreach ($issuer in Get-ChildItem -LiteralPath $IntelCaDirectory -Recurse -Filter '*.cer' -File) {
        ConvertTo-NovPublicPem 'CERTIFICATE' ([IO.File]::ReadAllBytes($issuer.FullName))
    }
)
$lists = @(foreach ($list in Get-ChildItem -LiteralPath $RevocationDirectory -File -Filter '*.crl') {
    ConvertTo-NovPublicPem 'X509 CRL' ([IO.File]::ReadAllBytes($list.FullName))
})
if (!$lists.Count) { throw 'A complete current manufacturer CRL set is required' }
$tmp = [IO.Directory]::CreateTempSubdirectory('novonet-ca-')
try {
    $root = Join-Path $tmp.FullName 'root.pem'
    $issuers = Join-Path $tmp.FullName 'ca.pem'
    $crls = Join-Path $tmp.FullName 'crls.pem'
    Set-Content -LiteralPath $root -Encoding ascii -Value (ConvertTo-NovPublicPem 'CERTIFICATE' $anchor)
    Set-Content -LiteralPath $issuers -Encoding ascii -Value $intermediates
    Set-Content -LiteralPath $crls -Encoding ascii -Value $lists
    # No OS trust-store fallback. Indirect CRLs are required by Intel CSME.
    $null = ConvertTo-NovPublicPem 'CERTIFICATE' $leaf.RawData | & $OpenSsl verify -no-CAfile -no-CApath -no-CAstore `
        -trusted $root -untrusted $issuers -CRLfile $crls -extended_crl -crl_check_all -auth_level 2 -x509_strict 2>&1
    if ($LASTEXITCODE -ne 0) { throw 'TPM certificate path or revocation verification failed' }
    [pscustomobject]@{ certificate = 'verified'; platform = 'Intel OnDie'; possession_proved = $false; voting_authorized = $false }
} finally {
    foreach ($file in @($root,$issuers,$crls)) { [IO.File]::Delete($file) }
    $tmp.Delete()
}
