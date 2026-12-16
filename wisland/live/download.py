# -*- coding: utf-8 -*-
"""在 wisland 里直接下载实时字幕模型，不用另开命令行。

- 日语 Parakeet：HF / 镜像逐文件下载；多语言 SenseVoice：GitHub 官方压缩包 + 镜像回退
- 有系统代理（Clash 等）时先走代理，失败再直连
- 断点续传：下载中断后再点一次会接着下（临时文件 *.part）
"""
from __future__ import annotations

import os
import threading
from pathlib import Path

import httpx
from PySide6 import QtCore

from .http_util import system_proxy
from .paths import MODELS

PARAKEET = "csukuangfj/sherpa-onnx-nemo-parakeet-tdt_ctc-0.6b-ja-35000-int8"
SENSEVOICE = "csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"
VAD_REPO = "R4kSo1997/sherpa-onnx-silero-vad-v5"
SENSEVOICE_ARCHIVE = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2"
SENSEVOICE_ARCHIVE_SIZE = 163_002_883
# 此版本的文件与下方 sherpa-onnx 官方发布逐字节相同，允许跨镜像续传。
VAD_REVISION = "4a6e5a75370a3ca741c950f8feda0dbed11c18ac"
VAD_GITHUB = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx"

VAD_FILE = ("silero_vad.onnx", VAD_REPO, "silero_vad.onnx", 644_000)
PARAKEET_FILES = [
    ("parakeet-ja-0.6b-int8/tokens.txt", PARAKEET, "tokens.txt", 29_000),
    ("parakeet-ja-0.6b-int8/model.int8.onnx", PARAKEET, "model.int8.onnx", 655_542_604),
]
SENSEVOICE_FILES = [
    ("sense-voice-zh-en-ja-ko-yue-int8/tokens.txt", SENSEVOICE, "tokens.txt", 730_000),
    ("sense-voice-zh-en-ja-ko-yue-int8/model.int8.onnx", SENSEVOICE, "model.int8.onnx", 237_000_000),
]
FILES = [VAD_FILE] + PARAKEET_FILES  # 兼容旧引用


def files_for(language: str = "ja"):
    return [VAD_FILE] + (PARAKEET_FILES if (language or "ja") == "ja" else SENSEVOICE_FILES)


def missing(language: str = "ja") -> list[tuple[str, str, str, int]]:
    return [f for f in files_for(language) if not (MODELS / f[0]).exists()]


def _endpoints() -> list[str]:
    out = []
    for e in (os.environ.get("HF_ENDPOINT"), "https://huggingface.co", "https://hf-mirror.com"):
        e = (e or "").strip().rstrip("/")
        if e and e not in out:
            out.append(e)
    return out


def _urls(repo: str, name: str) -> list[str]:
    revision = VAD_REVISION if repo == VAD_REPO else "main"
    urls = [f"{e}/{repo}/resolve/{revision}/{name}" for e in _endpoints()]
    if name == "silero_vad.onnx":
        urls.insert(1, VAD_GITHUB)
    return urls


def _clients() -> list[httpx.Client]:
    t = httpx.Timeout(20.0, connect=8.0)
    hdr = {"User-Agent": "wisland"}
    out = []
    px = system_proxy()
    if px:
        out.append(httpx.Client(proxy=px, timeout=t, follow_redirects=True, headers=hdr, trust_env=False))
    out.append(httpx.Client(timeout=t, follow_redirects=True, headers=hdr, trust_env=False))
    return out


class ModelDownloader(QtCore.QObject):
    progress = QtCore.Signal(float, str)     # (0..1, 说明文字)
    finished = QtCore.Signal(bool, str)      # (成功, 失败原因)

    def __init__(self, parent=None, language: str = "ja"):
        super().__init__(parent)
        self.language = language or "ja"
        self._thread: threading.Thread | None = None
        self._cancel = threading.Event()

    @property
    def running(self) -> bool:
        return bool(self._thread and self._thread.is_alive())

    def start(self):
        if self.running:
            return
        self._cancel.clear()
        self._thread = threading.Thread(target=self._run, name="wisland-models", daemon=True)
        self._thread.start()

    def cancel(self):
        self._cancel.set()

    # ---------------- 后台线程 ----------------
    def _run(self):
        todo = missing(self.language)
        use_archive = self.language != "ja" and any("sense-voice" in f[0] for f in todo)
        total = sum(f[3] for f in todo)
        if use_archive:
            total = SENSEVOICE_ARCHIVE_SIZE + sum(f[3] for f in todo if "sense-voice" not in f[0])
        total = total or 1
        done = 0
        clients = _clients()
        try:
            if use_archive:
                archive = MODELS / "sense-voice-multilingual.tar.bz2"
                err = ""
                if not archive.exists():
                    for url in (SENSEVOICE_ARCHIVE, "https://gh-proxy.org/" + SENSEVOICE_ARCHIVE):
                        for c in clients:
                            try:
                                self._get(c, url, archive, lambda n: self._report(n, total))
                                err = ""
                                break
                            except _Cancelled:
                                self.finished.emit(False, "已取消")
                                return
                            except Exception as e:  # noqa: BLE001
                                err = f"{type(e).__name__}: {e}"[:160]
                        if archive.exists():
                            break
                if not archive.exists():
                    self.finished.emit(False, "多语言模型下载失败（" + (err or "网络错误") + "），请稍后重试")
                    return
                try:
                    self._extract_sensevoice(archive)
                except _Cancelled:
                    self.finished.emit(False, "已取消")
                    return
                except Exception as e:  # noqa: BLE001
                    self.finished.emit(False, f"多语言模型解压失败：{type(e).__name__}: {e}"[:160])
                    return
                done += SENSEVOICE_ARCHIVE_SIZE
                todo = [f for f in todo if "sense-voice" not in f[0]]
            for rel, repo, name, size in todo:
                dest = MODELS / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                err = ""
                for url in _urls(repo, name):
                    for c in clients:
                        try:
                            self._get(c, url, dest, lambda n, d=done: self._report(d + n, total))
                            err = ""
                            break
                        except _Cancelled:
                            self.finished.emit(False, "已取消")
                            return
                        except Exception as e:  # noqa: BLE001
                            err = f"{type(e).__name__}: {e}"[:160]
                    if dest.exists():
                        break
                if not dest.exists():
                    self.finished.emit(False, "模型下载失败（" + (err or "网络错误") + "），检查网络或代理后再点一次会接着下载")
                    return
                done += size
            self.finished.emit(True, "")
        finally:
            for c in clients:
                c.close()

    def _extract_sensevoice(self, archive: Path):
        """只提取模型与词表到固定目录，不展开压缩包内其他路径。"""
        import tarfile
        folder = MODELS / "sense-voice-zh-en-ja-ko-yue-int8"
        folder.mkdir(parents=True, exist_ok=True)
        try:
            with tarfile.open(archive, "r:bz2") as tf:
                members = tf.getmembers()
                for filename in ("tokens.txt", "model.int8.onnx"):
                    candidates = [m for m in members if m.isfile() and Path(m.name).name == filename]
                    if not candidates:
                        raise ValueError(f"模型压缩包缺少 {filename}")
                    member = sorted(candidates, key=lambda m: len(m.name))[0]
                    source = tf.extractfile(member)
                    if source is None:
                        raise ValueError(f"无法读取 {filename}")
                    dst = folder / filename
                    tmp = dst.with_suffix(dst.suffix + ".part")
                    with source, tmp.open("wb") as f:
                        while True:
                            if self._cancel.is_set():
                                raise _Cancelled()
                            chunk = source.read(1024 * 1024)
                            if not chunk:
                                break
                            f.write(chunk)
                    os.replace(tmp, dst)
            archive.unlink(missing_ok=True)
        except (tarfile.ReadError, EOFError):
            archive.unlink(missing_ok=True)  # 损坏包不保留，避免之后每次都在同一文件上失败
            raise

    def _report(self, n: int, total: int):
        f = min(1.0, n / total)
        self.progress.emit(f, f"正在下载识别模型 {f * 100:.0f}%（{n / 1e6:.0f} / {total / 1e6:.0f} MB）")

    def _get(self, c: httpx.Client, url: str, dest: Path, on_bytes):
        part = dest.with_name(dest.name + ".part")
        have = part.stat().st_size if part.exists() else 0
        headers = {"Range": f"bytes={have}-"} if have else {}
        with c.stream("GET", url, headers=headers) as r:
            if r.status_code == 416:          # 已经下完
                part.replace(dest)
                return
            r.raise_for_status()
            if have and r.status_code != 206:  # 服务器不支持续传：从头下
                have = 0
            with open(part, "ab" if have else "wb") as f:
                n = have
                on_bytes(n)
                for chunk in r.iter_bytes(1 << 20):
                    if self._cancel.is_set():
                        raise _Cancelled()
                    f.write(chunk)
                    n += len(chunk)
                    on_bytes(n)
        part.replace(dest)


class _Cancelled(Exception):
    pass
