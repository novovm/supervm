# Isolated Wallet variant only. Never replace the UCA runtime or publish as release.
param([Parameter(Mandatory)][string]$Runtime,[Parameter(Mandatory)][string]$Params,[Parameter(Mandatory)][string]$OutDir,[switch]$ProfileK13,[switch]$Uca32,[switch]$Uca32SixResearch)
$ErrorActionPreference="Stop"
$PSNativeCommandUseErrorActionPreference=$true
$root=Split-Path $PSScriptRoot
$feature='k13-android-offline'
$pin='d76500ec128fd752837b2b6ab1866c4feac435c0567e36414f40f58441f206ce'
if($ProfileK13){$feature='k13-android-profile';$pin='d390f78f60708aa66cf46b7b359462af9ab7c12911e6692694bebdba3ae6645c'}
if($Uca32SixResearch){
 if($ProfileK13 -or $Uca32){throw 'Choose exactly one UCA32 suite'}
 $feature='k13-android-offline,k13-uca32-six-research'
 $pin='48003781731b7df836a1de53af21a913d7a7760814918f430cfe3817cdb1fbdf'
}elseif($Uca32){
 if($ProfileK13){throw 'UCA32 cannot use the temporary-account QA entry'}
 $feature='k13-android-offline,k13-uca32'
 $pin='e4e9642e681381da106f2ca12a3e048b1d7264a18ba639258efbf46dbacb6c20'
}
if((Get-FileHash $Runtime).Hash -ne $pin -or
   (Get-FileHash $Params).Hash -ne '76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876'){throw 'Unexpected K13 runtime or parameters'}
$stage=Join-Path $OutDir ([guid]::NewGuid().ToString('N'))
$aar="$stage/aar"
$assets=if($Uca32SixResearch){"$aar/assets/nov-k13-uca32-six-research"}elseif($Uca32){"$aar/assets/nov-k13-uca32"}else{"$aar/assets/nov-k13-offline"}
foreach($dir in @("$assets/params","$aar/jni/arm64-v8a","$stage/classes")){[void][IO.Directory]::CreateDirectory($dir)}
if(!$env:CARGO_TARGET_DIR){$env:CARGO_TARGET_DIR="$OutDir/target"}
cargo +1.100.1 rustc --offline --locked --manifest-path "$root/Cargo.toml" --release --target aarch64-linux-android -p novovm-wallet --features $feature --lib --crate-type cdylib
Copy-Item "$env:CARGO_TARGET_DIR/aarch64-linux-android/release/libnovovm_wallet.so" "$aar/jni/arm64-v8a/"
Copy-Item $Runtime "$assets/libaoem_ffi.so"
Copy-Item $Params "$assets/params/pasta-ipa-k13.params"
$source=Get-Content "$root/packages/wallet/android/org/novovm/wallet/WalletSdk.java" -Raw
$methods=Get-Content "$root/packages/wallet/android-k13/methods.java.inc" -Raw
if($Uca32 -or $Uca32SixResearch){$methods="    public static native boolean verifyK13OfflineProof(String runtimeDirectory, byte[] transaction, byte[] policy);`n"}
if($ProfileK13){$methods+="`n    public static native String lastK13Profile();`n    public static native void releaseK13Profile();`n"}
$source.Insert($source.LastIndexOf('}'),$methods) | Set-Content "$stage/WalletSdk.java" -Encoding utf8NoBOM
javac --release 8 -Xlint:-options -d "$stage/classes" "$stage/WalletSdk.java"
jar --create --file "$aar/classes.jar" -C "$stage/classes" .
'<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="org.novovm.wallet"><uses-sdk android:minSdkVersion="24"/></manifest>' | Set-Content "$aar/AndroidManifest.xml"
'-keep class org.novovm.wallet.WalletSdk { *; }' | Set-Content "$aar/proguard.txt"
$dest="$OutDir/novovm-wallet-k13-offline-arm64.aar"
if($ProfileK13){$dest="$OutDir/novovm-wallet-k13-profile-arm64.aar"}
if($Uca32SixResearch){$dest="$OutDir/novovm-wallet-k13-uca32-six-research-arm64.aar"}elseif($Uca32){$dest="$OutDir/novovm-wallet-k13-uca32-arm64.aar"}
jar --create --no-manifest --file $dest -C $aar .
Get-FileHash $dest
