# -*- coding: utf-8 -*-
"""免费在线翻译：优先使用 Edge / Bing 翻译端点，失败时回退 MyMemory。

- 主通道：`https://edge.microsoft.com/translate/translatetext`（Edge 浏览器内置翻译接口，
  无需鉴权，单次支持约 5 万字符，热连接约 150~300 ms）
- 备用通道：`https://api.mymemory.translated.net/get`（无需 Key，按 450 字节分块）
不读取也不消耗 DeepSeek API Key。
"""
from __future__ import annotations

import html
import re
import threading
from collections import OrderedDict

import httpx

EDGE_URL = "https://edge.microsoft.com/translate/translatetext"
MYMEMORY_URL = "https://api.mymemory.translated.net/get"
EDGE_MAX_CHARS = 45000           # 端点上限约 50000 字符，留余量
MAX_CHUNK_BYTES = 450            # MyMemory 单次请求上限约 500 字节，留出余量


class FreeTranslateError(RuntimeError):
    """免费翻译服务返回错误或网络异常。"""


class FreeTranslateQuotaError(FreeTranslateError):
    """MyMemory 匿名免费额度（约 5000 字符/天/IP）用完了。"""


class TranslationCancelled(Exception):
    """请求被新的翻译或停止操作取代。"""


class _EdgeUnavailable(RuntimeError):
    """Edge 主通道不可用，需要回退 MyMemory。"""


# ---------- 连接复用 + 小型结果缓存 ----------
_CLIENTS: dict[str, httpx.Client] = {}
_CLIENTS_LOCK = threading.Lock()
_CACHE: "OrderedDict[tuple[str, str, str], str]" = OrderedDict()
_CACHE_LOCK = threading.Lock()
_CACHE_MAX = 256

_HEADERS = {
    "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
                  "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
    "Accept": "*/*",
    "Accept-Language": "zh-CN,zh;q=0.9,en;q=0.8",
    "Content-Type": "application/json",
}


def shared_client() -> httpx.Client:
    """获取共享长连接客户端（运行时复用 TLS，避免每次翻译重新握手）。"""
    with _CLIENTS_LOCK:
        c = _CLIENTS.get("shared")
        if c is None or c.is_closed:
            c = httpx.Client(
                timeout=httpx.Timeout(12.0, connect=5.0, read=12.0),
                follow_redirects=True,
                headers=_HEADERS,
                limits=httpx.Limits(max_connections=8, max_keepalive_connections=8, keepalive_expiry=300),
            )
            _CLIENTS["shared"] = c
        return c


def close_shared_client():
    with _CLIENTS_LOCK:
        c = _CLIENTS.pop("shared", None)
    if c is not None:
        try:
            c.close()
        except Exception:  # noqa: BLE001
            pass


def clear_cache():
    with _CACHE_LOCK:
        _CACHE.clear()


def _cache_get(key: tuple[str, str, str]) -> str | None:
    with _CACHE_LOCK:
        if key in _CACHE:
            _CACHE.move_to_end(key)
            return _CACHE[key]
    return None


def _cache_put(key: tuple[str, str, str], value: str):
    with _CACHE_LOCK:
        _CACHE[key] = value
        _CACHE.move_to_end(key)
        while len(_CACHE) > _CACHE_MAX:
            _CACHE.popitem(last=False)


def prewarm(timeout: float = 4.0) -> bool:
    """启动时提前建立 DNS / TLS 长连接，第一次翻译不再等握手。"""
    try:
        r = shared_client().post(
            EDGE_URL,
            params={"from": "en", "to": "en", "isEnterpriseClient": "false"},
            json=["ok"],
            timeout=timeout,
        )
        return r.status_code == 200
    except Exception:  # noqa: BLE001
        return False


# ---------- 语言代码 ----------
_LOCALES = {
    "zh": "zh-CN", "zh_cn": "zh-CN", "zh-cn": "zh-CN",
    "zh_tw": "zh-TW", "zh-tw": "zh-TW",
    "en": "en-GB", "ja": "ja-JP", "ko": "ko-KR", "yue": "zh-TW",
    "fr": "fr-FR", "de": "de-DE", "es": "es-ES", "ru": "ru-RU",
    "pt": "pt-PT", "it": "it-IT", "th": "th-TH", "vi": "vi-VN",
}

_MS_LOCALES = {
    "zh": "zh-Hans", "zh_cn": "zh-Hans", "zh-cn": "zh-Hans", "zh_hans": "zh-Hans",
    "zh_tw": "zh-Hant", "zh-tw": "zh-Hant", "zh_hant": "zh-Hant",
    "en": "en", "ja": "ja", "ko": "ko", "yue": "yue",
    "fr": "fr", "de": "de", "es": "es", "ru": "ru",
    "pt": "pt", "it": "it", "th": "th", "vi": "vi",
}


def locale_code(code: str) -> str:
    """把 Wisland 语言代码转换成 MyMemory 接受的语言区域代码。"""
    key = str(code or "").strip().lower()
    return _LOCALES.get(key, code or "en-GB")


def ms_locale_code(code: str) -> str:
    """把 Wisland 语言代码转换成 Microsoft / Edge 翻译语言代码。"""
    key = str(code or "").strip().lower()
    return _MS_LOCALES.get(key, code or "zh-Hans")


_STOPWORDS = {
    "en": {"the", "is", "are", "you", "i", "to", "of", "and", "in", "that", "it", "for",
           "on", "with", "this", "be", "have", "what", "how", "do", "does", "not", "was",
           "were", "my", "your", "we", "they", "he", "she", "can", "will", "would", "please"},
    "fr": {"le", "la", "les", "de", "des", "et", "est", "un", "une", "vous", "tu", "je",
           "il", "elle", "que", "qui", "dans", "pour", "pas", "ce", "cette", "avec", "sur",
           "ne", "se", "au", "aux", "du", "mon", "ma", "mes", "comment", "bonjour", "merci"},
    "de": {"der", "die", "das", "und", "ist", "ich", "du", "nicht", "ein", "eine", "mit",
           "für", "zu", "den", "dem", "sich", "auf", "von", "wie", "was", "wir", "sie",
           "es", "bin", "bist", "guten", "morgen", "danke", "bitte"},
    "es": {"el", "la", "los", "las", "de", "que", "y", "es", "un", "una", "por", "para",
           "con", "no", "se", "del", "al", "lo", "como", "está", "estoy", "muy", "pero",
           "hola", "gracias", "buenos", "días", "cómo"},
    "pt": {"o", "a", "os", "as", "de", "que", "e", "é", "um", "uma", "não", "para", "com",
           "por", "do", "da", "em", "como", "está", "estou", "muito", "mas", "olá", "obrigado",
           "bom", "dia", "você"},
    "it": {"il", "lo", "la", "gli", "le", "di", "che", "e", "è", "un", "una", "per", "con",
           "non", "sono", "del", "della", "come", "stai", "ciao", "grazie", "buongiorno",
           "molto", "ma", "questo", "questa"},
}


def detect_language(text: str) -> str:
    """轻量本地语言识别：优先按文字系统判断，拉丁字母再用常见词打分。"""
    s = (text or "").strip()
    if not s:
        return "en"
    if any("\u3040" <= ch <= "\u30ff" for ch in s):
        return "ja"
    if any("\uac00" <= ch <= "\ud7af" for ch in s):
        return "ko"
    if any("\u0e00" <= ch <= "\u0e7f" for ch in s):
        return "th"
    if any("\u0400" <= ch <= "\u04ff" for ch in s):
        return "ru"
    if any("\u4e00" <= ch <= "\u9fff" for ch in s):
        return "zh"
    low = s.lower()
    if any(ch in low for ch in "ăâđêôơưạảấầẩẫậắằẳẵặẹẻẽếềểễệỉịọỏốồổỗộớờởỡợụủứừửữựỳỵỷỹ"):
        return "vi"
    words = re.findall(r"[a-zà-ÿ]+", low)
    if not words:
        return "en"
    scores = {lang: sum(w in vocab for w in words) for lang, vocab in _STOPWORDS.items()}
    best, score = max(scores.items(), key=lambda kv: kv[1])
    return best if score > 0 else "en"


def _split_text(text: str, max_bytes: int = MAX_CHUNK_BYTES) -> list[str]:
    """按 UTF-8 字节数切分，优先在换行 / 句末 / 逗号 / 空格处断开。"""
    if len(text.encode("utf-8")) <= max_bytes:
        return [text]
    breaks = ("\n", "。", "！", "？", ".", "!", "?", "；", ";", "，", ",", " ")
    out: list[str] = []
    pos = 0
    n = len(text)
    while pos < n:
        end = pos
        used = 0
        while end < n:
            b = len(text[end].encode("utf-8"))
            if used + b > max_bytes:
                break
            used += b
            end += 1
        if end >= n:
            out.append(text[pos:])
            break
        end = max(end, pos + 1)
        window = text[pos:end]
        cut = len(window)
        for sep in breaks:
            idx = window.rfind(sep)
            if idx >= 0 and idx + 1 >= max(1, len(window) // 3):
                cut = idx + 1
                break
        out.append(text[pos:pos + cut])
        pos += cut
    return out


def _net_error(e: Exception) -> str:
    if isinstance(e, httpx.TimeoutException):
        return "请求超时"
    if isinstance(e, httpx.ConnectError):
        return "无法连接翻译服务，请检查网络"
    if isinstance(e, httpx.HTTPError):
        return f"网络错误：{e}"
    return str(e)[:120]


# ---------- 主通道：Edge / Bing ----------
def _request_edge(client: httpx.Client, text: str, source_lang: str, target_lang: str,
                  timeout: float) -> str:
    params = {"to": ms_locale_code(target_lang or "zh"), "isEnterpriseClient": "false"}
    src = str(source_lang or "auto").strip().lower()
    if src and src != "auto":
        params["from"] = ms_locale_code(src)
    try:
        r = client.post(EDGE_URL, params=params, json=[text], timeout=timeout)
    except httpx.HTTPError as e:
        raise _EdgeUnavailable(_net_error(e)) from e
    if r.status_code != 200:
        raise _EdgeUnavailable(f"HTTP {r.status_code}")
    try:
        data = r.json()
        translated = data[0]["translations"][0]["text"]
    except Exception as e:  # noqa: BLE001
        raise _EdgeUnavailable("返回异常") from e
    if not isinstance(translated, str) or not translated.strip():
        raise _EdgeUnavailable("返回空译文")
    return translated.strip()


# ---------- 备用通道：MyMemory ----------
def _request_chunk(client: httpx.Client, text: str, langpair: str, timeout: float) -> str:
    try:
        r = client.get(MYMEMORY_URL, params={"q": text, "langpair": langpair}, timeout=timeout)
    except httpx.HTTPError as e:
        raise FreeTranslateError(_net_error(e)) from e

    if r.status_code == 429:
        raise FreeTranslateQuotaError("免费翻译今日额度已用完，请明天再试")
    if r.status_code >= 400:
        raise FreeTranslateError(f"备用翻译服务 HTTP {r.status_code}")
    try:
        data = r.json()
    except ValueError as e:
        raise FreeTranslateError("备用翻译服务返回异常") from e

    details = str(data.get("responseDetails") or "")
    upper = details.upper()
    if data.get("quotaFinished") or "USED ALL AVAILABLE" in upper or "QUOTA" in upper and "FINISH" in upper:
        raise FreeTranslateQuotaError("免费翻译今日额度已用完，请明天再试")
    status = data.get("responseStatus")
    translated = (data.get("responseData") or {}).get("translatedText")
    if str(status) != "200" or not isinstance(translated, str) or not translated.strip():
        raise FreeTranslateError(details[:160] or "备用翻译服务返回异常")
    return html.unescape(translated).strip()


def _translate_mymemory(client: httpx.Client, raw: str, source_lang: str, target_lang: str,
                        on_piece, checkpoint, timeout: float) -> str:
    source = detect_language(raw) if not source_lang or str(source_lang).lower() == "auto" else source_lang
    src = locale_code(source)
    dst = locale_code(target_lang or "zh")
    if src == dst:
        if on_piece:
            on_piece(raw)
        return raw

    langpair = f"{src}|{dst}"
    pieces: list[str] = []
    for chunk in _split_text(raw):
        if checkpoint:
            checkpoint()
        lead = chunk[:len(chunk) - len(chunk.lstrip())]
        tail = chunk[len(chunk.rstrip()):]
        core = chunk.strip()
        if core:
            translated = _request_chunk(client, core, langpair, timeout)
            out_chunk = f"{lead}{translated}{tail}"
        else:
            out_chunk = chunk
        pieces.append(out_chunk)
        if on_piece:
            on_piece(out_chunk)
    return "".join(pieces).strip()


def translate_text(client: httpx.Client, text: str, source_lang: str = "auto", target_lang: str = "zh",
                   *, on_piece=None, checkpoint=None, timeout: float = 12.0) -> str:
    """翻译文本；优先 Bing/Edge 单次整段返回，失败时自动回退 MyMemory 分块翻译。"""
    raw = (text or "").strip()
    if not raw:
        return ""
    if checkpoint:
        checkpoint()

    source = str(source_lang or "auto").strip().lower()
    target = str(target_lang or "zh").strip().lower()
    if source == "auto":
        if detect_language(raw) == target or (target in ("zh-cn", "zh_cn", "zh-hans") and detect_language(raw) == "zh"):
            if on_piece:
                on_piece(raw)
            return raw
    elif ms_locale_code(source) == ms_locale_code(target):
        if on_piece:
            on_piece(raw)
        return raw

    key = (source, target, raw)
    cached = _cache_get(key) if len(raw) <= 4000 else None
    if cached is not None:
        if on_piece:
            on_piece(cached)
        return cached

    edge_err = ""
    if len(raw) <= EDGE_MAX_CHARS:
        try:
            out = _request_edge(client, raw, source, target, timeout=min(float(timeout), 8.0))
            if checkpoint:
                checkpoint()
            if on_piece:
                on_piece(out)
            if len(raw) <= 4000:
                _cache_put(key, out)
            return out
        except _EdgeUnavailable as e:
            edge_err = str(e)

    try:
        out = _translate_mymemory(client, raw, source, target, on_piece, checkpoint, timeout)
    except FreeTranslateQuotaError:
        raise
    except FreeTranslateError as e:
        if edge_err:
            raise FreeTranslateError(f"免费翻译暂不可用（Bing：{edge_err}；备用：{e}）") from e
        raise
    if len(raw) <= 4000:
        _cache_put(key, out)
    return out