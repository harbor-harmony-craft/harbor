# Rebuilds the shared OHOS dependency copies under `target/deps/` from pinned upstream revisions
# plus the minimal `.patch` files in `ports/shell/deps/patches/`. Uses content-aware syncing so
# unchanged files keep their mtimes and Cargo avoids full `winit`/`eframe` recompiles.
#
#   .\ports\shell\scripts\prepare-deps.ps1

$ErrorActionPreference = 'Stop'

$shellRoot = Split-Path -Parent $PSScriptRoot
$repoRoot = Split-Path -Parent (Split-Path -Parent $shellRoot)
$patches = Join-Path $shellRoot 'deps\patches'
$target = Join-Path $repoRoot 'target'
$deps = Join-Path $target 'deps'

$winitRev = 'a517b3846ee8457d84ee4975110bfda6797c44dc'      # storytold/winit (0.30.13 + IME work)
$ohosWinitBranch = 'feat-ohos-3x'                            # richerfu/winit: OHOS platform backend
$ohosWinitRev = 'a3b7acc155244ae2a8c66fdf9bbdeb403f52ff8d'   # pinned commit for deterministic patching
$abilityRev = 'c912c93d9a618f5a5b2e0c635bbe66604309c447'     # openharmony-ability 0.3.0
$glutinRev = '20d1c103172aa4025f02cc94ca16a3169bea789c'      # rust-windowing/glutin v0.32.3 (glutin-winit 0.5.0)
$nix026Rev = '08d8ba9fc3b5a0b9f6211bc286e6bf336b7c3463'      # nix-rust/nix v0.26.4 (serialport -> nix ^0.26)

function Get-Checkout([string]$url, [string]$rev, [string]$destination, [string]$label, [string]$branch = '') {
    if (Test-Path (Join-Path $destination '.git')) {
        Push-Location $destination
        $head = (git rev-parse HEAD 2>$null)
        if ($head -ne $rev) {
            git fetch --quiet origin 2>$null
            git checkout --quiet $rev
        }
        Pop-Location
        Write-Host "$label ready at $destination ($rev)"
        return
    }
    if (Test-Path $destination) { Remove-Item -Recurse -Force $destination }
    Write-Host "cloning $label ($rev)"
    if ($branch -ne '') {
        git clone --quiet --branch $branch $url $destination
    } else {
        git clone --quiet $url $destination
    }
    Push-Location $destination
    git checkout --quiet $rev
    Pop-Location
}

function Apply-Patch([string]$destination, [string]$patchName) {
    $patchFile = Join-Path $patches $patchName
    if (-not (Test-Path $patchFile)) {
        throw "missing patch file: $patchFile"
    }
    Push-Location $destination
    try {
        git init --quiet
        git apply --ignore-space-change --whitespace=nowarn $patchFile
        if ($LASTEXITCODE -ne 0) {
            throw "failed to apply $patchName in $destination"
        }
        Write-Host "  applied $patchName"
    } finally {
        Pop-Location
        Remove-Item -Recurse -Force (Join-Path $destination '.git') -ErrorAction SilentlyContinue
    }
}

# Copies only files whose byte content actually changed and removes deleted files, preserving mtimes
# on untouched files so Cargo incremental builds stay fast (~15s instead of ~4m).
function Sync-Tree([string]$src, [string]$dst) {
    if (-not (Test-Path $dst)) {
        New-Item -ItemType Directory -Force -Path $dst | Out-Null
    }
    $srcFull = (Resolve-Path $src).Path
    $dstFull = (Resolve-Path $dst).Path
    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)

    foreach ($file in (Get-ChildItem -Path $srcFull -Recurse -File)) {
        $rel = $file.FullName.Substring($srcFull.Length + 1)
        [void]$seen.Add($rel)
        $targetFile = Join-Path $dstFull $rel
        $needsCopy = $true
        if (Test-Path $targetFile) {
            $dstItem = Get-Item $targetFile
            if ($dstItem.Length -eq $file.Length) {
                $h1 = (Get-FileHash -Algorithm SHA256 -Path $file.FullName).Hash
                $h2 = (Get-FileHash -Algorithm SHA256 -Path $targetFile).Hash
                if ($h1 -eq $h2) {
                    $needsCopy = $false
                }
            }
        }
        if ($needsCopy) {
            $parent = Split-Path -Parent $targetFile
            if (-not (Test-Path $parent)) {
                New-Item -ItemType Directory -Force -Path $parent | Out-Null
            }
            Copy-Item -Path $file.FullName -Destination $targetFile -Force
        }
    }

    foreach ($existing in (Get-ChildItem -Path $dstFull -Recurse -File)) {
        $rel = $existing.FullName.Substring($dstFull.Length + 1)
        if (-not $seen.Contains($rel)) {
            Remove-Item -Path $existing.FullName -Force
        }
    }
}

# --- winit: storytold/winit 0.30.13 + richerfu/winit OHOS backend + minimal patches -----------------
$winitMerged = Join-Path $deps 'winit-merged'
$winitStage = Join-Path $deps '.winit-stage'
$winitFork = Join-Path $deps 'winit-storytold'
$ohosWinit = Join-Path $deps 'winit-ohos-backend'
Get-Checkout 'https://github.com/storytold/winit' $winitRev $winitFork 'winit (suite fork)'
Get-Checkout 'https://github.com/richerfu/winit' $ohosWinitRev $ohosWinit 'winit (OHOS backend)' $ohosWinitBranch

if (Test-Path $winitStage) { Remove-Item -Recurse -Force $winitStage }
Copy-Item -Recurse $winitFork $winitStage
Remove-Item -Recurse -Force (Join-Path $winitStage '.git') -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path (Join-Path $winitStage 'src\platform_impl\ohos') | Out-Null
Copy-Item (Join-Path $ohosWinit 'src\platform_impl\ohos\*') (Join-Path $winitStage 'src\platform_impl\ohos') -Force
Copy-Item (Join-Path $ohosWinit 'src\platform\ohos.rs') (Join-Path $winitStage 'src\platform\ohos.rs') -Force
Apply-Patch $winitStage 'winit-storytold-ohos.patch'
Apply-Patch $winitStage 'winit-ohos-backend.patch'
Sync-Tree $winitStage $winitMerged
Remove-Item -Recurse -Force $winitStage

# --- openharmony-ability 0.3.0 + focusable XComponent & native axis event patch ---------------------
$ability = Join-Path $deps 'ability-patched'
$abilityStage = Join-Path $deps '.ability-stage'
$abilityCheckout = if ($env:CARGO_HOME) {
    Join-Path $env:CARGO_HOME 'git\checkouts\openharmony-ability-7e6401132ac36172\c912c93'
} else {
    ''
}
if (Test-Path $abilityStage) { Remove-Item -Recurse -Force $abilityStage }
if ($abilityCheckout -ne '' -and (Test-Path $abilityCheckout)) {
    Copy-Item -Recurse $abilityCheckout $abilityStage
    Remove-Item -Recurse -Force (Join-Path $abilityStage '.git') -ErrorAction SilentlyContinue
} else {
    Get-Checkout 'https://github.com/harmony-contrib/openharmony-ability' $abilityRev $abilityStage 'openharmony-ability'
    Remove-Item -Recurse -Force (Join-Path $abilityStage '.git') -ErrorAction SilentlyContinue
}
Apply-Patch $abilityStage 'openharmony-ability.patch'
Sync-Tree $abilityStage $ability
Remove-Item -Recurse -Force $abilityStage

# --- glutin-winit 0.5.0 + OHOS free_unix guard (synced with glutin 0.32.3/build.rs) ----------------
$glutin = Join-Path $deps 'glutin-patched'
$glutinStage = Join-Path $deps '.glutin-stage'
$glutinUpstream = Join-Path $deps 'glutin-upstream'
Get-Checkout 'https://github.com/rust-windowing/glutin' $glutinRev $glutinUpstream 'glutin (glutin-winit 0.5.0)'
if (Test-Path $glutinStage) { Remove-Item -Recurse -Force $glutinStage }
Copy-Item -Recurse $glutinUpstream $glutinStage
Remove-Item -Recurse -Force (Join-Path $glutinStage '.git') -ErrorAction SilentlyContinue
Apply-Patch $glutinStage 'glutin-winit-ohos.patch'
Sync-Tree $glutinStage $glutin
Remove-Item -Recurse -Force $glutinStage

# --- nix 0.26.4 + OHOS musl-equivalent target_env guards (serialport) --------------------------------
$nix026 = Join-Path $deps 'nix-0.26-patched'
$nix026Stage = Join-Path $deps '.nix-0.26-stage'
$nix026Upstream = Join-Path $deps 'nix-0.26-upstream'
Get-Checkout 'https://github.com/nix-rust/nix' $nix026Rev $nix026Upstream 'nix 0.26.4'
if (Test-Path $nix026Stage) { Remove-Item -Recurse -Force $nix026Stage }
Copy-Item -Recurse $nix026Upstream $nix026Stage
Remove-Item -Recurse -Force (Join-Path $nix026Stage '.git') -ErrorAction SilentlyContinue
Apply-Patch $nix026Stage 'nix-0.26-ohos.patch'
Sync-Tree $nix026Stage $nix026
Remove-Item -Recurse -Force $nix026Stage

Write-Host 'ready: target/deps/{winit-merged,ability-patched,glutin-patched,nix-0.26-patched} (upstream + ports/shell/deps/patches)'
