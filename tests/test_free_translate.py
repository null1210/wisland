# -*- coding: utf-8 -*-
"""免费翻译模块（Edge/Bing 主通道 + MyMemory 备用）单元测试。"""
import unittest

from wisland.core import free_translate as ft
from wisland.core.free_translate import (
    EDGE_URL,
    FreeTranslateError,
    FreeTranslateQuotaError,
    MYMEMORY_URL,
    TranslationCancelled,
    clear_cache,
    detect_language,
    locale_code,
    ms_locale_code,
    translate_text,
    _split_text,
    MAX_CHUNK_BYTES,
)


class FakeResponse:
    def __init__(self, payload, status_code=200):
        self._payload = payload
        self.status_code = status_code
        self.text = str(payload)

    def json(self):
        return self._payload


class FakeClient:
    def __init__(self, edge_handler=None, my_handler=None, edge_status=200):
        self.calls = []
        self.posts = []
        self.edge_handler = edge_handler
        self.my_handler = my_handler
        self.edge_status = edge_status

    def post(self, url, params=None, json=None, timeout=None):
        self.posts.append({"url": url, "params": dict(params or {}), "json": json, "timeout": timeout})
        if self.edge_handler:
            return self.edge_handler(params, json)
        if self.edge_status != 200:
            return FakeResponse({}, self.edge_status)
        text = json[0] if isinstance(json, list) and json else str(json)
        return FakeResponse([{"detectedLanguage": {"language": "en"},
                              "translations": [{"text": f"<{text}>", "to": params.get("to")}]}])

    def get(self, url, params=None, timeout=None):
        self.calls.append({"url": url, "params": dict(params or {}), "timeout": timeout})
        if self.my_handler:
            return self.my_handler(params)
        q = params["q"]
        return FakeResponse({
            "responseStatus": 200,
            "responseData": {"translatedText": f"<{q}>"},
            "responseDetails": "",
        })


class DetectLocaleTests(unittest.TestCase):
    def setUp(self):
        clear_cache()

    def test_detect_common_languages(self):
        self.assertEqual(detect_language("今日はいい天気ですね"), "ja")
        self.assertEqual(detect_language("안녕하세요 반갑습니다"), "ko")
        self.assertEqual(detect_language("你好，今天天气怎么样？"), "zh")
        self.assertEqual(detect_language("Здравствуйте, как дела?"), "ru")
        self.assertEqual(detect_language("สวัสดีครับ"), "th")
        self.assertEqual(detect_language("Xin chào, bạn khỏe không?"), "vi")
        self.assertEqual(detect_language("The weather is very nice today."), "en")
        self.assertEqual(detect_language("Bonjour, comment allez-vous aujourd'hui ?"), "fr")
        self.assertEqual(detect_language("Guten Morgen, wie geht es dir?"), "de")
        self.assertEqual(detect_language("Buenos días, ¿cómo estás hoy?"), "es")

    def test_locale_mapping(self):
        self.assertEqual(locale_code("zh"), "zh-CN")
        self.assertEqual(locale_code("zh_tw"), "zh-TW")
        self.assertEqual(locale_code("en"), "en-GB")
        self.assertEqual(ms_locale_code("zh"), "zh-Hans")
        self.assertEqual(ms_locale_code("zh_tw"), "zh-Hant")
        self.assertEqual(ms_locale_code("en"), "en")
        self.assertEqual(ms_locale_code("ja"), "ja")
        self.assertEqual(ms_locale_code("yue"), "yue")


class SplitTests(unittest.TestCase):
    def test_short_text_single_chunk(self):
        self.assertEqual(_split_text("Hello world."), ["Hello world."])

    def test_long_text_respects_byte_limit_and_keeps_content(self):
        text = ("这是一个很长的段落，用来测试分块是否会超过接口限制。" * 30) + "\n" + ("End. " * 40)
        chunks = _split_text(text)
        self.assertGreater(len(chunks), 1)
        self.assertEqual("".join(chunks), text)
        for chunk in chunks:
            self.assertLessEqual(len(chunk.encode("utf-8")), MAX_CHUNK_BYTES)
            self.assertTrue(chunk)


class EdgePrimaryTests(unittest.TestCase):
    def setUp(self):
        clear_cache()

    def test_auto_language_uses_edge_without_from(self):
        client = FakeClient()
        out = translate_text(client, "Good morning, how are you today?", "auto", "zh")
        self.assertEqual(out, "<Good morning, how are you today?>")
        self.assertEqual(len(client.posts), 1)
        self.assertEqual(client.posts[0]["url"], EDGE_URL)
        self.assertEqual(client.posts[0]["params"]["to"], "zh-Hans")
        self.assertEqual(client.posts[0]["params"]["isEnterpriseClient"], "false")
        self.assertNotIn("from", client.posts[0]["params"])
        self.assertEqual(client.posts[0]["json"], ["Good morning, how are you today?"])
        self.assertEqual(client.calls, [])

    def test_explicit_language_mapped_to_microsoft_code(self):
        client = FakeClient()
        out = translate_text(client, "你好，世界", "zh", "en")
        self.assertEqual(out, "<你好，世界>")
        self.assertEqual(client.posts[0]["params"]["from"], "zh-Hans")
        self.assertEqual(client.posts[0]["params"]["to"], "en")

    def test_same_language_returns_text_without_request(self):
        client = FakeClient()
        self.assertEqual(translate_text(client, "你好，世界", "zh", "zh"), "你好，世界")
        self.assertEqual(translate_text(client, "你好，世界", "auto", "zh"), "你好，世界")
        self.assertEqual(client.posts, [])
        self.assertEqual(client.calls, [])

    def test_long_text_sent_in_single_edge_request(self):
        client = FakeClient()
        text = "Hello world. " * 200
        pieces = []
        out = translate_text(client, text, "auto", "zh", on_piece=pieces.append)
        self.assertEqual(len(client.posts), 1)
        self.assertEqual(client.posts[0]["json"], [text.strip()])
        self.assertEqual(pieces, [out])
        self.assertEqual(client.calls, [])

    def test_edge_html_entities_and_newlines_kept(self):
        client = FakeClient(edge_handler=lambda p, j: FakeResponse([
            {"translations": [{"text": "你好，世界。\n这是一个测试。"}]}]))
        self.assertEqual(translate_text(client, "Hello world.\nThis is a test.", "auto", "zh"),
                         "你好，世界。\n这是一个测试。")

    def test_cache_makes_repeat_instant(self):
        client = FakeClient()
        a = translate_text(client, "后面", "zh", "en")
        b = translate_text(client, "后面", "zh", "en")
        self.assertEqual(a, b)
        self.assertEqual(len(client.posts), 1)

    def test_checkpoint_cancels_after_edge_response(self):
        client = FakeClient()
        n = {"i": 0}

        def checkpoint():
            n["i"] += 1
            if n["i"] >= 2:
                raise TranslationCancelled()

        with self.assertRaises(TranslationCancelled):
            translate_text(client, "Hello world", "en", "zh", checkpoint=checkpoint)


class MyMemoryFallbackTests(unittest.TestCase):
    def setUp(self):
        clear_cache()

    def test_edge_failure_falls_back_to_mymemory(self):
        client = FakeClient(edge_status=503)
        out = translate_text(client, "Good morning, how are you today?", "auto", "zh")
        self.assertEqual(len(client.posts), 1)
        self.assertEqual(len(client.calls), 1)
        self.assertEqual(client.calls[0]["url"], MYMEMORY_URL)
        self.assertEqual(client.calls[0]["params"]["langpair"], "en-GB|zh-CN")
        self.assertEqual(out, "<Good morning, how are you today?>")

    def test_mymemory_html_unescape(self):
        client = FakeClient(edge_status=503, my_handler=lambda p: FakeResponse(
            {"responseStatus": 200, "responseData": {"translatedText": "&quot;你好&quot;，世界"}}))
        self.assertEqual(translate_text(client, "Hello", "en", "zh"), '"你好"，世界')

    def test_mymemory_chunks_long_text_and_streams_pieces(self):
        client = FakeClient(edge_status=503)
        text = "Hello world. " * 80
        pieces = []
        out = translate_text(client, text, "auto", "zh", on_piece=pieces.append)
        self.assertGreater(len(client.calls), 1)
        for call in client.calls:
            self.assertEqual(call["params"]["langpair"], "en-GB|zh-CN")
            self.assertLessEqual(len(call["params"]["q"].encode("utf-8")), MAX_CHUNK_BYTES)
        self.assertEqual("".join(pieces), out)
        self.assertTrue(out.startswith("<Hello world."))

    def test_mymemory_checkpoint_cancels(self):
        client = FakeClient(edge_status=503)
        calls = {"n": 0}

        def checkpoint():
            calls["n"] += 1
            if calls["n"] >= 3:
                raise TranslationCancelled()

        with self.assertRaises(TranslationCancelled):
            translate_text(client, "Hello world. " * 80, "en", "zh", checkpoint=checkpoint)
        self.assertLessEqual(len(client.calls), 1)

    def test_mymemory_quota_error(self):
        client = FakeClient(edge_status=503, my_handler=lambda p: FakeResponse({
            "responseStatus": 429,
            "quotaFinished": True,
            "responseDetails": "MYMEMORY WARNING: YOU USED ALL AVAILABLE FREE TRANSLATIONS FOR TODAY",
            "responseData": {"translatedText": ""},
        }))
        with self.assertRaises(FreeTranslateQuotaError) as ctx:
            translate_text(client, "Hello world", "en", "zh")
        self.assertIn("额度", str(ctx.exception))

    def test_both_channels_fail_reports_combined_error(self):
        client = FakeClient(edge_status=503, my_handler=lambda p: FakeResponse({
            "responseStatus": 403, "responseData": {"translatedText": ""},
            "responseDetails": "INVALID LANGUAGE PAIR"}))
        with self.assertRaises(FreeTranslateError) as ctx:
            translate_text(client, "Hello", "en", "zh")
        msg = str(ctx.exception)
        self.assertIn("Bing", msg)
        self.assertIn("备用", msg)

    def test_network_error_falls_back(self):
        class TimeoutPostClient(FakeClient):
            def post(self, url, params=None, json=None, timeout=None):
                self.posts.append({"url": url})
                import httpx
                raise httpx.ReadTimeout("timeout")

        client = TimeoutPostClient()
        out = translate_text(client, "Hello world", "en", "zh")
        self.assertEqual(len(client.calls), 1)
        self.assertEqual(out, "<Hello world>")


class ServiceConfigTests(unittest.TestCase):
    def test_translate_service_has_no_deepseek_key_requirement(self):
        import inspect
        import wisland.services.translate as svc
        src = inspect.getsource(svc)
        self.assertNotIn("api.deepseek.com", src)
        self.assertNotIn("translate.api_key", src)
        self.assertIn("prewarm", src)
        self.assertTrue(svc.friendly_error(FreeTranslateQuotaError("免费翻译今日额度已用完，请明天再试")))
        self.assertIn("翻译", svc.system_prompt("zh", "en"))

    def test_live_translator_uses_free_provider(self):
        import inspect
        from wisland.live.translate import Translator
        src = inspect.getsource(Translator)
        self.assertNotIn("api_key", src)
        self.assertNotIn("DeepSeek", src)
        self.assertEqual(Translator({}).last_provider, "free")

    def test_shared_client_headers(self):
        c = ft.shared_client()
        try:
            self.assertIn("Edg/", c.headers.get("User-Agent", ""))
            self.assertIn("application/json", c.headers.get("Content-Type", ""))
        finally:
            pass


if __name__ == "__main__":
    unittest.main()