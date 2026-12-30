<#
Puts the LibVLC player next to a build of Fernlight, which looks for it in libvlc\win-x64.
For a build made with "cargo build": .\installer\get-libvlc.ps1 target\debug
#>
param([Parameter(Mandatory)][string]$Folder)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$work = "$PSScriptRoot\work"; $unpacked = "$work\libvlc-3.0.24"
New-Item $work, $Folder -ItemType Directory -Force | Out-Null
if (-not (Test-Path "$unpacked\build\x64\libvlc.dll")) {
    $package = "$work\libvlc.zip"
    Invoke-WebRequest 'https://api.nuget.org/v3-flatcontainer/videolan.libvlc.windows/3.0.24/videolan.libvlc.windows.3.0.24.nupkg' -OutFile $package -UseBasicParsing
    if ((Get-FileHash $package).Hash -ne '3DA3F37EE2B2B10E5C788D830A3B513658C36521EA1B0F966ED86EB69F41EF3C') { throw 'The LibVLC download is not the expected file.' }
    Expand-Archive $package $unpacked -Force
    Remove-Item $package
}
$target = "$Folder\libvlc\win-x64"
New-Item $target -ItemType Directory -Force | Out-Null
foreach ($part in 'libvlc.dll', 'libvlccore.dll', 'plugins', 'lua', 'hrtfs') { Copy-Item "$unpacked\build\x64\$part" $target -Recurse -Force }
