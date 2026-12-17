# -*- coding: utf-8 -*-
"""收起态暂存箱：拖入张开、放下显示小箱子、直接拖出与回退。"""
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from PySide6 import QtCore, QtGui, QtTest, QtWidgets

from wisland.core.config import cfg
from wisland.services.stash import StashService
from wisland.ui import compact as compact_mod
from wisland.ui.compact import CompactView
from wisland.ui.island import Island
from wisland.ui.pages.base import Page
from wisland.ui.pages.stash import StashDropFilter, file_mime, text_mime

Qt = QtCore.Qt


def external_file_mime(path: str) -> QtCore.QMimeData:
    mime = QtCore.QMimeData()
    mime.setUrls([QtCore.QUrl.fromLocalFile(path)])
    return mime


def render_compact(cv: CompactView, w: float, h: float):
    img = QtGui.QImage(int(w) + 20, int(h) + 20, QtGui.QImage.Format.Format_ARGB32)
    img.fill(QtGui.QColor(0, 0, 0, 0))
    p = QtGui.QPainter(img)
    try:
        cv.paint(p, QtCore.QRectF(10, 10, w, h), 1.0, 0.0)
    finally:
        p.end()
    return img


class CompactStashViewTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def test_drop_prompt_and_stash_box_modes_and_sizes(self):
        cv = CompactView()
        base = cv.size_hint()
        cv.set_stash_drop(True)
        self.assertEqual(cv.mode(), "stash_drop")
        self.assertEqual(cv.size_hint(), (compact_mod.W_STASH_DROP, compact_mod.H_STASH_DROP))
        self.assertGreater(cv.size_hint()[1], base[1])
        render_compact(cv, *cv.size_hint())

        cv.set_stash_drop(False)
        self.assertNotEqual(cv.mode(), "stash_drop")
        items = [
            {"id": 1, "kind": "file", "name": "很长的报告文件名称.pdf", "path": r"C:\tmp\a.pdf"},
            {"id": 2, "kind": "text", "text": "第一行\n第二行"},
            {"id": 3, "kind": "file", "name": "资料", "path": r"C:\tmp\dir"},
            {"id": 4, "kind": "text", "text": "第四条不显示"},
        ]
        cv.set_stash_box(items, (4, 3))
        self.assertEqual(cv.mode(), "stash")
        self.assertTrue(cv.busy(), "刚放入时保留入场淡入动画")
        cv._view_t -= 2.0
        cv._mode_t -= 2.0
        self.assertFalse(cv.busy(), "静态暂存箱不应持续空转帧")
        w, h = cv.size_hint()
        self.assertEqual(w, compact_mod.W_STASH)
        self.assertEqual(h, compact_mod.STASH_BASE_H + compact_mod.STASH_ROWS_MAX * compact_mod.STASH_ROW_H)
        self.assertEqual(cv.stash_counts, (4, 3))
        render_compact(cv, w, h)
        # 最多显示最近三条；点中第一条、第三条，第四条区域不命中
        rows = compact_mod.CompactView._stash_row_rects(QtCore.QRectF(0, 0, w, h), items)
        self.assertEqual(len(rows), compact_mod.STASH_ROWS_MAX)
        body = QtCore.QRectF(0, 0, w, h)
        hit = cv.stash_row_at(rows[0][1].center(), body)
        self.assertEqual(hit["id"], 1)
        self.assertIsNone(cv.stash_row_at(QtCore.QPointF(w - 2, h - 4), body))

        # 悬停高亮行也能正常绘制
        cv.stash_hover_id = 2
        render_compact(cv, w, h)

        cv.vertical = True
        self.assertEqual(cv.size_hint()[0], compact_mod.W_SIDE_STASH)
        render_compact(cv, *cv.size_hint())

        cv.clear_stash_all()
        self.assertNotEqual(cv.mode(), "stash")
        self.assertFalse(cv.stash_box)

    def test_stash_box_empty_clears_and_single_item_height(self):
        cv = CompactView()
        cv.set_stash_box([{"id": 1, "kind": "text", "text": "hi"}])
        self.assertEqual(cv.mode(), "stash")
        self.assertEqual(cv.size_hint()[1], compact_mod.STASH_BASE_H + compact_mod.STASH_ROW_H)
        self.assertEqual(cv.stash_counts, (0, 1))
        cv.set_stash_box([])
        self.assertFalse(cv.stash_box)
        self.assertNotEqual(cv.mode(), "stash")


class FakeHookIsland(QtWidgets.QWidget):
    def __init__(self):
        super().__init__()
        self.events = []

    def external_drag_over(self, on):
        self.events.append(("over", bool(on)))

    def external_drop(self):
        self.events.append(("drop",))


class StashDropFilterHookTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def test_drag_enter_leave_drop_call_island_hooks(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "box.txt"
            src.write_text("x", encoding="utf-8")
            service = StashService(store_path=root / "stash.json")
            self.addCleanup(service.deleteLater)
            island = FakeHookIsland()
            self.addCleanup(island.deleteLater)
            receiver = StashDropFilter(island, service)
            accepted = Mock()
            receiver.accepted.connect(accepted)

            fm = external_file_mime(str(src))
            enter = QtGui.QDragEnterEvent(QtCore.QPoint(4, 4), Qt.DropAction.CopyAction, fm,
                                          Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertTrue(receiver.eventFilter(island, enter))
            self.assertEqual(island.events, [("over", True)])

            move = QtGui.QDragMoveEvent(QtCore.QPoint(8, 8), Qt.DropAction.CopyAction, fm,
                                        Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertTrue(receiver.eventFilter(island, move))
            self.assertEqual(island.events, [("over", True)])      # 不重复触发

            receiver.eventFilter(island, QtGui.QDragLeaveEvent())
            self.assertEqual(island.events[-1], ("over", False))

            # 再进入一次后松手：先结束张开提示，再接受暂存
            enter2 = QtGui.QDragEnterEvent(QtCore.QPoint(4, 4), Qt.DropAction.CopyAction, fm,
                                           Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            receiver.eventFilter(island, enter2)
            drop = QtGui.QDropEvent(QtCore.QPointF(4, 4), Qt.DropAction.CopyAction, fm,
                                    Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertTrue(receiver.eventFilter(island, drop))
            self.assertEqual(island.events[-1], ("drop",))
            self.assertEqual(accepted.call_count, 1)
            self.assertEqual(len(service.items("file")), 1)

    def test_invalid_drag_enter_closes_prompt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            service = StashService(store_path=root / "stash.json")
            self.addCleanup(service.deleteLater)
            island = FakeHookIsland()
            self.addCleanup(island.deleteLater)
            receiver = StashDropFilter(island, service)
            # 先手动进入 over 状态，再收到不可接受的 DragEnter
            receiver._over = True
            tm = text_mime("internal")
            ev = QtGui.QDragEnterEvent(QtCore.QPoint(4, 4), Qt.DropAction.CopyAction, tm,
                                       Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertFalse(receiver.eventFilter(island, ev))
            self.assertEqual(island.events, [("over", False)])


class IslandStashBoxTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def make_island(self, edge_strip: bool = False):
        for override in (patch.dict(cfg.data, island={}), patch.object(cfg, "save")):
            override.start()
            self.addCleanup(override.stop)
        if edge_strip:
            cfg.data.setdefault("island", {})["edge_strip"] = True
        page = Page()
        page.key = page.title = "stash"
        page.glyph = ""
        island = Island([page])
        self.addCleanup(island.deleteLater)
        self.addCleanup(island.timer.stop)
        self.addCleanup(island.poll.stop)
        return island

    def test_drag_over_opens_box_even_in_edge_strip_and_does_not_hover_expand(self):
        island = self.make_island(edge_strip=True)
        island._strip_until = 0.0
        self.assertTrue(island.edge_strip)
        island.external_drag_over(True)
        self.assertTrue(island.compact.stash_drop_active)
        self.assertFalse(island.edge_strip)
        self.assertEqual(island.compact.mode(), "stash_drop")
        self.assertEqual(island.target_size(), (compact_mod.W_STASH_DROP, compact_mod.H_STASH_DROP))

        with patch("wisland.ui.island.QtGui.QCursor.pos", return_value=QtCore.QPoint(400, 10)):
            island._hover_since = time.monotonic() - 10.0
            island._poll_hover()
        self.assertFalse(island.expanded)
        self.assertIsNone(island._hover_since)

        island.external_drag_over(False)
        self.assertFalse(island.compact.stash_drop_active)
        self.assertTrue(island.edge_strip)

    def test_drop_shows_small_box_suppresses_hover_and_click_expands_stash_page(self):
        island = self.make_island()
        items = [
            {"id": 1, "kind": "file", "name": "报告.pdf", "path": "C:/tmp/报告.pdf"},
            {"id": 2, "kind": "text", "text": "一段文本"},
        ]
        island.external_drag_over(True)
        island.external_drop()
        island.show_stash_box(items)
        self.assertTrue(island._stash_box_open)
        self.assertFalse(island.compact.stash_drop_active)
        self.assertEqual(island.compact.mode(), "stash")
        self.assertEqual(island.compact.size_hint()[1], compact_mod.STASH_BASE_H + 2 * compact_mod.STASH_ROW_H)

        # 悬停不自动展开完整面板
        with patch("wisland.ui.island.QtGui.QCursor.pos", return_value=QtCore.QPoint(400, 10)):
            island._hover_since = time.monotonic() - 10.0
            island._poll_hover()
        self.assertFalse(island.expanded)
        self.assertIsNone(island._hover_since)

        # 内容变化同步；点击小箱子展开完整暂存页并收起小箱子
        island.sync_stash_box(items + [{"id": 3, "kind": "text", "text": "再来一条"}])
        self.assertEqual(island.compact.stash_counts, (1, 2))
        island._open_stash_from_box()
        self.assertTrue(island.expanded)
        self.assertEqual(island._page_key, "stash")
        self.assertFalse(island.compact.stash_box)
        self.assertFalse(island._stash_box_open)

    def test_sync_to_empty_dismisses_box(self):
        island = self.make_island()
        island.show_stash_box([{"id": 1, "kind": "text", "text": "x"}])
        island.sync_stash_box([])
        self.assertFalse(island._stash_box_open)
        self.assertFalse(island.compact.stash_box)

    def test_filter_drop_flow_ends_in_stash_box(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "drop.txt"
            src.write_text("hello", encoding="utf-8")
            service = StashService(store_path=root / "stash.json")
            self.addCleanup(service.deleteLater)
            island = self.make_island()
            receiver = StashDropFilter(island, service)
            receiver.accepted.connect(lambda kind, count: island.show_stash_box(service.items()))

            fm = external_file_mime(str(src))
            enter = QtGui.QDragEnterEvent(QtCore.QPoint(4, 4), Qt.DropAction.CopyAction, fm,
                                          Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertTrue(receiver.eventFilter(island, enter))
            self.assertTrue(island.compact.stash_drop_active)
            drop = QtGui.QDropEvent(QtCore.QPointF(4, 4), Qt.DropAction.CopyAction, fm,
                                    Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertTrue(receiver.eventFilter(island, drop))
            self.assertFalse(island.compact.stash_drop_active)
            self.assertTrue(island.compact.stash_box)
            self.assertEqual(island.compact.mode(), "stash")
            self.assertEqual(service.items("file")[0]["name"], "drop.txt")

    def test_drag_out_file_from_box_clears_box_after_accept(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "dragme.txt"
            src.write_text("data", encoding="utf-8")
            island = self.make_island()
            item = {"id": 7, "kind": "file", "name": "dragme.txt", "path": str(src)}
            island.show_stash_box([item])
            island.compact.stash_rows = [(item, QtCore.QRectF(20, 48, 232, 34))]
            got = []
            island.compact_stash_dragged_out.connect(lambda p, pos, ok: got.append((p, ok)))
            with patch.object(QtGui.QDrag, "exec", return_value=Qt.DropAction.CopyAction) as run, \
                    patch("wisland.ui.island.QtGui.QCursor.pos", return_value=QtCore.QPoint(120, 90)):
                island._start_compact_stash_drag(item)
            run.assert_called_once_with(Qt.DropAction.CopyAction, Qt.DropAction.CopyAction)
            self.assertEqual(got, [(str(src), True)])
            QtTest.QTest.qWait(60)
            self.assertFalse(island._stash_box_open)
            self.assertFalse(island.compact.stash_box)
            self.assertNotEqual(island.compact.mode(), "stash")
            self.assertFalse(island._stash_drag)

    def test_drag_out_cancelled_keeps_box_and_text_drag_closes(self):
        island = self.make_island()
        item = {"id": 8, "kind": "text", "text": "拖出去的文本"}
        island.show_stash_box([item])
        island.compact.stash_rows = [(item, QtCore.QRectF(20, 48, 232, 34))]
        got = []
        island.compact_stash_dragged_out.connect(lambda p, pos, ok: got.append((p, ok)))
        with patch.object(QtGui.QDrag, "exec", return_value=Qt.DropAction.IgnoreAction), \
                patch("wisland.ui.island.QtGui.QCursor.pos", return_value=QtCore.QPoint(120, 90)):
            island._start_compact_stash_drag(item)
        QtTest.QTest.qWait(50)
        self.assertEqual(got, [("", False)])
        self.assertTrue(island._stash_box_open)
        self.assertTrue(island.compact.stash_box)
        self.assertEqual(island.compact.mode(), "stash")

        with patch.object(QtGui.QDrag, "exec", return_value=Qt.DropAction.CopyAction), \
                patch("wisland.ui.island.QtGui.QCursor.pos", return_value=QtCore.QPoint(120, 90)):
            island._start_compact_stash_drag(item)
        QtTest.QTest.qWait(60)
        self.assertEqual(got[-1], ("", True))
        self.assertFalse(island.compact.stash_box)

    def test_drag_out_missing_file_keeps_box_and_does_not_start_drag(self):
        island = self.make_island()
        item = {"id": 9, "kind": "file", "name": "gone.txt", "path": r"C:\definitely-missing\gone.txt"}
        island.show_stash_box([item])
        with patch.object(QtGui.QDrag, "exec", return_value=Qt.DropAction.CopyAction) as run:
            island._start_compact_stash_drag(item)
        run.assert_not_called()
        self.assertTrue(island._stash_box_open)
        self.assertEqual(island.compact.mode(), "stash")


if __name__ == "__main__":
    unittest.main()