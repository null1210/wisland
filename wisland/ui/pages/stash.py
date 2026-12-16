# -*- coding: utf-8 -*-
"""文件 / 文本暂存页，以及整个灵动岛的外部拖放入口。"""
from __future__ import annotations

import os

from PySide6 import QtCore, QtGui, QtWidgets

from ..theme import G, W, icon_font, theme, ui_font
from ..widgets import Card, IconButton, Label, ScrollArea, Segmented, hbox, painter, vbox
from .base import Page

Qt = QtCore.Qt
MARKER = "application/x-wisland-stash"


def file_mime(path: str) -> QtCore.QMimeData:
    mime = QtCore.QMimeData()
    mime.setUrls([QtCore.QUrl.fromLocalFile(path)])
    mime.setText(path)
    mime.setData(MARKER, b"file")
    return mime


def text_mime(text: str) -> QtCore.QMimeData:
    mime = QtCore.QMimeData()
    mime.setText(text)
    mime.setData(MARKER, b"text")
    return mime


def local_paths(mime: QtCore.QMimeData) -> list[str]:
    if not mime.hasUrls():
        return []
    return [u.toLocalFile() for u in mime.urls() if u.isLocalFile() and u.toLocalFile()]


class FileCard(Card):
    open_requested = QtCore.Signal(int)
    remove_requested = QtCore.Signal(int)
    error = QtCore.Signal(str)
    drag_finished = QtCore.Signal(str, object, bool)   # path, 全局落点, 是否被目标接受

    def __init__(self, item: dict, parent=None):
        super().__init__(parent, radius=15, alpha=0.85)
        self.item = item
        self.setProperty("wisland_interactive", True)
        self.item_id = item["id"]
        self._press = None
        self.setFixedHeight(68)
        self.setCursor(Qt.CursorShape.OpenHandCursor)
        self.setToolTip(f'{item["path"]}\n双击打开；拖到目标文件夹可复制')

        icon_label = QtWidgets.QLabel()
        icon_label.setFixedSize(36, 36)
        icon_label.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents)
        provider = QtWidgets.QFileIconProvider()
        icon = provider.icon(QtCore.QFileInfo(item["path"]))
        icon_label.setPixmap(icon.pixmap(32, 32))

        exists = os.path.exists(item["path"])
        name = Label(item["name"], 13, W.Medium)
        sub = item["path"] + ("" if exists else "  ·  原位置当前不可用")
        path = Label(sub, 10.5, level=3)
        for w in (name, path):
            w.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents)
        close = IconButton(G.CLOSE, 26, 10, "移除暂存卡片（不影响原文件）")
        close.clicked.connect(lambda: self.remove_requested.emit(self.item_id))
        self.setLayout(hbox(icon_label, (vbox(name, path, spacing=2), 1), close,
                            spacing=10, margins=(12, 8, 8, 8)))

    def mousePressEvent(self, e):
        if e.button() == Qt.MouseButton.LeftButton:
            self._press = e.position()
            e.accept()

    def mouseMoveEvent(self, e):
        if self._press is not None and (e.position() - self._press).manhattanLength() >= QtWidgets.QApplication.startDragDistance():
            self._press = None
            self.start_drag()

    def mouseReleaseEvent(self, e):
        self._press = None
        e.accept()

    def mouseDoubleClickEvent(self, e):
        if e.button() == Qt.MouseButton.LeftButton:
            self._press = None
            self.open_requested.emit(self.item_id)
            e.accept()

    def start_drag(self):
        if not os.path.exists(self.item["path"]):
            self.error.emit("原文件或文件夹当前不可用")
            return
        drag = QtGui.QDrag(self)
        drag.setMimeData(file_mime(self.item["path"]))
        if self.width() > 0:
            pm = self.grab()
            drag.setPixmap(pm)
            drag.setHotSpot(QtCore.QPoint(min(28, pm.width() // 2), pm.height() // 2))
        self.setCursor(Qt.CursorShape.ClosedHandCursor)
        win = self.window()
        begin = getattr(win, "begin_stash_drag", None)
        if callable(begin):
            begin()                       # 拖拽期间冻结悬停收起，避免把拖拽源窗口藏掉导致拖影卡在鼠标上
        accepted = False
        try:
            # 仅允许 Copy：拖到资源管理器 / 其他目标时复制，不移动原文件，也不删除卡片。
            res = drag.exec(Qt.DropAction.CopyAction, Qt.DropAction.CopyAction)
            accepted = res != Qt.DropAction.IgnoreAction
        finally:
            try:
                self.setCursor(Qt.CursorShape.OpenHandCursor)
            except RuntimeError:
                pass
            pos = QtGui.QCursor.pos()
            finish = getattr(win, "finish_stash_drag", None)
            if callable(finish):
                finish(self.item["path"], pos, accepted)
            self.drag_finished.emit(self.item["path"], pos, accepted)


class TextDragHandle(QtWidgets.QWidget):
    drag_requested = QtCore.Signal()

    def __init__(self, parent=None):
        super().__init__(parent)
        self._press = None
        self.setProperty("wisland_interactive", True)
        self.setFixedHeight(30)
        self.setSizePolicy(QtWidgets.QSizePolicy.Policy.Expanding, QtWidgets.QSizePolicy.Policy.Fixed)
        self.setCursor(Qt.CursorShape.OpenHandCursor)
        self.setToolTip("按住这里拖到其他应用；拖出后文本卡片仍保留")

    def mousePressEvent(self, e):
        if e.button() == Qt.MouseButton.LeftButton:
            self._press = e.position()
            e.accept()

    def mouseMoveEvent(self, e):
        if self._press is not None and (e.position() - self._press).manhattanLength() >= QtWidgets.QApplication.startDragDistance():
            self._press = None
            self.drag_requested.emit()

    def mouseReleaseEvent(self, e):
        self._press = None
        e.accept()

    def paintEvent(self, e):
        p = painter(self)
        p.setFont(icon_font(11))
        p.setPen(theme.text3())
        p.drawText(QtCore.QRectF(0, 0, 20, self.height()), Qt.AlignmentFlag.AlignCenter, G.STASH)
        p.setFont(ui_font(10.5))
        p.drawText(QtCore.QRectF(22, 0, self.width() - 22, self.height()),
                   Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft, "拖动文本到目标位置 · 拖出后保留")


class StashTextEdit(QtWidgets.QPlainTextEdit):
    focus_wanted = QtCore.Signal()

    def __init__(self, parent=None):
        super().__init__(parent)
        self.setProperty("wants_focus", True)
        self.setPlaceholderText("在这里编辑暂存文本…")
        self.setFont(ui_font(12.5))
        self.setFrameShape(QtWidgets.QFrame.Shape.NoFrame)
        self.setTabChangesFocus(True)
        theme.changed.connect(self._style)
        self._style()

    def _style(self):
        self.setStyleSheet(
            f"QPlainTextEdit{{background:{theme.qss_color(theme.track())};border:none;border-radius:10px;"
            f"padding:7px 9px;color:{theme.qss_color(theme.text())};"
            "selection-background-color:rgba(79,140,255,120)}"
            "QScrollBar:vertical{width:5px;background:transparent}"
            f"QScrollBar::handle:vertical{{background:{theme.qss_color(theme.text(0.25))};border-radius:2px;min-height:20px}}"
            "QScrollBar::add-line,QScrollBar::sub-line{height:0}")
        pal = self.palette()
        pal.setColor(QtGui.QPalette.ColorRole.PlaceholderText, theme.text3())
        self.setPalette(pal)

    def mousePressEvent(self, e):
        self.focus_wanted.emit()
        super().mousePressEvent(e)


class TextCard(Card):
    edited = QtCore.Signal(int, str)
    remove_requested = QtCore.Signal(int)
    copy_requested = QtCore.Signal(int, str)
    focus_requested = QtCore.Signal()

    def __init__(self, item: dict, parent=None):
        super().__init__(parent, radius=15, alpha=0.85)
        self.item_id = item["id"]
        self.setProperty("wisland_interactive", True)
        self.setFixedHeight(154)
        self.handle = TextDragHandle()
        self.handle.drag_requested.connect(self.start_drag)
        self.copy_btn = IconButton(G.COPY, 27, 12, "复制文本")
        self.copy_btn.clicked.connect(self._copy)
        self.close_btn = IconButton(G.CLOSE, 27, 10, "删除文本卡片")
        self.close_btn.clicked.connect(lambda: self.remove_requested.emit(self.item_id))
        self.editor = StashTextEdit()
        self.editor.setProperty("stash_id", self.item_id)
        self.editor.setPlainText(item["text"])
        self.editor.textChanged.connect(lambda: self.edited.emit(self.item_id, self.editor.toPlainText()))
        self.editor.focus_wanted.connect(self.focus_requested)
        self.setLayout(vbox(hbox((self.handle, 1), self.copy_btn, self.close_btn, spacing=2),
                            self.editor, spacing=2, margins=(10, 5, 7, 9)))

    def _copy(self):
        self.copy_requested.emit(self.item_id, self.editor.toPlainText())
        self.copy_btn.set_glyph(G.CHECK)
        QtCore.QTimer.singleShot(800, lambda: self.copy_btn.set_glyph(G.COPY))

    def start_drag(self):
        text = self.editor.toPlainText()
        self.edited.emit(self.item_id, text)      # 拖出前确保最后一次修改也已保存
        drag = QtGui.QDrag(self)
        drag.setMimeData(text_mime(text))
        self.handle.setCursor(Qt.CursorShape.ClosedHandCursor)
        win = self.window()
        begin = getattr(win, "begin_stash_drag", None)
        if callable(begin):
            begin()
        accepted = False
        try:
            res = drag.exec(Qt.DropAction.CopyAction, Qt.DropAction.CopyAction)
            accepted = res != Qt.DropAction.IgnoreAction
        finally:
            try:
                self.handle.setCursor(Qt.CursorShape.OpenHandCursor)
            except RuntimeError:
                pass
            finish = getattr(win, "finish_stash_drag", None)
            if callable(finish):
                finish("", QtGui.QCursor.pos(), accepted)
        # 不调用 remove：文本卡片只有右侧 X 能删除。


class StashPage(Page):
    key, glyph, title, height = "stash", G.STASH, "暂存", 460

    def __init__(self, ctx):
        super().__init__(ctx)
        self.kind = "file"
        self.cards: dict[int, QtWidgets.QWidget] = {}
        self._dirty = True
        self.tabs = Segmented(["文件", "文本"], height=29)
        self.tabs.changed.connect(self._tab_changed)
        self.counts = Label("", 10.5, level=3)
        self.sc = ScrollArea()
        self.list = QtWidgets.QVBoxLayout(self.sc.inner)
        self.list.setContentsMargins(6, 2, 8, 8)
        self.list.setSpacing(9)
        self.list.addStretch(1)
        self.empty = Label("", 12, level=3, align=Qt.AlignmentFlag.AlignCenter, wrap=True)
        self.empty.setMinimumHeight(100)
        self.setLayout(vbox(hbox(self.tabs, None, self.counts),
                            Label("把文件或文本拖到 Wisland 任意位置即可暂存", 10.5, level=3),
                            (self.sc, 1), self.empty, spacing=7))
        ctx.stash.changed.connect(self._changed)
        self.refresh()

    def _tab_changed(self, index: int):
        self.set_kind("text" if index == 1 else "file")

    def set_kind(self, kind: str):
        kind = "text" if kind == "text" else "file"
        self.kind = kind
        self.tabs.set_index(1 if kind == "text" else 0)
        self._dirty = True
        if self.active:
            self.refresh()

    def _changed(self):
        self._dirty = True
        if self.active:
            self.refresh()

    def _clear_cards(self):
        while self.list.count() > 1:               # 保留下方 stretch
            it = self.list.takeAt(0)
            if it.widget():
                it.widget().deleteLater()
        self.cards.clear()

    def refresh(self):
        if getattr(self.island, "_stash_drag", False):
            self._dirty = True
            return                        # 拖拽中不重建卡片，避免删除正在拖出的 QDrag 源控件
        self._dirty = False
        self._clear_cards()
        items = self.ctx.stash.items(self.kind)
        for row, item in enumerate(items):
            card = FileCard(item) if self.kind == "file" else TextCard(item)
            iid = item["id"]
            if self.kind == "file":
                card.open_requested.connect(self._open)
                card.error.connect(self._error)
                card.drag_finished.connect(self._drag_finished)
            else:
                card.edited.connect(self.ctx.stash.update_text)
                card.copy_requested.connect(self._copy)
                card.focus_requested.connect(self.want_focus)
            card.remove_requested.connect(self.ctx.stash.remove)
            self.cards[iid] = card
            self.list.insertWidget(row, card)
        self.sc.setVisible(bool(items))
        self.empty.setVisible(not items)
        self.empty.setText("还没有暂存文件\n把文件或文件夹拖进来，双击打开，拖出复制" if self.kind == "file"
                           else "还没有暂存文本\n把文本拖进来；编辑、重启后仍会保留")
        nf = len(self.ctx.stash.items("file"))
        nt = len(self.ctx.stash.items("text"))
        self.counts.setText(f"{nf} 个文件 · {nt} 条文本")
        self.set_height(460 if items else 205)

    def _open(self, item_id: int):
        item = self.ctx.stash.get(item_id)
        if not item or item["kind"] != "file":
            return
        if not os.path.exists(item["path"]):
            self._error("原文件或文件夹当前不可用，卡片仍已保留")
            return
        try:
            os.startfile(item["path"])             # 文件用关联程序，文件夹用资源管理器
        except OSError as exc:
            self._error(f"无法打开：{exc}")

    def _copy(self, _item_id: int, text: str):
        QtGui.QGuiApplication.clipboard().setText(text)

    def _error(self, message: str):
        if self.island is not None:
            self.island.activity({"glyph": G.BELL, "title": "暂存", "sub": message}, 3.5)

    def _drag_finished(self, path: str, pos, accepted: bool):
        if not accepted or not path:
            return
        monitor = getattr(self.ctx, "transfers", None)
        if monitor is not None:
            try:
                monitor.track_drop(path, pos)
            except Exception:  # noqa: BLE001
                pass

    def on_show(self):
        super().on_show()
        if self._dirty:
            self.refresh()


class StashDropFilter(QtCore.QObject):
    """应用级过滤器：子输入框收到拖放时也优先进入暂存，而不是改写输入框。"""
    accepted = QtCore.Signal(str, int)
    failed = QtCore.Signal(str)

    def __init__(self, island, stash):
        super().__init__(island)
        self.island = island
        self.stash = stash
        self._over = False

    def _set_over(self, on: bool):
        """收起态拖入经过：通知岛张开 / 合上暂存箱；普通 QWidget 测试替身自动跳过。"""
        on = bool(on)
        if on == self._over:
            return
        self._over = on
        fn = getattr(self.island, "external_drag_over", None)
        if callable(fn):
            fn(on)

    def _notify_drop(self):
        self._over = False
        fn = getattr(self.island, "external_drop", None)
        if callable(fn):
            fn()

    @staticmethod
    def acceptable(mime: QtCore.QMimeData) -> bool:
        if mime is None or mime.hasFormat(MARKER):
            return False
        return bool(local_paths(mime) or (mime.hasText() and mime.text().strip()))

    def drop_mime(self, mime: QtCore.QMimeData) -> tuple[str, int] | None:
        if not self.acceptable(mime):
            return None
        paths = local_paths(mime)
        if paths:
            n = self.stash.add_paths(paths)
            if n:
                return "file", n
            self.failed.emit("没有可暂存的有效本地文件")
            return None
        item_id = self.stash.add_text(mime.text())
        return ("text", 1) if item_id is not None else None

    def eventFilter(self, obj, ev):
        if not isinstance(obj, QtWidgets.QWidget) or obj.window() is not self.island:
            return False
        et = ev.type()
        if et in (QtCore.QEvent.Type.DragEnter, QtCore.QEvent.Type.DragMove):
            if self.acceptable(ev.mimeData()):
                ev.setDropAction(Qt.DropAction.CopyAction)
                ev.accept()
                self._set_over(True)
                return True
            if et == QtCore.QEvent.Type.DragEnter:
                self._set_over(False)          # 拖入不可接受的内容：把张开的箱口合上
        elif et == QtCore.QEvent.Type.DragLeave:
            self._set_over(False)              # 拖到窗口外：取消张开
        elif et == QtCore.QEvent.Type.Drop:
            result = self.drop_mime(ev.mimeData())
            self._notify_drop()
            if result is not None:
                ev.setDropAction(Qt.DropAction.CopyAction)
                ev.accept()
                self.accepted.emit(*result)
                return True
        return False
