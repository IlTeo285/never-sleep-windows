# Installs, updates and removes Never Sleep silently, in a temporary folder.
# Refuses to run if the app is already installed or running, or starts with Windows.
# Usage: pwsh scripts/installer-check.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
$setup = (Get-ChildItem dist\never-sleep-*-setup.exe | Sort-Object LastWriteTime | Select-Object -Last 1).FullName
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{6C0E7B52-3D0B-4E0E-9B57-5B0C5D7A1F43}_is1'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$runValue = 'NeverSleepWindows'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Never Sleep.lnk'
$desktop = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Never Sleep.lnk'
$settings = Join-Path $env:APPDATA 'never-sleep-windows'

# Null only if there is no entry at all: an empty one counts too.
function StartupEntry { (Get-Item $runKey).GetValue($runValue) }
# The entry that this check wrote last. Any other one belongs to someone else.
$script:placed = $null
function ClearEntry {
    if ($null -ne $script:placed -and (StartupEntry) -ceq $script:placed) { Remove-ItemProperty $runKey $runValue }
    $script:placed = $null
}
function PlaceEntry([string]$command) {
    if ($null -ne (StartupEntry)) { throw 'The startup entry was changed by something else during the check. It was left alone.' }
    New-ItemProperty $runKey $runValue -Value $command | Out-Null
    $script:placed = $command
}
function SettingsState { if (Test-Path $settings) { @(Get-ChildItem $settings -Recurse -File | Sort-Object FullName | Get-FileHash | ForEach-Object { "$($_.Path) $($_.Hash)" }) -join "`n" } else { 'none' } }
if (-not $setup) { throw 'Run scripts/build-installer.ps1 first.' }
if (Get-Process never-sleep -ErrorAction SilentlyContinue) { throw 'Quit Never Sleep first.' }
if ((Test-Path $uninstallKey) -or (Test-Path $shortcut) -or (Test-Path $desktop)) { throw 'Never Sleep is installed. This check would remove it.' }
if ($null -ne (StartupEntry)) { throw "The startup entry $runValue already exists. Turn off Start with Windows first." }

$script:failed = 0
function Check([string]$name, [bool]$ok, [string]$detail = '') {
    if (-not $ok) { $script:failed++ }
    "$(if ($ok) { 'PASS' } else { 'FAIL' }) $name $detail"
}
function Install { (Start-Process $setup '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=`"$folder`"" -PassThru -Wait).ExitCode }
function Uninstall {
    # The uninstaller goes on in a copy of itself, so wait for its last step.
    $code = (Start-Process (Join-Path $folder 'unins000.exe') '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -PassThru -Wait).ExitCode
    for ($i = 0; $i -lt 100 -and (Test-Path $folder); $i++) { Start-Sleep -Milliseconds 100 }
    $code
}

$root = Join-Path ([IO.Path]::GetTempPath()) "never-sleep-setup-$([guid]::NewGuid().ToString('N'))"
$folder = Join-Path $root 'Never Sleep'
$exe = Join-Path $folder 'never-sleep.exe'
$settingsBefore = SettingsState
New-Item -ItemType Directory $root | Out-Null
$env:RUNE_PREFS_DIR = Join-Path $root 'preferences'
$prefs = Join-Path $env:RUNE_PREFS_DIR 'never-sleep-windows\prefs.json'
New-Item -ItemType Directory (Split-Path $prefs) | Out-Null
'{"check_updates":false}' | Set-Content $prefs -Encoding utf8NoBOM
try {
    Check 'installs without administrator rights' ((Install) -eq 0 -and (Test-Path $exe) -and (Test-Path $uninstallKey))
    $target = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath
    Check 'adds a Start menu shortcut, none on the desktop' ($target -eq $exe -and -not (Test-Path $desktop))
    Check 'includes the licenses' ((Test-Path "$folder\LICENSE") -and (Test-Path "$folder\licenses\third-party.txt") -and (Test-Path "$folder\licenses\Rune-LICENSE.txt"))
    Check 'does not start the app or turn on Start with Windows' (-not (Get-Process never-sleep -ErrorAction SilentlyContinue) -and $null -eq (StartupEntry))

    $app = Start-Process $exe '--autostart' -PassThru; Start-Sleep 3
    Check 'updates while the app runs, after closing it' ((Install) -eq 0 -and $app.WaitForExit(1000) -and $app.ExitCode -eq 0)

    $app = Start-Process $exe '--autostart' -PassThru; Start-Sleep 3
    PlaceEntry "`"$exe`" --autostart"
    $code = Uninstall
    Check 'uninstalls while the app runs, after closing it' ($code -eq 0 -and $app.WaitForExit(1000) -and $app.ExitCode -eq 0)
    Check 'leaves no files, shortcut or registration' (-not (Test-Path $folder) -and -not (Test-Path $shortcut) -and -not (Test-Path $uninstallKey))
    Check 'removes its own startup entry' ($null -eq (StartupEntry))

    $other = '"C:\Other\never-sleep.exe" --autostart'
    $installed = Install
    PlaceEntry $other
    $code = Uninstall
    Check 'keeps the startup entry of another copy' ($installed -eq 0 -and $code -eq 0 -and (StartupEntry) -ceq $other)
    ClearEntry
    Check 'leaves the settings alone' ((SettingsState) -ceq $settingsBefore)

    New-Item -ItemType Directory "$folder\licenses" | Out-Null
    $files = 'README.md', 'LICENSE', 'app-icon.ico', 'never-sleep.exe', 'licenses\dependencies.txt' | ForEach-Object { Join-Path $folder $_ }
    $files | ForEach-Object { Set-Content $_ 'mine' }
    $code = Install
    $kept = @($files | Where-Object { (Get-Content -Raw $_).Trim() -ceq 'mine' }).Count
    Check 'refuses a folder with other files' ($code -ne 0 -and $kept -eq $files.Count -and -not (Test-Path $uninstallKey)) "exit=$code"
}
finally {
    Remove-Item Env:RUNE_PREFS_DIR
    if (Test-Path (Join-Path $folder 'unins000.exe')) { [void](Uninstall) }
    ClearEntry
    # Without its uninstaller a failed removal could not be repeated.
    if (Test-Path $uninstallKey) { Write-Warning "Not fully removed. Run the uninstaller in $folder" }
    else { Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue }
}
"$script:failed failed"
exit [int]($script:failed -gt 0)
