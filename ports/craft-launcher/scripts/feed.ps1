# Builds the Harbor feed from a directory of unsigned HarmonyOS packages.
#
#   ./ports/craft-launcher/scripts/feed.ps1 -Haps dist                 # writes harbor-feed.json
#   ./ports/craft-launcher/scripts/feed.ps1 -Haps dist -Out feed.json -BaseUrl https://github.com/me/...
#
# Every file named <app>-<version>-harmonyos-universal.hap becomes that app's newest build; every
# other catalog app is listed as having no HarmonyOS build yet. The feed carries the URL and
# SHA-256 the launcher verifies before it hands a package on, and no keys.

param(
    [Parameter(Mandatory = $true)][string]$Haps,
    [string]$BaseUrl = 'https://github.com/harbor-harmony-craft/harbor/releases/download/harbor-feed',
    [string]$Out = 'harbor-feed.json',
    # Per-app bundle overrides for a port whose HAP uses a different bundle id:
    #   -Bundle 'photocraft=org.craftsuite.harbortest'
    [string[]]$Bundle = @()
)

$ErrorActionPreference = 'Stop'

$PortRoot = Split-Path -Parent $PSScriptRoot
$FeedRoot = Join-Path $PortRoot 'tools\feed'
if (-not (Test-Path $Haps)) {
    throw "No such directory: $Haps"
}
$Haps = (Resolve-Path $Haps).Path
if (-not [System.IO.Path]::IsPathRooted($Out)) {
    $Out = Join-Path (Get-Location).Path $Out
}

Push-Location $PortRoot
try {
    $extra = @()
    foreach ($pair in $Bundle) { $extra += @('--bundle', $pair) }
    & cargo run --quiet --manifest-path (Join-Path $FeedRoot 'Cargo.toml') --release -- --dir $Haps --base-url $BaseUrl --out $Out @extra
    if ($LASTEXITCODE -ne 0) { throw "harbor-feed failed ($LASTEXITCODE)." }
} finally {
    Pop-Location
}
Write-Host "feed  $Out"
