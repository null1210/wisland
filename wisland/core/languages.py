# -*- coding: utf-8 -*-
"""翻译与实时字幕共用的语言名称。识别支持范围由 live.asr 中的模型决定。"""
from __future__ import annotations

# (语言代码, 界面名称)。DeepSeek 可直接处理这些目标语言。
LANGUAGES = [
    ("zh", "简体中文"),
    ("zh_tw", "繁体中文"),
    ("en", "英语"),
    ("ja", "日语"),
    ("ko", "韩语"),
    ("yue", "粤语"),
    ("fr", "法语"),
    ("de", "德语"),
    ("es", "西班牙语"),
    ("ru", "俄语"),
    ("pt", "葡萄牙语"),
    ("it", "意大利语"),
    ("th", "泰语"),
    ("vi", "越南语"),
]
LANGUAGE_NAMES = dict(LANGUAGES)
SOURCE_LANGUAGES = [("auto", "自动识别")] + LANGUAGES
# SenseVoice 模型支持的识别语言；日语仍默认使用现有的 Parakeet 模型。
ASR_LANGUAGES = [("auto", "自动识别"), ("zh", "中文"), ("en", "英语"),
                 ("ja", "日语"), ("ko", "韩语"), ("yue", "粤语")]
ASR_LANGUAGE_NAMES = dict(ASR_LANGUAGES)


def language_name(code: str, *, source: bool = False) -> str:
    names = dict(SOURCE_LANGUAGES) if source else LANGUAGE_NAMES
    return names.get(code or ("auto" if source else "zh"), code or "")


def fill_languages(combo, *, source: bool = False, asr: bool = False):
    """按 code 填充 QComboBox；调用方读取 currentData，避免显示名变化破坏配置。"""
    items = ASR_LANGUAGES if asr else (SOURCE_LANGUAGES if source else LANGUAGES)
    for code, name in items:
        combo.addItem(name, code)
    return combo


def combo_index(combo, code: str, default: int = 0) -> int:
    i = combo.findData(code)
    return i if i >= 0 else default
