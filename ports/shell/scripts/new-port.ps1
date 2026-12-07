# Scaffolds a new HarmonyOS port under `ports/<Id>/` using `ports/deckcraft` + `ports/shell/scripts/build-port.ps1`
# as templates while keeping `upstream/<Id>` 100% untouched.
param(
    [Parameter(Mandatory = $true)][string]$Id,
    [Parameter(Mandatory = $true)][string]$Name,
    [Parameter(Mandatory = $true)][string]$BundleName,
    [string]$ModuleStem = '',
    [string]$BaseUiScale = '1.25',
    [int]$BaseTitleBarPt = 32,
    [string]$Version = '0.20.0',
    [string]$OpenFilters = '',
    [string]$IconPath = ''
)

$ErrorActionPreference = 'Stop'

if (-not $ModuleStem) {
    $ModuleStem = ($Id -replace '[^a-zA-Z0-9]', '') + '_ohos'
}
$safePascal = ($Name -replace '[^a-zA-Z0-9]', '')
if (-not $safePascal) {
    $safePascal = 'App'
}

$shellRoot = Split-Path -Parent $PSScriptRoot
$portsRoot = Split-Path -Parent $shellRoot
$repoRoot = Split-Path -Parent $portsRoot
$dstPort = Join-Path $portsRoot $Id

if (Test-Path $dstPort) {
    throw "Port directory already exists: $dstPort"
}

Write-Host "Scaffolding port '$Id' ($Name, bundle=$BundleName, lib=lib$ModuleStem.so, baseUiScale=$BaseUiScale, bar=${BaseTitleBarPt}pt)..."

# Copy clean git-tracked skeleton from `ports/deckcraft`
Push-Location $repoRoot
$templateFiles = git ls-files ports/deckcraft
Pop-Location

foreach ($rel in $templateFiles) {
    if ($rel -eq 'ports/deckcraft/rust/Cargo.lock') {
        continue
    }
    $srcFile = Join-Path $repoRoot $rel
    $subRel = $rel.Substring('ports/deckcraft/'.Length)
    $subRel = $subRel -creplace 'libdeckcraft_ohos', "lib$ModuleStem"
    $subRel = $subRel -creplace 'DeckCraft\.ets', "$safePascal.ets"
    $dstFile = Join-Path $dstPort $subRel
    $dstDir = Split-Path -Parent $dstFile
    New-Item -ItemType Directory -Force -Path $dstDir | Out-Null
    Copy-Item $srcFile $dstFile -Force
}

$wrapper = @"
param(
    [switch]`$Sign,
    [switch]`$Device,
    [switch]`$Sim,
    [switch]`$Release = `$true
)
`$ErrorActionPreference = 'Stop'
& (Join-Path (Split-Path -Parent (Split-Path -Parent `$PSScriptRoot)) 'shell\scripts\build-port.ps1') -PortDir (Split-Path -Parent `$PSScriptRoot) -LibName '$ModuleStem' -Sign:`$Sign -Device:`$Device -Sim:`$Sim -Release:`$Release
"@
[System.IO.File]::WriteAllText((Join-Path $dstPort 'scripts\build.ps1'), $wrapper, [System.Text.UTF8Encoding]::new($false))

# Apply case-sensitive template replacements to all text config/code files.
$textExts = @('.ets', '.json', '.json5', '.ts', '.txt', '.toml', '.rs', '.ps1', '.gitignore')
$allDstFiles = Get-ChildItem -Recurse -File $dstPort | Where-Object {
    $textExts -contains $_.Extension -or $_.Name -eq '.gitignore' -or $_.Name -eq 'config.toml'
}

foreach ($f in $allDstFiles) {
    $raw = [System.IO.File]::ReadAllText($f.FullName)
    $updated = $raw
    $updated = $updated -creplace 'ai\.storyteller\.deckcraft', $BundleName
    $updated = $updated -creplace 'craft-i18n-deckcraft', "craft-i18n-$Id"
    $updated = $updated -creplace 'cargo-target-deckcraft', "cargo-target-$Id"
    $updated = $updated -creplace 'cargo-target-pdfcraft', "cargo-target-$Id"
    $updated = $updated -creplace 'craft-i18n-pdfcraft', "craft-i18n-$Id"
    $updated = $updated -creplace 'pdfcraft_ohos', $ModuleStem
    $updated = $updated -creplace 'deckcraft_ohos', $ModuleStem
    $updated = $updated -creplace 'DeckCraftAbility', "${safePascal}Ability"
    $updated = $updated -creplace 'DeckCraftPage', "${safePascal}Page"
    $updated = $updated -creplace 'pages/DeckCraft', "pages/$safePascal"
    $updated = $updated -creplace 'DeckCraft presentation editor', "$Name on HarmonyOS"
    $updated = $updated -creplace 'DeckCraft', $Name
    $updated = $updated -creplace 'deckcraft', $Id
    $updated = $updated -creplace 'PdfCraft', $Name
    $updated = $updated -creplace 'pdfcraft', $Id
    if ($updated -ne $raw) {
        [System.IO.File]::WriteAllText($f.FullName, $updated, [System.Text.UTF8Encoding]::new($false))
    }
}

# Set BaseUiScale and BaseTitleBarPt in EntryAbility.ets
$abilityPath = Join-Path $dstPort 'hap\entry\src\main\ets\entryability\EntryAbility.ets'
$abilitySrc = [System.IO.File]::ReadAllText($abilityPath)
$abilitySrc = $abilitySrc -creplace 'protected baseUiScale: number = [0-9.]+;', "protected baseUiScale: number = $BaseUiScale;"
$abilitySrc = $abilitySrc -creplace 'protected baseTitleBarPt: number = [0-9]+;', "protected baseTitleBarPt: number = $BaseTitleBarPt;"
[System.IO.File]::WriteAllText($abilityPath, $abilitySrc, [System.Text.UTF8Encoding]::new($false))

# Set Version in AppScope/app.json5
$appJsonPath = Join-Path $dstPort 'hap\AppScope\app.json5'
$appJson = [System.IO.File]::ReadAllText($appJsonPath)
$appJson = $appJson -creplace '"versionName":\s*"[^"]*"', "`"versionName`": `"$Version`""
[System.IO.File]::WriteAllText($appJsonPath, $appJson, [System.Text.UTF8Encoding]::new($false))

# Set custom OpenFilters in page ArkTS (default empty array to accept any file)
$pagePath = Join-Path $dstPort "hap\entry\src\main\ets\pages\$safePascal.ets"
$pageSrc = [System.IO.File]::ReadAllText($pagePath)
$filterExpr = if ($OpenFilters) { "openFileFilters: [$OpenFilters]" } else { "openFileFilters: []" }
$pageSrc = $pageSrc -creplace 'openFileFilters: \[[^\]]*\]', $filterExpr
[System.IO.File]::WriteAllText($pagePath, $pageSrc, [System.Text.UTF8Encoding]::new($false))

# Copy app icon PNG if supplied
if ($IconPath -and (Test-Path $IconPath)) {
    Copy-Item $IconPath (Join-Path $dstPort 'hap\AppScope\resources\base\media\app_icon.png') -Force
    Copy-Item $IconPath (Join-Path $dstPort 'hap\entry\src\main\resources\base\media\app_icon.png') -Force
}

# Install OHPM dependencies inside `hap/` (reuse @ohos-rs/ability from local cache).
$devEco = 'C:\Program Files\Huawei\DevEco Studio'
$env:PATH = "$devEco\tools\node;$env:PATH"
$ohpm = Join-Path $devEco 'tools\ohpm\bin\ohpm.bat'
if (Test-Path $ohpm) {
    $hapDir = Join-Path $dstPort 'hap'
    $entryDir = Join-Path $hapDir 'entry'
    Push-Location $hapDir
    & $ohpm install --all
    if ($LASTEXITCODE -ne 0) {
        Pop-Location
        throw "ohpm install failed in $hapDir"
    }
    Pop-Location
}

Write-Host "Scaffolded $dstPort successfully."
