#requires -Version 7.0
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$meta = cargo metadata --locked --no-deps --format-version 1 --manifest-path (Join-Path $root 'Cargo.toml') | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
$graph = Get-Content -Raw -Encoding utf8 (Join-Path $root 'docs/architecture.md')
$names = @{}
foreach ($node in [regex]::Matches($graph, '(\w+)\[(papyrus-[a-z-]+)\]')) {
    $names[$node.Groups[1].Value] = $node.Groups[2].Value
}
$documented = foreach ($edge in [regex]::Matches($graph, '(?m)^\s*(\w+)(?:\[[^]]+\])? --> (\w+)')) {
    "$($names[$edge.Groups[1].Value]) -> $($names[$edge.Groups[2].Value])"
}
$actual = foreach ($package in $meta.packages) {
    foreach ($dep in $package.dependencies | Where-Object { $_.name -like 'papyrus-*' -and !$_.kind }) {
        "$($package.name) -> $($dep.name)"
    }
}
$diff = Compare-Object $actual $documented
if ($diff) { throw "架构依赖图与 Cargo 不符 $(($diff | Out-String))" }
foreach ($doc in (Get-Item (Join-Path $root 'README.md')), (Get-ChildItem (Join-Path $root 'docs') -Filter '*.md')) {
    foreach ($file in $doc) {
        $text = Get-Content -Encoding utf8 -Raw -LiteralPath $file.FullName
        foreach ($link in [regex]::Matches($text, '\]\(([^)#:\s]+\.md)(?:#[^)]*)?\)')) {
            $target = Join-Path $file.DirectoryName $link.Groups[1].Value
            if (!(Test-Path -LiteralPath $target -PathType Leaf)) { throw "文档链接失效 $target" }
        }
    }
}
Write-Host '架构依赖与本地 Markdown 链接通过检查。'
