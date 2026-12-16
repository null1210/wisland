# -*- coding: utf-8 -*-
"""多语言翻译：免费 Edge/Bing 翻译（失败时回退 MyMemory），无需 API Key。

信号
  delta(int, str)     (请求 id, 新增片段)
  finished(int, str)  (请求 id, 完整译文)
  failed(int, str)    (请求 id, 友好错误信息)
新请求会让上一个在途请求作废（分块循环中协作检查，之后不再发出它的信号）。
"""
from __future__ import annotations

import json
import os
import subprocess
import threading
import time

import httpx
from PySide6 import QtCore

from wisland.core.bg import launch, run_bg, ui
from wisland.core.config import DATA_DIR, cfg, expand
from wisland.core.free_translate import (
    FreeTranslateError,
    TranslationCancelled,
    prewarm,
    shared_client,
    translate_text as translate_free,
)
from wisland.core.languages import language_name

HISTORY_PATH = DATA_DIR / "translate_history.json"
HISTORY_MAX = 30
TOTAL_DEADLINE_S = 60.0


def system_prompt(source_lang: str = "auto", target_lang: str = "zh") -> str:
    """保留给旧调用方的提示词接口；免费在线接口不使用提示词。"""
    source = language_name(source_lang, source=True)
    target = language_name(target_lang)
    return (
        f"你是专业的多语言翻译。把用户给出的文本从{source}翻译成{target}。\n"
        "要求：\n"
        "1. 只输出译文，不加解释、原文、引号或任何前后缀；自动识别时先判断原文语言。\n"
        "2. 译文自然、简洁，符合目标语言表达习惯；保留原文的语气、情绪、敬语层次、时态、否定和疑问。\n"
        "3. 保留原文的段落与换行结构；专有名词、作品名、人名使用目标语言通行译法，没有通行译法时音译或保留原文。\n"
        "4. 网络用语与俚语按语境意译，不逐字硬译；原文省略主语时不擅自补出，句子没说完时保留未完成的语气。\n"
        "5. 如果输入只是一个日语单词或短词组，且目标是中文：第一行给出中文释义；第二行写「读音：假名」并附一句简短的词性或用法说明。"
    )


SYSTEM_PROMPT = system_prompt()


class _Cancelled(Exception):
    pass


def friendly_error(e: Exception) -> str:
    if isinstance(e, FreeTranslateError):
        return str(e)[:160]
    if isinstance(e, httpx.HTTPStatusError):
        code = e.response.status_code
        hints = {400: "请求格式错误", 429: "免费翻译今日额度已用完", 500: "服务端出错", 503: "服务繁忙"}
        return hints.get(code, f"HTTP {code}")
    if isinstance(e, httpx.TimeoutException):
        return "请求超时"
    if isinstance(e, httpx.ConnectError):
        return "无法连接免费翻译服务，请检查网络"
    if isinstance(e, TimeoutError):
        return "翻译超时"
    return str(e)[:160] or e.__class__.__name__


class TranslateService(QtCore.QObject):
    delta = QtCore.Signal(int, str)
    finished = QtCore.Signal(int, str)
    failed = QtCore.Signal(int, str)

    def __init__(self, parent=None):
        super().__init__(parent)
        ui(lambda: None)  # 确保 bg 回调 invoker 在主线程创建
        self._client: httpx.Client | None = None
        self._client_lock = threading.Lock()
        self._seq = 0
        self._current = 0
        self.history: list[dict] = self._load_history()

    def start(self):
        # 提前建立 DNS/TLS 长连接，第一次点「翻译」不用再等握手
        run_bg(prewarm)

    def stop(self):
        self._current = -1  # 作废在途请求；共享长连接保留给实时字幕复用

    def has_key(self) -> bool:
        """免费翻译不需要 Key；保留接口兼容旧调用方。"""
        return True

    def _http(self) -> httpx.Client:
        return shared_client()

    # ---------- translate ----------
    def translate(self, text: str, source_lang: str | None = None, target_lang: str | None = None) -> int:
        self._seq += 1
        rid = self._seq
        self._current = rid
        text = (text or "").strip()
        if not text:
            QtCore.QTimer.singleShot(0, lambda: self.failed.emit(rid, "没有要翻译的文字"))
            return rid
        source = source_lang or str(cfg.get("translate.source_lang") or "auto")
        target = target_lang or str(cfg.get("translate.target_lang") or "zh")
        run_bg(self._work, rid, text, source, target)
        return rid

    def cancel(self):
        self._current = 0

    def _alive(self, rid: int) -> bool:
        return self._current == rid

    def _work(self, rid: int, text: str, source_lang: str = "auto", target_lang: str = "zh"):
        if not self._alive(rid):
            return  # 还没开始就已被更新的请求取代
        deadline = time.monotonic() + TOTAL_DEADLINE_S

        def checkpoint():
            if not self._alive(rid):
                raise TranslationCancelled()
            if time.monotonic() > deadline:
                raise TimeoutError()

        def on_piece(piece: str):
            if not self._alive(rid):
                raise TranslationCancelled()
            self.delta.emit(rid, piece)

        try:
            out = translate_free(self._http(), text, source_lang, target_lang,
                                 on_piece=on_piece, checkpoint=checkpoint, timeout=18.0)
            if not self._alive(rid):
                return
            if not out:
                raise FreeTranslateError("免费翻译未返回译文")
            self.finished.emit(rid, out)
            ui(lambda: self._add_history(text, out, source_lang, target_lang))
        except (TranslationCancelled, _Cancelled):
            return
        except Exception as e:  # noqa: BLE001
            if self._alive(rid):
                self.failed.emit(rid, friendly_error(e))

    # ---------- history ----------
    def _load_history(self) -> list[dict]:
        try:
            h = json.loads(HISTORY_PATH.read_text(encoding="utf-8"))
            return [x for x in h if isinstance(x, dict)][:HISTORY_MAX]
        except Exception:  # noqa: BLE001
            return []

    def _add_history(self, src: str, dst: str, source_lang: str = "auto", target_lang: str = "zh"):
        self.history = [h for h in self.history if h.get("src") != src]
        self.history.insert(0, {"src": src[:2000], "dst": dst[:4000], "time": time.time(),
                                "source_lang": source_lang, "target_lang": target_lang})
        del self.history[HISTORY_MAX:]
        try:
            tmp = HISTORY_PATH.with_suffix(".tmp")
            tmp.write_text(json.dumps(self.history, ensure_ascii=False, indent=1), encoding="utf-8")
            os.replace(tmp, HISTORY_PATH)
        except Exception:  # noqa: BLE001
            pass

    def clear_history(self):
        self.history = []
        try:
            HISTORY_PATH.unlink(missing_ok=True)
        except Exception:  # noqa: BLE001
            pass

    # ---------- live subtitle app ----------
    def launch_live(self) -> bool:
        """启动 译声（实时字幕）并显示主窗口。

        译声默认启动到托盘（没有可见窗口），必须带 --show；已在运行时它的单实例逻辑会把窗口带到前台。
        """
        folder = expand(cfg.get("translate.live_app") or "")
        if not folder or not os.path.isdir(folder):
            return False
        pyw = os.path.join(folder, ".venv", "Scripts", "pythonw.exe")
        if os.path.exists(pyw):
            try:
                subprocess.Popen([pyw, "-X", "utf8", "-m", "jpsub.main", "--show"], cwd=folder,
                                 creationflags=0x00000008 | 0x00000200)
                return True
            except OSError:
                pass
        for name in os.listdir(folder):
            if name.lower().endswith(".exe") and os.path.isfile(os.path.join(folder, name)):
                return launch(os.path.join(folder, name), ["--show"])
        return False