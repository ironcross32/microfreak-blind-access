# Copies the Visual C++ runtime DLLs that mfba.exe and mfba-agent.exe import
# into target/vcruntime, so the installer works on PCs without the Visual C++
# Redistributable. packager.toml lists the same files as resources.
$ErrorActionPreference = 'Stop'
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$roots = & $vswhere -latest -products * -property installationPath
$crt = $roots |
    ForEach-Object { Get-ChildItem "$_\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -Directory } |
    Sort-Object { [version]((Get-Item "$($_.FullName)\vcruntime140.dll").VersionInfo.FileVersionRaw) } |
    Select-Object -Last 1
if (-not $crt) { throw 'The Visual C++ redistributable files were not found.' }
$out = Join-Path $PSScriptRoot '..\target\vcruntime'
New-Item -ItemType Directory -Force $out | Out-Null
foreach ($dll in 'msvcp140.dll', 'msvcp140_atomic_wait.dll', 'vcruntime140.dll', 'vcruntime140_1.dll') {
    Copy-Item -LiteralPath (Join-Path $crt.FullName $dll) $out -Force
}
Write-Output "Visual C++ runtime copied from $($crt.FullName)"
