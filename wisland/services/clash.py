# -*- coding: utf-8 -*-
"""代理客户端状态与控制：mihomo 系（Clash Verge / Clash for Windows / Mihomo Party /
Clash Nyanpasu / FlClash）+ v2rayN。

传输：先读各路客户端的 config.yaml 拿 external-controller/secret，0.6s 内连得上就走 HTTP；
连不上再试 Windows 命名管道（\\\\.\\pipe\\verge-mihomo-*），在管道上手写 HTTP/1.1。
都不行时按进程名认人：v2rayN 没有控制 API，只提供「系统代理开关」。

信号 updated(dict):
  {ok, error, running, client('Clash Verge'|'v2rayN'|...), caps{mode,node,tun},
   mode('rule'|'global'|'direct'), tun(bool), up, down (B/s), conns,
   group, node, nodes:[names], delay(ms|None), sysproxy(bool), transport}
"""
from __future__ import annotations

import ctypes
import json
import os
import subprocess
import threading
import time
import winreg
from typing import Callable
from urllib.parse import quote

import httpx
from PySide6 import QtCore

from wisland.core.bg import launch, run_bg, ui
from wisland.core.config import cfg, expand

PIPE_DIR = "\\\\.\\pipe\\"
INET_KEY = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"
SKIP_GROUPS = {"GLOBAL", "DIRECT", "REJECT", "REJECT-DROP", "PASS", "COMPATIBLE"}
GROUP_TYPES = {"Selector", "URLTest", "Fallback", "LoadBalance", "Relay"}
DELAY_URL = "http://www.gstatic.com/generate_204"
COMMON_PORTS = (9090, 9097, 9091, 6170, 9095, 6756, 7890)

# 显示名 / 进程名 / 配置目录 / 常见控制端口
CLIENTS = (
    ("Clash Verge", "clash-verge.exe",
     (r"%APPDATA%\io.github.clash-verge-rev.clash-verge-rev",
      r"%LOCALAPPDATA%\io.github.clash-verge-rev.clash-verge-rev"),
     ("config.yaml", "clash-verge.yaml", "verge.yaml"), (9097,)),
    ("Clash for Windows", "clash for windows.exe",
     (r"%USERPROFILE%\.config\clash",), ("config.yaml",), (9090,)),
    ("Mihomo Party", "mihomo-party.exe",
     (r"%APPDATA%\mihomo-party",), ("config.yaml", "config.yml"), (9090,)),
    ("Clash Nyanpasu", "clash-nyanpasu.exe",
     (r"%APPDATA%\moe.elaina.clash.nyanpasu",), ("config.yaml",), (9090,)),
    ("FlClash", "flclash.exe",
     (r"%APPDATA%\FlClash",), ("config.yaml",), (9090,)),
)
V2RAYN_EXES = ("v2rayn.exe", "v2ray.exe")


def _expand(p: str) -> str:
    return os.path.expandvars(os.path.expanduser(p))


def running_exes() -> set[str]:
    """当前进程名（小写）。优先用 psutil，避免每次启动 tasklist 子进程。

    以前用 subprocess.run(text=True) 读取中文 Windows 的 tasklist 输出，默认按 UTF-8 解码
    GBK 字节会在线程里反复抛 UnicodeDecodeError（每 8 秒一次），既刷日志也留下线程/管道开销。
    """
    try:
        import psutil
        return {(p.info.get("name") or "").lower()
                for p in psutil.process_iter(["name"]) if p.info.get("name")}
    except Exception:  # noqa: BLE001
        pass
    try:
        raw = subprocess.run(["tasklist", "/FO", "CSV", "/NH"], capture_output=True,
                             timeout=2.5, creationflags=0x08000000).stdout
        out = raw.decode("mbcs", errors="replace")
    except Exception:  # noqa: BLE001
        return set()
    names = set()
    for line in out.splitlines():
        line = line.strip()
        if not line.startswith('"'):
            continue
        exe = line[1:].split('"', 1)[0].strip().lower()
        if exe:
            names.add(exe)
    return names


def _caps(api: bool) -> dict:
    """哪些能力可用：没有控制 API 的客户端只能开关系统代理。"""
    return {"mode": api, "node": api, "tun": api, "delay": api}


class ClashError(Exception):
    pass


# ---------------- 极简 HTTP/1.1 over named pipe ----------------

def _parse_response(raw: bytes) -> tuple[int, dict, bytes]:
    head, sep, body = raw.partition(b"\r\n\r\n")
    if not sep:
        raise ClashError("响应不完整")
    lines = head.decode("latin-1").split("\r\n")
    parts = lines[0].split(" ", 2)
    if len(parts) < 2 or not parts[0].startswith("HTTP/"):
        raise ClashError("响应格式错误")
    status = int(parts[1])
    headers = {}
    for ln in lines[1:]:
        k, _, v = ln.partition(":")
        headers[k.strip().lower()] = v.strip()
    if "chunked" in headers.get("transfer-encoding", "").lower():
        body = _dechunk(body)
    elif "content-length" in headers:
        body = body[: int(headers["content-length"])]
    return status, headers, body


def _dechunk(data: bytes) -> bytes:
    out, i = bytearray(), 0
    while True:
        j = data.find(b"\r\n", i)
        if j < 0:
            break
        size = int(data[i:j].split(b";")[0].strip() or b"0", 16)
        if size == 0:
            break
        out += data[j + 2: j + 2 + size]
        i = j + 2 + size + 2
    return bytes(out)


def _complete(buf: bytes) -> bool:
    """已收到完整响应（不必等对端关闭）。"""
    head, sep, body = buf.partition(b"\r\n\r\n")
    if not sep:
        return False
    h = head.lower()
    if b"transfer-encoding: chunked" in h:
        return body.endswith(b"0\r\n\r\n")
    for ln in h.split(b"\r\n"):
        if ln.startswith(b"content-length:"):
            try:
                return len(body) >= int(ln.split(b":", 1)[1])
            except ValueError:
                return False
    if head.split(b" ", 2)[1:2] in ([b"204"], [b"304"]):
        return True
    return False


def pipe_request(pipe: str, method: str, path: str, secret: str, body: bytes | None = None) -> tuple[int, bytes]:
    req = [f"{method} {path} HTTP/1.1", "Host: localhost", "Connection: close", "Accept: application/json"]
    if secret:
        req.append(f"Authorization: Bearer {secret}")
    if body is not None:
        req.append("Content-Type: application/json")
        req.append(f"Content-Length: {len(body)}")
    data = ("\r\n".join(req) + "\r\n\r\n").encode("utf-8") + (body or b"")
    f = None
    for attempt in range(6):
        try:
            f = open(pipe, "r+b", buffering=0)
            break
        except OSError as e:
            if getattr(e, "winerror", 0) == 231 or e.errno == 16:  # ERROR_PIPE_BUSY
                time.sleep(0.05 * (attempt + 1))
                continue
            raise
    if f is None:
        raise ClashError("管道忙")
    buf = b""
    with f:
        f.write(data)
        while True:
            try:
                chunk = f.read(65536)
            except OSError:  # ERROR_BROKEN_PIPE = 对端关闭
                break
            if not chunk:
                break
            buf += chunk
            if _complete(buf):
                break
    status, _h, payload = _parse_response(buf)
    return status, payload


def find_pipe(configured: str = "") -> str:
    try:
        names = os.listdir(PIPE_DIR)
    except OSError:
        names = []
    if configured:
        base = configured.replace("/", "\\").split("\\")[-1]
        if base in names:
            return PIPE_DIR + base
    for n in names:
        if n.lower().startswith("verge-mihomo") and not n.lower().startswith("clash-verge-service"):
            return PIPE_DIR + n
    return ""


# ---------------- 系统代理 ----------------

def read_sysproxy() -> tuple[bool, str]:
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, INET_KEY) as k:
            en = winreg.QueryValueEx(k, "ProxyEnable")[0]
            try:
                srv = winreg.QueryValueEx(k, "ProxyServer")[0]
            except OSError:
                srv = ""
        return bool(en), str(srv or "")
    except OSError:
        return False, ""


def write_sysproxy(enable: bool, port: int):
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, INET_KEY, 0, winreg.KEY_SET_VALUE) as k:
        winreg.SetValueEx(k, "ProxyEnable", 0, winreg.REG_DWORD, 1 if enable else 0)
        if enable:
            winreg.SetValueEx(k, "ProxyServer", 0, winreg.REG_SZ, f"127.0.0.1:{int(port)}")
    wininet = ctypes.WinDLL("wininet")
    wininet.InternetSetOptionW.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_void_p, ctypes.c_uint32]
    wininet.InternetSetOptionW(None, 39, None, 0)  # INTERNET_OPTION_SETTINGS_CHANGED
    wininet.InternetSetOptionW(None, 37, None, 0)  # INTERNET_OPTION_REFRESH


# ---------------- service ----------------

class ClashService(QtCore.QObject):
    updated = QtCore.Signal(dict)

    def __init__(self, parent=None):
        super().__init__(parent)
        ui(lambda: None)  # 确保 bg 回调 invoker 在主线程创建
        self._secret = ""
        self._controller = ""
        self._pipe_cfg = ""
        self._transport: str = ""   # 'http' | 'pipe' | ''
        self._pipe = ""
        self._client = ""            # 显示名：Clash Verge / Mihomo Party / v2rayN ...
        self._port = 0               # 系统代理要写的本地端口
        self._http = httpx.Client(timeout=httpx.Timeout(3.0, connect=0.6), trust_env=False)
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self._wake = threading.Event()
        self._thread: threading.Thread | None = None
        self._last_totals: tuple[float, int, int] | None = None
        self._last_proxies_t = 0.0
        self._proxy_info: dict = {"group": "", "node": "", "nodes": [], "delay": None}
        self._procs_cache: tuple[float, set[str]] = (0.0, set())
        self.last: dict = {}

    # ---------- lifecycle ----------
    def start(self):
        if self._thread and self._thread.is_alive():
            return
        self._stop.clear()
        self._thread = threading.Thread(target=self._loop, name="wisland-clash", daemon=True)
        self._thread.start()

    def stop(self):
        self._stop.set()
        self._wake.set()

    # ---------- config / transport ----------
    def _read_yaml(self, path: str) -> dict:
        try:
            import yaml
            with open(path, encoding="utf-8") as f:
                return yaml.safe_load(f) or {}
        except Exception:  # noqa: BLE001
            return {}

    def _config_dirs(self):
        """给个顺序：用户手填的目录 → 各客户端默认目录。"""
        out = []
        custom = expand(cfg.get("clash.config_dir") or "")
        if custom:
            out.append((custom, "Mihomo"))
        for name, _exe, dirs, _files, _ports in CLIENTS:
            for d in dirs:
                out.append((_expand(d), name))
        return out

    def _load_config(self):
        self._client = self._client or ""
        for d, who in self._config_dirs():
            if not d or not os.path.isdir(d):
                continue
            for name in ("config.yaml", "clash-verge.yaml", "verge.yaml", "config.yml"):
                p = os.path.join(d, name)
                if not os.path.exists(p):
                    continue
                c = self._read_yaml(p)
                if not c:
                    continue
                self._secret = str(c.get("secret") or self._secret)
                ctrl = str(c.get("external-controller") or "")
                if ctrl:
                    self._controller = ctrl
                    self._client = self._client or who
                self._pipe_cfg = str(c.get("external-controller-pipe") or "")
                port = c.get("mixed-port") or c.get("port")
                if port:
                    try:
                        self._port = int(port)
                    except (TypeError, ValueError):
                        pass
                if ctrl or self._pipe_cfg:
                    return

    def _procs(self) -> set[str]:
        now = time.monotonic()
        t, names = self._procs_cache
        if now - t < 8.0:
            return names
        names = running_exes()
        self._procs_cache = (now, names)
        return names

    def _detect(self):
        self._load_config()
        self._transport = ""
        # 1) 配置文件里写的 external-controller
        if self._controller:
            host = self._controller
            if host.startswith(":"):
                host = "127.0.0.1" + host
            host = host.replace("0.0.0.0", "127.0.0.1")
            try:
                r = self._http.get(f"http://{host}/version", headers=self._auth(),
                                   timeout=httpx.Timeout(0.8, connect=0.5))
                if r.status_code < 500:
                    self._controller = host
                    self._transport = "http"
                    self._client = self._client or "Mihomo"
                    return
            except Exception:  # noqa: BLE001
                pass
        # 2) 命名管道（Verge 系走这条最快，不必先扫端口）
        self._pipe = find_pipe(self._pipe_cfg)
        if self._pipe:
            self._transport = "pipe"
            self._client = self._client or "Clash Verge"
            self._resolve_name()
            return
        # 3) 常见端口扫一遍（各家默认端口不同，用户也可能改过）；15 秒内不重复扫，免得空转
        now = time.monotonic()
        do_scan = now - getattr(self, "_scan_t", 0.0) > 15.0
        if do_scan:
            self._scan_t = now
            ports = list(COMMON_PORTS)
            for _name, _exe, _dirs, _files, ps in CLIENTS:
                ports = list(dict.fromkeys(ports + list(ps)))
            for port in ports:
                host = f"127.0.0.1:{port}"
                try:
                    r = self._http.get(f"http://{host}/version", headers=self._auth(),
                                       timeout=httpx.Timeout(0.22, connect=0.18))
                    if r.status_code < 500:
                        self._controller = host
                        self._transport = "http"
                        self._client = self._client or "Mihomo"
                        self._resolve_name()
                        if not self._port:
                            self._port = port
                        return
                except Exception:  # noqa: BLE001
                    continue
        # 4) 没有 API 的客户端：v2rayN 只能给系统代理开关
        names = self._procs()
        if any(n in names for n in V2RAYN_EXES):
            self._transport = "v2rayn"
            self._client = "v2rayN"
            self._port = int(cfg.get("clash.v2rayn_port") or 10809)

    def _resolve_name(self):
        """名字以「正在跑的进程」为准：配置文件里的目录名可能是通用的 Mihomo。"""
        who = self._guess_client()
        if who != "Mihomo 内核":
            self._client = who

    def _guess_client(self) -> str:
        names = self._procs()
        for who, exe, _dirs, _files, _ports in CLIENTS:
            if exe in names:
                return who
        for who, exe, _dirs, _files, _ports in CLIENTS:
            if exe.split(".")[0] in {n.split(".")[0] for n in names}:
                return who
        return "Mihomo 内核"

    def _auth(self) -> dict:
        return {"Authorization": f"Bearer {self._secret}"} if self._secret else {}

    def _request(self, method: str, path: str, payload=None, timeout: float = 3.0):
        """返回解析后的 JSON（或 None）。失败抛异常。"""
        with self._lock:
            if not self._transport:
                self._detect()
            transport = self._transport
        if not transport:
            raise ClashError("代理客户端未运行")
        if transport == "v2rayn":
            raise ClashError("该客户端没有控制接口")
        body = json.dumps(payload).encode("utf-8") if payload is not None else None
        try:
            if transport == "http":
                r = self._http.request(method, f"http://{self._controller}{path}", content=body,
                                       headers={**self._auth(), "Content-Type": "application/json"},
                                       timeout=httpx.Timeout(timeout, connect=0.6))
                status, data = r.status_code, r.content
            else:
                status, data = pipe_request(self._pipe, method, path, self._secret, body)
        except (OSError, httpx.TransportError, ClashError):
            with self._lock:
                self._transport = ""  # 下次重新探测
            raise
        if status == 401:
            with self._lock:
                self._transport = ""
            raise ClashError("鉴权失败（secret）")
        if status >= 400:
            msg = ""
            try:
                msg = json.loads(data).get("message", "")
            except Exception:  # noqa: BLE001
                pass
            raise ClashError(f"HTTP {status} {msg}".strip())
        if not data:
            return None
        try:
            return json.loads(data)
        except ValueError:
            return None

    # ---------- polling ----------
    def _loop(self):
        while not self._stop.is_set():
            t0 = time.monotonic()
            try:
                d = self._poll()
            except Exception as e:  # noqa: BLE001
                en, srv = read_sysproxy()
                self._last_totals = None
                down_err = isinstance(e, (FileNotFoundError, httpx.ConnectError)) or "未运行" in str(e)
                # 没有控制 API 的客户端（v2rayN）：有进程在跑就只报系统代理状态
                try:
                    extra = self._fallback(en)
                except Exception:  # noqa: BLE001
                    extra = None
                if extra is not None:
                    d = extra
                else:
                    name = self._client or "代理客户端"
                    d = {"ok": False, "error": f"{name} 未运行" if down_err else f"{name} 连接失败：{str(e)[:60]}",
                         "running": False, "client": self._client, "caps": _caps(False),
                         "mode": "", "tun": False, "up": 0, "down": 0, "conns": 0,
                         "group": "", "node": "", "nodes": [], "delay": None, "sysproxy": en,
                         "srv": srv, "transport": ""}
            self.last = d
            self.updated.emit(d)
            wait = (1.0 if d.get("ok") else 3.0) - (time.monotonic() - t0)
            self._wake.wait(max(0.05, wait))
            self._wake.clear()

    def _fallback(self, sysproxy: bool):
        """API 不可用时的降级态：认进程，能控的只有系统代理。"""
        names = self._procs()
        for who, exe, _dirs, _files, _ports in CLIENTS:
            if exe in names or exe.split(".")[0] in {n.split(".")[0] for n in names}:
                return {"ok": True, "error": "", "running": True, "client": who, "caps": _caps(False),
                        "mode": "", "tun": False, "up": 0, "down": 0, "conns": 0,
                        "group": "", "node": "", "nodes": [], "delay": None,
                        "sysproxy": sysproxy, "transport": "proc"}
        if any(n in names for n in V2RAYN_EXES):
            return {"ok": True, "error": "", "running": True, "client": "v2rayN", "caps": _caps(False),
                    "mode": "", "tun": False, "up": 0, "down": 0, "conns": 0,
                    "group": "", "node": "", "nodes": [], "delay": None,
                    "sysproxy": sysproxy, "transport": "v2rayn"}
        return None

    def _poll(self) -> dict:
        conf = self._request("GET", "/configs") or {}
        mode = str(conf.get("mode") or "").lower()
        tun = bool((conf.get("tun") or {}).get("enable"))
        conn = self._request("GET", "/connections") or {}
        now = time.monotonic()
        upt, dnt = int(conn.get("uploadTotal") or 0), int(conn.get("downloadTotal") or 0)
        up = down = 0.0
        if self._last_totals:
            t, u0, d0 = self._last_totals
            dt = max(0.2, now - t)
            if upt >= u0 and dnt >= d0:
                up, down = (upt - u0) / dt, (dnt - d0) / dt
        self._last_totals = (now, upt, dnt)
        if time.time() - self._last_proxies_t > 5 or self._proxy_info.get("_mode") != mode:
            try:
                self._proxy_info = self._proxies(mode)
                self._proxy_info["_mode"] = mode
                self._last_proxies_t = time.time()
            except Exception:  # noqa: BLE001
                pass
        en, srv = read_sysproxy()
        pi = self._proxy_info
        return {"ok": True, "error": "", "running": True, "client": self._client or "Mihomo",
                "caps": _caps(True), "mode": mode, "tun": tun,
                "up": up, "down": down, "conns": len(conn.get("connections") or []),
                "group": pi.get("group", ""), "node": pi.get("node", ""), "nodes": list(pi.get("nodes", [])),
                "delay": pi.get("delay"), "sysproxy": en, "srv": srv, "transport": self._transport}

    @staticmethod
    def _last_delay(proxies: dict, name: str, depth: int = 0):
        p = proxies.get(name) or {}
        hist = p.get("history") or []
        if hist:
            dl = hist[-1].get("delay")
            if dl:
                return int(dl)
            if p.get("type") not in GROUP_TYPES:
                return None
        if p.get("now") and depth < 4:
            return ClashService._last_delay(proxies, p["now"], depth + 1)
        return None

    def _proxies(self, mode: str) -> dict:
        data = (self._request("GET", "/proxies") or {}).get("proxies") or {}
        glob = data.get("GLOBAL") or {}
        group = ""
        if mode == "global" and glob:
            group = "GLOBAL"
        else:
            order = list(glob.get("all") or []) or list(data.keys())
            for n in order:
                p = data.get(n) or {}
                if n not in SKIP_GROUPS and p.get("type") == "Selector":
                    group = n
                    break
        if not group:
            return {"group": "", "node": "", "nodes": [], "delay": None}
        g = data.get(group) or {}
        node = g.get("now") or ""
        return {"group": group, "node": node, "nodes": list(g.get("all") or []),
                "delay": self._last_delay(data, node) if node else None}

    def _after_change(self, _res=None):
        self._last_proxies_t = 0
        self._wake.set()

    # ---------- controls ----------
    def set_mode(self, mode: str):
        if mode not in ("rule", "global", "direct"):
            return
        run_bg(self._request, "PATCH", "/configs", {"mode": mode}, on_done=self._after_change)

    def select(self, group: str, name: str):
        run_bg(self._request, "PUT", "/proxies/" + quote(group, safe=""), {"name": name},
               on_done=self._after_change)

    def set_tun(self, enable: bool):
        run_bg(self._request, "PATCH", "/configs", {"tun": {"enable": bool(enable)}}, on_done=self._after_change)

    def test_delay(self, name: str, cb: Callable[[int | None], None]):
        """测速 -> cb(ms 或 None)（主线程回调）。"""
        def work():
            path = (f"/proxies/{quote(name, safe='')}/delay?timeout=3000&url={quote(DELAY_URL, safe='')}")
            try:
                d = self._request("GET", path, timeout=5.0) or {}
            except ClashError:
                return None
            dl = d.get("delay")
            return int(dl) if dl else None
        run_bg(work, on_done=lambda ms: (cb(ms), self._after_change()), on_error=lambda e: cb(None))

    def set_sysproxy(self, enable: bool):
        port = int(self._port or cfg.get("clash.proxy_port") or 7897)

        def work():
            write_sysproxy(enable, port)
        run_bg(work, on_done=self._after_change)

    def open_app(self):
        p = expand(cfg.get("clash.app") or "")
        if not p and self._client == "v2rayN":
            p = expand(cfg.get("clash.v2rayn_app") or "")
        if p:
            launch(p)

