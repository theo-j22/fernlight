<#
Writes the licences of all Rust packages that are compiled into Fernlight to one file.
#>
param([Parameter(Mandatory)][string]$Root, [Parameter(Mandatory)][string]$Output)
$ErrorActionPreference = 'Stop'

Push-Location $Root
try {
    $tree = cargo tree -p fernlight -e normal --target x86_64-pc-windows-msvc --prefix none --locked -f '{p}'
    if ($LASTEXITCODE) { throw 'cargo tree failed.' }
    $metadata = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | Out-String
    if ($LASTEXITCODE) { throw 'cargo metadata failed.' }
} finally { Pop-Location }
$used = @{}
foreach ($line in $tree) { if ($line -match '^(\S+) v(\S+)') { $used["$($matches[1]) $($matches[2])"] = $true } }
Add-Type -AssemblyName System.Web.Extensions
$reader = New-Object System.Web.Script.Serialization.JavaScriptSerializer
$reader.MaxJsonLength = [int]::MaxValue; $reader.RecursionLimit = 200
$packages = $reader.DeserializeObject($metadata).packages | Where-Object { $used["$($_.name) $($_.version)"] -and $_.name -notlike 'fernlight*' } | Sort-Object { $_.name }, { $_.version }

$texts = [ordered]@{}; $list = @()
foreach ($package in $packages) {
    $list += "  $($package.name) $($package.version), $($package.license)" + $(if ($package.repository) { ", $($package.repository)" })
    $folder = Split-Path $package.manifest_path
    # Those that only bind a C library have its licence further down.
    $depth = if ($package.name -like '*-sys' -and $package.name -notlike 'windows*') { 3 } else { 0 }
    $files = Get-ChildItem $folder -Recurse -Depth $depth -File | Where-Object { $_.Name -match '^(licen[cs]e|copying|copyright|notice|unlicense)' -and $_.Extension -notin '.rs', '.py', '.go', '.h' }
    if (-not $files) { $list[-1] += ' (its package has no licence file)' }
    foreach ($file in $files) {
        $text = [IO.File]::ReadAllText($file.FullName).Replace("`r`n", "`n").Trim()
        if (-not $texts.Contains($text)) { $texts[$text] = @() }
        if ($texts[$text] -notcontains "$($package.name) $($package.version)") { $texts[$text] += "$($package.name) $($package.version)" }
    }
}
$parts = @("Rust packages in Fernlight.exe`n`nTheir source is at https://crates.io or the address named here. All are unmodified. Their licences follow the list. Where a package has no`nlicence file, its text is the one of the same name below, or for governor in governor-license.txt.`n`n" + ($list -join "`n"))
foreach ($text in $texts.Keys) { $parts += ('-' * 100) + "`n" + ($texts[$text] -join ', ') + "`n`n" + $text }
[IO.File]::WriteAllText($Output, (($parts -join "`n`n") + "`n").Replace("`n", "`r`n"))
"$($list.Count) packages, $($texts.Count) licence texts"
