# -*- coding: utf-8 -*-
"""文件 / 文本暂存：持久化、拖放、复制动作与卡片交互。"""
import json
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from PySide6 import QtCore, QtGui, QtTest, QtWidgets

from wisland.services.stash import StashService
from wisland.ui.pages.stash import (FileCard, MARKER, StashDropFilter, StashPage, TextCard,
                                    file_mime, text_mime)

Qt = QtCore.Qt


class StashTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def service(self, path: Path) -> StashService:
        service = StashService(store_path=path)
        self.addCleanup(service.deleteLater)
        return service

    def test_file_stash_keeps_only_path_and_missing_target_does_not_erase_card(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "示例.txt"
            source.write_text("ORIGINAL-CONTENT", encoding="utf-8")
            store = root / "stash.json"
            service = self.service(store)
            self.assertEqual(service.add_paths([str(source)]), 1)
            service.flush()
            saved = store.read_text(encoding="utf-8")
            self.assertNotIn("ORIGINAL-CONTENT", saved)
            self.assertIn("示例.txt", saved)
            source.unlink()
            restored = self.service(store)
            items = restored.items("file")
            self.assertEqual(len(items), 1)       # 移动硬盘 / 暂时失联的路径仍保留
            self.assertEqual(items[0]["path"], str(source))

    def test_text_edit_and_empty_text_survive_restart_until_manual_delete(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = Path(tmp) / "stash.json"
            service = self.service(store)
            iid = service.add_text("第一行\n第二行")
            service.update_text(iid, "修改后的文本")
            service.flush()
            restored = self.service(store)
            self.assertEqual(restored.items("text")[0]["text"], "修改后的文本")
            restored.update_text(iid, "")          # 编辑为空也不等于删除
            restored.flush()
            again = self.service(store)
            self.assertEqual(len(again.items("text")), 1)
            self.assertEqual(again.items("text")[0]["text"], "")
            again.remove(iid)
            again.flush()
            final = self.service(store)
            self.assertEqual(final.items("text"), [])

    def test_external_file_and_text_drop_events_are_accepted(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "drop.txt"
            source.write_text("x", encoding="utf-8")
            service = self.service(root / "stash.json")
            island = QtWidgets.QWidget()
            self.addCleanup(island.deleteLater)
            receiver = StashDropFilter(island, service)
            accepted = Mock()
            receiver.accepted.connect(accepted)

            fmime = QtCore.QMimeData()
            fmime.setUrls([QtCore.QUrl.fromLocalFile(str(source))])
            fev = QtGui.QDropEvent(QtCore.QPointF(4, 4), Qt.DropAction.CopyAction, fmime,
                                   Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertTrue(receiver.eventFilter(island, fev))
            self.assertTrue(fev.isAccepted())
            self.assertEqual(len(service.items("file")), 1)

            tmime = QtCore.QMimeData()
            tmime.setText("拖入的一段文本")
            tev = QtGui.QDropEvent(QtCore.QPointF(4, 4), Qt.DropAction.CopyAction, tmime,
                                   Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertTrue(receiver.eventFilter(island, tev))
            self.assertEqual(service.items("text")[0]["text"], "拖入的一段文本")
            self.assertEqual(accepted.call_count, 2)

            # 自己卡片拖出再经过 Wisland，不会重新生成重复卡片。
            internal_mime = text_mime("拖入的一段文本")
            internal = QtGui.QDropEvent(QtCore.QPointF(4, 4), Qt.DropAction.CopyAction, internal_mime,
                                        Qt.MouseButton.LeftButton, Qt.KeyboardModifier.NoModifier)
            self.assertFalse(receiver.eventFilter(island, internal))
            self.assertEqual(len(service.items("text")), 1)

    def test_file_drag_mime_is_local_url_and_only_copy_action_is_requested(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "copy-me.txt"
            source.write_text("data", encoding="utf-8")
            service = self.service(root / "stash.json")
            service.add_paths([str(source)])
            card = FileCard(service.items("file")[0])
            self.addCleanup(card.deleteLater)
            mime = file_mime(str(source))
            self.assertEqual(os.path.normpath(mime.urls()[0].toLocalFile()), os.path.normpath(str(source)))
            self.assertTrue(mime.hasFormat(MARKER))
            with patch.object(QtGui.QDrag, "exec", return_value=Qt.DropAction.CopyAction) as run:
                card.start_drag()
            run.assert_called_once_with(Qt.DropAction.CopyAction, Qt.DropAction.CopyAction)
            self.assertEqual(len(service.items("file")), 1)

    def test_text_card_copy_edit_drag_retention_and_close_button(self):
        with tempfile.TemporaryDirectory() as tmp:
            service = self.service(Path(tmp) / "stash.json")
            iid = service.add_text("初始文本")
            card = TextCard(service.items("text")[0])
            self.addCleanup(card.deleteLater)
            card.edited.connect(service.update_text)
            card.remove_requested.connect(service.remove)
            copied = Mock()
            card.copy_requested.connect(copied)
            card.editor.setPlainText("编辑后拖出")
            self.assertEqual(service.get(iid)["text"], "编辑后拖出")
            with patch.object(QtGui.QDrag, "exec", return_value=Qt.DropAction.CopyAction) as run:
                card.start_drag()
            run.assert_called_once_with(Qt.DropAction.CopyAction, Qt.DropAction.CopyAction)
            self.assertIsNotNone(service.get(iid))   # 拖出绝不删除
            card._copy()
            copied.assert_called_once_with(iid, "编辑后拖出")
            QtTest.QTest.mouseClick(card.close_btn, Qt.MouseButton.LeftButton)
            self.assertIsNone(service.get(iid))      # 只有明确点 X 才删除

    def test_double_click_file_card_and_page_open_use_original_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "folder"
            source.mkdir()
            service = self.service(root / "stash.json")
            service.add_paths([str(source)])
            item = service.items("file")[0]
            card = FileCard(item)
            card.show()
            self.addCleanup(card.deleteLater)
            opened = Mock()
            card.open_requested.connect(opened)
            QtTest.QTest.mouseDClick(card, Qt.MouseButton.LeftButton)
            opened.assert_called_once_with(item["id"])

            page = StashPage(SimpleNamespace(stash=service))
            self.addCleanup(page.deleteLater)
            with patch("wisland.ui.pages.stash.os.startfile") as startfile:
                page._open(item["id"])
            startfile.assert_called_once_with(str(source))

    def test_text_drag_mime_contains_plain_text_and_internal_marker(self):
        mime = text_mime("plain text\n第二行")
        self.assertEqual(mime.text(), "plain text\n第二行")
        self.assertTrue(mime.hasFormat(MARKER))


if __name__ == "__main__":
    unittest.main()
