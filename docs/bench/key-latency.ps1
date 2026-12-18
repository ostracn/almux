# Sends N key presses to a window and records the wall-clock time (ms since epoch, sub-millisecond) just before each one.
# Refuses to send unless the window of -TargetPid is the foreground window.
# Usage: powershell -File key-latency.ps1 -TargetPid <pid> -OutFile times.txt [-Count 50] [-GapMs 200]
param([Parameter(Mandatory)][int]$TargetPid, [Parameter(Mandatory)][string]$OutFile, [int]$Count = 100, [int]$GapMs = 120)
Add-Type @"
using System;using System.Runtime.InteropServices;
public class K{[DllImport("kernel32.dll")]public static extern void GetSystemTimePreciseAsFileTime(out long t);
[DllImport("user32.dll")]public static extern void keybd_event(byte v,byte s,uint f,UIntPtr e);
[DllImport("user32.dll")]public static extern bool SetForegroundWindow(IntPtr h);
[DllImport("user32.dll")]public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")]public static extern int GetWindowThreadProcessId(IntPtr h,out int p);}
"@
$p = Get-Process -Id $TargetPid
[K]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 500
$fp = 0; [K]::GetWindowThreadProcessId([K]::GetForegroundWindow(), [ref]$fp) | Out-Null
if ($fp -ne $TargetPid) { "ABORT: foreground pid $fp is not $TargetPid"; exit 3 }
$z = [UIntPtr]::Zero; $times = @()
for ($i = 0; $i -lt $Count; $i++) {
  [long]$ft = 0; [K]::GetSystemTimePreciseAsFileTime([ref]$ft); $times += (($ft - 116444736000000000) / 10000.0).ToString("F3", [Globalization.CultureInfo]::InvariantCulture)
  [K]::keybd_event(0x41, 0, 0, $z); [K]::keybd_event(0x41, 0, 2, $z)
  Start-Sleep -Milliseconds $GapMs
}
$times | Set-Content $OutFile
"sent $Count"
