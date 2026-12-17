# -*- coding: utf-8 -*-
"""顶部导航：透明顶栏 + 图标组。

- 标签没有背景色和分割线，图标/文字直接落在玻璃上；
- 当前项展开显示文字，并加半透明白色圆角底；其余只留图标；
- 切换时每项宽度都由弹簧驱动（欠阻尼 -> 弹性缓动），底块跟着宽度一起流动；
- 鼠标进入某个图标时，图标会像果冻一样弹跳 + 轻微缩放 / 摆动一下；
- 长按空白处 -> drag_requested，用来拖动整个灵动岛。
"""
from __future__ import annotations

import math
import time

from PySide6 import QtCore, QtGui, QtWidgets

from .anim import Spring, clamp
from .theme import W, icon_font, theme, ui_font
from .widgets import IconButton, painter

Qt = QtCore.Qt

ICON_W = 34.0
GAP = 16.0
LONG_PRESS_MS = 380
HOVER_SWITCH_MS = 0           # 悬停即切：0ms 定时器只把切页推迟到当前鼠标事件处理完，不再等停留


class NavBar(QtWidgets.QWidget):
    changed = QtCore.Signal(str)
    hovered = QtCore.Signal(str)          # 鼠标在一个标签上停留片刻：直接切页，不用点击
    drag_requested = QtCore.Signal(QtCore.QPoint)

    def __init__(self, items: list[tuple[str, str, str]], parent=None, height: int = 36):
        super().__init__(parent)
        self.setFixedHeight(height)
        self.setMouseTracking(True)
        self.font_ = ui_font(12.5, W.DemiBold)
        self.anchor_fn = None          # 返回第一个标签（主页）中心应对应的 x（导航栏坐标），None = 整组居中
        self.icons_only = False        # 左右吸附的窄面板：只显示图标，避免横向拥挤
        self.badges: dict[str, int] = {}
        self.set_items(items, items[0][0])
        self._press_pos: QtCore.QPoint | None = None
        self._lp = QtCore.QTimer(self, singleShot=True, interval=LONG_PRESS_MS, timeout=self._long_press)
        self._t = QtCore.QTimer(self, interval=16, timeout=self._tick)
        self._last = time.perf_counter()
        self._hover_key: str | None = None
        self._last_move = 0.0          # 最近一次真实鼠标移动（用来判断指针是不是"静止在标签上"）
        self._last_switch = 0.0        # 最近一次切页（防止布局在指针下挪动导致来回切）
        self._last_reassert = 0.0      # 兜底重申的节流
        self._drift_pos: QtCore.QPoint | None = None   # 上次在静止指针下纠偏时的光标位置，防止标签动画位移引起来回切
        self._drift_key: str | None = None
        self._hover_timer = QtCore.QTimer(self, singleShot=True, interval=HOVER_SWITCH_MS,
                                          timeout=self._hover_commit)
        theme.changed.connect(self.update)

        # 右侧按钮（不属于图标组）
        self.extra = QtWidgets.QHBoxLayout()
        self.right_buttons: list[IconButton] = []

    def add_right_button(self, glyph: str, tip: str, cb) -> IconButton:
        b = IconButton(glyph, 30, 13, tip, self)
        b.clicked.connect(cb)
        self.right_buttons.append(b)
        self._place_right()
        return b

    def resizeEvent(self, e):
        self._place_right()

    def _place_right(self):
        x = self.width()
        for b in reversed(self.right_buttons):
            x -= b.width()
            b.move(x, (self.height() - b.height()) // 2)
            x -= 2

    # --- 状态 ---
    def keys(self) -> list[str]:
        return [k for k, _, _ in self.items]

    def set_items(self, items, current):
        self.items = items
        self.index = self.keys().index(current)
        fm = QtGui.QFontMetrics(self.font_)
        self.full_w = [ICON_W + fm.horizontalAdvance(label) + 46 for _, _, label in items]
        self.w = [Spring(ICON_W, 700, 0.62, 0.03) for _ in items]     # 标签展开：果冻感（过冲约 9% 再回弹）
        self.hover = [Spring(0, 400, 1.0, 0.01) for _ in items]
        # 指针进入图标时的弹跳：1 -> 0 的欠阻尼弹簧（带回弹），只驱动图标本身，不影响切页
        self.bounce = [Spring(0, 340, 0.34, 0.004) for _ in items]
        # 当前项底块：单独用弹簧追踪位置和宽度，带一点过冲贴着目标滑过去
        self.pill_x = Spring(0, 1000, 0.70, 0.03)
        self.pill_w = Spring(0, 1000, 0.70, 0.03)
        self._pill_params = (1000, 0.70)
        # 亚像素内直接吸附：不然弹簧的指数长尾会让底块在到位后还"爬"三四百毫秒
        for s in self.w:
            s.snap_eps = 0.35
        self.pill_x.snap_eps = 0.35
        self.pill_w.snap_eps = 0.35
        self._pill_ready = False
        self.w[self.index].snap(self.full_w[self.index])
        self._hover_i = -1
        self.update()

    def set_current(self, key: str, emit: bool = False, instant: bool = False, rapid: bool = False):
        keys = self.keys()
        if key not in keys:
            return
        i = keys.index(key)
        if i == self.index:
            return
        self.index = i
        self._last_switch = time.perf_counter()
        for j, s in enumerate(self.w):
            target = self.full_w[j] if j == i else ICON_W
            if instant:
                s.snap(target)                     # 只在明确的"瞬切"场景用（如程序内跳页）
            elif rapid:
                s.to(target, 1500, 0.90)           # 横扫：更硬一点，跟得上手速
            else:
                s.to(target, 700, 0.62)            # 单次切换：果冻（过冲 → 回弹）
        if instant:
            self._pill_ready = False               # 让 paint 把底块一帧内贴到新位置
            self._pill_params = (2400, 0.98)
        elif rapid:
            self._pill_params = (1800, 0.94)
        else:
            self._pill_params = (1000, 0.70)
        self._kick()
        if emit:
            self.changed.emit(key)

    def current(self) -> str:
        return self.items[self.index][0]

    def set_icons_only(self, on: bool):
        on = bool(on)
        if on != self.icons_only:
            self.icons_only = on
            self.update()

    def refresh(self):
        """布局或吸附边变了（面板宽度、导航模式）：让当前项底块重新滑到正确位置。"""
        self._kick()

    def set_badge(self, key: str, n: int):
        if self.badges.get(key, 0) != n:
            self.badges[key] = n
            self.update()

    def _kick(self):
        if not self._t.isActive():
            self._last = time.perf_counter()
            self._t.start()

    def _tick(self):
        now = time.perf_counter()
        dt = min(0.05, now - self._last)
        self._last = now
        rest = True
        rects = self._rects()
        if 0 <= self.index < len(rects):
            ar = rects[self.index]
            # 底块朝"标签收敛后"的位置滑：一步到位，不在中途二次修正
            fin = self._rects(settled=True)
            tar = fin[self.index] if 0 <= self.index < len(fin) else ar
            if not getattr(self, "_pill_ready", False):
                self.pill_x.snap(tar.x())
                self.pill_w.snap(tar.width())
                self._pill_ready = True
            kx, kr = getattr(self, "_pill_params", (1000, 0.70))
            self.pill_x.to(tar.x(), kx, kr)
            self.pill_w.to(tar.width(), kx, kr)
        for s in self.w + self.hover + self.bounce + [self.pill_x, self.pill_w]:
            s.step(dt)
            rest = rest and s.rest
        self.update()
        if rest:
            self._t.stop()

    def _rects(self, settled: bool = False) -> list[QtCore.QRectF]:
        """横版保持原有流动标签；左右吸附时改为等宽图标组。

        settled=True 时按"标签全部收敛后"的宽度算位置：底块直接朝终点滑，
        不会先跟着正在展开的标签漂一段、再补一段，看起来才跟手。
        """
        h = self.height()
        right = sum(b.width() + 2 for b in self.right_buttons)
        if self.icons_only:
            gap = 6.0
            widths = [ICON_W] * len(self.w)
            total = sum(widths) + gap * max(0, len(widths) - 1)
            left = max(2.0, (self.width() - right - total - 4) / 2)
            x = left
            out = []
            for w in widths:
                out.append(QtCore.QRectF(x, 2, w, h - 4))
                x += w + gap
            return out
        if settled:
            widths = [self.full_w[j] if j == self.index else ICON_W for j in range(len(self.w))]
        else:
            widths = [max(ICON_W * 0.7, s.x) for s in self.w]
        n = len(widths)
        ax = None
        if self.anchor_fn is not None:
            try:
                ax = self.anchor_fn()
            except Exception:  # noqa: BLE001
                ax = None
        if ax is not None and n > 1:
            left = ax - widths[0] / 2
            end = self.width() - ax + widths[-1] / 2          # 与主页标签对称
            end = min(end, self.width() - right - 6)
            gap = (end - left - sum(widths)) / (n - 1)
            gap = max(GAP * 0.5, gap)
        else:
            gap = GAP
            left = (self.width() - (sum(widths) + gap * (n - 1))) / 2
        x = max(2.0, left)
        out = []
        for w in widths:
            out.append(QtCore.QRectF(x, 2, w, h - 4))
            x += w + gap
        return out

    def _hit(self, pos: QtCore.QPointF) -> int:
        for i, r in enumerate(self._rects()):
            if r.contains(pos):
                return i
        return -1

    def _cursor_index(self) -> int:
        """指针此刻压在哪个标签上（唯一的判定来源）。"""
        return self._hit(QtCore.QPointF(self.mapFromGlobal(QtGui.QCursor.pos())))

    def sync_cursor(self):
        """兜底同步（由灵动岛 25ms 轮询调用）。

        标签宽度动画会把标签挪到指针下面，或者 Qt 压根没给这次移动发事件；只要
        指针停在某个标签上超过一小会儿，就按指针位置补一次切换，绝不留下"圆圈在
        这个图标上、页面却在别处"的状态。
        """
        if not self.isVisible():
            return
        i = self._cursor_index()
        self._sync_hover(i, allow_switch=False, drift=True)
        # 最后一道保险：指针确实停在这个标签上、它却不是当前页，就每 300ms 重申一次。
        # 哪怕某次 hovered 信号因为"正在展开/正在形变"被灵动岛丢掉，也会在 0.3s 内收敛，
        # 绝不会出现"圆圈在这个图标上、页面停在别处"的僵持状态。
        if i >= 0:
            key = self.items[i][0]
            pos = QtGui.QCursor.pos()
            # 光标停在原处时，只认第一次锁定的标签；标签展开/收起导致命中漂移到邻项也不追着切
            if self._drift_pos is not None and pos == self._drift_pos \
                    and self._drift_key is not None and key != self._drift_key:
                return
            now = time.perf_counter()
            if key != self.current() and now - self._last_reassert > 0.30:
                self._last_reassert = now
                self._drift_pos = pos
                self._drift_key = key
                self._hover_key = key
                self._last_switch = now
                self.hovered.emit(key)

    # --- 交互 ---
    def _sync_hover(self, i: int, allow_switch: bool = True, drift: bool = False):
        """把悬停状态对齐到"鼠标此刻真正压在哪个标签上"（-1 = 都不在）。

        高亮和"要不要切页"分开处理：以前用同一个 `_hover_i` 做提前返回，paint 里
        每帧校正高亮时会把 `_hover_i` 先改掉，随后真正到达的 mouseMove 一看
        "索引没变"就直接 return，切页请求被吞掉——表现就是圆圈停在图标上、
        页面却没换。现在 `_hover_i` 只管画，切页一律走 `_arm()` 以位置为准。

        drift=True 用于面板动画把标签挪到静止指针下面的情况：动画落定、指针
        安静下来之后补一次切换，切换目标永远是"指针所在的那个标签"，所以切完
        指针就在当前页上，不会来回弹。
        """
        now = time.perf_counter()
        if i >= len(self.hover):
            i = -1
        changed = i != self._hover_i
        if changed:
            for s in self.hover:
                s.to(0)
            if i >= 0:
                self.hover[i].to(1)
                # 每次进入一个图标都顶到 1，让弹簧带着回弹落回 0；在同一个图标里移动不会重复触发
                self.bounce[i].snap(1.0)
                self.bounce[i].target = 0.0
            self._hover_i = i
            self.setToolTip(self.items[i][2] if self.icons_only and i >= 0 else "")
            self.setCursor(Qt.CursorShape.PointingHandCursor if i >= 0 else Qt.CursorShape.ArrowCursor)
        if allow_switch:
            self._arm(i)
        elif drift and i >= 0:
            pos = QtGui.QCursor.pos()
            if (self._drift_pos is None or pos != self._drift_pos) \
                    and now - self._last_switch > 0.28 and now - self._last_move > 0.16:
                self._drift_pos = pos
                self._drift_key = self.items[i][0]
                self._arm(i)
        if changed:
            self._kick()          # 悬停状态没变时不重启 16ms 定时器，避免静态展开面板空转重绘

    def _arm(self, i: int):
        """记录指针所在的标签并安排切页（0ms：当前事件处理完立刻执行）。"""
        key = self.items[i][0] if i >= 0 else None
        if key == self._hover_key:
            return
        self._hover_key = key
        if key is not None and key != self.current():
            self._hover_timer.start()
        else:
            self._hover_timer.stop()

    def _clear_hover(self):
        self._hover_i = -1
        for s in self.hover:
            s.to(0)
        self._kick()

    def mouseMoveEvent(self, e):
        self._last_move = time.perf_counter()
        self._drift_pos = QtGui.QCursor.pos()
        self._drift_key = None
        self._sync_hover(self._hit(e.position()))
        if self._press_pos is not None and (e.position().toPoint() - self._press_pos).manhattanLength() > 4:
            # 在空白处按住并移动 -> 立即拖动灵动岛
            self._press_pos = None
            self.drag_requested.emit(QtGui.QCursor.pos())

    def _hover_commit(self):
        key = self._hover_key
        if not key or key == self.current() or not self.isVisible():
            return
        if self._press_pos is not None:          # 正按住准备拖动，不切页
            return
        self._last_switch = time.perf_counter()
        self.hovered.emit(key)

    def leaveEvent(self, e):
        self._hover_timer.stop()
        self._hover_key = None
        self._drift_pos = None
        self._drift_key = None
        self._clear_hover()

    def hideEvent(self, e):
        # 收起时把悬停底直接清干净，下次展开不会带着上次的圆圈
        self._hover_timer.stop()
        self._hover_key = None
        self._drift_pos = None
        self._drift_key = None
        self._hover_i = -1
        for s in self.hover:
            s.snap(0)
        for s in self.bounce:
            s.snap(0)
        super().hideEvent(e)

    def mousePressEvent(self, e):
        if e.button() != Qt.MouseButton.LeftButton:
            return
        i = self._hit(e.position())
        if i >= 0:
            self.set_current(self.items[i][0], emit=True)
            self._press_pos = None
        else:
            self._press_pos = e.position().toPoint()

    def mouseReleaseEvent(self, e):
        self._lp.stop()
        self._press_pos = None

    def _long_press(self):
        if self._press_pos is not None:
            self._press_pos = None
            self.drag_requested.emit(QtGui.QCursor.pos())

    def wheelEvent(self, e):
        d = -1 if e.angleDelta().y() > 0 else 1
        self.set_current(self.items[int(clamp(self.index + d, 0, len(self.items) - 1))][0], emit=True)

    # --- 绘制 ---
    def paintEvent(self, e):
        rects = self._rects()
        # 每帧用真实鼠标位置校正一次：即使 leaveEvent 没送到，残留圆圈也会在这里被清掉
        self._sync_hover(self._cursor_index(),
                         allow_switch=False, drift=True)
        if not rects or not (0 <= self.index < len(rects)):
            return
        p = painter(self)
        ar = rects[self.index]
        if not getattr(self, "_pill_ready", False):
            self.pill_x.snap(ar.x())
            self.pill_w.snap(ar.width())
            self._pill_ready = True
        # 当前项底块：半透明白色圆角，位置和宽度都由弹簧驱动
        pill = QtCore.QRectF(self.pill_x.x, ar.y(), max(4.0, self.pill_w.x), ar.height())
        liquid = bool(theme.pal.get("liquid"))
        if not liquid:
            # 普通主题：白色胶囊底
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.active_pill())
            p.drawRoundedRect(pill, pill.height() / 2, pill.height() / 2)
        else:
            # 液态玻璃：一块极淡的玻璃滑块在标签间弹过去（只有填充、没有描边）。
            # alpha 很低，静止时几乎不可见，切换时才有"液滴滑过去"的位移感。
            p.setPen(Qt.PenStyle.NoPen)
            g = QtGui.QLinearGradient(0, pill.top(), 0, pill.bottom())
            g.setColorAt(0.0, QtGui.QColor(255, 255, 255, 26))
            g.setColorAt(0.55, QtGui.QColor(255, 255, 255, 16))
            g.setColorAt(1.0, QtGui.QColor(255, 255, 255, 8))
            p.setBrush(QtGui.QBrush(g))
            rr = pill.height() / 2
            p.drawRoundedRect(pill.adjusted(1.0, 1.0, -1.0, -1.0), rr, rr)
        for i, (key, glyph, label) in enumerate(self.items):
            r = rects[i]
            active = i == self.index
            # 悬停：极淡的圆
            if not active and self.hover[i].x > 0.01:
                c = theme.hover()
                c.setAlphaF(c.alphaF() * self.hover[i].x * 0.8)
                p.setBrush(c)
                p.drawRoundedRect(r, r.height() / 2, r.height() / 2)
            a = 1.0 if active else 0.62 + 0.30 * self.hover[i].x
            # 图标弹跳：向上轻跳 + 缩放 + 微微左右摆一下，回弹时还会小幅二次颤动
            b = self.bounce[i].x
            cx = r.x() + ICON_W / 2
            cy = r.center().y()
            p.save()
            if abs(b) > 0.0005:
                hop = -6.0 * max(0.0, b)
                sc = clamp(1.0 + 0.19 * b, 0.78, 1.3)
                ang = (6.5 if i % 2 == 0 else -6.5) * b
                p.translate(cx, cy + hop)
                p.rotate(ang)
                p.scale(sc, sc)
                p.translate(-cx, -cy)
            p.setFont(icon_font(15))
            p.setPen(theme.text(1.0) if (active and liquid) else
                     (theme.pill_text() if active else theme.text(a)))
            p.drawText(QtCore.QRectF(r.x(), r.y(), ICON_W, r.height()), Qt.AlignmentFlag.AlignCenter, glyph)
            n = self.badges.get(key, 0)
            if n:
                p.setBrush(QtGui.QColor("#ff453a"))
                p.setPen(Qt.PenStyle.NoPen)
                p.drawEllipse(QtCore.QPointF(r.x() + ICON_W / 2 + 7, r.y() + 8), 3.2, 3.2)
            p.restore()
            # 文字：随宽度展开渐显，裁剪在本项矩形内（不跟着图标一起弹，保持基线稳定）
            extra = self.full_w[i] - ICON_W
            prog = clamp((r.width() - ICON_W) / extra, 0, 1) if extra > 0 else 0
            if prog > 0.02:
                p.save()
                p.setClipRect(r.adjusted(0, 0, -4, 0))
                p.setFont(self.font_)
                p.setPen(theme.text(prog) if liquid else theme.pill_text(prog))
                p.drawText(QtCore.QRectF(r.x() + ICON_W - 4, r.y(), extra + 8, r.height()),
                           Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, label)
                p.restore()


