# Runs the port's Rust tests.
#
#   ./ports/craft-launcher/scripts/test.ps1
#
# The launcher library is built against the two patches `build.ps1` applies to the upstream
# checkout (HarmonyOS system fonts and the HarmonyOS platform with its `.hap` package kind), so
# the tests need them applied too. This script applies the ones that are not applied yet, runs the
# tests, and reverses only those it applied, leaving the upstream checkout as it found it.

$ErrorActionPreference = 'Stop'

$PortRoot = Split-Path -Parent $PSScriptRoot
$ProjectRoot = Split-Path -Parent (Split-Path -Parent $PortRoot)
$UpstreamRoot = Join-Path $ProjectRoot 'upstream\craft-launcher'
if (-not (Test-Path (Join-Path $UpstreamRoot 'Cargo.toml'))) {
    throw "Upstream launcher not found at $UpstreamRoot. Run: git submodule update --init --recursive"
}
$Patches = Join-Path $PortRoot 'patches'
$Applied = @()

Push-Location $UpstreamRoot
try {
    if (Test-Path $Patches) {
        foreach ($Patch in Get-ChildItem $Patches -Filter '*.patch' | Sort-Object Name) {
            $patchPath = $Patch.FullName
            & git apply --reverse --check $patchPath 2>$null
            if ($LASTEXITCODE -eq 0) {
                Write-Host "patch already applied: $($Patch.Name)"
                continue
            }
            & git apply --check $patchPath 2>$null
            if ($LASTEXITCODE -ne 0) {
                throw "$($Patch.Name) does not apply to the upstream checkout: upstream changed that code. Update the patch, then test again."
            }
            & git apply $patchPath
            if ($LASTEXITCODE -ne 0) { throw "Could not apply $($Patch.Name)." }
            Write-Host "applied patch: $($Patch.Name)"
            $Applied += $patchPath
        }
    }

    $hostTargetDir = if (Test-Path 'D:\') { 'D:\harbor\cargo-target-craft-launcher-host' } else { Join-Path $ProjectRoot 'target\cargo\craft-launcher-host' }
    & cargo test -p artcraft-launcher-core --manifest-path (Join-Path $UpstreamRoot 'Cargo.toml') --target-dir $hostTargetDir
    if ($LASTEXITCODE -ne 0) { throw "artcraft-launcher-core tests failed ($LASTEXITCODE)." }

    # The OHOS port crate targets aarch64-unknown-linux-ohos (winit::platform::ohos), so verify test compilation on that target.
    if (-not $env:OHOS_NDK_HOME) {
        $devEco = if ($env:DEVECO_HOME) { $env:DEVECO_HOME } else { 'C:\Program Files\Huawei\DevEco Studio' }
        $ndk = Join-Path $devEco 'sdk\default\openharmony\native'
        if (Test-Path $ndk) { $env:OHOS_NDK_HOME = $ndk }
    }
    $ohosTargetDir = if (Test-Path 'D:\') { 'D:\harbor\cargo-target-craft-launcher' } else { Join-Path $ProjectRoot 'target\cargo\craft-launcher' }
    & cargo check --manifest-path (Join-Path $PortRoot 'rust\Cargo.toml') --target aarch64-unknown-linux-ohos --target-dir $ohosTargetDir --tests
    if ($LASTEXITCODE -ne 0) { throw "The launcher library's OHOS test compile check failed ($LASTEXITCODE)." }

    # The feed builder only reads the catalog, so it runs without the patches.
    & cargo test --manifest-path (Join-Path $PortRoot 'tools\feed\Cargo.toml') --target-dir $hostTargetDir
    if ($LASTEXITCODE -ne 0) { throw "The feed builder's tests failed ($LASTEXITCODE)." }
} finally {
    foreach ($patchPath in $Applied) {
        & git apply --reverse $patchPath 2>$null
        if ($LASTEXITCODE -eq 0) { Write-Host "reverted patch: $(Split-Path -Leaf $patchPath)" }
    }
    Pop-Location
}
