<#
Print pixel colors from a PNG.
Usage: powershell -File ui-pixel.ps1 -Image shot.png -Points "x,y;x,y"
Output: one line, "x,y=rrggbb" separated by spaces (lowercase hex).
Exit 2 if the image is missing or a point is outside it.
#>
param([string]$Image, [string]$Points)
if (-not $Image -or -not (Test-Path -LiteralPath $Image)) { [Console]::Error.WriteLine("image not found: $Image"); exit 2 }
Add-Type -AssemblyName System.Drawing
$b = [System.Drawing.Bitmap]::FromFile((Resolve-Path -LiteralPath $Image).Path)
$o = @()
try {
  foreach ($p in ($Points -split ';')) {
    $xy = $p -split ','
    $x = 0; $y = 0
    if ($xy.Count -ne 2 -or -not [int]::TryParse($xy[0], [ref]$x) -or -not [int]::TryParse($xy[1], [ref]$y) -or $x -lt 0 -or $y -lt 0 -or $x -ge $b.Width -or $y -ge $b.Height) {
      [Console]::Error.WriteLine("point outside image: $p"); $b.Dispose(); exit 2
    }
    $c = $b.GetPixel($x, $y)
    $o += ('{0},{1}={2:x2}{3:x2}{4:x2}' -f $x, $y, $c.R, $c.G, $c.B)
  }
} finally { $b.Dispose() }
$o -join ' '
