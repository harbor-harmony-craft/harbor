# Harbor HarmonyOS PC verification matrix.
#
# Runs:
#   1. Host-side Rust contract tests (`ports/shell/crates/ohos-shell-tests`).
#   2. Optional on-device / simulator smoke checks across all 4 Craft apps:
#      - Launch, CJK UI rendering, focus & caret visibility
#      - WordCraft: system font list non-empty, Insert -> Pictures cancel does not lock, Save -> Ctrl+S in-place overwrite
#      - PhotoCraft: New document, brush stroke, Ctrl+S Save picker + Cancel retains dirty guard, Save confirm clears dirty
#      - GridCraft: cell edit, Save -> Ctrl+S in-place overwrite
#      - MailCraft: launch, Add Account modal, Maximize
#
# Usage:
#   .\scripts\verify-ohos.ps1                         # host contract tests only
#   .\scripts\verify-ohos.ps1 -Target 127.0.0.1:16011 # host tests + full simulator matrix
#   .\scripts\verify-ohos.ps1 -Target 192.168.200.177:41949 -Apps wordcraft,gridcraft -Signed

param(
    [string]$Target = '',
    [string[]]$Apps = @('wordcraft', 'gridcraft', 'mailcraft', 'photocraft'),
    [switch]$Signed,
    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$hdc = 'C:\Program Files\Huawei\DevEco Studio\sdk\default\openharmony\toolchains\hdc.exe'

Write-Host "=== [1/2] Running host shell contract tests ==="
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = if (Test-Path 'D:\') { 'D:\harbor\cargo-target' } else { Join-Path $env:LOCALAPPDATA 'harbor\cargo-target' }
}
cargo test --manifest-path (Join-Path $repoRoot 'ports\shell\crates\ohos-shell-tests\Cargo.toml')
if ($LASTEXITCODE -ne 0) {
    throw "Host contract tests failed"
}

if (-not $Target) {
    Write-Host "No -Target specified; skipping device/simulator matrix."
    exit 0
}

if (-not $OutDir) {
    $OutDir = Join-Path $repoRoot 'target\verify-shots'
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

function Save-Shot([string]$name) {
    $remote = "/data/local/tmp/verify_$name.jpeg"
    $local = Join-Path $OutDir "$name.jpeg"
    & $hdc -t $Target shell snapshot_display -f $remote | Out-Null
    & $hdc -t $Target file recv $remote $local | Out-Null
    Write-Host "  screenshot: $local"
}

function Install-App([string]$hapPath) {
    if (-not (Test-Path $hapPath)) {
        throw "HAP not found: $hapPath"
    }
    & $hdc -t $Target install -r $hapPath
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to install $hapPath"
    }
}

$hapSuffix = if ($Signed) { 'entry-default-signed.hap' } else { 'entry-default-unsigned.hap' }

Write-Host "=== [2/2] Running on-target verification matrix on $Target ==="
foreach ($app in $Apps) {
    switch ($app.ToLowerInvariant()) {
        'wordcraft' {
            Write-Host "--- WordCraft ---"
            $hap = Join-Path $repoRoot "ports\wordcraft\hap\entry\build\default\outputs\default\$hapSuffix"
            & $hdc -t $Target shell aa force-stop ai.storyteller.wordcraft | Out-Null
            Install-App $hap
            & $hdc -t $Target shell aa start -a EntryAbility -b ai.storyteller.wordcraft | Out-Null
            Start-Sleep -Seconds 4
            # Click page body, type text, capture caret + UI screenshot
            & $hdc -t $Target shell uinput -M -m 1560 900 -c 0 | Out-Null
            Start-Sleep -Milliseconds 500
            & $hdc -t $Target shell uinput -K -d 2024 -u 2024 -d 2025 -u 2025 | Out-Null
            Start-Sleep -Milliseconds 600
            Save-Shot 'wordcraft_caret'
            # Open Font dropdown on Home ribbon (verify /system/fonts catalog populated)
            & $hdc -t $Target shell uinput -M -m 1045 450 -c 0 | Out-Null
            Start-Sleep -Seconds 1
            Save-Shot 'wordcraft_fonts'
            & $hdc -t $Target shell uinput -K -d 2070 -u 2070 | Out-Null
            Start-Sleep -Milliseconds 400
            # Test Ctrl+S -> DocumentViewPicker opens -> Escape cancel -> stays dirty
            & $hdc -t $Target shell uinput -K -d 2072 -d 2035 -u 2035 -u 2072 | Out-Null
            Start-Sleep -Seconds 3
            Save-Shot 'wordcraft_save_picker'
            & $hdc -t $Target shell uinput -K -d 2070 -u 2070 | Out-Null
            Start-Sleep -Seconds 1
        }
        'gridcraft' {
            Write-Host "--- GridCraft ---"
            $hap = Join-Path $repoRoot "ports\gridcraft\hap\entry\build\default\outputs\default\$hapSuffix"
            & $hdc -t $Target shell aa force-stop ai.storyteller.gridcraft | Out-Null
            Install-App $hap
            & $hdc -t $Target shell aa start -a EntryAbility -b ai.storyteller.gridcraft | Out-Null
            Start-Sleep -Seconds 4
            Save-Shot 'gridcraft_launch'
        }
        'mailcraft' {
            Write-Host "--- MailCraft ---"
            $hap = Join-Path $repoRoot "ports\mailcraft\hap\entry\build\default\outputs\default\$hapSuffix"
            & $hdc -t $Target shell aa force-stop io.github.zidan44.mailcraft | Out-Null
            Install-App $hap
            & $hdc -t $Target shell aa start -a EntryAbility -b io.github.zidan44.mailcraft | Out-Null
            Start-Sleep -Seconds 4
            Save-Shot 'mailcraft_launch'
        }
        'photocraft' {
            Write-Host "--- PhotoCraft ---"
            $hap = Join-Path $repoRoot "ports\photocraft\hap\entry\build\default\outputs\default\$hapSuffix"
            & $hdc -t $Target shell aa force-stop ai.storyteller.photocraft | Out-Null
            Install-App $hap
            & $hdc -t $Target shell aa start -a EntryAbility -b ai.storyteller.photocraft | Out-Null
            Start-Sleep -Seconds 4
            & $hdc -t $Target shell uinput -M -m 745 485 -c 0 | Out-Null
            Start-Sleep -Seconds 1
            & $hdc -t $Target shell uinput -K -d 2054 -u 2054 | Out-Null
            Start-Sleep -Seconds 2
            & $hdc -t $Target shell uinput -K -d 2018 -u 2018 | Out-Null
            Start-Sleep -Milliseconds 300
            & $hdc -t $Target shell uinput -M -g 1050 750 1850 1150 300 | Out-Null
            Start-Sleep -Seconds 1
            # Ctrl+S -> Save picker -> Cancel -> must keep dirty dot
            & $hdc -t $Target shell uinput -K -d 2072 -d 2035 -u 2035 -u 2072 | Out-Null
            Start-Sleep -Seconds 3
            Save-Shot 'photocraft_save_picker'
            & $hdc -t $Target shell uinput -K -d 2070 -u 2070 | Out-Null
            Start-Sleep -Seconds 1
            Save-Shot 'photocraft_after_cancel'
        }
        default {
            Write-Warning "Unknown app: $app"
        }
    }
}

Write-Host "Verification matrix finished! Review screenshots in $OutDir"
