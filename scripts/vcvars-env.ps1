# Visual Studio の C++ の環境を整えてから、環境の値を出す（scripts/env.sh が読む）
$pf = ${env:ProgramFiles(x86)}
if (-not $pf) { $pf = 'C:\Program Files (x86)' }
$vswhere = Join-Path $pf 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = $null
if (Test-Path $vswhere) { $vs = & $vswhere -latest -products * -property installationPath }
if (-not $vs) { $vs = Join-Path $pf 'Microsoft Visual Studio\2022\BuildTools' }
$bat = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'
if ($env:LZW_VCVARS) { $bat = $env:LZW_VCVARS }
cmd /c "`"$bat`" >nul 2>&1 && set"
