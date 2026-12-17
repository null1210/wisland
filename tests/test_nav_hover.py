"""导航悬停切页的回归测试：快速横扫必须每一个标签都应答，且悬停高亮不能吞掉切页请求。"""
import os
import unittest
from unittest.mock import patch

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6 import QtGui, QtWidgets

from wisland.ui.nav import NavBar

ITEMS = [("home", "\ue900", "主页"), ("msg", "\ue901", "消息"), ("weather", "\ue902", "天气"),
         ("ctl", "\ue903", "控制"), ("clip", "\ue904", "剪贴板"), ("stash", "\ue905", "暂存")]


class NavHoverTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def make(self) -> NavBar:
        nav = NavBar(ITEMS, height=36)
        nav.resize(560, 36)
        nav.show()
        self.app.processEvents()
        return nav

    def move_to(self, nav: NavBar, i: int):
        """模拟鼠标落在第 i 个标签上（离屏环境没有真实光标，这里把命中结果钉死）。"""
        with patch.object(NavBar, "_cursor_index", return_value=i):
            nav._sync_hover(i)
            self.app.processEvents()

    def test_paint_sync_does_not_swallow_next_move(self):
        """paint 每帧的校正先把 _hover_i 改成 3，随后的真实 mouseMove 仍必须切页。"""
        nav = self.make()
        got = []
        nav.hovered.connect(got.append)
        nav._sync_hover(3, allow_switch=False, drift=False)     # 模拟 paint 的逐帧校正
        self.move_to(nav, 3)                                    # 真实 mouseMove 到达同一标签
        self.assertEqual(got, ["ctl"], "paint 校正后同索引的悬停被吞掉了")

    def test_fast_sweep_hits_every_tab(self):
        """连续快速横扫：每一跳都要发出切页，不允许因为太快丢掉中间的标签。"""
        nav = self.make()
        got = []
        nav.hovered.connect(got.append)
        seq = ["msg", "weather", "ctl", "clip", "stash"]
        for key in seq:
            self.move_to(nav, nav.keys().index(key))
        self.assertEqual(got, seq)

    def test_hover_circle_follows_cursor(self):
        """圆圈（_hover_i）必须始终等于指针所在标签，切页后不会残留在旧图标上。"""
        nav = self.make()
        self.move_to(nav, 4)
        self.assertEqual(nav._hover_i, 4)
        self.move_to(nav, 1)
        self.assertEqual(nav._hover_i, 1)
        self.assertEqual(nav.hover[1].target, 1.0)
        self.assertEqual(nav.hover[4].target, 0.0)

    def test_no_switch_when_already_current(self):
        """指针停在与当前页相同的标签上：不应该重复发切页。"""
        nav = self.make()
        got = []
        nav.hovered.connect(got.append)
        self.move_to(nav, 0)
        self.move_to(nav, 0)
        self.assertEqual(got, [])

    def test_repeated_commit_after_switch_is_noop(self):
        """已经切到该标签后，迟到的重复请求不应该再发一次。"""
        nav = self.make()
        got = []
        nav.hovered.connect(got.append)
        with patch.object(NavBar, "_cursor_index", return_value=2):
            nav._sync_hover(2)
            self.app.processEvents()
            nav.set_current("weather")          # 灵动岛收到 hovered 后会同步导航状态
            nav._hover_commit()                 # 迟到的重复请求
        self.assertEqual(got, ["weather"])


    def test_sync_cursor_reasserts_lost_request(self):
        """灵动岛在形变中丢掉了 hovered 信号：25ms 兜底要在 0.3s 内自己收敛。"""
        import time
        nav = self.make()
        got = []
        nav.hovered.connect(got.append)
        nav._last_reassert = time.perf_counter()     # 刚重申过，处在 0.3s 节流窗口里
        with patch.object(NavBar, "_cursor_index", return_value=4):
            nav.sync_cursor()
            nav.sync_cursor()
        self.assertEqual(got, [])
        nav._last_reassert = 0.0                     # 0.3s 过去了
        with patch.object(NavBar, "_cursor_index", return_value=4):
            nav.sync_cursor()
        self.assertEqual(got, ["clip"], "指针停在剪贴板上却一直没有补发切页")

    def test_icon_bounce_triggers_once_per_enter(self):
        """进入图标时顶满弹跳弹簧；同标签内移动不重复触发，离开后再回来会重新弹。"""
        nav = self.make()
        nav._sync_hover(2)
        self.assertEqual(nav.bounce[2].x, 1.0)
        self.assertEqual(nav.bounce[2].target, 0.0)

        nav.bounce[2].snap(0.42)
        nav._sync_hover(2)                      # 指针仍在同一图标上
        self.assertAlmostEqual(nav.bounce[2].x, 0.42)

        nav._sync_hover(4)
        self.assertEqual(nav.bounce[4].x, 1.0)
        nav._sync_hover(2)
        self.assertEqual(nav.bounce[2].x, 1.0, "离开后再次移入应重新触发弹跳")

    def test_icon_bounce_settles_and_resets_on_hide(self):
        nav = self.make()
        nav._sync_hover(3)
        for _ in range(90):
            nav.bounce[3].step(0.016)
        self.assertTrue(nav.bounce[3].rest)
        self.assertLess(abs(nav.bounce[3].x), 0.01)

        nav._sync_hover(3)
        nav.bounce[3].snap(1.0)
        nav.hide()
        self.assertEqual(nav.bounce[3].x, 0.0)

    def test_icon_bounce_paint_path(self):
        """弹跳中的图标绘制（缩放/旋转/上移）必须正常渲染，无异常。"""
        nav = self.make()
        nav._sync_hover(2)
        nav.bounce[2].snap(0.85)
        img = QtGui.QImage(560, 36, QtGui.QImage.Format.Format_ARGB32_Premultiplied)
        img.fill(0)
        nav.render(img)

    def test_sync_cursor_does_not_restart_animation_when_hover_is_unchanged(self):
        """指针不在标签上时，轮询兜底不能反复重启 16ms 动画定时器。"""
        nav = self.make()
        with patch.object(NavBar, "_cursor_index", return_value=-1):
            nav.sync_cursor()
            with patch.object(nav, "_kick") as kick:
                for _ in range(5):
                    nav.sync_cursor()
                kick.assert_not_called()
        nav._sync_hover(2)
        with patch.object(nav, "_kick") as kick:
            nav._sync_hover(2)
            nav._sync_hover(2)
            kick.assert_not_called()

    def test_stationary_cursor_does_not_chase_shifting_tab(self):
        """静止指针在导航栏上：标签宽度动画把邻项挪到指针下时不能来回切页空转。"""
        nav = self.make()
        got = []
        nav.hovered.connect(lambda k: (got.append(k), nav.set_current(k)))
        nav._last_switch = 0.0
        nav._last_move = 0.0
        nav._last_reassert = 0.0
        with patch.object(NavBar, "_cursor_index", return_value=2):
            nav._sync_hover(2, allow_switch=False, drift=True)
            self.app.processEvents()
        self.assertEqual(got, ["weather"])
        # 模拟切页后标签展开，固定光标点现在落在相邻标签上
        nav._last_reassert = 0.0
        with patch.object(NavBar, "_cursor_index", return_value=3):
            nav.sync_cursor()
            self.app.processEvents()
        self.assertEqual(got, ["weather"], "静止指针不应被标签位移动去反复切页")


if __name__ == "__main__":
    unittest.main()