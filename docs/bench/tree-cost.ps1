# Cost of a terminal and everything under it (host, console helpers, shells).
# Usage: powershell -File tree-cost.ps1 -RootPids 1234,5678 [-Secs 30]
# Idle CPU is % of one core at the nominal clock, from QueryProcessCycleTime over the window.
# Private memory is summed over the tree (no sharing double-count); working set is shown but counts shared pages in every process.
param([Parameter(Mandatory)][int[]]$RootPids, [int]$Secs = 30)
Add-Type @"
using System;using System.Runtime.InteropServices;
public class Q{[DllImport("kernel32.dll")]public static extern bool QueryProcessCycleTime(IntPtr h,out ulong c);
[DllImport("kernel32.dll")]public static extern IntPtr OpenProcess(uint a,bool i,int p);}
"@
$all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId
function Descend($id) { $all | Where-Object { $_.ParentProcessId -eq $id } | ForEach-Object { $_.ProcessId; Descend $_.ProcessId } }
$tree = @(); foreach ($r in $RootPids) { $tree += $r; $tree += @(Descend $r) }
$tree = $tree | Sort-Object -Unique
$h = @{}; foreach ($p in $tree) { $h[$p] = [Q]::OpenProcess(0x1000, $false, $p) }
function Cyc { $c = @{}; foreach ($p in $tree) { [uint64]$v = 0; if ([Q]::QueryProcessCycleTime($h[$p], [ref]$v)) { $c[$p] = $v } }; $c }
$a = Cyc; Start-Sleep -Seconds $Secs; $b = Cyc
$mhz = (Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed
function Pct($ids) { $s = [uint64]0; foreach ($p in $ids) { if ($a.ContainsKey($p) -and $b.ContainsKey($p)) { $s += ($b[$p] - $a[$p]) } }; [math]::Round(($s / $Secs) / ($mhz * 1e6) * 100, 2) }
$live = $tree | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue }
$priv = 0; $ws = 0; foreach ($p in $live) { $pr = Get-Process -Id $p; $priv += $pr.PrivateMemorySize64; $ws += $pr.WorkingSet64 }
[pscustomobject]@{ processes = @($live).Count; privateMB = [math]::Round($priv / 1MB, 1); workingSetMB = [math]::Round($ws / 1MB, 1); hostCpuPct = Pct $RootPids; treeCpuPct = Pct $live } | ConvertTo-Json -Compress
