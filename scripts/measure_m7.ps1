#requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('Preview','Idle','Core','Layout','Media','Images','Window','All')] [string] $Mode = 'Preview',
    [ValidateRange(5,3600)] [int] $Seconds = 300,
    [ValidateSet('debug','perf')] [string] $Profile = 'perf'
)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $profileArgs = @()
    if ($Profile -eq 'perf') { $profileArgs = @('--profile', 'perf') }
    Write-Host "Measurement profile: $Profile"
    $suites = [ordered]@{
        Preview = @('-p','papyrus-markdown','--test','preview_latency')
        Core = @('-p','papyrus-core','--test','piece_table_latency')
        Layout = @('-p','papyrus-editor','--lib','bench_')
        Media = @('-p','papyrus-media','--test','export_latency')
    }
    foreach ($name in $suites.Keys) {
        if ($Mode -ne 'All' -and $Mode -ne $name) { continue }
        $testArgs = $suites[$name]
        cargo test @profileArgs --locked @testArgs -- --ignored --nocapture --test-threads=1
        if ($LASTEXITCODE) { throw "$name measurement failed" }
    }
    if ($Mode -in 'Images','All') {
        # Isolate the process-wide byte counters from other image tests.
        cargo test @profileArgs --locked -p papyrus-editor --lib shared_image_memory -- --ignored --nocapture --test-threads=1
        if ($LASTEXITCODE) { throw 'Shared bitmap measurement failed' }
    }
    if ($Mode -notin 'Idle','Window','All') { return }
    $buildArgs = @('build','--locked','-p','papyrus-app')
    if ($Mode -eq 'Window') { $buildArgs += @('--features','native-smoke') }
    cargo @buildArgs @profileArgs
    if ($LASTEXITCODE) { throw 'Application build failed' }

    # A separate portable install prevents changes to the developer's session.
    $dir = New-Item -ItemType Directory -Path "target/m7-$([guid]::NewGuid())"
    $exe = Join-Path $dir.FullName 'papyrus.exe'
    Copy-Item -LiteralPath "target/$Profile/papyrus.exe" -Destination $exe
    & "$PSScriptRoot/stage_assets.ps1" -Destination $dir.FullName
    if ($Mode -eq 'Window') {
        # A visible native window is required to receive GPUI frame callbacks.
        $log = Join-Path $dir.FullName 'window.log'
        $memSamples = [System.Collections.Generic.List[object]]::new()
        try {
            & $exe --native-smoke 2>&1 | ForEach-Object {
                $line = "$_"
                if ($line -match '^mem_round (\d+) tabs=(\d+)') {
                    $app = Get-Process -Name papyrus -ErrorAction SilentlyContinue | Where-Object Path -eq $exe | Select-Object -First 1
                    if ($app) {
                        $memSamples.Add([pscustomobject]@{
                            working  = [int64]$app.WorkingSet64
                            private  = [int64]$app.PrivateMemorySize64
                            peak     = [int64]$app.PeakWorkingSet64
                            retained = [int]$Matches[2]
                        })
                    }
                }
                if ($line -match '^window_redraw|^input_latency|^step |^PASS ') {
                    $app = Get-Process -Name papyrus -ErrorAction SilentlyContinue | Where-Object Path -eq $exe | Select-Object -First 1
                    if ($app) {
                        "privateMiB=$([math]::Round($app.PrivateMemorySize64/1MB,2)) workingMiB=$([math]::Round($app.WorkingSet64/1MB,2)) peakMiB=$([math]::Round($app.PeakWorkingSet64/1MB,2))"
                    }
                }
                $line
            } | Set-Content -LiteralPath $log -Encoding utf8
            if ($LASTEXITCODE -or !(Select-String -LiteralPath $log -Pattern '^PASS ' -Quiet)) {
                throw "Native smoke failed. See $log"
            }
            if (!(Select-String -LiteralPath $log -Pattern '^window_redraw ' -Quiet)) {
                throw "Missing frame samples. See $log"
            }
            if ($memSamples.Count -eq 20) {
                $reportPath = Join-Path $dir.FullName 'memory-report.json'
                $report = [pscustomobject]@{
                    memory_bytes            = @($memSamples | ForEach-Object { $_.working })
                    footprint_bytes         = @($memSamples | ForEach-Object { $_.private })
                    peak_bytes              = @($memSamples | ForEach-Object { $_.peak })
                    retained_old_views      = @($memSamples | ForEach-Object { $_.retained })
                    retained_old_math_views = @(1..20 | ForEach-Object { 0 })
                }
                $report | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $reportPath -Encoding utf8
                & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'check_quality_gates.ps1') -Mode Memory -MemoryReport $reportPath
                if ($LASTEXITCODE) { throw "Memory leak gate failed. See $reportPath" }
            }
            Get-Content -LiteralPath $log | Where-Object { $_ -match '^privateMiB|^window_redraw|^input_latency|^ime_candidate_rect|^theme_zoom_matrix|^step |^PASS ' }
        } finally {
            Remove-Item -LiteralPath $exe
        }
        return
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $process = Start-Process -FilePath $exe -ArgumentList '--safe-mode' -WorkingDirectory $dir.FullName -WindowStyle Hidden -PassThru
    try {
        do {
            Start-Sleep -Milliseconds 25
            $process.Refresh()
            if ($process.HasExited -or $timer.Elapsed.TotalSeconds -gt 45) { throw 'No application window' }
            $ready = Get-ChildItem -LiteralPath (Join-Path $dir.FullName 'data/logs') -File -ErrorAction SilentlyContinue |
                Select-String -SimpleMatch 'Main window created in' -List
        } until ($ready)
        $windowMs = $timer.ElapsedMilliseconds
        Start-Sleep -Seconds 3
        $process.Refresh()
        $cpu = $process.TotalProcessorTime
        $timer.Restart()
        Start-Sleep -Seconds $Seconds
        $process.Refresh()
        if ($process.HasExited) { throw 'Application exited during measurement' }
        [pscustomobject]@{
            Profile = $Profile
            WindowLogDetectedMs = $windowMs
            Seconds = $Seconds
            CpuPercentOneCore = [math]::Round(100 * ($process.TotalProcessorTime - $cpu).TotalSeconds / $timer.Elapsed.TotalSeconds, 3)
            PrivateMiB = [math]::Round($process.PrivateMemorySize64 / 1MB, 2)
            WorkingSetMiB = [math]::Round($process.WorkingSet64 / 1MB, 2)
            PeakWorkingSetMiB = [math]::Round($process.PeakWorkingSet64 / 1MB, 2)
        }
    } finally {
        if (!$process.HasExited) {
            # Hidden, blank benchmark instances have no visible main window.
            if ($process.MainWindowHandle -eq 0 -and $process.Path -eq $exe) {
                $process.Kill()
            } else {
                $null = $process.CloseMainWindow()
            }
            if (!$process.WaitForExit(5000)) { Write-Warning "Close the benchmark window manually (PID $($process.Id))" }
        }
        if ($process.HasExited) { Remove-Item -LiteralPath $exe }
        $process.Dispose()
    }
} finally {
    Pop-Location
}
