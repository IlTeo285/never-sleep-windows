# Checks the release build as real processes, with separate preferences.
# Needs external power. Never touches the startup entry.
# Runs a copy of the app under a unique name, and only ever stops that copy.
# Usage: pwsh scripts/process-checks.ps1
$ErrorActionPreference = 'Stop'
$target = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).target_directory
$built = Join-Path $target 'release\never-sleep.exe'
$name = "never-sleep-check-$([guid]::NewGuid().ToString('N'))"
$root = Join-Path ([IO.Path]::GetTempPath()) $name
$exe = Join-Path $root "$name.exe"

# The user's own copy would answer instead of the one under test.
function AssertAlone { if (Get-Process never-sleep -ErrorAction SilentlyContinue) { throw 'Another copy of Never Sleep is running. It was left alone; quit it and try again.' } }
AssertAlone

Add-Type @'
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
public static class Native {
  delegate bool Each(IntPtr h, IntPtr l);
  [DllImport("powrprof.dll")] static extern int CallNtPowerInformation(int level, IntPtr i, int il, out uint o, int ol);
  [DllImport("user32.dll")] static extern bool EnumWindows(Each e, IntPtr l);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int command);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  // 1 = system required, 2 = display required. Other apps contribute too.
  public static uint Power() {
    uint s; int status = CallNtPowerInformation(16, IntPtr.Zero, 0, out s, 4);
    if (status != 0) throw new Exception("CallNtPowerInformation failed: " + status);
    return s & 3;
  }
  static IntPtr Find(int pid, bool tray) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint owner; GetWindowThreadProcessId(h, out owner);
      if (owner != pid) return true;
      var name = new StringBuilder(99);
      if (tray) GetClassName(h, name, 99); else if (IsWindowVisible(h)) GetWindowText(h, name, 99);
      if (name.ToString() == (tray ? "NeverSleepTray" : "Never Sleep")) found = h;
      return true;
    }, IntPtr.Zero);
    return found;
  }
  public static IntPtr Tray(int pid) { return Find(pid, true); }
  public static IntPtr Window(int pid) { return Find(pid, false); }
}
'@

$script:failed = 0
function Check([string]$name, [bool]$ok, [string]$detail = '') {
    if (-not $ok) { $script:failed++ }
    "$(if ($ok) { 'PASS' } else { 'FAIL' }) $name $detail"
}
# Also finds copies that the app under test may start itself.
function Running { @(Get-Process $name -ErrorAction SilentlyContinue) }
function Launch([string]$argument) { AssertAlone; if ($argument) { Start-Process $exe $argument -PassThru } else { Start-Process $exe -PassThru } }
function Quit($process) { [void][Native]::PostMessage([Native]::Tray($process.Id), 0x10, 0, 0); $process.WaitForExit(5000) }
function StopAll { Running | Stop-Process -Force; Start-Sleep 1 }

$prefs = Join-Path $root 'never-sleep-windows\prefs.json'
New-Item -ItemType Directory (Split-Path $prefs) | Out-Null
$env:RUNE_PREFS_DIR = $root
# Where downloaded updates would go.
$localAppData = $env:LOCALAPPDATA
$env:LOCALAPPDATA = $root
try {
    Copy-Item $built $exe
    '{"enabled":true,"display":true,"check_updates":false}' | Set-Content $prefs -Encoding utf8NoBOM
    $before = [Native]::Power()
    if ($before -band 2) { throw 'Another app keeps the display on, so the power checks would prove nothing.' }
    $p = Launch '--autostart'; Start-Sleep 4
    Check 'autostart opens no window, adds the tray' ([Native]::Window($p.Id) -eq 0 -and [Native]::Tray($p.Id) -ne 0)
    Check 'saved protection is active' ([Native]::Power() -eq 3) "power=$([Native]::Power())"
    $q = Launch '--autostart'; [void]$q.WaitForExit(3000)
    Check 'second autostart leaves silently' ($q.HasExited -and [Native]::Window($p.Id) -eq 0)
    $r = Launch; [void]$r.WaitForExit(12000); Start-Sleep 1
    Check 'second manual start opens the first window' ($r.HasExited -and [Native]::Window($p.Id) -ne 0)
    [void][Native]::ShowWindow([Native]::Window($p.Id), 6); Start-Sleep 1
    $minimized = [Native]::IsIconic([Native]::Window($p.Id))
    $r = Launch; [void]$r.WaitForExit(12000); Start-Sleep 1
    Check 'manual start restores a minimized window' ($minimized -and -not [Native]::IsIconic([Native]::Window($p.Id)))
    [void][Native]::PostMessage([Native]::Window($p.Id), 0x10, 0, 0); Start-Sleep 2
    Check 'closing the window keeps protection' (-not $p.HasExited -and [Native]::Window($p.Id) -eq 0 -and [Native]::Power() -eq 3)
    $sockets = @(@(Get-NetTCPConnection) + @(Get-NetUDPEndpoint) | Where-Object OwningProcess -EQ $p.Id)
    Check 'no network, TCP or UDP' ($sockets.Count -eq 0)
    Check 'quit releases protection' ((Quit $p) -and $p.ExitCode -eq 0 -and [Native]::Power() -eq $before) "exit=$($p.ExitCode) power=$([Native]::Power())"
    $p = Launch '--autostart'; Start-Sleep 3; $held = [Native]::Power(); StopAll
    Check 'kill releases protection' ($held -eq 3 -and [Native]::Power() -eq $before) "power=$held->$([Native]::Power())"

    # With the display option too: other apps often keep the system awake, which
    # would hide a missing request, but the display was free at the start.
    '{"enabled":false,"display":true,"appear_active":true,"check_updates":false}' | Set-Content $prefs -Encoding utf8NoBOM
    $p = Launch '--autostart'; Start-Sleep 4; $held = [Native]::Power()
    Check 'Appear active alone keeps the PC awake' ($held -eq 3) "power=$before->$held"
    Check 'quit releases Appear active' ((Quit $p) -and [Native]::Power() -eq $before) "power=$([Native]::Power())"
    '{"enabled":true,"display":true,"check_updates":false}' | Set-Content $prefs -Encoding utf8NoBOM

    foreach ($starts in @('', ''), @('--autostart', ''), @('', '', '', ''), @('--autostart', '', '', '')) {
        foreach ($delay in 0, 10, 30, 80) {
            foreach ($argument in $starts) { [void](Launch $argument); if ($delay) { Start-Sleep -Milliseconds $delay } }
            Start-Sleep 5; $early = (Running).Count; Start-Sleep 7; $late = Running
            $windows = @($late | Where-Object { [Native]::Window($_.Id) -ne 0 }).Count
            $label = ($starts | ForEach-Object { if ($_) { 'auto' } else { 'manual' } }) -join '+'
            Check "one instance: $label, $delay ms" ($late.Count -eq 1 -and $windows -eq 1) "after 5 s=$early, 12 s=$($late.Count), windows=$windows"
            StopAll
        }
    }

    foreach ($delay in 0, 20, 100, 300) {
        $p = Launch; Start-Sleep 3
        [void][Native]::PostMessage([Native]::Tray($p.Id), 0x10, 0, 0); Start-Sleep -Milliseconds $delay
        $r = Launch; Start-Sleep 5
        Check "start while quitting, $delay ms" ($p.HasExited -and -not $r.HasExited -and [Native]::Window($r.Id) -ne 0)
        StopAll
    }

    '{"enabled":true,"display":true,"check_updates":false,"language":"it"}' | Set-Content $prefs -Encoding utf8NoBOM
    $original = Get-Content -Raw $prefs
    $lock = [IO.File]::Open($prefs, 'Open', 'ReadWrite', 'None')
    try { $p = Launch '--autostart'; Start-Sleep 4; $locked = [Native]::Power() } finally { $lock.Dispose() }
    Start-Sleep 5
    Check 'locked preferences are kept, then applied' ($locked -eq $before -and [Native]::Power() -eq 3 -and (Get-Content -Raw $prefs) -eq $original) "power=$locked->$([Native]::Power())"
    StopAll
}
finally {
    Remove-Item Env:RUNE_PREFS_DIR
    $env:LOCALAPPDATA = $localAppData
    StopAll
    Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
}
"$script:failed failed"
exit [int]($script:failed -gt 0)
