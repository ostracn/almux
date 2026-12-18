<#
Usage: ui-focus.ps1 -Image shot.png -Xs 100,500 [-Y 36] [-FocusColor 5c5c5c] [-IdleColor 2a2a2a]
Reads the pixel at (x,Y) for each x and prints one line: x=focused, x=idle or x=unknown(rrggbb).
Defaults are theme.rs BORDER_FOCUS_HEX 0x5c5c5c and BORDER_HEX 0x2a2a2a.
Exit 0 always, except exit 2 when the image is missing.
#>
param(
  [Parameter(Mandatory=$true)][string]$Image,
  [Parameter(Mandatory=$true)][string]$Xs,
  [int]$Y = 36,
  [string]$FocusColor = '5c5c5c',
  [string]$IdleColor = '2a2a2a'
)
if (-not (Test-Path -LiteralPath $Image)) { Write-Error "image not found: $Image"; exit 2 }
Add-Type -AssemblyName System.Drawing
$b = [System.Drawing.Bitmap]::FromFile((Resolve-Path -LiteralPath $Image).Path)
$o = @()
foreach ($x in ($Xs -split ',')) {
  $c = $b.GetPixel([int]$x, $Y)
  $hex = '{0:x2}{1:x2}{2:x2}' -f $c.R, $c.G, $c.B
  if ($hex -eq $FocusColor.ToLower()) { $s = 'focused' }
  elseif ($hex -eq $IdleColor.ToLower()) { $s = 'idle' }
  else { $s = "unknown($hex)" }
  $o += "$x=$s"
}
$b.Dispose()
$o -join ' '
exit 0
