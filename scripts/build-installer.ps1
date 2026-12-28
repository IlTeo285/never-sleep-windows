# Builds the release version and its installer, dist\never-sleep-<version>-setup.exe.
# Needs Inno Setup: scoop install extras/inno-setup
# Usage: pwsh scripts/build-installer.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)

$iscc = @(
    (Get-Command iscc -ErrorAction SilentlyContinue).Source
    if (Get-Command scoop -ErrorAction SilentlyContinue) { "$(scoop prefix inno-setup 2>$null)\ISCC.exe" }
    "$env:LOCALAPPDATA\Programs\Inno Setup 7\ISCC.exe"
    "$env:ProgramFiles\Inno Setup 7\ISCC.exe"
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup was not found. Install it with: scoop install extras/inno-setup' }

# Keeps the paths of this PC, which include the user name, out of the binary.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { "$env:USERPROFILE\.rustup" }
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$env:USERPROFILE=~"
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$rustupHome=rustup"
    "--remap-path-prefix=$PWD=never-sleep"
) -join [char]0x1f
try { cargo build --locked --release } finally { $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags }
if ($LASTEXITCODE) { throw 'The build failed.' }
$metadata = cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
$app = $metadata.packages | Where-Object name -EQ 'never-sleep'
$packages = $metadata.packages | Where-Object name -NE 'never-sleep' | Sort-Object name, version

# The license texts of each dependency. Equal texts appear once. Texts missing from
# a published package come from its repository, in licenses\upstream.
$texts = [ordered]@{}
$without = @()
foreach ($package in $packages) {
    $label = "$($package.name) $($package.version) - $($package.license)"
    $files = @(Get-ChildItem (Split-Path $package.manifest_path) -File | Where-Object Name -Match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT)')
    if (-not $files -and $package.repository) {
        $files = @(Get-ChildItem "licenses\upstream\$(($package.repository -split '/')[-1])" -File -ErrorAction SilentlyContinue)
        if (-not $files) { throw "No license text for $label. Add it to licenses\upstream from $($package.repository)" }
    }
    if (-not $files) { $without += $label }
    foreach ($file in $files) {
        $text = (Get-Content -Raw $file).Replace("`r`n", "`n").Trim()
        if (-not $texts.Contains($text)) { $texts[$text] = @() }
        if ($texts[$text] -notcontains $label) { $texts[$text] += $label }
    }
}
$line = '=' * 78
$output = @("Licenses of the libraries in Never Sleep $($app.version)")
$output += "`nThese packages are part of Rune. Their license is in Rune-LICENSE.txt:`n"
$output += $without
foreach ($text in $texts.Keys) { $output += "`n$line"; $output += $texts[$text]; $output += "$line`n"; $output += $text }
$output | Set-Content licenses\third-party.txt -Encoding utf8NoBOM

# Built outside the project, because programs that scan it can hold the new file.
$output = Join-Path ([IO.Path]::GetTempPath()) "never-sleep-build-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Force dist, $output | Out-Null
$built = Join-Path $metadata.target_directory 'release\never-sleep.exe'
& $iscc /Qp "/DVersion=$($app.version)" "/DBuilt=$built" "/DOutput=$output" installer\never-sleep.iss
if ($LASTEXITCODE) { throw 'The installer could not be built.' }
Move-Item -Force "$output\never-sleep-$($app.version)-setup.exe" dist
Remove-Item $output
Get-Item "dist\never-sleep-$($app.version)-setup.exe"
