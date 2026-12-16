# Builds Sightline's Windows installer: target\installer\Sightline-<version>-x64.msi
#
#   powershell -ExecutionPolicy Bypass -File tools\installer\build.ps1 [-WixDir <dir>] [-SkipCargo]
#
# Needs WiX Toolset v3.14 (candle.exe, light.exe). Steps:
#   1. cargo build --profile dist -p sightline-app --features windowed
#      (a Windows GUI program: no console window behind the app). The dist
#      profile is release with thin LTO (Cargo.toml, research §25).
#      The exe carries the icon and a version block (crates\sightline-app\build.rs).
#   2. The icon, assets\branding\sightline.ico (from make-icon.ps1).
#   3. notice.rtf, the text the installer's second page shows, and the banner
#      and dialog bitmaps (make-bitmaps.ps1, from the logo).
#   4. candle + light with WixUIExtension and WixUtilExtension.
# Sources for the WiX parts: docs/research.md §20.5.

param(
    [string]$WixDir = "C:\Program Files (x86)\WiX Toolset v3.14\bin",
    [switch]$SkipCargo
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$out = Join-Path $root "target\installer"
New-Item -ItemType Directory -Force $out | Out-Null

# The version is the app crate's.
$toml = Get-Content (Join-Path $root "crates\sightline-app\Cargo.toml") -Raw
if ($toml -cnotmatch '(?m)^version\s*=\s*"((\d+\.\d+\.\d+)(?:-rc\.[1-9]\d*)?)"') { throw "expected a stable or RC app version" }
$version = $Matches[1]
# MSI ProductVersion is numeric. The filename, notice and exe retain the RC suffix.
$msiVersion = $Matches[2]
Write-Host "Sightline $version"

# 1. The exe, from the dist profile.
if (-not $SkipCargo) {
    Push-Location $root
    try {
        cargo build --locked --profile dist -p sightline-app --features windowed
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
}
$exe = Join-Path $root "target\dist\sightline.exe"
if (-not (Test-Path $exe)) { throw "missing $exe" }

# 2. The icon: the checked-in assets\branding\sightline.ico, the same one
#    build.rs embeds in the exe (make-icon.ps1 writes it from the logo).
$ico = Join-Path $root "assets\branding\sightline.ico"
if (-not (Test-Path $ico)) { throw "missing $ico (run tools\installer\make-icon.ps1)" }

# 3. The notice page. Plain RTF; \, { and } are escaped.
$paragraphs = @(
    "\b Sightline $version (preview build)\b0",
    "Sightline plans camera paths for Counter-Strike 2 demos and records them in the game through HLAE.",
    "\b What this installs.\b0  sightline.exe and its icon in the folder you choose, a Start menu shortcut, and the .sightline project file type.",
    "\b What it does not include.\b0  HLAE, FFmpeg, Counter-Strike 2 files, maps, player models or demos. Sightline reads maps and models from your own CS2 install and keeps what it exports on this PC. When you ask it to, it downloads HLAE's installer from HLAE's GitHub releases, checks its signature against HLAE's key, and runs it. HLAE has its own licence, which its installer shows.",
    "\b Recording.\b0  Sightline starts Counter-Strike 2 through HLAE with -insecure, as HLAE requires. That game session cannot join VAC-secured servers.",
    "\b Licence.\b0  Sightline is released under the MIT licence. The full licence text and copyright notice will be added here before a public release.",
    "\b Removing it.\b0  Uninstall Sightline from Settings > Apps. Your settings, caches, exported maps and models stay in %APPDATA%\Sightline and %LOCALAPPDATA%\Sightline; delete those folders to remove them too."
)
function Escape-Rtf([string]$t) {
    # Escape backslashes that are not one of our own \b / \b0 control words.
    $t = $t -replace '\\(?!b0?\s)', '\\'
    $t = $t.Replace('{', '\{').Replace('}', '\}')
    return $t
}
$body = ($paragraphs | ForEach-Object { (Escape-Rtf $_) + "\par\par" }) -join "`r`n"
$rtf = "{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fswiss Segoe UI;}}\viewkind4\uc1\pard\f0\fs18`r`n$body`r`n}"
$notice = Join-Path $out "notice.rtf"
[System.IO.File]::WriteAllText($notice, $rtf, [System.Text.Encoding]::ASCII)

# The branded bitmaps for the installer's pages.
& (Join-Path $PSScriptRoot "make-bitmaps.ps1") -Out $out
$banner = Join-Path $out "banner.bmp"
$dialog = Join-Path $out "dialog.bmp"

# 4. candle + light.
$candle = Join-Path $WixDir "candle.exe"
$light = Join-Path $WixDir "light.exe"
foreach ($t in $candle, $light) { if (-not (Test-Path $t)) { throw "missing $t (WiX Toolset v3.14)" } }
$wxs = Join-Path $PSScriptRoot "sightline.wxs"
$obj = Join-Path $out "sightline.wixobj"
$msi = Join-Path $out "Sightline-$version-x64.msi"

& $candle -nologo -arch x64 -ext WixUIExtension -ext WixUtilExtension `
    "-dVersion=$msiVersion" "-dExe=$exe" "-dIcon=$ico" "-dNotice=$notice" `
    "-dBanner=$banner" "-dDialog=$dialog" `
    -out $obj $wxs
if ($LASTEXITCODE -ne 0) { throw "candle failed ($LASTEXITCODE)" }

# ICE61 warns about AllowSameVersionUpgrades, which is deliberate (research 20.5).
& $light -nologo -ext WixUIExtension -ext WixUtilExtension -cultures:en-us -sice:ICE61 `
    -out $msi $obj
if ($LASTEXITCODE -ne 0) { throw "light failed ($LASTEXITCODE)" }

$size = (Get-Item $msi).Length
Write-Host ("{0} ({1:N1} MB)" -f $msi, ($size / 1MB))
