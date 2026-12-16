# -*- coding: utf-8 -*-
"""文件 / 文本暂存架。

文件条目只保存本机路径，不复制文件本体；文本条目保存完整文本。
所有条目保留到用户主动删除，持久化在 DATA_DIR/stash.json。
"""
from __future__ import annotations

import json
import os
import time
from pathlib import Path

from PySide6 import QtCore

from wisland.core.config import DATA_DIR

STORE_PATH = DATA_DIR / "stash.json"


def normalize_path(path: str) -> str:
    return os.path.normpath(os.path.abspath(os.path.expandvars(os.path.expanduser(str(path or "")))))


def path_key(path: str) -> str:
    return os.path.normcase(normalize_path(path))


class StashService(QtCore.QObject):
    # 结构性变化：新增 / 删除。文本逐字编辑不发出此信号，避免重建输入框。
    changed = QtCore.Signal()
    added = QtCore.Signal(str, int)             # kind: file / text，本次接收数量

    def __init__(self, parent=None, store_path: str | os.PathLike | None = None):
        super().__init__(parent)
        self.store_path = Path(store_path) if store_path is not None else STORE_PATH
        self._items: list[dict] = []
        self._next_id = 1
        self._save_timer = QtCore.QTimer(self)
        self._save_timer.setSingleShot(True)
        self._save_timer.setInterval(350)
        self._save_timer.timeout.connect(self._save)
        self._load()

    def items(self, kind: str | None = None) -> list[dict]:
        return [dict(i) for i in self._items if kind is None or i["kind"] == kind]

    def get(self, item_id: int) -> dict | None:
        return next((i for i in self._items if i["id"] == item_id), None)

    def _new(self, kind: str, **fields) -> dict:
        item = {"id": self._next_id, "kind": kind, "time": time.time(), **fields}
        self._next_id += 1
        return item

    def add_text(self, text: str) -> int | None:
        if not str(text or "").strip():
            return None
        # 不做数量或长度裁剪：卡片只能由用户点 X 删除。
        item = self._new("text", text=str(text))
        self._items.insert(0, item)
        self._changed()
        self.added.emit("text", 1)
        return item["id"]

    def add_paths(self, paths: list[str]) -> int:
        added = 0
        # 逆序插到最前，最终顺序与资源管理器拖入的顺序一致。
        for raw in reversed(list(paths or [])):
            if not raw:
                continue
            path = normalize_path(raw)
            if not os.path.exists(path):
                continue
            key = path_key(path)
            item = next((i for i in self._items if i["kind"] == "file" and path_key(i["path"]) == key), None)
            if item is not None:
                self._items.remove(item)
                item["time"] = time.time()
            else:
                name = os.path.basename(path.rstrip("\\/")) or path
                item = self._new("file", path=path, name=name, is_dir=os.path.isdir(path))
            self._items.insert(0, item)
            added += 1
        if added:
            self._changed()
            self.added.emit("file", added)
        return added

    def update_text(self, item_id: int, text: str) -> bool:
        item = self.get(item_id)
        if item is None or item["kind"] != "text" or item["text"] == text:
            return False
        item["text"] = text
        item["time"] = time.time()
        self._save_timer.start()              # 逐字编辑只保存，不重建卡片
        return True

    def remove(self, item_id: int) -> bool:
        item = self.get(item_id)
        if item is None:
            return False
        self._items.remove(item)
        self._changed()
        return True

    def _changed(self):
        self._save_timer.start()
        self.changed.emit()

    def flush(self):
        self._save_timer.stop()
        self._save()

    def stop(self):
        self.flush()

    def _load(self):
        try:
            data = json.loads(self.store_path.read_text(encoding="utf-8"))
            raw_items = data.get("items", [])
            if not isinstance(raw_items, list):
                return
        except Exception:  # 文件不存在或损坏时从空暂存架开始
            return
        loaded = []
        for d in raw_items:
            if not isinstance(d, dict):
                continue
            kind = d.get("kind")
            try:
                stamp = float(d.get("time") or 0)
            except (TypeError, ValueError):
                stamp = 0
            if kind == "text" and "text" in d:
                item = self._new("text", text=str(d["text"]))
            elif kind == "file" and d.get("path"):
                path = normalize_path(str(d["path"]))
                name = str(d.get("name") or os.path.basename(path.rstrip("\\/")) or path)
                item = self._new("file", path=path, name=name, is_dir=bool(d.get("is_dir")))
            else:
                continue
            item["time"] = stamp
            loaded.append(item)
        self._items = loaded

    def _save(self):
        data = {"version": 1, "items": self._items}
        try:
            self.store_path.parent.mkdir(parents=True, exist_ok=True)
            tmp = self.store_path.with_suffix(self.store_path.suffix + ".tmp")
            tmp.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
            os.replace(tmp, self.store_path)
        except OSError as exc:
            print("暂存内容保存失败：", exc)
