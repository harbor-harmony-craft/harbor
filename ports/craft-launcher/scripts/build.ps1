param(
    [switch]$Sign,
    [switch]$Device,
    [switch]$Sim,
    [switch]$Release = $true,
    [string]$FeedUrl = ''
)
$ErrorActionPreference = 'Stop'
if ($FeedUrl) {
    $env:HARBOR_FEED_URL = $FeedUrl
    Write-Host "craft-launcher feed: $FeedUrl"
}
& (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'shell\scripts\build-port.ps1') -PortDir (Split-Path -Parent $PSScriptRoot) -UpstreamName 'craft-launcher' -LibName 'craft_launcher_ohos' -Sign:$Sign -Device:$Device -Sim:$Sim -Release:$Release
