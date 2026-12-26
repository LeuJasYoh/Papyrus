#requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('Preview','Idle','Core','Layout','Media','Images','Window','All')] [string] $Mode = 'Preview',
    [ValidateRange(5,3600)] [int] $Seconds = 300,
    [ValidateSet('debug','release')] [string] $Profile = 'release'
)
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    # CPU suites use Release even when measuring a debug application.
    $suites = [ordered]@{
        Preview = @('-p','papyrus-markdown','--test','preview_latency')
        Core = @('-p','papyrus-core','--test','piece_table_latency')
        Layout = @('-p','papyrus-editor','--lib','bench_')
        Media = @('-p','papyrus-media','--test','export_latency')
    }
    foreach ($name in $suites.Keys) {
        if ($Mode -ne 'All' -and $Mode -ne $name) { continue }
        $testArgs = $suites[$name]
        cargo test --release --locked @testArgs -- --ignored --nocapture --test-threads=1
        if ($LASTEXITCODE) { throw "$name measurement failed" }
    }
    if ($Mode -in 'Images','All') {
        # Isolate the process-wide byte counters from other image tests.
        cargo test --locked -p papyrus-editor --lib shared_image_memory -- --ignored --nocapture --test-threads=1
        if ($LASTEXITCODE) { throw 'Shared bitmap measurement failed' }
    }
    if ($Mode -notin 'Idle','Window','All') { return }
    $buildArgs = @('build','--locked','-p','papyrus-app')
    if ($Profile -eq 'release') { $buildArgs += '--release' }
    if ($Mode -eq 'Window') { $buildArgs += @('--features','native-smoke') }
    cargo @buildArgs
    if ($LASTEXITCODE) { throw 'Application build failed' }

    # A separate portable install prevents changes to the developer's session.
    $dir = New-Item -ItemType Directory -Path "target/m7-$([guid]::NewGuid())"
    $exe = Join-Path $dir.FullName 'papyrus.exe'
    Copy-Item -LiteralPath "target/$Profile/papyrus.exe" -Destination $exe
    if ($Mode -eq 'Window') {
        # A visible native window is required to receive GPUI frame callbacks.
        $log = Join-Path $dir.FullName 'window.log'
        try {
            & $exe --native-smoke 2>&1 | ForEach-Object {
                $line = "$_"
                if ($line -match '^window_redraw|^step |^PASS ') {
                    $app = Get-Process -Name papyrus -ErrorAction SilentlyContinue | Where-Object Path -eq $exe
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
            Get-Content -LiteralPath $log | Where-Object { $_ -match '^privateMiB|^window_redraw|^step |^PASS ' }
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
