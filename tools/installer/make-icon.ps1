# Writes assets\branding\sightline.ico from assets\branding\sightline-logo.png:
#
#   powershell -ExecutionPolicy Bypass -File tools\installer\make-icon.ps1
#
# The S mark (the 420x420 square at 456,231 of the 2400x880 logo), scaled to
# 256, 64, 48, 32 and 16 px. The 256 px image is stored as PNG, the others as
# 32-bit DIBs (BITMAPINFOHEADER with double height, bottom-up BGRA rows, then a
# 1-bit AND mask), the usual layout for an icon that rc.exe embeds in an exe.
# The .ico is checked in; run this only when the logo changes. Sources:
# docs/research.md §20.6.

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$ico = Join-Path $root "assets\branding\sightline.ico"

Add-Type -AssemblyName System.Drawing
$logo = [System.Drawing.Image]::FromFile((Join-Path $root "assets\branding\sightline-logo.png"))
$crop = New-Object System.Drawing.Rectangle 456, 231, 420, 420
$sizes = 256, 64, 48, 32, 16
$images = @()

function Get-Dib([System.Drawing.Bitmap]$bmp, [int]$size) {
    # Straight-alpha BGRA, top-down, as LockBits gives it for Format32bppArgb.
    $rect = New-Object System.Drawing.Rectangle 0, 0, $size, $size
    $data = $bmp.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $pixels = New-Object byte[] ($size * $size * 4)
    try {
        for ($y = 0; $y -lt $size; $y++) {
            $row = [IntPtr]::Add($data.Scan0, $y * $data.Stride)
            [System.Runtime.InteropServices.Marshal]::Copy($row, $pixels, $y * $size * 4, $size * 4)
        }
    } finally { $bmp.UnlockBits($data) }

    $maskStride = [int]([math]::Floor(($size + 31) / 32) * 4)
    $xorBytes = $size * $size * 4
    $andBytes = $maskStride * $size
    $ms = New-Object System.IO.MemoryStream
    $w = New-Object System.IO.BinaryWriter $ms
    # BITMAPINFOHEADER: height is XOR + AND, so twice the image's.
    $w.Write([uint32]40); $w.Write([int32]$size); $w.Write([int32]($size * 2))
    $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]0)
    $w.Write([uint32]($xorBytes + $andBytes))
    $w.Write([int32]0); $w.Write([int32]0); $w.Write([uint32]0); $w.Write([uint32]0)
    # XOR image, bottom row first.
    for ($y = $size - 1; $y -ge 0; $y--) { $w.Write($pixels, $y * $size * 4, $size * 4) }
    # AND mask, bottom row first: 1 where the pixel is fully transparent.
    for ($y = $size - 1; $y -ge 0; $y--) {
        $mask = New-Object byte[] $maskStride
        for ($x = 0; $x -lt $size; $x++) {
            if ($pixels[($y * $size + $x) * 4 + 3] -eq 0) { $mask[$x -shr 3] = $mask[$x -shr 3] -bor (0x80 -shr ($x -band 7)) }
        }
        $w.Write($mask)
    }
    $w.Flush()
    return , $ms.ToArray()
}

try {
    foreach ($size in $sizes) {
        $bmp = New-Object System.Drawing.Bitmap $size, $size, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
        $g.DrawImage($logo, (New-Object System.Drawing.Rectangle 0, 0, $size, $size), $crop, [System.Drawing.GraphicsUnit]::Pixel)
        $g.Dispose()
        if ($size -ge 256) {
            $ms = New-Object System.IO.MemoryStream
            $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
            $images += , $ms.ToArray()
        } else {
            $images += , (Get-Dib $bmp $size)
        }
        $bmp.Dispose()
    }
} finally { $logo.Dispose() }

# ICONDIR (6 bytes), one ICONDIRENTRY (16 bytes) per image, then the images.
# Width/height 0 means 256.
$fs = [System.IO.File]::Create($ico)
$w = New-Object System.IO.BinaryWriter $fs
try {
    $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
    $offset = 6 + 16 * $sizes.Count
    for ($i = 0; $i -lt $sizes.Count; $i++) {
        $s = if ($sizes[$i] -ge 256) { 0 } else { $sizes[$i] }
        $w.Write([byte]$s); $w.Write([byte]$s); $w.Write([byte]0); $w.Write([byte]0)
        $w.Write([uint16]1); $w.Write([uint16]32)
        $w.Write([uint32]$images[$i].Length); $w.Write([uint32]$offset)
        $offset += $images[$i].Length
    }
    foreach ($img in $images) { $w.Write($img) }
} finally { $w.Dispose() }

Write-Host ("{0} ({1:N0} bytes)" -f $ico, (Get-Item $ico).Length)
