# -*- coding: utf-8 -*-
"""暂存文件拖出后的本地复制进度监视（Windows）。

拖到资源管理器 / 桌面后，Explorer 会按原文件名在目标目录创建副本。这里解析
落点对应的文件夹，轮询目标文件（或文件夹递归大小）的增长，转换成与浏览器
下载一致的任务字典交给收起态 / 控制页复用进度条 UI。
"""
from __future__ import annotations

import ctypes
import os
import sys
import threading
import time
from typing import Callable

from PySide6 import QtCore

from wisland.core.config import cfg

IS_WIN = sys.platform == "win32"
GA_ROOT = 2

if IS_WIN:
    from ctypes import wintypes

    class _POINT(ctypes.Structure):
        _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]

    _u32 = ctypes.windll.user32
    _u32.WindowFromPoint.argtypes = [_POINT]
    _u32.WindowFromPoint.restype = wintypes.HWND
    _u32.GetAncestor.argtypes = [wintypes.HWND, ctypes.c_uint]
    _u32.GetAncestor.restype = wintypes.HWND
    _u32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    _u32.GetClassNameW.restype = ctypes.c_int
    _u32.IsWindowVisible.argtypes = [wintypes.HWND]
    _u32.IsWindowVisible.restype = wintypes.BOOL
    _u32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
    _u32.GetWindowRect.restype = wintypes.BOOL

    _shell32 = ctypes.windll.shell32
    _shell32.SHGetFolderPathW.argtypes = [wintypes.HWND, ctypes.c_int, wintypes.HANDLE,
                                          wintypes.DWORD, wintypes.LPWSTR]
    _shell32.SHGetFolderPathW.restype = ctypes.c_long


def _class_name(hwnd) -> str:
    if not hwnd:
        return ""
    buf = ctypes.create_unicode_buffer(128)
    try:
        _u32.GetClassNameW(hwnd, buf, 128)
    except Exception:  # noqa: BLE001
        return ""
    return buf.value


def _desktop_dir() -> str:
    if IS_WIN:
        try:
            buf = ctypes.create_unicode_buffer(520)
            if _shell32.SHGetFolderPathW(None, 0x0010, None, 0, buf) == 0 and buf.value:
                return os.path.normpath(buf.value)
        except Exception:  # noqa: BLE001
            pass
    p = os.path.join(os.path.expanduser("~"), "Desktop")
    return os.path.normpath(p)


def _url_to_path(url: str) -> str:
    if not url:
        return ""
    if url.lower().startswith("file:"):
        try:
            from PySide6 import QtCore
            path = QtCore.QUrl(url).toLocalFile()
        except Exception:  # noqa: BLE001
            path = ""
        if path:
            return os.path.normpath(path)
    return ""


def _rect_contains(rect, x: int, y: int) -> bool:
    return rect.left <= x < rect.right and rect.top <= y < rect.bottom


def resolve_drop_dir(pos) -> str:
    """屏幕上某个落点（QPoint / (x, y)）对应的资源管理器文件夹或桌面；解析不了返回空串。"""
    if not IS_WIN or pos is None:
        return ""
    try:
        x, y = (int(pos[0]), int(pos[1])) if isinstance(pos, (tuple, list)) else (int(pos.x()), int(pos.y()))
    except Exception:  # noqa: BLE001
        return ""
    try:
        hwnd = _u32.WindowFromPoint(_POINT(x, y))
        if not hwnd:
            return ""
        root = _u32.GetAncestor(hwnd, GA_ROOT) or hwnd
        root_cls = _class_name(root).lower()
        if root_cls in ("progman", "workerw"):
            # 桌面：Progman 或承载桌面图标列表的 WorkerW
            return _desktop_dir() if os.path.isdir(_desktop_dir()) else ""
        if root_cls not in ("cabinetwclass", "explorewclass"):
            return ""
        try:
            import comtypes.client
            sh = comtypes.client.CreateObject("Shell.Application")
            ws = sh.Windows()
            count = int(ws.Count)
            # 优先匹配落点所在且可见的 Shell 窗口（同一资源管理器多标签时区分活动标签）
            best = ""
            for i in range(count):
                try:
                    w = ws.Item(i)
                    wh = int(w.HWND)
                    if not wh:
                        continue
                    wroot = _u32.GetAncestor(wh, GA_ROOT) or wh
                    if wh != root and wroot != root:
                        continue
                    path = _url_to_path(str(w.LocationURL or ""))
                    if not path or not os.path.isdir(path):
                        continue
                    if wh == root:
                        return path
                    rc = wintypes.RECT()
                    if _u32.GetWindowRect(wh, ctypes.byref(rc)) and _rect_contains(rc, x, y) \
                            and _u32.IsWindowVisible(wh):
                        best = path
                    elif not best:
                        best = path
                except Exception:  # noqa: BLE001
                    continue
            if best:
                return best
        except Exception:  # noqa: BLE001
            pass
    except Exception:  # noqa: BLE001
        pass
    return ""


def _dir_size(path: str, budget: float | None = None) -> int:
    """递归累加目录内文件大小；budget 为本次扫描时间上限（秒），超时返回已扫描部分。"""
    end = (time.monotonic() + budget) if budget else None
    total = 0
    stack = [path]
    while stack:
        if end is not None and time.monotonic() > end:
            break
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for e in it:
                    try:
                        if e.is_dir(follow_symlinks=False):
                            stack.append(e.path)
                        elif e.is_file(follow_symlinks=False):
                            total += e.stat(follow_symlinks=False).st_size
                    except OSError:
                        continue
        except OSError:
            continue
    return total


def _norm(path: str) -> str:
    return os.path.normcase(os.path.normpath(os.path.abspath(path)))


class LocalTransferMonitor(QtCore.QObject):
    """监视从暂存拖到资源管理器 / 桌面的复制任务。"""

    updated = QtCore.Signal(dict)
    finished = QtCore.Signal(dict)

    POLL_MS = 120
    WAIT_TARGET_S = 8.0       # 等待目标文件出现（覆盖冲突弹窗前的等待）
    STABLE_DONE_S = 2.5       # 目标大小不再增长后判定完成
    DONE_HOLD_S = 1.1         # 完成后 100% 停留一下再消失

    def __init__(self, parent=None, *, resolver: Callable | None = None):
        super().__init__(parent)
        self._resolver = resolver or resolve_drop_dir
        self._tasks: dict[str, dict] = {}
        self._seq = 0
        self._timer = QtCore.QTimer(self, interval=self.POLL_MS, timeout=self._poll)
        self.last: dict = {"ok": False, "tasks": [], "count": 0, "down": 0.0}

    # ---------- lifecycle ----------
    def start(self):
        if self._tasks and not self._timer.isActive():
            self._timer.start()

    def stop(self):
        self._timer.stop()
        self._tasks.clear()

    def active(self) -> bool:
        return bool(self._tasks)

    # ---------- tracking ----------
    def track_drop(self, source_path: str, screen_pos) -> str | None:
        dest_dir = ""
        try:
            dest_dir = self._resolver(screen_pos) or ""
        except Exception:  # noqa: BLE001
            dest_dir = ""
        if not dest_dir:
            return None
        return self.track(source_path, dest_dir)

    def track(self, source_path: str, dest_dir: str) -> str | None:
        if not cfg.get("downloads.enabled", True):
            return None
        try:
            src = os.path.abspath(str(source_path or ""))
            dest = os.path.abspath(str(dest_dir or ""))
        except Exception:  # noqa: BLE001
            return None
        if not src or not os.path.exists(src) or not os.path.isdir(dest):
            return None
        if _norm(os.path.dirname(src.rstrip("\\/"))) == _norm(dest):
            return None                      # 拖回原目录，不产生复制
        name = os.path.basename(src.rstrip("\\/")) or src
        is_dir = os.path.isdir(src)
        base_target = os.path.join(dest, name)
        try:
            st = os.stat(base_target)
            baseline = (int(st.st_size), int(st.st_mtime_ns))
        except OSError:
            baseline = None
        total = 0
        if is_dir:
            total = -1                       # 目录总大小后台计算
        else:
            try:
                total = int(os.path.getsize(src))
            except OSError:
                total = 0
        now_m = time.monotonic()
        self._seq += 1
        rid = f"transfer:{_norm(dest)}:{self._seq}:{int(time.time())}"
        rec = {
            "id": rid, "src": src, "dest_dir": dest, "name": name, "is_dir": is_dir,
            "base_target": base_target, "baseline": baseline, "target": None,
            "total": total, "received": 0, "speed": 0.0, "hist": [],
            "started": time.time(), "start_mono": now_m, "last_change": 0.0,
            "scan_at": 0.0, "dir_size_at": 0.0, "done_mono": 0.0, "ended": 0.0,
            "phase": "waiting",
        }
        self._tasks[rid] = rec
        if is_dir:
            def calc():
                val = _dir_size(src)
                rec["total"] = int(val)
            try:
                threading.Thread(target=calc, name="wisland-transfer-total", daemon=True).start()
            except Exception:  # noqa: BLE001
                rec["total"] = _dir_size(src, budget=0.25)
        if not self._timer.isActive():
            self._timer.start()
        self._emit()
        return rid

    # ---------- target detection ----------
    def _changed_since_baseline(self, path: str, baseline) -> bool:
        try:
            st = os.stat(path)
        except OSError:
            return False
        if baseline is None:
            return True
        return (int(st.st_size), int(st.st_mtime_ns)) != baseline

    def _detect_target(self, rec: dict, now_w: float) -> str:
        base = rec["base_target"]
        if self._changed_since_baseline(base, rec["baseline"]):
            return base
        # 已存在同名文件且用户选择「保留两者」：Explorer 会命名为 name (1).ext / name (1)
        if rec["scan_at"] and time.monotonic() - rec["scan_at"] < 0.25:
            return ""
        rec["scan_at"] = time.monotonic()
        name = rec["name"]
        stem, ext = os.path.splitext(name)
        low = name.lower()
        stem_low = stem.lower()
        best = ""
        best_m = 0.0
        try:
            with os.scandir(rec["dest_dir"]) as it:
                for e in it:
                    nm = e.name
                    nl = nm.lower()
                    if nl == low:
                        continue
                    match = False
                    if rec["is_dir"]:
                        match = nl.startswith(low + " (") or nl.startswith(low + " - ")
                    else:
                        match = nl.startswith(stem_low + " (") or nl.startswith(stem_low + " - ")
                    if not match:
                        continue
                    try:
                        st = e.stat(follow_symlinks=False)
                    except OSError:
                        continue
                    if st.st_mtime < rec["started"] - 2.0:
                        continue
                    if st.st_mtime > best_m:
                        best, best_m = e.path, st.st_mtime
        except OSError:
            return ""
        return best

    # ---------- polling ----------
    def _measure(self, rec: dict, now_m: float) -> int:
        target = rec["target"]
        if not target:
            return 0
        if rec["is_dir"]:
            if now_m - rec["dir_size_at"] < 0.22:
                return int(rec["received"])
            rec["dir_size_at"] = now_m
            return max(int(rec["received"]), _dir_size(target, budget=0.07))
        try:
            return int(os.path.getsize(target))
        except OSError:
            return int(rec["received"])

    def _view(self, rec: dict) -> dict:
        total = max(0, int(rec.get("total") or 0))
        recv = max(0, int(rec.get("received") or 0))
        if rec["phase"] == "done":
            pct = 100.0
            recv = total or recv
        elif total > 0:
            pct = max(0.0, min(100.0, recv * 100.0 / total))
        else:
            pct = 0.0 if rec["target"] is None else None
        return {
            "id": rec["id"], "source": "transfer", "app": "文件传输",
            "name": rec["name"], "path": rec["target"] or rec["base_target"],
            "current_path": rec["target"] or rec["base_target"],
            "received": recv, "total": total, "percent": pct,
            "state": "downloading", "speed": float(rec.get("speed") or 0.0),
            "folder": rec["dest_dir"], "started": rec["started"], "ended": rec.get("ended") or 0.0,
        }

    def _emit(self):
        tasks = [self._view(r) for r in self._tasks.values()]
        down = sum(float(t.get("speed") or 0.0) for t in tasks if t.get("speed"))
        self.last = {"ok": bool(tasks), "tasks": tasks, "count": len(tasks), "down": down}
        self.updated.emit(self.last)

    def _poll(self):
        now_m = time.monotonic()
        now_w = time.time()
        finished: list[dict] = []
        changed = False
        for rid, rec in list(self._tasks.items()):
            if rec["phase"] == "done":
                if now_m - rec["done_mono"] >= self.DONE_HOLD_S:
                    task = self._view(rec)
                    task["state"] = "completed"
                    self._tasks.pop(rid, None)
                    finished.append(task)
                    changed = True
                continue
            if rec["target"] is None:
                t = self._detect_target(rec, now_w)
                if t:
                    rec["target"] = t
                    rec["last_change"] = now_m
                    changed = True
                elif now_m - rec["start_mono"] > self.WAIT_TARGET_S:
                    self._tasks.pop(rid, None)        # 目标没出现（取消 / 目标不接受文件）
                    changed = True
                    continue
            if rec["target"] is not None:
                prev = int(rec["received"])
                recv = self._measure(rec, now_m)
                if recv != prev:
                    rec["received"] = recv
                    rec["last_change"] = now_m
                    changed = True
                hist = rec["hist"]
                if not hist or hist[-1][0] != now_m:
                    hist.append((now_m, recv))
                while len(hist) > 2 and now_m - hist[0][0] > 1.6:
                    hist.pop(0)
                if len(hist) >= 2 and recv >= hist[0][1]:
                    dt = hist[-1][0] - hist[0][0]
                    dr = hist[-1][1] - hist[0][1]
                    if dt >= 0.25:
                        rec["speed"] = max(0.0, dr / dt) if dr > 0 else 0.0
                total = int(rec.get("total") or 0)
                complete = bool(total > 0 and recv >= total and now_m - rec["last_change"] >= 0.1)
                stalled = bool(recv > 0 and now_m - rec["last_change"] >= self.STABLE_DONE_S)
                empty_cancel = bool(recv == 0 and now_m - rec["start_mono"] >= 3.0
                                    and now_m - rec["last_change"] >= 3.0)
                if complete or stalled or empty_cancel:
                    rec["phase"] = "done"
                    rec["done_mono"] = now_m
                    rec["ended"] = now_w
                    rec["speed"] = 0.0
                    if recv >= total and total > 0:
                        rec["received"] = total
                    changed = True
        for task in finished:
            self.finished.emit(task)
        if changed:
            self._emit()
        if not self._tasks and self._timer.isActive():
            self._timer.stop()
            self.last = {"ok": False, "tasks": [], "count": 0, "down": 0.0}
            self.updated.emit(self.last)