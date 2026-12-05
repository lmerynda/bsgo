"""Side-panel window beside the game.

Placement never sends the game input. The one focus change: a panel sent behind
the game while it holds the keyboard (a freshly opened window) hands focus back
to the game, or keys typed into the game would go to the hidden panel.
"""
import ctypes
from ctypes import wintypes
from pathlib import Path
import subprocess
from threading import Event, Thread


PANEL_TITLE = "BSGO Wingman"
PANEL_WIDTH = 640
GAME_TITLE = "Battlestar Galactica Online"
HWND_TOPMOST = -1
HWND_NOTOPMOST = -2
HWND_BOTTOM = 1
SWP_NOACTIVATE = 0x0010
SWP_SHOWWINDOW = 0x0040
GWL_EXSTYLE = -20
WS_EX_NOACTIVATE = 0x08000000
# Window layer per dock mode. Beside the game the panel stays on top and never
# takes focus. Over a game that fills the screen (one monitor) it sits behind the
# game, so captures see the game, and Alt+Tab or the taskbar brings it up.
LAYERS = {"beside_right": "topmost", "over_game": "bottom", "waiting": "normal"}
# The native panel (wingman-app/desktop, `gradlew :desktop:createDistributable`): one fixed path per
# checkout, the same window the phone app shows.
PANEL_APP = Path(__file__).resolve().parents[3] / "wingman-app/desktop/build/compose/binaries/main/app/Wingman/Wingman.exe"


def _overlap(a, b):
    width = min(a[2], b[2]) - max(a[0], b[0])
    height = min(a[3], b[3]) - max(a[1], b[1])
    return max(0, width) * max(0, height)


def dock_placement(game, monitors, width=PANEL_WIDTH):
    """Return (x, y, width, height, mode) for rectangles given as (left, top, right, bottom).

    The panel takes the right edge of the screen the game is on, top to bottom of
    that screen's work area (never under the taskbar or off-screen). It overlaps
    the game only if the game reaches that edge. Without a game it waits on the
    primary screen.
    """
    if not monitors:
        raise ValueError("monitor_work_areas_required")
    home = monitors[0] if game is None else max(monitors, key=lambda area: _overlap(game, area))
    width = min(width, home[2] - home[0])
    x = home[2] - width
    mode = "waiting" if game is None else "over_game" if game[2] > x and _overlap(
        game, (x, home[1], home[2], home[3])) else "beside_right"
    return x, home[1], width, home[3] - home[1], mode


class _Win32:
    def __init__(self):
        user32 = ctypes.WinDLL("user32", use_last_error=True)
        self.user32 = user32
        user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
        user32.FindWindowW.restype = wintypes.HWND
        user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
        user32.IsWindow.argtypes = [wintypes.HWND]
        user32.IsWindowVisible.argtypes = [wintypes.HWND]
        user32.IsIconic.argtypes = [wintypes.HWND]
        user32.GetForegroundWindow.restype = wintypes.HWND
        user32.SetForegroundWindow.argtypes = [wintypes.HWND]
        user32.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int,
                                        ctypes.c_int, ctypes.c_int, wintypes.UINT]
        user32.GetWindowLongPtrW.argtypes = [wintypes.HWND, ctypes.c_int]
        user32.GetWindowLongPtrW.restype = ctypes.c_ssize_t
        user32.SetWindowLongPtrW.argtypes = [wintypes.HWND, ctypes.c_int, ctypes.c_ssize_t]
        user32.SetWindowLongPtrW.restype = ctypes.c_ssize_t
        user32.SetThreadDpiAwarenessContext.argtypes = [ctypes.c_void_p]
        user32.SetThreadDpiAwarenessContext.restype = ctypes.c_void_p
        user32.GetDpiForWindow.argtypes = [wintypes.HWND]
        user32.GetMonitorInfoW.argtypes = [wintypes.HMONITOR, ctypes.c_void_p]
        user32.MonitorFromPoint.argtypes = [wintypes.POINT, wintypes.DWORD]
        user32.MonitorFromPoint.restype = wintypes.HMONITOR
        self.monitor_callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HMONITOR, wintypes.HDC,
                                                   ctypes.POINTER(wintypes.RECT), wintypes.LPARAM)
        user32.EnumDisplayMonitors.argtypes = [wintypes.HDC, ctypes.c_void_p, self.monitor_callback,
                                               wintypes.LPARAM]

    def scale(self, hwnd):
        dpi = self.user32.GetDpiForWindow(hwnd) if hwnd else 0
        return dpi / 96 if dpi else 1.

    def point_scale(self, x, y):
        """Display scaling of the screen containing physical point (x, y)."""
        try:
            monitor = self.user32.MonitorFromPoint(wintypes.POINT(x, y), 2)
            dpi_x, dpi_y = ctypes.c_uint(), ctypes.c_uint()
            if ctypes.windll.shcore.GetDpiForMonitor(monitor, 0, ctypes.byref(dpi_x), ctypes.byref(dpi_y)) == 0:
                return dpi_x.value / 96
        except (AttributeError, OSError):
            pass
        return 1.

    def per_monitor_dpi(self):
        return self.user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(-4))

    def restore_dpi(self, previous):
        if previous:
            self.user32.SetThreadDpiAwarenessContext(ctypes.c_void_p(previous))

    def find(self, title):
        return self.user32.FindWindowW(None, title) or None

    def rect(self, hwnd):
        if not hwnd or not self.user32.IsWindow(hwnd) or not self.user32.IsWindowVisible(hwnd) \
                or self.user32.IsIconic(hwnd):
            return None
        rect = wintypes.RECT()
        if not self.user32.GetWindowRect(hwnd, ctypes.byref(rect)):
            return None
        return rect.left, rect.top, rect.right, rect.bottom

    def monitors(self):
        class MONITORINFO(ctypes.Structure):
            _fields_ = [("cbSize", wintypes.DWORD), ("rcMonitor", wintypes.RECT),
                        ("rcWork", wintypes.RECT), ("dwFlags", wintypes.DWORD)]
        areas = []
        def visit(monitor, dc, rect, data):
            info = MONITORINFO(cbSize=ctypes.sizeof(MONITORINFO))
            if self.user32.GetMonitorInfoW(monitor, ctypes.byref(info)):
                work = info.rcWork
                # Primary monitor first: the waiting position uses areas[0].
                entry = (work.left, work.top, work.right, work.bottom)
                areas.insert(0, entry) if info.dwFlags & 1 else areas.append(entry)
            return True
        self.user32.EnumDisplayMonitors(None, None, self.monitor_callback(visit), 0)
        return areas

    def place(self, hwnd, x, y, width, height, layer="topmost"):
        style = self.user32.GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
        # On top beside the game, clicking the panel must not take keyboard focus
        # from the game. Behind the game it must activate, or a click (or the
        # taskbar) could never bring it forward.
        wanted = style | WS_EX_NOACTIVATE if layer == "topmost" else style & ~WS_EX_NOACTIVATE
        if wanted != style:
            self.user32.SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted)
        after = {"topmost": HWND_TOPMOST, "normal": HWND_NOTOPMOST, "bottom": HWND_BOTTOM}[layer]
        return bool(self.user32.SetWindowPos(hwnd, after, x, y, width, height,
                                             SWP_NOACTIVATE | SWP_SHOWWINDOW))

    def hand_back(self, panel, game):
        """Give the foreground to the game, only if the panel has it."""
        if not game or self.user32.GetForegroundWindow() != panel:
            return False
        # A synthetic Alt tap lets a background process change the foreground.
        self.user32.keybd_event(0x12, 0, 0, 0)
        self.user32.keybd_event(0x12, 0, 2, 0)
        return bool(self.user32.SetForegroundWindow(game))


def open_panel(url, *, app=PANEL_APP, popen=subprocess.Popen):
    """Start the native panel on the dashboard at `url`; returns the process, or None when it is not built.

    The follower places it by its title, so it needs no position of its own.
    """
    if not Path(app).is_file():
        return None
    return popen([str(app), url], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


class DockFollower:
    """Keeps the panel snapped beside the game window until the user moves it.

    After each placement the panel's actual rectangle is remembered. If the panel
    is later found elsewhere, the user dragged or resized it (for example onto a
    second monitor), so it is left where it is until that window is closed; a
    newly opened panel docks again.
    """
    def __init__(self, *, interval=.5, win32=None, width=PANEL_WIDTH):
        self.interval, self.width = interval, width
        self.win32 = win32
        self._stop = Event()
        self._thread = None
        self._panel = self._placed = self._layer = None
        self.released = False
        self.last = {"panel": False, "game": False, "mode": None, "rect": None}

    def tick(self):
        win32 = self.win32
        panel = win32.find(PANEL_TITLE)
        if panel != self._panel:
            self._panel, self._placed, self._layer, self.released = panel, None, None, False
        game = win32.find(GAME_TITLE)
        game_rect = win32.rect(game)
        current = win32.rect(panel) if panel else None
        if current is not None and self._placed is not None and current != self._placed:
            self.released = True
        if self.released:
            self.last = {"panel": True, "game": game_rect is not None, "mode": "undocked",
                         "rect": list(current) if current else None}
            return self.last
        monitors = win32.monitors()
        # Physical pixels: keep the panel's CSS width constant across display scaling.
        width = round(self.width * win32.scale(panel)) if panel else self.width
        placement = dock_placement(game_rect, monitors, width) if monitors else None
        layer = LAYERS[placement[4]] if placement else None
        # The layer is set once per mode: a panel the user raised over the game
        # stays up until they click the game again.
        # A minimised panel is left alone: the user restores it from the taskbar.
        if current is not None and placement and (layer != self._layer or current != (placement[0], placement[1],
                placement[0] + placement[2], placement[1] + placement[3])):
            win32.place(panel, *placement[:4], layer=layer)
            if layer == "bottom":
                win32.hand_back(panel, game)
            self._layer = layer
            current = win32.rect(panel)
        if panel:
            self._placed = current
        self.last = {"panel": bool(panel), "game": game_rect is not None,
                     "mode": placement[4] if placement else None,
                     "rect": list(placement[:4]) if placement else None}
        return self.last

    def start(self):
        if self._thread and self._thread.is_alive():
            return  # one follower per process, however often the panel is (re)opened
        def run():
            self.win32 = self.win32 or _Win32()
            self.win32.per_monitor_dpi()
            while not self._stop.wait(self.interval):
                try:
                    self.tick()
                except OSError:
                    pass
        self._thread = Thread(target=run, daemon=True, name="side-panel-dock")
        self._thread.start()

    def stop(self, timeout=2.):
        self._stop.set()
        if self._thread:
            self._thread.join(timeout)
