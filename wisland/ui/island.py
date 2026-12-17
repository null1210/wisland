# -*- coding: utf-8 -*-
"""灵动岛主窗口。

几何有三种模式：
- anchored：吸附在某条屏幕边上，贴边一侧与屏幕边缘通过两侧"表面张力"内凹圆角相连；
- drag：长按后跟随鼠标（弹簧跟随产生拖拽惯性），本体按速度变成泪滴形；
         离开原边缘时液桥被拉长、变细，超过阈值后断开，边缘残留的小水滴缩回；
         靠近任意边缘时会重新"伸出"液桥；
- snap：松手后吸附到最近的边，垂直方向欠阻尼弹簧带回弹，冲过边缘时转化为挤压形变。

窗口本身是固定大小的透明分层窗口，跟着本体移动；透明区域不接收鼠标。
毛玻璃 = 截取身后画面（本窗口已排除在截图之外）-> 缩小模糊 -> 纹理画刷填充形状。
"""
from __future__ import annotations

import ctypes
import math
import os
import time
from ctypes import wintypes

from PySide6 import QtCore, QtGui, QtWidgets

from ..core.config import cfg
from .anim import Spring, clamp, lerp, smooth, spring_for
from .compact import CompactView
from .glass import Backdrop, exclude_from_capture
from .nav import NavBar
from .shape import anchored_path, body_path, body_points, deform, drip_path, edge_corners, neck_path, poly_path
from .theme import G, theme
from .widgets import AdaptivePainter

Qt = QtCore.Qt
user32 = ctypes.WinDLL("user32")

WIN_W, WIN_H = 900, 680          # 窗口（逻辑像素），需容纳展开尺寸 + 液桥 + 阴影
EXP_W = 640
SIDE_EXP_W, SIDE_EXP_H = 430, 600   # 左右吸附：窄而高的纵向面板
PAD = 12
NAV_H = 36
FILLET = 13.0                    # 贴边两侧内凹圆角
BREAK = 64.0                     # 液桥拉断距离
JOIN = 30.0                      # 靠近到这个距离时液桥伸出
EDGE_MARGIN = 6
STRIP_LENGTH, STRIP_DEPTH = 96.0, 4.0

GWL_EXSTYLE = -20
WS_EX_NOACTIVATE = 0x08000000
WS_EX_TRANSPARENT = 0x00000020
WM_HOTKEY = 0x0312
HSHELL_FLASH = 0x8006
MOD = {"alt": 0x1, "ctrl": 0x2, "control": 0x2, "shift": 0x4, "win": 0x8}
MOD_NOREPEAT = 0x4000

user32.GetWindowLongPtrW.restype = ctypes.c_ssize_t
user32.GetWindowLongPtrW.argtypes = [wintypes.HWND, ctypes.c_int]
user32.SetWindowLongPtrW.restype = ctypes.c_ssize_t
user32.SetWindowLongPtrW.argtypes = [wintypes.HWND, ctypes.c_int, ctypes.c_ssize_t]
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowThreadProcessId.restype = wintypes.DWORD
user32.GetForegroundWindow.restype = wintypes.HWND
user32.RegisterWindowMessageW.restype = wintypes.UINT


def parse_hotkey(s: str) -> tuple[int, int] | None:
    parts = [x.strip().lower() for x in (s or "").split("+") if x.strip()]
    if not parts:
        return None
    mods = 0
    vk = 0
    for x in parts:
        if x in MOD:
            mods |= MOD[x]
        elif len(x) == 1 and x.isalnum():
            vk = ord(x.upper())
        elif x.startswith("f") and x[1:].isdigit():
            vk = 0x70 + int(x[1:]) - 1
        elif x == "space":
            vk = 0x20
    return (mods | MOD_NOREPEAT, vk) if vk else None


class _RightClickHook:
    """穿透模式下窗口对鼠标完全透明；用低级鼠标钩子只截获落在灵动岛上的右键。
    只在穿透模式开启时安装，回调对非右键消息立即放行。"""
    WM_RBUTTONDOWN, WM_RBUTTONUP = 0x0204, 0x0205

    def __init__(self, island):
        self.island = island
        self.handle = None
        self._proc = None

    def install(self):
        if self.handle:
            return
        u = ctypes.WinDLL("user32", use_last_error=True)
        k = ctypes.WinDLL("kernel32", use_last_error=True)

        class MSLLHOOKSTRUCT(ctypes.Structure):
            _fields_ = [("pt", wintypes.POINT), ("mouseData", wintypes.DWORD), ("flags", wintypes.DWORD),
                        ("time", wintypes.DWORD), ("dwExtraInfo", ctypes.c_size_t)]

        LRESULT = ctypes.c_ssize_t
        HOOKPROC = ctypes.WINFUNCTYPE(LRESULT, ctypes.c_int, wintypes.WPARAM, wintypes.LPARAM)
        u.SetWindowsHookExW.argtypes = [ctypes.c_int, HOOKPROC, wintypes.HINSTANCE, wintypes.DWORD]
        u.SetWindowsHookExW.restype = ctypes.c_void_p
        u.CallNextHookEx.argtypes = [ctypes.c_void_p, ctypes.c_int, wintypes.WPARAM, wintypes.LPARAM]
        u.CallNextHookEx.restype = LRESULT
        u.UnhookWindowsHookEx.argtypes = [ctypes.c_void_p]
        k.GetModuleHandleW.restype = wintypes.HMODULE
        self._u = u
        isl = self.island

        def proc(code, wparam, lparam):
            if code == 0 and wparam == 0x020A:        # WM_MOUSEWHEEL
                info = ctypes.cast(lparam, ctypes.POINTER(MSLLHOOKSTRUCT)).contents
                dpr = isl.scr.devicePixelRatio()
                sg = isl.scr.geometry()
                lx = sg.x() + (info.pt.x - sg.x()) / dpr
                ly = sg.y() + (info.pt.y - sg.y()) / dpr
                if isl.isVisible() and not isl.expanded and isl._inside(QtCore.QPoint(round(lx), round(ly))):
                    delta = ctypes.c_short((info.mouseData >> 16) & 0xFFFF).value
                    QtCore.QTimer.singleShot(0, lambda d=delta: isl.wheel_compact.emit(1 if d > 0 else -1))
                    return 1
            if code == 0 and wparam in (self.WM_RBUTTONDOWN, self.WM_RBUTTONUP):
                info = ctypes.cast(lparam, ctypes.POINTER(MSLLHOOKSTRUCT)).contents
                # 钩子坐标是物理像素，换算成 Qt 逻辑坐标
                dpr = isl.scr.devicePixelRatio()
                sg = isl.scr.geometry()
                lx = sg.x() + (info.pt.x - sg.x()) / dpr
                ly = sg.y() + (info.pt.y - sg.y()) / dpr
                if isl.isVisible() and isl._inside(QtCore.QPoint(round(lx), round(ly))):
                    if wparam == self.WM_RBUTTONUP:
                        pos = QtCore.QPoint(round(lx), round(ly))
                        QtCore.QTimer.singleShot(0, lambda: isl.menu_requested.emit(pos))
                    return 1          # 吞掉右键，不传给下面的窗口
            return u.CallNextHookEx(self.handle, code, wparam, lparam)

        self._proc = HOOKPROC(proc)
        self.handle = u.SetWindowsHookExW(14, self._proc, k.GetModuleHandleW(None), 0)

    def remove(self):
        if self.handle:
            self._u.UnhookWindowsHookEx(self.handle)
        self.handle = None
        self._proc = None


class _Veil(QtWidgets.QWidget):
    """内容渐显用的"玻璃面纱"：盖在内容上，画和灵动岛完全相同的玻璃，不透明度从 1 降到 0。
    普通子控件、与灵动岛同一次绘制，不会像 QGraphicsOpacityEffect 那样出现没有玻璃底的帧。"""

    def __init__(self, island):
        super().__init__(island)
        self.island = island
        self.alpha = 0.0
        self.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents)
        self.hide()

    def paintEvent(self, e):
        if self.alpha <= 0.002:
            return
        p = QtGui.QPainter(self)
        p.setRenderHint(QtGui.QPainter.RenderHint.Antialiasing)
        p.setRenderHint(QtGui.QPainter.RenderHint.SmoothPixmapTransform)
        p.setOpacity(self.alpha)
        p.translate(-self.x(), -self.y())
        self.island._paint_glass(p, self.island.path, crossfade=False)
        p.end()


class _BlankDoubleClick(QtCore.QObject):
    """灵动岛展开后，双击空白区域（不是按钮 / 输入框等控件）也切换 悬停展开 ↔ 长关。"""

    def __init__(self, island):
        super().__init__(island)
        self.island = island

    def eventFilter(self, obj, ev):
        if ev.type() != QtCore.QEvent.Type.MouseButtonDblClick or not isinstance(obj, QtWidgets.QWidget):
            return False
        isl = self.island
        if obj is isl or obj.window() is not isl or ev.button() != Qt.MouseButton.LeftButton:
            return False
        if self._blank(obj, ev):
            isl.toggle_long_off()
            return True
        return False

    @staticmethod
    def _blank(w, ev) -> bool:
        if w.property("wisland_interactive"):
            return False
        from .nav import NavBar
        from .pages.base import Page
        from .widgets import Card
        if isinstance(w, NavBar):
            return w._hit(ev.position()) < 0
        if isinstance(w, (Page, Card, QtWidgets.QStackedWidget)):
            return True
        if type(w) is QtWidgets.QWidget:                 # 普通容器（内容区、滚动区内层等）
            return True
        p = w.parentWidget()
        if isinstance(p, QtWidgets.QAbstractScrollArea) and w is p.viewport():
            return True
        return False


class Island(QtWidgets.QWidget):
    expanded_changed = QtCore.Signal(bool)
    hotkey = QtCore.Signal(str)
    flash = QtCore.Signal(int)
    wheel_compact = QtCore.Signal(int)
    menu_requested = QtCore.Signal(QtCore.QPoint)
    lock_changed = QtCore.Signal(bool)
    passthrough_changed = QtCore.Signal(bool)
    pin_changed = QtCore.Signal(bool)
    mode_changed = QtCore.Signal(str)
    msg_hover_changed = QtCore.Signal(bool)
    msg_detail_clicked = QtCore.Signal(dict)   # 点击悬停展开的邮件详细消息正文
    compact_stash_dragged_out = QtCore.Signal(str, object, bool)   # path / 全局落点 / 是否被接受

    play_pause_requested = QtCore.Signal()      # 收起态音乐视图的播放 / 暂停键

    def __init__(self, pages: list, peak_fn=None):
        super().__init__(None, Qt.WindowType.FramelessWindowHint | Qt.WindowType.Tool
                         | Qt.WindowType.WindowStaysOnTopHint | Qt.WindowType.NoDropShadowWindowHint)
        self.setWindowTitle("wisland")
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground)
        self.setAttribute(Qt.WidgetAttribute.WA_ShowWithoutActivating)
        self.setMouseTracking(True)
        self.resize(WIN_W, WIN_H)
        self.peak_fn = peak_fn or (lambda: 0.0)

        self.backdrop = Backdrop()
        theme.probe = self._bg_lum
        self.compact = CompactView()
        self.pages = pages
        self.page_by_key = {pg.key: pg for pg in pages}

        # ---- 几何状态 ----
        self.edge: str = cfg.get("island.edge", "top")
        if self.edge not in ("top", "bottom", "left", "right"):
            self.edge = "top"
        self.compact.vertical = self.edge in ("left", "right")
        self.pos_frac: float = float(cfg.get("island.pos", 0.5))
        # 沿边位置也用弹簧驱动：点「居中」时平顺滑到正中，而不是瞬间跳过去
        self.pos_s = Spring(self.pos_frac, 190, 1.0, 0.0004)
        self.scr: QtGui.QScreen = self._pick_screen()
        self.mode = "anchored"
        self.expanded = False
        self._strip_until = 0.0          # 细边模式下临时显示完整胶囊的截止时间
        cw, ch = self.target_size()
        self.sw = Spring(cw, 300, 0.62, 0.2)
        self.sh = Spring(ch, 300, 0.62, 0.2)
        self.sw.snap_eps = self.sh.snap_eps = 0.5   # 亚像素吸附，收尾不拖
        self.fx = Spring(0, 900, 0.78, 0.2)
        self.fy = Spring(0, 900, 0.78, 0.2)
        self.along = Spring(0, 260, 0.72, 0.2)
        self.gap = Spring(0, 320, 0.40, 0.2)
        self.neck_edge: str | None = self.edge
        self.neck_s = Spring(1, 520, 1.0, 0.01)
        self.drips: list[dict] = []
        self.content_a = Spring(0, 700, 1.0, 0.01)
        self.compact_a = Spring(1, 700, 1.0, 0.01)
        # 玻璃雾度：收起时更透（0.42），展开时更实（1.0），用弹簧过渡避免展开第一帧明暗跳变
        self.glass_k = Spring(0.42, 520, 0.95, 0.002)
        self._page_dy = Spring(0, 900, 0.90, 0.03)   # 切页时新页面从下方一点点弹入（快、几乎不晃）
        self._page_dy.snap_eps = 0.35
        self.drag_off = QtCore.QPointF()
        self.locks: set[str] = set()
        self.unread = 0                  # 未读消息总数（app 注入），>0 时悬停直接打开消息页
        self._t0 = time.perf_counter()
        self._last = self._t0
        self._last_cap = 0.0
        self._win_origin = QtCore.QPoint(0, 0)
        self.path = QtGui.QPainterPath()
        self.body = QtCore.QRectF()
        self._hover_since = None
        self._out_since = None
        self._msg_hover = False
        self._msg_hover_seen = False       # 正文子窗口是否已经真正展开（向外滑出时才衔接消息页）
        self._msg_base_size: tuple[float, float] | None = None
        self._msg_full_size: tuple[float, float] | None = None
        self._msg_visual_t = QtCore.QTimer(self, singleShot=True, interval=220,
                                           timeout=self._clear_compact_msg_visual)
        self._dl_hover = False
        self._dl_hover_seen = False        # 多任务列表是否已经真正展开（向外滑出时才衔接控制页）
        self._dl_base_size: tuple[float, float] | None = None
        self._dl_full_size: tuple[float, float] | None = None
        self._dl_visual_t = QtCore.QTimer(self, singleShot=True, interval=220,
                                          timeout=self._clear_compact_dl_visual)
        self._press: QtCore.QPointF | None = None
        self._stash_drag = False           # 暂存卡片正在向外拖拽：冻结悬停/收起
        self._stash_finish = None
        self._stash_box_open = False       # 收起态暂存小箱子正在显示
        self._stash_box_press = None       # (起点, item) 小箱子某一行被按住，准备拖出
        self._fs_hidden = False
        self._prev_fg = None
        self._registered_hotkeys: dict[int, str] = {}
        self._rhook = _RightClickHook(self)
        self._mask_rect = None
        self._floor_t: dict = {}
        self.poke = Spring(0, 380, 0.55, 0.004)
        self._poke_pt = QtCore.QPointF()
        self._poke_sm = QtCore.QPointF()          # 平滑后的按压位置（凹陷跟着鼠标滑动）
        self._floor_on: dict = {}
        self._expand_perp: dict | None = None      # 展开第一阶段尚未启动的垂直轴参数
        self._bd_shown = None
        self._bd_prev = None
        self._bd_fade_t0 = 0.0
        self._shell_msg = 0
        self._dirty = QtCore.QRect()

        # ---- 展开内容 ----
        self.content = QtWidgets.QWidget(self)
        self.nav = NavBar([(pg.key, pg.glyph, pg.title) for pg in pages], self.content, NAV_H)
        self.stack = QtWidgets.QStackedWidget(self.content)
        for pg in pages:
            self.stack.addWidget(pg)
            pg.island = self
        lay = QtWidgets.QVBoxLayout(self.content)
        lay.setSpacing(8)
        self._content_lay = lay
        self._nav_bottom = None
        self._place_nav()
        self.nav.changed.connect(self.show_page)
        self.nav.hovered.connect(self._hover_nav)
        self.nav.drag_requested.connect(self.begin_drag)
        self.content.hide()
        self.veil = _Veil(self)
        self._opacity: QtWidgets.QGraphicsOpacityEffect | None = None
        default = cfg.get("island.last_tab") or cfg.get("island.default_tab", "home")
        self._page_key = default if default in self.nav.keys() else self.nav.keys()[0]
        self.nav.set_current(self._page_key)
        self.stack.setCurrentWidget(self.page_by_key[self._page_key])

        # ---- 计时器 ----
        self.timer = QtCore.QTimer(self)
        self.timer.setTimerType(Qt.TimerType.PreciseTimer)
        self.timer.setInterval(16)
        self.timer.timeout.connect(self._tick)
        self.poll = QtCore.QTimer(self, interval=33, timeout=self._poll_hover)
        self._clock_t = QtCore.QTimer(self, singleShot=True, timeout=self._kick)
        self.lp_timer = QtCore.QTimer(self, singleShot=True, interval=420, timeout=self._long_press)
        self._size_t = QtCore.QTimer(self, singleShot=True, interval=150, timeout=self._settle_size)
        self._click_timer = QtCore.QTimer(self, singleShot=True, timeout=self._single_click)
        self._dbl_filter = _BlankDoubleClick(self)
        QtWidgets.QApplication.instance().installEventFilter(self._dbl_filter)
        self.backdrop.ready.connect(self._on_backdrop)
        theme.changed.connect(self.update)

        if not cfg.get("island.home"):
            self.set_home_here()          # 第一次启动：把当前位置当成原点，右键随时能回来
        self._place_initial()
        self.refresh_pages()
        QtGui.QGuiApplication.instance().screenRemoved.connect(self._screen_removed)

    # ================================================================ 屏幕 / 位置
    def _pick_screen(self) -> QtGui.QScreen:
        screens = QtGui.QGuiApplication.screens()
        name = cfg.get("island.screen_name")
        if name:
            return next((s for s in screens if s.name() == name), QtGui.QGuiApplication.primaryScreen())
        i = int(cfg.get("island.screen", 0) or 0)
        return screens[i] if 0 <= i < len(screens) else QtGui.QGuiApplication.primaryScreen()

    def _screen_removed(self, screen):
        if screen == self.scr:
            self.scr = QtGui.QGuiApplication.primaryScreen()
            if self.mode == "drag":
                QtWidgets.QApplication.restoreOverrideCursor()
            self.mode = "anchored"
            self.drips.clear()
            self._update_geometry(force=True)
            self._kick()

    def _avail(self) -> QtCore.QRectF:
        return QtCore.QRectF(self.scr.availableGeometry())

    def _line(self, edge: str, R: QtCore.QRectF | None = None) -> float:
        R = R or self._avail()
        return {"top": R.top(), "bottom": R.bottom() + 1, "left": R.left(), "right": R.right() + 1}[edge]

    def _along_range(self, edge: str, w: float, h: float) -> tuple[float, float]:
        R = self._avail()
        if edge in ("top", "bottom"):
            half = w / 2 + FILLET + EDGE_MARGIN
            return R.left() + half, R.right() + 1 - half
        half = h / 2 + FILLET + EDGE_MARGIN
        return R.top() + half, R.bottom() + 1 - half

    def _anchor_along(self, w: float, h: float) -> float:
        R = self._avail()
        if self.edge in ("top", "bottom"):
            a = R.left() + self.pos_s.x * R.width()
        else:
            a = R.top() + self.pos_s.x * R.height()
        lo, hi = self._along_range(self.edge, w, h)
        return clamp(a, lo, hi) if lo <= hi else (lo + hi) / 2

    def center_on_edge(self, animate: bool = True):
        """把灵动岛挪到当前吸附边的正中（沿边位置 0.5），并记住这个位置。"""
        if self.mode != "anchored":
            return
        self.pos_frac = 0.5
        if animate:
            self.pos_s.to(0.5, 170, 1.0)          # 过阻尼：平顺滑过去，不来回弹
        else:
            self.pos_s.snap(0.5)
        cfg.set("island.pos", 0.5)
        self._kick()

    # ---- 原点：一颗随时能叫回来的"家" ----
    def home_anchor(self) -> dict:
        """原点的 {edge, pos}；还没设过就退回当前吸附边与当前位置。"""
        h = cfg.get("island.home") or {}
        edge = h.get("edge") if h.get("edge") in ("top", "bottom", "left", "right") else self.edge
        try:
            pos = clamp(float(h.get("pos", self.pos_frac)), 0.0, 1.0)
        except (TypeError, ValueError):
            pos = 0.5
        return {"edge": edge, "pos": pos}

    def set_home_here(self) -> dict:
        """把此刻的位置（吸附边 + 沿边比例 + 屏幕）记为原点。"""
        screens = QtGui.QGuiApplication.screens()
        pos = self.pos_s.x if self.mode == "anchored" else self.pos_frac
        home: dict = {
            "edge": self.edge,
            "pos": round(clamp(float(pos), 0.0, 1.0), 4),
            "screen_name": self.scr.name(),
            "screen": screens.index(self.scr) if self.scr in screens else 0,
        }
        cfg.set("island.home", home)
        return home

    def go_home(self, animate: bool = True):
        """回原点：同一条边就顺着边滑回去；换了边就先贴过去，再滑到原点的沿边位置。"""
        home = self.home_anchor()
        name = (cfg.get("island.home") or {}).get("screen_name")
        if name and name != self.scr.name():
            s = next((x for x in QtGui.QGuiApplication.screens() if x.name() == name), None)
            if s is not None:
                self.scr = s
        if home["edge"] != self.edge:
            if self.mode == "drag":
                QtWidgets.QApplication.restoreOverrideCursor()
            self.mode = "anchored"
            self.edge = home["edge"]
            self.neck_edge = None
            self.neck_s.snap(0)
            self.drips.clear()
            if self.expanded:                   # 左右吸附与上下吸附的展开尺寸不同，重量一次
                w, h = self.expanded_size()
                k, r = self._expand_motion()
                self._expand_perp = None
                self.sw.to(w, k, r)
                self.sh.to(h, k, r)
            cfg.set("island.edge", self.edge)
            self._place_nav()
        elif self.mode != "anchored":
            self.mode = "anchored"
        self.pos_frac = home["pos"]
        if animate:
            self.pos_s.to(home["pos"], 260, 0.78)
        else:
            self.pos_s.snap(home["pos"])
        cfg.set("island.pos", home["pos"])
        self._kick()

    def _center_on_edge(self, edge: str, along: float, gap: float, w: float, h: float) -> QtCore.QPointF:
        line = self._line(edge)
        if edge == "top":
            return QtCore.QPointF(along, line + gap + h / 2)
        if edge == "bottom":
            return QtCore.QPointF(along, line - gap - h / 2)
        if edge == "left":
            return QtCore.QPointF(line + gap + w / 2, along)
        return QtCore.QPointF(line - gap - w / 2, along)

    def _place_initial(self):
        self._update_geometry(force=True)

    # ================================================================ 展开 / 收起
    def expanded_size(self) -> tuple[float, float]:
        """打开时的尺寸（按上次停留的页面的高度）。"""
        pg = self.pages[self.stack.currentIndex()]
        if self.mode == "anchored" and self.edge in ("left", "right"):
            available = self._avail().height()
            return SIDE_EXP_W, min(SIDE_EXP_H, max(320, available - 16))
        return EXP_W, PAD - 2 + NAV_H + 8 + pg.preferred_height() + PAD

    def target_size(self) -> tuple[float, float]:
        if self.expanded:
            return self.expanded_size()
        if self.edge_strip and self.mode != "drag":
            if self.edge in ("top", "bottom"):
                return STRIP_LENGTH, STRIP_DEPTH
            return STRIP_DEPTH, STRIP_LENGTH
        return self.compact.size_hint()

    @property
    def edge_strip(self) -> bool:
        # 暂存拖入 / 小箱子状态必须完整显示，不能被极简细边缩成一条线
        if not self.expanded and (getattr(self.compact, "stash_drop_active", False)
                                  or getattr(self.compact, "stash_box", False)):
            return False
        return bool(cfg.get("island.edge_strip", False)) and time.monotonic() >= getattr(self, "_strip_until", 0.0)

    def set_edge_strip(self, enabled: bool):
        cfg.set("island.edge_strip", enabled)
        self._strip_until = 0.0
        self.poke.snap(0)
        self._kick()

    def show_strip_briefly(self, seconds: float):
        """「极简细边」模式下临时恢复完整胶囊，让新消息预览真的看得见。"""
        if not cfg.get("island.edge_strip", False) or self.mode != "anchored":
            return
        self._strip_until = max(self._strip_until, time.monotonic() + max(0.5, float(seconds)))
        self._kick()

    def trim_strip(self):
        """消息预览结束：允许立刻收回极简细边，而不是继续挂着一个空卡片。"""
        if self.compact.view == "msg" or self.compact.msg_hover:
            return                      # 新一轮预览还在，别把它的胶囊提前收掉
        if cfg.get("island.edge_strip", False) and self.mode == "anchored":
            self._strip_until = 0.0
            self._kick()

    def set_msg_vertical(self, on: bool):
        """左右吸附时，让收起态组件改用竖排布局（由外部在切换吸附边时调用）。"""
        self.compact.vertical = bool(on and self.mode == "anchored" and self.edge in ("left", "right"))

    def set_unread(self, n: int):
        """未读消息总数（app 在角标变化时注入）。"""
        self.unread = max(0, int(n or 0))

    def _set_msg_hover(self, on: bool):
        on = bool(on and not self.expanded and self.compact.mode() == "msg")
        if on == self._msg_hover:
            return
        self._msg_hover = on
        if on or not self.expanded:
            self._msg_visual_t.stop()
            self.compact.set_msg_hover(on)
        else:
            # 正从正文子窗口顺势展开主面板：保留紧凑卡片的展开外观直到它淡出，
            # 不要在半路把正文块瞬间抽走，这样看起来才是连续衔接到消息页。
            self._msg_visual_t.start()
        if not on:
            self._msg_hover_seen = False
        self.msg_hover_changed.emit(on)
        self._kick()

    def _clear_compact_msg_visual(self):
        try:
            if self.expanded:
                self.compact.set_msg_hover(False)
        except RuntimeError:
            pass

    def _msg_hover_progress(self) -> float:
        """正文子窗口相对初始胶囊展开了多少（0..1），用于判断用户确实看到了它。"""
        if not self._msg_base_size or not self._msg_full_size:
            return 0.0
        bw, bh = self._msg_base_size
        fw, fh = self._msg_full_size
        pw = (self.sw.x - bw) / max(1.0, fw - bw) if fw > bw else 0.0
        ph = (self.sh.x - bh) / max(1.0, fh - bh) if fh > bh else 0.0
        return max(pw, ph)

    def _set_dl_hover(self, on: bool):
        """下载多任务列表的悬停展开；衔接到控制页时保留列表外观直到胶囊淡出。"""
        on = bool(on and not self.expanded and self.compact.mode() == "download"
                  and self.compact.download_multi())
        if on == self._dl_hover:
            return
        self._dl_hover = on
        if on or not self.expanded:
            self._dl_visual_t.stop()
            self.compact.set_download_hover(on)
        else:
            self._dl_visual_t.start()
        if not on:
            self._dl_hover_seen = False
        self._kick()

    def _clear_compact_dl_visual(self):
        try:
            if self.expanded:
                self.compact.set_download_hover(False)
        except RuntimeError:
            pass

    def _dl_hover_progress(self) -> float:
        """任务列表相对初始胶囊展开了多少（0..1），用于判断用户确实看到了列表。"""
        if not self._dl_base_size or not self._dl_full_size:
            return 0.0
        bw, bh = self._dl_base_size
        fw, fh = self._dl_full_size
        pw = (self.sw.x - bw) / max(1.0, fw - bw) if fw > bw else 0.0
        ph = (self.sh.x - bh) / max(1.0, fh - bh) if fh > bh else 0.0
        return max(pw, ph)

    def _hover_page(self) -> str | None:
        """有未读消息时，悬停展开直接落到「消息」页（island.msg_auto_open 可关）。"""
        if self.unread <= 0 or not cfg.get("island.msg_auto_open", True):
            return None
        return "msg" if "msg" in self.nav.keys() else None

    def _open_page(self) -> str:
        """没有指定页面时：下载预览落到「控制」页；有未读消息落到「消息」页；否则主页。"""
        if self.compact.mode() == "download" and "ctl" in self.nav.keys():
            return "ctl"
        p = self._hover_page()
        if p:
            return p
        d = cfg.get("island.default_tab", "home") or "home"
        return d if d in self.nav.keys() else self.nav.keys()[0]

    def _expand_motion(self) -> tuple[float, float]:
        """展开动画的弹簧参数：用「时长 + 弹跳」（island.expand_duration_ms / expand_bounce）换算，
        默认 500ms、bounce 0.4（约 7% 过冲）——放慢之后仍带一点回弹，手感丝滑 Q 弹。"""
        ms = cfg.get("island.expand_duration_ms")
        bounce = cfg.get("island.expand_bounce")
        if ms is None:                     # 旧配置：只有刚度 / 阻尼比
            k = float(cfg.get("island.expand_stiffness", 235) or 235)
            r = float(cfg.get("island.expand_ratio", 0.9) or 0.9)
        else:
            k, r = spring_for(float(ms) / 1000.0, 0.4 if bounce is None else float(bounce))
        return max(40.0, min(900.0, k)), max(0.3, min(1.3, r))

    def _collapse_motion(self) -> tuple[float, float]:
        """收起比展开稍快一点（同一套手感，收的时候不拖沓）。"""
        k, r = self._expand_motion()
        return k * 1.5, max(0.3, min(1.3, r * 0.95))

    def _begin_expand_motion(self, w: float, h: float, k: float, r: float):
        """展开分两拍：先沿吸附边方向铺开，再让垂直方向跟上。

        吸附在底边时先左右铺满（带一点回弹），再向上长高；吸附在左右边时先上下铺开，
        再向屏幕内展开。两段弹簧在 40% 左右就交叠，所以不是生硬的两段式，但左右（或
        上下）两端的伸出过程清晰可见，不会被垂直方向一口气盖过去。
        """
        horiz = self.edge in ("top", "bottom")
        along, perp = (self.sw, self.sh) if horiz else (self.sh, self.sw)
        along_goal, perp_goal = (w, h) if horiz else (h, w)
        along_start = along.x
        ka = max(40.0, k * 0.86)
        ra = max(0.55, min(1.2, r * 0.94))
        kp = max(40.0, k * 0.82)
        rp = max(0.55, min(1.2, r * 1.06))
        along.to(along_goal, ka, ra)
        self._expand_perp = None
        if abs(along_goal - along_start) < 2.0:
            perp.to(perp_goal, kp, rp)
            return
        self._expand_perp = {
            "along": along, "perp": perp,
            "from": along_start, "to": along_goal,
            "goal": perp_goal, "k": kp, "r": rp,
            "t0": time.monotonic(),
        }

    def _advance_expand_motion(self):
        """沿边方向展开到 ~42% 时启动垂直轴；超时兜底避免弹簧被外部改动后卡住。"""
        p = self._expand_perp
        if p is None:
            return
        denom = p["to"] - p["from"]
        progress = 1.0 if abs(denom) < 1.0 else (p["along"].x - p["from"]) / denom
        if progress >= 0.42 or time.monotonic() - p["t0"] >= 0.24:
            self._expand_perp = None
            p["perp"].to(p["goal"], p["k"], p["r"])

    def expand(self, page: str | None = None):
        if self.mode != "anchored" or self._fs_hidden:
            return
        if not self.expanded:
            # 打开完整面板时，收起态的拖入提示 / 暂存小箱子让位给页面
            self._stash_box_open = False
            self._stash_box_press = None
            if self.compact.stash_drop_active or self.compact.stash_box:
                self.compact.clear_stash_all()
            # 没有指定页面时：有未读消息进消息页，没有未读就回到主页
            self.show_page(page or self._open_page())
        elif page:
            self.show_page(page)
        if not self.expanded:
            self.expanded = True
            if self._msg_hover:
                self._set_msg_hover(False)        # 已进入展开态：紧凑卡片保留外观平滑淡出
            if self._dl_hover:
                self._set_dl_hover(False)         # 下载列表顺势衔接控制页：保留列表外观淡出
            self.compact_a.to(0, 420, 1.0)
            self.glass_k.to(1.0, 520, 0.95)
            # 悬停按压形变平滑释放，不要在展开第一帧硬切回未按压状态
            self.poke.to(0.0, 320, 1.0)
            w, h = self.target_size()
            k, r = self._expand_motion()
            cw, ch = self.compact.size_hint()
            horiz = self.edge in ("top", "bottom")
            along_x, along_from, along_to = (self.sw.x, cw, w) if horiz else (self.sh.x, ch, h)
            frac = clamp((along_x - along_from) / max(1.0, along_to - along_from), 0.0, 1.0)
            if frac > 0.06:
                # 收起还没走完又移回来：剩余行程用更快的弹簧，否则只有一小段位移，看起来像"没有展开动画"
                k = min(1400.0, k * (1.0 + 1.6 * frac))
                r = min(1.1, r + 0.1 * frac)
            self._begin_expand_motion(w, h, k, r)
            self.content_a.snap(0)
            tw, th = self.target_size()
            self.content.setGeometry(self._content_rect(tw, th))   # 先隐藏，形状长大后再显示
            if self.passthrough():
                self._apply_passthrough()
            self._defer_show(self.pages[self.stack.currentIndex()])
            self.expanded_changed.emit(True)
        self._kick()

    def collapse(self, force: bool = False):
        if not self.expanded or (self.pinned() and not force):     # 图钉：保持展开（拖出暂存时 force 例外）
            return
        self.expanded = False
        self._expand_perp = None
        self.glass_k.to(0.42, 420, 1.0)
        self._msg_visual_t.stop()
        self._dl_visual_t.stop()
        self._msg_hover_seen = False
        self._dl_hover_seen = False
        self._set_msg_hover(False)
        self._set_dl_hover(False)
        self.compact.set_msg_hover(False)          # 衔接展开时保留了视觉状态，这里统一收尾
        self.compact.set_download_hover(False)
        self._dl_base_size = self._dl_full_size = None
        self.content_a.snap(0)
        self.content.hide()                   # 立即隐藏内容，玻璃形状再收回胶囊
        self.veil.hide()
        self.release_focus()
        if self.passthrough():
            self._apply_passthrough()
        self.locks.discard("pin")
        self.pages[self.stack.currentIndex()].on_hide()
        if cfg.get("island.last_tab") != self._page_key:
            cfg.set("island.last_tab", self._page_key)          # 下次（包括重启后）打开仍是这一页
        self.expanded_changed.emit(False)
        self._kick()

    def toggle(self, page: str | None = None):
        if page and page not in self.nav.keys():
            return
        if self.expanded and (page is None or page == self._page_key):
            if self.pinned():
                self.set_pinned(False)
            self.collapse()
        else:
            self.expand(page)
            self.locks.add("pin")

    def refresh_pages(self):
        hidden = cfg.get("island.hidden_pages") or []
        items = [(pg.key, pg.glyph, pg.title) for pg in self.pages if pg.key == "home" or pg.key not in hidden]
        current = self._page_key if any(key == self._page_key for key, _, _ in items) else "home"
        self.nav.set_items(items, current)
        self.show_page(current)

    def show_page(self, key: str, instant: bool = False):
        keys = self.nav.keys()
        if key not in keys:
            return
        now = time.monotonic()
        rapid = (now - getattr(self, "_page_t", 0.0)) < 0.18
        self._page_t = now
        old = self.stack.currentIndex()
        i = self.stack.indexOf(self.page_by_key[key])
        self._page_key = key
        self.nav.set_current(key, instant=instant, rapid=rapid)   # 横扫用更硬的弹簧，单次切换走果冻
        if i != old:
            if self.expanded:
                self.pages[old].on_hide()
            self.stack.setCurrentIndex(i)
            if self.expanded:
                self._defer_show(self.pages[i])
                if rapid or instant:
                    self._page_dy.snap(0)                       # 连续横扫不叠加落位动画
                else:
                    self._page_dy.snap(7)                       # 单次切页：保留一点"落下来"的手感
                    self._page_dy.to(0, 900, 0.90)
        if self.expanded:
            if rapid:
                # 横扫时先不改面板尺寸（否则每页都跳一次大小），等指针停下来再一次性收拢
                self._size_t.start()
            else:
                w, h = self.target_size()
                self._expand_perp = None
                self.sw.to(w, 900, 0.92)        # 面板尺寸跟着切页走：短促、干脆
                self.sh.to(h, 900, 0.92)
        self._kick()

    def _settle_size(self):
        """横扫结束、指针停住后，把面板尺寸一次性跟到当前页。"""
        if not self.expanded:
            return
        w, h = self.target_size()
        self._expand_perp = None
        self.sw.to(w, 900, 0.92)
        self.sh.to(h, 900, 0.92)
        self._kick()

    def _hover_nav(self, key: str):
        """鼠标在导航标签上停留：直接切到该页，不用点击。"""
        if not self.expanded or self.mode != "anchored" or self.passthrough():
            return
        if key == self._page_key:
            return
        self.show_page(key)          # 悬停也走弹簧：单次切换是果冻回弹，快速横扫自动变硬

    def _apply_page_bounce(self):
        """把切页弹簧的偏移落到当前页面；布局把它归零后由这里逐帧校正。"""
        i = self.stack.currentIndex()
        if not self.pages or not (0 <= i < len(self.pages)):
            return
        pg = self.pages[i]
        dy = round(self._page_dy.x)
        if dy:
            pg.move(0, dy)
        elif pg.pos().y() != 0:
            pg.move(0, 0)

    def _defer_show(self, pg):
        """页面的数据刷新稍后执行，让形变动画先跑起来。"""
        def run():
            try:
                if self.expanded and self.pages[self.stack.currentIndex()] is pg:
                    pg.on_show()
            except RuntimeError:
                pass                      # 窗口或页面已经销毁（退出 / 测试清理）
        QtCore.QTimer.singleShot(16, run)   # 只等一帧：动画先起步，页面数据随后刷新，不抢第一帧

    def page_size_changed(self):
        """页面内容高度变化时由页面调用。"""
        if self.expanded:
            w, h = self.target_size()
            if self._expand_perp is not None:
                # 展开第一阶段还没启动垂直轴：只更新目标高度，别抢跑把纵向动画截断
                if self._expand_perp["perp"] is self.sh:
                    self._expand_perp["goal"] = h
                elif self._expand_perp["along"] is self.sh:
                    self._expand_perp["to"] = h
                    self.sh.to(h, self.sh.k, self.sh.c / (2 * math.sqrt(max(1.0, self.sh.k))))
                self._kick()
                return
            self.sh.to(h, 900, 0.92)        # 和切页同一套参数：内容变高时不要另起一段慢悠悠的动画
            self._kick()

    def activity(self, act: dict, duration: float = 2.4):
        self.compact.show_activity(act, duration)
        self._kick()

    def _set_content_opacity(self, a: float):
        """不再使用 QGraphicsOpacityEffect：在透明分层窗口里，带效果的子控件会单独重绘，
        偶尔出现"有内容、没有玻璃底"的帧。内容改为：形状长到约 70% 后直接显示（被形状裁剪），收起时立即隐藏。"""
        return

    # ================================================================ 收起态暂存箱
    def external_drag_over(self, on: bool):
        """外部文件 / 文本拖到收起态上方：张开的箱子动画；离开则恢复原状。"""
        on = bool(on)
        if self.mode != "anchored" or self.expanded or self._fs_hidden or self.passthrough():
            if not on and not self.expanded:
                self.external_drag_over_off()
            return
        if on:
            if self._msg_hover:
                self._set_msg_hover(False)
            if self._dl_hover:
                self._set_dl_hover(False)
            self._hover_since = self._out_since = None
            self._click_timer.stop()
            self._press = None
            self._stash_box_press = None
            if self.poke.target != 0.0:
                self.poke.to(0.0, 300, 0.5)
            was = self.compact.stash_drop_active
            self.compact.set_stash_drop(True)
            if not was:
                self._kick()
        else:
            self.external_drag_over_off()

    def external_drag_over_off(self):
        if not self.compact.stash_drop_active:
            return
        self.compact.set_stash_drop(False)
        self._hover_since = self._out_since = None
        self._kick()

    def external_drop(self):
        """拖放落点已由过滤器处理：先结束"松手放进暂存箱"提示，再交给小箱子显示。"""
        self._hover_since = self._out_since = None
        self.compact.set_stash_drop(False)
        self._kick()

    @staticmethod
    def _stash_counts(items: list[dict]) -> tuple[int, int]:
        nf = sum(1 for i in items if i.get("kind") == "file")
        return nf, len(items) - nf

    def show_stash_box(self, items: list[dict] | None):
        """收起态接收到暂存内容：以小箱子形态显示最近几条，保持可拖出。"""
        if self.mode != "anchored" or self.expanded or self._fs_hidden:
            return
        rows = [dict(i) for i in (items or []) if isinstance(i, dict)]
        self.compact.set_stash_drop(False)
        self._hover_since = self._out_since = None
        self._press = None
        self._stash_box_press = None
        self._click_timer.stop()
        if self.poke.target != 0.0:
            self.poke.to(0.0, 300, 0.5)
        if self._msg_hover:
            self._set_msg_hover(False)
        if self._dl_hover:
            self._set_dl_hover(False)
        self._stash_box_open = bool(rows)
        self.compact.set_stash_box(rows, self._stash_counts(rows))
        self._kick()

    def sync_stash_box(self, items: list[dict] | None):
        """小箱子保持打开时同步内容（新拖入 / 删除）：空了就收起。"""
        if self.expanded or not (self._stash_box_open or self.compact.stash_box):
            return
        rows = [dict(i) for i in (items or []) if isinstance(i, dict)]
        if not rows:
            self.dismiss_stash_box()
            return
        self.compact.set_stash_box(rows, self._stash_counts(rows))
        self._kick()

    def dismiss_stash_box(self):
        if not (self._stash_box_open or self.compact.stash_box or self.compact.stash_drop_active):
            return
        self._stash_box_open = False
        self._stash_box_press = None
        self.compact.clear_stash_all()
        self._hover_since = self._out_since = None
        self._kick()

    def _open_stash_from_box(self):
        """点击小箱子（非拖出）：展开完整暂存页。"""
        self.dismiss_stash_box()
        self._hover_since = self._out_since = None
        self._press = None
        self._stash_box_press = None
        self._click_timer.stop()
        self.expand("stash" if "stash" in self.nav.keys() else None)
        if self.expanded:
            self.locks.add("pin")
            QtCore.QTimer.singleShot(600, lambda: self.locks.discard("pin"))

    def _start_compact_stash_drag(self, item: dict):
        """从小箱子某一行直接拖出文件 / 文本。"""
        if not isinstance(item, dict):
            return
        kind = item.get("kind")
        if kind == "file":
            path = str(item.get("path") or "")
            if not os.path.exists(path):
                self.activity({"glyph": G.STASH, "title": "暂存", "sub": "原文件或文件夹当前不可用"}, 3.0)
                return
            from .pages.stash import file_mime
            mime = file_mime(path)
            drag_path = path
        elif kind == "text":
            from .pages.stash import text_mime
            text = str(item.get("text") or "")
            if not text.strip():
                return
            mime = text_mime(text)
            drag_path = ""
        else:
            return
        # 取对应行的画面作为拖拽缩略图
        pm = None
        row_rect = QtCore.QRectF()
        for it, rr in self.compact.stash_rows:
            if it.get("id") == item.get("id"):
                row_rect = rr
                break
        try:
            if not row_rect.isEmpty():
                rect = row_rect.toAlignedRect().intersected(self.rect())
                if rect.isValid() and not rect.isEmpty():
                    pm = self.grab(rect)
            if pm is None or pm.isNull():
                pm = self.grab()
        except Exception:  # noqa: BLE001
            pm = None
        drag = QtGui.QDrag(self)
        drag.setMimeData(mime)
        if pm is not None and not pm.isNull():
            drag.setPixmap(pm)
            cur = QtGui.QCursor.pos() - self._win_origin
            hs = QtCore.QPoint(int(clamp(cur.x() - row_rect.x(), 10, max(10, pm.width() - 2))),
                               int(clamp(cur.y() - row_rect.y(), 8, max(8, pm.height() - 2))))
            drag.setHotSpot(hs)
        self._stash_box_press = None
        self.begin_stash_drag()
        accepted = False
        try:
            res = drag.exec(Qt.DropAction.CopyAction, Qt.DropAction.CopyAction)
            accepted = res != Qt.DropAction.IgnoreAction
        finally:
            pos = QtGui.QCursor.pos()
            self.finish_stash_drag(drag_path, pos, accepted)
            self.compact_stash_dragged_out.emit(drag_path, pos, accepted)

    # ================================================================ 暂存拖出
    def begin_stash_drag(self):
        """文件 / 文本卡片开始拖出：拖拽期间不响应悬停收起，也不隐藏内容窗口。"""
        self._stash_drag = True
        self._hover_since = self._out_since = None
        self._click_timer.stop()
        self._press = None

    def finish_stash_drag(self, path: str, pos: QtCore.QPoint, accepted: bool):
        """drag.exec 返回后调用：稍微让出一帧，等系统把拖拽图标清掉再收起并开始监视传输。"""
        self._stash_finish = (str(path or ""), QtCore.QPoint(pos), bool(accepted))
        if not accepted:
            self._stash_drag = False
            self._stash_finish = None
            self._kick()
            return
        QtCore.QTimer.singleShot(20, self._finalize_stash_drag)

    def _finalize_stash_drag(self):
        self._stash_drag = False
        self._hover_since = self._out_since = None
        fin, self._stash_finish = self._stash_finish, None
        if not fin or not fin[2]:
            self._kick()
            return
        if self.expanded:
            self.locks.discard("pin")
            self.release_focus()
            self.collapse(force=True)         # 拖出去后主动收起，收起态显示传输进度
        elif self._stash_box_open or self.compact.stash_box:
            # 从小箱子拖出且目标已接受：收起小箱子，让位给文件传输进度预览
            self.dismiss_stash_box()
        self._kick()

    # ================================================================ 拖动
    def begin_drag(self, gpos: QtCore.QPoint | None = None):
        if self.mode == "drag" or self.passthrough():
            return
        gpos = QtCore.QPointF(gpos or QtGui.QCursor.pos())
        c = self.body.center() + QtCore.QPointF(self._win_origin)
        if self.expanded:
            self.expanded = False
            self._expand_perp = None
            self.content_a.snap(0)
            self._set_content_opacity(0)
            self.content.hide()
            self.release_focus()
            self.locks.discard("pin")
            self.pages[self.stack.currentIndex()].on_hide()
            self.expanded_changed.emit(False)
            # 收成胶囊，中心向鼠标靠拢
            c = QtCore.QPointF(gpos)
        self.compact_a.to(1, 500, 1.0)
        cw, ch = self.compact.size_hint()
        self.sw.to(cw, 300, 0.55)
        self.sh.to(ch, 300, 0.55)
        self.mode = "drag"
        self.fx.snap(c.x())
        self.fy.snap(c.y())
        self.drag_off = c - gpos
        if not (self.body.contains(QtCore.QPointF(gpos) - QtCore.QPointF(self._win_origin))):
            self.drag_off = QtCore.QPointF(0, 0)
        QtWidgets.QApplication.setOverrideCursor(Qt.CursorShape.ClosedHandCursor)
        self._kick()

    def _drag_target(self):
        cursor = QtGui.QCursor.pos()
        target = QtCore.QPointF(cursor) + self.drag_off
        screen = QtGui.QGuiApplication.screenAt(cursor)
        if screen and screen != self.scr:
            self.scr = screen
            self.neck_edge = None
            self.neck_s.snap(0)
            self.drips.clear()
            # 不让弹簧穿过不同 DPI 的屏幕之间没有逻辑坐标的区域。
            self.fx.snap(target.x())
            self.fy.snap(target.y())
        return target

    def _end_drag(self):
        QtWidgets.QApplication.restoreOverrideCursor()
        c = self._drag_target()
        R = self._avail()
        w, h = self.sw.target, self.sh.target
        body = QtCore.QRectF(c.x() - w / 2, c.y() - h / 2, w, h)
        gaps = {
            "top": body.top() - R.top(),
            "bottom": R.bottom() + 1 - body.bottom(),
            "left": body.left() - R.left(),
            "right": R.right() + 1 - body.right(),
        }
        # 横向的边更"吸"一点（胶囊横放时贴左右边比较少见）
        weights = {"top": 1.0, "bottom": 1.0, "left": 1.35, "right": 1.35}
        edge = min(gaps, key=lambda k: gaps[k] * weights[k])
        self.edge = edge
        horiz = edge in ("top", "bottom")
        along0 = c.x() if horiz else c.y()
        v_along = self.fx.v if horiz else self.fy.v
        # 速度投影：朝边缘运动 => gap 减小
        v_toward = (-self.fy.v if edge == "top" else self.fy.v if edge == "bottom"
                    else -self.fx.v if edge == "left" else self.fx.v)
        self.along.snap(along0)
        self.along.v = v_along
        lo, hi = self._along_range(edge, w, h)
        self.along.to(clamp(along0, lo, hi), 240, 0.74)
        self.gap.snap(max(-4.0, gaps[edge]))
        self.gap.v = -v_toward
        self.gap.to(0, 300, 0.38)
        self.mode = "snap"
        if self.neck_edge and self.neck_edge != edge:
            self._break_neck()
        self._kick()

    def _break_neck(self):
        if not self.neck_edge:
            return
        e = self.neck_edge
        horiz = e in ("top", "bottom")
        c = self.body.center() + QtCore.QPointF(self._win_origin)
        s = Spring(7.5, 160, 0.45, 0.05)
        s.to(0)
        self.drips.append({"edge": e, "line": self._line(e), "c": c.x() if horiz else c.y(), "r": s})
        self.neck_edge = None
        self.neck_s.snap(0)

    # ================================================================ 每帧
    def _set_frame_interval(self, interval: int) -> None:
        # 活跃 QTimer 即使设置相同间隔也会重启；只在切换帧率时调整。
        if self.timer.interval() != interval:
            self.timer.setInterval(interval)

    def _kick(self):
        if not self.timer.isActive():
            self._set_frame_interval(16)
            self._last = time.perf_counter()
            self.timer.start()
        elif self.mode != "anchored" or not (self.sw.rest and self.sh.rest and self.poke.rest and self.pos_s.rest):
            # 从空闲态进入展开、拖动或按压时，立即恢复动画的原定帧率。
            self._set_frame_interval(16)

    def _needs_frames(self) -> bool:
        if self.mode != "anchored" or self.drips or self._bd_prev is not None:
            return True
        if not self._page_dy.rest:
            return True                      # 切页回弹还没停
        if self._strip_until > time.monotonic():
            return True                      # 细边临时让位给预览：到点前保持动画，好让细边收回去
        if getattr(self, "_expand_perp", None) is not None:
            return True                      # 展开第一阶段还在等垂直轴启动
        for s in (self.sw, self.sh, self.content_a, self.compact_a, self.neck_s, self.pos_s, self.poke, self.glass_k):
            if not s.rest:
                return True
        if not self.expanded:
            if self.compact.busy():
                return True              # 收起态预览/活动还在播放动画
            if not self._fs_hidden and not self.edge_strip:
                # 液态玻璃保持静止：收起空闲时不空转 30fps，只在数据/背景变化或分钟翻牌时唤醒一帧。
                # 其他主题仍有沿边流光动画，维持原有帧率。
                return not theme.pal.get("liquid")
        return False

    def _tick(self):
        now = time.perf_counter()
        dt = min(1 / 30, max(1 / 240, now - self._last))
        self._last = now

        if self.mode == "drag":
            if not (user32.GetAsyncKeyState(0x01) & 0x8000):
                self._end_drag()
            else:
                cp = self._drag_target()
                self.fx.to(cp.x())
                self.fy.to(cp.y())
        if not self.expanded:
            self._expand_perp = None
            self.compact.vertical = self.mode == "anchored" and self.edge in ("left", "right")
            cw, ch = self.target_size()
            if abs(self.sw.target - cw) > 0.5 or abs(self.sh.target - ch) > 0.5:
                if self.content_a.x < 0.12:
                    ck, cr = self._collapse_motion()
                    self.sw.to(cw, ck, cr)
                    self.sh.to(ch, ck, cr)
                    if self.compact_a.target < 1:
                        self.compact_a.to(1, 420, 1.0)
        else:
            w, h = self.target_size()
            # 形状长到约 88% 就显示内容：内容被形状裁剪，配合玻璃面纱渐显，避免"长完再突然出现"
            if self.sh.x >= h * 0.88 and self.sw.x >= w * 0.88 and self.content_a.target < 1:
                self.content_a.snap(0)
                self.content_a.to(1, 420, 1.0)
                tw, th = self.target_size()
                self.content.setGeometry(self._content_rect(tw, th, self.body))
                self.content.show()
                self.veil.setGeometry(self.content.geometry())
                self.veil.alpha = 1.0
                self.veil.show()
                self.veil.raise_()

        for s in (self.sw, self.sh, self.fx, self.fy, self.along, self.gap, self.neck_s,
                  self.content_a, self.compact_a, self.poke, self.pos_s, self._page_dy, self.glass_k):
            s.step(dt)
        self._advance_expand_motion()
        if abs(self.poke.x) > 0.01 or self.poke.target:
            if self._poke_sm.isNull():
                self._poke_sm = QtCore.QPointF(self._poke_pt)
            self._poke_sm += (self._poke_pt - self._poke_sm) * 0.3
        if self.expanded:
            # 展开态：越过目标后不再回落到目标以下（保留过冲回弹，但不会比内容小）
            for sp, key in ((self.sw, "w"), (self.sh, "h")):
                if self._floor_t.get(key) != sp.target:
                    self._floor_t[key] = sp.target
                    self._floor_on[key] = sp.x >= sp.target
                if sp.x >= sp.target:
                    self._floor_on[key] = True
                elif self._floor_on.get(key):
                    sp.x, sp.v = sp.target, 0.0
        for d in self.drips:
            d["r"].step(dt)
        self.drips = [d for d in self.drips if not (d["r"].rest or d["r"].x < 0.3 and d["r"].v < 0)]

        if self.mode == "snap" and self.along.rest and self.gap.rest:
            self.mode = "anchored"
            self._place_nav()
            if self.pinned():
                QtCore.QTimer.singleShot(80, self.expand)
            R = self._avail()
            horiz = self.edge in ("top", "bottom")
            self.pos_frac = clamp(((self.along.x - R.left()) / R.width()) if horiz
                                  else ((self.along.x - R.top()) / R.height()), 0, 1)
            self.pos_s.snap(self.pos_frac)
            cfg.set("island.edge", self.edge, save=False)
            cfg.set("island.pos", round(self.pos_frac, 4), save=False)
            screens = QtGui.QGuiApplication.screens()
            cfg.set("island.screen_name", self.scr.name(), save=False)
            cfg.set("island.screen", screens.index(self.scr) if self.scr in screens else 0)
            self.neck_edge = self.edge
            self.neck_s.to(1)

        # 收起时：内容淡出完成后隐藏
        if not self.expanded and self.content.isVisible() and self.content_a.x < 0.05:
            self.content.hide()
            self._set_content_opacity(0)
        if self.veil.isVisible():
            a = clamp(1.0 - self.content_a.x, 0.0, 1.0)
            if a <= 0.01 or not self.content.isVisible():
                self.veil.hide()
            else:
                self.veil.alpha = a
                if self.veil.geometry() != self.content.geometry():
                    self.veil.setGeometry(self.content.geometry())
                self.veil.update()

        self._update_geometry()
        if self.expanded:
            self._apply_page_bounce()
        if not self._needs_frames() and self.mode == "anchored":
            self.timer.stop()
            self._set_frame_interval(16)
            # 空闲停帧后，在下个整分钟唤醒一次刷新时钟（液态玻璃静止时没有其他动画驱动重绘）。
            if not self._clock_t.isActive():
                rem = 60.0 - (time.time() % 60.0) + 0.08
                self._clock_t.start(max(200, int(rem * 1000)))
        elif self.mode == "anchored" and self.sw.rest and self.sh.rest and self.poke.rest \
                and self.pos_s.rest and self.glass_k.rest and self.compact_a.rest and not self.expanded:
            # 只有常态动画：表情 / 音乐律动 / 提醒时 60fps，空闲（只有圆角呼吸）时 30fps
            self._set_frame_interval(16 if self.compact.busy() else 33)
        else:
            self._set_frame_interval(16)

    # ================================================================ 形状计算
    def _nearest_edge(self, body: QtCore.QRectF) -> tuple[str, float]:
        R = self._avail()
        gaps = {
            "top": body.top() - R.top(),
            "bottom": R.bottom() + 1 - body.bottom(),
            "left": body.left() - R.left(),
            "right": R.right() + 1 - body.right(),
        }
        e = min(gaps, key=gaps.get)
        return e, gaps[e]

    @staticmethod
    def _gap_to(edge: str, body: QtCore.QRectF, line: float) -> float:
        return {"top": body.top() - line, "bottom": line - body.bottom(),
                "left": body.left() - line, "right": line - body.right()}[edge]

    def _update_geometry(self, force: bool = False):
        strip = self.edge_strip and self.mode == "anchored" and not self.expanded
        w = max(STRIP_DEPTH if self.edge_strip else 40.0, self.sw.x)
        h = max(STRIP_DEPTH if self.edge_strip else 24.0, self.sh.x)
        vx = vy = 0.0
        squash = 0.0
        if self.mode == "anchored":
            pk = clamp(self.poke.x, -0.5, 1.2)
            if abs(pk) > 0.002 and not strip:
                # 可穿透时被鼠标"按住"：整颗水滴朝屏幕边压扁、略微变宽，松开后带回弹
                # 展开时继续沿用到按压弹簧收敛，避免第一帧突然弹回造成衔接跳变
                if self.edge in ("top", "bottom"):
                    h, w = h * (1 - 0.16 * pk), w * (1 + 0.05 * pk)
                else:
                    w, h = w * (1 - 0.16 * pk), h * (1 + 0.05 * pk)
            a = self._anchor_along(w, h)
            c = self._center_on_edge(self.edge, a, 0, w, h)
            if strip and self.edge == "bottom":
                c.setY(c.y() - 1)
            elif strip and self.edge == "right":
                c.setX(c.x() - 1)
            self.neck_edge = self.edge
        elif self.mode == "snap":
            g = self.gap.x
            if g < 0:                       # 冲过边缘 -> 挤压
                squash = -g
                g = 0.0
            horiz = self.edge in ("top", "bottom")
            if horiz:
                h2 = max(h * 0.62, h - squash)
                w = w + squash * 1.1
                h = h2
            else:
                w2 = max(w * 0.62, w - squash)
                h = h + squash * 1.1
                w = w2
            c = self._center_on_edge(self.edge, self.along.x, g, w, h)
            va, vg = self.along.v, self.gap.v
            vx, vy = {"top": (va, vg), "bottom": (va, -vg), "left": (vg, va), "right": (-vg, va)}[self.edge]
            if self.neck_edge is None and g < JOIN:
                self.neck_edge = self.edge
                self.neck_s.snap(0)
                self.neck_s.to(1, 520, 1.0)
        else:  # drag
            c = QtCore.QPointF(self.fx.x, self.fy.x)
            vx, vy = self.fx.v, self.fy.v
        body = QtCore.QRectF(c.x() - w / 2, c.y() - h / 2, w, h)

        if self.mode == "drag":
            if self.neck_edge:
                gn = self._gap_to(self.neck_edge, body, self._line(self.neck_edge))
                if gn > BREAK:
                    self._break_neck()
            if not self.neck_edge:
                e, g = self._nearest_edge(body)
                if g < JOIN:
                    self.neck_edge = e
                    self.neck_s.snap(0)
                    self.neck_s.to(1, 520, 1.0)

        # ---- 窗口位置：让本体大致居中，并夹在屏幕内（避免跨屏缩放） ----
        sg = self.scr.geometry()
        if self.mode == "anchored":
            # 吸附时窗口贴住吸附边、位置固定：展开 / 收起 / 切页都不移动窗口
            # （移动分层窗口与重绘不是原子操作，会出现内容错位、没有玻璃底的帧）
            R = self._avail()
            line = self._line(self.edge)
            if self.edge in ("top", "bottom"):
                a = R.left() + self.pos_s.x * R.width()
                cx_, cy_ = a, (line - 4 + WIN_H / 2) if self.edge == "top" else (line + 4 - WIN_H / 2)
            else:
                a = R.top() + self.pos_s.x * R.height()
                cx_, cy_ = ((line - 4 + WIN_W / 2) if self.edge == "left" else (line + 4 - WIN_W / 2)), a
            wx = int(clamp(round(cx_ - WIN_W / 2), sg.left(), sg.right() + 1 - WIN_W))
            wy = int(clamp(round(cy_ - WIN_H / 2), sg.top(), sg.bottom() + 1 - WIN_H))
        else:
            wx = int(clamp(round(c.x() - WIN_W / 2), sg.left(), sg.right() + 1 - WIN_W))
            wy = int(clamp(round(c.y() - WIN_H / 2), sg.top(), sg.bottom() + 1 - WIN_H))
        origin = QtCore.QPoint(wx, wy)
        if origin != self._win_origin or force:
            self._win_origin = origin
            self.move(origin)
        off = QtCore.QPointF(-wx, -wy)
        lbody = body.translated(off)

        # ---- 半径 ----
        base_r = min(h / 2, w / 2, 30.0)
        if self.expanded or h > 60:
            base_r = min(30.0, h / 2, w / 2)
        t_now = time.perf_counter() - self._t0
        fillet = FILLET
        if self.mode == "anchored" and not self.expanded and not theme.pal.get("liquid"):
            fillet *= 1.0 + 0.07 * math.sin(t_now * 1.7)            # 常态：圆角轻微"呼吸"（液态玻璃不做）
        fillet += min(12.0, (abs(self.sw.v) + abs(self.sh.v)) * 0.012)   # 形变越快，液面拉得越开

        path = QtGui.QPainterPath()
        neck = None
        gap_n = 0.0
        if self.neck_edge and not strip:
            ne = self.neck_edge
            line = self._line(ne)
            gap_n = max(0.0, self._gap_to(ne, body, line))
            t = clamp(gap_n / BREAK, 0, 1)
            corner_r = base_r * smooth(t * 1.8)
            corner_r = lerp(base_r, corner_r, self.neck_s.x)
            radii = tuple(corner_r if flag else base_r for flag in edge_corners(ne))
            horiz = ne in ("top", "bottom")
            along_c = body.center().x() if horiz else body.center().y()
            length = w if horiz else h
            lline = line + (-wy if horiz else -wx)
            neck = neck_path(ne, lline, along_c + (-wx if horiz else -wy), length, gap_n, t,
                             self.neck_s.x, fillet, corner_r)
        else:
            radii = (base_r,) * 4
        self._body_radii = radii          # 边缘透镜要按同样的圆角做内缩环带

        speed = math.hypot(vx, vy)
        playing_wave = (self.mode == "anchored" and not strip and not self.expanded and self.compact.mode() == "media"
                        and self.compact.playing())
        poking = self.mode == "anchored" and not strip and not self.expanded and abs(self.poke.x) > 0.01
        # 展开过程中按压形变由 w/h 的轻微挤压释放来延续；不再用几百段折线做整体凹陷。
        # 大面板上对折线路径做填充/裁剪/发光会让单帧绘制飙到 20ms+，展开动画掉到 30fps。
        if speed > 30 or playing_wave or poking:
            pts = body_points(lbody, radii, 4.0)
            wave = None
            poke_params = None
            if poking:
                # 按压：沿"远离屏幕边"的方向整体位移（不是沿中心放射方向），外侧半边（含两端圆角）都参与
                ppt = self._poke_sm - QtCore.QPointF(wx, wy)
                amp = clamp(self.poke.x, -0.6, 1.2) * 8.0
                farv = {"top": (0, 1), "bottom": (0, -1), "left": (1, 0), "right": (-1, 0)}[self.edge]
                horiz = farv[0] == 0
                c_u = lbody.center().x() if horiz else lbody.center().y()
                half = max(20.0, (lbody.width() if horiz else lbody.height()) / 2)
                depth = lbody.height() if horiz else lbody.width()
                u0 = clamp((ppt.x() if horiz else ppt.y()), c_u - half, c_u + half)
                sig = half * 0.5
                near_line = {"top": lbody.top(), "bottom": lbody.bottom(), "left": lbody.left(), "right": lbody.right()}[self.edge]
                poke_params = (amp, farv, horiz, u0, sig, near_line, depth)
            else:
                poke_params = None
            if playing_wave:
                pk = clamp(self.peak_fn() * 1.5, 0, 1)
                far = {"top": (0, 1), "bottom": (0, -1), "left": (1, 0), "right": (-1, 0)}[self.edge]
                tt = t_now

                prev = wave

                def wave(px, py, nx, ny, pk=pk, far=far, tt=tt, prev=prev):
                    extra = prev(px, py, nx, ny) if prev else 0.0
                    wgt = max(0.0, nx * far[0] + ny * far[1])
                    if wgt < 0.3:
                        return extra
                    u = px if far[0] == 0 else py
                    return extra + pk * 2.4 * wgt * wgt * math.sin(u * 0.09 - tt * 7.0)
            pts = deform(pts, lbody.center().x(), lbody.center().y(), vx, vy,
                         min(w, h) / 2 + 12, wave)
            if poke_params is not None:
                amp, farv, horiz, u0, sig, near_line, depth = poke_params
                out = []
                for px, py in pts:
                    v = abs((py if horiz else px) - near_line)          # 离屏幕边的距离
                    wgt = clamp((v - depth * 0.3) / (depth * 0.7), 0.0, 1.0)
                    if wgt > 0:
                        d = ((px if horiz else py) - u0) / sig
                        g = math.exp(-0.5 * d * d)
                        disp = amp * wgt * wgt * (-g + 0.35 * (1.0 - g))   # 光标处凹进，其余略鼓（体积守恒）
                        px += farv[0] * disp
                        py += farv[1] * disp
                    out.append((px, py))
                pts = out
            body_p = poly_path(pts)
        else:
            body_p = body_path(lbody, radii)
        path = body_p
        depth = h if self.edge in ("top", "bottom") else w
        if (self.mode == "anchored" and self.neck_edge == self.edge and gap_n < 1e-6
                and self.neck_s.rest and abs(self.neck_s.x - 1) < 1e-6
                and speed <= 30 and not playing_wave and not poking
                and depth >= base_r + fillet):
            path = anchored_path(lbody, self.edge, fillet, base_r)
        elif neck is not None and not neck.isEmpty():
            path = path.united(neck)
        for d in self.drips:
            e = d["edge"]
            horiz = e in ("top", "bottom")
            lline = d["line"] + (-wy if horiz else -wx)
            dp = drip_path(e, lline, d["c"] + (-wx if horiz else -wy), max(0.0, d["r"].x))
            if not dp.isEmpty():
                path = path.united(dp)
        path.setFillRule(Qt.FillRule.WindingFill)

        old = self.path.boundingRect().toAlignedRect()
        self.path = path
        self.body = lbody
        new = path.boundingRect().toAlignedRect()
        dirty = old.united(new).adjusted(-16, -16, 16, 16)

        # ---- 内容区 ----
        if self.content.isVisible() and self.expanded:   # 收起淡出时保持原尺寸，不再挤压内容
            tw, th = self.target_size()
            cr = self._content_rect(tw, th, lbody)
            if cr != self.content.geometry():
                self.content.setGeometry(cr)
            vis = lbody.toAlignedRect().intersected(cr).translated(-cr.topLeft())
            # 只在遮罩真正变化时设置：每帧 setMask/clearMask 会让内容单独重绘一遍，出现没有玻璃底的帧
            want = vis if vis.size() != cr.size() else None
            if want != self._mask_rect:
                self._mask_rect = want
                if want is None:
                    self.content.clearMask()
                else:
                    self.content.setMask(QtGui.QRegion(want))

        # ---- 毛玻璃采样（后台线程）：覆盖当前形状 + 目标形状，一次截图够整段展开动画用 ----
        self._request_backdrop()
        self.update(dirty)

    def _content_rect(self, tw, th, lbody: QtCore.QRectF | None = None) -> QtCore.QRect:
        """内容区：贴着吸附边、沿边居中（窗口坐标）。"""
        if lbody is None:
            c = self._center_on_edge(self.edge, self._anchor_along(tw, th), 0, tw, th) - QtCore.QPointF(self._win_origin)
            return QtCore.QRect(round(c.x() - tw / 2), round(c.y() - th / 2), round(tw), round(th))
        cr = QtCore.QRect(round(lbody.center().x() - tw / 2), round(lbody.top()), round(tw), round(th))
        if self.edge == "bottom" and self.mode == "anchored":
            cr.moveBottom(round(lbody.bottom()))
        return cr

    def _place_nav(self):
        """吸附在屏幕底边时，导航栏放到面板最下方（靠近吸附边），其余位置放在最上方。"""
        bottom = self.edge == "bottom"
        self.nav.set_icons_only(self.mode == "anchored" and self.edge in ("left", "right"))
        self.nav.refresh()          # 面板宽度/导航形态变了：当前项底块重新滑到正确位置
        if bottom == self._nav_bottom:
            return
        self._nav_bottom = bottom
        lay = self._content_lay
        lay.removeWidget(self.nav)
        lay.removeWidget(self.stack)
        if bottom:
            lay.setContentsMargins(PAD, PAD, PAD, PAD - 2)
            lay.addWidget(self.stack, 1)
            lay.addWidget(self.nav)
        else:
            lay.setContentsMargins(PAD, PAD - 2, PAD, PAD)
            lay.addWidget(self.nav)
            lay.addWidget(self.stack, 1)

    def _request_backdrop(self):
        moving = self.mode != "anchored" or not (self.sw.rest and self.sh.rest and self.pos_s.rest)
        if self.mode == "anchored":
            tw, th = self.target_size()
            tc = self._center_on_edge(self.edge, self._anchor_along(tw, th), 0, tw, th)
            g = QtCore.QRectF(tc.x() - tw / 2, tc.y() - th / 2, tw, th).toAlignedRect()
            if not self.expanded:
                # 收起时也预先截取展开尺寸的背景：打开的第一帧就有正确的玻璃，不会闪
                ew, eh = self.expanded_size()
                ec = self._center_on_edge(self.edge, self._anchor_along(ew, eh), 0, ew, eh)
                g = g.united(QtCore.QRectF(ec.x() - ew / 2, ec.y() - eh / 2, ew, eh).toAlignedRect())
            if not (self.sw.rest and self.sh.rest):
                g = g.united(self.body.toAlignedRect().translated(self._win_origin))
            pad = 40                      # 覆盖两侧表面张力圆角
        else:
            g = self.path.boundingRect().toAlignedRect().translated(self._win_origin)
            pad = 90
        g = g.adjusted(-pad, -pad, pad, pad)
        q = 16                            # 对齐网格：区域不随轮廓的细微变化而抖动
        x0, y0 = (g.left() // q) * q, (g.top() // q) * q
        x1, y1 = -((-(g.right() + 1)) // q) * q, -((-(g.bottom() + 1)) // q) * q
        g = QtCore.QRect(x0, y0, x1 - x0, y1 - y0)
        if moving:
            interval = 1 / 40
        else:
            fps = max(2.0, float(cfg.get("island.blur_fps", 10)))
            interval = 1 / (fps if self.expanded else min(fps, 2.0))   # 收起静止时身后画面变化不敏感
            if self.capture_visible():
                # 参与截图时，每次取背景都要临时把自己排除约 17ms：静止时降低频率，
                # 让截图 / 录屏几乎总能拍到灵动岛（动画、拖动时仍高频刷新）
                interval = 1 / (1.5 if self.expanded else 1.0)
        need = self.path.boundingRect().toAlignedRect().translated(self._win_origin).intersected(self.scr.geometry())
        self.backdrop.request(self.scr, g, interval, urgent=not self.backdrop.covers(need))

    def _bg_lum(self, gpt: QtCore.QPoint):
        """全局坐标 -> 该点玻璃「最终」亮度（已算上压暗层与 Plus 提亮）。

        文字绘制前用这个值决定用浅字还是深字：白背景压深字，深背景留白字。
        取样自背景小图，所以是模糊后的区域平均，不会因为一个白像素就翻色。
        """
        tiny, rect, _ = self.backdrop.state
        if tiny is None or tiny.isNull() or rect.width() < 2 or rect.height() < 2:
            return None
        if not rect.contains(gpt):
            return None
        fx = (gpt.x() - rect.x()) / rect.width()
        fy = (gpt.y() - rect.y()) / rect.height()
        x = min(tiny.width() - 1, max(0, int(fx * tiny.width())))
        y = min(tiny.height() - 1, max(0, int(fy * tiny.height())))
        c = tiny.pixelColor(x, y)
        base = 0.2126 * c.redF() + 0.7152 * c.greenF() + 0.0722 * c.blueF()
        d = max(0.0, min(1.0, (theme.luminance - 0.32) / 0.68)) * (86 / 255)
        v = base * (1.0 - d) + 0.05 * d
        if theme.pal.get("liquid"):
            v += 0.07                      # _paint_glass 里的 Plus 提亮
        return max(0.0, min(1.0, v))

    def _on_backdrop(self, changed: bool):
        theme.probe_gen += 1
        theme.feed_luminance(self.backdrop.luminance)
        if not changed:
            return
        if self._bd_shown is not None and self._bd_shown[0] is not self.backdrop.state[0]:
            self._bd_prev = self._bd_shown            # 旧背景淡出、新背景淡入
            self._bd_fade_t0 = time.perf_counter()
        self._kick()

    # ================================================================ 绘制
    def paintEvent(self, e):
        p = QtGui.QPainter(self)
        p.setRenderHint(QtGui.QPainter.RenderHint.Antialiasing)
        p.setRenderHint(QtGui.QPainter.RenderHint.SmoothPixmapTransform)
        path = self.path
        if path.isEmpty():
            return
        if self.edge_strip and not self.expanded and self.mode == "anchored" and min(
                self.body.width(), self.body.height()) <= STRIP_DEPTH:
            p.fillPath(path, theme.accent)
            self._bd_prev = None
            return
        # 1) 柔和阴影（几层半透明描边，廉价近似）
        sp = path.translated(0, 1.5)
        sh = ((24, 4), (14, 7), (6, 12)) if theme.pal.get("liquid") else ((14, 5), (8, 9), (4, 14))
        for wdt, a in sh:
            p.strokePath(sp, QtGui.QPen(QtGui.QColor(0, 0, 0, a), wdt))
        # 收起态（贴桌面那一条）比展开面板更透：雾层、提亮、压暗统一按这个系数打折，
# 不然一坨乳白压在桌面上比展开的面板还显眼。
        self._glass_soft = self.glass_k.x
        self._paint_glass(p, path)
        bb = self.body
        if theme.pal.get("liquid"):
            self._paint_liquid(p, path, bb)
        # 4) 轮廓：外侧极淡暗线 + 内侧高光边（液态玻璃的内侧高光在 _paint_liquid 里画）
        p.strokePath(path, QtGui.QPen(theme.outline(), 1.6))
        if not theme.pal.get("liquid"):
            rg = QtGui.QLinearGradient(0, bb.top(), 0, bb.bottom())
            rg.setColorAt(0, theme.rim_top())
            rg.setColorAt(1, theme.rim_bottom())
            p.strokePath(path, QtGui.QPen(QtGui.QBrush(rg), 1.0))
        self._paint_rest(p, path, bb)

    def _paint_liquid(self, p: QtGui.QPainter, path: QtGui.QPainterPath, bb: QtCore.QRectF):
        """液态玻璃（对齐 iOS 26 Liquid Glass）：无色透光、只在边缘折射、顶缘一条 specular。
        苹果的玻璃中间不压色也不变形，所以这里刻意不铺彩色渐变、不做整圈色散。"""
        k = getattr(self, "_glass_soft", 1.0)
        p.save()
        p.setClipPath(path)
        self._paint_liquid_edge(p, path, bb)          # 边缘透镜：背景在边上被掰弯 + 色散

        # 对角泛光：左上、右下两个角各泛一点白（参考 CSS 液态玻璃的 45° 渐变）
        p.fillPath(path, QtGui.QColor(255, 255, 255, int(16 * k)))   # 只留一层很薄的乳白，多了就成磨砂
        dg = QtGui.QLinearGradient(bb.topLeft(), bb.bottomRight())
        dg.setColorAt(0.0, QtGui.QColor(255, 255, 255, int(44 * k)))
        dg.setColorAt(0.30, QtGui.QColor(255, 255, 255, 0))
        dg.setColorAt(0.70, QtGui.QColor(255, 255, 255, 0))
        dg.setColorAt(1.0, QtGui.QColor(255, 255, 255, int(32 * k)))
        p.fillPath(path, dg)

        # 角部光斑：光在圆角上聚集，左上最强、右上稍弱，苹果的玻璃角上总有这么两团亮
        if k > 0.6:      # 收起那条只有 40px 高，这层光斑会糊满整条，直接省掉
            for fx, fy, rr, aa in ((0.10, 0.0, 170, 38), (0.90, 0.0, 120, 22),
                                   (0.10, 1.0, 120, 18), (0.90, 1.0, 170, 28)):
                gl = QtGui.QRadialGradient(
                    QtCore.QPointF(bb.left() + bb.width() * fx, bb.top() + bb.height() * fy), rr)
                gl.setColorAt(0.0, QtGui.QColor(255, 255, 255, int(aa * k)))
                gl.setColorAt(1.0, QtGui.QColor(255, 255, 255, 0))
                p.fillPath(path, gl)

        # 内侧湿润光晕：贴着边往里渗 12px 的白，玻璃才有"液体"的那种亮
        p.save()
        p.setClipPath(path)
        p.setBrush(QtCore.Qt.BrushStyle.NoBrush)
        p.setPen(QtGui.QPen(QtGui.QColor(255, 255, 255, int(16 * k)), 12.0))
        p.drawPath(path)
        p.setPen(QtGui.QPen(QtGui.QColor(255, 255, 255, int(20 * k)), 5.0))
        p.drawPath(path)
        p.restore()

        # 只留一根极细的内侧亮线 + 紧贴它的暗线：有了这一暗一亮，边缘才像"玻璃的边"而不是贴纸描边
        p.save()
        p.setBrush(QtCore.Qt.BrushStyle.NoBrush)
        p.setPen(QtGui.QPen(QtGui.QColor(4, 8, 16, int(30 * k)), 2.6))
        p.drawPath(path)
        p.restore()
        rg = QtGui.QLinearGradient(0, bb.top(), 0, bb.bottom())
        # 亮线在收起态保留一大半：没有它，贴桌面时连轮廓都看不出是玻璃
        hi = 0.55 + 0.45 * k
        rg.setColorAt(0.0, QtGui.QColor(255, 255, 255, int(210 * hi)))
        rg.setColorAt(0.45, QtGui.QColor(255, 255, 255, int(120 * hi)))
        rg.setColorAt(1.0, QtGui.QColor(255, 255, 255, int(60 * hi)))
        p.strokePath(path, QtGui.QPen(QtGui.QBrush(rg), 1.3))

        # 顶缘 specular：只在上半圈，左右两端淡出（苹果那条"反光弧"）
        sp = QtGui.QLinearGradient(bb.left(), 0, bb.right(), 0)
        sp.setColorAt(0.0, QtGui.QColor(255, 255, 255, 0))
        sp.setColorAt(0.22, QtGui.QColor(255, 255, 255, 252))
        sp.setColorAt(0.78, QtGui.QColor(255, 255, 255, 218))
        sp.setColorAt(1.0, QtGui.QColor(255, 255, 255, 0))
        p.save()
        p.setClipRect(QtCore.QRectF(bb.left() - 2, bb.top() - 2, bb.width() + 4, bb.height() * 0.42))
        p.strokePath(path, QtGui.QPen(QtGui.QBrush(sp), 2.6))
        p.restore()

        # 底缘反光：弱一档，只铺下半圈，给玻璃一点体积
        bp = QtGui.QLinearGradient(bb.left(), 0, bb.right(), 0)
        bp.setColorAt(0.0, QtGui.QColor(255, 255, 255, 0))
        bp.setColorAt(0.3, QtGui.QColor(255, 255, 255, 55))
        bp.setColorAt(0.7, QtGui.QColor(255, 255, 255, 40))
        bp.setColorAt(1.0, QtGui.QColor(255, 255, 255, 0))
        p.save()
        p.setClipRect(QtCore.QRectF(bb.left() - 2, bb.top() + bb.height() * 0.58,
                                    bb.width() + 4, bb.height() * 0.42 + 4))
        p.strokePath(path, QtGui.QPen(QtGui.QBrush(bp), 1.6))
        p.restore()
        p.restore()

    def _paint_liquid_edge(self, p: QtGui.QPainter, path: QtGui.QPainterPath, bb: QtCore.QRectF):
        """边缘透镜：把身后的背景按「越靠边放大越多」的倍率分段重铺，做出光路弯折。

        液态玻璃的"折射感"全在这一圈：最外侧把背景狠狠挤一下（放大 22%），
        往里逐渐回到 1.0，所以贴着边缘能看到背景被拉长、被压扁的扭曲，
        中间仍然是平的 —— 不是"从侧面看玻璃厚度"。
        """
        state = self.backdrop.state
        if not state or state[0] is None or bb.width() < 120 or bb.height() < 120:
            return
        tiny, rect, _ = state
        if rect.width() <= 0 or rect.height() <= 0:
            return
        sharp, srect = getattr(self.backdrop, "sharp", (None, None))
        src = sharp if (sharp is not None and srect == rect) else tiny
        cx, cy = bb.center().x(), bb.center().y()
        base_w, base_h = rect.width(), rect.height()
        radii = getattr(self, "_body_radii", (0.0,) * 4)

        # 折射带深度：10~20px。窄一点、狠一点 —— 宽了会糊成磨砂边
        depth = min(20.0, max(10.0, min(bb.width(), bb.height()) * 0.09))
        n = 12

        def _scale_at(u: float) -> float:          # u: 0 = 折射带内沿，1 = 贴边
            return 1.0 + 0.46 * (u ** 2.0)         # 到最外圈放大 46%：边缘把背景狠狠压一下

        # 只画每一层真正露出来的那一圈（外环减去更内一层的剪裁区，奇偶填充规则留洞），
        # 而不是 12 层各铺满整块面板：观感完全一致，像素工作量从 12 块面板降到 1 块。
        for i in range(n - 1, -1, -1):
            t = (i + 0.5) / n                        # 0 = 最内圈，1 = 最外圈
            u = t
            s = _scale_at(u)
            sw, sh = base_w * s, base_h * s
            target = QtCore.QRectF(cx - sw / 2, cy - sh / 2, sw, sh)
            inset = depth * (1.0 - t)                # 这一层能盖到的范围：离边多远以内
            r = bb.adjusted(inset, inset, -inset, -inset)
            if r.width() <= 1.5 or r.height() <= 1.5:
                continue
            clip = QtGui.QPainterPath()
            clip.addPath(body_path(r, tuple(max(0.0, v - inset) for v in radii)))
            if i > 0:
                # 再内一层的剪裁区；孔洞比它再内缩 0.75px，让当前这圈多铺一点垫在下一层的
                # 抗锯齿边缘下面，两道相邻折射层之间不会露出缝隙
                nxt = depth * (1.0 - ((i - 1) + 0.5) / n) + 0.75
                rn = bb.adjusted(nxt, nxt, -nxt, -nxt)
                if rn.width() > 1.5 and rn.height() > 1.5:
                    clip.setFillRule(Qt.FillRule.OddEvenFill)
                    clip.addPath(body_path(rn, tuple(max(0.0, v - nxt) for v in radii)))
            p.save()
            p.setClipPath(clip, QtCore.Qt.ClipOperation.IntersectClip)
            p.drawImage(target, src)
            p.restore()

        # 色散：不同波长折射率不同，边缘会溢出冷/暖两条细彩边（苹果的玻璃也有，只是很克制）
        p.save()
        p.setBrush(QtCore.Qt.BrushStyle.NoBrush)
        p.setPen(QtGui.QPen(QtGui.QColor(96, 168, 255, 58), 9.0))
        p.drawPath(path)
        p.setPen(QtGui.QPen(QtGui.QColor(255, 146, 96, 38), 4.0))
        p.drawPath(path)
        p.setPen(QtGui.QPen(QtGui.QColor(150, 235, 255, 44), 1.4))
        p.drawPath(path)
        p.restore()

    def _paint_glass(self, p: QtGui.QPainter, path: QtGui.QPainterPath, crossfade: bool = True):
        """毛玻璃底 + 色调 + 光泽（灵动岛本体与内容渐显面纱共用）。"""
        base_opacity = p.opacity()
        # 2) 毛玻璃底（新截图与上一张交叉淡入，避免跳变）
        state = self.backdrop.state
        br = self.backdrop.brush_for(state, self._win_origin)
        fade = (time.perf_counter() - self._bd_fade_t0) / 0.25 if self._bd_prev is not None else 1.0
        if fade < 1.0:
            prev = self.backdrop.brush_for(self._bd_prev, self._win_origin)
            if prev is not None:
                p.fillPath(path, prev)
            if br is not None:
                p.setOpacity(base_opacity * max(0.0, fade))
                p.fillPath(path, br)
                p.setOpacity(base_opacity)
        else:
            if crossfade:
                self._bd_prev = None
            if br is not None:
                p.fillPath(path, br)
            else:
                p.fillPath(path, QtGui.QColor(128, 128, 128, 200))
        if crossfade:
            self._bd_shown = state
        # 3) 色调 + 纵向光泽
        k = getattr(self, "_glass_soft", 1.0)
        p.fillPath(path, theme.tint_brush(self.body))
        if theme.pal.get("liquid"):
            # 苹果的玻璃是「提亮」而不是「刷白」：plus 混一点亮度，背景的颜色和层次还留着
            p.save()
            p.setCompositionMode(QtGui.QPainter.CompositionMode.CompositionMode_Plus)
            p.setOpacity(base_opacity * (0.45 + 0.55 * k))
            p.fillPath(path, QtGui.QColor(13, 15, 19))
            p.restore()
            # 身后太亮（白墙 / 亮色窗口）时压一层暗色，白字才不会糊进背景里；压得越少越透亮
            dim = int(max(0.0, min(1.0, (theme.luminance - 0.38) / 0.62)) * 72 * k)
            if dim > 0:
                p.fillPath(path, QtGui.QColor(8, 11, 18, dim))
        bb = self.body
        g = QtGui.QLinearGradient(0, bb.top(), 0, bb.bottom())
        g.setColorAt(0, QtGui.QColor(255, 255, 255, 26 if not theme.dark else 8))
        g.setColorAt(0.5, QtGui.QColor(255, 255, 255, 0))
        g.setColorAt(1, QtGui.QColor(255, 255, 255, 6))
        p.fillPath(path, g)

    def _paint_rest(self, p: QtGui.QPainter, path: QtGui.QPainterPath, bb: QtCore.QRectF):
        # 5) 常态动画：沿边缘缓慢游走的流光（液态玻璃保持静止：玻璃不自己发光）
        t = time.perf_counter() - self._t0
        if not self.expanded and not theme.pal.get("liquid"):
            ph = (math.sin(t * 0.55) * 0.5 + 0.5)
            far_y = bb.bottom() if self.edge != "bottom" else bb.top()
            pt = QtCore.QPointF(bb.left() + bb.width() * ph, far_y)
            if self.edge in ("left", "right"):
                pt = QtCore.QPointF(bb.right() if self.edge == "left" else bb.left(), bb.top() + bb.height() * ph)
            rad = QtGui.QRadialGradient(pt, max(60.0, bb.width() * 0.35))
            rad.setColorAt(0, QtGui.QColor(255, 255, 255, 80 if not theme.dark else 55))
            rad.setColorAt(1, QtGui.QColor(255, 255, 255, 0))
            p.strokePath(path, QtGui.QPen(QtGui.QBrush(rad), 1.0))
        # 6) 收起状态内容
        if self.compact_a.x > 0.01 and (not self.edge_strip or self.mode == "drag"):
            pk = clamp(self.poke.x, -0.5, 1.2) if self.mode == "anchored" else 0.0
            _horiz = self.edge in ("top", "bottom")
            _cu = bb.center().x() if _horiz else bb.center().y()
            _half = max(1.0, (bb.width() if _horiz else bb.height()) / 2)
            _pp = self._poke_sm - QtCore.QPointF(self._win_origin)
            _rel = clamp(((_pp.x() if _horiz else _pp.y()) - _cu) / _half, -1.0, 1.0) if pk > 0.005 else 0.0
            self.compact.press = (max(0.0, pk), _rel)
            horiz = self.edge in ("top", "bottom")
            self.compact.squash = ((1 + 0.05 * pk, 1 - 0.16 * pk) if horiz else (1 - 0.16 * pk, 1 + 0.05 * pk))
            p.save()
            p.setClipPath(path)               # 内容（含表情）不超出灵动岛
            self.compact.paint(AdaptivePainter(p, self), bb, self.compact_a.x,
                               self.peak_fn() if self.compact.mode() == "media" else 0.0)
            p.restore()
        p.end()

    # ================================================================ 鼠标
    def _strip_hot(self) -> QtCore.QRectF:
        """极简细边的悬停热区：窗口只有 4px，判定范围朝屏幕内侧放宽，免得鼠标擦边就没反应。"""
        b = self.body
        px, py = 6.0, 6.0
        if self.edge == "left":
            return b.adjusted(0, -py, px, py)
        if self.edge == "right":
            return b.adjusted(-px, -py, 0, py)
        if self.edge == "top":
            return b.adjusted(-py, 0, py, px)
        return b.adjusted(-py, -px, py, 0)

    def _inside(self, gp: QtCore.QPoint) -> bool:
        lp = QtCore.QPointF(gp - self._win_origin)
        if self.edge_strip and not self.expanded and self.mode == "anchored":
            return (self.path.contains(lp + QtCore.QPointF(0.5, 0.5))
                    or self._strip_hot().contains(lp))
        if self.path.contains(lp):
            return True
        return self.body.adjusted(-4, -4, 4, 4).contains(lp)

    def _poll_hover(self):
        # 展开/悬停/拖拽期间 60Hz 保证跟手；收起空闲降到 30Hz，减少无意义的系统调用与重绘唤醒。
        fast = (self.expanded or self.mode != "anchored" or self._hover_since is not None
                or self._out_since is not None or self._msg_hover or self._dl_hover
                or "focus" in self.locks)
        target_poll = 16 if fast else 33
        if self.poll.interval() != target_poll:
            self.poll.setInterval(target_poll)
        # 输入框的键盘焦点：切到别的窗口后立即释放，否则会一直保持展开
        if "focus" in self.locks and user32.GetForegroundWindow() != int(self.winId()):
            self._prev_fg = None
            self.release_focus()
        if self._fs_hidden or self.mode != "anchored":
            self._hover_since = self._out_since = None
            return
        if self._stash_drag:
            self._hover_since = self._out_since = None
            return
        cursor = QtGui.QCursor.pos()
        inside = self._inside(cursor)
        now = time.monotonic()
        # 指针进入 / 贴近灵动岛时立即切到 60Hz 轮询，不等下一次 30Hz 轮询周期，
        # 保证 120ms 悬停判定与按压形变启动的节奏稳定，而不是忽快忽慢。
        near = inside or self.body.adjusted(-28, -28, 28, 28).contains(
            QtCore.QPointF(cursor - self._win_origin))
        if near and self.poll.interval() != 16:
            self.poll.setInterval(16)
        if not self.expanded and self.compact.mode() in ("stash_drop", "stash"):
            # 拖入张开 / 暂存小箱子：不触发悬停自动展开，也不抢消息、下载的悬停逻辑
            self._hover_since = self._out_since = None
            if self.poke.target != 0.0:
                self.poke.to(0.0, 300, 0.5)
            if self._msg_hover:
                self._set_msg_hover(False)
            if self._dl_hover:
                self._set_dl_hover(False)
            if self.compact.mode() == "stash":
                lp = QtCore.QPointF(cursor - self._win_origin)
                hit = self.compact.stash_row_at(lp, self.body)
                hid = hit.get("id") if hit else None
                if hid != self.compact.stash_hover_id:
                    self.compact.stash_hover_id = hid
                    self._kick()
            elif self.compact.stash_hover_id is not None:
                self.compact.stash_hover_id = None
                self._kick()
            return
        if self.expanded and self.mode == "anchored" and not self.passthrough():
            self.nav.sync_cursor()          # 兜底：指针所在标签永远说了算，25ms 一次
        if (inside and not self.expanded and not self.passthrough()
                and self.compact.mode() in ("msg", "download") and cfg.get("island.edge_strip", False)
                and self._strip_until - now < 1.0):
            # 悬停读正文 / 下载列表期间持续续期，否则细边模式到期会把卡片从指针下缩回 4px
            self._strip_until = now + 2.0
        if self._dl_hover and (self.compact.mode() != "download" or not self.compact.download_multi()):
            self._set_dl_hover(False)
        was_msg_hover = self._msg_hover
        msg_hover = bool(inside and not self.expanded and not self.edge_strip
                         and not self.passthrough() and self.compact.mode() == "msg")
        if msg_hover:
            if not was_msg_hover:
                self._msg_base_size = (self.sw.x, self.sh.x)
                self._set_msg_hover(True)
                self._msg_full_size = self.compact.size_hint()
            if not self._msg_hover_seen and self._msg_hover_progress() >= 0.6:
                self._msg_hover_seen = True
            # 悬停消息只展开正文块；只有继续向外滑出正文子窗口才衔接到完整消息页
            self._hover_since = self._out_since = None
            if self.poke.target != 0.0:
                self.poke.to(0.0, 300, 0.5)
            return
        if (was_msg_hover and self._msg_hover_seen and not inside and not self.expanded
                and not self.passthrough() and self.mode == "anchored"
                and self.expand_mode() != "never"):
            # 正文子窗口已经展开后向外滑动：顺势展开主面板并直接落在「消息」Tab，
            # 交给同一套尺寸弹簧继续生长，而不是先缩回去再重新展开。
            self._msg_hover_seen = False
            self._hover_since = self._out_since = None
            page = "msg" if "msg" in self.nav.keys() else self._hover_page()
            self.expand(page)
            if self._msg_hover:
                self._set_msg_hover(False)
            self._kick()
            return
        self._set_msg_hover(msg_hover)

        # ---- 多任务下载预览：悬停纵向展开其余任务进度条；继续向外滑出则衔接到控制页 ----
        was_dl_hover = self._dl_hover
        dl_hover = bool(inside and not self.expanded and not self.edge_strip
                        and not self.passthrough() and self.compact.mode() == "download"
                        and self.compact.download_multi())
        if dl_hover:
            if not was_dl_hover:
                self._dl_base_size = (self.sw.x, self.sh.x)
                self._set_dl_hover(True)
                self._dl_full_size = self.compact.size_hint()
            if not self._dl_hover_seen and self._dl_hover_progress() >= 0.6:
                self._dl_hover_seen = True
            self._hover_since = self._out_since = None
            if self.poke.target != 0.0:
                self.poke.to(0.0, 300, 0.5)
            return
        if (was_dl_hover and self._dl_hover_seen and not inside and not self.expanded
                and not self.passthrough() and self.mode == "anchored"
                and self.expand_mode() != "never"
                and self.compact.mode() == "download" and self.compact.download_multi()):
            # 任务列表已经展开后向外滑动：顺势展开主面板并直接落在「控制」Tab，
            # 保留列表外观淡出，交给同一套尺寸弹簧继续生长，而不是先缩回去。
            self._dl_hover_seen = False
            self._hover_since = self._out_since = None
            page = "ctl" if "ctl" in self.nav.keys() else None
            self.expand(page)
            if self._dl_hover:
                self._set_dl_hover(False)
            self._kick()
            return
        self._set_dl_hover(dl_hover)
        if not self.expanded and not self.edge_strip:
            # 收起时（任何展开方式）：鼠标靠近就把水滴"挤"一下，离开后带回弹地恢复
            # 只有鼠标进入灵动岛范围才挤压；越靠近中心挤压越强（边缘处几乎不变形）。
            # 靠近但没碰到时只有表情变化（由小形象自己处理），不挤压。
            gp = QtCore.QPointF(cursor)
            lp = gp - QtCore.QPointF(self._win_origin)
            b = self.body
            if b.contains(lp):
                nx = (lp.x() - b.center().x()) / max(1.0, b.width() / 2)
                ny = (lp.y() - b.center().y()) / max(1.0, b.height() / 2)
                depth = 1.0 - min(1.0, math.hypot(nx, ny))           # 0 = 边缘，1 = 中心
                target = depth ** 1.4
                self._poke_pt = gp
                if abs(self.poke.target - target) > 0.01:
                    self.poke.to(target, 260, 0.75)
                    self._kick()
            elif self.poke.target != 0.0:
                self.poke.to(0.0, 300, 0.22)          # 欠阻尼：弹回时会外鼓几下
                self._kick()
        on_btn = inside and self._on_play_button(QtCore.QPointF(cursor) - QtCore.QPointF(self._win_origin))
        hv = 1.0 if on_btn and not self.passthrough() else 0.0
        if abs(self.compact.play_hover - hv) > 0.01:
            self.compact.play_hover += (hv - self.compact.play_hover) * 0.5
            self._kick()
        if on_btn and not self.expanded:
            self._hover_since = None              # 在播放键上停留不展开
            return
        if inside and self.passthrough():
            inside = False                        # 可穿透：鼠标视为不在灵动岛上（只响应右键）
            self._hover_since = None
            if not self.expanded:
                return
        if inside:
            self._out_since = None
            if not self.expanded and self.expand_mode() != "never":
                if self._hover_since is None:
                    self._hover_since = now
                elif (now - self._hover_since) * 1000 >= cfg.get("island.hover_expand_ms", 220) \
                        and not (user32.GetAsyncKeyState(0x01) & 0x8000):
                    self._hover_since = None
                    page = self._hover_page()
                    if self.compact.mode() == "download" and "ctl" in self.nav.keys():
                        page = "ctl"
                    self.expand(page)
        else:
            self._hover_since = None
            if self.expanded:
                if self.locks or self.pinned():
                    self._out_since = None
                    return
                if self._out_since is None:
                    self._out_since = now
                elif (now - self._out_since) * 1000 >= cfg.get("island.collapse_delay_ms", 450):
                    self._out_since = None
                    self.collapse()

    def mousePressEvent(self, e):
        if not self._inside(e.globalPosition().toPoint()):
            e.ignore()
            return
        if e.button() == Qt.MouseButton.LeftButton:
            if not self.expanded and self.compact.mode() == "stash":
                hit = self.compact.stash_row_at(e.position(), self.body)
                if hit is not None:
                    self._stash_box_press = (QtCore.QPointF(e.position()), dict(hit))
                    self._press = None
                    self._click_timer.stop()
                    e.accept()
                    return
            self._press = e.position()
        elif e.button() == Qt.MouseButton.RightButton:
            self.menu_requested.emit(e.globalPosition().toPoint())

    def mouseMoveEvent(self, e):
        # 小箱子条目按住拖动：达到系统拖拽阈值后直接拖出
        if self._stash_box_press is not None and self.compact.mode() == "stash":
            start, item = self._stash_box_press
            if (e.position() - start).manhattanLength() >= QtWidgets.QApplication.startDragDistance():
                self._stash_box_press = None
                self._press = None
                self._click_timer.stop()
                self._start_compact_stash_drag(item)
                return
        # 按住并移动即开始拖动（不需要长按）；固定时不允许拖动
        if self._press is not None and (e.position() - self._press).manhattanLength() > 4:
            self.lp_timer.stop()
            self._press = None
            self.begin_drag(QtGui.QCursor.pos())

    def _on_play_button(self, local: QtCore.QPointF) -> bool:
        r = self.compact.play_rect
        return (not self.edge_strip and r is not None and not self.expanded and self.compact.mode() == "media"
                and r.adjusted(-6, -8, 6, 8).contains(local))

    def mouseReleaseEvent(self, e):
        self.lp_timer.stop()
        if self._stash_box_press is not None:
            self._stash_box_press = None
            if (self.compact.mode() == "stash" and not self.expanded
                    and self._inside(e.globalPosition().toPoint())):
                self._open_stash_from_box()
            return
        if self._press is not None and self.compact.mode() == "stash" and not self.expanded:
            self._press = None
            self._click_timer.stop()
            if self._inside(e.globalPosition().toPoint()):
                self._open_stash_from_box()
            return
        if self._press is not None and self.mode == "anchored" and not self.expanded \
                and (self.compact.msg or {}).get("kind") == "mail" \
                and self.compact.msg_detail_contains(e.position(), self.body) \
                and self._inside(e.globalPosition().toPoint()):
            self._press = None
            self._click_timer.stop()
            if self.compact.msg:
                self.msg_detail_clicked.emit(dict(self.compact.msg))
            return
        if self._press is not None and self._on_play_button(e.position()) and self._on_play_button(self._press):
            self._press = None
            self.play_pause_requested.emit()
            return
        if self._press is not None and self.mode == "anchored" and not self.expanded \
                and self.expand_mode() != "never":
            self._click_timer.start(QtWidgets.QApplication.doubleClickInterval())
        self._press = None

    def _single_click(self):
        if self.mode == "anchored" and not self.expanded and self.compact.mode() == "stash":
            self._open_stash_from_box()
            return
        if self.mode == "anchored" and not self.expanded and self.expand_mode() != "never":
            self.expand()
            self.locks.add("pin")
            QtCore.QTimer.singleShot(600, lambda: self.locks.discard("pin"))

    def mouseDoubleClickEvent(self, e):
        if (e.button() == Qt.MouseButton.LeftButton and not self.expanded
                and self.compact.mode() == "stash"):
            self._click_timer.stop()
            self._press = None
            self._stash_box_press = None
            if self._inside(e.globalPosition().toPoint()):
                self._open_stash_from_box()
            return
        if e.button() == Qt.MouseButton.LeftButton and self._on_play_button(e.position()):
            self.play_pause_requested.emit()       # 快速连点播放键：当作第二次点击，不切换长关
            return
        if e.button() == Qt.MouseButton.LeftButton and self._inside(e.globalPosition().toPoint()):
            self._click_timer.stop()
            self._press = None
            self.toggle_long_off()

    def toggle_long_off(self):
        """双击：悬停展开 ↔ 长关（常驻展开时双击也切到长关）。"""
        new = "hover" if self.expand_mode() == "never" else "never"
        self.set_expand_mode(new)
        if new == "never" and self.expanded:
            # 双击长关：立即收起，不等鼠标移出；也不显示任何提示文字
            self.locks.discard("pin")
            self.release_focus()
            self.collapse()

    def _long_press(self):
        pass

    # ---------------- 穿透模式 ----------------
    def passthrough(self) -> bool:
        return bool(cfg.get("island.passthrough", False))

    def set_passthrough(self, on: bool):
        cfg.set("island.passthrough", bool(on))
        self._apply_passthrough()
        if on and self.expanded and not self.pinned():
            self.collapse()
        self.passthrough_changed.emit(bool(on))

    def _apply_passthrough(self):
        """穿透 = 鼠标完全穿过（WS_EX_TRANSPARENT），只靠钩子响应右键。"""
        hwnd = int(self.winId())
        ex = user32.GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
        on = self.passthrough()
        transparent = on
        ex = (ex | WS_EX_TRANSPARENT) if transparent else (ex & ~WS_EX_TRANSPARENT)
        user32.SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex)
        if on:
            self._rhook.install()
        else:
            self._rhook.remove()

    def capture_visible(self) -> bool:
        return not bool(cfg.get("island.exclude_from_capture", False))

    def set_capture_visible(self, on: bool):
        cfg.set("island.exclude_from_capture", not on)
        self.apply_capture_mode()

    def apply_capture_mode(self):
        """参与屏幕捕获：截图 / 录屏里能看到灵动岛；毛玻璃取背景时只在那一瞬间临时排除自己。
        不参与：一直排除（截图里看不到灵动岛）。"""
        hwnd = int(self.winId())
        visible = self.capture_visible()
        exclude_from_capture(hwnd, not visible)
        self.backdrop.hwnd = hwnd
        self.backdrop.self_exclude = visible

    def expand_mode(self) -> str:
        m = cfg.get("island.expand_mode")
        if m not in ("hover", "always", "never"):
            m = "always" if cfg.get("island.pinned", False) else "hover"
        return m

    def set_expand_mode(self, mode: str):
        """hover = 鼠标悬停展开、离开收起；always = 一直展开；never = 一直收起（悬停 / 单击都不展开）。"""
        if mode not in ("hover", "always", "never"):
            return
        cfg.set("island.expand_mode", mode, save=False)
        cfg.set("island.pinned", mode == "always")
        if mode == "always":
            self.expand()
        elif mode == "never":
            # 不立即收起：鼠标离开灵动岛后才收起（之后悬停 / 单击都不再展开）
            self.locks.discard("pin")
            if not self._inside(QtGui.QCursor.pos()):
                self.collapse()
        self.mode_changed.emit(mode)
        self.pin_changed.emit(mode == "always")

    def pinned(self) -> bool:
        return self.expand_mode() == "always"

    def set_pinned(self, on: bool):
        self.set_expand_mode("always" if on else "hover")
        return

    def _set_pinned_old(self, on: bool):
        """图钉：保持展开（不会因鼠标移开而收起），仍可拖动。"""
        cfg.set("island.pinned", bool(on))
        if on and not self.expanded:
            self.expand()
        self.pin_changed.emit(bool(on))

    def wheelEvent(self, e):
        if not self.expanded:
            if self.compact.mode() in ("stash", "stash_drop"):
                e.accept()
                return
            self.wheel_compact.emit(1 if e.angleDelta().y() > 0 else -1)

    # ================================================================ 焦点（输入框需要键盘）
    def request_focus(self):
        hwnd = int(self.winId())
        fg = user32.GetForegroundWindow()
        if fg and fg != hwnd:
            self._prev_fg = fg
        ex = user32.GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
        user32.SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & ~WS_EX_NOACTIVATE)
        cur = user32.GetCurrentThreadId() if hasattr(user32, "GetCurrentThreadId") else ctypes.windll.kernel32.GetCurrentThreadId()
        fg_tid = user32.GetWindowThreadProcessId(fg, None) if fg else 0
        if fg_tid and fg_tid != cur:
            user32.AttachThreadInput(cur, fg_tid, True)
        user32.SetForegroundWindow(hwnd)
        self.activateWindow()
        if fg_tid and fg_tid != cur:
            user32.AttachThreadInput(cur, fg_tid, False)
        self.locks.add("focus")

    def release_focus(self):
        if "focus" not in self.locks:
            return
        self.locks.discard("focus")
        hwnd = int(self.winId())
        ex = user32.GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
        user32.SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE)
        fw = QtWidgets.QApplication.focusWidget()
        if fw is not None:
            fw.clearFocus()
        if self._prev_fg and user32.IsWindow(self._prev_fg):
            user32.SetForegroundWindow(self._prev_fg)
        self._prev_fg = None

    # ================================================================ 原生：热键、闪烁、样式
    def showEvent(self, e):
        super().showEvent(e)
        hwnd = int(self.winId())
        ex = user32.GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
        user32.SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE)
        self.apply_capture_mode()
        if not self._shell_msg:
            self._shell_msg = user32.RegisterWindowMessageW("SHELLHOOK")
            user32.RegisterShellHookWindow(hwnd)
        if not self._registered_hotkeys:
            self.register_hotkeys()
        self._apply_passthrough()
        if self.pinned():
            QtCore.QTimer.singleShot(600, self.expand)
        self.poll.start()
        self.backdrop.start()
        self._kick()

    def register_hotkeys(self):
        hwnd = int(self.winId())
        for hid in list(self._registered_hotkeys):
            user32.UnregisterHotKey(hwnd, hid)
        self._registered_hotkeys.clear()
        for i, (name, spec) in enumerate((cfg.get("hotkeys") or {}).items()):
            hk = parse_hotkey(spec)
            if not hk:
                continue
            hid = 0xB000 + i
            if user32.RegisterHotKey(hwnd, hid, hk[0], hk[1]):
                self._registered_hotkeys[hid] = name
            else:
                print(f"热键注册失败（可能被占用）：{name} = {spec}")

    def nativeEvent(self, etype, message):
        try:
            msg = wintypes.MSG.from_address(int(message))
            if msg.message == WM_HOTKEY:
                name = self._registered_hotkeys.get(int(msg.wParam))
                if name:
                    self.hotkey.emit(name)
                    return True, 0
            elif self._shell_msg and msg.message == self._shell_msg:
                if int(msg.wParam) == HSHELL_FLASH:
                    self.flash.emit(int(msg.lParam or 0))
        except Exception:  # noqa: BLE001
            pass
        return False, 0

    def set_fullscreen_hidden(self, hidden: bool):
        if hidden == self._fs_hidden:
            return
        self._fs_hidden = hidden
        if hidden:
            self.collapse()
            self.hide()
        else:
            self.show()
            self._kick()

    def closeEvent(self, e):
        hwnd = int(self.winId())
        for hid in self._registered_hotkeys:
            user32.UnregisterHotKey(hwnd, hid)
        try:
            user32.DeregisterShellHookWindow(hwnd)
        except Exception:  # noqa: BLE001
            pass
        self.backdrop.stop()
        self._rhook.remove()
        cfg.save()
        super().closeEvent(e)



_ = G

