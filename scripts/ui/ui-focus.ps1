<#
Usage: ui-focus.ps1 -Image shot.png -Xs 100,500 [-YMin 28] [-YMax 52] [-Y 36] [-FocusColor 5c5c5c] [-IdleColor 2a2a2a]
For each x, scans rows YMin..YMax (the pane top border row shifts with the OS window frame)
and prints one line: x=focused if any row is FocusColor, else x=idle if any row is IdleColor,
else x=unknown. -Y, when given, scans only that row.
Defaults are theme.rs BORDER_FOCUS_HEX 0x5c5c5c and BORDER_HEX 0x2a2a2a.
Exit 0 always, except exit 2 when the image is missing.
#>
param(
  [Parameter(Mandatory=$true)][string]$Image,
  [Parameter(Mandatory=$true)][string[]]$Xs,
  [int]$YMin = 28,
  [int]$YMax = 52,
  [int]$Y = -1,
  [string]$FocusColor = '5c5c5c',
  [string]$IdleColor = '2a2a2a'
)
if (-not (Test-Path -LiteralPath $Image)) { Write-Error "image not found: $Image"; exit 2 }
Add-Type -AssemblyName System.Drawing
$b = [System.Drawing.Bitmap]::FromFile((Resolve-Path -LiteralPath $Image).Path)
if ($Y -ge 0) { $YMin = $Y; $YMax = $Y }
if ($YMax -ge $b.Height) { $YMax = $b.Height - 1 }
$f = $FocusColor.ToLower(); $i = $IdleColor.ToLower()
$o = @()
foreach ($x in (($Xs -join ',') -split ',')) {
  $hasF = $false; $hasI = $false
  for ($y = $YMin; $y -le $YMax; $y++) {
    $c = $b.GetPixel([int]$x, $y)
    $hex = '{0:x2}{1:x2}{2:x2}' -f $c.R, $c.G, $c.B
    if ($hex -eq $f) { $hasF = $true; break }
    if ($hex -eq $i) { $hasI = $true }
  }
  if ($hasF) { $s = 'focused' } elseif ($hasI) { $s = 'idle' } else { $s = 'unknown' }
  $o += "$x=$s"
}
$b.Dispose()
$o -join ' '
exit 0
