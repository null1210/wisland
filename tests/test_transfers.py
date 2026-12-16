# -*- coding: utf-8 -*-
"""暂存拖出：拖拽状态收尾与本地文件传输进度监视。"""
import os
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from PySide6 import QtCore, QtGui, QtTest, QtWidgets

from wisland.core.config import cfg
from wisland.services.stash import StashService
from wisland.services.transfers import LocalTransferMonitor
from wisland.ui.island import Island
from wisland.ui.pages.base import Page
from wisland.ui.pages.stash import FileCard, StashPage


class LocalTransferTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def monitor(self, **kw):
        mon = LocalTransferMonitor(**kw)
        self.addCleanup(mon.deleteLater)
        self.addCleanup(mon.stop)
        return mon

    def test_file_copy_progress_then_finish(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_dir, dst_dir = root / "src", root / "dst"
            src_dir.mkdir(); dst_dir.mkdir()
            src = src_dir / "任务6-1.mp4"
            src.write_bytes(b"x" * 1000)
            mon = self.monitor()
            updates = []
            done = []
            mon.updated.connect(updates.append)
            mon.finished.connect(done.append)

            rid = mon.track(str(src), str(dst_dir))
            self.assertIsNotNone(rid)
            self.assertEqual(updates[-1]["tasks"][0]["name"], "任务6-1.mp4")

            dst = dst_dir / src.name
            dst.write_bytes(b"x" * 400)
            time.sleep(0.16)
            mon._poll()
            task = mon.last["tasks"][0]
            self.assertAlmostEqual(task["percent"], 40.0, delta=1.0)
            self.assertEqual(task["state"], "downloading")

            dst.write_bytes(b"x" * 1000)
            time.sleep(0.16)
            mon._poll()
            time.sleep(0.16)
            mon._poll()                       # 进入 100% 停留
            self.assertAlmostEqual(mon.last["tasks"][0]["percent"], 100.0, delta=0.1)
            self.assertEqual(done, [])
            time.sleep(mon.DONE_HOLD_S + 0.15)
            mon._poll()
            self.assertEqual(len(done), 1)
            self.assertEqual(done[0]["state"], "completed")
            self.assertEqual(mon.last["tasks"], [])

    def test_existing_same_name_kept_both_detects_renamed_copy(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_dir, dst_dir = root / "src", root / "dst"
            src_dir.mkdir(); dst_dir.mkdir()
            src = src_dir / "报告.txt"
            src.write_text("NEW-CONTENT", encoding="utf-8")
            old = dst_dir / "报告.txt"
            old.write_text("old", encoding="utf-8")
            mon = self.monitor(resolver=lambda _pos: str(dst_dir))
            rid = mon.track_drop(str(src), QtCore.QPoint(10, 10))
            self.assertIsNotNone(rid)
            new = dst_dir / "报告 (1).txt"
            new.write_text("NEW-CONTENT", encoding="utf-8")
            mon._poll()
            task = mon.last["tasks"][0]
            self.assertEqual(Path(task["path"]), new)
            self.assertAlmostEqual(task["percent"], 100.0, delta=0.1)

    def test_track_drop_ignores_same_directory_or_missing_target(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "a.txt"
            src.write_text("a", encoding="utf-8")
            mon = self.monitor(resolver=lambda _pos: str(root))
            self.assertIsNone(mon.track_drop(str(src), QtCore.QPoint(1, 1)))
            mon2 = self.monitor(resolver=lambda _pos: "")
            self.assertIsNone(mon2.track_drop(str(src), QtCore.QPoint(1, 1)))
            self.assertFalse(mon2.active())

    def test_folder_copy_progress_uses_recursive_size(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src_dir, dst_dir = root / "src", root / "dst"
            folder = src_dir / "资料夹"
            folder.mkdir(parents=True)
            (folder / "a.bin").write_bytes(b"a" * 300)
            (folder / "sub").mkdir()
            (folder / "sub" / "b.bin").write_bytes(b"b" * 200)
            dst_dir.mkdir()
            mon = self.monitor()
            self.assertIsNotNone(mon.track(str(folder), str(dst_dir)))
            time.sleep(0.12)                 # 等后台目录总大小计算完成
            out = dst_dir / folder.name
            (out / "sub").mkdir(parents=True)
            (out / "a.bin").write_bytes(b"a" * 300)
            time.sleep(0.25)
            mon._poll()
            task = mon.last["tasks"][0]
            self.assertEqual(task["total"], 500)
            self.assertGreaterEqual(task["received"], 300)
            self.assertLessEqual(task["percent"], 100.0)


class FakeIsland(QtWidgets.QWidget):
    def __init__(self):
        super().__init__()
        self.calls = []

    def begin_stash_drag(self):
        self.calls.append("begin")

    def finish_stash_drag(self, path, pos, accepted):
        self.calls.append(("finish", path, accepted))


class StashDragOutTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def test_file_card_notifies_island_before_and_after_drag(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "drag.txt"
            src.write_text("x", encoding="utf-8")
            service = StashService(store_path=root / "stash.json")
            self.addCleanup(service.deleteLater)
            service.add_paths([str(src)])
            island = FakeIsland()
            self.addCleanup(island.deleteLater)
            card = FileCard(service.items("file")[0], island)
            card.show()
            got = []
            card.drag_finished.connect(lambda p, pos, ok: got.append((p, ok)))
            with patch.object(QtGui.QDrag, "exec", return_value=QtCore.Qt.DropAction.CopyAction):
                card.start_drag()
            self.assertEqual(island.calls[0], "begin")
            self.assertEqual(island.calls[1][0], "finish")
            self.assertTrue(island.calls[1][2])
            self.assertEqual(got, [(str(src), True)])

    def test_drag_finished_tracks_drop_with_monitor(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            service = StashService(store_path=root / "stash.json")
            self.addCleanup(service.deleteLater)
            mon = Mock()
            page = StashPage(SimpleNamespace(stash=service, transfers=mon))
            self.addCleanup(page.deleteLater)
            pos = QtCore.QPoint(100, 200)
            page._drag_finished(str(root / "a.txt"), pos, True)
            mon.track_drop.assert_called_once_with(str(root / "a.txt"), pos)
            mon.track_drop.reset_mock()
            page._drag_finished(str(root / "a.txt"), pos, False)
            mon.track_drop.assert_not_called()


class IslandStashDragTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def make_island(self):
        for override in (patch.dict(cfg.data, island={}), patch.object(cfg, "save")):
            override.start()
            self.addCleanup(override.stop)
        page = Page()
        page.key = page.title = "stash"
        page.glyph = ""
        island = Island([page])
        self.addCleanup(island.deleteLater)
        self.addCleanup(island.timer.stop)
        self.addCleanup(island.poll.stop)
        return island

    def test_stash_drag_freezes_hover_collapse_then_collapses_after_drop(self):
        island = self.make_island()
        island.expand("stash")
        self.assertTrue(island.expanded)
        island.begin_stash_drag()
        self.assertTrue(island._stash_drag)
        with patch("wisland.ui.island.QtGui.QCursor.pos", return_value=QtCore.QPoint(9999, 9999)):
            island._out_since = time.monotonic() - 10.0
            island._poll_hover()
        self.assertTrue(island.expanded)             # 拖拽过程中不收起、不隐藏拖拽源
        island.finish_stash_drag("C:/a.txt", QtCore.QPoint(300, 300), True)
        QtTest.QTest.qWait(60)
        self.assertFalse(island._stash_drag)
        self.assertFalse(island.expanded)            # 拖出后收起

    def test_stash_drag_cancelled_keeps_expanded_and_force_collapse_overrides_pin(self):
        island = self.make_island()
        island.expand("stash")
        island.begin_stash_drag()
        island.finish_stash_drag("C:/a.txt", QtCore.QPoint(300, 300), False)
        QtTest.QTest.qWait(40)
        self.assertFalse(island._stash_drag)
        self.assertTrue(island.expanded)

        island.set_expand_mode("always")
        island.expand("stash")
        island.begin_stash_drag()
        island.finish_stash_drag("C:/a.txt", QtCore.QPoint(300, 300), True)
        QtTest.QTest.qWait(60)
        self.assertFalse(island.expanded)            # 即使图钉模式，拖出后也收起


if __name__ == "__main__":
    unittest.main()