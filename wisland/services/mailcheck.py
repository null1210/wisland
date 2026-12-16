# -*- coding: utf-8 -*-
"""多邮箱新邮件提醒：用 IMAP 检查收件箱未读邮件并读取发件人 / 主题 / 正文摘要。

- 支持在「消息 → 邮箱账户」里添加、编辑、停用多个邮箱（IMAP 授权码 / 应用专用密码）；
- 新邮件事件格式与微信详情一致（kind / sender / text / time），收起态悬停即可查看详细内容；
- 首次检查只建立未读基线，不把历史未读全部当新邮件弹出；
- 账户信息保存在本机 config.json，密码只用于 IMAP 登录，不写日志、不上传。
"""
from __future__ import annotations

import email
import email.policy
import email.utils
import html
import imaplib
import re
import socket
import ssl
import time
from email.utils import parsedate_to_datetime

import psutil
from PySide6 import QtCore

from ..core.bg import run_bg, ui
from ..core.config import cfg
from .notify import thunderbird_profile

MAX_NEW_PER_CHECK = 5
BODY_PREVIEW_LEN = 420
MAIL_POLL_DEFAULT = 60

# (显示名, IMAP 服务器, 端口, 匹配的邮箱域名)
MAIL_PROVIDERS = [
    ("QQ 邮箱", "imap.qq.com", 993, ("qq.com", "foxmail.com")),
    ("163 邮箱", "imap.163.com", 993, ("163.com",)),
    ("126 邮箱", "imap.126.com", 993, ("126.com",)),
    ("Gmail", "imap.gmail.com", 993, ("gmail.com", "googlemail.com")),
    ("Outlook", "imap-mail.outlook.com", 993, ("outlook.com", "hotmail.com", "live.com")),
    ("iCloud 邮箱", "imap.mail.me.com", 993, ("icloud.com", "me.com", "mac.com")),
    ("企业微信邮箱", "imap.exmail.qq.com", 993, ()),
    ("阿里企业邮箱", "imap.qiye.aliyun.com", 993, ()),
]
_WEBMAIL_BY_DOMAIN = {
    "qq.com": "https://mail.qq.com/",
    "foxmail.com": "https://mail.qq.com/",
    "163.com": "https://mail.163.com/",
    "126.com": "https://mail.126.com/",
    "gmail.com": "https://mail.google.com/",
    "googlemail.com": "https://mail.google.com/",
    "outlook.com": "https://outlook.live.com/mail/",
    "hotmail.com": "https://outlook.live.com/mail/",
    "live.com": "https://outlook.live.com/mail/",
    "icloud.com": "https://www.icloud.com/mail/",
    "me.com": "https://www.icloud.com/mail/",
    "mac.com": "https://www.icloud.com/mail/",
}
_WEBMAIL_BY_HOST = {
    "imap.qq.com": "https://mail.qq.com/",
    "imap.exmail.qq.com": "https://exmail.qq.com/",
    "imap.163.com": "https://mail.163.com/",
    "imap.126.com": "https://mail.126.com/",
    "imap.gmail.com": "https://mail.google.com/",
    "imap-mail.outlook.com": "https://outlook.live.com/mail/",
    "outlook.office365.com": "https://outlook.office.com/mail/",
    "imap.mail.me.com": "https://www.icloud.com/mail/",
    "imap.qiye.aliyun.com": "https://qiye.aliyun.com/",
    "imap.aliyun.com": "https://mail.aliyun.com/",
}


def thunderbird_accounts() -> list[dict]:
    prof = thunderbird_profile()
    if not prof:
        return []
    try:
        text = (prof / "prefs.js").read_text(encoding="utf-8", errors="ignore")
    except OSError:
        return []
    servers: dict[str, dict] = {}
    for m in re.finditer(r'user_pref\("mail\.server\.(server\d+)\.(hostname|port|type|userName)",\s*"?([^")]*)"?\);', text):
        servers.setdefault(m.group(1), {})[m.group(2)] = m.group(3)
    out = []
    for s in servers.values():
        if s.get("type") == "imap" and s.get("hostname") and s.get("userName"):
            out.append(normalize_account({
                "id": f"tb:{s['hostname']}:{s['userName']}",
                "host": s["hostname"], "port": int(s.get("port") or 993),
                "user": s["userName"], "password": "", "label": "", "enabled": True,
            }))
    return out


def thunderbird_running() -> bool:
    for p in psutil.process_iter(["name"]):
        if (p.info["name"] or "").lower() == "thunderbird.exe":
            return True
    return False


# ---------------- 账户字段 / 服务商 ----------------

def normalize_account(a: dict | None) -> dict:
    d = dict(a or {})
    user = str(d.get("user") or "").strip()
    host = str(d.get("host") or "").strip()
    try:
        port = int(d.get("port") or 993)
    except (TypeError, ValueError):
        port = 993
    return {
        "id": str(d.get("id") or f"{user}|{host}"),
        "label": str(d.get("label") or "").strip(),
        "user": user,
        "host": host,
        "port": max(1, min(65535, port)),
        "password": str(d.get("password") or ""),
        "enabled": bool(d.get("enabled", True)),
    }


def account_id(a: dict) -> str:
    return normalize_account(a)["id"]


def account_label(a: dict | None) -> str:
    d = normalize_account(a)
    return d["label"] or d["user"] or "邮箱"


def provider_for_email(user: str) -> tuple[str, str, int] | None:
    addr = (user or "").strip().lower()
    domain = addr.rsplit("@", 1)[1] if "@" in addr else ""
    for name, host, port, domains in MAIL_PROVIDERS:
        if domain in domains:
            return name, host, port
    return None


def provider_for_host(host: str) -> str:
    h = (host or "").strip().lower()
    for name, ph, _port, _domains in MAIL_PROVIDERS:
        if h == ph:
            return name
    return h


def webmail_url(account: str | None) -> str:
    """按邮箱地址 / 服务器推断网页版入口（供点击邮件详情时打开）。"""
    addr = (account or "").strip().lower()
    if not addr:
        return ""
    domain = addr.rsplit("@", 1)[1] if "@" in addr else addr
    if domain in _WEBMAIL_BY_DOMAIN:
        return _WEBMAIL_BY_DOMAIN[domain]
    # 也允许传入 host 或 user|host
    host = addr.rsplit("|", 1)[-1].rsplit("@", 1)[-1]
    return _WEBMAIL_BY_HOST.get(host, "")


# ---------------- 邮件解码 ----------------

def _html_to_text(raw: str) -> str:
    s = raw or ""
    s = re.sub(r"(?is)<(script|style)[^>]*>.*?</\1>", " ", s)
    s = re.sub(r"(?i)<br\s*/?>|</p>|</div>|</tr>|</li>|</h[1-6]>", "\n", s)
    s = re.sub(r"<[^>]+>", " ", s)
    return html.unescape(s)


def _clean_body(raw: str, limit: int = BODY_PREVIEW_LEN) -> str:
    s = (raw or "").replace("\r\n", "\n").replace("\r", "\n")
    lines = []
    for line in s.split("\n"):
        line = " ".join(line.replace("\xa0", " ").split())
        if line:
            lines.append(line)
    out = "\n".join(lines)
    out = re.sub(r"\n{3,}", "\n\n", out).strip()
    if len(out) > limit:
        out = out[:limit - 1].rstrip() + "…"
    return out


def _part_text(part) -> str:
    try:
        text = part.get_content()
        if isinstance(text, bytes):
            charset = part.get_content_charset() or "utf-8"
            text = text.decode(charset, "replace")
        return str(text or "")
    except Exception:  # noqa: BLE001
        try:
            raw = part.get_payload(decode=True)
            if raw:
                charset = part.get_content_charset() or "utf-8"
                return raw.decode(charset, "replace")
        except Exception:  # noqa: BLE001
            pass
        return ""


def extract_body(msg, limit: int = BODY_PREVIEW_LEN) -> str:
    """优先 text/plain，没有正文再退回 HTML；跳过附件。"""
    if msg.is_multipart():
        plain = ""
        alternate = ""
        for part in msg.walk():
            if part.is_multipart():
                continue
            disp = (part.get_content_disposition() or "").lower()
            if disp == "attachment" or part.get_filename():
                continue
            ctype = part.get_content_type()
            if ctype == "text/plain" and not plain:
                plain = _part_text(part)
            elif ctype == "text/html" and not alternate:
                alternate = _part_text(part)
        if plain.strip():
            return _clean_body(plain, limit)
        if alternate.strip():
            return _clean_body(_html_to_text(alternate), limit)
        return ""
    ctype = msg.get_content_type()
    text = _part_text(msg)
    if ctype == "text/html":
        text = _html_to_text(text)
    return _clean_body(text, limit)


def parse_message(raw: bytes, fallback_time: float | None = None) -> dict:
    """解析一封原始邮件，返回 sender / sender_email / subject / text / time。"""
    try:
        msg = email.message_from_bytes(raw or b"", policy=email.policy.default)
    except Exception:  # noqa: BLE001
        return {"sender": "新邮件", "sender_email": "", "subject": "", "text": "",
                "time": float(fallback_time or time.time())}
    from_raw = str(msg.get("From") or "")
    name, addr = email.utils.parseaddr(from_raw)
    name = " ".join(name.split()).strip()
    addr = addr.strip()
    subject = " ".join(str(msg.get("Subject") or "").split()).strip()[:180]
    try:
        dt = parsedate_to_datetime(str(msg.get("Date") or ""))
        ts = dt.timestamp()
    except Exception:  # noqa: BLE001
        ts = float(fallback_time or time.time())
    # 个别邮件时间异常（2050 年之类）时退回当前时间，避免预览排序错乱
    now = time.time()
    if ts <= 0 or ts > now + 86400:
        ts = now
    return {
        "sender": (name or addr or "未知发件人")[:80],
        "sender_email": addr[:160],
        "subject": subject,
        "text": extract_body(msg),
        "time": ts,
    }


def _search_uids(data) -> list[str]:
    out = []
    for chunk in (data or []):
        if isinstance(chunk, (bytes, bytearray)):
            for token in bytes(chunk).split():
                try:
                    out.append(token.decode("ascii"))
                except Exception:  # noqa: BLE001
                    pass
    return sorted(set(out), key=lambda x: (int(x) if x.isdigit() else 0, x))


def _fetch_literal(data) -> bytes | None:
    if not data:
        return None
    for item in data:
        if isinstance(item, tuple) and len(item) >= 2 and isinstance(item[1], (bytes, bytearray)):
            return bytes(item[1])
        if isinstance(item, (bytes, bytearray)) and (b"From:" in item or b"Subject:" in item):
            return bytes(item)
    return None


def _login(a: dict):
    m = imaplib.IMAP4_SSL(a["host"], int(a.get("port") or 993), timeout=20)
    try:
        m.login(a["user"], a["password"])
        # 163 / 126 等要求客户端先发送 ID，否则 select 报 Unsafe Login
        try:
            imaplib.Commands.setdefault("ID", ("AUTH", "SELECTED", "NONAUTH"))
            m._simple_command("ID", '("name" "wisland" "version" "1.0")')
        except Exception:  # noqa: BLE001
            pass
        return m
    except Exception:
        try:
            m.logout()
        except Exception:  # noqa: BLE001
            pass
        raise


def check_account(acct: dict, known: set[str] | None, *,
                  fetch_details: bool = True, max_new: int = MAX_NEW_PER_CHECK):
    """登录一个账户并返回 (全部未读 UID, 新邮件详情列表)。

    known 为 None 表示首次建立基线，不抓取旧邮件正文，避免启动时把历史未读全弹出来。
    """
    a = normalize_account(acct)
    if not (a["host"] and a["user"] and a["password"]):
        raise ValueError("缺少邮箱地址、IMAP 服务器或授权码")
    m = _login(a)
    try:
        typ, _ = m.select("INBOX", readonly=True)
        if typ != "OK":
            raise imaplib.IMAP4.error("无法打开收件箱")
        typ, data = m.uid("search", None, "UNSEEN")
        uids = _search_uids(data) if typ == "OK" else []
        if known is None or not fetch_details:
            return set(uids), []
        new_uids = [u for u in uids if u not in known]
        details = []
        for uid in new_uids[-max_new:]:
            info: dict = {"uid": uid, "sender": "新邮件", "sender_email": "",
                          "subject": "", "text": "", "time": time.time()}
            try:
                typ2, data2 = m.uid("fetch", uid, "(BODY.PEEK[])")
                if typ2 == "OK":
                    raw = _fetch_literal(data2)
                    if raw:
                        info = parse_message(raw)
                        info["uid"] = uid
            except Exception:  # noqa: BLE001
                pass
            details.append(info)
        return set(uids), details
    finally:
        try:
            m.logout()
        except Exception:  # noqa: BLE001
            pass


def build_mail_event(acct: dict, info: dict) -> dict:
    a = normalize_account(acct)
    sender = str(info.get("sender") or info.get("sender_email") or "新邮件").strip()
    return {
        "kind": "mail",
        "name": "邮件",
        "source": "imap",
        "time": float(info.get("time") or time.time()),
        "sender": sender,
        "sender_email": str(info.get("sender_email") or ""),
        "subject": str(info.get("subject") or ""),
        "text": str(info.get("text") or ""),
        "account": a["user"],
        "account_label": account_label(a),
        "uid": str(info.get("uid") or ""),
    }


def _friendly_error(e: Exception) -> str:
    if isinstance(e, (socket.timeout, TimeoutError)):
        return "连接超时，请检查 IMAP 服务器和端口"
    if isinstance(e, socket.gaierror):
        return "找不到服务器，请检查 IMAP 服务器地址"
    if isinstance(e, ssl.SSLError):
        return "SSL 连接失败，请确认端口为 993 且服务器支持 IMAP SSL"
    text = str(e)
    low = text.lower()
    if isinstance(e, imaplib.IMAP4.error):
        if any(k in low for k in ("auth", "login", "password", "credential", "认证", "密码")):
            return "登录失败，请检查邮箱地址和 IMAP 授权码 / 应用专用密码"
        if "unsafe login" in low:
            return "服务器拒绝登录，请确认已开启 IMAP 并使用授权码"
        return f"IMAP 错误：{text[:100]}"
    return f"连接失败：{text[:100]}"


def test_account(acct: dict) -> tuple[bool, str]:
    """测试账户能否登录并打开收件箱；供邮箱管理对话框使用。"""
    a = normalize_account(acct)
    if not a["user"] or "@" not in a["user"]:
        return False, "请填写完整的邮箱地址"
    if not a["host"]:
        return False, "请填写 IMAP 服务器地址"
    if not a["password"]:
        return False, "请填写 IMAP 授权码 / 应用专用密码"
    try:
        m = _login(a)
        try:
            typ, _ = m.select("INBOX", readonly=True)
            if typ != "OK":
                return False, "无法打开收件箱"
            typ, data = m.uid("search", None, "UNSEEN")
            n = len(_search_uids(data)) if typ == "OK" else 0
            return True, f"连接成功 · 未读 {n} 封"
        finally:
            try:
                m.logout()
            except Exception:  # noqa: BLE001
                pass
    except Exception as e:  # noqa: BLE001
        return False, _friendly_error(e)


# ---------------- service ----------------

class MailCheckService(QtCore.QObject):
    new_mail = QtCore.Signal(dict)        # 完整邮件事件（发件人 / 主题 / 正文摘要 / 邮箱）
    accounts_changed = QtCore.Signal()

    def __init__(self, parent=None):
        super().__init__(parent)
        ui(lambda: None)
        self._known: dict[str, set[str]] = {}
        self._busy = False
        self._pending = False
        self._running = False
        self.last_errors: dict[str, str] = {}
        self._timer = QtCore.QTimer(self)
        self._timer.timeout.connect(self.check)

    # ---------- lifecycle ----------
    def start(self):
        self._running = True
        self._migrate_thunderbird_once()
        self._reload_timer()
        QtCore.QTimer.singleShot(8000, self.check)

    @staticmethod
    def _migrate_thunderbird_once():
        """老版本只有 Thunderbird 迁移账户：首次升级时读取一次，之后以邮箱账户配置为准
        （避免用户删掉全部邮箱后重启又被 Thunderbird 自动加回来）。"""
        if cfg.get("mail.thunderbird_migrated", False):
            return
        if not cfg.get("mail.imap"):
            accts = thunderbird_accounts()
            if accts:
                cfg.set("mail.imap", accts, save=False)
        cfg.set("mail.thunderbird_migrated", True)

    def stop(self):
        self._running = False
        self._timer.stop()

    def _reload_timer(self):
        sec = max(30, int(cfg.get("mail.interval_s") or MAIL_POLL_DEFAULT))
        self._timer.start(sec * 1000)

    # ---------- accounts ----------
    def accounts(self) -> list[dict]:
        return [normalize_account(a) for a in (cfg.get("mail.imap") or []) if isinstance(a, dict)]

    def active_accounts(self) -> list[dict]:
        return [a for a in self.accounts()
                if a["enabled"] and a["host"] and a["user"] and a["password"]]

    def webmail_for(self, account_email: str) -> str:
        """按邮箱地址打开网页版；自定义域名邮箱用已绑定账户的 IMAP 服务器推断。"""
        url = webmail_url(account_email)
        if url:
            return url
        addr = (account_email or "").strip().lower()
        for a in self.accounts():
            if a["user"].lower() == addr:
                return webmail_url(f"{a['user']}|{a['host']}")
        return ""

    def set_accounts(self, accounts: list[dict]):
        cleaned = [normalize_account(a) for a in (accounts or [])]
        cfg.set("mail.imap", cleaned, save=False)
        cfg.set("mail.thunderbird_migrated", True, save=False)
        # 旧配置默认 120 秒；至少改成 60 秒，新邮件提醒才不会慢得不像实时消息
        try:
            cur = int(cfg.get("mail.interval_s") or MAIL_POLL_DEFAULT)
        except (TypeError, ValueError):
            cur = MAIL_POLL_DEFAULT
        if cur > 60:
            cfg.set("mail.interval_s", 60, save=False)
        cfg.save()
        self._reload_timer()
        alive = {a["id"] for a in cleaned}
        for aid in list(self._known):
            if aid not in alive:
                self._known.pop(aid, None)
        self.accounts_changed.emit()
        if self._running:
            self.request_check(immediate=True)

    def request_check(self, immediate: bool = True):
        if not self._running:
            return
        if self._busy:
            self._pending = True
            return
        if immediate:
            self.check()
        else:
            QtCore.QTimer.singleShot(200, self.check)

    # ---------- checking ----------
    def check(self):
        if self._busy or not self._running:
            return
        accts = self.active_accounts()
        if not accts:
            return
        self._busy = True
        tasks = []
        for a in accts:
            aid = a["id"]
            known = set(self._known[aid]) if aid in self._known else None
            tasks.append((a, known))
        run_bg(self._check_all, tasks, on_done=self._done, on_error=self._failed)

    @staticmethod
    def _check_all(tasks) -> tuple[list, dict]:
        results = []
        errors = {}
        for acct, known in tasks:
            aid = acct["id"]
            try:
                uids, details = check_account(acct, known)
                results.append((aid, acct, uids, details))
            except Exception as e:  # noqa: BLE001
                errors[aid] = _friendly_error(e)
        return results, errors

    def _failed(self, e):
        self._busy = False
        if self._pending:
            self._pending = False
            QtCore.QTimer.singleShot(400, self.check)

    def _done(self, payload):
        self._busy = False
        results, errors = payload
        alive = {a["id"] for a in self.active_accounts()}
        self.last_errors = dict(errors or {})
        for aid, acct, uids, details in results:
            if aid not in alive:
                continue
            self._known[aid] = set(uids)
            for info in details or []:
                ev = build_mail_event(acct, info)
                if ev:
                    self.new_mail.emit(ev)
        if self._pending:
            self._pending = False
            QtCore.QTimer.singleShot(400, self.check)

    # ---------- compatibility ----------
    @staticmethod
    def _unseen(a: dict) -> set:
        uids, _ = check_account(a, None)
        return uids