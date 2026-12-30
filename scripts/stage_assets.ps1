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
