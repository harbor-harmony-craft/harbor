param(
    [switch]$Sign,
    [switch]$Device,
    [switch]$Sim,
    [switch]$Release = $true
)
$ErrorActionPreference = 'Stop'
& (Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'shell\scripts\build-port.ps1') -PortDir (Split-Path -Parent $PSScriptRoot) -LibName 'materialcraft_ohos' -Sign:$Sign -Device:$Device -Sim:$Sim -Release:$Release