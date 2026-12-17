# -*- coding: utf-8 -*-
"""收起状态的内容（直接画在灵动岛上，不用子控件）。

三种内容，优先级：临时活动 > 正在播放 > 常态（时间 + 天气 + 未读小圆点）。
"""
from __future__ import annotations

import math
import time

from PySide6 import QtCore, QtGui

from ..services.notify import event_body_text
from .anim import clamp, ease_out
from .theme import KIND_COLORS, G, W, icon_font, theme, ui_font
from .widgets import fmt_bytes, rounded_pixmap

Qt = QtCore.Qt
H_IDLE = 34
H_MEDIA = 36
H_ACT = 40
H_MSG = 40          # 新消息预览标题行
H_MSG_DETAIL = 88   # 悬停后追加的正文内容块
H_SUB = 60          # 实时字幕：原文、译文两行
H_DL = 46           # 下载进度预览
DL_ROW_H = 36       # 悬停展开时每个额外下载任务行的高度
DL_MAX_EXTRA = 4    # 悬停列表除主卡片外最多再显示几条（避免很多种子时撑过高）
SUB_HOLD_S = 7.0    # 最后一句字幕之后保留多久再回到原来的视图
W_TEXT = 640        # 显示歌词 / 实时字幕时的胶囊宽度（约为普通收起态的 3 倍）

# 左右吸附时的竖排尺寸：窄而高，避免从屏幕侧边横着伸出一条板子
W_SIDE_IDLE, H_SIDE_IDLE = 64, 112
W_SIDE_MEDIA, H_SIDE_MEDIA = 86, 176
W_SIDE_ACT, H_SIDE_ACT = 84, 150
W_SIDE_SUB, H_SIDE_SUB = 248, 168
W_SIDE_MSG, H_SIDE_MSG = 178, 238
W_SIDE_MSG_HOVER, H_SIDE_MSG_HOVER = 208, 336
W_SIDE_DL, H_SIDE_DL = 164, 158

# 收起态暂存箱：拖入时纵向张开的"箱子"，放下后以小箱子展示最近暂存内容
W_STASH_DROP, H_STASH_DROP = 252, 112
H_SIDE_STASH_DROP = 126
W_STASH, W_SIDE_STASH = 272, 204
STASH_HEAD_H = 32
STASH_ROW_H = 38
STASH_ROWS_MAX = 3
STASH_BASE_H = 50          # 上下留白 + 标题行


def _wrap_lines(text: str, fm: QtGui.QFontMetrics, width: float, max_lines: int) -> list[str]:
    """按像素宽度手动折行，超出部分在最后一行省略。"""
    text = " ".join((text or "").split())
    if not text:
        return []
    lines, cur, used = [], "", 0
    for ch in text:
        used += 1
        if fm.horizontalAdvance(cur + ch) > width and cur:
            lines.append(cur)
            cur = ch
            if len(lines) >= max_lines:
                cur = ""
                break
        else:
            cur += ch
    if len(lines) < max_lines and cur:
        lines.append(cur)
    elif lines and used < len(text):
        lines[-1] = fm.elidedText(lines[-1] + "…", Qt.TextElideMode.ElideRight, int(width))
    return lines[:max_lines]


class PetFace:
    """原创小形象（极简「发光双眼」风格）。

    常态：默认（东张西望）· 好奇（看向哪边那只眼变高）· 困倦（一分钟没人理）· 眨眼 · 惊讶（新消息）。
    鼠标靠近时随机换一种表情（不与上次重复）：
      开心 · 眨眼 · 爱心 · 星星眼 · 害羞 · 嘟嘴 · 眯眼
    s 为缩放（灵动岛上 1.0，主页上更大）。"""

    MOODS = ["happy", "wink", "love", "star", "shy", "pout", "squint"]

    def __init__(self):
        from .anim import Spring
        self.ex = Spring(0, 140, 0.8, 0.01)        # 视线
        self.ey = Spring(0, 140, 0.8, 0.01)
        self.lh = Spring(0, 160, 0.75, 0.003)      # 左眼下眼睑（开心月牙）
        self.rh = Spring(0, 160, 0.75, 0.003)      # 右眼下眼睑
        self.tired = Spring(0, 60, 1.0, 0.003)     # 上眼睑（困倦）
        self.wide = Spring(0, 220, 0.45, 0.003)    # 放大（惊讶 / 星星眼）
        self.morph = Spring(0, 200, 0.7, 0.003)    # 特殊形状（爱心 / 眯眼 / 嘟嘴）出现的程度
        self.blush = Spring(0, 120, 0.9, 0.003)
        self.mood = "default"
        self._last_mood = ""
        self._near = False
        self.blink_at = time.monotonic() + 2.5
        self.last_attention = time.monotonic()
        self.surprise_until = 0.0
        self._t = time.monotonic()
        self.spread = 0.0          # 被按压时两眼额外分开的距离（s=1 时的像素）
        self.tilt = 0.0            # 被按压时每只眼向外倾斜的角度

    # ---------- 事件 ----------
    def react(self, kind: str = "surprise"):
        self.last_attention = time.monotonic()
        if kind == "surprise":
            self.surprise_until = time.monotonic() + 1.4
            self.wide.v += 9.0

    def _pick(self):
        import random
        choices = [m for m in self.MOODS if m != self._last_mood]
        self.mood = random.choice(choices)
        self._last_mood = self.mood

    # ---------- 状态推进 ----------
    def _step(self, look: QtCore.QPointF, near: bool, s: float):
        now = time.monotonic()
        dt = min(0.05, max(0.001, now - self._t))
        self._t = now
        if near and not self._near:
            self._pick()                       # 鼠标刚靠近：随机换表情
        elif not near and self._near:
            self.mood = "default"
        self._near = near
        if near:
            self.last_attention = now
        m = self.mood if near else "default"
        if now < self.surprise_until:
            m = "surprise"
        self._m = m
        # 视线
        if not near and abs(look.x()) > 420 * s:
            tx = math.sin(now * 0.55) * 0.8 + math.sin(now * 1.7) * 0.15
            ty = math.sin(now * 0.37) * 0.35
        else:
            tx = clamp(look.x() / (90.0 * s), -1, 1)
            ty = clamp(look.y() / (60.0 * s), -1, 1)
        if m == "shy":
            tx, ty = tx * 0.3 + 0.5, 0.75          # 害羞：看向斜下方
        self.ex.to(tx)
        self.ey.to(ty)
        self.lh.to({"happy": 1, "laugh": 1, "shy": 0.55, "wink": 1}.get(m, 0) if m != "wink" else 0)
        self.rh.to({"happy": 1, "laugh": 1, "shy": 0.55, "wink": 1}.get(m, 0))
        self.tired.to(0.55 if (now - self.last_attention > 60 and m == "default") else 0.0)
        self.wide.to({"star": 0.3, "surprise": 0.35}.get(m, 0.0))
        self.morph.to(1.0 if m in ("love", "squint", "pout") else 0.0)
        self.blush.to({"shy": 1.0, "love": 0.8, "happy": 0.5, "laugh": 0.6, "wink": 0.5}.get(m, 0.0))
        for sp in (self.ex, self.ey, self.lh, self.rh, self.tired, self.wide, self.morph, self.blush):
            sp.step(dt)
        # 眨眼（特殊表情时不眨）
        dur = 0.16 + 0.18 * self.tired.x
        if now >= self.blink_at + dur:
            gap = 2.4 + (math.sin(now * 12.9898) * 0.5 + 0.5) * 3.2
            self.blink_at = now + gap * (1.6 if self.tired.x > 0.3 else 1.0)
        b = 0.0
        if self.blink_at <= now < self.blink_at + dur and m in ("default", "pout", "shy", "star"):
            b = math.sin((now - self.blink_at) / dur * math.pi)
        return b

    # ---------- 绘制 ----------
    @staticmethod
    def _heart(cx, cy, size) -> QtGui.QPainterPath:
        p = QtGui.QPainterPath()
        w = size
        p.moveTo(cx, cy + w * 0.42)
        p.cubicTo(cx - w * 0.9, cy - w * 0.05, cx - w * 0.45, cy - w * 0.75, cx, cy - w * 0.28)
        p.cubicTo(cx + w * 0.45, cy - w * 0.75, cx + w * 0.9, cy - w * 0.05, cx, cy + w * 0.42)
        p.closeSubpath()
        return p

    @staticmethod
    def _sparkle(cx, cy, r) -> QtGui.QPainterPath:
        p = QtGui.QPainterPath()
        p.moveTo(cx, cy - r)
        p.quadTo(cx, cy, cx + r, cy)
        p.quadTo(cx, cy, cx, cy + r)
        p.quadTo(cx, cy, cx - r, cy)
        p.quadTo(cx, cy, cx, cy - r)
        return p

    def paint(self, p: QtGui.QPainter, cx: float, cy: float, s: float, a: float,
              look: QtCore.QPointF, near: bool):
        b = self._step(look, near, s)
        m = getattr(self, "_m", "default")
        now = time.monotonic()
        tired = clamp(self.tired.x, 0, 1)
        wide = clamp(self.wide.x, -0.3, 1.0)
        morph = clamp(self.morph.x, 0, 1)
        lx, ly = self.ex.x, self.ey.x
        bounce = math.sin(now * 16) * 1.6 * s if m == "laugh" else 0.0
        base_w, base_h, gap = 11.0 * s, 15.0 * s, 15.0 * s
        eye_col = theme.text(0.95 * a)
        glow_col = QtGui.QColor(theme.on_color()) if theme.dark else QtGui.QColor(0, 0, 0, 0)
        pink = QtGui.QColor(255, 92, 138)
        centers = []
        for side in (-1, 1):
            p.save()
            try:
                # 被按压时两只眼睛各自向外倾斜（按在中间时最明显）
                _ex0 = cx + side * (gap / 2 + base_w / 2 + self.spread * s / 2) + self.ex.x * 5.0 * s
                _ey0 = cy + self.ey.x * 3.0 * s
                if abs(self.tilt) > 0.05:
                    p.translate(_ex0, _ey0)
                    p.rotate(side * self.tilt)
                    p.translate(-_ex0, -_ey0)
                hap = clamp(self.lh.x if side < 0 else self.rh.x, 0, 1)
                curious = 1.0 + 0.22 * max(0.0, lx * side)
                w = base_w * (1 + 0.12 * wide) * (1 + 0.25 * b)
                h = base_h * curious * (1 + 0.18 * wide) * (1 - 0.88 * b)
                ex = cx + side * (gap / 2 + base_w / 2 + self.spread * s / 2) + lx * 5.0 * s
                ey = cy + ly * 3.0 * s + bounce
                centers.append((ex, ey))
                r = QtCore.QRectF(ex - w / 2, ey - h / 2, w, max(1.6 * s, h))
                # 光晕
                if glow_col.alpha() and a > 0.05:
                    g = QtGui.QRadialGradient(r.center(), max(r.width(), r.height()) * 0.85)
                    c1 = QtGui.QColor(pink if m == "love" else glow_col)
                    c1.setAlpha(round(85 * a))
                    c2 = QtGui.QColor(c1)
                    c2.setAlpha(0)
                    g.setColorAt(0.0, c1)
                    g.setColorAt(1.0, c2)
                    p.setPen(Qt.PenStyle.NoPen)
                    p.setBrush(g)
                    p.drawEllipse(r.center(), r.width() * 0.95, r.height() * 0.75 + 3 * s)
                # 特殊形状：爱心 / 眯眼 ><
                if m == "love" and morph > 0.05:
                    pulse = 1.0 + 0.08 * math.sin(now * 7)
                    p.setPen(Qt.PenStyle.NoPen)
                    hc = QtGui.QColor(pink)
                    hc.setAlphaF(a * morph)
                    p.setBrush(hc)
                    p.drawPath(self._heart(ex, ey, 15 * s * pulse * (0.6 + 0.4 * morph)))
                    continue
                if m == "squint" and morph > 0.05:
                    pen = QtGui.QPen(eye_col, 2.6 * s, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap, Qt.PenJoinStyle.RoundJoin)
                    p.setPen(pen)
                    p.setBrush(Qt.BrushStyle.NoBrush)
                    d = -side                               # 左眼 ">"、右眼 "<"
                    k = 5.5 * s * morph
                    path = QtGui.QPainterPath()
                    path.moveTo(ex - d * k, ey - k)
                    path.lineTo(ex + d * k, ey)
                    path.lineTo(ex - d * k, ey + k)
                    p.drawPath(path)
                    continue
                rad = min(w, r.height()) * 0.42
                eye = QtGui.QPainterPath()
                eye.addRoundedRect(r, rad, rad)
                if tired > 0.01:
                    lid = QtGui.QPainterPath()
                    lid.addRect(QtCore.QRectF(r.left() - 2, r.top() - 2, r.width() + 4, 2 + r.height() * 0.5 * tired))
                    eye = eye.subtracted(lid)
                if m == "pout" and morph > 0.05:
                    # 嘟嘴：内侧上眼角斜切出"小眉头"
                    lid = QtGui.QPainterPath()
                    lid.addRect(QtCore.QRectF(-r.width(), -r.height(), r.width() * 2.2, r.height() * 1.0))
                    tr = QtGui.QTransform()
                    tr.translate(r.center().x() - side * r.width() * 0.1, r.top() + r.height() * 0.32 * morph)
                    tr.rotate(side * -24 * morph)
                    eye = eye.subtracted(tr.map(lid))
                if hap > 0.01:
                    cut_r = r.width() * 0.9
                    cc = QtCore.QPointF(r.center().x(), r.bottom() + cut_r - r.height() * 0.62 * hap)
                    lid = QtGui.QPainterPath()
                    lid.addEllipse(cc, cut_r, cut_r)
                    eye = eye.subtracted(lid)
                if not eye.isEmpty():
                    p.setPen(Qt.PenStyle.NoPen)
                    p.setBrush(eye_col)
                    p.drawPath(eye)
                if m == "star" and r.height() > 6 * s:
                    sc = QtGui.QColor(20, 20, 26, round(220 * a)) if not theme.dark else QtGui.QColor(30, 30, 40, round(200 * a))
                    p.setBrush(sc)
                    p.drawPath(self._sparkle(ex + 1.4 * s, ey - 2.2 * s, 3.4 * s))
                    p.drawPath(self._sparkle(ex - 2.2 * s, ey + 3.0 * s, 1.6 * s))

            finally:
                p.restore()
        # 腮红
        bl = clamp(self.blush.x, 0, 1)
        if bl > 0.02:
            for (ex, ey), side in zip(centers, (-1, 1)):
                c = QtGui.QColor(255, 124, 162, round(150 * bl * a))
                p.setPen(Qt.PenStyle.NoPen)
                p.setBrush(c)
                p.drawEllipse(QtCore.QPointF(ex + side * 7.5 * s, ey + base_h * 0.55), 4.4 * s, 2.4 * s)
        # 嘴
        mx = cx + lx * 5.0 * s
        my = cy + base_h * 0.66 + ly * 3.0 * s + bounce
        mc = theme.text(0.9 * a)
        p.setBrush(Qt.BrushStyle.NoBrush)
        pen = QtGui.QPen(mc, 1.8 * s, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap)
        if m in ("happy", "wink", "love", "shy"):
            path = QtGui.QPainterPath()
            mw = 7.0 * s
            path.moveTo(mx - mw / 2, my)
            path.quadTo(mx, my + 4.2 * s, mx + mw / 2, my)
            p.setPen(pen)
            p.drawPath(path)
        elif m == "laugh":
            path = QtGui.QPainterPath()
            mw = 9.0 * s
            path.moveTo(mx - mw / 2, my - 0.5 * s)
            path.quadTo(mx, my + 8.5 * s, mx + mw / 2, my - 0.5 * s)
            path.closeSubpath()
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(mc)
            p.drawPath(path)
        elif m in ("star", "surprise"):
            p.setPen(pen)
            p.drawEllipse(QtCore.QPointF(mx, my + 1.5 * s), 2.4 * s, 2.8 * s)
        elif m == "pout":
            p.setPen(pen)
            p.drawLine(QtCore.QPointF(mx - 3 * s, my + 1.5 * s), QtCore.QPointF(mx + 3 * s, my + 1.5 * s))
        elif m == "squint":
            path = QtGui.QPainterPath()
            mw = 6.0 * s
            path.moveTo(mx - mw / 2, my)
            path.quadTo(mx, my + 3.5 * s, mx + mw / 2, my)
            p.setPen(pen)
            p.drawPath(path)


class CompactView:
    def __init__(self):
        self.media: dict = {}
        self.cover: QtGui.QPixmap | None = None
        self.activity: dict | None = None
        self.badges: dict[str, int] = {}
        self.weather: tuple | None = None   # (glyph, "18°", font_family)
        self.ticker: list[tuple[str, float, float]] = []  # (name, price, pct)
        self._mode = "idle"
        self._mode_t = 0.0
        # 收起态视图（滚轮切换）：clock = 时间天气，music = 音乐
        self.views = ["clock", "music"]
        self.view = "clock"
        self._view_t = -10.0
        # 新消息预览（由 app 注入最近一条提醒）：kind / name / sender / text / time
        self.msg: dict | None = None
        self.msg_t = -100.0
        self.msg_hover = False                 # 悬停时追加具体正文内容块
        self.vertical = False                  # 左右吸附时消息弹窗采用纵向卡片
        # 下载进度预览（由 app 注入当前下载任务）：有进行中的任务时自动显示
        self.download: dict | None = None
        self.download_tasks: list[dict] = []   # 当前全部进行中的任务（主任务在前）
        self.download_hover = False            # 多任务时悬停展开各任务进度条
        # 暂存箱：外部拖入时张开；放下后保持小箱子，方便直接拖出
        self.stash_drop_active = False
        self.stash_box = False
        self.stash_items: list[dict] = []
        self.stash_counts: tuple[int, int] = (0, 0)
        self.stash_rows: list[tuple[dict, QtCore.QRectF]] = []
        self.stash_hover_id = None
        self._dl_motions: dict[str, dict] = {}  # 每个任务独立的平滑进度状态
        self._dl_id = ""
        self._dl_raw = None
        self._dl_disp: float | None = None     # 主任务平滑后的显示百分比（兼容/主卡片）
        self._dl_goal: float | None = None
        self._dl_rate = 0.0
        self._dl_sample_t = 0.0
        self._dl_state = "downloading"
        self._dl_last_t = time.monotonic()
        self._dl_phase = 0.0
        self._bars = [0.0] * 4
        self._peak = 0.0
        # 歌词（由 app 设置：services.lyrics.Lyrics 或 None）
        self.lyrics = None
        self._lyr_w = 0.0
        self._lyr_idx = -2
        self._lyr_prev = ""
        self._lyr_t = 0.0
        self._lyr_cur = ""
        # 实时字幕（收起态两行：原文 / 译文）
        self.sub_on = False
        self.sub_jp = ""
        self.sub_zh = ""
        self.sub_t = -100.0
        # 收起态音乐视图右侧的播放 / 暂停键（灵动岛坐标，绘制时更新）
        self.play_rect: QtCore.QRectF | None = None
        self.play_hover = 0.0

    # --- 数据 ---
    def set_media(self, m: dict):
        self.media = m or {}

    def set_lyrics(self, lyr):
        """设置当前歌曲的歌词；按最长一行确定胶囊宽度（避免每句都改变宽度）。"""
        self.lyrics = lyr if lyr else None
        self._lyr_idx, self._lyr_prev = -2, ""
        if self.lyrics:
            fm = QtGui.QFontMetrics(ui_font(13, W.Medium))
            widest = max(fm.horizontalAdvance(x) for x in self.lyrics.lines)
            self._lyr_w = clamp(widest + 160, W_TEXT, 760)      # 宽度按整首最长一句固定，不随每句变化
        else:
            self._lyr_w = 0.0

    def media_pos(self) -> float:
        m = self.media
        pos = float(m.get("position") or 0)
        if m.get("playing"):
            pos += time.monotonic() - float(m.get("stamp") or time.monotonic())
        dur = float(m.get("duration") or 0)
        return min(pos, dur) if dur > 0 else pos

    def lyric_now(self) -> tuple[int, str, str]:
        """-> (行号, 歌词, 翻译)；没有歌词 / 没在播放时行号为 -1。"""
        if not self.lyrics or not self.media.get("title"):
            return -1, "", ""
        return self.lyrics.at(self.media_pos())

    # --- 实时字幕 ---
    def set_sub_running(self, on: bool):
        self.sub_on = bool(on)
        if not on:
            self.sub_jp = self.sub_zh = ""
            self.sub_t = -100.0

    def set_sub(self, jp: str | None = None, zh: str | None = None):
        if jp is not None:
            self.sub_jp = jp
        if zh is not None:
            self.sub_zh = zh
        self.sub_t = time.monotonic()

    def sub_active(self) -> bool:
        return self.sub_on and bool(self.sub_jp or self.sub_zh) and time.monotonic() - self.sub_t < SUB_HOLD_S

    def set_cover(self, img):
        self.cover = rounded_pixmap(img, 26, 7) if img is not None else None

    def show_activity(self, act: dict, duration: float = 2.4):
        a = dict(act)
        a["until"] = time.monotonic() + duration
        a["start"] = time.monotonic()
        self.activity = a

    def update_activity(self, **kw):
        """原地更新（例如连续调音量时不重新入场）。"""
        if self.activity:
            self.activity.update(kw)

    def set_view(self, v: str):
        if v in self.views or v == "msg":          # msg = 新消息预览（不在滚轮循环里）
            if v != self.view:
                self._view_t = time.monotonic()
            self.view = v

    def set_msg(self, d: dict | None):
        """设置收起态的新消息预览（最近一条提醒）；传 None 清除。"""
        self.msg = dict(d) if d else None
        self.msg_t = time.monotonic()

    def set_msg_hover(self, on: bool):
        on = bool(on and self.msg)
        if on != self.msg_hover:
            self.msg_hover = on
            self._view_t = time.monotonic() - 0.28  # 正文直接出现，尺寸由 Island 弹簧平滑展开

    def clear_msg(self):
        self.msg = None
        self.msg_hover = False

    # --- 暂存箱 ---
    def set_stash_drop(self, on: bool):
        """外部文件/文本拖到收起态上方：纵向张开成打开的箱子。"""
        on = bool(on)
        if on != self.stash_drop_active:
            self.stash_drop_active = on
            self._view_t = time.monotonic()

    def set_stash_box(self, items: list[dict] | None, counts: tuple[int, int] | None = None):
        """拖入完成后的小箱子内容；items 按最近顺序传入。"""
        rows = [dict(i) for i in (items or []) if isinstance(i, dict)]
        self.stash_items = rows
        self.stash_box = bool(rows)
        if counts is None:
            nf = sum(1 for i in rows if i.get("kind") == "file")
            nt = len(rows) - nf
            counts = (nf, nt)
        self.stash_counts = (int(counts[0]), int(counts[1]))
        if not rows:
            self.stash_rows = []
            self.stash_hover_id = None
        self._view_t = time.monotonic()

    def clear_stash_box(self):
        self.stash_box = False
        self.stash_items = []
        self.stash_counts = (0, 0)
        self.stash_rows = []
        self.stash_hover_id = None

    def clear_stash_all(self):
        self.clear_stash_box()
        self.set_stash_drop(False)

    def stash_visible(self) -> bool:
        return bool(self.stash_drop_active or (self.stash_box and self.stash_items))

    @staticmethod
    def _stash_row_rects(r: QtCore.QRectF, items: list[dict]) -> list[tuple[dict, QtCore.QRectF]]:
        rows: list[tuple[dict, QtCore.QRectF]] = []
        y = r.y() + 9 + STASH_HEAD_H
        for item in items[:STASH_ROWS_MAX]:
            rows.append((item, QtCore.QRectF(r.x() + 10, y, max(20.0, r.width() - 20),
                                             STASH_ROW_H - 4)))
            y += STASH_ROW_H
        return rows

    def stash_row_at(self, pos: QtCore.QPointF, body: QtCore.QRectF) -> dict | None:
        """小箱子内命中的暂存条目（拖出用）；只在 stash 模式有效。"""
        if self.mode() != "stash":
            return None
        for item, rect in self._stash_row_rects(body, self.stash_items):
            if rect.contains(pos):
                return item
        return None

    @staticmethod
    def _dl_tid(task: dict) -> str:
        return str(task.get("id") or f"{task.get('app', '')}:{task.get('name', '')}:{task.get('path', '')}")

    def download_multi(self) -> bool:
        return len(self.download_tasks) > 1

    def set_download_hover(self, on: bool):
        """多任务时悬停展开其余任务的进度条（尺寸由 Island 弹簧平滑展开）。"""
        on = bool(on and self.download_multi())
        if on != self.download_hover:
            self.download_hover = on
            self._view_t = time.monotonic() - 0.28

    def _sync_dl_primary(self):
        m = self._dl_motions.get(self._dl_id)
        if not m:
            self._dl_raw = None
            self._dl_disp = self._dl_goal = None
            self._dl_rate = 0.0
            self._dl_sample_t = 0.0
            self._dl_state = "downloading"
            return
        self._dl_raw = m["raw"]
        self._dl_disp = m["disp"]
        self._dl_goal = m["goal"]
        self._dl_rate = m["rate"]
        self._dl_sample_t = m["sample_t"]
        self._dl_state = m["state"]

    def set_download(self, tasks: list[dict] | None, speed_total: float | None = None):
        """收起态下载预览：传入当前全部下载任务，主卡片显示一条，其余作为列表数据。

        每个任务独立做样本平滑 + 速度外推，悬停展开时各条进度条都连续流动。
        """
        active: list[dict] = []
        for t in (tasks or []):
            st = str(t.get("state") or "downloading")
            if st in ("downloading", "paused"):
                active.append(t)
        if not active:
            self.download = None
            self.download_tasks = []
            self.download_hover = False
            self._dl_motions = {}
            self._dl_id = ""
            self._sync_dl_primary()
            self._dl_last_t = time.monotonic()
            return
        # 有正在下载的任务时优先显示它，暂停的排在后面
        active.sort(key=lambda t: 1 if str(t.get("state") or "downloading") == "paused" else 0)
        now = time.monotonic()
        was_empty = not self._dl_motions
        new_tasks: list[dict] = []
        for t in active:
            d = dict(t)
            d["_tid"] = self._dl_tid(t)
            new_tasks.append(d)
        ids = [t["_tid"] for t in new_tasks]
        # 主卡片保持在上一条主任务上（除非它已完成/被移除），避免多任务排序变化时卡片乱跳
        primary_id = self._dl_id if self._dl_id in ids else ids[0]
        if primary_id != ids[0]:
            new_tasks = ([t for t in new_tasks if t["_tid"] == primary_id]
                         + [t for t in new_tasks if t["_tid"] != primary_id])
        self._dl_id = primary_id
        if speed_total is None:
            speed_total = sum(float(t.get("speed") or 0.0) for t in new_tasks
                              if str(t.get("state") or "downloading") == "downloading")
        motions_new: dict[str, dict] = {}
        for d in new_tasks:
            tid = d["_tid"]
            st = str(d.get("state") or "downloading")
            raw_pct = d.get("percent")
            try:
                raw = (tid, None if raw_pct is None else round(float(raw_pct), 4), st,
                       round(float(d.get("speed") or 0.0), 2), float(d.get("total") or 0.0))
            except (TypeError, ValueError):
                raw = (tid, None, st, 0.0, 0.0)
            m = self._dl_motions.get(tid)
            if m is None:
                m = {"raw": None, "disp": None, "goal": None, "rate": 0.0,
                     "sample_t": now, "state": st}
            if raw != m["raw"]:
                m["raw"] = raw
                pct: float | None
                try:
                    pct = None if raw_pct is None else clamp(float(raw_pct), 0.0, 100.0)
                except (TypeError, ValueError):
                    pct = None
                speed = float(d.get("speed") or 0.0)
                total = float(d.get("total") or 0.0)
                rate = speed * 100.0 / total if (st == "downloading" and speed > 0 and total > 0) else 0.0
                if pct is None:
                    m["disp"] = m["goal"] = None
                    m["rate"] = 0.0
                    m["sample_t"] = now
                    m["state"] = st
                elif m["goal"] is None:
                    m["disp"] = m["goal"] = pct
                    m["rate"] = rate
                    m["sample_t"] = now
                    m["state"] = st
                elif pct + 2.0 < float(m["disp"] if m["disp"] is not None else pct) and st == "downloading":
                    m["disp"] = pct                     # 任务重新开始/进度回退：直接归位
                    m["goal"] = pct
                    m["rate"] = rate
                    m["sample_t"] = now
                    m["state"] = st
                else:
                    if pct <= m["goal"] + 1e-6:
                        rate = 0.0                      # 新样本未推进：停止速度外推
                    m["goal"] = pct
                    m["rate"] = rate
                    m["sample_t"] = now
                    m["state"] = st
            motions_new[tid] = m
        self._dl_motions = motions_new
        self.download_tasks = new_tasks
        if len(new_tasks) <= 1:
            self.download_hover = False
        d = dict(new_tasks[0])
        d["count"] = len(new_tasks)
        d["speed_total"] = max(0.0, float(speed_total or 0.0))
        self.download = d
        if was_empty:
            self._dl_last_t = now
        self._sync_dl_primary()

    def _advance_download(self, now: float | None = None):
        now = time.monotonic() if now is None else float(now)
        dt = clamp(now - self._dl_last_t, 0.0, 0.05)
        self._dl_last_t = now
        if self.download is None:
            return
        self._dl_phase = (self._dl_phase + dt * 1.2) % 1.6
        for m in self._dl_motions.values():
            if m["disp"] is None or m["goal"] is None:
                continue
            eff = m["goal"]
            if m["state"] == "downloading" and m["rate"] > 0:
                lead = min(max(0.0, now - m["sample_t"]), 1.2) * m["rate"]
                eff = min(99.6, eff + lead)
            diff = eff - m["disp"]
            if abs(diff) > 0.004:
                if dt > 0:
                    m["disp"] += diff * (1.0 - math.exp(-dt / 0.085))
            elif m["rate"] <= 0:
                m["disp"] = m["goal"]
        self._sync_dl_primary()

    def _download_right_text(self) -> str:
        d = self.download or {}
        st = str(d.get("state") or "downloading")
        pct = self._dl_disp if self._dl_disp is not None else d.get("percent")
        pct_txt = ""
        if pct is not None:
            try:
                pct_txt = f"{clamp(float(pct), 0.0, 100.0):.0f}%"
            except (TypeError, ValueError):
                pct_txt = ""
        if st == "paused":
            return f"已暂停 · {pct_txt}" if pct_txt else "已暂停"
        if str(d.get("source") or "") == "transfer" and float(d.get("received") or 0) <= 0:
            return "传输中"
        sp = float(d.get("speed_total") or 0.0)
        speed_txt = f"↓ {fmt_bytes(sp, True)}" if sp > 0 else ""
        if pct_txt and speed_txt:
            return f"{pct_txt} · {speed_txt}"
        return pct_txt or speed_txt or "下载中"

    def _dl_row_right(self, task: dict, m: dict | None) -> str:
        st = str(task.get("state") or "downloading")
        disp = m.get("disp") if m else None
        pct_txt = ""
        if disp is not None:
            try:
                pct_txt = f"{clamp(float(disp), 0.0, 100.0):.0f}%"
            except (TypeError, ValueError):
                pct_txt = ""
        if st == "paused":
            return f"已暂停 · {pct_txt}" if pct_txt else "已暂停"
        if str(task.get("source") or "") == "transfer" and float(task.get("received") or 0) <= 0:
            return "传输中"
        if pct_txt:
            return pct_txt
        sp = float(task.get("speed") or 0.0)
        return f"↓ {fmt_bytes(sp, True)}" if sp > 0 else "下载中"

    def _dl_detail_rows(self) -> tuple[list[dict], int]:
        """悬停展开时主卡片之外要显示的任务行，以及未展开的剩余数量。"""
        if not (self.download_hover and self.download_multi()):
            return [], 0
        extras = self.download_tasks[1:1 + DL_MAX_EXTRA]
        more = max(0, len(self.download_tasks) - 1 - len(extras))
        return extras, more

    def _dl_detail_h(self) -> float:
        extras, more = self._dl_detail_rows()
        if not extras and not more:
            return 0.0
        return 8.0 + len(extras) * DL_ROW_H + (20.0 if more else 0.0) + 6.0

    def cycle_view(self, d: int):
        i = self.views.index(self.view) if self.view in self.views else 0
        self.view = self.views[(i + (1 if d < 0 else -1)) % len(self.views)]
        self._view_t = time.monotonic()
        return self.view

    def playing(self) -> bool:
        return bool(self.media.get("has_session") and self.media.get("playing") and self.media.get("title"))

    def mode(self) -> str:
        now = time.monotonic()
        msg_ready = self.view == "msg" and bool(self.msg)
        dl_ready = bool(self.download)
        if self.stash_drop_active:
            m = "stash_drop"         # 外部拖入经过：优先张开箱子，不被消息/下载抢走
        elif self.stash_box and self.stash_items:
            m = "stash"              # 拖入后的暂存小箱子：保持可拖出，直到拖出或收起
        elif self.activity and now < self.activity["until"] and not msg_ready:
            m = "activity"
        elif self.sub_active():
            m = "subtitle"            # 有人在说话时字幕优先；安静几秒后回到原视图（音乐 / 时间 / 小形象）
            self.activity = None
        elif msg_ready:
            self.activity = None
            m = "msg"                 # 新消息预览优先于音量等临时提示，避免卡片被顶掉后无法悬停
        elif dl_ready:
            self.activity = None
            m = "download"            # 有进行中的下载任务时，收起态自动显示下载进度预览
        else:
            self.activity = None
            m = "media" if self.view == "music" else "idle"
        if m != self._mode:
            self._mode = m
            self._mode_t = now
        return m

    def busy(self) -> bool:
        """是否需要持续动画帧。"""
        now = time.monotonic()
        m = self.mode()
        if m == "stash_drop":
            return True                    # 箱子口呼吸描边
        if m == "download":
            if now - self._view_t < 1.4 or now - self._mode_t < 0.32:
                return True
            tasks = self.download_tasks or ([self.download] if self.download else [])
            for task in tasks:
                if str(task.get("state") or "downloading") == "paused":
                    continue
                ms = self._dl_motions.get(task.get("_tid") or self._dl_tid(task))
                if ms is None or ms.get("disp") is None:
                    return True            # 大小未知：流动光带
                if float(ms.get("rate") or 0.0) > 0:
                    return True            # 速度外推，进度条需要连续刷新
                if ms.get("goal") is not None and abs(ms["goal"] - ms["disp"]) > 0.01:
                    return True            # 进度平滑尚未收敛
            return False
        if m == "activity":
            return True
        if m == "subtitle":
            return True                    # 需要持续到 7 秒后自动退回原视图
        if m == "media":
            return self.playing()          # 暂停 / 无歌曲时画面静止
        if now - self._view_t < 1.4 or now - self._mode_t < 0.32:
            return True                    # 视图入场淡入 / 切换过渡
        return False                       # stash / msg / idle 静态画面，不空转帧

    # --- 尺寸 ---
    def size_hint(self) -> tuple[float, float]:
        m = self.mode()
        nb = sum(1 for v in self.badges.values() if v)
        if m == "stash_drop":
            if self.vertical:
                return W_SIDE_STASH, H_SIDE_STASH_DROP
            return W_STASH_DROP, H_STASH_DROP
        if m == "stash":
            n = max(1, min(len(self.stash_items), STASH_ROWS_MAX))
            h = STASH_BASE_H + n * STASH_ROW_H
            return (W_SIDE_STASH if self.vertical else W_STASH), h
        if m == "activity":
            if self.vertical:
                return W_SIDE_ACT, H_SIDE_ACT
            a = self.activity
            t = a.get("type")
            if t in ("volume", "brightness"):
                return 280, H_ACT
            fm = QtGui.QFontMetrics(ui_font(13, W.DemiBold))
            w = 70 + fm.horizontalAdvance(a.get("title", "")) + QtGui.QFontMetrics(ui_font(12)).horizontalAdvance(a.get("sub", ""))
            return clamp(w + 24, 220, 460), H_ACT
        if m == "subtitle":
            if self.vertical:
                return W_SIDE_SUB, H_SIDE_SUB
            return W_TEXT + nb * 12, H_SUB                        # 固定宽度：说话时不会一直伸缩
        if m == "download":
            detail_h = self._dl_detail_h()
            if self.vertical:
                return W_SIDE_DL, H_SIDE_DL + detail_h
            d = self.download or {}
            name = str(d.get("name") or "下载中")
            fm = QtGui.QFontMetrics(ui_font(12.5, W.DemiBold))
            w = clamp(84 + fm.horizontalAdvance(name), 276, 360)
            extras, _more = self._dl_detail_rows()
            if extras:
                f2 = QtGui.QFontMetrics(ui_font(11.5, W.DemiBold))
                widest = max(f2.horizontalAdvance(str(t.get("name") or "下载中")) for t in extras)
                w = max(w, min(420, 130 + widest))
            return w, H_DL + detail_h
        if m == "msg":
            if self.vertical:
                return (W_SIDE_MSG_HOVER, H_SIDE_MSG_HOVER) if self.msg_hover else (W_SIDE_MSG, H_SIDE_MSG)
            d = self.msg or {}
            fm = QtGui.QFontMetrics(ui_font(13, W.DemiBold))
            f2 = QtGui.QFontMetrics(ui_font(12))
            app_label = self._msg_app_name(d)
            w = 66 + fm.horizontalAdvance(d.get("sender") or ("新邮件" if d.get("kind") == "mail" else "新消息")) \
                + f2.horizontalAdvance(app_label) + 76
            if self.msg_hover:
                body = " ".join(self._msg_text().split())
                w = max(w, 350, min(520, 80 + f2.horizontalAdvance(body) / 2))
            return clamp(w, 250, 520), H_MSG + (H_MSG_DETAIL if self.msg_hover else 0)
        if m == "media":
            if self.vertical:
                return W_SIDE_MEDIA, H_SIDE_MEDIA
            if not self.playing() and not self.media.get("title"):
                return 190 + nb * 12, H_MEDIA
            return max(300, self._lyr_w) + 34 + nb * 12, H_MEDIA
        if self.vertical:
            return W_SIDE_IDLE, H_SIDE_IDLE
        w = 150 + (64 if self.weather else 0) + nb * 14
        return w, H_IDLE

    # --- 绘制 ---
    def paint(self, p: QtGui.QPainter, r: QtCore.QRectF, alpha: float, peak: float):
        if alpha <= 0.01 or r.width() < 40:
            return
        m = self.mode()
        fade = ease_out((time.monotonic() - self._mode_t) / 0.28)
        a = alpha * fade
        self._peak = self._peak * 0.6 + peak * 0.4
        p.save()
        p.setClipRect(r.adjusted(2 if self.vertical else 6, 0, -2 if self.vertical else -6, 0),
                      Qt.ClipOperation.IntersectClip)
        if m != "media":
            self.play_rect = None
        if m == "stash_drop":
            self._paint_stash_drop(p, r, a)
        elif m == "stash":
            self._paint_stash_box(p, r, a)
        elif m == "activity":
            self._paint_activity(p, r, a)
        elif m == "subtitle":
            self._paint_subtitle(p, r, a)
        elif m == "msg":
            self._paint_msg(p, r, a)
        elif m == "download":
            self._paint_download(p, r, a)
        elif m == "media":
            if not self.media.get("title"):
                self._paint_no_media(p, r, a)
            else:
                self._paint_media(p, r, a)
        else:
            self._paint_idle(p, r, a)
        p.restore()
        if m not in ("activity", "stash_drop", "stash"):
            self._paint_dots(p, r, alpha)

    def _paint_dots(self, p, r, alpha):
        """（已关闭）切换视图时不显示页码小圆点。"""
        return
        k = time.monotonic() - self._view_t
        if k > 1.4:
            return
        a = alpha * (1.0 if k < 0.9 else max(0.0, 1 - (k - 0.9) / 0.5))
        n = len(self.views)
        cx = r.center().x()
        y = r.bottom() - 4.5 if r.height() > 30 else r.bottom() - 3
        for i, v in enumerate(self.views):
            on = v == self.view
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.text((0.9 if on else 0.3) * a))
            w = 9 if on else 3.4
            x = cx + (i - (n - 1) / 2) * 9
            p.drawRoundedRect(QtCore.QRectF(x - w / 2, y - 1.7, w, 3.4), 1.7, 1.7)

    def _paint_subtitle(self, p, r, a):
        """两行字幕：上面原文（小字，较淡），下面译文（大字）；太长时保留结尾（最新的话）。"""
        if self.vertical:
            self._paint_subtitle_vertical(p, r, a)
            return
        x = r.x() + 18
        w = r.width() - 36 - (self._badges_w() if any(self.badges.values()) else 0)
        if any(self.badges.values()):
            self._badges(p, r.right() - 14, r.y() + 16, a)
        cy = r.center().y()
        fj, fz = ui_font(12), ui_font(15, W.DemiBold)
        fmj, fmz = QtGui.QFontMetrics(fj), QtGui.QFontMetrics(fz)

        def tail(fm, text):
            text = " ".join((text or "").split())
            if fm.horizontalAdvance(text) <= w:
                return text
            return fm.elidedText(text, Qt.TextElideMode.ElideLeft, int(w))
        jp = tail(fmj, self.sub_jp)
        zh = tail(fmz, self.sub_zh) or "…"
        top = QtCore.QRectF(x, cy - 22, w, 18)
        bot = QtCore.QRectF(x, cy - 3, w, 24)
        p.setFont(fj)
        p.setPen(theme.text(0.62 * a))
        p.drawText(top, Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignHCenter, jp)
        p.setFont(fz)
        p.setPen(theme.text(a))
        p.drawText(bot, Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignHCenter, zh)

    # --- 收起态：暂存箱（拖入打开 / 小箱子展示） ---
    def _draw_open_box(self, p: QtGui.QPainter, rect: QtCore.QRectF, a: float,
                       openness: float = 1.0, arrow: bool = True):
        """手绘一只正在张开的箱子：箱体 + 掀开的盖子 + 向下的放入箭头。"""
        p.save()
        w, h = max(8.0, rect.width()), max(8.0, rect.height())
        cx, cy = rect.center().x(), rect.center().y()
        accent = QtGui.QColor(theme.accent)
        accent.setAlphaF(clamp(accent.alphaF() * a, 0.0, 1.0))
        bw, bh = w * 0.72, h * 0.34
        bx, by = cx - bw / 2.0, cy - bh * 0.12
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(accent)
        p.drawRoundedRect(QtCore.QRectF(bx, by, bw, bh), bh * 0.26, bh * 0.26)
        # 箱口暗槽
        slot = QtGui.QColor(12, 16, 24)
        slot.setAlphaF(0.24 * a)
        p.setBrush(slot)
        p.drawRoundedRect(QtCore.QRectF(bx + bw * 0.12, by - 1.5, bw * 0.76, max(3.0, bh * 0.2)), 2.2, 2.2)
        # 绕左上铰链掀起的箱盖
        lid_h = max(3.2, h * 0.13)
        lid = QtGui.QColor(accent)
        lid.setAlphaF(accent.alphaF() * 0.78)
        p.save()
        p.translate(bx, by)
        p.rotate(-38.0 * clamp(openness, 0.0, 1.0))
        p.setBrush(lid)
        p.setPen(Qt.PenStyle.NoPen)
        p.drawRoundedRect(QtCore.QRectF(0, -lid_h, bw, lid_h), lid_h * 0.42, lid_h * 0.42)
        p.restore()
        if arrow:
            p.setBrush(Qt.BrushStyle.NoBrush)
            p.setPen(QtGui.QPen(QtGui.QColor(255, 255, 255, round(220 * a)),
                                max(1.5, w * 0.045), Qt.PenStyle.SolidLine,
                                Qt.PenCapStyle.RoundCap, Qt.PenJoinStyle.RoundJoin))
            ax = cx
            ay = by + bh * 0.24
            ah = bh * 0.40
            aw = bh * 0.22
            p.drawLine(QtCore.QPointF(ax, ay), QtCore.QPointF(ax, ay + ah))
            p.drawLine(QtCore.QPointF(ax - aw, ay + ah - aw), QtCore.QPointF(ax, ay + ah))
            p.drawLine(QtCore.QPointF(ax + aw, ay + ah - aw), QtCore.QPointF(ax, ay + ah))
        p.restore()

    def _paint_stash_drop(self, p: QtGui.QPainter, r: QtCore.QRectF, a: float):
        """外部拖入经过收起态：纵向张开成一只打开的箱子，提示松手放入。"""
        t = time.monotonic()
        k = ease_out(clamp((t - self._mode_t) / 0.26, 0.0, 1.0))
        mouth = r.adjusted(9, 9, -9, -9)
        rad = min(18.0, r.height() * 0.18)
        # 张开的箱口凹槽（比外框稍暗，像往里凹）
        hole = QtGui.QColor(theme.card(1.25))
        if hole.lightnessF() > 0.5:  # 浅色主题：稍微压暗，避免一片死白
            hole = QtGui.QColor(theme.track())
        hole.setAlphaF(clamp(hole.alphaF() * a * (0.72 + 0.28 * k), 0.0, 1.0))
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(hole)
        p.drawRoundedRect(mouth, rad, rad)
        # 呼吸的强调色描边
        pulse = 0.5 + 0.5 * math.sin(t * 4.4)
        edge = QtGui.QColor(theme.accent)
        edge.setAlphaF((0.26 + 0.34 * pulse) * a * k)
        p.setBrush(Qt.BrushStyle.NoBrush)
        p.setPen(QtGui.QPen(edge, 1.3))
        p.drawRoundedRect(mouth.adjusted(0.8, 0.8, -0.8, -0.8), max(2.0, rad - 0.8), max(2.0, rad - 0.8))
        # 左侧箱子图标 + 右侧两行文案
        icon_s = min(46.0, max(34.0, r.height() * 0.44))
        pad = 16.0 if r.width() >= 230 else 12.0
        ix = r.x() + pad
        iy = r.center().y() - icon_s / 2.0 + (1.0 - k) * 5.0
        self._draw_open_box(p, QtCore.QRectF(ix, iy, icon_s, icon_s), a, 0.25 + 0.75 * k)
        tx = ix + icon_s + (11.0 if r.width() >= 230 else 8.0)
        tw = max(30.0, r.right() - pad - tx)
        cy = r.center().y()
        title, sub = "松手放进暂存箱", "文件 · 文件夹 · 文本"
        p.setFont(ui_font(12.5 if r.width() >= 230 else 12.0, W.DemiBold))
        p.setPen(theme.text(a * (0.65 + 0.35 * k)))
        p.drawText(QtCore.QRectF(tx, cy - 18, tw, 20),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, title)
        p.setFont(ui_font(10.5))
        p.setPen(theme.text3(0.95 * a))
        p.drawText(QtCore.QRectF(tx, cy + 3, tw, 17),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, sub)

    def _draw_stash_item_icon(self, p: QtGui.QPainter, rect: QtCore.QRectF,
                              item: dict, a: float, hot: bool = False):
        """条目左侧小图标：文件画折角文档，文本画段落横线。"""
        p.save()
        accent = QtGui.QColor(theme.accent)
        bg = QtGui.QColor(accent)
        bg.setAlphaF((0.20 if hot else 0.14) * a)
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(bg)
        p.drawRoundedRect(rect, rect.width() * 0.28, rect.width() * 0.28)
        fg = QtGui.QColor(accent)
        fg.setAlphaF(0.95 * a)
        if item.get("kind") == "file":
            # 折角文档
            w, h = rect.width(), rect.height()
            doc = QtCore.QRectF(rect.x() + w * 0.30, rect.y() + h * 0.22, w * 0.40, h * 0.56)
            p.setPen(QtGui.QPen(fg, 1.5, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap, Qt.PenJoinStyle.RoundJoin))
            p.setBrush(Qt.BrushStyle.NoBrush)
            fold = doc.width() * 0.36
            path = QtGui.QPainterPath()
            path.moveTo(doc.left(), doc.top())
            path.lineTo(doc.right() - fold, doc.top())
            path.lineTo(doc.right(), doc.top() + fold)
            path.lineTo(doc.right(), doc.bottom())
            path.lineTo(doc.left(), doc.bottom())
            path.closeSubpath()
            p.drawPath(path)
            p.drawLine(QtCore.QPointF(doc.right() - fold, doc.top()),
                       QtCore.QPointF(doc.right() - fold, doc.top() + fold))
            p.drawLine(QtCore.QPointF(doc.right() - fold, doc.top() + fold),
                       QtCore.QPointF(doc.right(), doc.top() + fold))
        else:
            # 文本段落
            x0 = rect.x() + rect.width() * 0.27
            x1 = rect.right() - rect.width() * 0.27
            p.setPen(QtGui.QPen(fg, 1.7, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap))
            for i, frac in enumerate((0.30, 0.45, 0.60, 0.75)):
                y = rect.y() + rect.height() * frac
                p.drawLine(QtCore.QPointF(x0, y), QtCore.QPointF(x1 if i < 2 else x0 + (x1 - x0) * 0.62, y))
        p.restore()

    def _paint_stash_box(self, p: QtGui.QPainter, r: QtCore.QRectF, a: float):
        """拖入后的小箱子：标题 + 最近几条暂存内容，悬停某行可直接拖出。"""
        rows = self._stash_row_rects(r, self.stash_items)
        self.stash_rows = rows
        head_y = r.y() + 9
        icon_s = 22.0
        hx = r.x() + 12
        self._draw_open_box(p, QtCore.QRectF(hx, head_y + 2, icon_s, icon_s), a, 0.78, arrow=False)
        p.setFont(ui_font(12.5, W.DemiBold))
        p.setPen(theme.text(a))
        p.drawText(QtCore.QRectF(hx + icon_s + 7, head_y, 80, STASH_HEAD_H - 4),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, "暂存箱")
        nf, nt = self.stash_counts
        parts = []
        if nf:
            parts.append(f"{nf} 文件")
        if nt:
            parts.append(f"{nt} 文本")
        cnt = " · ".join(parts) or f"{len(self.stash_items)} 项"
        p.setFont(ui_font(10.5, num=True))
        p.setPen(theme.text3(0.95 * a))
        p.drawText(QtCore.QRectF(r.x() + 12, head_y, r.width() - 24, STASH_HEAD_H - 4),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignRight, cnt)
        # 细压条
        p.setPen(Qt.PenStyle.NoPen)
        line = QtGui.QColor(theme.text(0.12))
        line.setAlphaF(min(1.0, line.alphaF() * a))
        p.setBrush(line)
        p.drawRoundedRect(QtCore.QRectF(r.x() + 12, head_y + STASH_HEAD_H - 4, r.width() - 24, 1.2), 0.6, 0.6)

        for item, rr in rows:
            iid = item.get("id")
            hov = iid is not None and iid == self.stash_hover_id
            bg = QtGui.QColor(theme.card(1.5 if hov else 0.85))
            bg.setAlphaF(clamp(bg.alphaF() * a * (1.0 if hov else 0.8), 0.0, 1.0))
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(bg)
            p.drawRoundedRect(rr, 11, 11)
            irect = QtCore.QRectF(rr.x() + 7, rr.y() + (rr.height() - 22) / 2.0, 22, 22)
            self._draw_stash_item_icon(p, irect, item, a, hov)
            # 右侧标签：悬停时提示“拖出”
            tag = "拖出" if hov else ("文件" if item.get("kind") == "file" else "文本")
            p.setFont(ui_font(10.5, W.DemiBold if hov else W.Normal, num=hov))
            tfm = QtGui.QFontMetrics(p.font())
            tag_w = tfm.horizontalAdvance(tag) + (10 if hov else 0)
            tag_rect = QtCore.QRectF(rr.right() - tag_w - 7, rr.y() + (rr.height() - 20) / 2.0,
                                     max(18.0, tag_w), 20)
            if hov:
                chip = QtGui.QColor(theme.accent)
                chip.setAlphaF(clamp(chip.alphaF() * 0.20 * a, 0.0, 1.0))
                p.setPen(Qt.PenStyle.NoPen)
                p.setBrush(chip)
                p.drawRoundedRect(tag_rect, 7, 7)
            tag_col = QtGui.QColor(theme.accent) if hov else QtGui.QColor(theme.text3(0.9 * a))
            if hov:
                tag_col.setAlphaF(clamp(tag_col.alphaF() * a, 0.0, 1.0))
            p.setPen(tag_col)
            p.drawText(tag_rect, Qt.AlignmentFlag.AlignCenter, tag)
            # 名称 / 文本首行
            name = str(item.get("name") or "")
            if not name:
                txt = str(item.get("text") or "")
                name = next((ln.strip() for ln in txt.splitlines() if ln.strip()), "文本")
            name_w = max(24.0, tag_rect.left() - (irect.right() + 8) - 4)
            p.setFont(ui_font(12.5, W.Medium))
            fm = QtGui.QFontMetrics(p.font())
            show = fm.elidedText(name, Qt.TextElideMode.ElideMiddle, int(name_w))
            p.setPen(theme.text((1.0 if hov else 0.92) * a))
            p.drawText(QtCore.QRectF(irect.right() + 8, rr.y(), name_w, rr.height()),
                       Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, show)

    # --- 收起态：下载进度预览 ---
    def _paint_download(self, p, r, a):
        """收起态下载进度预览：图标 + 文件名 + 百分比/速度 + 连续流动的进度条。"""
        self._advance_download()
        if self.vertical:
            self._paint_download_vertical(p, r, a)
            return
        d = self.download or {}
        st = str(d.get("state") or "downloading")
        paused = st == "paused"
        accent = QtGui.QColor(theme.accent)
        tone = QtGui.QColor(theme.text2(1.0) if paused else theme.accent)

        # 左侧下载图标
        cy = r.y() + 16.0
        ir = QtCore.QRectF(r.x() + 11, cy - 12, 24, 24)
        bg = QtGui.QColor(tone)
        bg.setAlphaF(bg.alphaF() * 0.16 * a)
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(bg)
        p.drawEllipse(ir)
        p.setFont(icon_font(12))
        p.setPen(QtGui.QColor(tone.red(), tone.green(), tone.blue(), round(tone.alpha() * a)))
        p.drawText(ir, Qt.AlignmentFlag.AlignCenter, G.PAUSE if paused else G.DOWN)
        self._draw_dl_count(p, ir, d, accent, a)

        # 右侧百分比 · 速度
        right_txt = self._download_right_text()
        p.setFont(ui_font(11.5, W.Medium, num=True))
        rfm = QtGui.QFontMetrics(p.font())
        right_w = rfm.horizontalAdvance(right_txt)
        right_x = r.right() - 12 - right_w
        p.setPen(theme.text2(a) if paused else theme.text(a))
        p.drawText(QtCore.QRectF(right_x, r.y() + 3, right_w + 2, 22),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignRight, right_txt)

        # 文件名
        tx = ir.right() + 9
        name_w = max(24.0, right_x - tx - 8)
        p.setFont(ui_font(12.5, W.DemiBold))
        fm = QtGui.QFontMetrics(p.font())
        name = str(d.get("name") or "下载中")
        show = fm.elidedText(name, Qt.TextElideMode.ElideMiddle, int(name_w))
        p.setPen(theme.text2(a) if paused else theme.text(a))
        p.drawText(QtCore.QRectF(tx, r.y() + 3, name_w, 22),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, show)

        # 进度条
        bar = QtCore.QRectF(tx, r.y() + 33, max(20.0, r.right() - 12 - tx), 4.0)
        self._draw_dl_bar(p, bar, accent, a, self._dl_disp, shimmer=not paused)
        self._paint_download_detail(p, r, a, H_DL, 10)

    def _draw_dl_count(self, p, ir, d, accent, a):
        count = int(d.get("count") or 1)
        if count <= 1:
            return
        txt = str(count) if count < 100 else "99+"
        p.setFont(ui_font(8.5, W.Bold, num=True))
        nw = max(13.0, QtGui.QFontMetrics(p.font()).horizontalAdvance(txt) + 6)
        pill = QtCore.QRectF(ir.right() - 6, ir.bottom() - 8, nw, 13)
        pc = QtGui.QColor(accent)
        pc.setAlphaF(pc.alphaF() * a)
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(pc)
        p.drawRoundedRect(pill, 6.5, 6.5)
        p.setPen(QtGui.QColor(255, 255, 255, round(245 * a)))
        p.drawText(pill, Qt.AlignmentFlag.AlignCenter, txt)

    def _draw_dl_bar(self, p, bar, accent, a, disp: float | None, shimmer: bool = True):
        p.setPen(Qt.PenStyle.NoPen)
        track = theme.track()
        track.setAlphaF(track.alphaF() * a)
        p.setBrush(track)
        p.drawRoundedRect(bar, 2.0, 2.0)
        bw = bar.width()
        if bw <= 1:
            return
        if disp is not None:
            frac = clamp(disp / 100.0, 0.0, 1.0)
            fw = bw * frac
            if fw > 0.2:
                fill = QtGui.QColor(accent)
                fill.setAlphaF(fill.alphaF() * a)
                p.setBrush(fill)
                p.drawRoundedRect(QtCore.QRectF(bar.x(), bar.y(), max(3.0, fw), bar.height()), 2.0, 2.0)
        elif shimmer:
            # 总大小未知：来回流动的进度光带
            clip = QtGui.QPainterPath()
            clip.addRoundedRect(bar, 2.0, 2.0)
            p.save()
            p.setClipPath(clip, Qt.ClipOperation.IntersectClip)
            fill = QtGui.QColor(accent)
            fill.setAlphaF(fill.alphaF() * 0.82 * a)
            p.setBrush(fill)
            seg = max(24.0, bw * 0.24)
            x = bar.x() - seg + (self._dl_phase / 1.6) * (bw + seg)
            p.drawRoundedRect(QtCore.QRectF(x, bar.y(), seg, bar.height()), 2.0, 2.0)
            p.restore()

    def _paint_download_detail(self, p, r, a, top: float, inset: float):
        """多任务悬停：在主卡片下方展开其余任务的进度条列表。"""
        extras, more = self._dl_detail_rows()
        if not extras and not more:
            return
        box = QtCore.QRectF(r.x() + inset, r.y() + top + 1,
                            max(20.0, r.width() - 2 * inset), max(20.0, r.height() - top - 7))
        p.setPen(Qt.PenStyle.NoPen)
        c = theme.card(1.25)
        c.setAlphaF(c.alphaF() * a)
        p.setBrush(c)
        p.drawRoundedRect(box, 12, 12)
        x = box.x() + 10
        w = max(20.0, box.width() - 20)
        y = box.y() + 7
        for task in extras:
            self._paint_dl_row(p, x, y, w, task, a)
            y += DL_ROW_H
        if more:
            p.setFont(ui_font(10.5, W.Medium, num=True))
            p.setPen(theme.text3(0.9 * a))
            p.drawText(QtCore.QRectF(x, y, w, 16),
                       Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, f"还有 {more} 个任务")

    def _paint_dl_row(self, p, x: float, y: float, w: float, task: dict, a: float):
        st = str(task.get("state") or "downloading")
        paused = st == "paused"
        tid = task.get("_tid") or self._dl_tid(task)
        m = self._dl_motions.get(tid) or {}
        disp = m.get("disp")
        right = self._dl_row_right(task, m)
        p.setFont(ui_font(10.5, W.Medium, num=True))
        rfm = QtGui.QFontMetrics(p.font())
        rw = rfm.horizontalAdvance(right)
        rx = x + w - rw
        p.setPen(theme.text2(a) if paused else theme.text(a))
        p.drawText(QtCore.QRectF(rx, y, rw + 2, 16),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignRight, right)
        name_w = max(20.0, rx - x - 8)
        p.setFont(ui_font(11.5, W.DemiBold))
        fm = QtGui.QFontMetrics(p.font())
        show = fm.elidedText(str(task.get("name") or "下载中"), Qt.TextElideMode.ElideMiddle, int(name_w))
        p.setPen(theme.text2(a) if paused else theme.text(a))
        p.drawText(QtCore.QRectF(x, y, name_w, 16),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, show)
        tone = QtGui.QColor(theme.text2(1.0)) if paused else QtGui.QColor(theme.accent)
        bar = QtCore.QRectF(x, y + 21, w, 4.0)
        self._draw_dl_bar(p, bar, tone, a, disp, shimmer=not paused)

    def _paint_download_vertical(self, p, r, a):
        d = self.download or {}
        st = str(d.get("state") or "downloading")
        paused = st == "paused"
        accent = QtGui.QColor(theme.accent)
        tone = QtGui.QColor(theme.text2(1.0) if paused else theme.accent)
        cx = r.center().x()

        ir = QtCore.QRectF(cx - 15, r.y() + 12, 30, 30)
        bg = QtGui.QColor(tone)
        bg.setAlphaF(bg.alphaF() * 0.16 * a)
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(bg)
        p.drawEllipse(ir)
        p.setFont(icon_font(14))
        p.setPen(QtGui.QColor(tone.red(), tone.green(), tone.blue(), round(tone.alpha() * a)))
        p.drawText(ir, Qt.AlignmentFlag.AlignCenter, G.PAUSE if paused else G.DOWN)
        self._draw_dl_count(p, ir, d, accent, a)

        # 文件名（最多两行）
        inner = r.width() - 24
        p.setFont(ui_font(12, W.DemiBold))
        fm = QtGui.QFontMetrics(p.font())
        lines = _wrap_lines(str(d.get("name") or "下载中"), fm, inner, 2)
        p.setPen(theme.text2(a) if paused else theme.text(a))
        y = r.y() + 50
        for ln in lines:
            p.drawText(QtCore.QRectF(r.x() + 12, y, inner, 17), Qt.AlignmentFlag.AlignCenter, ln)
            y += 17

        # 大号百分比 / 状态
        waiting_transfer = (str(d.get("source") or "") == "transfer"
                            and float(d.get("received") or 0) <= 0 and not paused)
        pct_txt = f"{clamp(self._dl_disp, 0.0, 100.0):.0f}%" if self._dl_disp is not None else "下载中"
        if waiting_transfer:
            pct_txt = "传输中"
        p.setFont(ui_font(15, W.DemiBold, num=True))
        p.setPen(theme.text(a))
        p.drawText(QtCore.QRectF(r.x() + 10, r.y() + 88, r.width() - 20, 24),
                   Qt.AlignmentFlag.AlignCenter, pct_txt)

        bar = QtCore.QRectF(r.x() + 14, r.y() + 120, r.width() - 28, 4.0)
        self._draw_dl_bar(p, bar, accent, a, self._dl_disp, shimmer=not paused)

        sp = float(d.get("speed_total") or 0.0)
        if paused:
            footer = "已暂停"
        elif sp > 0:
            footer = f"↓ {fmt_bytes(sp, True)}"
        elif waiting_transfer:
            footer = "文件传输"
        else:
            footer = "下载中" if self._dl_disp is None else ""
        if footer:
            p.setFont(ui_font(10.5, W.Medium, num=True))
            p.setPen(theme.text2(a))
            p.drawText(QtCore.QRectF(r.x() + 8, r.y() + 128, r.width() - 16, 18),
                       Qt.AlignmentFlag.AlignCenter, footer)
        self._paint_download_detail(p, r, a, H_SIDE_DL, 8)

    def _msg_text(self) -> str:
        d = self.msg or {}
        if d.get("text") or d.get("sender_name") or (
                d.get("kind") == "mail" and d.get("source") == "imap" and (d.get("subject") or d.get("account"))):
            body = event_body_text(d)
            if body:
                return body
        if d.get("source") == "flash":
            return "任务栏提醒不包含消息正文，点击可打开应用查看。"
        return "这条通知没有提供可显示的正文。"

    @staticmethod
    def _msg_app_name(d: dict) -> str:
        if d.get("kind") == "mail":
            return str(d.get("account_label") or d.get("name") or "邮件")
        return str(d.get("name") or "")

    def msg_detail_hint(self) -> str:
        d = self.msg or {}
        if d.get("kind") == "mail" and d.get("source") == "imap":
            return "点击打开邮箱"
        return ""

    def _msg_detail_rect(self, r: QtCore.QRectF) -> QtCore.QRectF:
        """悬停展开的正文块区域；横向 / 纵向吸附共用。"""
        if self.vertical:
            return QtCore.QRectF(r.x() + 11, r.y() + 172, r.width() - 22, r.height() - 184)
        return QtCore.QRectF(r.x() + 12, r.y() + H_MSG + 3, r.width() - 24,
                             max(36, r.height() - H_MSG - 13))

    def msg_detail_contains(self, local: QtCore.QPointF, body: QtCore.QRectF) -> bool:
        """鼠标是否点在已展开的详细消息正文区域（邮件点击后可打开邮箱）。"""
        if not (self.msg_hover and self.mode() == "msg"):
            return False
        return self._msg_detail_rect(body).adjusted(-2, -2, 2, 2).contains(local)

    def _paint_msg_detail(self, p, r, a):
        """横向卡片：标题行下方追加正文块。"""
        self._paint_detail_box(p, self._msg_detail_rect(r), a)

    def _paint_detail_box(self, p, box: QtCore.QRectF, a):
        """具体消息内容块；文本只在本地绘制，超长部分裁剪。"""
        p.setPen(Qt.PenStyle.NoPen)
        c = theme.card(1.25)
        c.setAlphaF(c.alphaF() * a)
        p.setBrush(c)
        p.drawRoundedRect(box, 12, 12)
        p.setFont(ui_font(10.5, W.Medium))
        p.setPen(theme.text3(0.9 * a))
        box_title = "邮件内容" if (self.msg or {}).get("kind") == "mail" else "消息内容"
        p.drawText(QtCore.QRectF(box.x() + 10, box.y() + 5, box.width() - 20, 16),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, box_title)
        hint = self.msg_detail_hint()
        if hint:
            acc = theme.on_color()
            acc.setAlphaF(acc.alphaF() * 0.9 * a)
            p.setFont(ui_font(10, W.Medium))
            p.setPen(acc)
            p.drawText(QtCore.QRectF(box.x() + 10, box.y() + 5, box.width() - 20, 16),
                       Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignRight, hint)
        text_rect = QtCore.QRectF(box.x() + 10, box.y() + 22, box.width() - 20, box.height() - 28)
        p.save()
        p.setClipRect(text_rect)
        p.setFont(ui_font(12))
        p.setPen(theme.text(0.88 * a))
        p.drawText(text_rect, int(Qt.TextFlag.TextWordWrap | Qt.AlignmentFlag.AlignLeft
                                  | Qt.AlignmentFlag.AlignTop), self._msg_text())
        p.restore()

    def _paint_msg(self, p, r, a):
        """新消息预览：标题行保持不动，悬停时向下展开正文内容块。"""
        if self.vertical:
            self._paint_msg_vertical(p, r, a)
            return
        d = self.msg or {}
        head = QtCore.QRectF(r.x(), r.y(), r.width(), H_MSG)
        cy = head.center().y()
        kind = d.get("kind") or "other"
        base = QtGui.QColor(KIND_COLORS.get(kind, KIND_COLORS["other"]))
        cr = QtCore.QRectF(head.x() + 9, cy - 13, 26, 26)
        col = QtGui.QColor(base)
        col.setAlphaF(a)
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(col)
        p.drawEllipse(cr)
        p.setFont(icon_font(13))
        p.setPen(QtGui.QColor(255, 255, 255, round(255 * a)))
        p.drawText(cr, Qt.AlignmentFlag.AlignCenter,
                   {"qq": G.CHAT, "wechat": G.MESSAGE, "mail": G.MAIL}.get(kind, G.BELL))
        right = head.right() - 14
        stamp = float(d.get("time") or time.time())
        clock = time.strftime("%H:%M", time.localtime(stamp))
        p.setFont(ui_font(11.5, W.Medium, num=True))
        tw = QtGui.QFontMetrics(p.font()).horizontalAdvance(clock)
        p.setPen(theme.text3(a))
        p.drawText(QtCore.QRectF(right - tw, head.y(), tw + 2, head.height()),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignRight, clock)
        right -= tw + 9
        total = sum(int(v or 0) for v in self.badges.values())
        if total > 0:
            txt = str(total) if total < 100 else "99+"
            p.setFont(ui_font(10.5, W.Bold, num=True))
            nw = max(18.0, QtGui.QFontMetrics(p.font()).horizontalAdvance(txt) + 11)
            pill = QtCore.QRectF(right - nw, cy - 8.5, nw, 17)
            pc = QtGui.QColor(base)
            pc.setAlphaF(a)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(pc)
            p.drawRoundedRect(pill, 8.5, 8.5)
            p.setPen(QtGui.QColor(255, 255, 255, round(245 * a)))
            p.drawText(pill, Qt.AlignmentFlag.AlignCenter, txt)
            right = pill.left() - 10
        x = cr.right() + 10
        w = max(20.0, right - x)
        sender = d.get("sender") or ("新邮件" if kind == "mail" else "新消息")
        app = self._msg_app_name(d)
        if app and (app in sender or sender in app):
            app = ""
        p.setFont(ui_font(13, W.DemiBold))
        fm = QtGui.QFontMetrics(p.font())
        p.setPen(theme.text(a))
        show = fm.elidedText(sender, Qt.TextElideMode.ElideRight, int(w))
        p.drawText(QtCore.QRectF(x, head.y(), w, head.height()),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, show)
        rest = w - fm.horizontalAdvance(show) - 8
        if app and rest > 34:
            p.setFont(ui_font(12))
            p.setPen(theme.text2(a))
            p.drawText(QtCore.QRectF(x + fm.horizontalAdvance(show) + 8, head.y(), rest, head.height()),
                       Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft,
                       QtGui.QFontMetrics(p.font()).elidedText(f"· {app}", Qt.TextElideMode.ElideRight, int(rest)))
        if self.msg_hover:
            self._paint_msg_detail(p, r, a)

    def _paint_msg_vertical(self, p, r, a):
        """左右吸附：窄高的纵向消息卡片，不再从屏幕侧边横着伸出。"""
        d = self.msg or {}
        kind = d.get("kind") or "other"
        base = QtGui.QColor(KIND_COLORS.get(kind, KIND_COLORS["other"]))
        col = QtGui.QColor(base)
        col.setAlphaF(a)
        cx = r.center().x()

        # 顶部居中来来源图标
        cr = QtCore.QRectF(cx - 16, r.y() + 14, 32, 32)
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(col)
        p.drawEllipse(cr)
        p.setFont(icon_font(15))
        p.setPen(QtGui.QColor(255, 255, 255, round(255 * a)))
        p.drawText(cr, Qt.AlignmentFlag.AlignCenter,
                   {"qq": G.CHAT, "wechat": G.MESSAGE, "mail": G.MAIL}.get(kind, G.BELL))

        # 应用名、时间
        app = self._msg_app_name(d) or "消息"
        p.setFont(ui_font(11, W.Medium))
        p.setPen(theme.text2(a))
        p.drawText(QtCore.QRectF(r.x() + 8, r.y() + 50, r.width() - 16, 15),
                   Qt.AlignmentFlag.AlignCenter, app)
        clock = time.strftime("%H:%M", time.localtime(float(d.get("time") or time.time())))
        p.setFont(ui_font(10, num=True))
        p.setPen(theme.text3(a))
        p.drawText(QtCore.QRectF(r.x() + 8, r.y() + 66, r.width() - 16, 13),
                   Qt.AlignmentFlag.AlignCenter, clock)

        # 细分隔线
        p.setPen(QtGui.QPen(theme.text3(0.28 * a), 1))
        p.drawLine(QtCore.QPointF(cx - 22, r.y() + 88), QtCore.QPointF(cx + 22, r.y() + 88))

        # 发送者：居中，最多两行
        sender = d.get("sender") or ("新邮件" if kind == "mail" else "新消息")
        p.setFont(ui_font(13.5, W.DemiBold))
        fm = QtGui.QFontMetrics(p.font())
        p.setPen(theme.text(a))
        inner_w = r.width() - 24
        lines = _wrap_lines(sender, fm, inner_w, 2)
        for i, line in enumerate(lines):
            p.drawText(QtCore.QRectF(r.x() + 12, r.y() + 98 + i * 19, inner_w, 19),
                       Qt.AlignmentFlag.AlignCenter, line)

        # 未读数：横向居中
        total = sum(int(v or 0) for v in self.badges.values())
        if total:
            txt = str(total) if total < 100 else "99+"
            p.setFont(ui_font(10.5, W.Bold, num=True))
            bw = max(22.0, QtGui.QFontMetrics(p.font()).horizontalAdvance(txt) + 13)
            pill = QtCore.QRectF(cx - bw / 2, r.y() + 142, bw, 19)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(col)
            p.drawRoundedRect(pill, 9.5, 9.5)
            p.setPen(QtGui.QColor(255, 255, 255, round(245 * a)))
            p.drawText(pill, Qt.AlignmentFlag.AlignCenter, txt)

        if self.msg_hover:
            self._paint_detail_box(p, self._msg_detail_rect(r), a)
        else:
            p.setFont(ui_font(10))
            p.setPen(theme.text3(a))
            p.drawText(QtCore.QRectF(r.x() + 8, r.bottom() - 30, r.width() - 16, 18),
                       Qt.AlignmentFlag.AlignCenter,
                       "悬停查看邮件" if kind == "mail" else "悬停查看正文")

    def _badges_w(self) -> float:
        return 12 + 12 * sum(1 for v in self.badges.values() if v)

    def _paint_no_media(self, p, r, a):
        cy = r.center().y()
        p.setFont(icon_font(14))
        p.setPen(theme.text(0.75 * a))
        p.drawText(QtCore.QRectF(r.x() + 16, r.y(), 22, r.height()), Qt.AlignmentFlag.AlignCenter, G.MUSIC)
        p.setFont(ui_font(13, W.Medium))
        p.setPen(theme.text2(a))
        p.drawText(QtCore.QRectF(r.x() + 46, r.y(), r.width() - 60, r.height()),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, "未在播放")
        _ = cy

    def _badges(self, p, right: float, cy: float, a: float) -> float:
        x = right
        for kind in ("mail", "wechat", "qq"):
            if self.badges.get(kind):
                c = QtGui.QColor(KIND_COLORS.get(kind, KIND_COLORS["other"]))
                c.setAlphaF(a)
                p.setPen(Qt.PenStyle.NoPen)
                p.setBrush(c)
                p.drawEllipse(QtCore.QPointF(x - 4, cy), 4, 4)
                x -= 13
        return x

    def _paint_idle(self, p, r, a):
        if self.vertical:
            self._paint_idle_vertical(p, r, a)
            return
        cy = r.center().y()
        now = time.localtime()
        p.setFont(ui_font(15, W.DemiBold, num=True))
        p.setPen(theme.text(a))
        txt = time.strftime("%H:%M", now)
        p.drawText(QtCore.QRectF(r.x() + 18, r.y(), 80, r.height()), Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, txt)
        x = r.right() - 16
        x = self._badges(p, x, cy, a) - 4
        if self.weather:
            glyph, temp = self.weather[0], self.weather[1]
            fam = self.weather[2] if len(self.weather) > 2 else None
            p.setFont(ui_font(13, W.Medium, num=True))
            p.setPen(theme.text2(a))
            fm = QtGui.QFontMetrics(p.font())
            tw = fm.horizontalAdvance(temp)
            p.drawText(QtCore.QRectF(x - tw, r.y(), tw + 2, r.height()), Qt.AlignmentFlag.AlignVCenter, temp)
            f = icon_font(13)
            if fam:
                f.setFamilies([fam, "Segoe Fluent Icons", "Segoe UI Symbol"])
            p.setFont(f)
            p.drawText(QtCore.QRectF(x - tw - 22, r.y(), 20, r.height()), Qt.AlignmentFlag.AlignCenter, glyph)

    def _paint_idle_vertical(self, p, r, a):
        """左右吸附：时间、天气、未读圆点自上而下竖排。"""
        cx = r.center().x()
        has_w = bool(self.weather)
        txt = time.strftime("%H:%M", time.localtime())
        p.setFont(ui_font(14, W.DemiBold, num=True))
        p.setPen(theme.text(a))
        ty = r.y() + 14 if has_w else r.center().y() - 13
        p.drawText(QtCore.QRectF(r.x() + 2, ty, r.width() - 4, 22),
                   Qt.AlignmentFlag.AlignCenter, txt)
        if has_w:
            glyph, temp = self.weather[0], self.weather[1]
            fam = self.weather[2] if len(self.weather) > 2 else None
            p.setPen(QtGui.QPen(theme.text3(0.3 * a), 1))
            p.drawLine(QtCore.QPointF(cx - 15, r.y() + 45), QtCore.QPointF(cx + 15, r.y() + 45))
            f = icon_font(17)
            if fam:
                f.setFamilies([fam, "Segoe Fluent Icons", "Segoe UI Symbol"])
            p.setFont(f)
            p.setPen(theme.text2(a))
            p.drawText(QtCore.QRectF(r.x() + 2, r.y() + 51, r.width() - 4, 24),
                       Qt.AlignmentFlag.AlignCenter, glyph)
            p.setFont(ui_font(13, W.Medium, num=True))
            p.setPen(theme.text2(a))
            p.drawText(QtCore.QRectF(r.x() + 2, r.y() + 77, r.width() - 4, 18),
                       Qt.AlignmentFlag.AlignCenter, temp)
        kinds = [k for k in ("mail", "wechat", "qq") if self.badges.get(k)]
        if kinds:
            x = cx - (len(kinds) - 1) * 9 / 2
            for k in kinds:
                c = QtGui.QColor(KIND_COLORS.get(k, KIND_COLORS["other"]))
                c.setAlphaF(a)
                p.setPen(Qt.PenStyle.NoPen)
                p.setBrush(c)
                p.drawEllipse(QtCore.QPointF(x, r.bottom() - 12), 3.4, 3.4)
                x += 9

    def _paint_media(self, p, r, a):
        if self.vertical:
            self._paint_media_vertical(p, r, a)
            return
        cy = r.center().y()
        x = r.x() + 6
        cr = QtCore.QRectF(x + 2, cy - 13, 26, 26)
        p.setOpacity(a)
        if self.cover is not None:
            p.drawPixmap(cr.toRect(), self.cover)
        else:
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.card(1.4))
            p.drawRoundedRect(cr, 7, 7)
            p.setFont(icon_font(13))
            p.setPen(theme.text(0.8))
            p.drawText(cr, Qt.AlignmentFlag.AlignCenter, G.MUSIC)
        p.setOpacity(1.0)
        # 最右侧：播放 / 暂停键（收起时也能直接点）；左边是音频律动条（跟随系统输出峰值）
        right = self._badges(p, r.right() - 14, cy, a) - 4 if any(self.badges.values()) else r.right() - 8
        pr = QtCore.QRectF(right - 28, cy - 14, 28, 28)
        self.play_rect = pr
        hov = self.play_hover
        if hov > 0.01:
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.hover() if hasattr(theme, "hover") else theme.card(1.2))
            p.setOpacity(a * hov)
            p.drawEllipse(pr.adjusted(1, 1, -1, -1))
            p.setOpacity(1.0)
        p.setFont(icon_font(14))
        p.setPen(theme.text(a))
        p.drawText(pr, Qt.AlignmentFlag.AlignCenter, G.PAUSE if self.media.get("playing") else G.PLAY)
        bars_w = 26
        bx = pr.left() - 6 - bars_w
        t = time.monotonic()
        pk = clamp(self._peak * 1.6, 0, 1)
        for i in range(4):
            target = 0.18 + pk * (0.55 + 0.45 * math.sin(t * (7.3 + i * 2.1) + i * 1.7) ** 2)
            self._bars[i] += (target - self._bars[i]) * 0.35
            h = 4 + 14 * self._bars[i]
            br = QtCore.QRectF(bx + i * 7, cy - h / 2, 3.6, h)
            c = theme.text(0.85 * a)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(c)
            p.drawRoundedRect(br, 1.8, 1.8)
        # 中间：当前歌词（有歌词时）或 标题 · 歌手，过长时滚动
        tx = cr.right() + 10
        tw = bx - 10 - tx
        title = self.media.get("title", "")
        artist = self.media.get("artist", "")
        text = f"{title}  ·  {artist}" if artist else title
        idx, line, _tr = self.lyric_now()
        if line:
            text = line
        if idx != self._lyr_idx:                      # 换行：旧行上移淡出，新行从下方淡入
            self._lyr_prev = self._lyr_cur if self._lyr_idx != -2 else ""
            self._lyr_idx, self._lyr_t = idx, t
        self._lyr_cur = text
        k = ease_out((t - self._lyr_t) / 0.32)
        p.setFont(ui_font(13, W.Medium))
        fm = QtGui.QFontMetrics(p.font())
        full = fm.horizontalAdvance(text)
        p.save()
        p.setClipRect(QtCore.QRectF(tx, r.y(), tw, r.height()))
        if k < 1 and self._lyr_prev:
            p.setPen(theme.text(a * (1 - k)))
            p.drawText(QtCore.QRectF(tx, r.y() - 9 * k, tw, r.height()),
                       Qt.AlignmentFlag.AlignVCenter | (Qt.AlignmentFlag.AlignHCenter if line else Qt.AlignmentFlag.AlignLeft),
                       fm.elidedText(self._lyr_prev, Qt.TextElideMode.ElideRight, int(tw)))
        p.translate(0, 9 * (1 - k) if self._lyr_prev else 0)
        p.setPen(theme.text(a * (k if self._lyr_prev else 1.0)))
        t = t - self._lyr_t                           # 滚动从这一行出现时开始计时
        if full <= tw:
            # 歌词居中显示；歌名 · 歌手靠左
            h_al = Qt.AlignmentFlag.AlignHCenter if line else Qt.AlignmentFlag.AlignLeft
            p.drawText(QtCore.QRectF(tx, r.y(), tw, r.height()), Qt.AlignmentFlag.AlignVCenter | h_al, text)
        else:
            gap = 40
            period = (full + gap) / 34.0      # 34 px/s
            ph = (t % (period + 2.0))
            off = 0 if ph < 2.0 else (ph - 2.0) * 34.0
            for k in (0, 1):
                p.drawText(QtCore.QRectF(tx - off + k * (full + gap), r.y(), full + 4, r.height()),
                           Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, text)
            # 两端渐隐
            for left in (True, False):
                g = QtGui.QLinearGradient(tx if left else tx + tw - 14, 0, tx + 14 if left else tx + tw, 0)
                g.setColorAt(0 if left else 1, QtGui.QColor(0, 0, 0, 255))
                g.setColorAt(1 if left else 0, QtGui.QColor(0, 0, 0, 0))
            # （渐隐需要独立图层，代价较高，这里省略，靠裁剪即可）
        p.restore()

    def _paint_media_vertical(self, p, r, a):
        """左右吸附：封面、播放键、律动条、歌词自上而下竖排。"""
        cx = r.center().x()
        cr = QtCore.QRectF(cx - 22, r.y() + 10, 44, 44)
        p.setOpacity(a)
        if self.cover is not None:
            p.save()
            path = QtGui.QPainterPath()
            path.addRoundedRect(cr, 10, 10)
            p.setClipPath(path)
            p.drawPixmap(cr.toRect(), self.cover)
            p.restore()
        else:
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.card(1.4))
            p.drawRoundedRect(cr, 10, 10)
            p.setFont(icon_font(17))
            p.setPen(theme.text(0.8))
            p.drawText(cr, Qt.AlignmentFlag.AlignCenter, G.MUSIC)
        p.setOpacity(1.0)
        pr = QtCore.QRectF(cx - 15, r.y() + 62, 30, 30)
        self.play_rect = pr
        if self.play_hover > 0.01:
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.card(1.2))
            p.setOpacity(a * self.play_hover)
            p.drawEllipse(pr.adjusted(1, 1, -1, -1))
            p.setOpacity(1.0)
        p.setFont(icon_font(14))
        p.setPen(theme.text(a))
        p.drawText(pr, Qt.AlignmentFlag.AlignCenter, G.PAUSE if self.media.get("playing") else G.PLAY)
        t = time.monotonic()
        pk = clamp(self._peak * 1.6, 0, 1)
        bx = cx - (4 * 7) / 2
        for i in range(4):
            target = 0.18 + pk * (0.55 + 0.45 * math.sin(t * (7.3 + i * 2.1) + i * 1.7) ** 2)
            self._bars[i] += (target - self._bars[i]) * 0.35
            h = 4 + 12 * self._bars[i]
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.text(0.85 * a))
            p.drawRoundedRect(QtCore.QRectF(bx + i * 7, r.y() + 104 - h / 2, 3.6, h), 1.8, 1.8)
        title = self.media.get("title", "")
        artist = self.media.get("artist", "")
        text = f"{title} · {artist}" if artist else title
        _idx, line, _tr = self.lyric_now()
        if line:
            text = line
        p.setFont(ui_font(10.5, W.Medium))
        lines = _wrap_lines(text, QtGui.QFontMetrics(p.font()), r.width() - 16, 3)
        y = r.y() + 120
        p.setPen(theme.text(0.92 * a))
        for ln in lines:
            p.drawText(QtCore.QRectF(r.x() + 8, y, r.width() - 16, 16), Qt.AlignmentFlag.AlignCenter, ln)
            y += 16

    def _paint_subtitle_vertical(self, p, r, a):
        """左右吸附：原文在上、译文在下，纵向堆叠。"""
        inner = r.width() - 22
        x = r.x() + 11
        fj, fz = ui_font(11), ui_font(14.5, W.DemiBold)
        fmj, fmz = QtGui.QFontMetrics(fj), QtGui.QFontMetrics(fz)
        jp = " ".join((self.sub_jp or "").split())
        zh = " ".join((self.sub_zh or "").split()) or "…"
        jl = _wrap_lines(jp, fmj, inner, 2)
        zl = _wrap_lines(zh, fmz, inner, 3)
        total = len(jl) * 17 + (8 if jl else 0) + len(zl) * 21
        y = r.center().y() - total / 2
        p.setFont(fj)
        p.setPen(theme.text(0.62 * a))
        for line in jl:
            p.drawText(QtCore.QRectF(x, y, inner, 17), Qt.AlignmentFlag.AlignCenter, line)
            y += 17
        if jl:
            y += 8
        p.setFont(fz)
        p.setPen(theme.text(a))
        for line in zl:
            p.drawText(QtCore.QRectF(x, y, inner, 21), Qt.AlignmentFlag.AlignCenter, line)
            y += 21
        if any(self.badges.values()):
            self._badges(p, r.right() - 10, r.y() + 12, a)

    def _paint_activity(self, p, r, a):
        if self.vertical:
            self._paint_activity_vertical(p, r, a)
            return
        act = self.activity or {}
        cy = r.center().y()
        t = act.get("type")
        enter = ease_out((time.monotonic() - act.get("start", 0)) / 0.35)
        color = act.get("color")
        # 左侧图标圆
        d = 26
        cr = QtCore.QRectF(r.x() + 9, cy - d / 2, d, d)
        if color is not None:
            c = QtGui.QColor(color)
            c.setAlphaF(a)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(c)
            p.drawEllipse(cr)
            p.setPen(QtGui.QColor(255, 255, 255, round(255 * a)))
        else:
            p.setPen(theme.text(a))
        img = act.get("icon")
        if isinstance(img, QtGui.QPixmap):
            p.setOpacity(a)
            p.drawPixmap(cr.toRect(), img)
            p.setOpacity(1)
        else:
            p.setFont(icon_font(13 if color is not None else 16))
            p.drawText(cr, Qt.AlignmentFlag.AlignCenter, act.get("glyph", G.BELL))
        x = cr.right() + 10
        if t in ("volume", "brightness"):
            v = clamp(act.get("value", 0.0), 0, 1)
            bw = r.right() - 52 - x
            track = QtCore.QRectF(x, cy - 3, bw, 6)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.track())
            p.drawRoundedRect(track, 3, 3)
            p.setBrush(theme.text(a))
            p.drawRoundedRect(QtCore.QRectF(x, cy - 3, max(6, bw * v * enter), 6), 3, 3)
            p.setFont(ui_font(12.5, W.DemiBold, num=True))
            p.setPen(theme.text(a))
            p.drawText(QtCore.QRectF(r.right() - 48, r.y(), 34, r.height()),
                       Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignRight,
                       "静音" if act.get("muted") else f"{round(v * 100)}")
            return
        title = act.get("title", "")
        sub = act.get("sub", "")
        p.setFont(ui_font(13, W.DemiBold))
        fm = QtGui.QFontMetrics(p.font())
        tw = fm.horizontalAdvance(title)
        avail = r.right() - 14 - x
        tc = act.get("title_color")
        p.setPen(QtGui.QColor(tc) if tc else theme.text(a))
        p.drawText(QtCore.QRectF(x, r.y(), min(tw + 2, avail), r.height()), Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft,
                   fm.elidedText(title, Qt.TextElideMode.ElideRight, int(avail)))
        if sub and tw + 10 < avail:
            p.setFont(ui_font(12))
            fm2 = QtGui.QFontMetrics(p.font())
            sc = act.get("sub_color")
            p.setPen(QtGui.QColor(sc) if sc else theme.text2(a))
            sw = avail - tw - 10
            p.drawText(QtCore.QRectF(x + tw + 10, r.y(), sw, r.height()), Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft,
                       fm2.elidedText(sub, Qt.TextElideMode.ElideRight, int(sw)))

    def _paint_activity_vertical(self, p, r, a):
        """左右吸附：图标在上，标题、副标题、音量条自上而下竖排。"""
        act = self.activity or {}
        cx = r.center().x()
        t = act.get("type")
        enter = ease_out((time.monotonic() - act.get("start", 0)) / 0.35)
        color = act.get("color")
        d = 30
        cr = QtCore.QRectF(cx - d / 2, r.y() + 12, d, d)
        if color is not None:
            c = QtGui.QColor(color)
            c.setAlphaF(a)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(c)
            p.drawEllipse(cr)
            p.setPen(QtGui.QColor(255, 255, 255, round(255 * a)))
        else:
            p.setPen(theme.text(a))
        img = act.get("icon")
        if isinstance(img, QtGui.QPixmap):
            p.setOpacity(a)
            p.drawPixmap(cr.toRect(), img)
            p.setOpacity(1)
        else:
            p.setFont(icon_font(13 if color is not None else 17))
            p.drawText(cr, Qt.AlignmentFlag.AlignCenter, act.get("glyph", G.BELL))
        inner = r.width() - 12
        if t in ("volume", "brightness"):
            v = clamp(act.get("value", 0.0), 0, 1)
            ty, th = r.y() + 70, 40
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.track())
            p.drawRoundedRect(QtCore.QRectF(cx - 3, ty, 6, th), 3, 3)
            p.setBrush(theme.text(a))
            fh = max(6, th * v * enter)
            p.drawRoundedRect(QtCore.QRectF(cx - 3, ty + th - fh, 6, fh), 3, 3)
            p.setFont(ui_font(11.5, W.DemiBold, num=True))
            p.setPen(theme.text(a))
            p.drawText(QtCore.QRectF(r.x() + 2, r.y() + 116, r.width() - 4, 18),
                       Qt.AlignmentFlag.AlignCenter,
                       "静音" if act.get("muted") else f"{round(v * 100)}")
            return
        title = act.get("title", "")
        sub = act.get("sub", "")
        tc = act.get("title_color")
        p.setFont(ui_font(12.5, W.DemiBold))
        tlines = _wrap_lines(title, QtGui.QFontMetrics(p.font()), inner, 2)
        p.setPen(QtGui.QColor(tc) if tc else theme.text(a))
        for i, line in enumerate(tlines):
            p.drawText(QtCore.QRectF(r.x() + 6, r.y() + 48 + i * 18, inner, 18),
                       Qt.AlignmentFlag.AlignCenter, line)
        if sub:
            p.setFont(ui_font(10.5))
            slines = _wrap_lines(sub, QtGui.QFontMetrics(p.font()), inner, 2)
            sc = act.get("sub_color")
            p.setPen(QtGui.QColor(sc) if sc else theme.text2(a))
            y = r.y() + 48 + len(tlines) * 18 + 4
            for line in slines:
                p.drawText(QtCore.QRectF(r.x() + 6, y, inner, 16), Qt.AlignmentFlag.AlignCenter, line)
                y += 16
