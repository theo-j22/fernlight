<#
Builds Fernlight-Rust-Setup-<version>-x64.exe from a zip of Fernlight's source.
Needs Windows, Rust 1.95 or later and Visual Studio's "Desktop development with C++". Everything is made in the "work" and
"output" folders next to this script. It takes nothing from Fernlight's data folder, so no key or account can get in.
#>
param([string]$SourceZip = "$PSScriptRoot\fernlight-source.zip")
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$work = "$PSScriptRoot\work"; $source = "$work\source"; $app = "$work\app"; $target = "$work\target"; $tools = "$work\innosetup"; $output = "$PSScriptRoot\output"
foreach ($folder in $source, $app) { if (Test-Path $folder) { Remove-Item $folder -Recurse -Force } }
New-Item $source, $app, $output -ItemType Directory -Force | Out-Null
Expand-Archive $SourceZip $source
$root = Split-Path (Get-ChildItem $source -Recurse -Filter Cargo.lock | Select-Object -First 1).FullName
$version = [regex]::Match([IO.File]::ReadAllText("$root\Cargo.toml"), '(?m)^version = "([^"]+)"').Groups[1].Value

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

# A release must not carry the folders it was built in.
$cargo = if ($env:CARGO_HOME) { [IO.Path]::GetFullPath($env:CARGO_HOME) } else { "$env:USERPROFILE\.cargo" }
$sysroot = [IO.Path]::GetFullPath((rustc --print sysroot))
$env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$cargo=/cargo", "--remap-path-prefix=$sysroot=/rust", "--remap-path-prefix=$root=/fernlight", "--remap-path-prefix=$target=/target", '-Clink-arg=/PDBALTPATH:%_PDB%') -join [char]0x1f
$env:CFLAGS = "/d1trimfile:$cargo\ /d1trimfile:$target\"; $env:CXXFLAGS = $env:CFLAGS
$env:CARGO_TARGET_DIR = $target
Push-Location $root
try { cargo build --release --locked -p fernlight } finally { Pop-Location }
if ($LASTEXITCODE) { throw 'Fernlight did not build.' }

# The program, WinUI and the pictures. The rest of the folder belongs to cargo.
Get-ChildItem "$target\release" | Where-Object { $_.Name -notin 'build', 'deps', 'examples', 'incremental', 'libvlc', 'mpv' -and $_.Name -notlike '.*' -and $_.Extension -notin '.pdb', '.d', '.rlib' } |
    Copy-Item -Destination $app -Recurse
Rename-Item "$app\fernlight.exe" 'Fernlight.tmp'; Rename-Item "$app\Fernlight.tmp" 'Fernlight.exe'
& "$PSScriptRoot\get-libvlc.ps1" $app
& "$PSScriptRoot\crate-licences.ps1" $root "$work\rust-packages.txt"
Copy-Item "$sysroot\share\doc\rust\COPYRIGHT-library.html" "$work\rust-library.html"

# Stop if anything points back to the person or PC that built it.
$latin = [Text.Encoding]::GetEncoding(28591)
$names = @($env:USERNAME, $env:COMPUTERNAME) + @($env:USERNAME, $env:COMPUTERNAME | ForEach-Object { $latin.GetString([Text.Encoding]::Unicode.GetBytes($_)) })
$found = foreach ($file in @(Get-ChildItem $app -Recurse -File) + (Get-Item "$PSScriptRoot\mpv\libmpv-2.dll", "$work\rust-packages.txt", "$work\rust-library.html")) {
    $text = $latin.GetString([IO.File]::ReadAllBytes($file.FullName))
    if ($names | Where-Object { $text.IndexOf($_, [StringComparison]::OrdinalIgnoreCase) -ge 0 }) { $file.FullName }
}
if ($found) { throw "These files contain this PC's user or computer name: $($found -join ', ')" }
$private = Get-ChildItem $app -Recurse -File | Where-Object { $_.Name -in 'session.bin', 'fernlight.log', 'settings.json' -or $_.FullName -like '*\accounts\*' }
if ($private) { throw "Personal data is in the build: $($private.FullName -join ', ')" }

& "$tools\tools\ISCC.exe" /Qp "/DAppVersion=$version" "/DPublishDir=$app" "/DSourceZip=$SourceZip" "/DOutputDir=$output" "/DRustLicences=$work\rust-*" "$PSScriptRoot\fernlight.iss"
if ($LASTEXITCODE) { throw 'The installer did not build.' }
Get-Item "$output\Fernlight-Rust-Setup-$version-x64.exe" | Select-Object FullName, Length, @{ n = 'SHA256'; e = { (Get-FileHash $_.FullName).Hash } } | Format-List
