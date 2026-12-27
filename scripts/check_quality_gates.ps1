#requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('All', 'Copy', 'Memory', 'Latency')]
    [string] $Mode = 'Copy',
    [string] $MemoryReport = '',
    [string] $LatencyReport = '',
    [double] $OpeningLimitMs = 33.0,
    [switch] $AsLibrary
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-NumericMedian {
    param([Parameter(Mandatory)][double[]] $Values)
    if ($Values.Count -eq 0) {
        throw 'Cannot compute median of empty sequence'
    }
    $sorted = @($Values | Sort-Object)
    $mid = [int][math]::Floor($sorted.Count / 2)
    if (($sorted.Count % 2) -eq 1) {
        return [double]$sorted[$mid]
    }
    return ([double]$sorted[$mid - 1] + [double]$sorted[$mid]) / 2.0
}

function Test-MemoryLeakGate {
    <#
    .SYNOPSIS
    Validates 20-round memory and retained-view samples against slow-leak,
    median-drift, range-spike, and view-retention thresholds.
    #>
    param([Parameter(Mandatory)] $Sample)

    $mib = 1024.0 * 1024.0
    $keys = @('memory_bytes', 'footprint_bytes')
    foreach ($key in $keys) {
        $series = @($Sample.$key | ForEach-Object { [double]$_ })
        if ($series.Count -ne 20) {
            throw "Memory gate failed: '$key' expected 20 samples, got $($series.Count)"
        }
        $tail = @($series[10..19])
        $strictlyIncreasing = $true
        for ($i = 0; $i -lt ($tail.Count - 1); $i++) {
            if ($tail[$i + 1] -le $tail[$i]) {
                $strictlyIncreasing = $false
                break
            }
        }
        if ($strictlyIncreasing) {
            throw "Memory gate failed: '$key' strictly increased across all final 10 rounds"
        }
        $minTail = ($tail | Measure-Object -Minimum).Minimum
        $maxTail = ($tail | Measure-Object -Maximum).Maximum
        if (($maxTail - $minTail) -gt (16.0 * $mib)) {
            throw ("Memory gate failed: '$key' tail range {0:N2} MiB exceeds 16 MiB" -f (($maxTail - $minTail) / $mib))
        }
        $firstHalfMedian = Get-NumericMedian -Values @($series[10..14])
        $secondHalfMedian = Get-NumericMedian -Values @($series[15..19])
        if (($secondHalfMedian - $firstHalfMedian) -gt (2.0 * $mib)) {
            throw ("Memory gate failed: '$key' median drift {0:N2} MiB exceeds 2 MiB" -f (($secondHalfMedian - $firstHalfMedian) / $mib))
        }
    }

    $peak = @($Sample.peak_bytes | ForEach-Object { [double]$_ })
    if ($peak.Count -ne 20) {
        throw "Memory gate failed: 'peak_bytes' expected 20 samples, got $($peak.Count)"
    }

    $retained = @($Sample.retained_old_views | ForEach-Object { [int]$_ })
    if ($retained.Count -ne 20) {
        throw "Memory gate failed: 'retained_old_views' expected 20 samples, got $($retained.Count)"
    }
    $maxRetained = ($retained | Measure-Object -Maximum).Maximum
    if ($maxRetained -gt 1) {
        throw "Memory gate failed: 'retained_old_views' exceeded 1 (max=$maxRetained)"
    }
    $baseline = $retained[10]
    for ($i = 10; $i -lt 20; $i++) {
        if ($retained[$i] -gt $baseline) {
            throw "Memory gate failed: 'retained_old_views' grew after round 10 ($($retained[$i]) > $baseline)"
        }
    }

    $retainedMath = @($Sample.retained_old_math_views | ForEach-Object { [int]$_ })
    if ($retainedMath.Count -ne 20) {
        throw "Memory gate failed: 'retained_old_math_views' expected 20 samples, got $($retainedMath.Count)"
    }
    foreach ($count in $retainedMath) {
        if ($count -ne 0) {
            throw "Memory gate failed: 'retained_old_math_views' must stay 0 (found $count)"
        }
    }
}

function Test-OpeningLatencyGate {
    <#
    .SYNOPSIS
    Enforces a 3-run median main-thread opening latency gate (default 33 ms).
    #>
    param(
        [Parameter(Mandatory)] [AllowEmptyCollection()] [double[]] $SamplesMs,
        [double] $LimitMs = 33.0
    )
    if ($SamplesMs.Count -ne 3) {
        throw "Opening latency gate requires exactly 3 samples, got $($SamplesMs.Count)"
    }
    $median = Get-NumericMedian -Values $SamplesMs
    return ($median -le $LimitMs)
}

function Test-TermPresent {
    param(
        [Parameter(Mandatory)] [string] $Term,
        [Parameter(Mandatory)] [string] $Text
    )
    if ([string]::IsNullOrEmpty($Term) -or [string]::IsNullOrEmpty($Text)) {
        return $false
    }
    if ($Term -match '^[A-Za-z0-9_.+-]+(?: [A-Za-z0-9_.+-]+)*$') {
        $escaped = [regex]::Escape($Term)
        return [regex]::IsMatch($Text, "(?<![A-Za-z0-9_/-])$escaped(?![A-Za-z0-9_/-])")
    }
    return $Text.Contains($Term, [System.StringComparison]::Ordinal)
}

function Get-Placeholders {
    param([string] $Text)
    $set = [System.Collections.Generic.SortedSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($m in [regex]::Matches($Text, '\{([A-Za-z0-9_]+)\}')) {
        $null = $set.Add($m.Groups[1].Value)
    }
    return @($set)
}

function Parse-I18nCatalog {
    param([Parameter(Mandatory)] [string] $I18nPath)
    $content = Get-Content -LiteralPath $I18nPath -Encoding utf8 -Raw
    $zhMatch = [regex]::Match($content, 'fn zh_hans\([^)]*\)[^{]*\{(?<body>[\s\S]*?)\n    \}\s*\n\s*fn en\(')
    $enMatch = [regex]::Match($content, 'fn en\([^)]*\)[^{]*\{(?<body>[\s\S]*?)\n    \}\s*\n\}')
    if (-not $zhMatch.Success -or -not $enMatch.Success) {
        throw "Unable to locate zh_hans/en tables in $I18nPath"
    }

    $parseArms = {
        param([string] $Body)
        $map = [ordered]@{}
        foreach ($m in [regex]::Matches($Body, 'MsgKey::(?<key>\w+)\s*=>\s*"(?<val>(?:\\.|[^"\\])*)"')) {
            $unescaped = [regex]::Unescape($m.Groups['val'].Value)
            $map[$m.Groups['key'].Value] = $unescaped
        }
        return $map
    }

    return [pscustomobject]@{
        Zh = & $parseArms $zhMatch.Groups['body'].Value
        En = & $parseArms $enMatch.Groups['body'].Value
    }
}

function Test-CopyEntries {
    param(
        [Parameter(Mandatory)] $Catalog,
        [Parameter(Mandatory)] $Glossary
    )
    $violations = [System.Collections.Generic.List[string]]::new()
    $allowlist = @($Glossary.allowlist_keys)

    $allKeys = [System.Collections.Generic.SortedSet[string]]::new([System.StringComparer]::Ordinal)
    foreach ($k in $Catalog.Zh.Keys) { $null = $allKeys.Add($k) }
    foreach ($k in $Catalog.En.Keys) { $null = $allKeys.Add($k) }

    foreach ($key in $allKeys) {
        if ($allowlist -contains $key) { continue }
        $hasZh = $Catalog.Zh.Contains($key)
        $hasEn = $Catalog.En.Contains($key)
        if (-not $hasZh -or -not $hasEn) {
            $violations.Add("${key}: missing locale translation (zh=$hasZh, en=$hasEn)")
            continue
        }
        $zh = [string]$Catalog.Zh[$key]
        $en = [string]$Catalog.En[$key]

        if ([string]::IsNullOrWhiteSpace($zh) -or [string]::IsNullOrWhiteSpace($en)) {
            $violations.Add("${key}: empty translation")
            continue
        }

        # Ellipsis hygiene: prefer single Unicode ellipsis (…) over ... or ……
        if ($zh -match '……|\.{3,}') {
            $violations.Add("${key} [zh]: use Unicode ellipsis '…' instead of '...' or '……' in '$zh'")
        }
        if ($en -match '\.{3,}') {
            $violations.Add("${key} [en]: use Unicode ellipsis '…' instead of '...' in '$en'")
        }

        # Placeholder parity
        $zhPh = (Get-Placeholders -Text $zh) -join ','
        $enPh = (Get-Placeholders -Text $en) -join ','
        if ($zhPh -ne $enPh) {
            $violations.Add("${key}: placeholder mismatch zh=[$zhPh] vs en=[$enPh]")
        }

        # Preferred Chinese terminology (substring match)
        foreach ($prop in $Glossary.preferred_zh.PSObject.Properties) {
            $preferred = $prop.Name
            foreach ($deprecated in @($prop.Value)) {
                if (Test-TermPresent -Term $deprecated -Text $zh) {
                    $violations.Add("${key} [zh]: prefer '$preferred' instead of '$deprecated' in '$zh'")
                }
            }
        }

        # Exact-label Chinese terminology (e.g. standalone button "好" -> "确定")
        if ($null -ne $Glossary.PSObject.Properties['exact_preferred_zh']) {
            foreach ($prop in $Glossary.exact_preferred_zh.PSObject.Properties) {
                $preferred = $prop.Name
                foreach ($deprecated in @($prop.Value)) {
                    if ($zh -ceq $deprecated) {
                        $violations.Add("${key} [zh]: prefer exact label '$preferred' instead of '$deprecated'")
                    }
                }
            }
        }

        # Forbidden terms
        foreach ($term in @($Glossary.forbidden_zh)) {
            if (Test-TermPresent -Term $term -Text $zh) {
                $violations.Add("${key} [zh]: forbidden term '$term' in '$zh'")
            }
        }
        foreach ($term in @($Glossary.forbidden_en)) {
            if (Test-TermPresent -Term $term -Text $en) {
                $violations.Add("${key} [en]: forbidden term '$term' in '$en'")
            }
        }
    }
    return @($violations)
}

function Invoke-CopyGlossaryGate {
    param(
        [Parameter(Mandatory)] [string] $RepoRoot
    )
    $glossaryPath = Join-Path $RepoRoot 'scripts/copy_glossary.json'
    $i18nPath = Join-Path $RepoRoot 'crates/papyrus-commands/src/i18n.rs'
    $glossary = Get-Content -LiteralPath $glossaryPath -Encoding utf8 -Raw | ConvertFrom-Json
    $catalog = Parse-I18nCatalog -I18nPath $i18nPath
    $violations = @(Test-CopyEntries -Catalog $catalog -Glossary $glossary)
    if ($violations.Count -gt 0) {
        throw ("UI copy glossary gate failed ({0} violations):`n - {1}" -f $violations.Count, ($violations -join "`n - "))
    }
    Write-Host ("双语文案术语门禁通过：已校验 {0} 条 MsgKey（中/英占位符、省略号、禁用词与推荐术语）。" -f $catalog.Zh.Count)
}

if (-not $AsLibrary) {
    $repoRoot = Split-Path -Parent $PSScriptRoot
    if ($Mode -in 'All', 'Copy') {
        Invoke-CopyGlossaryGate -RepoRoot $repoRoot
    }
    if ($Mode -in 'All', 'Memory') {
        if ([string]::IsNullOrWhiteSpace($MemoryReport)) {
            if ($Mode -eq 'Memory') {
                throw 'Please pass -MemoryReport <path.json> when running -Mode Memory'
            }
        } else {
            $sample = Get-Content -LiteralPath $MemoryReport -Encoding utf8 -Raw | ConvertFrom-Json
            Test-MemoryLeakGate -Sample $sample
            Write-Host "内存泄漏与视图驻留门禁通过：$MemoryReport"
        }
    }
    if ($Mode -in 'All', 'Latency') {
        if ([string]::IsNullOrWhiteSpace($LatencyReport)) {
            if ($Mode -eq 'Latency') {
                throw 'Please pass -LatencyReport <path.json> when running -Mode Latency'
            }
        } else {
            $data = Get-Content -LiteralPath $LatencyReport -Encoding utf8 -Raw | ConvertFrom-Json
            $samples = @($data.samples_ms | ForEach-Object { [double]$_ })
            if (-not (Test-OpeningLatencyGate -SamplesMs $samples -LimitMs $OpeningLimitMs)) {
                throw "主线程打开耗时中位数超限（阈值 ${OpeningLimitMs}ms）：$($samples -join ', ')"
            }
            Write-Host ("主线程打开耗时门禁通过（3 次中位数 <= {0} ms）：[{1}]" -f $OpeningLimitMs, ($samples -join ', '))
        }
    }
}
