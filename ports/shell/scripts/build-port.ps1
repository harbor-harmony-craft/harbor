# Shared build driver for all Harbor Craft app ports (`ports/<app>/scripts/build.ps1`).
#
#   .\ports\<app>\scripts\build.ps1                 # both ABIs, unsigned (simulator + device)
#   .\ports\<app>\scripts\build.ps1 -Sim            # x86_64 only, unsigned
#   .\ports\<app>\scripts\build.ps1 -Device         # arm64 only, unsigned (sideload / HDAssistant)
#   .\ports\<app>\scripts\build.ps1 -Sign -Device   # arm64 only, locally signed

param(
    [Parameter(Mandatory = $true)][string]$PortDir,
    [string]$UpstreamName = '',
    [string]$LibName = '',
    [switch]$Sign,
    [switch]$Device,
    [switch]$Sim,
    [switch]$Release = $true
)

$ErrorActionPreference = 'Stop'

$portRoot = (Resolve-Path $PortDir).Path
$id = Split-Path -Leaf $portRoot
$repoRoot = Split-Path -Parent (Split-Path -Parent $portRoot)
if (-not $UpstreamName) {
    $UpstreamName = $id
}
if (-not $LibName) {
    $LibName = "$($id.Replace('-', '_'))_ohos"
}

$hap = Join-Path $portRoot 'hap'
$rust = Join-Path $portRoot 'rust'
$upstreamRoot = Join-Path $repoRoot "upstream\$UpstreamName"

$devEco = if ($env:DEVECO_HOME) { $env:DEVECO_HOME } else { 'C:\Program Files\Huawei\DevEco Studio' }
if (-not (Test-Path $devEco)) {
    throw "DevEco Studio not found at $devEco"
}
$ndk = Join-Path $devEco 'sdk\default\openharmony\native'
$ndkShort = (cmd /c "for %I in (`"$ndk`") do @echo %~sI").Trim()
$ndkFwd = if ($ndkShort) { $ndkShort.Replace('\', '/') } else { $ndk.Replace('\', '/') }
$llvmBin = if ($ndkShort) { Join-Path $ndkShort 'llvm\bin' } else { Join-Path $ndk 'llvm\bin' }
$cmakeBin = Join-Path $ndk 'build-tools\cmake\bin'
$nodeDir = Join-Path $devEco 'tools\node'

$pathParts = @($llvmBin, $cmakeBin)
if (Test-Path $nodeDir) {
    $env:NODE_HOME = $nodeDir
    $pathParts += $nodeDir
}
$env:PATH = ($pathParts -join ';') + ";$env:PATH"

$tmpDir = if (Test-Path 'D:\') { 'D:\harbor\tmp' } else { Join-Path $repoRoot 'target\tmp' }
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$env:TMP = $tmpDir
$env:TEMP = $tmpDir
$env:OHOS_NDK_HOME = $ndk
$env:DEVECO_SDK_HOME = Join-Path $devEco 'sdk'
$env:CMAKE_GENERATOR = 'Ninja'
$env:CMAKE_TOOLCHAIN_FILE_aarch64_unknown_linux_ohos = "$ndkFwd/build/cmake/ohos.toolchain.cmake"
$env:CMAKE_TOOLCHAIN_FILE_x86_64_unknown_linux_ohos = "$ndkFwd/build/cmake/ohos.toolchain.cmake"
$env:CC_SHELL_ESCAPED_FLAGS = '1'
$env:HVIGOR_USER_HOME = Join-Path $repoRoot "target\hvigor\$id"
$env:PROJECT_CACHE = $env:HVIGOR_USER_HOME

$i18nDir = Join-Path $repoRoot "target\deps\craft-i18n-$id"
if (-not (Test-Path (Join-Path $i18nDir 'locales'))) {
    $i18nDir = Join-Path $repoRoot 'target\deps\craft-i18n'
}
if (Test-Path (Join-Path $i18nDir 'locales')) {
    $env:CRAFT_I18N_DIR = $i18nDir
}

$appJson5Path = Join-Path $hap 'AppScope\app.json5'
if (Test-Path $appJson5Path) {
    $appRawPre = Get-Content $appJson5Path -Raw
    if ($appRawPre -match '"versionName"\s*:\s*"([^"]+)"') {
        $env:HARBOR_APP_VERSION = $Matches[1]
    }
}

$cargoTargetDir = if ($env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR
} elseif (Test-Path 'D:\') {
    $dTarget = "D:\harbor\cargo-target-$id"
    New-Item -ItemType Directory -Force -Path $dTarget | Out-Null
    $dTarget
} else {
    $defaultTarget = Join-Path $repoRoot "target\cargo\$id"
    New-Item -ItemType Directory -Force -Path $defaultTarget | Out-Null
    $aclText = (icacls $defaultTarget 2>$null) -join "`n"
    if ($aclText -match 'Low Mandatory Level') {
        $fallback = Join-Path $env:LOCALAPPDATA "harbor\cargo-target-$id"
        New-Item -ItemType Directory -Force -Path $fallback | Out-Null
        $fallback
    } else {
        $defaultTarget
    }
}

$triples = if ($Device) {
    @('aarch64-unknown-linux-ohos')
} elseif ($Sim) {
    @('x86_64-unknown-linux-ohos')
} else {
    @('aarch64-unknown-linux-ohos', 'x86_64-unknown-linux-ohos')
}

$patchesDir = Join-Path $portRoot 'patches'
$patches = if ((Test-Path $patchesDir) -and (Test-Path $upstreamRoot)) {
    Get-ChildItem $patchesDir -Filter '*.patch' | Sort-Object Name | ForEach-Object { $_.FullName }
} else {
    @()
}

$appliedAny = $false
if ($patches.Count -gt 0) {
    Push-Location $upstreamRoot
    try {
        foreach ($p in $patches) {
            & git apply --reverse --ignore-whitespace --check $p 2>$null
            if ($LASTEXITCODE -eq 0) {
                $appliedAny = $true
                continue
            }
            & git apply --ignore-whitespace $p
            if ($LASTEXITCODE -ne 0) {
                throw "Failed to apply patch $p"
            }
            $appliedAny = $true
        }
    } catch {
        if ($appliedAny) {
            & git checkout -- . 2>$null
            & git clean -fd 2>$null
        }
        Pop-Location
        throw
    }
    Pop-Location
}

try {
    foreach ($triple in $triples) {
        Write-Host "building $id ($triple)"
        Push-Location $rust
        try {
            $clangTarget = if ($triple.StartsWith('aarch64')) { 'aarch64-linux-ohos' } else { 'x86_64-linux-ohos' }
            $ccKey = $triple.Replace('-', '_')
            $env:OHOS_CC = Join-Path $ndk 'llvm\bin\clang.exe'
            $env:OHOS_AR = Join-Path $ndk 'llvm\bin\llvm-ar.exe'
            Set-Item -Path "env:CC_$ccKey" -Value (Join-Path $ndk 'llvm\bin\clang.exe')
            Set-Item -Path "env:CXX_$ccKey" -Value (Join-Path $ndk 'llvm\bin\clang++.exe')
            Set-Item -Path "env:AR_$ccKey" -Value (Join-Path $ndk 'llvm\bin\llvm-ar.exe')
            $cFlags = "--target=$clangTarget --sysroot=$ndkFwd/sysroot"
            Set-Item -Path "env:CFLAGS_$ccKey" -Value $cFlags
            Set-Item -Path "env:CXXFLAGS_$ccKey" -Value $cFlags
            if ($Release) {
                cargo build --release --target $triple --target-dir $cargoTargetDir
                $profile = 'release'
            } else {
                cargo build --target $triple --target-dir $cargoTargetDir
                $profile = 'debug'
            }
            if ($LASTEXITCODE -ne 0) {
                throw "cargo build failed for $id ($triple, exit $LASTEXITCODE)"
            }
        } finally {
            Pop-Location
        }
        $abi = if ($triple.StartsWith('aarch64')) { 'arm64-v8a' } else { 'x86_64' }
        $abiDir = Join-Path $hap "entry\libs\$abi"
        New-Item -ItemType Directory -Force -Path $abiDir | Out-Null
        Copy-Item (Join-Path $cargoTargetDir "$triple\$profile\lib$LibName.so") (Join-Path $abiDir "lib$LibName.so") -Force
    }
} finally {
    if ($appliedAny) {
        Push-Location $upstreamRoot
        & git checkout -- . 2>$null
        & git clean -fd 2>$null
        Pop-Location
    }
}

if ($Device) {
    Remove-Item -Recurse -Force (Join-Path $hap 'entry\libs\x86_64') -ErrorAction SilentlyContinue
} elseif ($Sim) {
    Remove-Item -Recurse -Force (Join-Path $hap 'entry\libs\arm64-v8a') -ErrorAction SilentlyContinue
}

$shellArkts = Join-Path $repoRoot 'ports\shell\arkts'
$hapShellDir = Join-Path $hap 'entry\src\main\ets\shell'
New-Item -ItemType Directory -Force -Path $hapShellDir | Out-Null
Copy-Item (Join-Path $shellArkts 'ShellHost.ets') (Join-Path $hapShellDir 'ShellHost.ets') -Force
Copy-Item (Join-Path $shellArkts 'Index.d.ts') (Join-Path $hap "entry\src\main\cpp\types\lib$LibName\Index.d.ts") -Force

$appJson5Path = Join-Path $hap 'AppScope\app.json5'
$moduleJson5Path = Join-Path $hap 'entry\src\main\module.json5'
if ((Test-Path $appJson5Path) -and (Test-Path $moduleJson5Path)) {
    $appRaw = Get-Content $appJson5Path -Raw
    if ($appRaw -match '"versionName"\s*:\s*"([^"]+)"') {
        $ver = $Matches[1]
        $modRaw = Get-Content $moduleJson5Path -Raw
        $modUpdated = [regex]::Replace(
            $modRaw,
            '(\{\s*"name"\s*:\s*"harbor\.version"\s*,\s*"value"\s*:\s*")[^"]*("\s*\})',
            "`${1}$ver`${2}"
        )
        if ($modUpdated -ne $modRaw) {
            [System.IO.File]::WriteAllText($moduleJson5Path, $modUpdated, [System.Text.UTF8Encoding]::new($false))
        }
    }
}

$tracked = Join-Path $hap 'build-profile.json5'
$backup = Join-Path $hap 'build-profile.tracked.json5'
$signing = Join-Path $portRoot 'signing\build-profile.local.json5'
$swapped = $false
Push-Location $hap
try {
    if ($Sign -and (Test-Path $signing)) {
        Copy-Item $tracked $backup -Force
        Copy-Item $signing $tracked -Force
        $swapped = $true
    }
    Remove-Item -Recurse -Force (Join-Path $hap 'entry\build') -ErrorAction SilentlyContinue
    if (-not (Test-Path (Join-Path $hap 'entry\oh_modules\@ohos-rs'))) {
        & (Join-Path $devEco 'tools\ohpm\bin\ohpm.bat') install --all
        if ($LASTEXITCODE -ne 0) { throw "ohpm install failed for $id (exit $LASTEXITCODE)" }
    }
    & (Join-Path $devEco 'tools\hvigor\bin\hvigorw.bat') assembleHap --mode module -p product=default -p buildMode=release --no-daemon
    $hvigorExit = $LASTEXITCODE
} finally {
    if ($swapped -and (Test-Path $backup)) {
        Move-Item $backup $tracked -Force
    }
    Pop-Location
}

if ($hvigorExit -ne 0) {
    throw "hvigorw failed for $id (exit $hvigorExit)"
}
Write-Host "built: $(Join-Path $hap 'entry\build\default\outputs\default')"
