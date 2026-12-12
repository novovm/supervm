# Only launch the reviewed offline fixture. No install, account, or network operations.
param([Parameter(Mandatory)][string]$Serial, [Parameter(Mandatory)][string]$Evidence)
$ErrorActionPreference='Stop'
$remote='/data/local/tmp/nov-six-qa14'
$adb=(Get-Command adb.exe).Source
function Invoke-PhoneQA {
    $result=& $adb -s $Serial @args
    if($LASTEXITCODE){throw "adb error $LASTEXITCODE"}
    $result
}
if ((Invoke-PhoneQA shell getprop ro.product.model).Trim() -ne 'PKL110'){throw 'wrong device'}
if ((Invoke-PhoneQA shell "stat -c %a $remote").Trim() -ne '700'){throw 'expected private QA directory'}
if (Test-Path $Evidence){throw 'use a fresh evidence directory'}
$pins=@{
    'six-qa'='286e7fff8ad831e6f8f842e69f82586104b90a599e2db60898b85c856992e169'
    'libaoem_ffi.so'='48003781731b7df836a1de53af21a913d7a7760814918f430cfe3817cdb1fbdf'
    'six.frame'='8dd41eb0f0f1772aed1c69522315b477fef28da0803f7eaff41f4ea2002557f5'
    'pasta-ipa-k13.params'='76ebe6b75b5281cb1dcc2eb04888968573758672b521522f62abedf6366bb876'}
foreach($file in $pins.Keys){$pin=$pins[$file]; if((Invoke-PhoneQA shell "sha256sum $remote/$file").Split(' ')[0] -ne $pin){throw "pin $file"}};
if (@(Invoke-PhoneQA shell "ls -A $remote").Count -ne $pins.Count){throw 'unexpected files'}
New-Item -ItemType Directory -Path $Evidence | Out-Null
Invoke-PhoneQA shell "cd $remote && chmod 600 six.frame libaoem_ffi.so pasta-ipa-k13.params"
& $adb -s $Serial shell "cd $remote && ./six-qa 11" 1> "$Evidence/phoneB.log" 2> "$Evidence/memB.log"
if ($LASTEXITCODE){throw "offline test stopped $LASTEXITCODE"}
