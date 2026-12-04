# Writes the installer's two WiX UI bitmaps from assets\branding\sightline-logo.png:
#
#   powershell -ExecutionPolicy Bypass -File tools\installer\make-bitmaps.ps1 -Out <dir>
#
# build.ps1 runs it before candle; the bitmaps are not checked in.
#
#   banner.bmp  493 x 58, WixUIBannerBmp: the strip along the top of the inner
#               pages. WiX writes the page title and description over its
#               left side in black, so it stays white there; the mark sits in
#               a dark block at the right end.
#   dialog.bmp  493 x 312, WixUIDialogBmp: the background of the Welcome and
#               Finish pages. Their text starts 135 dialog units (180 px) from
#               the left, in black, so the dark panel with the mark and the
#               wordmark is 164 px wide and the rest is white.
#
# Sizes and placement: docs/research.md §20.5. Crops of the 2400 x 880 logo
# (measured on the PNG): the mark is x 527-805, y 265-617; the wordmark is
# x 928-1872, y 366-513. Colours from docs/branding.md.

param([Parameter(Mandatory = $true)][string]$Out)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
New-Item -ItemType Directory -Force $Out | Out-Null

Add-Type -AssemblyName System.Drawing
$logo = [System.Drawing.Image]::FromFile((Join-Path $root "assets\branding\sightline-logo.png"))
$mark = New-Object System.Drawing.Rectangle 527, 265, 279, 353
$word = New-Object System.Drawing.Rectangle 928, 366, 945, 148

$ink = [System.Drawing.Color]::FromArgb(18, 20, 23)       # the logo's background, #121417
$ember1 = [System.Drawing.Color]::FromArgb(255, 176, 32)  # #FFB020
$ember2 = [System.Drawing.Color]::FromArgb(255, 106, 19)  # #FF6A13

function New-Canvas([int]$w, [int]$h) {
    $bmp = New-Object System.Drawing.Bitmap $w, $h, ([System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.Clear([System.Drawing.Color]::White)
    return $bmp, $g
}

# Draws $src of the logo scaled to $height px tall, centred on x = $cx, top at $top.
function Draw-Crop($g, [System.Drawing.Rectangle]$src, [double]$cx, [double]$top, [double]$height) {
    $w = $src.Width * $height / $src.Height
    $dst = New-Object System.Drawing.RectangleF ([single]($cx - $w / 2)), ([single]$top), ([single]$w), ([single]$height)
    $g.DrawImage($logo, $dst, $src, [System.Drawing.GraphicsUnit]::Pixel)
}

function Fill-Ember($g, [int]$x, [int]$y, [int]$w, [int]$h) {
    $rect = New-Object System.Drawing.Rectangle $x, $y, $w, $h
    $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush $rect, $ember1, $ember2, ([System.Drawing.Drawing2D.LinearGradientMode]::Vertical)
    $g.FillRectangle($brush, $rect)
    $brush.Dispose()
}

function Save-Bmp($bmp, [string]$name) {
    $path = Join-Path $Out $name
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Bmp)
    Write-Host $path
}

try {
    # Banner: white, with a dark block at the right end holding the mark.
    $bmp, $g = New-Canvas 493 58
    $block = 72
    $g.FillRectangle((New-Object System.Drawing.SolidBrush $ink), 493 - $block, 0, $block, 58)
    Fill-Ember $g (493 - $block) 0 2 58
    Draw-Crop $g $mark (493 - $block / 2 + 1) 9 40
    $g.Dispose(); Save-Bmp $bmp "banner.bmp"; $bmp.Dispose()

    # Dialog: a dark panel on the left with the mark and the wordmark.
    $bmp, $g = New-Canvas 493 312
    $panel = 164
    $g.FillRectangle((New-Object System.Drawing.SolidBrush $ink), 0, 0, $panel, 312)
    Fill-Ember $g ($panel - 3) 0 3 312
    Draw-Crop $g $mark (($panel - 3) / 2) 72 104
    Draw-Crop $g $word (($panel - 3) / 2) 198 19
    $g.Dispose(); Save-Bmp $bmp "dialog.bmp"; $bmp.Dispose()
} finally { $logo.Dispose() }
