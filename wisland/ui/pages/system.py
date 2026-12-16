# -*- coding: utf-8 -*-
"""控制中心（音量 / 亮度 / WiFi / 蓝牙 / Clash Verge）、窗口切换、性能监控。"""
from __future__ import annotations

import math
import os
import subprocess
import time

from PySide6 import QtCore, QtGui, QtWidgets

from ...core.bg import run_bg
from ...core.config import cfg
from ..anim import clamp
from ..theme import G, W, icon_font, theme, ui_css, ui_font
from ..widgets import (Card, Hoverable, IconButton, Label, PillButton, ScrollArea, Segmented, Slider, Sparkline,
                       Themed, Tile, fmt_bytes, fmt_time, hbox, painter, vbox)
from .base import Page

Qt = QtCore.Qt
MODES = [("rule", "规则"), ("global", "全局"), ("direct", "直连")]


def short_node(name: str) -> str:
    """"JMS-1411881@c51s2.xxx:443" -> "c51s2"（@ 后面 5 个字符）。"""
    if "@" in name:
        return name.split("@", 1)[1][:5]
    return name


def _close_on_outside_click(m: QtWidgets.QMenu):
    """灵动岛不抢焦点，Qt 的"点外面关闭菜单"不会触发；这里轮询鼠标键，点到菜单外就关闭。"""
    import ctypes
    u32 = ctypes.WinDLL("user32")
    st = {"armed": False}
    t = QtCore.QTimer(m)
    t.setInterval(25)

    def down() -> bool:
        return any(u32.GetAsyncKeyState(k) & 0x8000 for k in (0x01, 0x02, 0x04))

    def tick():
        if not m.isVisible():
            t.stop()
            return
        if not st["armed"]:
            st["armed"] = not down()          # 先等打开菜单的那次按键松开
            return
        if down():
            pos = QtGui.QCursor.pos()
            menus = [w for w in QtWidgets.QApplication.topLevelWidgets()
                     if isinstance(w, QtWidgets.QMenu) and w.isVisible()]
            if not any(w.geometry().contains(pos) for w in menus):
                m.close()
                t.stop()
    t.timeout.connect(tick)
    m.aboutToShow.connect(lambda: (st.update(armed=False), t.start()))
    m.aboutToHide.connect(t.stop)


def styled_menu(parent=None) -> QtWidgets.QMenu:
    m = QtWidgets.QMenu(parent)
    _close_on_outside_click(m)
    m.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground)
    m.setWindowFlag(Qt.WindowType.FramelessWindowHint)
    m.setWindowFlag(Qt.WindowType.NoDropShadowWindowHint)
    bg, fg, sel = theme.menu_qss()
    m.setStyleSheet(
        f"QMenu{{background:{bg};border-radius:14px;padding:6px;color:{fg};font-family:{ui_css()};font-size:13px}}"
        f"QMenu::item{{padding:6px 22px 6px 14px;border-radius:9px}}"
        f"QMenu::item:selected{{background:{sel}}}"
        f"QMenu::item:disabled{{color:gray}}"
        "QMenu::separator{height:6px;background:transparent}"
        "QMenu::indicator{width:0}")
    return m


def _download_detail(t: dict) -> str:
    """下载任务第二行小字：大小 / 速度 / 剩余时间。"""
    state = t.get("state")
    recv = float(t.get("received") or 0)
    total = float(t.get("total") or 0)
    speed = float(t.get("speed") or 0)
    if state == "completed":
        return f"已完成 · {fmt_bytes(recv)} · 点击打开所在文件夹"
    if str(t.get("source") or "") == "transfer" and recv <= 0:
        return "准备传输…"
    parts = []
    if total > 0:
        parts.append(f"{fmt_bytes(recv)} / {fmt_bytes(total)}")
    else:
        parts.append(f"已下载 {fmt_bytes(recv)}")
    if state == "paused":
        parts.append("已暂停")
    elif speed > 0:
        parts.append(f"↓ {fmt_bytes(speed, True)}")
        if total > recv:
            eta = (total - recv) / speed
            if 0 < eta < 86400:
                parts.append(f"剩 {fmt_time(eta)}")
    elif recv <= 0:
        parts.append("正在连接…")
    return " · ".join(parts)


class DownloadList(QtWidgets.QWidget, Themed):
    """自绘下载任务列表：图标 + 文件名 + 进度条 + 大小/速度/剩余时间，点击打开所在文件夹。"""
    open_requested = QtCore.Signal(dict)
    ROW_H = 52
    SMOOTH_TAU = 0.085        # 进度条追赶目标的时间常数：越小越跟手，越小也越容易抖
    PREDICT_CAP_S = 1.2       # 两次样本之间最多按当前速度向前外推多久

    def __init__(self, parent=None):
        super().__init__(parent)
        self.tasks: list[dict] = []
        self.max_rows = 3
        self._hover = -1
        self._phase = 0.0
        self._motion: dict[str, dict] = {}     # task id -> 平滑进度状态
        self._last_tick = time.monotonic()
        self.setMouseTracking(True)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self._anim = QtCore.QTimer(self, interval=16, timeout=self._tick)
        self._anim.setTimerType(Qt.TimerType.PreciseTimer)
        self._hook_theme()

    @staticmethod
    def _tid(t: dict) -> str:
        return str(t.get("id") or f"{t.get('app', '')}:{t.get('name', '')}:{t.get('path', '')}")

    def set_tasks(self, tasks, max_rows: int = 3):
        self.tasks = list(tasks or [])
        self.max_rows = max(1, int(max_rows or 3))
        if self._hover >= min(len(self.tasks), self.max_rows):
            self._hover = -1
        rows = min(len(self.tasks), self.max_rows)
        extra = 18 if len(self.tasks) > self.max_rows else 0
        self.setFixedHeight(rows * self.ROW_H + extra)
        self._sync_motion(time.monotonic())
        self._sync_anim()
        self.update()

    def _sync_motion(self, now: float):
        """把新到的样本并入平滑器：保留当前显示值，只更新目标与速度，让进度条连续地追过去。"""
        alive: set[str] = set()
        for t in self.tasks:
            tid = self._tid(t)
            alive.add(tid)
            state = str(t.get("state") or "downloading")
            pct = 100.0 if state == "completed" else t.get("percent")
            if pct is None:
                self._motion.pop(tid, None)
                continue
            try:
                pct = clamp(float(pct), 0.0, 100.0)
            except (TypeError, ValueError):
                self._motion.pop(tid, None)
                continue
            speed = float(t.get("speed") or 0.0)
            total = float(t.get("total") or 0.0)
            rate = speed * 100.0 / total if (state == "downloading" and speed > 0 and total > 0) else 0.0
            m = self._motion.get(tid)
            if m is None:
                self._motion[tid] = {"disp": pct, "goal": pct, "rate": rate, "sample_t": now, "state": state}
                continue
            if (pct <= m["goal"] + 1e-6 and state == m["state"]
                    and now - m["sample_t"] < 0.7):
                continue                            # 其他来源触发的合并刷新，不是新样本：保留外推
            if pct + 2.0 < m["disp"] and state == "downloading":
                m["disp"] = pct                     # 进度重置/重新开始：不要从旧进度慢慢倒爬
            if pct <= m["goal"] + 1e-6:
                rate = 0.0                          # 新样本没有推进：视为停顿，停止速度外推
            m["goal"] = pct
            m["rate"] = rate
            m["sample_t"] = now
            m["state"] = state
        for tid in list(self._motion):
            if tid not in alive:
                self._motion.pop(tid, None)

    def _rows(self):
        return self.tasks[:self.max_rows]

    def _extra(self) -> int:
        return max(0, len(self.tasks) - self.max_rows)

    def _needs_anim(self) -> bool:
        for t in self._rows():
            state = t.get("state") or "downloading"
            if state == "downloading" and t.get("percent") is None:
                return True                          # 总大小未知：光带持续滑动
            m = self._motion.get(self._tid(t))
            if m is None:
                continue
            if m["state"] == "downloading" and m["rate"] > 0:
                return True
            if abs(m["goal"] - m["disp"]) > 0.01:
                return True
        return False

    def _sync_anim(self):
        need = self._needs_anim()
        if need and self.isVisible():
            if not self._anim.isActive():
                self._last_tick = time.monotonic()
                self._anim.start()
        elif not need:
            self._anim.stop()

    def showEvent(self, e):
        super().showEvent(e)
        self._sync_anim()

    def hideEvent(self, e):
        super().hideEvent(e)
        self._anim.stop()

    def _advance(self, dt: float, now: float | None = None):
        """推进每个任务的显示进度一小步（0..1 秒）；独立出来便于测试。"""
        now = time.monotonic() if now is None else float(now)
        dt = max(0.0, min(0.05, float(dt)))
        if dt <= 0.0:
            return
        k = 1.0 - math.exp(-dt / self.SMOOTH_TAU)
        for m in self._motion.values():
            eff = m["goal"]
            rate = m["rate"]
            if rate > 0 and m["state"] == "downloading":
                # 两次轮询之间用当前速度外推，进度条不会每秒跳一格
                lead = min(max(0.0, now - m["sample_t"]), self.PREDICT_CAP_S) * rate
                eff = min(99.6, eff + lead)
            diff = eff - m["disp"]
            if abs(diff) <= 0.004:
                if m["rate"] <= 0:
                    m["disp"] = m["goal"]
                continue
            m["disp"] += diff * k

    def _tick(self):
        now = time.monotonic()
        dt = max(0.0, min(0.05, now - self._last_tick))
        self._last_tick = now
        self._phase = (self._phase + dt * 1.2) % 1.6
        self._advance(dt, now)
        self.update()
        if not self._needs_anim():
            self._anim.stop()

    def mouseMoveEvent(self, e):
        y = e.position().y()
        idx = int(y // self.ROW_H) if 0 <= y < len(self._rows()) * self.ROW_H else -1
        if idx != self._hover:
            self._hover = idx
            self.update()
        path = (self._rows()[idx].get("path") or "") if idx >= 0 else ""
        self.setToolTip(path)

    def leaveEvent(self, e):
        self._hover = -1
        self.setToolTip("")
        self.update()

    def mouseReleaseEvent(self, e):
        if e.button() == Qt.MouseButton.LeftButton:
            y = e.position().y()
            idx = int(y // self.ROW_H) if 0 <= y < len(self._rows()) * self.ROW_H else -1
            if 0 <= idx < len(self._rows()):
                self.open_requested.emit(dict(self._rows()[idx]))
                return
        super().mouseReleaseEvent(e)

    def paintEvent(self, e):
        p = painter(self)
        y = 0.0
        rows = self._rows()
        for idx, t in enumerate(rows):
            r = QtCore.QRectF(0, y, self.width(), self.ROW_H - 4)
            if idx == self._hover:
                p.setPen(Qt.PenStyle.NoPen)
                p.setBrush(theme.hover())
                p.drawRoundedRect(r, 10, 10)

            state = t.get("state", "downloading")
            completed = state == "completed"
            paused = state == "paused"
            accent = theme.down() if completed else theme.accent
            motion = self._motion.get(self._tid(t))
            disp = motion["disp"] if motion is not None else t.get("percent")

            # 左侧图标
            ir = QtCore.QRectF(r.x() + 4, r.y() + 9, 26, 26)
            p.setPen(Qt.PenStyle.NoPen)
            bg = QtGui.QColor(accent)
            bg.setAlpha(40 if not completed else 52)
            p.setBrush(bg)
            p.drawEllipse(ir)
            p.setFont(icon_font(13))
            p.setPen(accent)
            glyph = G.CHECK if completed else G.PAUSE if paused else G.DOWN
            p.drawText(ir, QtCore.Qt.AlignmentFlag.AlignCenter, glyph)

            # 文件名（中间省略，保留扩展名）
            tx = ir.right() + 10
            right_w = min(190.0, max(110.0, self.width() * 0.3))
            name_w = max(60.0, r.right() - tx - right_w - 2)
            p.setFont(ui_font(12.5, W.DemiBold))
            p.setPen(theme.text())
            fm = QtGui.QFontMetrics(p.font())
            name = fm.elidedText(str(t.get("name") or "下载任务"), Qt.TextElideMode.ElideMiddle, int(name_w))
            p.drawText(QtCore.QRectF(tx, r.y() + 2, name_w, 21),
                       QtCore.Qt.AlignmentFlag.AlignVCenter | QtCore.Qt.AlignmentFlag.AlignLeft, name)

            # 右上：来源 + 百分比 / 状态
            p.setFont(ui_font(11.5, W.Medium, num=True))
            p.setPen(accent if completed else theme.text2())
            app = str(t.get("app") or "下载")
            if completed:
                right_txt = f"{app} · 已完成"
            elif paused:
                right_txt = f"{app} · 已暂停"
            elif disp is not None:
                right_txt = f"{app} · {clamp(float(disp), 0.0, 100.0):.0f}%"
            else:
                right_txt = f"{app} · 下载中"
            rfm = QtGui.QFontMetrics(p.font())
            right_txt = rfm.elidedText(right_txt, Qt.TextElideMode.ElideRight, int(right_w))
            p.drawText(QtCore.QRectF(r.right() - right_w - 4, r.y() + 2, right_w, 21),
                       QtCore.Qt.AlignmentFlag.AlignVCenter | QtCore.Qt.AlignmentFlag.AlignRight, right_txt)

            # 进度条
            bar = QtCore.QRectF(tx, r.y() + 27, max(20.0, r.right() - tx - 4), 4)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(theme.track())
            p.drawRoundedRect(bar, 2, 2)
            pct = disp if disp is not None else (100.0 if completed else t.get("percent"))
            if pct is not None:
                fw = bar.width() * clamp(float(pct) / 100.0, 0.0, 1.0)
                if fw > 0.5:
                    p.setBrush(accent if completed else theme.accent)
                    p.drawRoundedRect(QtCore.QRectF(bar.x(), bar.y(), max(4.0, fw), bar.height()), 2, 2)
            else:
                # 总大小未知（网盘 / 迅雷临时文件）：一小段柔和光带滑动，表示任务还活着
                seg = max(30.0, bar.width() * 0.22)
                x = bar.x() - seg + (self._phase / 1.6) * (bar.width() + seg)
                p.save()
                p.setClipRect(bar)
                c = QtGui.QColor(theme.accent)
                c.setAlpha(185)
                p.setBrush(c)
                p.drawRoundedRect(QtCore.QRectF(x, bar.y(), seg, bar.height()), 2, 2)
                p.restore()

            # 第三行：大小 / 速度 / 剩余时间
            p.setFont(ui_font(10.5, W.Normal, num=True))
            p.setPen(theme.text3() if paused else theme.text2())
            detail_t = t
            total = float(t.get("total") or 0)
            if motion is not None and state == "downloading" and total > 0 and disp is not None:
                detail_t = dict(t)
                detail_t["received"] = int(total * clamp(float(disp) / 100.0, 0.0, 1.0))
            detail = _download_detail(detail_t)
            dfm = QtGui.QFontMetrics(p.font())
            detail = dfm.elidedText(detail, Qt.TextElideMode.ElideRight, int(r.right() - tx - 4))
            p.drawText(QtCore.QRectF(tx, r.y() + 34, r.right() - tx - 4, 15),
                       QtCore.Qt.AlignmentFlag.AlignVCenter | QtCore.Qt.AlignmentFlag.AlignLeft, detail)
            y += self.ROW_H

        extra = self._extra()
        if extra:
            p.setFont(ui_font(10.5))
            p.setPen(theme.text3())
            p.drawText(QtCore.QRectF(0, y, self.width(), 18),
                       QtCore.Qt.AlignmentFlag.AlignCenter, f"还有 {extra} 个任务…")


class ControlsPage(Page):
    key, glyph, title, height = "ctl", G.SLIDERS, "控制", 252

    def __init__(self, ctx):
        super().__init__(ctx)
        self.vol = Slider(G.VOLUME)
        self.bri = Slider(G.SUN)
        self.vol.moved.connect(self._set_vol)
        self.vol.icon_clicked.connect(lambda: ctx.audio.toggle_mute())
        self.bri.moved.connect(lambda v: ctx.brightness.set(None, round(v * 100)))
        self.wifi = Tile(G.WIFI, "WLAN")
        self.bt = Tile(G.BT, "蓝牙")
        self.proxy = Tile(G.GLOBE, "系统代理")
        self.tun = Tile(G.BOLT, "TUN 模式")
        self._radio = {}
        self._clash = {}
        self.wifi.clicked.connect(lambda: self._toggle("wifi"))
        self.bt.clicked.connect(lambda: self._toggle("bt"))
        self.proxy.clicked.connect(lambda: ctx.clash.set_sysproxy(not self._clash.get("sysproxy")))
        self.tun.clicked.connect(lambda: ctx.clash.set_tun(not self._clash.get("tun")))
        grid = QtWidgets.QGridLayout()
        grid.setSpacing(8)
        for i, t in enumerate((self.wifi, self.bt, self.proxy, self.tun)):
            grid.addWidget(t, i // 2, i % 2)

        # Clash 卡片
        self.card = Card(radius=18)
        self.mode = Segmented([n for _, n in MODES])
        self.mode.setFixedWidth(168)
        self.mode.changed.connect(lambda i: ctx.clash.set_mode(MODES[i][0]))
        self.node = PillButton("节点", G.GLOBE, height=28)
        self.node.clicked.connect(self._node_menu)
        self.node.setMaximumWidth(190)
        self.speed = Label("", 11.5, level=2, num=True)
        self.clash_state = Label("Clash Verge", 13, W.DemiBold)
        openv = IconButton(G.OPEN, 28, 12, "打开代理客户端")
        openv.clicked.connect(lambda: ctx.clash.open_app())
        self.card.setLayout(vbox(hbox(self.clash_state, None, self.speed, openv, spacing=6),
                                 hbox(self.mode, None, self.node, spacing=8), spacing=6, margins=(14, 10, 10, 10)))
        # 下载器卡片（qBittorrent / Aria2）
        self.dl_card = Card(radius=18)
        self.dl_name = Label("下载", 13, W.DemiBold)
        self.dl_speed = Label("", 11.5, level=2, num=True)
        self.dl_pause = IconButton(G.PAUSE, 26, 12, "暂停全部任务")
        self.dl_pause.clicked.connect(self._dl_toggle)
        self.dl_open = IconButton(G.OPEN, 26, 12, "打开下载器")
        self.dl_open.clicked.connect(lambda: ctx.torrent.open_ui())
        self.dl_card.setLayout(vbox(hbox(self.dl_name, None, self.dl_speed, self.dl_pause, self.dl_open, spacing=6),
                                    spacing=4, margins=(14, 9, 10, 9)))
        self._dl = {}
        self._torrent = {}
        self._dlp = {}
        # 下载进度卡片（浏览器 / 网盘 / 下载器）
        self.dlp_card = Card(radius=18)
        self.dlp_title = Label("下载进度", 13, W.DemiBold)
        self.dlp_sum = Label("", 11.5, level=2, num=True)
        self.dlp_open = IconButton(G.OPEN, 26, 12, "打开下载文件夹")
        self.dlp_open.clicked.connect(self._open_downloads_folder)
        self.dlp_list = DownloadList()
        self.dlp_list.open_requested.connect(self._open_download)
        self.dlp_card.setLayout(vbox(hbox(self.dlp_title, None, self.dlp_sum, self.dlp_open, spacing=6),
                                     self.dlp_list, spacing=2, margins=(14, 9, 10, 9)))
        self.dlp_card.hide()
        left = vbox(self.vol, self.bri, self.card, self.dl_card, None, spacing=8)
        for w in (self.card, self.proxy, self.tun, self.dl_card):
            w.hide()
        gw = QtWidgets.QWidget()
        gw.setLayout(grid)
        gw.setFixedWidth(270)
        top = hbox((left, 1), vbox(None, gw, None, spacing=8), spacing=10)
        self.setLayout(vbox(top, self.dlp_card, spacing=8))

    def _dl_toggle(self):
        if not self._dl.get("ok"):
            return
        paused = bool(self._dl.get("paused"))
        self.ctx.torrent.toggle_pause(not paused)
        self.dl_speed.setText("已暂停" if not paused else "继续中…")

    def set_torrent(self, d: dict):
        self._dl = d or {}
        ok = bool(self._dl.get("ok"))
        self._torrent = self._dl if ok else {}
        self.dl_card.setVisible(ok)
        if ok:
            self.dl_name.setText(self._dl.get("app") or "下载")
            down = self._dl.get("down", 0)
            up = self._dl.get("up", 0)
            n = self._dl.get("active", 0)
            self.dl_speed.setText(f"{n} 个任务 · ↓ {fmt_bytes(down, True)}  ↑ {fmt_bytes(up, True)}" if (down or up or n)
                                  else "空闲")
            self.dl_pause.set_glyph(G.PLAY if self._dl.get("paused") else G.PAUSE)
        self._sync_downloads()

    def set_downloads(self, d: dict):
        """浏览器 / 网盘下载进度：没任务时卡片静默隐藏。"""
        self._dlp = d or {}
        self._sync_downloads()

    def _sync_downloads(self):
        service_tasks = list(self._dlp.get("tasks") or [])
        torrent_tasks = list(self._torrent.get("tasks") or [])
        tasks: list[dict] = [t for t in service_tasks if t.get("state") != "completed"]
        tasks.extend(torrent_tasks)
        tasks.extend(t for t in service_tasks if t.get("state") == "completed")
        active_n = sum(1 for t in tasks if t.get("state") in ("downloading", "paused"))
        down = sum(float(t.get("speed") or 0) for t in tasks if t.get("state") == "downloading")
        visible = bool(tasks)
        self.dlp_card.setVisible(visible)
        if visible:
            if active_n:
                self.dlp_sum.setText(f"{active_n} 个任务" + (f" · ↓ {fmt_bytes(down, True)}" if down > 0 else ""))
            else:
                self.dlp_sum.setText("刚刚完成")
            max_rows = max(1, int(cfg.get("downloads.max_rows", 3) or 3))
            self.dlp_list.set_tasks(tasks, max_rows=max_rows)
            card_h = 46 + self.dlp_list.height()
        else:
            self.dlp_list.set_tasks([], max_rows=1)
            card_h = 0
        self.set_height(252 + ((8 + card_h) if visible else 0))

    def _open_download(self, task: dict):
        path = str(task.get("path") or "")
        folder = str(task.get("folder") or (os.path.dirname(path) if path else ""))
        try:
            if path and os.path.exists(path):
                subprocess.Popen(["explorer", "/select,", os.path.normpath(path)])
            elif folder and os.path.isdir(folder):
                os.startfile(folder)  # noqa: S606
        except Exception:  # noqa: BLE001
            pass

    def _open_downloads_folder(self):
        tasks = self.dlp_list.tasks
        folder = ""
        for t in tasks:
            f = str(t.get("folder") or "")
            if f and os.path.isdir(f):
                folder = f
                break
        if not folder:
            folder = str(os.path.join(os.path.expanduser("~"), "Downloads"))
        try:
            if os.path.isdir(folder):
                os.startfile(folder)  # noqa: S606
        except Exception:  # noqa: BLE001
            pass

    def _toggle(self, kind: str):
        """可用就切换开关；检测不到（台式机没蓝牙 / 驱动不支持）时打开对应的系统设置页。"""
        import os
        if not self._radio.get(f"{kind}_available", False):
            os.startfile("ms-settings:" + ("bluetooth" if kind == "bt" else "network-wifi"))  # noqa: S606
            if self.island:
                self.island.collapse()
            return
        if kind == "bt":
            self.ctx.radio.set_bluetooth(not self._radio.get("bt_on"))
        else:
            self.ctx.radio.set_wifi(not self._radio.get("wifi_on"))

    def _set_vol(self, v: float):
        a = self.ctx.audio
        a.set_volume(v)
        if v > 0.001 and a.muted():
            a.set_muted(False)          # 调大音量时顺便取消静音（否则看起来"没反应"）

    # --- 数据 ---
    def set_volume(self, v: float, muted: bool):
        self.vol.glyph = G.MUTE if muted else (G.VOLUME_LOW if v < 0.34 else G.VOLUME)
        self.vol.label = "静音" if muted else ""
        self.vol.set_value(v)

    def set_brightness(self, mons: list):
        if not mons:
            self.bri.label = "不支持"
            self.bri.update()
            return
        vals = [m.get("brightness") for m in mons if m.get("brightness") is not None]
        if vals:
            self.bri.label = ""
            self.bri.set_value(sum(vals) / len(vals) / 100)

    def set_radio(self, d: dict):
        self._radio = d
        self.wifi.set_state(bool(d.get("wifi_on")),
                            (d.get("wifi_ssid") or ("已开启" if d.get("wifi_on") else "已关闭"))
                            + (f" · {d['wifi_signal']}%" if d.get("wifi_signal") and d.get("wifi_ssid") else ""),
                            d.get("wifi_available", True))
        bt_ok = d.get("bt_available", True)
        self.bt.set_state(bool(d.get("bt_on")),
                          ("已开启" if d.get("bt_on") else "已关闭") if bt_ok else "未检测到 · 点击打开设置", bt_ok)

    def set_clash(self, d: dict):
        self._clash = d
        ok = d.get("ok")
        caps = d.get("caps") or {}
        name = d.get("client") or "代理"
        # 只有检测到代理客户端在运行时才显示代理相关的卡片和磁贴（没装的用户看不到无用的面板）
        for w in (self.card, self.proxy):
            w.setVisible(bool(ok))
        self.tun.setVisible(bool(ok) and bool(caps.get("tun", True)))
        srv = d.get("srv") or ""
        self.proxy.set_state(bool(d.get("sysproxy")), srv if d.get("sysproxy") and srv else
                             ("已开启" if d.get("sysproxy") else "已关闭"))
        self.tun.set_state(bool(d.get("tun")), "已开启" if d.get("tun") else "已关闭", bool(ok))
        if ok:
            self.clash_state.setText(name)
            self.mode.setVisible(bool(caps.get("mode", True)))
            self.node.setVisible(bool(caps.get("node", True)))
            if caps.get("mode", True):
                self.speed.setText(f"↑ {fmt_bytes(d.get('up', 0), True)}   ↓ {fmt_bytes(d.get('down', 0), True)}")
            else:
                # 没有控制 API 的客户端（v2rayN 等）：只保留系统代理开关
                self.speed.setText("仅系统代理")
            keys = [k for k, _ in MODES]
            if d.get("mode") in keys:
                self.mode.set_index(keys.index(d["mode"]))
            delay = d.get("delay")
            node = short_node(d.get("node") or "—")
            self.node.set_text(f"{node}" + (f"  {delay}ms" if delay else ""))
        else:
            self.clash_state.setText(f"{name} 未运行" if d.get("client") else "代理未运行")
            self.speed.setText(d.get("error") or "")
            self.node.set_text("—")

    def _node_menu(self):
        d = self._clash
        nodes = d.get("nodes") or []
        if not nodes:
            return
        m = styled_menu(self)
        group = d.get("group")
        for n in nodes[:60]:
            a = m.addAction(("✓  " if n == d.get("node") else "    ") + short_node(n) + ("" if "@" not in n else f"    {n.split('@')[0]}"))
            a.triggered.connect(lambda _=False, n=n: self.ctx.clash.select(group, n))
        m.addSeparator()
        t = m.addAction("    测试当前节点延迟")
        t.triggered.connect(lambda: self.ctx.clash.test_delay(d.get("node"), lambda ms: self.node.set_text(
            f"{short_node(d.get('node') or '')}  {ms}ms" if ms else f"{short_node(d.get('node') or '')}  超时")))
        if self.island:
            self.island.locks.add("menu")
            m.aboutToHide.connect(lambda: self.island.locks.discard("menu"))
        m.popup(QtGui.QCursor.pos())

    def on_show(self):
        super().on_show()
        self.ctx.brightness.refresh()
        self.ctx.radio.refresh()


# ======================================================================== 窗口切换
class WinCard(Hoverable):
    closed = QtCore.Signal()

    def __init__(self, info: dict, parent=None):
        super().__init__(parent)
        self.info = info
        img = info.get("icon")
        self.pm = QtGui.QPixmap.fromImage(img) if isinstance(img, QtGui.QImage) and not img.isNull() else None
        self.setFixedHeight(54)
        self.setToolTip(f"{info.get('title')}\n{info.get('exe')}")

    def mouseReleaseEvent(self, e):
        if e.button() == Qt.MouseButton.MiddleButton or (
                e.button() == Qt.MouseButton.LeftButton and self._close_rect().contains(e.position())):
            self.closed.emit()
            return
        super().mouseReleaseEvent(e)

    def _close_rect(self):
        return QtCore.QRectF(self.width() - 26, 6, 20, 20)

    def paintEvent(self, e):
        p = painter(self)
        r = QtCore.QRectF(self.rect()).adjusted(1, 1, -1, -1)
        s = self.press_scale()
        p.translate(r.center())
        p.scale(s, s)
        p.translate(-r.center())
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(theme.card(1.0 + 0.7 * self._hover.x) if not self.info.get("active") else theme.active_pill())
        p.drawRoundedRect(r, 14, 14)
        ir = QtCore.QRectF(r.x() + 10, r.center().y() - 14, 28, 28)
        if self.pm is not None:
            p.drawPixmap(ir.toRect(), self.pm)
        else:
            p.setFont(icon_font(18))
            p.setPen(theme.text(0.8))
            p.drawText(ir, Qt.AlignmentFlag.AlignCenter, G.APPS)
        tx = ir.right() + 9
        tw = r.right() - tx - (26 if self._hover.x > 0.3 else 8)
        p.setFont(ui_font(12.5, W.Medium))
        p.setPen(theme.text())
        fm = QtGui.QFontMetrics(p.font())
        p.drawText(QtCore.QRectF(tx, r.y() + 8, tw, 20), Qt.AlignmentFlag.AlignVCenter,
                   fm.elidedText(self.info.get("title", ""), Qt.TextElideMode.ElideRight, int(tw)))
        p.setFont(ui_font(10.5))
        p.setPen(theme.text3())
        p.drawText(QtCore.QRectF(tx, r.y() + 27, tw, 18), Qt.AlignmentFlag.AlignVCenter,
                   (self.info.get("exe") or "").removesuffix(".exe"))
        if self._hover.x > 0.05:
            cr = self._close_rect()
            c = theme.text(0.55 * self._hover.x)
            p.setFont(icon_font(10))
            p.setPen(c)
            p.drawText(cr, Qt.AlignmentFlag.AlignCenter, G.CLOSE)


class TasksPage(Page):
    key, glyph, title, height = "tasks", G.WINDOWS, "窗口", 300

    def __init__(self, ctx):
        super().__init__(ctx)
        self.sc = ScrollArea()
        self.grid = QtWidgets.QGridLayout(self.sc.inner)
        self.grid.setContentsMargins(0, 0, 4, 0)
        self.grid.setSpacing(8)
        self.count = Label("", 12, level=3)
        self.setLayout(vbox(hbox(Label("点击切换 · 中键或 × 关闭", 12, level=2), None, self.count), (self.sc, 1), spacing=8))
        self.timer = QtCore.QTimer(self, interval=2000, timeout=self.refresh)
        self._sig = None

    def refresh(self):
        wins = self.ctx.windows.list_windows()
        sig = tuple((w["hwnd"], w["title"], w.get("active")) for w in wins)
        if sig == self._sig:
            return
        self._sig = sig
        while self.grid.count():
            it = self.grid.takeAt(0)
            if it.widget():
                it.widget().deleteLater()
        cols = 3
        for i, w in enumerate(wins):
            c = WinCard(w)
            c.clicked.connect(lambda h=w["hwnd"]: self._activate(h))
            c.closed.connect(lambda h=w["hwnd"]: self._close(h))
            self.grid.addWidget(c, i // cols, i % cols)
        for k in range(cols):
            self.grid.setColumnStretch(k, 1)
        self.grid.setRowStretch(len(wins) // cols + 1, 1)
        self.count.setText(f"{len(wins)} 个窗口")
        rows = (len(wins) + cols - 1) // cols
        self.set_height(int(clamp(30 + rows * 62, 120, 330)))

    def _activate(self, hwnd):
        if self.island:
            self.island.collapse()
        QtCore.QTimer.singleShot(60, lambda: self.ctx.windows.activate(hwnd))

    def _close(self, hwnd):
        self.ctx.windows.close(hwnd)
        QtCore.QTimer.singleShot(400, self.refresh)

    def on_show(self):
        super().on_show()
        self._sig = None
        self.refresh()
        self.timer.start()

    def on_hide(self):
        super().on_hide()
        self.timer.stop()


# ======================================================================== 性能
class Meter(Card):
    def __init__(self, title: str, color: str, parent=None):
        super().__init__(parent, 18)
        self.t = Label(title, 12, W.DemiBold, level=2)
        self.v = Label("--", 22, W.DemiBold, num=True)
        self.v.setFixedHeight(30)
        self.sub = Label("", 10.5, level=3)
        self.spark = Sparkline(color=QtGui.QColor(color), fixed_max=100)
        self.spark.setFixedHeight(40)
        self.setLayout(vbox(hbox(self.t, None, self.sub), self.v, self.spark, spacing=0, margins=(12, 8, 12, 8)))


class PerfPage(Page):
    key, glyph, title, height = "perf", G.PULSE, "性能", 296

    def __init__(self, ctx):
        super().__init__(ctx)
        self.cpu = Meter("CPU", "#4f8cff")
        self.gpu = Meter("GPU", "#bf5af2")
        self.mem = Meter("内存", "#30d158")
        self.net = Card(radius=18)
        self.net_up = Label("", 12, W.Medium, num=True)
        self.net_dn = Label("", 12, W.Medium, num=True)
        self.disk = Label("", 11, level=3, num=True)
        self.sp_up = Sparkline(color=QtGui.QColor("#ff9f0a"))
        self.sp_dn = Sparkline(color=QtGui.QColor("#64d2ff"))
        for s in (self.sp_up, self.sp_dn):
            s.setFixedHeight(28)
        self.net.setLayout(vbox(hbox(Label("网络", 12, W.DemiBold, level=2), None, self.disk),
                                hbox(self.net_up, (self.sp_up, 1), spacing=6),
                                hbox(self.net_dn, (self.sp_dn, 1), spacing=6), spacing=2, margins=(12, 8, 12, 8)))
        self.top = Label("", 11.5, level=2, wrap=True)
        self.top.setFixedHeight(84)
        topcard = Card(radius=18)
        topcard.setLayout(vbox(Label("占用最高", 12, W.DemiBold, level=2), self.top, spacing=2, margins=(12, 8, 12, 8)))
        self.setLayout(vbox(hbox(self.cpu, self.gpu, self.mem, spacing=8),
                            hbox((self.net, 3), (topcard, 2), spacing=8), spacing=8))
        self.ttimer = QtCore.QTimer(self, interval=3000, timeout=self._top)
        for l in (self.net_up, self.net_dn):
            l.setFixedWidth(84)

    def set_data(self, d: dict):
        if not self.active:
            return
        h = d.get("history") or {}
        self.cpu.v.setText(f"{d.get('cpu', 0):.0f}%")
        self.cpu.spark.set_values(h.get("cpu") or [])
        cores = d.get("cpu_per_core") or []
        self.cpu.sub.setText(f"{len(cores)} 线程" if cores else "")
        g = d.get("gpu")
        self.gpu.v.setText("--" if g is None else f"{g:.0f}%")
        self.gpu.spark.set_values([x for x in (h.get("gpu") or []) if x is not None])
        gm = d.get("gpu_mem")
        self.gpu.sub.setText(f"显存 {fmt_bytes(gm)}" if gm else "")
        self.mem.v.setText(f"{d.get('mem_pct', 0):.0f}%")
        self.mem.spark.set_values(h.get("mem") or [])
        self.mem.sub.setText(f"{fmt_bytes(d.get('mem_used', 0))} / {fmt_bytes(d.get('mem_total', 0))}")
        self.net_up.setText(f"↑ {fmt_bytes(d.get('net_up', 0), True)}")
        self.net_dn.setText(f"↓ {fmt_bytes(d.get('net_down', 0), True)}")
        self.sp_up.set_values(h.get("net_up") or [])
        self.sp_dn.set_values(h.get("net_down") or [])
        self.disk.setText(f"磁盘 读 {fmt_bytes(d.get('disk_r', 0), True)} · 写 {fmt_bytes(d.get('disk_w', 0), True)}")

    def _top(self):
        def done(rows):
            if rows:
                self.top.setText("\n".join(f"{r['name'].removesuffix('.exe')[:18]:<18}  {r['cpu']:.1f}%  {fmt_bytes(r['mem'])}"
                                           for r in rows[:4]))
        run_bg(self.ctx.perf.top_processes, 4, on_done=done)

    def on_show(self):
        super().on_show()
        st = getattr(self.ctx.perf, "state", None)
        if st:
            self.set_data(st)
        self._top()
        self.ttimer.start()

    def on_hide(self):
        super().on_hide()
        self.ttimer.stop()
