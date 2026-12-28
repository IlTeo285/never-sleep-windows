# Checks "Appear active" of the release build with the real Windows idle time:
# first turned on, then turned off, without "Keep awake on power". Shows only a
# notification area icon. Needs external power or a battery above 20%, and that
# nobody touches the PC until it ends.
# Runs a copy of the app under a unique name, and only ever stops that copy.
# Exit code: 0 passed, 1 failed, 2 undecided because of other input.
# Usage: pwsh scripts/activity-check.ps1
$ErrorActionPreference = 'Stop'
$target = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).target_directory
$built = Join-Path $target 'release\never-sleep.exe'
$name = "never-sleep-check-$([guid]::NewGuid().ToString('N'))"
$root = Join-Path ([IO.Path]::GetTempPath()) $name
$exe = Join-Path $root "$name.exe"

# The user's own copy would keep the one under test from starting.
function AssertAlone { if (Get-Process never-sleep -ErrorAction SilentlyContinue) { throw 'Another copy of Never Sleep is running. It was left alone; quit it and try again.' } }
AssertAlone

Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Input {
  [StructLayout(LayoutKind.Sequential)] public struct LastInput { public uint Size; public uint Time; }
  [StructLayout(LayoutKind.Sequential)] public struct Point { public int X; public int Y; }
  [StructLayout(LayoutKind.Sequential)] public struct PowerStatus { public byte Line; public byte Flag; public byte Percent; public byte Saver; public uint Life; public uint FullLife; }
  [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref LastInput info);
  [DllImport("user32.dll")] static extern bool GetCursorPos(out Point point);
  [DllImport("kernel32.dll")] static extern uint GetTickCount();
  [DllImport("kernel32.dll")] static extern bool GetSystemPowerStatus(out PowerStatus status);
  // Milliseconds since the last input. The counter wraps, as in the app.
  public static long Idle() {
    var info = new LastInput(); info.Size = (uint)Marshal.SizeOf(info);
    if (!GetLastInputInfo(ref info)) throw new Exception("GetLastInputInfo failed");
    uint idle = unchecked(GetTickCount() - info.Time);
    return idle > int.MaxValue ? 0 : idle;
  }
  public static string Pointer() {
    Point p; return GetCursorPos(out p) ? p.X + "," + p.Y : "unknown";
  }
  // The same rule as the app's: a PC without a battery is on external power.
  public static bool EnoughPower() {
    PowerStatus s; if (!GetSystemPowerStatus(out s)) return false;
    return s.Line == 1 || (s.Line == 255 && s.Flag == 128) || (s.Line == 0 && s.Percent > 20 && s.Percent <= 100);
  }
}
'@
if (-not [Input]::EnoughPower()) { throw 'This check needs external power or a battery above 20%: below that, Appear active pauses.' }

function Launch([string]$argument) { AssertAlone; Start-Process $exe $argument -PassThru }
function StopAll { Get-Process $name -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1 }

$prefs = Join-Path $root 'never-sleep-windows\prefs.json'

# Watches the idle time with the option on or off, and returns the exit code. A
# drop from 49 seconds or more with a still pointer comes from the app; anything
# else is input of the user, after which the wait starts over.
function Watch([bool]$on) {
    $label = if ($on) { 'option on' } else { 'option off' }
    @{ enabled = $false; appear_active = $on; check_updates = $false } | ConvertTo-Json -Compress | Set-Content $prefs -Encoding utf8NoBOM
    $process = Launch '--autostart'
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $idle = [Input]::Idle(); $pointer = [Input]::Pointer()
    while ($watch.Elapsed.TotalSeconds -lt 180) {
        Start-Sleep -Milliseconds 100
        if ($process.HasExited) { throw "The app ended by itself, exit code $($process.ExitCode)." }
        $before = $idle; $idle = [Input]::Idle()
        $still = [Input]::Pointer(); $moved = $still -ne $pointer; $pointer = $still
        # The first refresh of the app must have happened before a verdict.
        $ready = $watch.Elapsed.TotalSeconds -ge 5
        if ($idle -lt $before -and $before -ge 49000 -and -not $moved) {
            Write-Host "$(if ($on) { 'PASS' } else { 'FAIL' }) ${label}: idle time reset after $before ms, pointer still"
            return [int](-not $on)
        }
        if ($on -and $ready -and $idle -gt 56000) {
            Write-Host "FAIL ${label}: idle for $idle ms"
            return 1
        }
        if (-not $on -and $ready -and $idle -ge 60000) {
            Write-Host "PASS ${label}: idle for $idle ms"
            return 0
        }
    }
    Write-Host "UNDECIDED ${label}: the PC was used during the check"
    return 2
}

Write-Host 'Do not touch the mouse or the keyboard until this ends, in up to six minutes.'
New-Item -ItemType Directory (Split-Path $prefs) | Out-Null
$env:RUNE_PREFS_DIR = $root
# Where downloaded updates would go.
$localAppData = $env:LOCALAPPDATA
$env:LOCALAPPDATA = $root
$codes = @()
try {
    Copy-Item $built $exe
    foreach ($on in $true, $false) {
        $codes += Watch $on
        StopAll
    }
}
finally {
    Remove-Item Env:RUNE_PREFS_DIR
    $env:LOCALAPPDATA = $localAppData
    StopAll
    Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
}
if ($codes -contains 1) { exit 1 }
if ($codes -contains 2) { exit 2 }
exit 0
