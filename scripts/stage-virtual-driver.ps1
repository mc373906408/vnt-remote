param([Parameter(Mandatory=$true)][string]$Destination)
$ErrorActionPreference='Stop'
# The packager may inherit PowerShell 7's module path when it starts Windows PowerShell.
foreach ($module in 'Utility', 'Archive', 'Security') {
    Import-Module (Join-Path $PSHOME "Modules/Microsoft.PowerShell.$module")
}
$driverDirectory = Join-Path $PSScriptRoot '../target/vdd-26.12.3'
$zip = Join-Path $driverDirectory 'driver.zip'
$hash = '9238068c6288e05445381e7bfb111d71e1a554d44f5f9293d5156d181c83c066'
New-Item -ItemType Directory -Force -Path $driverDirectory, $Destination | Out-Null
if (!(Test-Path -LiteralPath $zip) -or (Get-FileHash -LiteralPath $zip).Hash -ne $hash) {
    Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/26.12.3/VirtualDisplayDriver-x64.Driver.Only.zip' -OutFile $zip
}
if ((Get-FileHash -LiteralPath $zip).Hash -ne $hash) { throw 'Virtual display driver hash mismatch' }
Expand-Archive -LiteralPath $zip -DestinationPath $driverDirectory -Force
foreach ($name in 'MttVDD.inf','MttVDD.dll','MttVDD.cat') {
    $file = Get-ChildItem -Path $driverDirectory -Recurse -File -Filter $name | Select-Object -First 1
    if (!$file) {throw "Missing $name"}
    if ($name -eq 'MttVDD.cat') {
        $signature = Get-AuthenticodeSignature -LiteralPath $file.FullName
        if ($signature.Status -ne 'Valid') {throw 'Invalid virtual display driver signature'}
    }
    Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $Destination $name) -Force
}
