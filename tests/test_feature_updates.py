# -*- coding: utf-8 -*-
"""多语言、区县天气、侧边布局和消息正文展开的回归测试。"""
import io
import tarfile
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from PySide6 import QtCore, QtGui, QtWidgets

from wisland.core.config import cfg
from wisland.live.asr import clean_sense_voice_text, engine_for_language
from wisland.live.download import ModelDownloader, files_for
from wisland.live.translate import build_messages as build_live_messages
from wisland.services.notify import toast_body, toast_first_text
from wisland.services.translate import system_prompt
from wisland.services.weather import WeatherService, place_name
from wisland.ui.compact import (H_MSG, H_MSG_DETAIL, W_SIDE_MSG, W_SIDE_MSG_HOVER,
                                H_SIDE_MSG, H_SIDE_MSG_HOVER, W_SIDE_IDLE, H_SIDE_IDLE,
                                W_SIDE_MEDIA, H_SIDE_MEDIA, W_SIDE_ACT, H_SIDE_ACT,
                                W_SIDE_SUB, H_SIDE_SUB, CompactView)
from wisland.ui.island import SIDE_EXP_W, Island
from wisland.ui.pages.base import Page


class LanguageTests(unittest.TestCase):
    def test_text_translation_prompt_uses_the_requested_language_pair(self):
        prompt = system_prompt("en", "de")
        self.assertIn("英语", prompt)
        self.assertIn("德语", prompt)
        self.assertNotIn("固定日语", prompt)

    def test_live_prompt_and_engine_follow_the_selected_language(self):
        messages = build_live_messages("Hello", [], "en", "ja")
        self.assertIn("英语", messages[0]["content"])
        self.assertIn("日语", messages[0]["content"])
        self.assertEqual(engine_for_language("ja"), "parakeet")
        for lang in ("auto", "zh", "en", "ko", "yue"):
            self.assertEqual(engine_for_language(lang), "sensevoice")

    def test_sense_voice_tags_are_not_shown_as_subtitles(self):
        self.assertEqual(clean_sense_voice_text("<|zh|><|NEUTRAL|><|Speech|><|woitn|>开放时间"), "开放时间")

    def test_multilingual_download_does_not_redownload_the_japanese_model(self):
        auto = [item[0] for item in files_for("auto")]
        ja = [item[0] for item in files_for("ja")]
        self.assertTrue(any("sense-voice" in x for x in auto))
        self.assertFalse(any("parakeet" in x for x in auto))
        self.assertTrue(any("parakeet" in x for x in ja))

    def test_sensevoice_archive_extracts_only_model_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive = root / "sense-voice-multilingual.tar.bz2"
            with tarfile.open(archive, "w:bz2") as tf:
                for name, payload in (("tokens.txt", b"tokens"), ("model.int8.onnx", b"model")):
                    info = tarfile.TarInfo("model-folder/" + name)
                    info.size = len(payload)
                    tf.addfile(info, io.BytesIO(payload))
                info = tarfile.TarInfo("../must-not-be-written.txt")
                info.size = 1
                tf.addfile(info, io.BytesIO(b"x"))
            downloader = ModelDownloader(language="auto")
            with patch("wisland.live.download.MODELS", root):
                downloader._extract_sensevoice(archive)
                folder = root / "sense-voice-zh-en-ja-ko-yue-int8"
                self.assertEqual((folder / "tokens.txt").read_bytes(), b"tokens")
                self.assertEqual((folder / "model.int8.onnx").read_bytes(), b"model")
            self.assertFalse(archive.exists())
            self.assertFalse((root.parent / "must-not-be-written.txt").exists())


class WeatherAndNoticeTests(unittest.TestCase):
    def test_place_name_distinguishes_districts_and_removes_duplicate_levels(self):
        self.assertEqual(place_name({"name": "武乡县", "admin2": "长治市", "admin1": "山西省", "country": "中国"}),
                         "武乡县 · 长治市 · 山西省 · 中国")
        self.assertEqual(place_name({"name": "长治市", "admin2": "长治市", "admin1": "山西省"}),
                         "长治市 · 山西省")

    def test_geocode_retains_all_admin_levels(self):
        response = SimpleNamespace(
            json=lambda: {"results": [{"name": "武乡县", "latitude": 36.83, "longitude": 112.86,
                                       "country": "中国", "country_code": "CN", "admin1": "山西省",
                                       "admin2": "长治市", "admin3": "武乡县", "feature_code": "ADM3"}]},
            raise_for_status=lambda: None)
        client = SimpleNamespace(get=Mock(return_value=response))
        items = WeatherService.geocode(SimpleNamespace(_client=client), "Example", limit=8)
        self.assertEqual(items[0]["admin1"], "山西省")
        self.assertEqual(items[0]["admin2"], "长治市")
        self.assertEqual(items[0]["feature_code"], "ADM3")
        self.assertEqual(client.get.call_args.kwargs["params"]["count"], 8)

    def test_offline_district_search_returns_exact_coordinates_and_city_children(self):
        from wisland.services.districts import search_china
        county = search_china("武乡县")[0]
        self.assertEqual(county["admin2"], "长治市")
        self.assertAlmostEqual(county["lat"], 36.837865)
        self.assertAlmostEqual(county["lon"], 112.86396)
        names = [item["name"] for item in search_china("长治", limit=20)]
        self.assertIn("长治市", names)
        self.assertIn("武乡县", names)
        self.assertIn("上党区", names)

    def test_adding_a_district_saves_its_name_and_exact_coordinates(self):
        service = SimpleNamespace(cities=lambda: [], _save=Mock(), refresh=Mock(),
                                  city_added=SimpleNamespace(emit=Mock()))
        WeatherService.add_city_result(service, "武乡县", {
            "name": "武乡县", "admin2": "长治市", "admin1": "山西省", "country": "中国",
            "lat": 36.837, "lon": 112.864})
        saved = service._save.call_args.args[0][0]
        self.assertIn("武乡县", saved["name"])
        self.assertIn("长治市", saved["name"])
        self.assertEqual(saved["lat"], 36.837)
        self.assertEqual(saved["lon"], 112.864)

    def test_toast_sender_and_body_are_extracted_separately(self):
        payload = "<toast><visual><binding><text>张三</text><text>项目 &amp; 进度</text><text>今晚八点见</text></binding></visual></toast>"
        self.assertEqual(toast_first_text(payload), "张三")
        self.assertEqual(toast_body(payload), "项目 & 进度\n今晚八点见")


class CompactAndSideLayoutTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def setUp(self):
        for override in (patch.dict(cfg.data, island={}), patch.object(cfg, "save")):
            override.start()
            self.addCleanup(override.stop)

    def make_island(self, edge="left", keys=("home", "msg", "weather", "trans")):
        cfg.set("island.edge", edge)
        pages = []
        for key in keys:
            page = Page()
            page.key = page.title = key
            pages.append(page)
        island = Island(pages)
        self.addCleanup(island.deleteLater)
        self.addCleanup(island.timer.stop)
        return island

    def test_hover_adds_a_real_body_block_and_vertical_mode_is_taller(self):
        view = CompactView()
        view.set_msg({"kind": "wechat", "name": "微信", "sender": "张三", "text": "今晚八点见", "time": 0})
        view.set_view("msg")
        normal = view.size_hint()
        view.set_msg_hover(True)
        hovered = view.size_hint()
        self.assertEqual(normal[1], H_MSG)
        self.assertEqual(hovered[1], H_MSG + H_MSG_DETAIL)
        view.vertical = True
        view.set_msg_hover(False)
        vw, vh = view.size_hint()
        view.set_msg_hover(True)
        ew, eh = view.size_hint()
        self.assertGreater(eh, vh + 80)
        self.assertGreaterEqual(ew, vw)

    def test_message_preview_paints_in_horizontal_and_vertical_modes(self):
        view = CompactView()
        view.badges = {"wechat": 2}
        view.set_msg({"kind": "wechat", "name": "微信", "sender": "张三", "text": "今晚八点见", "time": 0})
        view.set_view("msg")
        for vertical in (False, True):
            view.vertical = vertical
            view.set_msg_hover(True)
            w, h = view.size_hint()
            image = QtGui.QImage(int(w) + 20, int(h) + 20, QtGui.QImage.Format.Format_ARGB32)
            image.fill(QtCore.Qt.GlobalColor.transparent)
            painter = QtGui.QPainter(image)
            view.paint(painter, QtCore.QRectF(10, 10, w, h), 1.0, 0.0)
            painter.end()
            self.assertFalse(image.isNull())

    def test_pet_view_is_removed_and_old_config_falls_back_to_clock(self):
        view = CompactView()
        self.assertEqual(view.views, ["clock", "music"])
        view.set_view("pet")
        self.assertEqual(view.view, "clock")
        self.assertFalse(hasattr(view, "pet"))

    def test_left_and_right_expansion_use_portrait_panels_and_compact_navigation(self):
        for edge in ("left", "right"):
            island = self.make_island(edge)
            w, h = island.expanded_size()
            self.assertEqual(w, SIDE_EXP_W)
            self.assertGreater(h, w)
            self.assertTrue(island.nav.icons_only)
            island.expand()
            self.assertEqual(island.target_size()[0], SIDE_EXP_W)

    def test_every_side_view_is_vertical_and_paints(self):
        """左右吸附：时间、音乐、字幕、提示、消息五种收起态都应是窄高的竖排。"""
        view = CompactView()
        view.vertical = True
        view.weather = ("\ue9ca", " -4°", None)
        view.badges = {"wechat": 2}

        def draw(name, expected):
            self.assertEqual(view.size_hint(), expected, name)
            if name != "subtitle":
                self.assertLess(expected[0], expected[1], name)
            w, h = view.size_hint()
            image = QtGui.QImage(int(w) + 20, int(h) + 20, QtGui.QImage.Format.Format_ARGB32)
            image.fill(QtCore.Qt.GlobalColor.transparent)
            painter = QtGui.QPainter(image)
            view.paint(painter, QtCore.QRectF(10, 10, w, h), 1.0, 0.6)
            painter.end()
            self.assertFalse(image.isNull(), name)

        def idle():
            view.set_view("clock")
        idle(); draw("idle", (W_SIDE_IDLE, H_SIDE_IDLE))

        def media():
            view.set_view("music")
            view.media = {"title": "花の塔", "artist": "さユり", "playing": True}
        media(); draw("media", (W_SIDE_MEDIA, H_SIDE_MEDIA))

        def subtitle():
            view.set_sub_running(True)
            view.set_sub("きょうはいい天気ですね", "今天天气真不错")
        subtitle(); draw("subtitle", (W_SIDE_SUB, H_SIDE_SUB))
        view.set_sub_running(False)

        def activity():
            view.show_activity({"type": "volume", "value": 0.62}, 5)
        activity(); draw("activity", (W_SIDE_ACT, H_SIDE_ACT))
        view.activity = None

        def msg():
            view.set_view("msg")
            view.set_msg({"kind": "qq", "name": "QQ", "sender": "张三", "text": "今晚八点见", "time": 0})
            view.set_msg_hover(False)
        msg(); draw("msg", (W_SIDE_MSG, H_SIDE_MSG))

        def msg_hover():
            view.set_msg_hover(True)
        msg_hover(); draw("msg_hover", (W_SIDE_MSG_HOVER, H_SIDE_MSG_HOVER))

    def test_navbar_hover_switch_is_immediate(self):
        from wisland.ui.nav import NavBar
        nav = NavBar([("home", "A", "主页"), ("msg", "B", "消息"), ("weather", "C", "天气")])
        nav.resize(320, 36)
        nav.show()
        self.addCleanup(nav.deleteLater)
        got = []
        nav.hovered.connect(got.append)
        self.app.processEvents()
        pos = nav._rects()[1].center()
        self._move(nav, pos)
        self.app.processEvents()
        self.assertEqual(got, ["msg"])             # 不设停留时间，移上去就切

    def test_navbar_fast_pass_switches_only_for_entered_items(self):
        from wisland.ui.nav import NavBar
        nav = NavBar([("home", "A", "主页"), ("msg", "B", "消息"), ("weather", "C", "天气")])
        nav.resize(320, 36)
        nav.show()
        self.addCleanup(nav.deleteLater)
        got = []
        nav.hovered.connect(got.append)
        self.app.processEvents()
        rects = nav._rects()
        self._move(nav, rects[2].center())
        self.app.processEvents()
        self.assertEqual(got, ["weather"])        # 划过就切
        self._move(nav, rects[0].center())        # 划回当前项：不重复发
        self.app.processEvents()
        self.assertEqual(got, ["weather"])

    @staticmethod
    def _move(nav, pos):
        ev = QtGui.QMouseEvent(QtCore.QEvent.Type.MouseMove, pos, nav.mapToGlobal(pos.toPoint()),
                               QtCore.Qt.MouseButton.NoButton, QtCore.Qt.MouseButton.NoButton,
                               QtCore.Qt.KeyboardModifier.NoModifier)
        QtWidgets.QApplication.sendEvent(nav, ev)

    def test_hovering_message_does_not_open_the_whole_application(self):
        for edge in ("left", "right"):
            with self.subTest(edge=edge):
                island = self.make_island(edge)
                island.compact.set_msg({"kind": "qq", "name": "QQ", "sender": "同学",
                                        "text": "具体消息", "time": 0})
                island.compact.set_view("msg")
                self.assertEqual(island.target_size(), (W_SIDE_MSG, H_SIDE_MSG))
                island._set_msg_hover(True)
                self.assertFalse(island.expanded)
                self.assertTrue(island.compact.msg_hover)
                self.assertEqual(island.target_size(), (W_SIDE_MSG_HOVER, H_SIDE_MSG_HOVER))
                island._set_msg_hover(False)
                self.assertFalse(island.compact.msg_hover)

    def test_msg_preview_outward_slide_flows_into_message_tab(self):
        """正文子窗口真正展开后鼠标向外滑出：直接顺势展开到「消息」Tab，而不是先塌回胶囊。"""
        island = self.make_island("top")
        island.set_unread(2)
        island.compact.badges = {"wechat": 2}
        island.compact.set_msg({"kind": "wechat", "name": "微信", "sender": "张三",
                                "text": "今晚八点见", "time": 0})
        island.compact.set_view("msg")
        with patch.object(island, "_inside", return_value=True), \
                patch("wisland.ui.island.user32.GetAsyncKeyState", return_value=0):
            island._poll_hover()
        self.assertTrue(island._msg_hover)
        self.assertEqual(island.target_size()[1], H_MSG + H_MSG_DETAIL)
        self.assertFalse(island._msg_hover_seen)

        # 等尺寸弹簧长到子窗口完全可见
        w, h = island.target_size()
        island.sw.snap(w)
        island.sh.snap(h)
        with patch.object(island, "_inside", return_value=True):
            island._poll_hover()
        self.assertTrue(island._msg_hover_seen)

        # 鼠标向外滑出子窗口 -> 直接展开到消息 Tab，内容仍保留着淡出，避免瞬间抽走
        with patch.object(island, "_inside", return_value=False):
            island._poll_hover()
        self.assertTrue(island.expanded)
        self.assertEqual(island._page_key, "msg")
        self.assertFalse(island._msg_hover)
        self.assertTrue(island.compact.msg_hover, "衔接到消息页时正文块应平滑淡出")
        island._clear_compact_msg_visual()
        self.assertFalse(island.compact.msg_hover)

    def test_msg_preview_quick_pass_does_not_open_message_tab(self):
        """只是从消息预览上快速划过、子窗口尚未展开时离开：不应误触发展开整个面板。"""
        island = self.make_island("top")
        island.compact.set_msg({"kind": "wechat", "name": "微信", "sender": "李四",
                                "text": "临时消息", "time": 0})
        island.compact.set_view("msg")
        with patch.object(island, "_inside", return_value=True), \
                patch("wisland.ui.island.user32.GetAsyncKeyState", return_value=0):
            island._poll_hover()
        self.assertTrue(island._msg_hover)
        self.assertFalse(island._msg_hover_seen)
        with patch.object(island, "_inside", return_value=False):
            island._poll_hover()
        self.assertFalse(island.expanded)
        self.assertFalse(island.compact.msg_hover)

    def _multi_download_tasks(self):
        return [
            {"id": "a", "name": "电影.mkv", "app": "Edge", "percent": 40.0, "received": 40,
             "total": 100, "speed": 10.0, "state": "downloading"},
            {"id": "b", "name": "资料.zip", "app": "迅雷", "percent": 20.0, "received": 20,
             "total": 100, "speed": 5.0, "state": "downloading"},
        ]

    def test_multi_download_hover_expands_task_list_and_flows_into_control_tab(self):
        """多个下载任务：悬停纵向展开各任务进度条，向外滑出直接衔接到控制 Tab。"""
        island = self.make_island("top", keys=("home", "msg", "ctl"))
        island.compact.set_download(self._multi_download_tasks())
        base_w, base_h = island.target_size()
        with patch.object(island, "_inside", return_value=True), \
                patch("wisland.ui.island.user32.GetAsyncKeyState", return_value=0):
            island._poll_hover()
        self.assertTrue(island._dl_hover)
        self.assertTrue(island.compact.download_hover)
        self.assertFalse(island.expanded)
        w, h = island.target_size()
        self.assertGreater(h, base_h)
        self.assertGreaterEqual(w, base_w)
        self.assertFalse(island._dl_hover_seen)

        # 等弹簧长到列表真正展开
        island.sw.snap(w)
        island.sh.snap(h)
        with patch.object(island, "_inside", return_value=True):
            island._poll_hover()
        self.assertTrue(island._dl_hover_seen)

        # 鼠标向外滑出 -> 直接展开到控制 Tab，列表保留并随胶囊淡出
        with patch.object(island, "_inside", return_value=False):
            island._poll_hover()
        self.assertTrue(island.expanded)
        self.assertEqual(island._page_key, "ctl")
        self.assertFalse(island._dl_hover)
        self.assertTrue(island.compact.download_hover, "衔接控制页时列表应保留并平滑淡出")
        island._clear_compact_dl_visual()
        self.assertFalse(island.compact.download_hover)

    def test_multi_download_quick_pass_does_not_open_control_tab(self):
        """只是从下载预览上快速划过、列表尚未展开时离开：不误触发展开控制页。"""
        island = self.make_island("top", keys=("home", "msg", "ctl"))
        island.compact.set_download(self._multi_download_tasks())
        with patch.object(island, "_inside", return_value=True), \
                patch("wisland.ui.island.user32.GetAsyncKeyState", return_value=0):
            island._poll_hover()
        self.assertTrue(island._dl_hover)
        self.assertFalse(island._dl_hover_seen)
        with patch.object(island, "_inside", return_value=False):
            island._poll_hover()
        self.assertFalse(island.expanded)
        self.assertFalse(island.compact.download_hover)

    def test_single_download_hover_opens_control_tab_without_list(self):
        island = self.make_island("top", keys=("home", "msg", "ctl"))
        island.compact.set_download([self._multi_download_tasks()[0]])
        self.assertFalse(island.compact.download_multi())
        with patch.object(island, "_inside", return_value=True), \
                patch("wisland.ui.island.user32.GetAsyncKeyState", return_value=0):
            island._poll_hover()
            self.assertFalse(island._dl_hover)
            island._hover_since = 0.0
            island._poll_hover()
        self.assertTrue(island.expanded)
        self.assertEqual(island._page_key, "ctl")


if __name__ == "__main__":
    unittest.main()
