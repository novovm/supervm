#Requires -Version 7.4
# Offline hardware check. With -TssNet, use and delete a temporary PCP identity.
# No enrollment, machine-wide trust changes or disclosure of the per-device certificate.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$IntelCaDirectory,
    [Parameter(Mandatory)][string]$RevocationDirectory,
    [Parameter(Mandatory)][string]$OpenSsl,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$OpenSslSha256,
    [string]$TssNet
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![IO.Path]::IsPathFullyQualified($OpenSsl) -or
    (Get-FileHash -LiteralPath $OpenSsl -Algorithm SHA256).Hash -ne $OpenSslSha256) {
    throw 'Expected an explicitly pinned Windows OpenSSL 3 executable'
}
# Local check only. Use the operating system's TPM provider and the Microsoft
# TSS.NET 2.1.1 netcoreapp2.0 library. Only public EK material enters the
# credential creator. The fresh AIK and the response stay inside this host.
function Test-NovonetEkPossession([string]$Library, [Security.Cryptography.X509Certificates.X509Certificate2]$Certificate) {
    $pin = 'C423BBF2F92754FEE4248AF315B80497A1FF3F9B1A3454EBE1A3021AC53EE462'
    if (![IO.Path]::IsPathFullyQualified($Library)) { throw 'Absolute TSS.NET path required' }
    [byte[]]$image = [IO.File]::ReadAllBytes($Library)
    if ([Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($image)) -cne $pin) {
        throw 'Expected Microsoft.TSS 2.1.1 netcoreapp2.0'
    }
    if ('Tpm2Lib.TpmPublic' -as [type]) { throw 'Use a clean PowerShell process' }
    $assembly = [Reflection.Assembly]::Load($image)
    if ([Tpm2Lib.TpmPublic].Assembly -ne $assembly) { throw 'Unexpected TPM runtime' }

    $rsa = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPublicKey($Certificate)
    if (!$rsa) { throw 'Expected RSA endorsement certificate' }
    try { $public = $rsa.ExportParameters($false) } finally { $rsa.Dispose() }
    if ($public.Modulus.Length -ne 256 -or [Convert]::ToHexString($public.Exponent) -ne '010001') {
        throw 'Unsupported endorsement key template'
    }
    $sym = [Tpm2Lib.SymDefObject]::new('Aes', 128, 'Cfb')
    $parameters = [Tpm2Lib.RsaParms]::new($sym, [Tpm2Lib.NullAsymScheme]::new(), 2048, 0)
    $usage = [Tpm2Lib.ObjectAttr]'FixedTPM, FixedParent, SensitiveDataOrigin, AdminWithPolicy, Restricted, Decrypt'
    $ekPublic = [Tpm2Lib.TpmPublic]::new('Sha256', $usage, [byte[]]::new(0), $parameters,
        [Tpm2Lib.Tpm2bPublicKeyRsa]::new($public.Modulus))

    # PCP needs a name. Never open an existing key or allow overwriting one.
    $provider = [Security.Cryptography.CngProvider]::MicrosoftPlatformCryptoProvider
    $settings = [Security.Cryptography.CngKeyCreationParameters]::new()
    $settings.Provider = $provider
    $options = [Security.Cryptography.CngPropertyOptions]::None
    $settings.Parameters.Add([Security.Cryptography.CngProperty]::new(
        'PCP_KEY_USAGE_POLICY', [BitConverter]::GetBytes([int]8), $options)) # NCRYPT_PCP_IDENTITY_KEY
    $settings.Parameters.Add([Security.Cryptography.CngProperty]::new(
        'Length', [BitConverter]::GetBytes([int]2048), $options))
    $name = 'NOVONET-attest-' + [Guid]::NewGuid().ToString('N')
    $aik = [Security.Cryptography.CngKey]::Create([Security.Cryptography.CngAlgorithm]::Rsa, $name, $settings)
    try {
        if ($aik.Provider.Provider -cne $provider.Provider -or $aik.KeyName -cne $name) {
            throw 'Unexpected identity key provider or name'
        }
        $data = $aik.GetProperty('PCP_TPM12_IDBINDING', $options).GetValue()
        if ($data.Length -lt 3) { throw 'Missing TPM identity binding' }
        $size = [int]$data[0] * 256 + $data[1]
        if ($size -eq 0 -or 2 + $size -gt $data.Length) { throw 'Invalid TPM public area' }
        [byte[]]$raw = $data[0..($size + 1)]
        $pub = [Tpm2Lib.Marshaller]::FromTpmRepresentation[Tpm2Lib.Tpm2bPublic]($raw).publicArea
        $required = [Tpm2Lib.ObjectAttr]'FixedTPM, FixedParent, SensitiveDataOrigin, Restricted, Sign'
        if (($pub.objectAttributes -band $required) -ne $required -or
            ($pub.objectAttributes -band [Tpm2Lib.ObjectAttr]::Decrypt) -or
            $pub.type -ne [Tpm2Lib.TpmAlgId]::Rsa -or $pub.nameAlg -ne [Tpm2Lib.TpmAlgId]::Sha256) {
            throw 'Expected hardware-bound restricted TPM identity key'
        }
        $nonce = [Security.Cryptography.RandomNumberGenerator]::GetBytes(32)
        [byte[]]$answer = $null
        try {
            [byte[]]$wrapped = $null
            $blob = $ekPublic.CreateActivationCredentials($nonce, $pub.GetName(), [ref]$wrapped)
            if ($wrapped.Length -ne 256) { throw 'Invalid encrypted credential size' }
            # PCP expects TPM2B_ID_OBJECT and TPM2B_ENCRYPTED_SECRET (256 bytes).
            [byte[]]$message = $blob.GetTpm2BRepresentation() + [byte[]]@(1, 0) + $wrapped
            $property = 'PCP_TPM12_IDACTIVATION'
            $aik.SetProperty([Security.Cryptography.CngProperty]::new($property, $message, $options))
            $answer = $aik.GetProperty($property, $options).GetValue()
            if (![Security.Cryptography.CryptographicOperations]::FixedTimeEquals($answer, $nonce)) {
                throw 'TPM credential activation mismatch'
            }
        } finally {
            [Array]::Clear($nonce)
            if ($answer) { [Array]::Clear($answer) }
        }
    } finally {
        try { $aik.Delete() } finally { $aik.Dispose() }
    }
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
    $possession = $PSBoundParameters.ContainsKey('TssNet')
    if ($possession) { Test-NovonetEkPossession $TssNet $leaf }
    [pscustomobject]@{ certificate = 'verified'; platform = 'Intel OnDie'; possession_proved = $possession; voting_authorized = $false }
} finally {
    foreach ($file in @($root,$issuers,$crls)) { [IO.File]::Delete($file) }
    $tmp.Delete()
}
