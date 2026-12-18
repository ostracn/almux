<#
Captures the window rectangle of a process to a PNG, without changing focus.
Usage: ui-shot.ps1 -TargetPid <pid> -Out <path.png>
  -TargetPid  process id whose MainWindowHandle is captured (mandatory)
  -Out        png path to write; the folder is created (mandatory)
Prints the output path.
#>
param(
  [Parameter(Mandatory=$true)][int]$TargetPid,
  [Parameter(Mandatory=$true)][string]$Out
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;using System.Runtime.InteropServices;
public class UiShotW{[DllImport("user32.dll")]public static extern bool GetWindowRect(IntPtr h,out RC r);
[StructLayout(LayoutKind.Sequential)]public struct RC{public int L,T,Rt,B;}}
"@
$p = Get-Process -Id $TargetPid
$h = $p.MainWindowHandle
if ($h -eq [IntPtr]::Zero) { throw "pid $TargetPid has no main window" }
$r = New-Object UiShotW+RC
if (-not [UiShotW]::GetWindowRect($h, [ref]$r)) { throw 'GetWindowRect failed' }
$w = $r.Rt - $r.L; $ht = $r.B - $r.T
if ($w -le 0 -or $ht -le 0) { throw "empty window rect $w x $ht" }
$full = [System.IO.Path]::GetFullPath($Out)
$dir = Split-Path -Parent $full
if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
$bmp = New-Object System.Drawing.Bitmap $w, $ht
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size)
$bmp.Save($full, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
$full
