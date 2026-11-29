# Builds tools\dptest\dptest.exe (32-bit, links against the system's DirectPlay via COM; no SDK headers needed).
# Needs Visual Studio Build Tools with the x86 C++ toolset.
$ErrorActionPreference = 'Stop'
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -property installationPath
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvarsamd64_x86.bat'
$dir = $PSScriptRoot
$out = Join-Path (Split-Path (Split-Path $dir -Parent) -Parent) 'target\dptest'
New-Item -ItemType Directory -Force $out | Out-Null
cmd /c "`"$vcvars`" >nul & cd /d `"$out`" & cl /nologo /W3 /O2 /MT `"$dir\dptest.c`" ole32.lib /Fe:dptest.exe"
if (-not (Test-Path (Join-Path $out 'dptest.exe'))) { throw 'build failed' }
Write-Host "built $out\dptest.exe"
