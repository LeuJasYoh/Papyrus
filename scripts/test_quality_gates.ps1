#requires -Version 7.0
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$scriptDir = $PSScriptRoot
$repoRoot = Split-Path -Parent $scriptDir

. (Join-Path $scriptDir 'check_quality_gates.ps1') -AsLibrary

function New-StableMemorySample {
    return [pscustomobject]@{
        memory_bytes            = @(1..20 | ForEach-Object { 100000000 })
        peak_bytes              = @(1..20 | ForEach-Object { 110000000 })
        footprint_bytes         = @(1..20 | ForEach-Object { 90000000 })
        retained_old_views      = @(1..20 | ForEach-Object { 1 })
        retained_old_math_views = @(1..20 | ForEach-Object { 0 })
    }
}

function Assert-Throws {
    param(
        [Parameter(Mandatory)] [string] $Name,
        [Parameter(Mandatory)] [scriptblock] $Block
    )
    $threw = $false
    try {
        & $Block
    } catch {
        $threw = $true
    }
    if (-not $threw) {
        throw "Expected failure in test '$Name', but it succeeded"
    }
}

# 1. Stable baseline passes
Test-MemoryLeakGate -Sample (New-StableMemorySample)

# 2. Multiple retained old views rejected
$s = New-StableMemorySample
$s.retained_old_views[19] = 2
Assert-Throws -Name 'multiple_old_views_rejected' -Block { Test-MemoryLeakGate -Sample $s }

# 3. Late retained view growth rejected
$s = New-StableMemorySample
$s.retained_old_views = @(0..18 | ForEach-Object { 0 }) + @(1)
Assert-Throws -Name 'late_view_growth_rejected' -Block { Test-MemoryLeakGate -Sample $s }

# 4. Slow 4 KiB/round footprint growth rejected even with flat RSS/peak
$s = New-StableMemorySample
$s.footprint_bytes = @(0..19 | ForEach-Object { 90000000 + ($_ * 4096) })
Assert-Throws -Name 'slow_footprint_growth_rejected' -Block { Test-MemoryLeakGate -Sample $s }

# 5. Paused 1 MiB/round leak rejected (median drift > 2 MiB)
foreach ($key in @('memory_bytes', 'footprint_bytes')) {
    $s = New-StableMemorySample
    $s.$key = @(0..19 | ForEach-Object { 90000000 + (($_ - [int]($_ -ge 15)) * 1024 * 1024) })
    Assert-Throws -Name "paused_leak_${key}_rejected" -Block { Test-MemoryLeakGate -Sample $s }
}

# 6. Large > 16 MiB range rejected
$s = New-StableMemorySample
$s.footprint_bytes[19] += 17 * 1024 * 1024
Assert-Throws -Name 'large_footprint_range_rejected' -Block { Test-MemoryLeakGate -Sample $s }

# 7. Non-zero retained math views rejected
$s = New-StableMemorySample
$s.retained_old_math_views[12] = 1
Assert-Throws -Name 'retained_math_views_rejected' -Block { Test-MemoryLeakGate -Sample $s }

# 8. Opening 3-run median latency gate
if (-not (Test-OpeningLatencyGate -SamplesMs @(20, 20, 20))) { throw 'Expected [20,20,20] to pass' }
if (Test-OpeningLatencyGate -SamplesMs @(35, 35, 20)) { throw 'Expected [35,35,20] to fail' }
if (-not (Test-OpeningLatencyGate -SamplesMs @(40, 20, 20))) { throw 'Expected [40,20,20] to pass' }
foreach ($bad in @(@(), @(20), @(20, 20), @(20, 20, 20, 20))) {
    Assert-Throws -Name "opening_bad_len_$($bad.Count)" -Block {
        $null = Test-OpeningLatencyGate -SamplesMs $bad
    }
}

# 9. Copy glossary gate catches bad ellipsis, forbidden term, preferred term, placeholder mismatch
$glossary = Get-Content -LiteralPath (Join-Path $scriptDir 'copy_glossary.json') -Encoding utf8 -Raw | ConvertFrom-Json
$badCatalog = [pscustomobject]@{
    Zh = [ordered]@{
        BadEllipsis    = '打开...'
        BadPreferred   = '移到废纸篓'
        BadForbidden   = '一键打开 Vault'
        BadPlaceholder = '保存 {name}'
    }
    En = [ordered]@{
        BadEllipsis    = 'Open...'
        BadPreferred   = 'Move to Recycle Bin'
        BadForbidden   = 'Open Vault'
        BadPlaceholder = 'Save {file}'
    }
}
$found = @(Test-CopyEntries -Catalog $badCatalog -Glossary $glossary)
if ($found.Count -lt 5) {
    throw "Expected at least 5 violations from bad copy catalog, got $($found.Count): $($found -join '; ')"
}

# 10. Real Papyrus i18n catalog passes the glossary gate
Invoke-CopyGlossaryGate -RepoRoot $repoRoot

Write-Host '质量门禁自测全部通过（10/10 项：内存慢泄漏、视图驻留、3 次中位数耗时、双语文案术语）。'
exit 0
