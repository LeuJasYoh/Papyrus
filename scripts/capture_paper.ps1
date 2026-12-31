#requires -Version 7.0
[CmdletBinding()]
param([Parameter(Mandatory)][Diagnostics.Process]$Instance,[Parameter(Mandatory)][string]$OutputFolder)
$ErrorActionPreference='Stop'
$exe=Join-Path $OutputFolder '便携 安装/papyrus.exe'
if ($Instance.Path -ne $exe) {throw 'wrong test installation'}
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class PaperWindow {
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr w,out uint id);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr value);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr w);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr w,IntPtr dc,uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w,out Rect rect);
    [StructLayout(LayoutKind.Sequential)] public struct Rect {public int l,t,r,b;}
}
"@
$prior=[PaperWindow]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
$watch=[Diagnostics.Stopwatch]::StartNew()
$lines=[Collections.Generic.List[string]]::new()
$ready=$Instance.StandardError.ReadLineAsync()
while ($watch.Elapsed.TotalSeconds -lt 51) {
    if (!$ready.Wait(200)) {continue}
    $line=$ready.Result
    if ($null -eq $line) {break}
    $lines.Add($line)
    if ($line -match 'ERROR.+RefCell already borrowed|ERROR.+already borrowed|ERROR.+mutable .* borrow') {break}
    $ready=$Instance.StandardError.ReadLineAsync()
    if ($line -notmatch '^SHOT ([a-z0-9-]+) ') {continue}
    $name=$Matches[1]
    $Instance.Refresh()
    $handle=$Instance.MainWindowHandle
    [uint32]$owner=0
    if (!$handle -or ![PaperWindow]::GetWindowThreadProcessId($handle,[ref]$owner) -or $owner -ne $Instance.Id){throw 'missing test handle'}
    $rect=[PaperWindow+Rect]::new()
    if (![PaperWindow]::GetWindowRect($handle,[ref]$rect)){throw 'bad window bounds'}
    $w=$rect.r-$rect.l
    $h=$rect.b-$rect.t
    $dpi=[PaperWindow]::GetDpiForWindow($handle)
    $image=[Drawing.Bitmap]::new($w,$h)
    $graphics=[Drawing.Graphics]::FromImage($image)
    try {
        $dc=$graphics.GetHdc()
        try {$ok=[PaperWindow]::PrintWindow($handle,$dc,2)}
        finally {$graphics.ReleaseHdc($dc)}
        if (!$ok){throw 'PrintWindow failed'}
        $image.Save("$OutputFolder/$name.png",[Drawing.Imaging.ImageFormat]::Png)
        "$name dpi=$dpi width=$w height=$h pid=$owner" | Tee-Object "$OutputFolder/shots.txt" -Append
    } finally {
        $graphics.Dispose()
        $image.Dispose()
    }
}
$lines | Set-Content "$OutputFolder/paper.log"
if (!$Instance.WaitForExit(1000)) {throw "window timeout or assertion at $OutputFolder/paper.log"}

} finally {
    if ($prior){[PaperWindow]::SetThreadDpiAwarenessContext($prior) | Out-Null}
}
