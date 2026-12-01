# Builds golden.cpp against HLAE's shared/AfxMath.cpp and writes
# fixtures/hlae/interp_golden.json. Dev-only; nothing here ships.
#
#   .\tools\hlae-golden\build.ps1 -HlaeSrc <advancedfx checkout>
#
# Needs MSVC (Visual Studio 2022 or Build Tools with the C++ x64 tools).
# Build output goes to target/hlae-golden (git-ignored).

param(
    [Parameter(Mandatory = $true)] [string] $HlaeSrc,
    [string] $Out = (Join-Path $PSScriptRoot '..\..\fixtures\hlae\interp_golden.json')
)

$ErrorActionPreference = 'Stop'

# The commit docs/research.md cites. Golden values must come from the same code.
$pinned = 'd732556bb62d8e6b594cec23dcb3f5ebe2f43fbe'
$commit = (git -C $HlaeSrc rev-parse HEAD).Trim()
if ($commit -ne $pinned) {
    throw "HLAE checkout is at $commit, expected $pinned (docs/research.md)."
}

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'MSVC x64 C++ tools not found.' }
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'

$here = (Resolve-Path $PSScriptRoot).Path
$shared = (Resolve-Path (Join-Path $HlaeSrc 'shared')).Path
$build = Join-Path $here '..\..\target\hlae-golden'
New-Item -ItemType Directory -Force $build | Out-Null
$build = (Resolve-Path $build).Path
$exe = Join-Path $build 'golden.exe'

# /fp:precise is MSVC's default; stated so the build is explicit. No /arch flag:
# plain SSE2 doubles, no fused multiply-add.
$cl = "cl /nologo /EHsc /O2 /fp:precise /W3 /I`"$here`" /I`"$shared`" /Fo`"$build\\`" /Fe`"$exe`" `"$here\golden.cpp`" `"$shared\AfxMath.cpp`""
# vcvars64.bat calls vswhere itself, so put the installer folder on PATH first.
$installer = Split-Path $vswhere -Parent
cmd /c "set `"PATH=$installer;%PATH%`" && `"$vcvars`" >nul && $cl"
if ($LASTEXITCODE -ne 0) { throw "cl failed ($LASTEXITCODE)." }

$json = & $exe $commit
if ($LASTEXITCODE -ne 0) { throw "golden.exe failed ($LASTEXITCODE)." }

$outDir = Split-Path $Out -Parent
New-Item -ItemType Directory -Force $outDir | Out-Null
[IO.File]::WriteAllText((Join-Path (Resolve-Path $outDir).Path (Split-Path $Out -Leaf)), (($json -join "`n") + "`n"))
Write-Host "wrote $Out"
