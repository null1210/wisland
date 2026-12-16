# -*- coding: utf-8 -*-
"""离线语音识别：日语 Parakeet，或中英日韩粤语 SenseVoice。"""
from __future__ import annotations

import re
import threading
import time
import wave
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from .paths import MODELS


PARAKEET_DIR = MODELS / "parakeet-ja-0.6b-int8"
SENSEVOICE_DIR = MODELS / "sense-voice-zh-en-ja-ko-yue-int8"
MODEL_DIR = PARAKEET_DIR  # 兼容旧的外部引用
_TAG_RE = re.compile(r"<\|(?:zh|en|ja|ko|yue|nospeech|Speech|NEUTRAL|HAPPY|SAD|ANGRY|BGM|Applause|Laughter|woitn|withitn)\|>", re.I)


def clean_sense_voice_text(text: str) -> str:
    """移除 SenseVoice 的语言 / 情绪 / 声学事件标签，只留下字幕正文。"""
    return _TAG_RE.sub("", text or "").strip()


def engine_for_language(language: str) -> str:
    return "parakeet" if (language or "ja") == "ja" else "sensevoice"


@dataclass
class AsrResult:
    text: str
    seconds: float
    audio_seconds: float

    @property
    def rtf(self) -> float:
        return self.seconds / self.audio_seconds if self.audio_seconds > 0 else 0.0


class _OfflineASR:
    def transcribe(self, samples: np.ndarray) -> AsrResult:
        from .audio import normalize_gain  # 仅在真正识别时加载系统音频后端

        self.load()
        started = time.perf_counter()
        stream = self._recognizer.create_stream()
        stream.accept_waveform(16000, normalize_gain(samples))
        self._recognizer.decode_stream(stream)
        text = self.clean(stream.result.text.strip())
        seconds = time.perf_counter() - started
        return AsrResult(text=text, seconds=seconds, audio_seconds=len(samples) / 16000)

    @staticmethod
    def clean(text: str) -> str:
        return text


class _Parakeet(_OfflineASR):
    def __init__(self, num_threads: int):
        self.num_threads = num_threads
        self._recognizer = None

    def load(self) -> None:
        if self._recognizer is not None:
            return
        import sherpa_onnx

        model = PARAKEET_DIR / "model.int8.onnx"
        tokens = PARAKEET_DIR / "tokens.txt"
        if not (model.is_file() and tokens.is_file()):
            raise FileNotFoundError("日语识别模型不完整，请重新下载")
        self._recognizer = sherpa_onnx.OfflineRecognizer.from_nemo_ctc(
            model=str(model), tokens=str(tokens), num_threads=self.num_threads,
        )


class _SenseVoice(_OfflineASR):
    def __init__(self, num_threads: int, language: str = "auto"):
        self.num_threads = num_threads
        self.language = language if language in ("auto", "zh", "en", "ja", "ko", "yue") else "auto"
        self._recognizer = None

    def load(self) -> None:
        if self._recognizer is not None:
            return
        import sherpa_onnx

        model = SENSEVOICE_DIR / "model.int8.onnx"
        tokens = SENSEVOICE_DIR / "tokens.txt"
        if not (model.is_file() and tokens.is_file()):
            raise FileNotFoundError("多语言识别模型不完整，请重新下载")
        self._recognizer = sherpa_onnx.OfflineRecognizer.from_sense_voice(
            model=str(model), tokens=str(tokens), num_threads=self.num_threads,
            language=self.language, use_itn=True,
        )

    @staticmethod
    def clean(text: str) -> str:
        return clean_sense_voice_text(text)


class FinalASR:
    """统一识别入口；engine 保留给旧配置，language 决定默认模型。"""

    def __init__(self, engine: str | None = None, num_threads: int = 6, cloud=None,  # noqa: ARG002
                 language: str = "ja"):
        self.language = language or "ja"
        self.engine = engine or engine_for_language(self.language)
        self.num_threads = num_threads
        self._impl = None
        self._lock = threading.RLock()

    def load(self) -> None:
        with self._lock:
            if self._impl is None:
                cls = _Parakeet if self.engine == "parakeet" else _SenseVoice
                impl = cls(self.num_threads) if self.engine == "parakeet" else cls(self.num_threads, self.language)
                impl.load()
                self._impl = impl

    def transcribe(self, samples: np.ndarray, context: str = "") -> AsrResult:  # noqa: ARG002
        with self._lock:
            self.load()
            return self._impl.transcribe(samples)

    @staticmethod
    def available(engine: str = "parakeet", language: str | None = None) -> bool:
        engine = engine or engine_for_language(language or "ja")
        folder = PARAKEET_DIR if engine == "parakeet" else SENSEVOICE_DIR
        return all((folder / filename).is_file() for filename in ("model.int8.onnx", "tokens.txt"))


def decode_wav(path: str | Path) -> np.ndarray:
    """读取 16-bit PCM WAV，转换为 16kHz 单声道 float32。"""
    with wave.open(str(path), "rb") as handle:
        rate = handle.getframerate()
        frames = handle.getnframes()
        channels = handle.getnchannels()
        width = handle.getsampwidth()
        raw = handle.readframes(frames)
    if width != 2:
        raise ValueError("仅支持 16bit PCM wav")
    data = np.frombuffer(raw, dtype="<i2").astype(np.float32) / 32768.0
    if channels > 1:
        data = data.reshape(-1, channels).mean(axis=1)
    if rate != 16000:
        import soxr

        data = soxr.resample(data, rate, 16000)
    return data.astype(np.float32)
