# -*- coding: utf-8 -*-
"""实时字幕翻译：免费 Edge/Bing 翻译（失败回退 MyMemory），无需 API Key。"""
from __future__ import annotations

import time
from typing import Callable, Optional

import httpx

from wisland.core.free_translate import (
    FreeTranslateError,
    TranslationCancelled,
    shared_client,
    translate_text,
)
from wisland.core.languages import language_name

OnDelta = Optional[Callable[[str], None]]


class TranslationDeadlineExceeded(TimeoutError):
    pass


class TranslationStream:
    """协作取消 + 总时限。"""
    def __init__(self, callback, cancelled, seconds=45.0, read_timeout=15.0):
        self.callback = callback
        self.cancelled = cancelled
        self.deadline = time.monotonic() + seconds
        self.read_timeout = read_timeout

    def checkpoint(self):
        if self.cancelled():
            raise TranslationCancelled()
        if time.monotonic() >= self.deadline:
            raise TranslationDeadlineExceeded("翻译超时")

    def __call__(self, piece):
        self.checkpoint()
        self.callback(piece)


def _checkpoint(callback):
    if hasattr(callback, "checkpoint"):
        callback.checkpoint()


def system_prompt(source_lang: str = "auto", target_lang: str = "zh") -> str:
    source = language_name(source_lang, source=True)
    target = language_name(target_lang)
    return (
        f"你是多语言实时字幕翻译。把用户给出的{source}台词译成{target}字幕。\n"
        "要求：\n"
        "1. 只输出译文，不加解释、注音、原文、引号或说话人；自动识别时先判断语言。\n"
        "2. 口语化、简洁，符合目标语言字幕习惯；保留语气、情绪、时态、否定、疑问和角色口癖。\n"
        "3. 作品专有名词、招式名使用目标语言通行译法；网络用语、俚语和谐音梗按语境自然表达。\n"
        "4. 原文省略主语时不擅自补出，句子没说完时保留未完成的语气。\n"
        "5. 上文仅用于理解指代和语气，不要翻译上文。"
    )


# 兼容旧的外部引用；实际请求按当前语言对生成提示词。
SYSTEM_PROMPT = system_prompt()


def build_messages(text: str, context: list[str], source_lang: str = "auto", target_lang: str = "zh") -> list[dict]:
    parts = []
    ctx = [c for c in context if c]
    if ctx:
        parts.append("【上文】\n" + "\n".join(ctx[-3:]))
    parts.append("【台词】\n" + text)
    return [{"role": "system", "content": system_prompt(source_lang, target_lang)},
            {"role": "user", "content": "\n\n".join(parts)}]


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
        return "无法连接免费翻译服务"
    return str(e)[:160] or e.__class__.__name__


def _client() -> httpx.Client:
    """复用共享长连接：省掉每句一次的 DNS/TLS 握手。"""
    return shared_client()


class Translator:
    def __init__(self, config):
        self.config = config
        self.last_provider = "free"
        self.last_error = ""

    def translate(self, text: str, context: list[str], on_delta: OnDelta = None,
                  source_lang: str | None = None, target_lang: str | None = None, **_ignored) -> str:
        text = (text or "").strip()
        if not text:
            return ""
        source = source_lang or str(self.config.get("asr.language", "ja") or "ja")
        target = target_lang or str(self.config.get("translate.target_lang", "zh") or "zh")
        read_timeout = float(getattr(on_delta, "read_timeout", 15.0) or 15.0)

        def checkpoint():
            _checkpoint(on_delta)

        def piece(p: str):
            if on_delta:
                on_delta(p)

        try:
            out = translate_text(_client(), text, source, target,
                                 on_piece=piece, checkpoint=checkpoint,
                                 timeout=min(20.0, max(8.0, read_timeout)))
        except (TranslationCancelled, TranslationDeadlineExceeded):
            raise
        except TimeoutError as e:
            self.last_error = "翻译超时"
            raise TranslationDeadlineExceeded(self.last_error) from e
        except Exception as e:  # noqa: BLE001
            self.last_error = friendly_error(e)
            raise RuntimeError(self.last_error) from e
        out = (out or "").strip()
        if not out:
            raise RuntimeError("免费翻译未返回译文")
        self.last_error = ""
        return out