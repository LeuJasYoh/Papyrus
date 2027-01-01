#requires -Version 7.0
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$scriptDir = $PSScriptRoot
$repoRoot = Split-Path -Parent $scriptDir
$cratesDir = Join-Path $repoRoot 'crates'
$manifestPath = Join-Path $repoRoot 'assets/brand/asset-manifest.json'
$assetsRoot = Join-Path $repoRoot 'assets/brand'

$script:failures = [System.Collections.Generic.List[string]]::new()
function Add-Failure {
    param([string]$Message)
    $script:failures.Add($Message)
}

if (-not (Test-Path -LiteralPath $cratesDir -PathType Container)) {
    Add-Failure "缺少 crates 目录：$cratesDir"
}

# 1. crates/**：禁止未登记的非代码资产文件落入 crate 源码目录。
$allowedNames = @('Cargo.toml', 'README.md', 'build.rs')
if (Test-Path -LiteralPath $cratesDir -PathType Container) {
    $allFiles = Get-ChildItem -LiteralPath $cratesDir -Recurse -File -Force
    foreach ($file in $allFiles) {
        if ($file.Extension -ieq '.rs' -or ($allowedNames -contains $file.Name)) {
            continue
        }
        $rel = [System.IO.Path]::GetRelativePath($repoRoot, $file.FullName)
        Add-Failure "crates 目录中存在未登记的非代码文件：$rel"
    }
}

# 2. 校验 assets/brand/asset-manifest.json 中的可分发资产与 SHA-256。
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    Add-Failure "缺少品牌资产清单：$manifestPath"
}
else {
    $manifest = Get-Content -LiteralPath $manifestPath -Encoding UTF8 -Raw | ConvertFrom-Json
    $entries = @($manifest.distributable_files)
    if ($entries.Count -eq 0) {
        Add-Failure "资产清单 distributable_files 为空：$manifestPath"
    }
    foreach ($entry in $entries) {
        $relPath = [string]$entry.path
        $expectedSize = [int64]$entry.bytes
        $expectedHash = ([string]$entry.sha256).ToLowerInvariant()
        $fullPath = Join-Path $assetsRoot $relPath
        if (-not (Test-Path -LiteralPath $fullPath -PathType Leaf)) {
            Add-Failure "资产缺失：assets/brand/$relPath"
            continue
        }
        $info = Get-Item -LiteralPath $fullPath
        if ($info.Length -ne $expectedSize) {
            Add-Failure "资产字节数不匹配：assets/brand/$relPath（期望 $expectedSize，实际 $($info.Length)）"
        }
        $actualHash = (Get-FileHash -LiteralPath $fullPath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actualHash -ne $expectedHash) {
            Add-Failure "资产 SHA-256 不匹配：assets/brand/$relPath"
        }
    }
}

& "$PSScriptRoot/stage_assets.ps1" -CheckOnly
& cargo test --locked --manifest-path "$repoRoot/Cargo.toml" -p papyrus-theme --lib
if ($LASTEXITCODE) {throw "Invalid theme packages"}
if ($script:failures.Count -gt 0) {
    Write-Error ("资产门禁检查失败（共 {0} 项）：`n - {1}" -f $script:failures.Count, ($script:failures -join "`n - "))
    exit 1
}

Write-Host "资产门禁通过：crates 非代码文件检查、$($entries.Count) 项品牌资产 SHA-256 校验均正常。"
exit 0
