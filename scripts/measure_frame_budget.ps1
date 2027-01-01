#requires -Version 7.0
[CmdletBinding()]
param([switch] $SkipBuild)
$ErrorActionPreference = 'Stop'
$names = @('PAPYRUS_CONFIG_DIR','PAPYRUS_DATA_DIR','PAPYRUS_FRAME_BUDGET')
$previous = @{}; foreach ($name in $names) { $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
Push-Location (Split-Path -Parent $PSScriptRoot)
$proc = $null
try {
    if (!$SkipBuild) {
        cargo build --locked --profile perf -p papyrus-app --features frame-budget
        if ($LASTEXITCODE) { throw 'Frame budget build failed' }
    }
    $dir = New-Item -ItemType Directory -Path "target/frame-budget-$([guid]::NewGuid())"
    $exe = Join-Path $dir.FullName 'papyrus.exe'
    Copy-Item -LiteralPath 'target/perf/papyrus.exe' -Destination $exe
    & "$PSScriptRoot/stage_assets.ps1" -Destination $dir.FullName
    $env:PAPYRUS_CONFIG_DIR = Join-Path $dir.FullName 'config'
    $env:PAPYRUS_DATA_DIR = Join-Path $dir.FullName 'data'
    $env:PAPYRUS_FRAME_BUDGET = '1'
    $log = Join-Path $dir.FullName 'frame-work.log'
    $stdout = Join-Path $dir.FullName 'stdout.log'
    $proc = Start-Process -FilePath $exe -ArgumentList '--native-smoke' -WorkingDirectory $dir.FullName -WindowStyle Hidden -PassThru -RedirectStandardError $log -RedirectStandardOutput $stdout
    if (!$proc.WaitForExit(180000)) { throw "Frame budget test timed out (PID $($proc.Id), log $log)" }
    Get-Content -LiteralPath $log
    if ($proc.ExitCode -ne 0) { throw "Frame budget application failed: $($proc.ExitCode)" }
    $text = Get-Content -LiteralPath $log -Raw
    foreach ($phase in @('scroll','edit','structural-edit','zoom','tab-reorder')) {
        if ($text -notmatch "(?m)^FRAME_BUDGET phase=$phase samples=120 .* pass=true\r?$") { throw "Frame-work P95 did not pass 8.33 ms for $phase; see $log" }
    }
    if ($text -notmatch '(?m)^FRAME_BUDGET_RESULT pass=true ') { throw "Missing passing frame-work result; see $log" }
    Write-Host "PASS: software frame-work budget (120 Hz target, includes GPU readback, not monitor presentation). Evidence: $log"
} finally {
    if ($proc -and !$proc.HasExited) { $proc.Kill(); $null = $proc.WaitForExit(3000) }
    if ($proc) { $proc.Dispose() }
    foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process') }
    Pop-Location
}
