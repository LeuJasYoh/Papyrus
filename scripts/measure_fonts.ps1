#requires -Version 7.0
param([ValidateRange(1,3)][int]$Count=3)
$ErrorActionPreference='Stop'
$repo=Split-Path $PSScriptRoot
$dir=New-Item -Type Directory -Path "$repo/target/字体 验收-$([guid]::NewGuid())"
Write-Host $dir.FullName
$exe=Join-Path $dir.FullName papyrus.exe
Copy-Item "$repo/target/debug/papyrus.exe" $exe
& "$PSScriptRoot/stage_assets.ps1" -Destination $dir.FullName
$info=Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,BuildNumber
$gpu=Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,CurrentRefreshRate
@($info,$gpu,(git -C $repo rev-parse HEAD)) | ConvertTo-Json | Set-Content "$dir/environment.json"
$records=@()
foreach ($case in 'legacy','default','switch','export','multi','delayed','registration-error','missing') {
    if ($case -eq 'missing') {
        Rename-Item -LiteralPath "$dir/assets/fonts/lxgw-wenkai/LXGWWenKai-Regular.ttf" -NewName 'missing.ttf'
    }
    foreach ($round in 1..$Count) {
        $log="$dir/$case-$round.log"
        $options=[Diagnostics.ProcessStartInfo]::new($exe,'--native-smoke')
        $options.WorkingDirectory=$repo
        $options.UseShellExecute=$false
        $options.RedirectStandardError=$true
        $options.StandardErrorEncoding=[Text.Encoding]::UTF8
        $options.Environment['PAPYRUS_FONT_CASE']=$case
        $options.Environment['PAPYRUS_CONFIG_DIR']="$dir/$case-$round/config"
        $options.Environment['PAPYRUS_DATA_DIR']="$dir/$case-$round/data"
        $clock=[Diagnostics.Stopwatch]::StartNew()
        $app=[Diagnostics.Process]::Start($options)
        try {
            $stderr=$app.StandardError.ReadToEndAsync()
            $samples=@()
            while (!$app.WaitForExit(20)) {
                if ($clock.Elapsed.TotalSeconds -gt 25) {
                    if (!$app.HasExited) { $app.Kill() }
                    $stderr.Result | Set-Content $log
                    throw "timeout $log"
                }
                $app.Refresh()
                $samples+=[pscustomobject]@{ms=$clock.ElapsedMilliseconds;private=$app.PrivateMemorySize64;working=$app.WorkingSet64}
            }
            $stderr.Result | Set-Content $log
            $samples | Export-Csv "$log.csv"
            "$case $round exit=$($app.ExitCode)"
            if ($app.ExitCode -or $stderr.Result -notmatch 'input_complete_us=') { throw "failed $log" }
            $records+=[pscustomobject]@{scenario=$case;round=$round;exit=$app.ExitCode;log=$stderr.Result}
            $records | ConvertTo-Json | Set-Content "$dir/results.json"
        } finally {
            if (!$app.HasExited) { $app.Kill() }
            $app.Dispose()
        }
    }
}
