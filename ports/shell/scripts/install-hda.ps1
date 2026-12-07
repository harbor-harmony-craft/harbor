# Pushes an unsigned arm64 HAP to MOR-M1 and installs it autonomously via HDAssistant
# (`com.hdassistant.app/InstallerAbility` + `uinput`), optionally launching and screenshotting.
param(
    [Parameter(Mandatory = $true)][string]$HapPath,
    [Parameter(Mandatory = $true)][string]$BundleName,
    [string]$RemoteName = '',
    [string]$DeviceKey = '192.168.200.177:41949',
    [string]$ScreenshotOut = '',
    [switch]$VerifyLaunch
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path $HapPath)) {
    throw "HAP file not found: $HapPath"
}
if (-not $RemoteName) {
    $RemoteName = "$BundleName-arm64.hap"
}

$hdc = 'C:\Program Files\Huawei\DevEco Studio\sdk\default\openharmony\toolchains\hdc.exe'
$remoteDir = '/storage/media/100/local/files/Docs/Download'
$remotePath = "$remoteDir/$RemoteName"
$remoteUri = "file://docs/storage/Users/currentUser/Download/$RemoteName"

& $hdc tconn $DeviceKey | Out-Null

# Read pre-install updateTime (0 if not installed yet)
$prevDump = (& $hdc -t $DeviceKey shell "bm dump -n $BundleName 2>/dev/null | grep updateTime | head -n 1") -join "`n"
$prevTime = if ($prevDump -match '"updateTime"\s*:\s*(\d+)') { $Matches[1] } else { '' }

Write-Host "Sending $HapPath -> $remotePath ..."
& $hdc -t $DeviceKey file send $HapPath $remotePath
if ($LASTEXITCODE -ne 0) {
    throw "hdc file send failed"
}

Write-Host "Launching HDAssistant InstallerAbility for $BundleName ..."
& $hdc -t $DeviceKey shell "aa force-stop $BundleName; aa force-stop com.hdassistant.app" | Out-Null
Start-Sleep -Seconds 1
& $hdc -t $DeviceKey shell "aa start -b com.hdassistant.app -a InstallerAbility -A ohos.want.action.viewData -U '$remoteUri' -t 'openharmony.hap'"
if ($LASTEXITCODE -ne 0) {
    throw "Failed to start HDAssistant InstallerAbility"
}

Start-Sleep -Seconds 4
& $hdc -t $DeviceKey shell "uinput -M -m 1992 1600 -c 0" | Out-Null

$installed = $false
for ($i = 0; $i -lt 25; $i++) {
    Start-Sleep -Seconds 2
    $curDump = (& $hdc -t $DeviceKey shell "bm dump -n $BundleName 2>/dev/null | grep updateTime | head -n 1") -join "`n"
    $curTime = if ($curDump -match '"updateTime"\s*:\s*(\d+)') { $Matches[1] } else { '' }
    if ($curTime -and $curTime -ne $prevTime) {
        Write-Host "Installed $BundleName (updateTime=$curTime)"
        $installed = $true
        break
    }
}

& $hdc -t $DeviceKey shell "aa force-stop com.hdassistant.app" | Out-Null
& $hdc -t $DeviceKey shell "rm -f '$remotePath'" | Out-Null

if (-not $installed) {
    throw "Timed out waiting for HDAssistant to install $BundleName (prevTime='$prevTime')"
}

if ($VerifyLaunch) {
    & $hdc -t $DeviceKey shell "aa start -b $BundleName -a EntryAbility"
    Start-Sleep -Seconds 4
    if ($ScreenshotOut) {
        $snapRemote = '/data/local/tmp/harbor_verify.jpeg'
        & $hdc -t $DeviceKey shell "rm -f $snapRemote && snapshot_display -f $snapRemote" | Out-Null
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $ScreenshotOut) | Out-Null
        & $hdc -t $DeviceKey file recv $snapRemote $ScreenshotOut
    }
    Write-Host "--- HILOG ($BundleName) ---"
    & $hdc -t $DeviceKey shell "hilog -x | grep -E 'eframe-ohos|UI title fill|decor synced|display metrics' | tail -n 15"
    & $hdc -t $DeviceKey shell "aa force-stop $BundleName" | Out-Null
}
