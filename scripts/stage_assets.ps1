#requires -Version 7.0
param([string]$Destination, [switch]$CheckOnly)
$ErrorActionPreference = 'Stop'
$root = Join-Path (Split-Path $PSScriptRoot) 'assets/fonts'
$manifest = Get-Content -Raw -LiteralPath "$root/manifest.json" | ConvertFrom-Json
$paths = @('manifest.json')
foreach ($entry in $manifest.files) {
    if ($entry.path -cnotmatch '^(jetbrains-mono/(JetBrainsMono-(Regular|Bold|Italic)\.ttf|OFL\.txt)|lxgw-wenkai/(LXGWWenKai-Regular\.ttf|OFL\.txt))$' -or $paths -contains $entry.path) {
        throw "Invalid font asset: $($entry.path)"
    }
    $paths += $entry.path
    $source = Join-Path $root $entry.path
    if ((Get-Item $source).Length -ne $entry.bytes -or (Get-FileHash $source).Hash -ne $entry.sha256) {
        throw "Font asset mismatch: $source"
    }
}
$actual = Get-ChildItem $root -Recurse -File -Force | ForEach-Object {
    [IO.Path]::GetRelativePath($root, $_.FullName).Replace('\','/')
}
if ($paths.Count -ne 7 -or (Compare-Object $paths $actual -CaseSensitive)) {
    throw 'Unexpected font asset inventory'
}
$themeRoot = Join-Path (Split-Path $PSScriptRoot) 'themes'
$themeIds = @('github', 'papyrus-tex-fd', 'papyrus-tex-fl', 'papyrus-tex-nd', 'papyrus-tex-nl', 'Vellum')
$themePaths = @($themeIds | ForEach-Object { "$_/theme.json" })
$ledger=Get-Content -LiteralPath (Join-Path (Split-Path $PSScriptRoot) 'docs/asset_ledger.md') -Raw -Encoding utf8
if ((Get-Item $themeRoot).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'linked theme root' }
$subdirs=Get-ChildItem -LiteralPath $themeRoot -Directory -Force
if (Compare-Object $themeIds $subdirs.Name -CaseSensitive) {throw 'unexpected theme directory'}
foreach ($folder in $subdirs) {
    if ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint) {throw "Theme link: $folder"}
    if (Get-ChildItem -LiteralPath $folder.FullName -Directory -Force) {throw "Nested theme folder: $folder"}
}
$inventory = Get-ChildItem -LiteralPath $themeRoot -Recurse -Force -File | ForEach-Object {
    if ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Theme link: $($_.FullName)" }
    [IO.Path]::GetRelativePath($themeRoot,$_.FullName).Replace('\','/')
}
if (Compare-Object $themePaths $inventory -CaseSensitive) { throw "Invalid theme inventory" }
foreach ($id in $themeIds) {
    $folder=Get-Item -LiteralPath "$themeRoot/$id"
    if ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Theme link: $id" }
    $digest=(Get-FileHash -LiteralPath "$themeRoot/$id/theme.json").Hash.ToLowerInvariant()
    if (!$ledger.Contains('| ' + [char]96 + "themes/$id/theme.json" + [char]96 + ' | ' + [char]96 + $digest + [char]96 + ' |')) {
        throw "Theme ledger hash mismatch: $id"
    }
    $json=Get-Content -LiteralPath "$themeRoot/$id/theme.json" -Raw -Encoding utf8 | ConvertFrom-Json -AsHashtable
    if ($json.id -cne $id -or $json.schemaVersion -ne 1) { throw "Invalid package: $id" }
}
$brandRoot = Join-Path (Split-Path $PSScriptRoot) 'assets/brand'
$documentIcon = 'papyrus-markdown.ico'
$brandManifest = Get-Content -Raw -LiteralPath "$brandRoot/asset-manifest.json" | ConvertFrom-Json
$iconEntries = @($brandManifest.distributable_files | Where-Object { $_.path -ceq $documentIcon })
if ($iconEntries.Count -ne 1) { throw 'Invalid Markdown document icon manifest entry' }
$iconEntry = $iconEntries[0]
$iconSource = Join-Path $brandRoot $documentIcon
if (!(Test-Path -LiteralPath $iconSource -PathType Leaf) -or
    ((Get-Item -LiteralPath $iconSource).Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    (Get-Item -LiteralPath $iconSource).Length -ne $iconEntry.bytes -or
    (Get-FileHash -LiteralPath $iconSource).Hash -ne $iconEntry.sha256) {
    throw 'Invalid Markdown document icon asset'
}
if ($CheckOnly) { return }
if (!$Destination) { throw 'Missing staging destination' }
foreach ($relative in $paths) {
    $target = Join-Path $Destination "assets/fonts/$relative"
    New-Item -ItemType Directory -Force -Path (Split-Path $target) | Out-Null
    $source = Join-Path $root $relative
    Copy-Item -LiteralPath $source -Destination $target
    if ((Get-FileHash $target).Hash -ne (Get-FileHash $source).Hash) {
        throw "Staging mismatch: $target"
    }
}

foreach ($relative in $themePaths) {
    $target = Join-Path $Destination "themes/$relative"
    New-Item -ItemType Directory -Force -Path (Split-Path $target) | Out-Null
    $source = Join-Path $themeRoot $relative
    Copy-Item -LiteralPath $source -Destination $target
    if ((Get-FileHash $target).Hash -ne (Get-FileHash $source).Hash) {
        throw "Theme staging mismatch: $target"
    }
}

$iconTarget = Join-Path $Destination "assets/brand/$documentIcon"
New-Item -ItemType Directory -Force -Path (Split-Path $iconTarget) | Out-Null
Copy-Item -LiteralPath $iconSource -Destination $iconTarget
if ((Get-FileHash -LiteralPath $iconTarget).Hash -ne $iconEntry.sha256) {
    throw "Staging mismatch: $iconTarget"
}
