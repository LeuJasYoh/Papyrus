#requires -Version 7.0
param(
    [switch]$SkipBuild,
    [switch]$SkipInstaller,
    [switch]$NoStaticCrt,
    [string]$IsccPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$scriptDir = $PSScriptRoot
$repoRoot = Split-Path -Parent $scriptDir
$stagingDir = Join-Path $repoRoot 'target\release-staging'
$distDir = Join-Path $repoRoot 'target\release-dist'
$brandIcon = Join-Path $repoRoot 'assets\brand\papyrus-glyph.ico'
$issScript = Join-Path $scriptDir 'papyrus.iss'

Push-Location $repoRoot
try {
    # 1. Run asset compliance gate first.
    Write-Host "[1/6] Running asset compliance gate..." -ForegroundColor Cyan
    & pwsh -NoProfile -File (Join-Path $scriptDir 'check_assets.ps1')
    if ($LASTEXITCODE -ne 0) {
        throw "check_assets.ps1 failed with exit code $LASTEXITCODE"
    }

    # 2. Extract workspace metadata once (locked, offline-safe).
    Write-Host "[2/6] Collecting workspace metadata and third-party licenses..." -ForegroundColor Cyan
    $metaJson = & cargo metadata --locked --format-version 1
    if ($LASTEXITCODE -ne 0) {
        throw "cargo metadata failed with exit code $LASTEXITCODE"
    }
    $meta = $metaJson | ConvertFrom-Json
    $appPkg = $meta.packages | Where-Object { $_.name -eq 'papyrus-app' } | Select-Object -First 1
    if (-not $appPkg) {
        throw "Unable to locate papyrus-app package in cargo metadata"
    }
    $appVersion = [string]$appPkg.version
    $workspaceIds = [System.Collections.Generic.HashSet[string]]::new([string[]]$meta.workspace_members)

    # 3. Build hardened release binary (fat LTO, stripped symbols, no PDB debug dir, remapped paths, static CRT).
    $exePath = Join-Path $repoRoot 'target\release\papyrus.exe'
    if (-not $SkipBuild) {
        Write-Host "[3/6] Building hardened release binary (papyrus.exe v$appVersion)..." -ForegroundColor Cyan
        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
        $rustFlagsList = [System.Collections.Generic.List[string]]::new()
        $rustFlagsList.Add('-C link-arg=/DEBUG:NONE')
        $sysroot = & rustc --print sysroot
        if ($LASTEXITCODE -ne 0 -or -not $sysroot) {
            throw "Unable to resolve Rust toolchain path."
        }
        $rustFlagsList.Add("--remap-path-prefix=$sysroot=/rust")
        $rustFlagsList.Add("--remap-path-prefix=$repoRoot=/papyrus")
        if (Test-Path -LiteralPath $cargoHome) {
            $rustFlagsList.Add("--remap-path-prefix=$cargoHome=/cargo")
        }
        if (-not $NoStaticCrt) {
            $rustFlagsList.Add('-C target-feature=+crt-static')
        }
        $prevRustFlags = $env:RUSTFLAGS
        try {
            $env:RUSTFLAGS = ($rustFlagsList -join ' ')
            Write-Host "      RUSTFLAGS=$($env:RUSTFLAGS)" -ForegroundColor DarkGray
            & cargo build --release --locked --bin papyrus
            if ($LASTEXITCODE -ne 0) {
                throw "cargo build --release --locked --bin papyrus failed with exit code $LASTEXITCODE"
            }
        }
        finally {
            if ($null -eq $prevRustFlags) {
                Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
            }
            else {
                $env:RUSTFLAGS = $prevRustFlags
            }
        }
    }
    else {
        Write-Host "[3/6] Skipping cargo build (-SkipBuild)." -ForegroundColor Yellow
    }

    if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
        throw "Release binary not found: $exePath"
    }
    $binaryVersion = (Get-Item -LiteralPath $exePath).VersionInfo.ProductVersion
    if ($binaryVersion -cne $appVersion) {
        throw "papyrus.exe version '$binaryVersion' differs from Cargo '$appVersion'. Rebuild before packaging."
    }

    # 4. Assemble clean whitelist staging directory.
    Write-Host "[4/6] Assembling clean whitelist staging directory: $stagingDir" -ForegroundColor Cyan
    if (Test-Path -LiteralPath $stagingDir) {
        Remove-Item -LiteralPath $stagingDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $stagingDir -Force | Out-Null

    Copy-Item -LiteralPath $exePath -Destination (Join-Path $stagingDir 'papyrus.exe') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSE') -Destination (Join-Path $stagingDir 'LICENSE') -Force

    # Generate THIRD_PARTY_NOTICES.txt deterministically from Cargo.lock metadata.
    $thirdParty = $meta.packages |
        Where-Object { -not $workspaceIds.Contains($_.id) } |
        Sort-Object -Property name, version

    $noticeLines = [System.Collections.Generic.List[string]]::new()
    $noticeLines.Add("Papyrus $appVersion - Third-Party Software Notices")
    $noticeLines.Add("=" * 60)
    $noticeLines.Add("")
    $noticeLines.Add("Papyrus is licensed under the MIT License (see LICENSE).")
    $noticeLines.Add("This distribution statically links the following open-source Rust crates:")
    $noticeLines.Add("")
    foreach ($pkg in $thirdParty) {
        $lic = if ($pkg.license) { [string]$pkg.license } elseif ($pkg.license_file) { "See $($pkg.license_file)" } else { "Unspecified" }
        $repo = if ($pkg.repository) { " | $($pkg.repository)" } else { "" }
        $noticeLines.Add("- $($pkg.name) $($pkg.version) ($lic)$repo")
    }
    $noticeLines.Add("")
    $fonts = $thirdParty | Where-Object name -eq 'ratex-katex-fonts' | Select-Object -First 1
    $fontRoot = Join-Path (Split-Path -Parent $fonts.manifest_path) 'fonts'
    foreach ($file in 'FONT_NOTICE.txt', 'OFL.txt') {
        $noticeLines.Add([IO.File]::ReadAllText((Join-Path $fontRoot $file)))
    }
    $noticeLines.Add("Brand Assets:")
    $noticeLines.Add("- Original Papyrus brand artwork and icons (28 registered files, MIT License; trademark rights reserved, see docs/asset_ledger.md).")
    $noticePath = Join-Path $stagingDir 'THIRD_PARTY_NOTICES.txt'
    [System.IO.File]::WriteAllLines($noticePath, $noticeLines, [System.Text.UTF8Encoding]::new($false))

    # Write concise local privacy notice.
    $privacyLines = @(
        "Papyrus 隐私说明 / Privacy Notice"
        "================================="
        ""
        "1. 零遥测：Papyrus 不收集、不统计、也不上报任何使用行为或设备遥测数据。"
        "2. 不上传文档：所有 Markdown 文档、未保存草稿、配置与日志均仅保存在您的本地设备。"
        "3. 本地目录：默认位于程序同目录下的 data\（配置、草稿、缓存、日志）与 documents\（默认新建文档目录）。"
        "4. 网络访问：仅在您主动在文档中引用远程图片 URL 时，才会按需拉取对应图片资源。"
    )
    $privacyPath = Join-Path $stagingDir 'PRIVACY.txt'
    [System.IO.File]::WriteAllLines($privacyPath, $privacyLines, [System.Text.UTF8Encoding]::new($false))

    & "$PSScriptRoot/stage_assets.ps1" -Destination $stagingDir
    Add-Content -LiteralPath $noticePath -Encoding utf8 -Value @(
        "LXGW WenKai, JetBrains Mono (SIL OFL 1.1). See assets/fonts/lxgw-wenkai/OFL.txt and assets/fonts/jetbrains-mono/OFL.txt."
        "Original Papyrus themes (MIT): themes/<id>/theme.json"
    )

    # Generate SHA256SUMS.txt for staged payload.
    $stagedFiles = Get-ChildItem -LiteralPath $stagingDir -Recurse -File | Sort-Object FullName
    $sumLines = [System.Collections.Generic.List[string]]::new()
    foreach ($file in $stagedFiles) {
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $relative=[IO.Path]::GetRelativePath($stagingDir,$file.FullName).Replace('\','/')
        $sumLines.Add("$hash  $relative")
    }
    [System.IO.File]::WriteAllLines((Join-Path $stagingDir 'SHA256SUMS.txt'), $sumLines, [System.Text.UTF8Encoding]::new($false))

    $stagedExe = Get-Item -LiteralPath (Join-Path $stagingDir 'papyrus.exe')
    Write-Host ("      Staged papyrus.exe: {0:N2} MB ({1} third-party crates listed)" -f ($stagedExe.Length / 1MB), $thirdParty.Count) -ForegroundColor Green

    # 5. Optional PE dependency check via dumpbin when Visual Studio tools are present.
    Write-Host "[5/6] Checking PE dependencies..." -ForegroundColor Cyan
    $dumpbin = Get-ChildItem "C:\Program Files\Microsoft Visual Studio", "C:\Program Files (x86)\Microsoft Visual Studio" -Filter dumpbin.exe -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($dumpbin) {
        $depsOut = & $dumpbin.FullName /nologo /dependents $stagedExe.FullName
        $dlls = $depsOut | Where-Object { $_ -match '\.dll\s*$' } | ForEach-Object { $_.Trim() }
        Write-Host ("      DLL imports ({0}): {1}" -f $dlls.Count, ($dlls -join ', ')) -ForegroundColor DarkGray
        if ((-not $NoStaticCrt) -and ($dlls -contains 'VCRUNTIME140.dll')) {
            Write-Warning "VCRUNTIME140.dll is still referenced despite +crt-static."
        }
    }
    else {
        Write-Host "      dumpbin.exe not found; skipping PE import inspection." -ForegroundColor DarkGray
    }

    # 6. Build Inno Setup 7 installer.
    if (-not $SkipInstaller) {
        Write-Host "[6/6] Compiling Inno Setup installer..." -ForegroundColor Cyan
        $iscc = $null
        if ($IsccPath -and (Test-Path -LiteralPath $IsccPath -PathType Leaf)) {
            $iscc = $IsccPath
        }
        elseif ($env:ISCC_PATH -and (Test-Path -LiteralPath $env:ISCC_PATH -PathType Leaf)) {
            $iscc = $env:ISCC_PATH
        }
        else {
            $isccCmd = Get-Command ISCC -ErrorAction SilentlyContinue
            if ($isccCmd) {
                $iscc = $isccCmd.Source
            }
            else {
                $regPaths = @(
                    'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 7_is1',
                    'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 7_is1',
                    'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 7_is1',
                    'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
                    'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
                    'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1'
                )
                foreach ($reg in $regPaths) {
                    if (Test-Path -LiteralPath $reg) {
                        $loc = (Get-ItemProperty -LiteralPath $reg -ErrorAction SilentlyContinue).InstallLocation
                        if ($loc) {
                            $candidate = Join-Path $loc 'ISCC.exe'
                            if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                                $iscc = $candidate
                                break
                            }
                        }
                    }
                }
                if (-not $iscc) {
                    $candidates = @(
                        'C:\Program Files\Inno Setup 7\ISCC.exe',
                        'C:\Program Files (x86)\Inno Setup 7\ISCC.exe',
                        'C:\Program Files (x86)\Inno Setup 6\ISCC.exe',
                        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 7\ISCC.exe')
                    )
                    $iscc = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
                }
            }
        }
        if (-not $iscc) {
            throw "ISCC.exe not found. Please install Inno Setup 7 or pass -SkipInstaller."
        }

        New-Item -ItemType Directory -Path $distDir -Force | Out-Null
        & $iscc `
            "/DAppVersion=$appVersion" `
            "/DStagingDir=$stagingDir" `
            "/DOutputDir=$distDir" `
            "/DBrandIcon=$brandIcon" `
            $issScript
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC.exe failed with exit code $LASTEXITCODE"
        }

        $installerPath = Join-Path $distDir "Papyrus-Setup-$appVersion-x64.exe"
        if (-not (Test-Path -LiteralPath $installerPath -PathType Leaf)) {
            throw "Expected installer not found: $installerPath"
        }
        $instInfo = Get-Item -LiteralPath $installerPath
        $instHash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Host ("      Installer ready: {0} ({1:N2} MB)" -f $installerPath, ($instInfo.Length / 1MB)) -ForegroundColor Green
        Write-Host ("      SHA-256: {0}" -f $instHash) -ForegroundColor Green
    }
    else {
        Write-Host "[6/6] Skipping installer compilation (-SkipInstaller)." -ForegroundColor Yellow
    }
}
finally {
    Pop-Location
}
