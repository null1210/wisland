# -*- coding: utf-8 -*-
"""消息提醒：QQ / 微信 / 邮件。

三个来源：
  A. 轮询 Windows 通知数据库 wpndatabase.db（只读），新出现的 toast 按 PrimaryId 前缀映射。
  B. UI 收到 HSHELL_FLASH 时调用 on_flash(hwnd)，按进程名映射（8 秒内同类去重）。
  C. 邮件兜底：每 20 秒检查 Thunderbird 各账户 INBOX mbox 文件是否变大。
另外，微信 4.x 不写系统 Toast，由 services/wechat.py 只读微信本地会话库拿到
群名 / 发送者 / 消息摘要；这里负责让任务栏闪烁等它的详情，超时再退回通用提示。

隐私：正文只保留在本机内存中，用户悬停消息预览时才展开显示；不上传、不写入日志。
邮件不显示发件人；任务栏闪烁本身不含正文，会显示说明文字。
"""
from __future__ import annotations

import configparser
import ctypes
import html
import os
import re
import sqlite3
import threading
import time
from ctypes import wintypes
from pathlib import Path

from PySide6 import QtCore

from wisland.core.bg import launch, run_bg, ui
from wisland.core.config import cfg, expand

WPN_DB = os.path.expandvars(r"%LOCALAPPDATA%\Microsoft\Windows\Notifications\wpndatabase.db")
POLL_MS = 1500
MAIL_FILE_MS = 20_000
FLASH_DEDUPE_S = 8.0
MAIL_TOAST_GRACE_S = 60.0
HISTORY_MAX = 50

_FILETIME_EPOCH_DIFF = 116444736000000000  # 1601 -> 1970，单位 100ns


def filetime_to_epoch(ft) -> float:
    try:
        ft = int(ft)
    except (TypeError, ValueError):
        return time.time()
    if ft <= 0:
        return time.time()
    return (ft - _FILETIME_EPOCH_DIFF) / 1e7


_TEXT_RE = re.compile(r"<text\b[^>]*>(.*?)</text>", re.S | re.I)


def toast_texts(payload) -> list[str]:
    """按顺序提取 Toast 的全部 <text>：通常第一项是发送者，后续是标题 / 正文。"""
    try:
        s = payload.decode("utf-8", "replace") if isinstance(payload, (bytes, bytearray)) else str(payload or "")
        out = []
        for m in _TEXT_RE.finditer(s):
            t = html.unescape(re.sub(r"<[^>]+>", "", m.group(1))).strip()
            if t:
                out.append(t[:500])
        return out
    except Exception:  # noqa: BLE001
        return []


def toast_first_text(payload) -> str:
    """toast XML 的第一个 <text>（通常是发送者 / 群名）。解析失败返回空串。"""
    items = toast_texts(payload)
    return items[0][:40] if items else ""


def toast_body(payload) -> str:
    """除发送者外的通知内容；仅保存在本机内存，用于用户主动悬停查看。"""
    items = toast_texts(payload)
    body = []
    for text in items[1:]:
        if text not in body:
            body.append(text)
    return "\n".join(body)[:500]


def event_body_text(n) -> str:
    """消息正文；群聊带发送者前缀，邮件带主题，收起态正文块 / 提示条共用。"""
    d = n or {}
    if d.get("kind") == "mail" and d.get("source") == "imap":
        subject = " ".join(str(d.get("subject") or "").split()).strip()
        body = str(d.get("text") or "").strip()
        if subject and body:
            return f"主题：{subject}\n{body}"
        if subject:
            return f"主题：{subject}"
        return body
    text = str(d.get("text") or "")
    sender_name = str(d.get("sender_name") or "")
    if sender_name:
        if not text:
            return f"{sender_name} 发来消息"
        if text.startswith(sender_name + "：") or text.startswith(sender_name + ":"):
            return text
        return f"{sender_name}：{text}"
    return text


def event_summary(n) -> str:
    """消息页历史 / 通知提示用的单行摘要。"""
    d = n or {}
    if d.get("source") == "wechat_db":
        chat = str(d.get("chat") or d.get("sender") or "")
        body = event_body_text(d)
        if chat and body and not body.startswith(chat + "："):
            return f"{chat}：{body}"
        return body or (f"{chat} 发来消息" if chat else "新消息")
    if d.get("kind") == "mail" and d.get("source") == "imap":
        sender = str(d.get("sender") or d.get("sender_email") or "新邮件")
        subject = " ".join(str(d.get("subject") or "").split())
        body = " ".join(str(d.get("text") or "").split())
        label = str(d.get("account_label") or "").strip()
        head = f"{sender}：{subject}" if subject else (f"{sender}：{body}" if body else sender)
        return f"[{label}] {head}" if label else head
    return event_body_text(d) or (f"{d.get('sender')} 发来消息" if d.get("sender") else "")


# ---------------- hwnd -> exe ----------------

_user32 = ctypes.WinDLL("user32", use_last_error=True)
_kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
_user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
_user32.GetWindowThreadProcessId.restype = wintypes.DWORD
_kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
_kernel32.OpenProcess.restype = wintypes.HANDLE
_kernel32.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR,
                                                  ctypes.POINTER(wintypes.DWORD)]
_kernel32.QueryFullProcessImageNameW.restype = wintypes.BOOL
_kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000


def exe_of_hwnd(hwnd: int) -> str:
    """窗口句柄 -> 小写 exe 文件名（失败返回空串）。"""
    try:
        pid = wintypes.DWORD(0)
        _user32.GetWindowThreadProcessId(wintypes.HWND(int(hwnd)), ctypes.byref(pid))
        if not pid.value:
            return ""
        h = _kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid.value)
        if h:
            try:
                buf = ctypes.create_unicode_buffer(1024)
                size = wintypes.DWORD(1024)
                if _kernel32.QueryFullProcessImageNameW(h, 0, buf, ctypes.byref(size)):
                    return os.path.basename(buf.value).lower()
            finally:
                _kernel32.CloseHandle(h)
        try:
            import psutil
            return psutil.Process(pid.value).name().lower()
        except Exception:  # noqa: BLE001
            return ""
    except Exception:  # noqa: BLE001
        return ""


# ---------------- Thunderbird ----------------

def thunderbird_profile() -> Path | None:
    root = Path(os.path.expandvars(r"%APPDATA%\Thunderbird"))
    ini = root / "profiles.ini"
    if not ini.exists():
        return None
    cp = configparser.ConfigParser(interpolation=None)
    try:
        cp.read(ini, encoding="utf-8")
    except Exception:  # noqa: BLE001
        return None
    cand: list[tuple[str, bool]] = []
    for sec in cp.sections():
        if sec.lower().startswith("install") and cp[sec].get("default"):
            cand.append((cp[sec]["default"], True))
    for sec in cp.sections():
        s = cp[sec]
        if sec.lower().startswith("profile") and s.get("path") and s.get("default") == "1":
            cand.append((s["path"], s.get("isrelative", "1") == "1"))
    for sec in cp.sections():
        s = cp[sec]
        if sec.lower().startswith("profile") and s.get("path"):
            cand.append((s["path"], s.get("isrelative", "1") == "1"))
    for path, rel in cand:
        p = (root / path) if rel else Path(path)
        if (p / "ImapMail").is_dir() or (p / "Mail").is_dir():
            return p
    return None


def inbox_files(profile: Path) -> list[Path]:
    out = []
    for sub in ("ImapMail", "Mail"):
        base = profile / sub
        if not base.is_dir():
            continue
        for dirpath, _dirs, files in os.walk(base):
            for f in files:
                if f in ("INBOX", "Inbox"):
                    out.append(Path(dirpath) / f)
    return out


# ---------------- service ----------------

class NotifyService(QtCore.QObject):
    notified = QtCore.Signal(dict)        # {kind, name, source:'toast'|'flash'|'file', time, [sender]}
    counts_changed = QtCore.Signal(dict)  # {kind: n}

    def __init__(self, parent=None):
        super().__init__(parent)
        ui(lambda: None)  # 让 bg 的 invoker 在主线程创建（否则 on_done 回调发不回来）
        self.counts: dict[str, int] = {}
        self.history: list[dict] = []
        self._last_by_kind: dict[str, float] = {}
        self._last_mail_toast = 0.0
        self._max_id: int | None = None
        self._busy = False
        self._mail_busy = False
        self._lock = threading.Lock()
        self._inbox_state: dict[str, tuple[int, float]] | None = None
        self._profile: Path | None = None
        self._running = False
        # 微信 4.x 详情服务由 app 注入；没有注入时保持原来的闪烁兜底
        self.wechat = None
        self.mailcheck = None
        self._pending_flash: dict | None = None
        self._flash_grace_ms = 2200
        self._last_wechat_emit = 0.0
        self._last_generic_wechat = 0.0

        self._timer = QtCore.QTimer(self)
        self._timer.setInterval(POLL_MS)
        self._timer.timeout.connect(self._tick)
        self._mail_timer = QtCore.QTimer(self)
        self._mail_timer.setInterval(MAIL_FILE_MS)
        self._mail_timer.timeout.connect(self._mail_tick)
        self._flash_timer = QtCore.QTimer(self)
        self._flash_timer.setSingleShot(True)
        self._flash_timer.timeout.connect(self._flash_fallback)

    # ---------- lifecycle ----------
    def start(self):
        self._running = True
        self._timer.start()
        self._mail_timer.start()
        self._tick()
        self._mail_tick()

    def stop(self):
        self._running = False
        self._timer.stop()
        self._mail_timer.stop()
        self._flash_timer.stop()
        self._pending_flash = None

    # ---------- public ----------
    def clear(self, kind: str):
        if self.counts.get(kind):
            self.counts[kind] = 0
            self.counts_changed.emit(dict(self.counts))

    def open(self, kind: str):
        path = cfg.get(f"notify.open.{kind}") or next(
            (exe for exe, m in (cfg.get("notify.flash_processes") or {}).items() if m.get("kind") == kind), "")
        if path:
            opener = getattr(self, "opener", None)     # app.py 注入：已打开则切换窗口
            if opener is not None:
                opener(expand(path))
            else:
                launch(expand(path))
        self.clear(kind)

    def on_flash(self, hwnd: int):
        try:
            exe = exe_of_hwnd(int(hwnd))
            if not exe:
                return
            m = (cfg.get("notify.flash_processes") or {}).get(exe)
            if not m:
                return
            kind = m.get("kind", exe)
            now = time.time()
            if now - self._last_by_kind.get(kind, 0) < FLASH_DEDUPE_S:
                return
            if kind == "wechat" and self.wechat is not None:
                if now - self._last_wechat_emit < 2.0:
                    return
                self._pending_flash = {"kind": kind, "name": m.get("name", kind),
                                       "source": "flash", "time": now}
                if not self._flash_timer.isActive():
                    self._flash_timer.start(max(50, int(self._flash_grace_ms)))
                try:
                    self.wechat.request_poll(True)
                except Exception:  # noqa: BLE001
                    pass
                return
            if kind == "mail" and self._mail_detail_enabled():
                self._request_mail_check(immediate=True)
                return
            self._emit({"kind": kind, "name": m.get("name", kind), "source": "flash", "time": now})
        except Exception:  # noqa: BLE001
            pass

    def _flash_fallback(self):
        """等详情超时：仍然只拿到任务栏闪烁时，退回通用的「微信 · 新消息」。"""
        pending = self._pending_flash
        self._pending_flash = None
        self._flash_timer.stop()
        if not pending or not self._running:
            return
        if time.time() - self._last_wechat_emit < 3.0:
            return
        self._last_generic_wechat = time.time()
        self._emit(pending)

    def on_wechat_message(self, d: dict):
        """微信本地只读服务送来的详情：优先显示它，替代/补全闪烁提示。"""
        if not d:
            return
        self._last_wechat_emit = time.time()
        pending = self._pending_flash is not None or self._flash_timer.isActive()
        self._pending_flash = None
        self._flash_timer.stop()
        recent_generic = (
            not pending and self._last_generic_wechat
            and time.time() - self._last_generic_wechat < 6.0
            and self.history and self.history[0].get("kind") == "wechat"
            and self.history[0].get("source") == "flash"
        )
        if recent_generic:
            # 详情比 2.2 秒兜底慢了一步：直接把刚才那条通用提示升级成详情，不重复计数
            self.history[0] = d
            self.notified.emit(d)
            return
        self._emit(d)

    def on_mail_message(self, d: dict):
        """IMAP 邮箱服务送来的详细新邮件事件。"""
        if not d:
            return
        self._emit(d)

    def _mail_detail_enabled(self) -> bool:
        mc = getattr(self, "mailcheck", None)
        try:
            return bool(mc and mc.active_accounts())
        except Exception:  # noqa: BLE001
            return False

    def _request_mail_check(self, immediate: bool = True):
        mc = getattr(self, "mailcheck", None)
        if mc is not None:
            try:
                mc.request_check(immediate=immediate)
            except Exception:  # noqa: BLE001
                pass

    # ---------- internal ----------
    def _emit(self, d: dict):
        kind = d["kind"]
        self._last_by_kind[kind] = time.time()
        if kind == "mail":
            if d.get("source") != "imap":
                d.pop("sender", None)
            if d.get("source") == "toast":
                self._last_mail_toast = time.time()
        try:
            inc = max(1, min(int(d.get("delta") or 1), 99))
        except (TypeError, ValueError):
            inc = 1
        self.history.insert(0, d)
        del self.history[HISTORY_MAX:]
        self.counts[kind] = self.counts.get(kind, 0) + inc
        self.notified.emit(d)
        self.counts_changed.emit(dict(self.counts))

    @staticmethod
    def _map_handler(primary: str, apps: dict):
        # 前缀后必须是结尾或非字母数字（'ThunderbirdToast-990…' 命中，'QQExtension_…' 不命中）
        for prefix, m in apps.items():
            if primary and primary.startswith(prefix):
                rest = primary[len(prefix):]
                if not rest or not rest[0].isalnum():
                    return m
        return None

    def _tick(self):
        if self._busy or not self._running:
            return
        self._busy = True
        run_bg(self._poll_db, on_done=self._on_rows, on_error=lambda e: setattr(self, "_busy", False))

    def _query(self, sql: str, args=()):
        uri = "file:" + WPN_DB.replace("\\", "/") + "?mode=ro"
        last = None
        for _ in range(4):
            try:
                con = sqlite3.connect(uri, uri=True, timeout=1.0)
                try:
                    return con.execute(sql, args).fetchall()
                finally:
                    con.close()
            except sqlite3.OperationalError as e:
                last = e
                if "locked" in str(e).lower() or "busy" in str(e).lower():
                    time.sleep(0.15)
                    continue
                raise
        raise last  # type: ignore[misc]

    def _poll_db(self):
        if not os.path.exists(WPN_DB):
            return []
        if self._max_id is None:
            r = self._query("SELECT MAX(Id) FROM Notification")
            self._max_id = int(r[0][0] or 0) if r else 0
            return []
        rows = self._query(
            "SELECT n.Id, h.PrimaryId, n.ArrivalTime, n.Type, n.Payload FROM Notification n "
            "JOIN NotificationHandler h ON h.RecordId = n.HandlerId WHERE n.Id > ? ORDER BY n.Id",
            (self._max_id,))
        if rows:
            self._max_id = max(int(r[0]) for r in rows)
        return rows

    def _on_rows(self, rows):
        self._busy = False
        if not rows:
            return
        apps = cfg.get("notify.toast_apps") or {}
        for _id, primary, arrival, ntype, payload in rows:
            try:
                if str(ntype or "").lower() not in ("toast", ""):
                    continue
                m = self._map_handler(str(primary or ""), apps)
                if not m:
                    continue
                kind = m.get("kind", "other")
                if kind == "mail" and self._mail_detail_enabled():
                    # 已绑定 IMAP 邮箱时以详细邮件服务为准，Thunderbird 提醒只用来触发立即检查
                    self._request_mail_check(immediate=True)
                    continue
                d = {"kind": kind, "name": m.get("name", kind), "source": "toast",
                     "time": filetime_to_epoch(arrival)}
                texts = toast_texts(payload)
                if kind != "mail" and texts:
                    d["sender"] = texts[0][:40]
                body = toast_body(payload)
                if body:
                    d["text"] = body
                self._emit(d)
            except Exception:  # noqa: BLE001
                continue

    # ---------- recent (debug / test) ----------
    def recent_mapped(self, n: int = 3) -> list[dict]:
        """数据库里最近 n 条已映射通知（阻塞，供测试；不含正文）。"""
        apps = cfg.get("notify.toast_apps") or {}
        rows = self._query(
            "SELECT n.Id, h.PrimaryId, n.ArrivalTime, n.Type, n.Payload FROM Notification n "
            "JOIN NotificationHandler h ON h.RecordId = n.HandlerId ORDER BY n.Id DESC LIMIT 500")
        out = []
        for _id, primary, arrival, ntype, payload in rows:
            m = self._map_handler(str(primary or ""), apps)
            if m and str(ntype or "").lower() == "toast":
                d = {"id": _id, "kind": m.get("kind"), "time": filetime_to_epoch(arrival),
                     "sender_len": len(toast_first_text(payload))}
                out.append(d)
                if len(out) >= n:
                    break
        return out

    # ---------- mail file fallback ----------
    def _mail_tick(self):
        if self._mail_busy or not self._running:
            return
        self._mail_busy = True
        run_bg(self._scan_inbox, on_done=self._on_inbox, on_error=lambda e: setattr(self, "_mail_busy", False))

    def _scan_inbox(self):
        if self._profile is None:
            self._profile = thunderbird_profile()
        if self._profile is None:
            return None
        st = {}
        for p in inbox_files(self._profile):
            try:
                s = p.stat()
                st[str(p)] = (s.st_size, s.st_mtime)
            except OSError:
                continue
        return st

    def _on_inbox(self, st):
        self._mail_busy = False
        if st is None:
            return
        prev = self._inbox_state
        self._inbox_state = st
        if prev is None:
            return
        grew = any(path in prev and size > prev[path][0] for path, (size, _m) in st.items())
        if grew and time.time() - self._last_mail_toast > MAIL_TOAST_GRACE_S:
            if self._mail_detail_enabled():
                self._request_mail_check(immediate=True)
                return
            m = (cfg.get("notify.toast_apps") or {}).get("ThunderbirdToast") or {}
            self._emit({"kind": "mail", "name": m.get("name", "邮件"), "source": "file", "time": time.time()})
