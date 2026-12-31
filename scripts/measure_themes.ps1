#requires -Version 7.0
[CmdletBinding()]
param([string]$PaperDocument,[switch]$Showcase)
$ErrorActionPreference='Stop'
$repo=Split-Path $PSScriptRoot
if ($Showcase) {
    if ($PaperDocument) { throw "Select one test input" }
    $PaperDocument=Join-Path $repo 'fixtures/showcase/中文排版综合示范.md'
}
$stage=if($PaperDocument){'M3'}else{'M2'}
$dir=New-Item -ItemType Directory -Path "$repo/target/$stage 中文 验收-$([guid]::NewGuid())"
Write-Host $dir.FullName
$install=New-Item -ItemType Directory -Path "$dir/便携 安装"
$exe=Join-Path $install.FullName papyrus.exe
Copy-Item -LiteralPath "$repo/target/debug/papyrus.exe" -Destination $exe
& "$PSScriptRoot/stage_assets.ps1" -Destination $install.FullName
$info=Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,BuildNumber
$gpu=Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,CurrentRefreshRate
@($info,$gpu,(git -C $repo rev-parse HEAD),(Get-FileHash -LiteralPath $exe).Hash) | ConvertTo-Json | Set-Content "$dir/environment.json"
$builtin=Join-Path $install.FullName themes
$source=Join-Path $builtin 'github/theme.json'
$user=Join-Path $dir.FullName '用户 漫游'
$local=Join-Path $dir.FullName '本地 数据'
$custom=New-Item -ItemType Directory -Force -Path "$user/themes/LocalInk"
$package=Get-Content -Raw -LiteralPath $source | ConvertFrom-Json -AsHashtable
$package.id='LocalInk'
$package.name='本地墨 · Local Ink'
$package | ConvertTo-Json -Depth 16 | Set-Content -LiteralPath "$custom/theme.json" -Encoding utf8NoBOM
$settings=Join-Path $user 'settings.json'

function Set-Slots([string]$id) {
    @{ light_theme_id=$id; dark_theme_id=$id; use_separate_dark_theme=$false; document_mode='Light' } | ConvertTo-Json | Set-Content -LiteralPath $settings -Encoding utf8NoBOM
}
function Invoke-Case([string]$case,[string]$id,[int]$expected=0) {
    $log="$dir/$case.log"
    $argsList=if($case -eq 'safe'){'--native-smoke --safe-mode'}else{'--native-smoke'}
    $config=[Diagnostics.ProcessStartInfo]::new($exe,$argsList)
    $config.WorkingDirectory=$dir.FullName
    $config.UseShellExecute=$false
    $config.RedirectStandardError=$true
    $config.StandardErrorEncoding=[Text.Encoding]::UTF8
    $config.Environment.Remove('PAPYRUS_PAPER_SHOWCASE') | Out-Null
    if ($Showcase) { $config.Environment['PAPYRUS_PAPER_SHOWCASE']='1' }
    $config.Environment['PAPYRUS_THEME_CASE']=$case
    $config.Environment['PAPYRUS_EXPECT_ID']=$id
    $config.Environment['PAPYRUS_CONFIG_DIR']=$user
    $config.Environment['PAPYRUS_DATA_DIR']=$local
    $config.Environment.Remove('PAPYRUS_FONT_CASE') | Out-Null
    $proc=[Diagnostics.Process]::Start($config)
    try {
        if ($case -eq 'paper') {
            & "$PSScriptRoot/capture_paper.ps1" -Instance $proc -OutputFolder $dir.FullName
            if ($proc.ExitCode -ne 0 -or !(Select-String -LiteralPath $log -SimpleMatch 'THEME_PASS paper' -Quiet)){throw "failed paper probe $log"}
            "paper exit=0" | Set-Content "$dir/codes.txt"
            return
        }
        $task=$proc.StandardError.ReadToEndAsync()
        if (!$proc.WaitForExit(18000)) {
            if (!$proc.HasExited){$proc.Kill()}
            $task.Result | Set-Content -LiteralPath $log
            "$case timeout" | Add-Content "$dir/codes.txt"
            throw "timeout $log"
        }
        $task.Result | Set-Content -LiteralPath $log
        "$case exit=$($proc.ExitCode)" | Tee-Object -FilePath "$dir/codes.txt" -Append
        if ($proc.ExitCode -ne $expected) {throw "wrong exit: $log"}
        if ($expected -eq 0) {
            if (!$task.Result.Contains("THEME_PASS $case")) {throw "no completion marker in $log"}
        } elseif (!$task.Result.Contains("内置主题缺失或损坏，请使用 Papyrus 安装包修复安装。") -or !$task.Result.Contains($builtin)) {
            throw "missing installation diagnostic $log"
        }
    } finally {
        if (!$proc.HasExited) {$proc.Kill()}
        $proc.Dispose()
    }
}

if ($PaperDocument) {
    if (!(Test-Path -LiteralPath $PaperDocument -PathType Leaf)) {throw "no test document"}
    New-Item -ItemType Directory -Force -Path $local | Out-Null
    Copy-Item -LiteralPath $PaperDocument -Destination "$local/sample.md"
    if ($Showcase) {
        $diagram=Join-Path $repo 'fixtures/showcase/排版管线示意.svg'
        Copy-Item -LiteralPath $diagram -Destination $local
        if ((Get-FileHash -LiteralPath $PaperDocument).Hash -ne (Get-FileHash -LiteralPath "$local/sample.md").Hash){throw "test document mismatch"}
    }
    Set-Slots Vellum
    Invoke-Case paper Vellum
    return
}
Set-Slots 'github'
Invoke-Case matrix github
Invoke-Case restart Vellum
Invoke-Case operators Vellum
Invoke-Case safe '@shell'
Set-Slots LocalInk
Invoke-Case user LocalInk
foreach ($id in (Get-ChildItem $builtin -Directory).Name) {
    Set-Slots $id
    Invoke-Case "restore-$id" $id
}
Set-Slots Vellum
$role=Get-Item -LiteralPath "$builtin/Vellum/theme.json"
$roleCopy=Join-Path $dir.FullName 'valid-theme.json'
Copy-Item -LiteralPath $role.FullName -Destination $roleCopy
Set-Content -LiteralPath $role.FullName -Value '{"schemaVersion":13}' -Encoding utf8NoBOM
$original=(Get-FileHash $settings).Hash
Invoke-Case fallback github
if ((Get-FileHash $settings).Hash -ne $original){throw 'startup overwrote the preferred id'}
Copy-Item -LiteralPath $roleCopy -Destination $role.FullName
$font=Get-Item -LiteralPath "$install/assets/fonts/lxgw-wenkai/LXGWWenKai-Regular.ttf"
$stream=$font.OpenWrite()
try {$stream.WriteByte(255)} finally {$stream.Dispose()}
Invoke-Case broken-font Vellum
& "$PSScriptRoot/stage_assets.ps1" -Destination $install.FullName
Set-Slots github
$before=(Get-FileHash $settings).Hash
(Get-Item $settings).IsReadOnly=$true
try { Invoke-Case write-failure github } finally { (Get-Item $settings).IsReadOnly=$false }
if ((Get-FileHash $settings).Hash -ne $before){throw 'read-only settings changed'}
Rename-Item -LiteralPath $builtin -NewName 'packs-held'
Invoke-Case missing '' 2
New-Item -ItemType Directory -Path $builtin | Out-Null
Invoke-Case empty '' 2
Get-ChildItem "$install/packs-held" -Directory | ForEach-Object {
    $bad=New-Item -Type Directory -Path "$builtin/$($_.Name)"
    Set-Content -LiteralPath "$bad/theme.json" -Value '{}'
}
Invoke-Case damaged '' 2
Rename-Item -LiteralPath $builtin -NewName 'broken-samples'
Rename-Item -LiteralPath "$install/packs-held" -NewName themes
(Get-ChildItem -LiteralPath $builtin -File -Recurse).ForEach({$_.IsReadOnly=$true})
Invoke-Case repaired github
Write-Output "PASS $dir"
