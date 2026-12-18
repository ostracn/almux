# Starts Windows Terminal Preview windows (each tab running cmd) and prints the ids of the new WindowsTerminal.exe processes.
# Usage: powershell -File wt-start.ps1 -Windows 1 -Tabs 3 -Panes 1
param([int]$Windows=1,[int]$Tabs=1,[int]$Panes=1)
$app='shell:AppsFolder\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe!App'
$before=@(Get-Process WindowsTerminal -ErrorAction SilentlyContinue|%{$_.Id})
for($w=0;$w -lt $Windows;$w++){
  $a=@('-w','new')
  for($t=0;$t -lt $Tabs;$t++){
    if($t -gt 0){$a+=';','new-tab'}
    $a+='cmd'
    for($p=1;$p -lt $Panes;$p++){$a+=';','split-pane','cmd'}
  }
  Start-Process $app -ArgumentList $a
  Start-Sleep -Seconds 4
}
Start-Sleep -Seconds 5
$after=@(Get-Process WindowsTerminal -ErrorAction SilentlyContinue|%{$_.Id})
($after|?{$before -notcontains $_}) -join ','