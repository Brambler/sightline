# Writes the startup animation's frames, assets\branding\splash\0001.png ...,
# from assets\branding\sightline-keyframes-silent.mp4:
#
#   powershell -ExecutionPolicy Bypass -File tools\branding\make-splash.ps1 [-Ffmpeg <ffmpeg.exe>]
#
# The MP4 is the logo animation from the logo study (2400 x 880, 60 fps,
# 3.3 s; docs/branding.md). Its motion ends at 2.46 s and the rest is the
# still logo, so only the first FRAMES frames are kept, scaled to 960 x 352;
# the app holds the last one. crates/sightline-app/build.rs embeds every PNG
# in the folder in sightline.exe, in name order (splash.rs plays them at
# 60 fps). The frames are checked in; run this only when the MP4 changes.

param([string]$Ffmpeg = "ffmpeg")

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$mp4 = Join-Path $root "assets\branding\sightline-keyframes-silent.mp4"
$out = Join-Path $root "assets\branding\splash"
$frames = 150  # 2.5 s at 60 fps: the motion (to 2.46 s) and two still frames

if (Test-Path $out) { Get-ChildItem $out -Filter *.png | Remove-Item }
New-Item -ItemType Directory -Force $out | Out-Null

& $Ffmpeg -v error -y -i $mp4 -vf "scale=960:352:flags=lanczos" -frames:v $frames `
    -pix_fmt rgb24 -pred mixed (Join-Path $out "%04d.png")
if ($LASTEXITCODE -ne 0) { throw "ffmpeg failed ($LASTEXITCODE)" }

$files = Get-ChildItem $out -Filter *.png
$bytes = ($files | Measure-Object Length -Sum).Sum
Write-Host ("{0}: {1} frames, {2:N1} MB" -f $out, $files.Count, ($bytes / 1MB))
