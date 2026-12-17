# -*- coding: utf-8 -*-
"""浏览器 / 网盘下载进度监视。

两条互补的数据来源，不依赖任何浏览器扩展或客户端 API：

1. Chromium 系浏览器的 History 下载表（Edge / Chrome / 夸克 / Brave / 360 / QQ 浏览器 / Vivaldi / Opera）：
   只读复制数据库后查询 `downloads` 表，拿到文件名、已下载 / 总大小、状态。
   Edge、Chrome 的浏览器下载，以及夸克浏览器里的网盘下载都走这里。
2. 下载目录里的临时文件（迅雷 .td / .xltd、百度网盘 .baiduyun*.downloading / .bdpart、
   浏览器 .crdownload / .part / .download、BitComet .bc!）：
   轮询文件大小算速度；临时文件消失且出现成品文件时视为下载完成。

没在下载时返回 ok=False，控制页对应卡片自动隐藏。
"""
from __future__ import annotations

import json
import os
import re
import shutil
import sqlite3
import tempfile
import threading
import time
from pathlib import Path

from PySide6 import QtCore

from wisland.core.config import cfg

CHROME_EPOCH_OFFSET = 11644473600.0   # 1601-01-01 -> 1970-01-01（秒）

# 浏览器显示名 -> User Data 目录（%VAR% 会展开）
BROWSER_ROOTS = [
    ("Edge", r"%LOCALAPPDATA%\Microsoft\Edge\User Data"),
    ("Chrome", r"%LOCALAPPDATA%\Google\Chrome\User Data"),
    ("夸克", r"%LOCALAPPDATA%\Quark\User Data"),
    ("Brave", r"%LOCALAPPDATA%\BraveSoftware\Brave-Browser\User Data"),
    ("360", r"%LOCALAPPDATA%\360Chrome\Chrome\User Data"),
    ("360 极速", r"%LOCALAPPDATA%\360ChromeX\Chrome\User Data"),
    ("QQ浏览器", r"%LOCALAPPDATA%\Tencent\QQBrowser\User Data"),
    ("Vivaldi", r"%LOCALAPPDATA%\Vivaldi\User Data"),
    ("Opera", r"%APPDATA%\Opera Software\Opera Stable"),
]

# 长后缀放前面，匹配时统一转小写
PARTIAL_SUFFIXES = [
    (".baiduyun.p.downloading", "百度网盘"),
    (".baiduyun.downloading", "百度网盘"),
    (".bdpart", "百度网盘"),
    (".downloading", "网盘"),
    (".crdownload", "浏览器"),
    (".download", "浏览器"),
    (".part", "下载器"),
    (".xltd", "迅雷"),
    (".td", "迅雷"),
    (".bc!", "BT 下载"),
]

PAUSE_KEEP_S = 180.0


def _expand(path) -> str:
    return os.path.normpath(os.path.expandvars(os.path.expanduser(str(path or ""))))


def _norm(path) -> str:
    return os.path.normcase(os.path.normpath(str(path or "")))


def chromium_time(ts) -> float:
    """Chromium 的微秒时间戳（1601 起）转 Unix 秒。"""
    try:
        return float(ts or 0) / 1_000_000.0 - CHROME_EPOCH_OFFSET
    except (TypeError, ValueError):
        return 0.0


def partial_target(filename: str) -> tuple[str, str] | None:
    """临时下载文件名 -> (成品文件名, 来源显示名)；不是已知临时后缀则返回 None。"""
    if not filename:
        return None
    low = filename.lower()
    for suffix, source in PARTIAL_SUFFIXES:
        if low.endswith(suffix) and len(filename) > len(suffix):
            return filename[:-len(suffix)], source
    return None


def _windows_downloads_dir() -> str:
    """Windows「下载」已知文件夹（用户可能把下载目录挪到别的盘）。"""
    try:
        import winreg
        with winreg.OpenKey(
                winreg.HKEY_CURRENT_USER,
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders") as key:
            val, _ = winreg.QueryValueEx(key, "{374DE290-123F-4565-9164-39C4925E467B}")
        val = _expand(val)
        if os.path.isdir(val):
            return val
    except Exception:  # noqa: BLE001
        pass
    p = Path.home() / "Downloads"
    return str(p) if p.is_dir() else ""


def discover_history_files() -> list[tuple[str, str]]:
    """找出现有 Chromium 浏览器配置里的 History 文件，返回 [(浏览器名, 路径)]。"""
    found: list[tuple[str, str]] = []
    seen: set[str] = set()
    for label, raw in BROWSER_ROOTS:
        root = Path(_expand(raw))
        if not root.is_dir():
            continue
        candidates: list[tuple[str, Path]] = []
        direct = root / "History"
        if direct.is_file():                       # Opera 等直接放在根目录
            candidates.append((label, direct))
        default = root / "Default" / "History"
        if default.is_file():
            candidates.append((label, default))
        for prof in sorted(root.glob("Profile *")):
            hist = prof / "History"
            if hist.is_file():
                candidates.append((label, hist))
        for name, hist in candidates:
            key = _norm(hist)
            if key not in seen:
                seen.add(key)
                found.append((name, str(hist)))
    return found


def browser_default_dir(history_path: str) -> str:
    """从浏览器配置 Preferences 读默认下载目录。"""
    prefs = Path(history_path).with_name("Preferences")
    try:
        data = json.loads(prefs.read_text(encoding="utf-8", errors="ignore"))
    except (OSError, ValueError):
        return ""
    dl = data.get("download") if isinstance(data, dict) else None
    if isinstance(dl, dict):
        val = dl.get("default_directory")
        if isinstance(val, str) and val.strip():
            return _expand(val)
    return ""


def _companion_total(path: Path) -> int:
    """迅雷 .td/.xltd 旁边的 .cfg 若带总大小（JSON 或文本），拿来算百分比。"""
    cfg_path = Path(str(path) + ".cfg")
    try:
        if not cfg_path.is_file() or cfg_path.stat().st_size > 1024 * 1024:
            return 0
        raw = cfg_path.read_bytes()[:131072]
    except OSError:
        return 0
    text = raw.decode("utf-8", errors="ignore")
    total = 0
    try:
        data = json.loads(text)
        if isinstance(data, dict):
            for key in ("total_length", "totalLength", "total_size", "totalSize",
                        "file_size", "fileSize", "filesize", "size", "length"):
                val = data.get(key)
                if isinstance(val, (int, float)) and val > 0:
                    total = int(val)
                    break
    except (ValueError, TypeError):
        pass
    if not total:
        m = re.search(
            r'["\']?(?:total_?length|total_?size|file_?size|filesize|total_?bytes)["\']?\s*[:=]\s*["\']?(\d+)',
            text, re.IGNORECASE)
        if m:
            try:
                total = int(m.group(1))
            except ValueError:
                total = 0
    return total if 0 < total <= 50 * 1024 ** 4 else 0


def read_chromium_downloads(history_path: str, browser: str, now: float,
                            keep_done_s: float = 5.0) -> list[dict]:
    """只读复制 History 并解析下载任务（state=0 进行中；state=1 且刚完成）。"""
    tmp = ""
    con = None
    db_path = ""
    try:
        try:
            fd, tmp = tempfile.mkstemp(prefix="wisland-hist-", suffix=".db")
            os.close(fd)
            shutil.copyfile(history_path, tmp)
            db_path = tmp
        except OSError:
            db_path = history_path             # 复制被占用时退回直接只读打开
        immutable = "&immutable=1" if db_path == history_path else ""
        con = sqlite3.connect(f"{Path(db_path).as_uri()}?mode=ro{immutable}", uri=True)
        con.row_factory = sqlite3.Row
        tables = {r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        if "downloads" not in tables:
            return []
        cols = {r[1] for r in con.execute("PRAGMA table_info(downloads)")}
        guid_sql = "guid" if "guid" in cols else "''"
        cutoff_us = (now - max(0.0, keep_done_s) + CHROME_EPOCH_OFFSET) * 1_000_000.0
        rows = con.execute(
            f"""SELECT id, {guid_sql} AS guid, current_path, target_path, received_bytes,
                       total_bytes, state, start_time, end_time
                FROM downloads
                WHERE state = 0 OR (state = 1 AND end_time >= ?)
                ORDER BY start_time DESC LIMIT 60""",
            (cutoff_us,)).fetchall()
        out: list[dict] = []
        for row in rows:
            state = int(row["state"] or 0)
            start = chromium_time(row["start_time"])
            end = chromium_time(row["end_time"]) if row["end_time"] else 0.0
            target = str(row["target_path"] or "")
            current = str(row["current_path"] or "")
            if state == 0:
                recv = max(0, int(row["received_bytes"] or 0))
                total = int(row["total_bytes"] or 0)
                if total <= 0 and current and os.path.exists(current):
                    try:
                        recv = max(recv, os.path.getsize(current))
                    except OSError:
                        pass
                if now - start > 7 * 86400 and recv == 0:
                    continue                        # 很久以前留下的僵死记录
                path = target or current
                if not path:
                    continue
                name = os.path.basename(target or current)
                if not target and name:
                    info = partial_target(name)
                    if info:
                        name = info[0]
                if not name:
                    continue
                pct = None
                if total > 0:
                    pct = max(0.0, min(100.0, recv * 100.0 / total))
                out.append({
                    "id": f"browser:{browser}:{_norm(history_path)}:{row['guid'] or row['id']}:{int(row['start_time'] or 0)}",
                    "source": "browser", "app": browser, "name": name,
                    "path": path, "current_path": current or path,
                    "received": recv, "total": total, "percent": pct,
                    "state": "downloading", "speed": 0.0,
                    "folder": os.path.dirname(path), "started": start, "ended": 0.0,
                })
            elif state == 1:
                if end <= 0 or now - end > keep_done_s or end > now + 5:
                    continue
                path = target or current
                if not path:
                    continue
                name = os.path.basename(path)
                if not name:
                    continue
                size = int(row["received_bytes"] or 0) or int(row["total_bytes"] or 0)
                out.append({
                    "id": f"browser:{browser}:{_norm(history_path)}:{row['guid'] or row['id']}:{int(row['start_time'] or 0)}",
                    "source": "browser", "app": browser, "name": name,
                    "path": path, "current_path": current or path,
                    "received": max(0, size), "total": max(0, size), "percent": 100.0,
                    "state": "completed", "speed": 0.0,
                    "folder": os.path.dirname(path), "started": start, "ended": end,
                })
        return out
    except (OSError, sqlite3.Error, ValueError):
        return []
    finally:
        if con is not None:
            try:
                con.close()
            except Exception:  # noqa: BLE001
                pass
        if tmp:
            try:
                os.unlink(tmp)
            except OSError:
                pass


def _iter_download_files(root: Path, max_depth: int = 2, limit: int = 3000):
    """浅层遍历下载目录（避免全盘/深层大目录扫描卡顿）。"""
    stack: list[tuple[Path, int]] = [(root, 0)]
    count = 0
    while stack and count < limit:
        folder, depth = stack.pop()
        try:
            entries = list(os.scandir(folder))
        except OSError:
            continue
        for entry in entries:
            try:
                if entry.is_dir(follow_symlinks=False):
                    if depth < max_depth and not entry.name.startswith((".", "$")) \
                            and entry.name.lower() not in ("node_modules", "__pycache__"):
                        stack.append((Path(entry.path), depth + 1))
                elif entry.is_file(follow_symlinks=False):
                    yield Path(entry.path)
                    count += 1
                    if count >= limit:
                        return
            except OSError:
                continue


class DownloadMonitor(QtCore.QObject):
    """轮询浏览器 History 与下载目录临时文件，输出统一的下载任务列表。"""

    updated = QtCore.Signal(dict)
    finished = QtCore.Signal(dict)

    def __init__(self, parent=None, *, history_files=None, dirs=None):
        super().__init__(parent)
        self._stop = threading.Event()
        self._wake = threading.Event()
        self._thread: threading.Thread | None = None
        self._custom_histories = [(str(b), str(p)) for b, p in history_files] if history_files is not None else None
        self._custom_dirs = [str(p) for p in dirs] if dirs is not None else None
        self._disc_hist: list[tuple[str, str]] = []
        self._disc_dirs: list[str] = []
        self._disc_at = -1e9
        self._hist_cache: dict[str, tuple[tuple[int, int], list[dict]]] = {}
        self._speed_hist: dict[str, list[tuple[float, int]]] = {}
        self._partials: dict[str, dict] = {}
        self._recent_done: dict[str, tuple[float, dict]] = {}
        self._seen_done: set[str] = set()
        self._prev_active: set[str] = set()
        self.last: dict = {"ok": False, "tasks": [], "count": 0, "down": 0.0}

    # ---------- lifecycle ----------
    def start(self):
        if self._thread and self._thread.is_alive():
            return
        self._stop.clear()
        self._thread = threading.Thread(target=self._loop, name="wisland-downloads", daemon=True)
        self._thread.start()

    def stop(self):
        self._stop.set()
        self._wake.set()

    def _loop(self):
        while not self._stop.is_set():
            t0 = time.monotonic()
            try:
                d = self.poll_once()
            except Exception:  # noqa: BLE001
                d = {"ok": False, "tasks": [], "count": 0, "down": 0.0}
            self.last = d
            self.updated.emit(d)
            interval = max(0.5, float(cfg.get("downloads.interval_ms", 1000) or 1000) / 1000.0)
            tasks = d.get("tasks") or []
            if not any(t.get("state") != "completed" for t in tasks):
                # 没有进行中的下载时降低扫描频率，避免每秒递归扫描下载目录抢占磁盘 / CPU
                interval = max(interval, 2.0)
            self._wake.wait(max(0.2, interval - (time.monotonic() - t0)))
            self._wake.clear()

    # ---------- discovery ----------
    def _histories(self, mono: float) -> list[tuple[str, str]]:
        if self._custom_histories is not None:
            return self._custom_histories
        self._discover(mono)
        return self._disc_hist

    def _discover(self, mono: float):
        if mono - self._disc_at < 30.0:
            return
        hist = discover_history_files()
        dirs: list[str] = []
        kd = _windows_downloads_dir()
        if kd:
            dirs.append(kd)
        home = Path.home()
        for name in ("Downloads", "下载"):
            p = home / name
            if p.is_dir():
                dirs.append(str(p))
        for _, path in hist:
            d = browser_default_dir(path)
            if d and os.path.isdir(d):
                dirs.append(d)
        self._disc_hist, self._disc_dirs, self._disc_at = hist, dirs, mono

    def _dirs(self, mono: float) -> list[Path]:
        if self._custom_dirs is not None:
            raw = self._custom_dirs
        else:
            self._discover(mono)
            raw = list(self._disc_dirs) + [d for d in (cfg.get("downloads.dirs") or []) if isinstance(d, str)]
        out: list[Path] = []
        seen: set[str] = set()
        for item in raw:
            d = _expand(item)
            if not d or not os.path.isdir(d):
                continue
            key = _norm(d)
            if key not in seen:
                seen.add(key)
                out.append(Path(d))
        return out

    # ---------- browser History ----------
    def _history_rows(self, browser: str, path: str, now: float, keep_done_s: float) -> list[dict]:
        try:
            st = os.stat(path)
            sig = (st.st_mtime_ns, st.st_size)
        except OSError:
            self._hist_cache.pop(path, None)
            return []
        cached = self._hist_cache.get(path)
        if cached is not None and cached[0] == sig:
            rows = [dict(r) for r in cached[1]]
        else:
            rows = read_chromium_downloads(path, browser, now, keep_done_s)
            self._hist_cache[path] = (sig, rows)
        return [r for r in rows if r["state"] != "completed"
                or (r.get("ended") and now - r["ended"] <= keep_done_s)]

    # ---------- speed ----------
    def _speed_for(self, key: str, received: int, mono: float) -> float:
        hist = self._speed_hist.get(key)
        if hist is None:
            hist = []
            self._speed_hist[key] = hist
        if hist and received < hist[-1][1]:
            hist.clear()
        if not hist or hist[-1][0] != mono:
            hist.append((mono, int(received)))
        while len(hist) > 2 and mono - hist[0][0] > 5.0:
            hist.pop(0)
        if len(hist) > 40:
            del hist[:-40]
        if len(hist) < 2:
            return 0.0
        dt = hist[-1][0] - hist[0][0]
        dr = hist[-1][1] - hist[0][1]
        if dt < 0.2 or dr <= 0:
            return 0.0
        return dr / dt

    # ---------- partial files ----------
    def _scan_partials(self, now: float, mono: float, dirs: list[Path],
                       browser_paths: set[str]) -> tuple[list[dict], list[dict]]:
        stale_s = max(3.0, float(cfg.get("downloads.stale_s", 20) or 20))
        tasks: list[dict] = []
        finished: list[dict] = []
        seen: set[str] = set()
        for root in dirs:
            for fp in _iter_download_files(root):
                info = partial_target(fp.name)
                if not info:
                    continue
                target_name, source = info
                key = _norm(fp)
                if key in seen:
                    continue
                seen.add(key)
                target = str(fp.with_name(target_name))
                if _norm(target) in browser_paths:
                    self._partials.pop(key, None)   # 浏览器 History 已经在显示它
                    continue
                try:
                    st = fp.stat()
                except OSError:
                    continue
                size = int(st.st_size)
                mtime_recent = (now - st.st_mtime) <= stale_s
                prev = self._partials.get(key)
                if prev is None and not mtime_recent:
                    continue                      # 旧残留临时文件，不打扰
                if prev is None:
                    first_seen = mono
                    last_active = mono
                else:
                    first_seen = prev["first_seen"]
                    last_active = mono if (size != prev["size"] or mtime_recent) else prev["last_active"]
                idle = mono - last_active
                if idle > PAUSE_KEEP_S:
                    self._partials.pop(key, None)
                    self._speed_hist.pop(f"partial:{key}", None)
                    continue
                online = mtime_recent or idle <= 3.0
                state = "downloading" if online else "paused"
                speed = self._speed_for(f"partial:{key}", size, mono) if online else 0.0
                if not online:
                    self._speed_hist.pop(f"partial:{key}", None)
                total = _companion_total(fp)
                if total and total >= size:
                    pct = max(0.0, min(100.0, size * 100.0 / total))
                else:
                    total, pct = 0, None
                self._partials[key] = {
                    "size": size, "mtime": st.st_mtime, "first_seen": first_seen,
                    "last_active": last_active, "target_path": target,
                    "source": source, "path": str(fp),
                }
                tasks.append({
                    "id": f"partial:{key}", "source": "partial", "app": source,
                    "name": target_name, "path": target, "current_path": str(fp),
                    "received": size, "total": total, "percent": pct,
                    "state": state, "speed": speed, "folder": str(fp.parent),
                    "started": first_seen, "ended": 0.0,
                })

        # 临时文件消失 -> 有成品文件就当作下载完成
        for key, prev in list(self._partials.items()):
            if key in seen:
                continue
            if os.path.exists(prev["path"]):
                continue                          # 本轮没扫到（目录读取失败），保留
            self._partials.pop(key, None)
            self._speed_hist.pop(f"partial:{key}", None)
            target = prev["target_path"]
            if _norm(target) in browser_paths:
                continue                          # 浏览器 History 会负责完成提示
            try:
                st = os.stat(target)
            except OSError:
                continue
            if st.st_size <= 0 or now - st.st_mtime > 15.0:
                continue
            task = {
                "id": f"partial-done:{key}:{int(st.st_mtime)}", "source": "partial",
                "app": prev["source"], "name": os.path.basename(target),
                "path": target, "current_path": target,
                "received": int(st.st_size), "total": int(st.st_size), "percent": 100.0,
                "state": "completed", "speed": 0.0, "folder": str(Path(target).parent),
                "started": prev["first_seen"], "ended": now,
            }
            if task["id"] not in self._recent_done:
                self._recent_done[task["id"]] = (mono, task)
                finished.append(task)
        return tasks, finished

    # ---------- polling ----------
    def poll_once(self, now: float | None = None, mono: float | None = None) -> dict:
        now = time.time() if now is None else float(now)
        mono = time.monotonic() if mono is None else float(mono)
        empty = {"ok": False, "tasks": [], "count": 0, "down": 0.0}
        if not cfg.get("downloads.enabled", True):
            self.last = empty
            return empty
        keep_done_s = max(0.0, float(cfg.get("downloads.done_keep_s", 5) or 0))

        histories = self._histories(mono)
        browser_tasks: list[dict] = []
        for browser, path in histories:
            browser_tasks.extend(self._history_rows(browser, path, now, keep_done_s))

        active_ids: set[str] = set()
        finished_events: list[dict] = []
        for task in browser_tasks:
            if task["state"] == "downloading":
                # History 的 received_bytes 可能几秒才落一次盘；临时文件大小是实时的，取较大值
                cur = task.get("current_path") or ""
                if cur and cur != task.get("path") and os.path.exists(cur):
                    try:
                        size = int(os.path.getsize(cur))
                        if size > int(task.get("received") or 0):
                            task["received"] = size
                            total = int(task.get("total") or 0)
                            if total > 0:
                                task["percent"] = max(0.0, min(100.0, size * 100.0 / total))
                    except OSError:
                        pass
                task["speed"] = self._speed_for(task["id"], task["received"], mono)
                active_ids.add(task["id"])
            else:
                task["speed"] = 0.0
                if task["id"] not in self._seen_done:
                    self._seen_done.add(task["id"])
                    if task["id"] in self._prev_active:
                        finished_events.append(dict(task))

        browser_paths = {_norm(t["path"]) for t in browser_tasks if t.get("path")}
        browser_paths |= {_norm(t.get("current_path")) for t in browser_tasks if t.get("current_path")}
        partial_tasks, partial_finished = self._scan_partials(now, mono, self._dirs(mono), browser_paths)
        finished_events.extend(partial_finished)
        for task in partial_tasks:
            if task["state"] == "downloading":
                active_ids.add(task["id"])

        # 保留刚完成的网盘/下载器任务几秒
        for key, (added, task) in list(self._recent_done.items()):
            if mono - added > keep_done_s:
                self._recent_done.pop(key, None)

        active = [t for t in browser_tasks if t["state"] == "downloading"]
        active.sort(key=lambda t: -(t.get("started") or 0))
        partial_active = sorted(partial_tasks, key=lambda t: -(t.get("started") or 0))
        completed = [t for t in browser_tasks if t["state"] == "completed"]
        completed += [dict(task) for _, task in self._recent_done.values()]

        tasks = active + partial_active + completed[:6]
        for key in list(self._speed_hist):
            if key not in active_ids:
                self._speed_hist.pop(key, None)
        self._prev_active = active_ids

        count = sum(1 for t in tasks if t["state"] in ("downloading", "paused"))
        down = sum(float(t.get("speed") or 0.0) for t in tasks if t["state"] == "downloading")
        result = {"ok": bool(tasks), "tasks": tasks, "count": count, "down": down}
        self.last = result
        for ev in finished_events:
            try:
                self.finished.emit(ev)
            except Exception:  # noqa: BLE001
                pass
        return result