# Scrolls the mouse wheel over the preview of the editor at a fixed cadence.
# wheel.ps1 -Every 30 -Count 60 [-X 210 -Y 150]  (client pixels of the window)
param([double]$Every = 30, [int]$Count = 60, [int]$X = 210, [int]$Y = 150, [int]$Delta = 120)
Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Diagnostics;
public static class Wheel {
  [DllImport("user32.dll")] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, int d, UIntPtr e);
  [DllImport("winmm.dll")] public static extern uint timeBeginPeriod(uint p);
  public struct POINT { public int X; public int Y; }
  public static int Run(string title, int x, int y, double every, int count, int delta) {
    IntPtr h = FindWindow(null, title);
    if (h == IntPtr.Zero) return -1;
    SetForegroundWindow(h);
    POINT p = new POINT { X = x, Y = y };
    ClientToScreen(h, ref p);
    SetCursorPos(p.X, p.Y);
    timeBeginPeriod(1);
    System.Threading.Thread.Sleep(300);
    var watch = Stopwatch.StartNew();
    for (int i = 0; i < count; i++) {
      double due = i * every;
      while (watch.Elapsed.TotalMilliseconds < due) {
        if (due - watch.Elapsed.TotalMilliseconds > 2) System.Threading.Thread.Sleep(1);
      }
      // Zoom in for the first half, out for the second.
      mouse_event(0x0800, 0, 0, i < count / 2 ? delta : -delta, UIntPtr.Zero);
    }
    return 0;
  }
}
"@
$r = [Wheel]::Run("Oneiroi", $X, $Y, $Every, $Count, $Delta)
if ($r -ne 0) { Write-Error "no window titled Oneiroi" }
