# -*- coding: utf-8 -*-
"""wisland 入口：创建服务、页面、灵动岛，把信号连成"活动"提示。"""
from __future__ import annotations

import os
import sys
import time
import traceback
import winreg
from types import SimpleNamespace

from PySide6 import QtCore, QtGui, QtWidgets

from .core import bg
from .core.config import CONFIG_PATH, DATA_DIR, ROOT, cfg, expand

RUN_KEY = r"Software\Microsoft\Windows\CurrentVersion\Run"

_TOPMOST_API = None


def _topmost_api():
    global _TOPMOST_API
    if _TOPMOST_API is not None:
        return _TOPMOST_API
    import ctypes
    from ctypes import wintypes
    u = ctypes.windll.user32
    d = ctypes.windll.dwmapi
    u.GetTopWindow.argtypes = [wintypes.HWND]
    u.GetTopWindow.restype = wintypes.HWND
    u.GetWindow.argtypes = [wintypes.HWND, wintypes.UINT]
    u.GetWindow.restype = wintypes.HWND
    u.IsWindowVisible.argtypes = [wintypes.HWND]
    u.IsWindowVisible.restype = wintypes.BOOL
    u.GetWindowLongW.argtypes = [wintypes.HWND, ctypes.c_int]
    u.GetWindowLongW.restype = ctypes.c_long
    u.SetWindowPos.argtypes = [wintypes.HWND, ctypes.c_void_p, ctypes.c_int,
                               ctypes.c_int, ctypes.c_int, ctypes.c_int, wintypes.UINT]
    u.SetWindowPos.restype = wintypes.BOOL
    d.DwmGetWindowAttribute.argtypes = [wintypes.HWND, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]
    d.DwmGetWindowAttribute.restype = ctypes.c_long
    _TOPMOST_API = (ctypes, wintypes, u, d)
    return _TOPMOST_API


def keep_island_topmost(island):
    """Windows 有时会把置顶窗口挤到普通窗口后面（全屏应用/切桌面后），丢了顶置就重新声明。"""
    if sys.platform != "win32":
        return
    try:
        if not island.isVisible():
            return
        ctypes, wintypes, u, d = _topmost_api()
        hwnd = int(island.winId())
        h = u.GetTopWindow(None)
        demoted = False
        steps = 0
        while h and steps < 400:
            if int(h) == hwnd:
                break
            if u.IsWindowVisible(h):
                cloaked = wintypes.DWORD(0)
                d.DwmGetWindowAttribute(h, 14, ctypes.byref(cloaked), ctypes.sizeof(cloaked))
                if not cloaked.value and not (u.GetWindowLongW(h, -20) & 0x00000008):
                    demoted = True
                    break
            h = u.GetWindow(h, 2)
            steps += 1
        if demoted:
            u.SetWindowPos(hwnd, ctypes.c_void_p(-1), 0, 0, 0, 0,
                           0x0001 | 0x0002 | 0x0010 | 0x0200)
    except Exception:  # noqa: BLE001
        pass


class Actions(QtCore.QObject):
    """跨页面的动作（热键 / 快捷按钮共用）。"""

    def __init__(self, ctx):
        super().__init__()
        self.ctx = ctx
        self._trans_req = -1
        self._trans_show_page = False

    def translate_clipboard(self, show_page: bool = False):
        text = QtGui.QGuiApplication.clipboard().text().strip()
        if not text:
            self.ctx.island.activity({"glyph": _G().TRANSLATE, "title": "剪贴板里没有文字"}, 2.0)
            return
        self.translate_text(text, show_page)

    def translate_text(self, text: str, show_page: bool = False):
        from .ui.theme import G
        text = text.strip()[:4000]
        if not text:
            return
        rid = self.ctx.translate.translate(text)
        self._trans_req = rid
        self._trans_show_page = show_page
        self.ctx.pages["trans"].start(text, rid)
        isl = self.ctx.island
        if show_page:
            isl.expand("trans")
        elif not isl.expanded:
            isl.activity({"glyph": G.TRANSLATE, "title": "翻译中…", "sub": text[:30]}, 20)

    def on_translated(self, rid: int, out: str):
        from .ui.theme import G
        isl = self.ctx.island
        if rid != self._trans_req or isl.expanded:
            return
        first = " ".join(out.split())
        isl.activity({"glyph": G.TRANSLATE, "title": first[:60], "sub": ""}, min(12.0, 3.5 + len(first) * 0.12))

    def on_trans_failed(self, rid: int, err: str):
        from .ui.theme import G
        if rid == self._trans_req and not self.ctx.island.expanded:
            self.ctx.island.activity({"glyph": G.TRANSLATE, "title": "翻译失败", "sub": err}, 4)


def _G():
    from .ui.theme import G
    return G


def _registered_autostart() -> str:
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN_KEY) as k:
            return winreg.QueryValueEx(k, "wisland")[0]
    except OSError:
        return ""


def autostart_enabled() -> bool:
    return _registered_autostart().casefold() == _autostart_cmd().casefold()


def _autostart_cmd() -> str:
    pyw = ROOT / "runtime" / "pythonw.exe"
    if pyw.is_file():
        return f'"{pyw}" -B "{ROOT / "run.pyw"}"'
    wscript = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32", "wscript.exe")
    return f'"{wscript}" "{ROOT / "wisland.vbs"}"'


def fix_autostart():
    """旧版本直接用 .venv/Scripts/pythonw.exe 自启：在 uv 创建的环境里会弹出终端窗口，
    关掉窗口灵动岛也会退出。检测到旧的命令就改成通过 wisland.vbs 启动。"""
    cur = _registered_autostart().casefold()
    old_python = str(ROOT / ".venv" / "Scripts" / "pythonw.exe").casefold()
    if old_python in cur and str(ROOT / "run.pyw").casefold() in cur:
        try:
            set_autostart(True)
        except OSError:
            pass


def set_autostart(on: bool):
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN_KEY, 0, winreg.KEY_SET_VALUE) as k:
        if on:
            winreg.SetValueEx(k, "wisland", 0, winreg.REG_SZ, _autostart_cmd())
        elif autostart_enabled():
            try:
                winreg.DeleteValue(k, "wisland")
            except OSError:
                pass


def _bring_existing_to_front() -> bool:
    """第二个实例启动时，把已经在跑的那个岛叫到前台，而不是默默退出
    （从桌面快捷方式双击时，默默退出看起来就像"闪退"）。"""
    import ctypes
    from ctypes import wintypes

    u = ctypes.WinDLL("user32")
    found: list[int] = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def cb(hwnd, _lp):
        if not u.IsWindowVisible(hwnd):
            return True
        title = ctypes.create_unicode_buffer(64)
        u.GetWindowTextW(hwnd, title, 64)
        if title.value.strip().lower() == "wisland":
            found.append(hwnd)
            return False
        return True

    try:
        u.EnumWindows(cb, 0)
        for hwnd in found:
            u.ShowWindow(hwnd, 9)                 # SW_RESTORE
            u.SetForegroundWindow(hwnd)
        return bool(found)
    except Exception:  # noqa: BLE001
        return False


def main():
    QtCore.QCoreApplication.setAttribute(QtCore.Qt.ApplicationAttribute.AA_DontCreateNativeWidgetSiblings)
    app = QtWidgets.QApplication(sys.argv)
    app.setQuitOnLastWindowClosed(False)
    app.setApplicationName("wisland")
    from .ui.theme import load_fonts, ui_font
    load_fonts()                       # 用户指定的桌面字体（原神汉字 + Whimscape），失败则用默认链
    app.setFont(ui_font(13))           # 提示框 / 右键菜单等全局默认也走同一套字体
    bg.init()

    lock = QtCore.QLockFile(str(DATA_DIR / "wisland.lock"))
    lock.setStaleLockTime(0)
    # 100ms 在杀软扫描 / 机械盘上会偶发抢不到锁，进程直接 return 0，看起来就是"双击后闪一下没了"
    if not lock.tryLock(2000):
        info = lock.getLockInfo()
        pid = int(info[0]) if info else 0
        running = False
        if pid > 0:
            import ctypes
            h = ctypes.windll.kernel32.OpenProcess(0x1000, False, pid)
            if h:
                code = ctypes.c_ulong()
                ctypes.windll.kernel32.GetExitCodeProcess(h, ctypes.byref(code))
                ctypes.windll.kernel32.CloseHandle(h)
                running = code.value == 259        # STILL_ACTIVE
        if not running:
            # 上次被强杀 / 崩溃留下的锁，清掉再来
            lock.removeStaleLockFile()
            if lock.tryLock(1500):
                print("清理了残留的实例锁，继续启动", flush=True)
            else:
                print("wisland 锁仍被占用，把已有实例带到前台", flush=True)
                _bring_existing_to_front()
                return 0
        else:
            print("wisland 已在运行，把已有实例带到前台", flush=True)
            _bring_existing_to_front()
            return 0
    fix_autostart()

    from .services.audio import AudioService, BrightnessService
    from .services.clash import ClashService
    from .services.clipboard import ClipboardService
    from .services.downloads import DownloadMonitor
    from .services.transfers import LocalTransferMonitor
    from .services.torrent import TorrentLink
    from .services.mailcheck import MailCheckService
    from .services.media import MediaService
    from .services.notify import NotifyService, event_body_text
    from .services.wechat import WeChatMessageService
    from .services.stash import StashService
    from .services.system import RadioService, WindowService
    from .services.lyrics import LyricsService
    from .services.translate import TranslateService
    from .services.weather import WeatherService, weather_glyph
    from .ui.island import Island
    from .ui.pages.home import HomePage, MessagesPage
    from .ui.pages.info import WeatherPage
    from .ui.pages.system import ControlsPage, styled_menu
    from .ui.pages.stash import StashDropFilter, StashPage
    from .ui.pages.tools import ClipboardPage, TranslatePage
    from .ui.theme import KIND_COLORS, THEME_NAMES, G, theme
    from .ui.widgets import glyph_pixmap

    theme.set_mode(cfg.get("island.theme", "auto"))
    ctx = SimpleNamespace()
    ctx.media = MediaService()
    ctx.audio = AudioService()
    ctx.brightness = BrightnessService()
    ctx.radio = RadioService()
    ctx.windows = WindowService()
    ctx.notify = NotifyService()
    ctx.wechat_msgs = WeChatMessageService(enabled=cfg.get("notify.wechat_detail", True))
    ctx.notify.wechat = ctx.wechat_msgs
    ctx.wechat_msgs.message.connect(ctx.notify.on_wechat_message)
    ctx.stash = StashService()
    ctx.weather = WeatherService()
    ctx.clash = ClashService()
    ctx.torrent = TorrentLink()
    ctx.downloads = DownloadMonitor()
    ctx.transfers = LocalTransferMonitor()
    ctx.translate = TranslateService()
    ctx.lyrics = LyricsService()
    ctx.clipboard = ClipboardService()
    ctx.mailcheck = MailCheckService()
    ctx.notify.mailcheck = ctx.mailcheck
    from .live.service import LiveService
    ctx.live = LiveService()
    from .learn.service import LearnService
    ctx.learn = LearnService()
    ctx.actions = Actions(ctx)
    ctx.notify.opener = lambda path: ctx.windows.open_or_focus(path)
    ctx.windows.notice.connect(lambda t: ctx.island and ctx.island.activity({"glyph": _G().MESSAGE, "title": t}, 5.0))
    ctx.island = None

    pages = [HomePage(ctx), MessagesPage(ctx), WeatherPage(ctx), ControlsPage(ctx),
             ClipboardPage(ctx), StashPage(ctx), TranslatePage(ctx)]
    ctx.pages = {p.key: p for p in pages}
    P = ctx.pages

    def peak():
        try:
            return ctx.audio.peak()
        except Exception:  # noqa: BLE001
            return 0.0

    island = Island(pages, peak_fn=peak)
    ctx.island = island
    compact = island.compact
    from .ui.mail_dialog import MailAccountsDialog
    ctx.mail_dialog = MailAccountsDialog(ctx)

    # 外部文件 / 文本拖到收起胶囊或展开后的任意子控件，都统一进入暂存页。
    island.setAcceptDrops(True)
    stash_drops = StashDropFilter(island, ctx.stash)
    app.installEventFilter(stash_drops)

    def on_stashed(kind: str, count: int):
        """收起态放下后以小箱子展示暂存内容；展开态直接切到暂存页。"""
        P["stash"].set_kind(kind)
        if island.expanded:
            island.show_page("stash")
            P["stash"].sc.verticalScrollBar().setValue(0)
        elif hasattr(island, "show_stash_box"):
            island.show_stash_box(ctx.stash.items())
        else:
            island.expand("stash")

    def sync_stash_box():
        if getattr(island, "_stash_box_open", False) or compact.stash_box:
            island.sync_stash_box(ctx.stash.items())

    def on_compact_stash_drop(path: str, pos, accepted: bool):
        if accepted and path:
            try:
                ctx.transfers.track_drop(path, pos)
            except Exception:  # noqa: BLE001
                pass

    stash_drops.accepted.connect(on_stashed)
    stash_drops.failed.connect(lambda m: QtWidgets.QToolTip.showText(QtGui.QCursor.pos(), m, island))
    ctx.stash.changed.connect(sync_stash_box)
    island.compact_stash_dragged_out.connect(on_compact_stash_drop)
    ctx.stash_drops = stash_drops

    # ---------------- 媒体 ----------------
    media_st = {"key": None, "lyr": None, "prev_view": None, "playing": False}
    back_timer = QtCore.QTimer(app, singleShot=True, interval=8000)

    def update_lyrics(m):
        k = ctx.lyrics.key(m) if m.get("title") else None
        if k != media_st["lyr"]:
            media_st["lyr"] = k
            compact.set_lyrics(None)
        if k:
            lyr = ctx.lyrics.get(m)
            if lyr is not None and compact.lyrics is not lyr:
                compact.set_lyrics(lyr)

    def on_lyrics_ready(k):
        if k == media_st["lyr"]:
            update_lyrics(compact.media)
            island._kick()
    ctx.lyrics.ready.connect(on_lyrics_ready)

    def back_to_view():
        # 暂停一段时间后回到原来的收起视图（时间天气 / 音乐）
        if not compact.playing() and media_st["prev_view"] and compact.view == "music":
            compact.set_view(media_st["prev_view"])
            island._kick()
        media_st["prev_view"] = None
    back_timer.timeout.connect(back_to_view)

    def on_media(m):
        compact.set_media(m)
        P["home"].media.set_media(m)
        update_lyrics(m)
        playing = bool(m.get("playing") and m.get("title"))
        key = (m.get("app_id"), m.get("title"), m.get("artist"))
        if cfg.get("media.auto_show", True):
            if playing and (not media_st["playing"] or key != media_st["key"]):
                back_timer.stop()
                if compact.view == "clock":
                    media_st["prev_view"] = compact.view
                    compact.set_view("music")
            elif not playing and media_st["playing"] and media_st["prev_view"]:
                back_timer.start()
        media_st["playing"], media_st["key"] = playing, key
        island._kick()
    ctx.media.changed.connect(on_media)

    def on_cover(img):
        compact.set_cover(img)
        P["home"].media.set_cover(img)
        island._kick()
    ctx.media.cover_changed.connect(on_cover)

    # ---------------- 音量（外部改动也弹出提示，像手机一样） ----------------
    vol_state = {"init": True, "last": None}

    def on_volume(v, muted):
        P["ctl"].set_volume(v, muted)
        P["home"].set_muted(muted)
        key = (round(v, 3), muted)
        if vol_state["init"]:
            vol_state["init"] = False
        elif key != vol_state["last"] and not island.expanded:
            act = {"type": "volume", "glyph": G.MUTE if muted else G.VOLUME, "value": v, "muted": muted}
            if compact.activity and compact.activity.get("type") == "volume":
                compact.update_activity(**act, until=time.monotonic() + 1.8)
            else:
                island.activity(act, 1.8)
            island._kick()
        vol_state["last"] = key
    ctx.audio.volume_changed.connect(on_volume)
    compact.set_view(cfg.get("island.compact_view", "clock"))

    def on_wheel(d):
        # 消息预览 / 下载进度预览不是普通轮播页，滚轮不会把它们切走。
        if compact.view == "msg" or compact.download:
            return
        v = compact.cycle_view(d)
        cfg.set("island.compact_view", v)
        island._kick()
    island.wheel_compact.connect(on_wheel)
    ctx.brightness.changed.connect(P["ctl"].set_brightness)
    ctx.radio.changed.connect(P["ctl"].set_radio)

    # ---------------- Clash ----------------
    clash_state = {"mode": None}

    def on_clash(d):
        P["ctl"].set_clash(d)
        m = d.get("mode")
        if d.get("ok") and clash_state["mode"] and m != clash_state["mode"] and not island.expanded:
            names = {"rule": "规则模式", "global": "全局模式", "direct": "直连模式"}
            island.activity({"glyph": G.GLOBE, "title": d.get("client") or "代理",
                             "sub": names.get(m, m)}, 2.2)
        if d.get("ok"):
            clash_state["mode"] = m
    ctx.clash.updated.connect(on_clash)

    # 收起态下载进度预览：合并浏览器/网盘监视、qBittorrent/Aria2 任务与暂存拖出的本地复制
    dl_state = {"service": {}, "torrent": {}, "transfer": {}}
    dl_vis = {"shown": False}

    def merged_downloads() -> dict:
        base = dict(dl_state["service"] or {})
        tasks = list(base.get("tasks") or []) + list(dl_state["transfer"].get("tasks") or [])
        out = dict(base)
        out["ok"] = bool(tasks) or bool(base.get("ok"))
        out["tasks"] = tasks
        out["count"] = len(tasks)
        return out

    def sync_compact_download():
        tasks = []
        for key in ("service", "torrent", "transfer"):
            for t in (dl_state[key].get("tasks") or []):
                if str(t.get("state") or "downloading") != "completed":
                    tasks.append(t)
        compact.set_download(tasks)
        if island.expanded:
            # 展开态根本不画收起组件：下载轮询只更新数据，别唤醒整窗玻璃重绘
            dl_vis["shown"] = False
            return
        shown = compact.mode() == "download"
        if shown or dl_vis["shown"]:
            # 极简细边模式下，有下载任务时临时恢复胶囊以显示进度预览
            if shown:
                island.show_strip_briefly(2.2)
            else:
                island.trim_strip()
            island._kick()
        dl_vis["shown"] = shown

    def push_download_views():
        P["ctl"].set_downloads(merged_downloads())
        sync_compact_download()

    def on_downloads(d):
        dl_state["service"] = d or {}
        push_download_views()

    def on_torrent(d):
        dl_state["torrent"] = d or {}
        P["ctl"].set_torrent(d)
        sync_compact_download()

    def on_transfer(d):
        dl_state["transfer"] = d or {}
        push_download_views()

    def on_transfer_finished(t):
        if not island.expanded:
            island.activity({"glyph": G.DOWN, "title": "传输完成",
                             "sub": t.get("name") or ""}, 3.0)

    ctx.torrent.updated.connect(on_torrent)
    ctx.downloads.updated.connect(on_downloads)
    ctx.transfers.updated.connect(on_transfer)
    ctx.transfers.finished.connect(on_transfer_finished)

    def on_download_finished(t):
        if not island.expanded:
            island.activity({"glyph": G.DOWN, "title": "下载完成",
                             "sub": t.get("name") or ""}, 4.0)
    ctx.downloads.finished.connect(on_download_finished)


    # ---------------- 新消息预览（收起态） ----------------
    msg_view = {"prev": None, "timer": QtCore.QTimer(app, singleShot=True)}

    def end_msg_preview(force: bool = False):
        """预览结束：回到之前的收起视图；悬停看正文时暂停倒计时。"""
        if compact.msg_hover and not force:
            return
        if force:
            island._set_msg_hover(False)
        msg_view["timer"].stop()
        if compact.view == "msg":
            prev = msg_view["prev"] or cfg.get("island.compact_view", "clock")
            if prev not in compact.views:
                prev = "clock"
            compact.set_view(prev)
            island._kick()
        msg_view["prev"] = None
        island.trim_strip()

    def on_msg_hover(on: bool):
        msg_view["timer"].stop()
        if not on and compact.view == "msg":
            secs = float(cfg.get("island.msg_preview_s", 8) or 0)
            if secs > 0:
                msg_view["timer"].start(int(min(3.0, secs) * 1000))

    def show_msg_preview(n) -> bool:
        """新消息到达：收起态切到消息预览，停留 island.msg_preview_s 秒后回到原视图。
        返回 False 表示这次没显示预览（展开中 / 可穿透 / 关掉了预览），调用方可以改用提示条。"""
        if not cfg.get("island.msg_preview", True) or island.expanded or island.passthrough():
            return False
        if compact.view != "msg":
            msg_view["prev"] = compact.view
        secs = float(cfg.get("island.msg_preview_s", 8) or 0)
        # 细边模式下先把胶囊放出来，否则预览只有 4 像素宽，根本看不见
        island.show_strip_briefly((min(secs, 20.0) if secs > 0 else 15.0) + 0.6)
        island.set_msg_vertical(True)      # 左右吸附时用窄高的竖排卡片
        msg = dict(n)
        msg.setdefault("time", time.time())
        compact.set_msg(msg)
        compact.set_view("msg")
        island._kick()
        msg_view["timer"].stop()
        if secs > 0:
            msg_view["timer"].start(int(secs * 1000))
        return True

    msg_view["timer"].timeout.connect(end_msg_preview)
    island.msg_hover_changed.connect(on_msg_hover)

    # 点击悬停展开的邮件详细消息：打开已配置的邮件客户端，或按账户域名打开网页邮箱
    def open_mail_detail(ev):
        msg_view["timer"].stop()
        end_msg_preview(force=True)
        path = cfg.get("notify.open.mail")
        if path:
            ctx.notify.open("mail")
            return
        account = ev.get("account") or ev.get("sender_email") or ""
        url = ctx.mailcheck.webmail_for(account) if hasattr(ctx.mailcheck, "webmail_for") \
            else ctx.mailcheck.webmail_url(account)
        if url:
            QtGui.QDesktopServices.openUrl(QtGui.QUrl(url))
            ctx.notify.clear("mail")
        else:
            island.activity({"glyph": G.MAIL, "title": "邮件",
                             "sub": "未识别网页邮箱，请在邮箱客户端查看"}, 3.5)

    island.msg_detail_clicked.connect(open_mail_detail)

    # ---------------- 消息提醒 ----------------
    def on_notified(n):
        kind = n.get("kind", "other")
        glyph = {"mail": G.MAIL, "qq": G.CHAT, "wechat": G.MESSAGE}.get(kind, G.BELL)
        sub = event_body_text(n) or ("新邮件" if kind == "mail" else (n.get("sender") or "新消息"))
        if not show_msg_preview(n):
            island.activity({"glyph": glyph, "color": KIND_COLORS.get(kind, KIND_COLORS["other"]),
                             "title": n.get("name", kind), "sub": sub}, 4.0)
        if P["msg"].active:
            P["msg"].refresh()

    def on_counts(c):
        compact.badges = dict(c)
        total = sum(int(v or 0) for v in c.values())
        island.set_unread(total)
        island.nav.set_badge("msg", total)
        if P["msg"].active:
            P["msg"].refresh()
        if total <= 0:
            end_msg_preview(force=True)       # 全部已读：即使正悬停也立即收回预览
        island._kick()
    ctx.notify.notified.connect(on_notified)
    ctx.notify.counts_changed.connect(on_counts)
    island.flash.connect(ctx.notify.on_flash)
    ctx.mailcheck.new_mail.connect(ctx.notify.on_mail_message)
    ctx.mailcheck.accounts_changed.connect(lambda: P["msg"].refresh() if P["msg"].active else None)

    # ---------------- 天气 ----------------
    def on_weather(d):
        P["weather"].set_data(d)
        if d.get("ok") or d.get("temp") is not None:
            g, fam = weather_glyph(d.get("icon"))
            compact.weather = (g, f"{round(d.get('temp', 0))}°", fam)
        island._kick()
    ctx.weather.updated.connect(on_weather)

    # ---------------- 翻译 ----------------
    ctx.translate.finished.connect(ctx.actions.on_translated)
    ctx.translate.failed.connect(ctx.actions.on_trans_failed)

    # ---------------- 实时字幕：收起态显示最新一句 ----------------
    # 收起态两行显示：上面日语、下面中文；有人说话时优先显示，安静几秒后回到原视图（不打断音乐）
    sub_st = {"sid": None}

    def on_partial(jp):
        if jp:
            compact.set_sub(jp=jp)
            island._kick()

    def on_segment(sid, jp):
        if sid != sub_st["sid"]:
            sub_st["sid"] = sid
        compact.set_sub(jp=jp)
        island._kick()

    def on_zh(sid, zh):
        if zh:
            compact.set_sub(zh=zh)
            island._kick()

    def on_running(on):
        compact.set_sub_running(on)
        island._kick()
    ctx.live.partial.connect(on_partial)
    ctx.live.segment.connect(on_segment)
    ctx.live.live_zh.connect(on_zh)
    ctx.live.final_zh.connect(on_zh)
    ctx.live.running_changed.connect(on_running)
    island.play_pause_requested.connect(lambda: ctx.media.play_pause())
    ctx.learn.notice.connect(lambda t: island.activity({"glyph": _G().CHECK, "title": t}, 2.6))
    ctx.live.error.connect(lambda m: island.activity({"glyph": G.LIVE, "title": "实时字幕", "sub": m}, 4))

    # ---------------- 热键 ----------------
    def on_hotkey(name):
        if name == "toggle":
            island.toggle()
        elif name == "translate":
            ctx.actions.translate_clipboard()
        elif name == "clipboard":
            island.toggle("clip")
    island.hotkey.connect(on_hotkey)

    # ---------------- 菜单 / 托盘 ----------------
    def apply_pages():
        island.refresh_pages()

    def set_page_enabled(key, enabled):
        hidden = list(cfg.get("island.hidden_pages") or [])
        if enabled:
            hidden = [k for k in hidden if k != key]
        elif key not in hidden:
            hidden.append(key)
        cfg.set("island.hidden_pages", hidden)
        island.refresh_pages()

    def reload_cfg():
        cfg.load()
        apply_pages()
        theme.set_mode(cfg.get("island.theme", "auto"))
        island.register_hotkeys()
        P["home"].build_launcher()
        ctx.weather.refresh()
        island.activity({"glyph": G.CHECK, "title": "配置已重新加载"}, 1.8)

    def build_menu(menu: QtWidgets.QMenu):
        pm = menu.addMenu("显示页面")
        for page in pages:
            if page.key != "home":
                action = pm.addAction(page.title)
                action.setCheckable(True)
                action.setChecked(page.key in island.nav.keys())
                action.triggered.connect(lambda checked, k=page.key: set_page_enabled(k, checked))
        menu.addAction("编辑配置 config.json").triggered.connect(lambda: os.startfile(str(CONFIG_PATH)))  # noqa: S606
        menu.addAction("重新加载配置").triggered.connect(reload_cfg)
        tm = menu.addMenu("主题")
        for mode, label in THEME_NAMES:
            a = tm.addAction(("✓  " if cfg.get("island.theme") == mode else "    ") + label)
            a.triggered.connect(lambda _=False, m=mode: (cfg.set("island.theme", m), theme.set_mode(m)))
        em = menu.addMenu("展开方式")
        for mode, label in (("hover", "悬停展开"), ("always", "常驻展开"), ("never", "长关")):
            a = em.addAction(("✓  " if island.expand_mode() == mode else "    ") + label)
            a.triggered.connect(lambda _=False, m=mode: island.set_expand_mode(m))
        menu.addAction("居中吸附（贴到这条边的正中）").triggered.connect(lambda: island.center_on_edge())
        menu.addAction("回原点").triggered.connect(lambda: island.go_home())
        menu.addAction("把当前位置设为原点").triggered.connect(lambda: island.set_home_here())
        a = menu.addAction("收起时显示极简细边")
        a.setCheckable(True)
        a.setChecked(island.edge_strip)
        a.triggered.connect(island.set_edge_strip)
        a = menu.addAction(("✓  " if island.passthrough() else "    ") + "可穿透")
        a.triggered.connect(lambda: island.set_passthrough(not island.passthrough()))
        a = menu.addAction(("✓  " if island.capture_visible() else "    ") + "参与截图")
        a.triggered.connect(lambda: island.set_capture_visible(not island.capture_visible()))
        a = menu.addAction(("✓  " if autostart_enabled() else "    ") + "开机自启")
        a.triggered.connect(lambda: set_autostart(not autostart_enabled()))
        menu.addAction("打开数据目录").triggered.connect(lambda: os.startfile(str(DATA_DIR)))  # noqa: S606
        menu.addSeparator()
        menu.addAction("退出 wisland").triggered.connect(app.quit)

    def show_menu(pos):
        m = styled_menu(island)
        build_menu(m)
        island.locks.add("menu")
        m.aboutToHide.connect(lambda: island.locks.discard("menu"))
        m.popup(pos)
    island.menu_requested.connect(show_menu)
    # 导航：「主页」标签放在播放器封面正上方
    def nav_anchor():
        m = P["home"].media
        if m.width() < 10:
            return None
        g = m.mapToGlobal(QtCore.QPoint(m.width() // 2, 0))
        return island.nav.mapFromGlobal(g).x()
    island.nav.anchor_fn = nav_anchor

    # 主页的「保持展开」「可穿透」按钮
    home = P["home"]
    MODE_UI = {"hover": (G.EYE, "悬停展开"), "always": (G.PIN, "常驻展开"), "never": (G.EYE_OFF, "长关")}
    NEXT = {"hover": "always", "always": "never", "never": "hover"}
    # 按钮只在 常驻展开 ↔ 悬停展开 之间切换；长关用双击灵动岛切换
    home.a_pin.clicked.connect(lambda: island.set_expand_mode("hover" if island.expand_mode() == "always" else "always"))
    home.a_pt.clicked.connect(lambda: island.set_passthrough(not island.passthrough()))

    def on_mode(mode):
        # 按钮只表示 常驻展开 / 悬停展开；长关不在按钮上显示
        if mode == "never":
            mode = "hover"
        g, label = MODE_UI.get(mode, MODE_UI["hover"])
        home.a_pin.set_on(mode == "always", g, label)

    def on_pt(on):
        home.a_pt.set_on(on, None, "可穿透")
        if on:
            compact.set_view("clock")         # 穿透时使用静态时间视图，不再运行表情动画
            island._kick()
    island.mode_changed.connect(on_mode)
    island.passthrough_changed.connect(on_pt)
    on_mode(island.expand_mode())
    home.a_pt.set_on(island.passthrough(), None, "可穿透")
    if island.passthrough():
        compact.set_view("clock")
    island.nav.add_right_button(G.GEAR, "设置", lambda: show_menu(QtGui.QCursor.pos()))

    tray = QtWidgets.QSystemTrayIcon(QtGui.QIcon(glyph_pixmap(G.APPS, 32, QtGui.QColor("#4f8cff"))), app)
    tray.setToolTip("wisland 灵动岛")
    tmenu = QtWidgets.QMenu()
    def foreground_island():
        island.set_fullscreen_hidden(False)
        island.showNormal()
        island.expand()
        island.raise_()
        island.request_focus()

    def build_apps_menu(menu):
        import psutil
        menu.clear()
        windows = ctx.windows.list_windows()
        for window in windows:
            action = menu.addAction(window["title"].replace("&", "&&"))
            action.triggered.connect(lambda _, h=window["hwnd"]: ctx.windows.activate(h))
        visible = {w["exe"].lower() for w in windows}
        running = {(p.info["name"] or "").lower() for p in psutil.process_iter(["name"])}
        for exe in cfg.get("apps.restore_hotkey") or {}:
            if exe.lower() in running - visible:
                action = menu.addAction(exe)
                action.triggered.connect(lambda _, e=exe: ctx.windows.restore_running(e))
        if not menu.actions():
            menu.addAction("没有可唤醒的窗口").setEnabled(False)

    def build_tray_menu():
        tmenu.clear()
        tmenu.addAction("唤醒灵动岛").triggered.connect(foreground_island)
        tmenu.addAction("展开 / 收起").triggered.connect(lambda: island.toggle())
        apps_menu = tmenu.addMenu("唤醒应用窗口")
        apps_menu.aboutToShow.connect(lambda: build_apps_menu(apps_menu))
        build_menu(tmenu)

    tmenu.aboutToShow.connect(build_tray_menu)
    tray.setContextMenu(tmenu)
    tray.activated.connect(lambda r: island.toggle() if r == QtWidgets.QSystemTrayIcon.ActivationReason.Trigger else None)
    tray.show()

    # ---------------- 收起态 ----------------
    # 小形象模块已移除；时间天气与音乐仅由用户滚轮或播放状态切换。

    # ---------------- 全屏时隐藏 ----------------
    def check_fullscreen():
        if not cfg.get("island.hide_fullscreen", True):
            island.set_fullscreen_hidden(False)
            return
        try:
            island.set_fullscreen_hidden(ctx.windows.foreground_is_fullscreen(int(island.winId())))
        except Exception:  # noqa: BLE001
            pass
    fs_timer = QtCore.QTimer(app, interval=1000, timeout=check_fullscreen)

    # ---------------- 启动 ----------------
    island.show()
    for s in (ctx.media, ctx.audio, ctx.brightness, ctx.radio, ctx.windows, ctx.notify, ctx.wechat_msgs,
              ctx.weather, ctx.clash, ctx.torrent, ctx.downloads, ctx.transfers, ctx.translate, ctx.clipboard, ctx.mailcheck,
              ctx.learn):
        try:
            if hasattr(s, "start"):
                s.start()
        except Exception:  # noqa: BLE001
            traceback.print_exc()
    fs_timer.start()
    # 置顶看门狗：只在上方出现普通窗口（被挤下顶置层）时重新置顶，不抢焦点
    topmost_timer = QtCore.QTimer(app, interval=1500)
    topmost_timer.timeout.connect(lambda: keep_island_topmost(island))
    topmost_timer.start()
    QtCore.QTimer.singleShot(400, lambda: keep_island_topmost(island))

    def shutdown():
        print("wisland 退出：aboutToQuit", flush=True)
        ctx.stash.stop()               # 关机 / 退出前保存最后一次文本编辑和文件卡片
        ctx.live.stop(wait=True)
        for s in (ctx.media, ctx.audio, ctx.brightness, ctx.radio, ctx.notify, ctx.wechat_msgs,
                  ctx.weather, ctx.clash, ctx.torrent, ctx.downloads, ctx.transfers, ctx.translate, ctx.clipboard,
                  ctx.mailcheck, ctx.learn):
            try:
                s.stop()
            except Exception:  # noqa: BLE001
                pass
        cfg.save()
        lock.unlock()
    app.aboutToQuit.connect(shutdown)
    return app.exec()
