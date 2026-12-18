# Starts Windows Terminal Preview windows and prints the ids of the new WindowsTerminal.exe processes.
# Idle shells:  powershell -File wt-start.ps1 -Windows 1 -Tabs 3 -Panes 1     (each tab/pane runs cmd)
# Own commands: powershell -File wt-start.ps1 -Commands 'node a.js|node b.js'   (one tab, one split pane per command)
param([int]$Windows = 1, [int]$Tabs = 1, [int]$Panes = 1, [string]$Commands)
$app = 'shell:AppsFolder\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe!App'
$before = @(Get-Process WindowsTerminal -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
if ($Commands) {
  $cmds = $Commands -split '\|'
  $a = @('-w', 'new')
  for ($i = 0; $i -lt $cmds.Count; $i++) {
    if ($i -gt 0) { $a += ';', 'split-pane' }
    $a += 'cmd', '/k'; $a += ($cmds[$i] -split ' ')
  }
  Start-Process $app -ArgumentList $a
  Start-Sleep -Seconds 4
} else {
  for ($w = 0; $w -lt $Windows; $w++) {
    $a = @('-w', 'new')
    for ($t = 0; $t -lt $Tabs; $t++) {
      if ($t -gt 0) { $a += ';', 'new-tab' }
      $a += 'cmd'
      for ($p = 1; $p -lt $Panes; $p++) { $a += ';', 'split-pane', 'cmd' }
    }
    Start-Process $app -ArgumentList $a
    Start-Sleep -Seconds 4
  }
}
Start-Sleep -Seconds 5
$after = @(Get-Process WindowsTerminal -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
($after | Where-Object { $before -notcontains $_ }) -join ','
