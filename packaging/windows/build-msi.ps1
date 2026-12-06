param(
    [Parameter(Mandatory)][string]$WixBin,
    [Parameter(Mandatory)][string]$AppExe,
    [Parameter(Mandatory)][string]$OutputDir,
    [string]$Version = '1.1.12'
)

$ErrorActionPreference = 'Stop'
$projectDir = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$WixBin = (Resolve-Path -LiteralPath $WixBin).Path
$AppExe = (Resolve-Path -LiteralPath $AppExe).Path
$OutputDir = (New-Item -ItemType Directory -Force $OutputDir).FullName
$tempDir = Join-Path ([IO.Path]::GetTempPath()) ('WaveLite-MSI-' + [guid]::NewGuid())
New-Item -ItemType Directory $tempDir | Out-Null

$licenseRtf = Join-Path $tempDir 'license.rtf'
$license = [IO.File]::ReadAllText((Join-Path $projectDir 'LICENSE'))
$escaped = $license.Replace('\', '\\').Replace('{', '\{').Replace('}', '\}')
$escaped = $escaped -replace '\r?\n', '\par '
[IO.File]::WriteAllText($licenseRtf, ('{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}\f0\fs20 ' + $escaped + '}'))

$object = Join-Path $tempDir 'WaveLite.wixobj'
$installer = Join-Path $OutputDir "Wave-Lite-$Version-win-x64.msi"
& (Join-Path $WixBin 'candle.exe') -nologo -arch x64 "-dVersion=$Version" "-dProjectDir=$projectDir" "-dAppExe=$AppExe" "-dLicenseRtf=$licenseRtf" -out $object (Join-Path $PSScriptRoot 'WaveLite.wxs')
if ($LASTEXITCODE -ne 0) { throw "WiX candle failed with exit code $LASTEXITCODE" }
& (Join-Path $WixBin 'light.exe') -nologo -ext WixUIExtension -spdb -out $installer $object
if ($LASTEXITCODE -ne 0) { throw "WiX light failed with exit code $LASTEXITCODE" }
Remove-Item -LiteralPath $licenseRtf, $object
Remove-Item -LiteralPath $tempDir
Get-Item -LiteralPath $installer
