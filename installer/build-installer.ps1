<#
Builds Fernlight-Setup-<version>-x64.exe from a zip of Fernlight's source.
Needs Windows, the .NET 10 SDK and Visual Studio's "Desktop development with C++". Everything is made in the "work" and
"output" folders next to this script. It takes nothing from Fernlight's data folder, so no key or account can get in.
#>
param([string]$SourceZip = "$PSScriptRoot\fernlight-source.zip")
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$work = "$PSScriptRoot\work"; $source = "$work\source"; $tools = "$work\innosetup"; $output = "$PSScriptRoot\output"
if (Test-Path $source) { Remove-Item $source -Recurse -Force }
New-Item $source, $output -ItemType Directory -Force | Out-Null
Expand-Archive $SourceZip $source
$root = (Get-ChildItem $source -Recurse -Filter Directory.Build.props | Select-Object -First 1).DirectoryName
$version = ([xml](Get-Content "$root\Directory.Build.props")).Project.PropertyGroup.Version

# Inno Setup, unpacked here and not installed.
if (-not (Test-Path "$tools\tools\ISCC.exe")) {
    $package = "$work\innosetup.zip"
    Invoke-WebRequest 'https://api.nuget.org/v3-flatcontainer/tools.innosetup/6.7.3/tools.innosetup.6.7.3.nupkg' -OutFile $package -UseBasicParsing
    if ((Get-FileHash $package).Hash -ne 'F780898E402FF80612CC8D9FCB8C6E02932BD1CB4C900FFDAA31F9341CFB49F4') { throw 'The Inno Setup download is not the expected file.' }
    Expand-Archive $package $tools
}

# mpv is built beforehand with mpv\build-libmpv.sh. It must not go out without its source.
if (-not (Test-Path "$PSScriptRoot\mpv\libmpv-2.dll") -or (Get-ChildItem "$PSScriptRoot\mpv\sources\*.tar.xz").Count -ne 16) {
    throw 'libmpv-2.dll or part of its source is missing in the mpv folder. See mpv\build-libmpv.sh.'
}

$env:PATH += ";${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer"
dotnet publish "$root\src\Fernlight.App" -c Release -p:Platform=x64 "-p:CustomAfterMicrosoftCommonTargets=$PSScriptRoot\release.targets" "-p:FernlightBuildRoot=$root"
if ($LASTEXITCODE) { throw 'Fernlight did not build.' }
$publish = (Get-ChildItem "$root\src\Fernlight.App\bin\x64\Release" -Recurse -Directory -Filter publish | Select-Object -First 1).FullName

# Stop if anything points back to the person or PC that built it.
$latin = [Text.Encoding]::GetEncoding(28591)
$names = @($env:USERNAME, $env:COMPUTERNAME) + @($env:USERNAME, $env:COMPUTERNAME | ForEach-Object { $latin.GetString([Text.Encoding]::Unicode.GetBytes($_)) })
$found = foreach ($file in @(Get-ChildItem $publish -Recurse -File) + (Get-Item "$PSScriptRoot\mpv\libmpv-2.dll") | Where-Object Extension -ne '.pdb') {
    $text = $latin.GetString([IO.File]::ReadAllBytes($file.FullName))
    if ($names | Where-Object { $text.IndexOf($_, [StringComparison]::OrdinalIgnoreCase) -ge 0 }) { $file.FullName }
}
if ($found) { throw "These files contain this PC's user or computer name: $($found -join ', ')" }
$private = Get-ChildItem $publish -Recurse -File | Where-Object { $_.Name -in 'session.bin', 'fernlight.log', 'settings.json' -or $_.FullName -like '*\accounts\*' }
if ($private) { throw "Personal data is in the build: $($private.FullName -join ', ')" }

& "$tools\tools\ISCC.exe" /Qp "/DAppVersion=$version" "/DPublishDir=$publish" "/DSourceZip=$SourceZip" "/DOutputDir=$output" "$PSScriptRoot\fernlight.iss"
if ($LASTEXITCODE) { throw 'The installer did not build.' }
Get-Item "$output\Fernlight-Setup-$version-x64.exe" | Select-Object FullName, Length, @{ n = 'SHA256'; e = { (Get-FileHash $_.FullName).Hash } } | Format-List
