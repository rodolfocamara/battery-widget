# Auto-test that drives real clicks at the widget via SendInput and reads
# the resulting log entries to verify the wndproc actually received the click.
# This catches the "widget some no click" failure mode where the click lands
# on the taskbar underneath instead of the widget.

$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class Win32 {
    [StructLayout(LayoutKind.Sequential)]
    public struct POINT { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    public struct INPUT_MOUSE {
        public uint type;
        public int dx, dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
        // pad to 40 bytes (sizeof INPUT on x64)
        public ulong _pad0;
        public ulong _pad1;
    }

    [DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
    public static extern IntPtr FindWindowW([MarshalAs(UnmanagedType.LPWStr)] string lpClassName, [MarshalAs(UnmanagedType.LPWStr)] string lpWindowName);

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lp);
    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc enumFunc, IntPtr lp);

    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    public static extern int GetClassNameW(IntPtr hwnd, System.Text.StringBuilder lpClassName, int nMaxCount);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool SetCursorPos(int X, int Y);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern uint SendInput(uint nInputs, INPUT_MOUSE[] pInputs, int cbSize);

    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll", SetLastError=true)]
    public static extern int GetWindowLong(IntPtr hWnd, int nIndex);

    public const uint MOUSEEVENTF_RIGHTDOWN = 0x0008;
    public const uint MOUSEEVENTF_RIGHTUP   = 0x0010;
    public const uint MOUSEEVENTF_LEFTDOWN  = 0x0002;
    public const uint MOUSEEVENTF_LEFTUP    = 0x0004;
    public const uint INPUT_MOUSE_TYPE = 0;
    public const int GWL_EXSTYLE = -20;
}
"@

function Find-Widget {
    $script:found = [IntPtr]::Zero
    [Win32]::EnumWindows({
        param($h, $l)
        $sb = New-Object System.Text.StringBuilder 256
        [Win32]::GetClassNameW($h, $sb, 256) | Out-Null
        if ($sb.ToString() -eq "BatteryWidget.WidgetClass") {
            $script:found = $h
            return $false
        }
        return $true
    }, [IntPtr]::Zero) | Out-Null
    if ($script:found -eq [IntPtr]::Zero) {
        throw "Widget window not found. Is the binary running?"
    }
    return $script:found
}

function Get-WidgetRect($hwnd) {
    $r = New-Object Win32+RECT
    [Win32]::GetWindowRect($hwnd, [ref]$r) | Out-Null
    return $r
}

function Send-RealClick($x, $y, $button) {
    [Win32]::SetCursorPos($x, $y) | Out-Null
    Start-Sleep -Milliseconds 50

    $down = if ($button -eq 'right') { [Win32]::MOUSEEVENTF_RIGHTDOWN } else { [Win32]::MOUSEEVENTF_LEFTDOWN }
    $up   = if ($button -eq 'right') { [Win32]::MOUSEEVENTF_RIGHTUP   } else { [Win32]::MOUSEEVENTF_LEFTUP   }

    $inp = New-Object Win32+INPUT_MOUSE
    $inp.type = [Win32]::INPUT_MOUSE_TYPE
    $inp.dwFlags = $down
    $arr = @($inp)
    $size = [System.Runtime.InteropServices.Marshal]::SizeOf([type][Win32+INPUT_MOUSE])
    [Win32]::SendInput(1, $arr, $size) | Out-Null
    Start-Sleep -Milliseconds 30

    $inp.dwFlags = $up
    $arr = @($inp)
    [Win32]::SendInput(1, $arr, $size) | Out-Null
}

function Read-LogSince($logPath, $offset) {
    if (-not (Test-Path $logPath)) { return @() }
    $content = Get-Content $logPath -Raw -Encoding UTF8
    if ($content.Length -le $offset) { return @() }
    return $content.Substring($offset).Split("`n") | Where-Object { $_ -ne '' }
}

# === Run probe ===
$logPath = "$env:LOCALAPPDATA\BatteryWidget\app.log"

$hwnd = Find-Widget
Write-Host "Widget HWND: $hwnd"
Write-Host "Widget visible: $([Win32]::IsWindowVisible($hwnd))"
$exStyle = [Win32]::GetWindowLong($hwnd, [Win32]::GWL_EXSTYLE)
Write-Host ("Widget EX_STYLE: 0x{0:X}" -f $exStyle)

$r = Get-WidgetRect $hwnd
Write-Host "Widget rect: ($($r.Left), $($r.Top)) → ($($r.Right), $($r.Bottom)) ; size $(($r.Right - $r.Left))x$(($r.Bottom - $r.Top))"

# Test points: center, then each corner (deeper inside since corners are aa'd)
$points = @(
    @{ Name = "center";   X = ($r.Left + $r.Right) / 2;  Y = ($r.Top + $r.Bottom) / 2 },
    @{ Name = "top-left";  X = $r.Left + 2;              Y = $r.Top + 2 },
    @{ Name = "top-right"; X = $r.Right - 3;             Y = $r.Top + 2 },
    @{ Name = "bot-left";  X = $r.Left + 2;              Y = $r.Bottom - 3 },
    @{ Name = "bot-right"; X = $r.Right - 3;             Y = $r.Bottom - 3 }
)

Write-Host "`n=== Probing RBUTTON clicks at $($points.Count) points ==="
foreach ($p in $points) {
    # Snapshot log offset before clicking
    $offsetBefore = if (Test-Path $logPath) { (Get-Item $logPath).Length } else { 0 }

    Send-RealClick $p.X $p.Y 'right'
    Start-Sleep -Milliseconds 100

    # Press ESC to close any menu that opened
    [System.Windows.Forms.SendKeys]::SendWait('{ESC}') 2>$null
    Start-Sleep -Milliseconds 100

    $new = Read-LogSince $logPath $offsetBefore
    $rbtn = $new | Where-Object { $_ -match "WM_RBUTTONUP" }
    $hit = if ($rbtn) { "HIT" } else { "MISS (click leaked through)" }
    Write-Host ("  {0,-10} @ ({1,4},{2,4}) → {3}" -f $p.Name, $p.X, $p.Y, $hit)
    Write-Host "  visible after: $([Win32]::IsWindowVisible($hwnd))"
    if (-not [Win32]::IsWindowVisible($hwnd)) {
        Write-Host "  !!! WIDGET DISAPPEARED after clicking $($p.Name) !!!" -ForegroundColor Red
    }
}

Write-Host "`nDone."
