# -*- coding: utf-8 -*-
"""下载器联动：qBittorrent Web API / Aria2 JSON-RPC。

只做几件真正有用的事：读速度、读任务数、暂停/继续全部任务、打开 Web UI。
没装/没开就静默（updated 里 ok=False），控制页对应卡片自动隐藏。
"""
from __future__ import annotations

import json
import os
import threading
import time

import httpx
from PySide6 import QtCore

from wisland.core.bg import run_bg
from wisland.core.config import cfg

QB_URL = "http://127.0.0.1:8080"
ARIA2_URL = "http://127.0.0.1:6800/jsonrpc"


class TorrentLink(QtCore.QObject):
    updated = QtCore.Signal(dict)

    def __init__(self, parent=None):
        super().__init__(parent)
        self._stop = threading.Event()
        self._wake = threading.Event()
        self._thread: threading.Thread | None = None
        self._kind = ""
        self._paused = False
        self._qb = httpx.Client(timeout=httpx.Timeout(2.0, connect=0.5), trust_env=False,
                                base_url=cfg.get("torrent.qb_url") or QB_URL)
        self._aria = httpx.Client(timeout=httpx.Timeout(2.0, connect=0.5), trust_env=False)
        self.last: dict = {"ok": False}

    # ---------- lifecycle ----------
    def start(self):
        if self._thread and self._thread.is_alive():
            return
        self._stop.clear()
        self._thread = threading.Thread(target=self._loop, name="wisland-torrent", daemon=True)
        self._thread.start()

    def stop(self):
        self._stop.set()
        self._wake.set()

    # ---------- qBittorrent ----------
    def _qb_login(self) -> bool:
        try:
            r = self._qb.post("/api/v2/auth/login",
                              data={"username": cfg.get("torrent.qb_user") or "admin",
                                    "password": cfg.get("torrent.qb_pass") or "adminadmin"})
            return r.status_code == 200 and "Ok" in r.text
        except Exception:  # noqa: BLE001
            return False

    def _qb_poll(self) -> dict:
        if not self._qb_login():
            raise RuntimeError("qBittorrent 未响应")
        t = self._qb.get("/api/v2/transfer/info").json()
        info = self._qb.get("/api/v2/torrents/info").json()
        down = [x for x in info if x.get("state") in ("downloading", "stalledDL", "metaDL", "queuedDL")]
        tasks = []
        for x in down:
            name = str(x.get("name") or "")
            total = int(x.get("total_size") or x.get("size") or 0)
            prog = float(x.get("progress") or 0)
            recv = int(total * prog) if total > 0 and prog > 0 else int(x.get("downloaded") or 0)
            save = str(x.get("save_path") or "")
            content = str(x.get("content_path") or "")
            path = content or (os.path.join(save, name) if save and name else "")
            state = "paused" if x.get("state") in ("pausedDL", "stoppedDL") else "downloading"
            pct = max(0.0, min(100.0, prog * 100.0)) if total > 0 or prog > 0 else None
            if pct is None and total > 0:
                pct = max(0.0, min(100.0, recv * 100.0 / total))
            tasks.append({
                "id": f"qb:{x.get('hash') or name}", "source": "torrent", "app": "qBittorrent",
                "name": name or "qBittorrent 任务", "path": path, "current_path": path,
                "received": recv, "total": total, "percent": pct,
                "state": state, "speed": float(x.get("dlspeed") or 0),
                "folder": os.path.dirname(path) or save, "started": float(x.get("added_on") or 0),
                "ended": 0.0,
            })
        tasks.sort(key=lambda x: -x["speed"])
        return {"ok": True, "app": "qBittorrent", "kind": "qb",
                "down": float(t.get("dl_info_speed") or 0), "up": float(t.get("up_info_speed") or 0),
                "count": len(info), "active": len(down), "tasks": tasks[:12]}

    # ---------- Aria2 ----------
    def _aria_call(self, method: str, params=None):
        url = cfg.get("torrent.aria2_url") or ARIA2_URL
        payload = {"jsonrpc": "2.0", "id": "wisland", "method": method}
        if params:
            payload["params"] = params
        r = self._aria.post(url, content=json.dumps(payload),
                            headers={"Content-Type": "application/json"})
        d = r.json()
        if "error" in d:
            raise RuntimeError(d["error"].get("message") or "aria2 错误")
        return d.get("result")

    def _aria_params(self):
        tok = cfg.get("torrent.aria2_token") or ""
        return [f"token:{tok}"] if tok else []

    def _aria_poll(self) -> dict:
        params = self._aria_params()
        st = self._aria_call("aria2.getGlobalStat", params) or {}
        tasks = []
        try:
            keys = ["gid", "totalLength", "completedLength", "downloadSpeed", "files", "bittorrent"]
            active = self._aria_call("aria2.tellActive", params + [keys]) or []
            for x in active:
                files = x.get("files") or []
                path = ""
                for f in files:
                    if isinstance(f, dict) and f.get("path"):
                        path = str(f["path"])
                        break
                name = os.path.basename(path.rstrip("/\\"))
                if not name:
                    bt = x.get("bittorrent") or {}
                    name = str((bt.get("info") or {}).get("name") or x.get("gid") or "Aria2 任务")
                total = int(x.get("totalLength") or 0)
                recv = int(x.get("completedLength") or 0)
                pct = max(0.0, min(100.0, recv * 100.0 / total)) if total > 0 else None
                tasks.append({
                    "id": f"aria2:{x.get('gid') or name}", "source": "torrent", "app": "Aria2",
                    "name": name, "path": path, "current_path": path,
                    "received": recv, "total": total, "percent": pct,
                    "state": "downloading", "speed": float(x.get("downloadSpeed") or 0),
                    "folder": os.path.dirname(path) if path else "", "started": 0.0, "ended": 0.0,
                })
        except Exception:  # noqa: BLE001
            tasks = []
        tasks.sort(key=lambda x: -x["speed"])
        return {"ok": True, "app": "Aria2", "kind": "aria2",
                "down": float(st.get("downloadSpeed") or 0), "up": float(st.get("uploadSpeed") or 0),
                "count": int(st.get("numStoppedTotal") or 0) + int(st.get("numActive") or 0),
                "active": int(st.get("numActive") or 0), "tasks": tasks[:12]}

    # ---------- polling ----------
    def _poll(self) -> dict:
        if self._kind in ("", "qb"):
            try:
                d = self._qb_poll()
                self._kind = "qb"
                return d
            except Exception:  # noqa: BLE001
                if self._kind == "qb":
                    self._kind = ""
        if self._kind in ("", "aria2"):
            try:
                d = self._aria_poll()
                self._kind = "aria2"
                return d
            except Exception:  # noqa: BLE001
                if self._kind == "aria2":
                    self._kind = ""
        return {"ok": False, "app": "", "kind": "", "down": 0, "up": 0, "count": 0, "active": 0}

    def _loop(self):
        while not self._stop.is_set():
            t0 = time.monotonic()
            try:
                d = self._poll()
            except Exception:  # noqa: BLE001
                d = {"ok": False, "app": "", "kind": "", "down": 0, "up": 0, "count": 0, "active": 0}
            d["paused"] = self._paused
            self.last = d
            self.updated.emit(d)
            self._wake.wait(max(0.5, 2.0 - (time.monotonic() - t0)))
            self._wake.clear()

    # ---------- controls ----------
    def toggle_pause(self, pause: bool):
        self._paused = bool(pause)

        def work():
            if self._kind == "aria2":
                self._aria_call("aria2.pauseAll" if pause else "aria2.unpauseAll", self._aria_params())
            else:
                self._qb.post("/api/v2/torrents/pause" if pause else "/api/v2/torrents/resume")
        run_bg(work, on_done=lambda _r=None: self._wake.set(), on_error=lambda _e=None: None)

    def open_ui(self):
        from wisland.core.bg import launch
        url = (cfg.get("torrent.aria2_url") if self._kind == "aria2" else cfg.get("torrent.qb_url")) or ""
        if url:
            launch(url.split("/jsonrpc")[0])