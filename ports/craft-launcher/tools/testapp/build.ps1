# Builds the test package (see the README beside this script).
#
#   ./ports/craft-launcher/tools/testapp/build.ps1
#
# The output is an unsigned HAP at entry/build/default/outputs/default/entry-default-unsigned.hap:
# a HarmonyOS package the launcher's download, checksum, staging and install path is tested
# against. It is not an ArtCraft app and ships in no release.

$ErrorActionPreference = 'Stop'

$TestRoot = Split-Path -Parent $PSScriptRoot
$DevEcoRoot = if ($env:DEVECO_HOME) { $env:DEVECO_HOME } else { 'C:\Program Files\Huawei\DevEco Studio' }
$SdkNative = Join-Path $DevEcoRoot 'sdk\default\openharmony\native'
$NodeRoot = Join-Path $DevEcoRoot 'tools\node'

if (-not (Test-Path (Join-Path $SdkNative 'llvm\bin\clang.exe'))) {
    throw "HarmonyOS native SDK not found: $SdkNative"
}

Add-Type @'
using System.Text;
using System.Runtime.InteropServices;
public static class ShortPathForTestApp {
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
  public static extern uint GetShortPathName(string longPath, StringBuilder shortPath, uint size);
}
'@
function ConvertTo-ShortPath([string]$Path) {
    $buffer = [System.Text.StringBuilder]::new(1024)
    $length = [ShortPathForTestApp]::GetShortPathName($Path, $buffer, 1024)
    if ($length -eq 0 -or $length -ge 1024) { throw "Could not resolve a no-space path for $Path" }
    return $buffer.ToString()
}

$env:DEVECO_SDK_HOME = Join-Path $DevEcoRoot 'sdk'
$env:HVIGOR_USER_HOME = Join-Path (Split-Path -Parent (Split-Path -Parent $TestRoot)) '.hvigor-cache'
$env:NODE_HOME = ConvertTo-ShortPath $NodeRoot
$env:PATH = "$($env:NODE_HOME);$env:PATH"

Push-Location $TestRoot
try {
    & (Join-Path $DevEcoRoot 'tools\hvigor\bin\hvigorw.bat') assembleHap --mode module -p product=default --no-daemon
    if ($LASTEXITCODE -ne 0) { throw "The test package's HAP build failed ($LASTEXITCODE)." }
} finally {
    Pop-Location
}

$output = Join-Path $TestRoot 'entry\build\default\outputs\default\entry-default-unsigned.hap'
if (-not (Test-Path $output)) { throw "No HAP at $output" }
Write-Host "test package  $output"
