<#
.SYNOPSIS
  Start zmux and print only its pid once the main window exists.
.PARAMETER Exe
  Path to zmux.exe (mandatory).
.PARAMETER ZmuxHome
  Folder used as ZMUX_HOME for the child only; created if missing. Default: a new temp folder.
.PARAMETER Cwd
  Working directory of the child. Default: current directory.
.PARAMETER WaitSeconds
  Seconds to wait for a main window. Default 15.
.NOTES
  Exit 0 and pid on stdout; exit 2 if no window appeared in time. Never touches other zmux processes.
  Usage: .\ui-launch.ps1 -Exe target\release\zmux.exe
#>
param(
  [Parameter(Mandatory = $true)][string]$Exe,
  [string]$ZmuxHome = '',
  [string]$Cwd = (Get-Location).Path,
  [int]$WaitSeconds = 15
)
$ErrorActionPreference = 'Stop'
if ($ZmuxHome -eq '') { $ZmuxHome = Join-Path ([IO.Path]::GetTempPath()) ('zmux-ui-' + [guid]::NewGuid().ToString('N')) }
New-Item -ItemType Directory -Force -Path $ZmuxHome | Out-Null
$old = $env:ZMUX_HOME
$env:ZMUX_HOME = $ZmuxHome
try { $proc = Start-Process -FilePath $Exe -WorkingDirectory $Cwd -PassThru }
finally { $env:ZMUX_HOME = $old }
$deadline = (Get-Date).AddSeconds($WaitSeconds)
while ((Get-Date) -lt $deadline) {
  $proc.Refresh()
  if ($proc.HasExited) { break }
  if ($proc.MainWindowHandle -ne 0) { Write-Output $proc.Id; exit 0 }
  Start-Sleep -Milliseconds 200
}
[Console]::Error.WriteLine("ui-launch: no zmux window within $WaitSeconds s (pid $($proc.Id))")
exit 2
