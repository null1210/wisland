# -*- coding: utf-8 -*-
"""展开动画时长 / 展开默认页 / 新消息预览。"""
import unittest
from unittest.mock import patch

from PySide6 import QtWidgets

from wisland.core.config import cfg
from wisland.ui.anim import Spring, spring_for
from wisland.ui.compact import H_MSG, CompactView
from wisland.ui.island import Island
from wisland.ui.pages.base import Page


def step_response(k: float, r: float, seconds: float = 2.0) -> tuple[float, float]:
    """跑一遍 0 -> 1 的阶跃响应：-> (稳定到 2% 以内的时间, 最大过冲比例)。"""
    s = Spring(0.0, k, r, 0.0001)
    s.to(1.0)
    dt = 1 / 480
    settle, peak = seconds, 0.0
    i = 0
    while i * dt < seconds:
        s.step(dt)
        peak = max(peak, s.x)
        i += 1
        if settle == seconds and abs(s.x - 1.0) < 0.02:
            probe = Spring(s.x, k, r, 0.0001)
            probe.target, probe.v = 1.0, s.v
            stay = True
            for _ in range(90):
                probe.step(dt)
                if abs(probe.x - 1.0) >= 0.02:
                    stay = False
                    break
            if stay:
                settle = i * dt
    return settle, peak - 1.0


class ExpandMotionTests(unittest.TestCase):
    def test_default_expansion_takes_about_half_a_second_and_overshoots_a_little(self):
        k, r = spring_for(0.5, 0.4)
        settle, overshoot = step_response(k, r)
        self.assertGreater(settle, 0.4)
        self.assertLess(settle, 0.7)                 # 约 0.5 秒
        self.assertGreater(overshoot, 0.04)          # 有回弹，不是硬停
        self.assertLess(overshoot, 0.11)

    def test_duration_actually_slows_the_spring_down(self):
        fast, _ = step_response(*spring_for(0.30, 0.4))
        slow, _ = step_response(*spring_for(0.60, 0.4))
        self.assertLess(fast, slow * 0.8)


class PreviewAndDefaultPageTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def setUp(self):
        for override in (patch.dict(cfg.data, island={}), patch.object(cfg, "save")):
            override.start()
            self.addCleanup(override.stop)

    def make_island(self):
        pages = []
        for key in ("home", "msg", "weather"):
            page = Page()
            page.key = page.title = key
            page.glyph = ""
            pages.append(page)
        island = Island(pages)
        self.addCleanup(island.deleteLater)
        self.addCleanup(island.timer.stop)
        return island

    # ---------- 展开默认页 ----------
    def test_expand_opens_home_when_there_is_nothing_unread(self):
        island = self.make_island()
        self.assertEqual(island.unread, 0)
        self.assertEqual(island._open_page(), "home")

    def test_expand_opens_messages_when_something_is_unread(self):
        island = self.make_island()
        island.set_unread(2)
        self.assertEqual(island._open_page(), "msg")

    def test_unread_does_not_hijack_the_page_when_auto_open_is_off(self):
        cfg.set("island.msg_auto_open", False)
        island = self.make_island()
        island.set_unread(3)
        self.assertEqual(island._open_page(), "home")

    def test_expand_switches_to_the_default_page(self):
        island = self.make_island()
        island.expand()
        self.assertTrue(island.expanded)
        self.assertEqual(island._page_key, "home")
        island.collapse()
        island.set_unread(1)
        island.expand()
        self.assertEqual(island._page_key, "msg")

    def test_expand_spreads_along_the_docked_edge_before_growing_perpendicular(self):
        """贴底/顶先左右铺开再长高，贴左/右先上下铺开再变宽；两侧都要有明显伸出过程。"""
        dt = 1 / 60
        for edge in ("bottom", "top", "left", "right"):
            with self.subTest(edge=edge):
                cfg.set("island.edge", edge, save=False)
                island = self.make_island()
                sw0, sh0 = island.sw.x, island.sh.x
                island.expand("home")
                w, h = island.expanded_size()
                horiz = edge in ("top", "bottom")
                along, perp = (island.sw, island.sh) if horiz else (island.sh, island.sw)
                along0, perp0 = (sw0, sh0) if horiz else (sh0, sw0)
                along_goal, perp_goal = (w, h) if horiz else (h, w)
                # 第一拍：沿边方向已经朝完整宽度/高度展开，垂直方向暂时保持收起尺寸
                self.assertAlmostEqual(along.target, along_goal, delta=1.0)
                self.assertAlmostEqual(perp.target, perp0, delta=1.0)
                self.assertIsNotNone(island._expand_perp)
                # 跑 5 帧（约 83ms）：两侧已明显伸出，但垂直方向还没开始长
                for _ in range(5):
                    along.step(dt)
                    perp.step(dt)
                    island._advance_expand_motion()
                self.assertGreater(abs(along.x - along0), 30.0)
                self.assertLess(abs(perp.x - perp0), 1.0)
                self.assertAlmostEqual(perp.target, perp0, delta=1.0)
                # 继续跑到沿边方向跨过阈值：垂直方向启动，两段弹簧交叠完成
                for _ in range(240):
                    along.step(dt)
                    perp.step(dt)
                    island._advance_expand_motion()
                self.assertIsNone(island._expand_perp)
                self.assertAlmostEqual(perp.target, perp_goal, delta=1.0)
                self.assertAlmostEqual(along.x, along_goal, delta=2.0)
                self.assertAlmostEqual(perp.x, perp_goal, delta=2.0)

    # ---------- 新消息预览 ----------
    def test_new_message_preview_has_its_own_compact_mode(self):
        view = CompactView()
        self.assertEqual(view.mode(), "idle")
        view.set_msg({"kind": "wechat", "name": "微信", "sender": "张三", "time": 0})
        view.set_view("msg")
        self.assertEqual(view.mode(), "msg")
        w, h = view.size_hint()
        self.assertEqual(h, H_MSG)
        self.assertGreaterEqual(w, 250)
        self.assertLessEqual(w, 520)

    def test_long_sender_widens_the_capsule_but_stays_clamped(self):
        view = CompactView()
        view.set_msg({"kind": "qq", "name": "QQ", "sender": "短", "time": 0})
        view.set_view("msg")
        narrow, _ = view.size_hint()
        view.set_msg({"kind": "qq", "name": "QQ", "sender": "很长的群名称" * 6, "time": 0})
        wide, _ = view.size_hint()
        self.assertGreater(wide, narrow)
        self.assertLessEqual(wide, 520)

    def test_clearing_the_message_leaves_the_preview(self):
        view = CompactView()
        view.set_msg({"kind": "mail", "time": 0})
        view.set_view("msg")
        self.assertEqual(view.mode(), "msg")
        view.clear_msg()
        self.assertEqual(view.mode(), "idle")

    def test_preview_is_not_part_of_the_wheel_cycle(self):
        view = CompactView()
        view.set_msg({"kind": "wechat", "time": 0})
        view.set_view("msg")
        view.cycle_view(1)
        self.assertIn(view.view, view.views)

    def test_preview_rejects_unknown_views(self):
        view = CompactView()
        view.set_view("nope")
        self.assertEqual(view.view, "clock")

    def test_message_preview_temporarily_leaves_the_thin_strip(self):
        cfg.set("island.edge_strip", True)
        island = self.make_island()
        self.assertTrue(island.edge_strip)
        island.show_strip_briefly(2.0)      # 细边让位，预览才看得见
        self.assertFalse(island.edge_strip)

    def test_strip_is_left_alone_when_it_is_off(self):
        island = self.make_island()
        island.show_strip_briefly(2.0)
        self.assertFalse(island.edge_strip)