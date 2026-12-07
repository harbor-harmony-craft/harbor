# Installs and starts the HarmonyOS launcher on a connected device (or the running simulator).
#
#   ./ports/craft-launcher/scripts/device.ps1                      # newest HAP, first device, clean install
#   ./ports/craft-launcher/scripts/device.ps1 -Target <serial>     # a specific device
#   ./ports/craft-launcher/scripts/device.ps1 -Hap path\to.hap     # a signed HAP built elsewhere
#   ./ports/craft-launcher/scripts/device.ps1 -KeepData -Log       # update in place, then show the app's log
#
# A real HarmonyOS PC needs developer mode and USB debugging on, and must accept this host's key.
# The HAP build is unsigned; a device that refuses it needs signing with that device's own debug
# profile (DevEco Studio's automatic signing, or HDAssistant), then pass the signed file with -Hap.

param(
    [string]$Target = '',
    [string]$Hap = '',
    [switch]$KeepData,
    [switch]$NoStart,
    [switch]$Log
)

$ErrorActionPreference = 'Stop'

$PortRoot = Split-Path -Parent $PSScriptRoot
$DevEcoRoot = if ($env:DEVECO_HOME) { $env:DEVECO_HOME } else { 'C:\Program Files\Huawei\DevEco Studio' }
$Hdc = if ($env:HDC) { $env:HDC } else { Join-Path $DevEcoRoot 'sdk\default\openharmony\toolchains\hdc.exe' }
if (-not (Test-Path $Hdc)) {
    $found = Get-Command hdc -ErrorAction SilentlyContinue
    if (-not $found) { throw 'hdc not found: set HDC or DEVECO_HOME.' }
    $Hdc = $found.Source
}

if (-not $Hap) {
    $outputs = Join-Path $PortRoot 'hap\entry\build\default\outputs\default'
    $Hap = Get-ChildItem $outputs -Filter '*.hap' -ErrorAction SilentlyContinue |
        Sort-Object @{ Expression = { if ($_.Name -match 'signed') { 1 } else { 0 } } }, LastWriteTime -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}
if (-not $Hap -or -not (Test-Path $Hap)) {
    throw 'No HAP found. Run ports/craft-launcher/scripts/build.ps1 first, or pass -Hap.'
}

$targets = @(& $Hdc list targets 2>&1 | Where-Object { $_ -match '\S' -and $_ -notmatch 'Empty' })
if (-not $Target) {
    # A real device (a serial, not the simulator's loopback port) wins over the simulator.
    $real = @($targets | Where-Object { $_ -notmatch '^127\.0\.0\.1:' })
    $Target = @($real + $targets) | Select-Object -First 1
}
if (-not $Target) {
    throw 'No device: turn on developer mode and USB debugging, accept this host, then check hdc list targets.'
}

Write-Host "device  $Target"
foreach ($property in 'const.product.model', 'const.product.software.version', 'const.ohos.apiversion') {
    $value = (& $Hdc -t $Target shell "param get $property" 2>&1) -join ' '
    Write-Host ("  {0,-34} {1}" -f $property, $value.Trim())
}
$abi = (& $Hdc -t $Target shell 'uname -m' 2>&1) -join ' '
Write-Host ("  {0,-34} {1}" -f 'abi', $abi.Trim())

Write-Host "hap     $Hap"
if (-not $KeepData) {
    & $Hdc -t $Target uninstall ai.storyteller.craftlauncher 2>&1 | ForEach-Object { Write-Host "  $_" }
}
$install = (& $Hdc -t $Target install $Hap 2>&1) -join "`n"
Write-Host $install
if ($install -notmatch 'success') {
    $udid = (& $Hdc -t $Target shell 'bm get --udid' 2>&1) -join ' '
    Write-Host "device udid: $($udid.Trim())"
    throw "Install failed. A device refuses an unsigned HAP: sign it for this device (DevEco Studio automatic signing, or HDAssistant) and pass the signed file with -Hap."
}

if (-not $NoStart) {
    & $Hdc -t $Target shell aa start -b ai.storyteller.craftlauncher -a EntryAbility 2>&1 | ForEach-Object { Write-Host "  $_" }
}

if ($Log) {
    Start-Sleep -Seconds 3
    & $Hdc -t $Target shell 'hilog -x' 2>&1 |
        Select-String -Pattern 'craft_launcher_ohos|Craft Launcher|harbor:|launcher window' |
        Select-Object -Last 20
}
