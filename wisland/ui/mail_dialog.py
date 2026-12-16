# -*- coding: utf-8 -*-
"""多邮箱绑定管理：添加 / 编辑 / 测试多个 IMAP 邮箱账户。"""
from __future__ import annotations

import uuid

from PySide6 import QtCore, QtGui, QtWidgets

from ..core import bg
from ..services.mailcheck import (account_label, normalize_account, provider_for_email,
                                  provider_for_host, test_account)
from .theme import G, W, theme, ui_font
from .widgets import Card, IconButton, LineEdit, PillButton, ScrollArea, hbox, painter, vbox

Qt = QtCore.Qt


def _menu_bg_color() -> QtGui.QColor:
    s = theme.menu_qss()[0].strip()
    try:
        if s.startswith("rgba(") and s.endswith(")"):
            r, g, b, a = (float(x) for x in s[5:-1].split(","))
            return QtGui.QColor(int(r), int(g), int(b), int(a))
        if s.startswith("rgb(") and s.endswith(")"):
            r, g, b = (int(float(x)) for x in s[4:-1].split(","))
            return QtGui.QColor(r, g, b, 245)
    except Exception:  # noqa: BLE001
        pass
    return QtGui.QColor(20, 22, 28, 240)


class _AccountRow(Card):
    toggled = QtCore.Signal(str)
    edited = QtCore.Signal(str)
    deleted = QtCore.Signal(str)

    def __init__(self, acct: dict, parent=None):
        super().__init__(parent, radius=12)
        self.acct = acct
        self.setFixedHeight(54)
        self.title = QtWidgets.QLabel()
        self.title.setFont(ui_font(12.5, W.DemiBold))
        self.title.setMinimumWidth(0)
        self.title.setSizePolicy(QtWidgets.QSizePolicy.Policy.Ignored,
                                 QtWidgets.QSizePolicy.Policy.Preferred)
        self.sub = QtWidgets.QLabel()
        self.sub.setFont(ui_font(10.5))
        self.sub.setMinimumWidth(0)
        self.sub.setMaximumHeight(18)
        self.sub.setSizePolicy(QtWidgets.QSizePolicy.Policy.Ignored,
                               QtWidgets.QSizePolicy.Policy.Preferred)
        left = QtWidgets.QVBoxLayout()
        left.setContentsMargins(0, 0, 0, 0)
        left.setSpacing(1)
        left.addWidget(self.title)
        left.addWidget(self.sub)
        left_w = QtWidgets.QWidget()
        left_w.setMinimumWidth(0)
        left_w.setSizePolicy(QtWidgets.QSizePolicy.Policy.Expanding,
                             QtWidgets.QSizePolicy.Policy.Preferred)
        left_w.setLayout(left)
        self.toggle_btn = PillButton("停用" if acct.get("enabled", True) else "启用", height=24)
        self.toggle_btn.clicked.connect(lambda: self.toggled.emit(acct["id"]))
        self.edit_btn = PillButton("编辑", height=24)
        self.edit_btn.clicked.connect(lambda: self.edited.emit(acct["id"]))
        self.del_btn = PillButton("删除", height=24)
        self.del_btn.clicked.connect(lambda: self.deleted.emit(acct["id"]))
        self.setLayout(hbox(left_w, self.toggle_btn, self.edit_btn, self.del_btn,
                            spacing=6, margins=(12, 5, 8, 5)))
        self.apply_style()

    def apply_style(self):
        on = bool(self.acct.get("enabled", True))
        a = 1.0 if on else 0.55
        label = self.acct.get("label") or ""
        user = self.acct.get("user") or ""
        host = self.acct.get("host") or ""
        port = self.acct.get("port") or 993
        self.title.setText(label or user or "未命名邮箱")
        meta = f"{user} · {host}:{port}" if label and user else f"{host}:{port}"
        if not on:
            meta = "已停用 · " + meta
        self.sub.setText(meta)
        self.title.setToolTip(label or user or "")
        self.sub.setToolTip(meta)
        self.title.setStyleSheet(f"color:{theme.qss_color(theme.text(a))};background:transparent")
        self.sub.setStyleSheet(f"color:{theme.qss_color(theme.text2(0.92 * a))};background:transparent")


class MailAccountsDialog(QtWidgets.QWidget):
    """邮箱管理对话框：上方账户列表，下方添加/编辑表单。"""

    def __init__(self, ctx, parent=None):
        super().__init__(parent, Qt.WindowType.Tool | Qt.WindowType.FramelessWindowHint
                         | Qt.WindowType.WindowStaysOnTopHint | Qt.WindowType.NoDropShadowWindowHint)
        self.ctx = ctx
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground)
        self.setWindowTitle("邮箱账户")
        self.setFixedWidth(580)
        self.accounts: list[dict] = []
        self.rows: list[_AccountRow] = []
        self._edit_id: str | None = None
        self._testing = False
        self._test_token = 0
        self._auto_host = ""
        self._auto_filled = False

        # ---------- 标题 ----------
        self.icon = QtWidgets.QLabel()
        self.icon.setFixedSize(32, 32)
        self.icon.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self.icon.setText("邮")
        self.icon.setFont(ui_font(13, W.DemiBold))
        self.title = QtWidgets.QLabel("邮箱账户")
        self.title.setFont(ui_font(15, W.DemiBold))
        self.subtitle = QtWidgets.QLabel("添加并绑定多个 IMAP 邮箱；新邮件会像微信一样在收起态悬停查看详情")
        self.subtitle.setFont(ui_font(11.5))
        self.subtitle.setWordWrap(True)
        self.close_btn = IconButton(G.CLOSE, 28, 11, "关闭")
        self.close_btn.clicked.connect(self._close)
        head_text = QtWidgets.QVBoxLayout()
        head_text.setContentsMargins(0, 0, 0, 0)
        head_text.setSpacing(1)
        head_text.addWidget(self.title)
        head_text.addWidget(self.subtitle)
        head = hbox(hbox(self.icon, head_text, spacing=10), None, self.close_btn, spacing=6)

        # ---------- 已绑定邮箱列表 ----------
        self.list_title = QtWidgets.QLabel("已绑定邮箱")
        self.list_title.setFont(ui_font(11, W.DemiBold))
        self.list_count = QtWidgets.QLabel("")
        self.list_count.setFont(ui_font(10.5))
        self.list_count.setFixedSize(54, 18)
        self.list_count.setAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
        self.list_scroll = ScrollArea()
        self.list_lay = QtWidgets.QVBoxLayout(self.list_scroll.inner)
        self.list_lay.setContentsMargins(0, 0, 2, 0)
        self.list_lay.setSpacing(6)
        self.list_scroll.setFixedHeight(60)

        # ---------- 表单 ----------
        self.form_title = QtWidgets.QLabel("添加邮箱")
        self.form_title.setFont(ui_font(12, W.DemiBold))
        self.email_edit = LineEdit("邮箱地址，如 name@example.com")
        self.label_edit = LineEdit("显示名称（可选）")
        self.host_edit = LineEdit("IMAP 服务器，如 imap.qq.com")
        self.port_edit = LineEdit("993")
        self.port_edit.setFixedWidth(84)
        self.port_edit.setMaxLength(5)
        self.password_edit = LineEdit("IMAP 授权码 / 应用专用密码")
        self.password_edit.setEchoMode(QtWidgets.QLineEdit.EchoMode.Password)
        self.eye_btn = PillButton("显示", height=30)
        self.eye_btn.setFixedWidth(54)
        self._pwd_visible = False
        self.eye_btn.clicked.connect(self._toggle_pwd_visible)
        self.provider_hint = QtWidgets.QLabel("")
        self.provider_hint.setFont(ui_font(10.5))
        self.provider_hint.setWordWrap(True)
        self.foot_hint = QtWidgets.QLabel(
            "QQ / 163 / 126 等邮箱需先在网页版开启 IMAP 并生成授权码；账户信息仅保存在本机 config.json。")
        self.foot_hint.setFont(ui_font(10.5))
        self.foot_hint.setWordWrap(True)

        self.email_edit.editingFinished.connect(self._auto_detect)
        self.email_edit.textChanged.connect(self._update_provider_hint)
        self.host_edit.textChanged.connect(self._host_changed)
        self.port_edit.textChanged.connect(self._update_provider_hint)
        for w in (self.email_edit, self.label_edit, self.host_edit, self.port_edit, self.password_edit):
            w.returnPressed.connect(self._on_save)

        row_email = hbox(self.email_edit, self.label_edit, spacing=8)
        row_server = hbox(self.host_edit, self.port_edit, spacing=8)
        row_pwd = hbox(self.password_edit, self.eye_btn, spacing=4)

        self.form_card = Card(radius=14)
        self.form_card.setLayout(vbox(self.form_title,
                                      row_email,
                                      self.provider_hint,
                                      row_server,
                                      row_pwd,
                                      self.foot_hint,
                                      spacing=6, margins=(12, 10, 12, 10)))

        # ---------- 底部状态 + 操作 ----------
        self.status = QtWidgets.QLabel("")
        self.status.setFont(ui_font(11))
        self.status.setWordWrap(True)
        self.cancel_edit_btn = PillButton("取消编辑", height=30)
        self.cancel_edit_btn.clicked.connect(self._cancel_edit)
        self.cancel_edit_btn.hide()
        self.test_btn = PillButton("测试连接", height=30)
        self.test_btn.clicked.connect(self._on_test)
        self.save_btn = PillButton("保存邮箱", height=30, primary=True)
        self.save_btn.clicked.connect(self._on_save)
        footer = hbox(self.status, None, self.cancel_edit_btn, self.test_btn, self.save_btn, spacing=6)

        self.setLayout(vbox(head,
                            hbox(self.list_title, None, self.list_count, spacing=4),
                            self.list_scroll,
                            self.form_card,
                            footer,
                            spacing=9, margins=(16, 14, 16, 14)))
        theme.changed.connect(self._style)
        self._style()
        self._reset_form()

    # ---------------- 外观 / 定位 ----------------
    def _style(self):
        c1 = theme.qss_color(theme.text())
        c2 = theme.qss_color(theme.text2())
        c3 = theme.qss_color(theme.text3())
        self.title.setStyleSheet(f"color:{c1};background:transparent")
        self.subtitle.setStyleSheet(f"color:{c2};background:transparent")
        self.list_title.setStyleSheet(f"color:{c3};background:transparent")
        self.list_count.setStyleSheet(f"color:{theme.qss_color(theme.text2())};background:transparent")
        self.form_title.setStyleSheet(f"color:{c1};background:transparent")
        self.provider_hint.setStyleSheet(f"color:{c2};background:transparent")
        self.foot_hint.setStyleSheet(f"color:{c3};background:transparent")
        self.icon.setStyleSheet("background:#ff9f0a;color:white;border-radius:16px;")
        for row in self.rows:
            row.apply_style()
        self._set_status_color()
        self.update()

    def paintEvent(self, e):
        p = painter(self)
        r = QtCore.QRectF(self.rect()).adjusted(1, 1, -1, -1)
        for wdt, a in ((12, 10), (6, 18)):
            p.setPen(QtGui.QPen(QtGui.QColor(0, 0, 0, a), wdt))
            p.setBrush(Qt.BrushStyle.NoBrush)
            p.drawRoundedRect(r.adjusted(2, 2, -2, -2), 22, 22)
        c = _menu_bg_color()
        c.setAlpha(min(c.alpha(), 236))
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(c)
        p.drawRoundedRect(r, 22, 22)
        g = QtGui.QLinearGradient(0, r.top(), 0, r.bottom())
        g.setColorAt(0.0, QtGui.QColor(255, 255, 255, 105))
        g.setColorAt(0.45, QtGui.QColor(255, 255, 255, 30))
        g.setColorAt(1.0, QtGui.QColor(255, 255, 255, 42))
        p.setBrush(Qt.BrushStyle.NoBrush)
        p.setPen(QtGui.QPen(QtGui.QBrush(g), 1.2))
        p.drawRoundedRect(r.adjusted(0.7, 0.7, -0.7, -0.7), 21.3, 21.3)

    def _center(self):
        scr = QtGui.QGuiApplication.screenAt(QtGui.QCursor.pos()) or QtGui.QGuiApplication.primaryScreen()
        if scr is None:
            return
        g = scr.availableGeometry()
        self.adjustSize()
        h = max(520, min(self.sizeHint().height(), max(520, g.height() - 60)))
        self.resize(580, h)
        x = g.left() + (g.width() - self.width()) // 2
        y = g.top() + (g.height() - self.height()) // 2 - 20
        self.move(max(g.left() + 8, x), max(g.top() + 8, y))

    def _focus(self):
        hwnd = int(self.winId())
        try:
            import ctypes
            ctypes.windll.user32.SetForegroundWindow(hwnd)
        except Exception:  # noqa: BLE001
            pass
        self.activateWindow()
        QtCore.QTimer.singleShot(30, lambda: self.email_edit.setFocus(Qt.FocusReason.OtherFocusReason))

    # ---------------- 显示 / 关闭 ----------------
    def show_manage(self):
        self.accounts = self.ctx.mailcheck.accounts()
        self._edit_id = None
        self._testing = False
        self._test_token += 1
        self.test_btn.set_text("测试连接")
        self._reset_form()
        self._rebuild_list()
        self._set_status("")
        self._center()
        self.show()
        self.raise_()
        self._focus()

    def _close(self):
        self.hide()

    def keyPressEvent(self, e):
        if e.key() == Qt.Key.Key_Escape:
            self._close()
            return
        super().keyPressEvent(e)

    # ---------------- 账户列表 ----------------
    def _rebuild_list(self):
        while self.list_lay.count():
            it = self.list_lay.takeAt(0)
            w = it.widget()
            if w is not None:
                w.setParent(None)
        self.rows = []
        self.list_count.setText(f"{len(self.accounts)} 个" if self.accounts else "")
        if not self.accounts:
            empty = QtWidgets.QLabel("还没有绑定邮箱，在下方填写邮箱地址和 IMAP 授权码后保存即可添加。")
            empty.setFont(ui_font(11.5))
            empty.setWordWrap(True)
            empty.setStyleSheet(f"color:{theme.qss_color(theme.text3())};background:transparent;padding:8px 4px")
            self.list_lay.addWidget(empty)
            self.list_lay.addStretch(1)
            self.list_scroll.setFixedHeight(54)
            return
        for acct in self.accounts:
            row = _AccountRow(acct)
            row.toggled.connect(self._toggle_account)
            row.edited.connect(self._edit_account)
            row.deleted.connect(self._delete_account)
            self.rows.append(row)
            self.list_lay.addWidget(row)
        self.list_lay.addStretch(1)
        self.list_scroll.setFixedHeight(max(58, min(3, len(self.accounts)) * 60 + 2))

    def _save_accounts(self, status: str = ""):
        self.ctx.mailcheck.set_accounts(self.accounts)
        self.accounts = self.ctx.mailcheck.accounts()
        self._rebuild_list()
        if status:
            self._set_status(status)

    def _toggle_account(self, aid: str):
        for a in self.accounts:
            if a["id"] == aid:
                a["enabled"] = not a.get("enabled", True)
                self._save_accounts("已启用该邮箱" if a["enabled"] else "已停用该邮箱")
                return

    def _edit_account(self, aid: str):
        acct = next((a for a in self.accounts if a["id"] == aid), None)
        if not acct:
            return
        self._edit_id = aid
        self._auto_filled = False
        self.email_edit.setText(acct["user"])
        self.label_edit.setText(acct.get("label") or "")
        self.host_edit.setText(acct["host"])
        self.port_edit.setText(str(acct.get("port") or 993))
        self.password_edit.clear()
        self.password_edit.setPlaceholderText("留空则保持原授权码")
        self.form_title.setText("编辑邮箱")
        self.save_btn.set_text("保存修改")
        self.cancel_edit_btn.show()
        self._update_provider_hint()
        self._set_status("")
        self.email_edit.setFocus(Qt.FocusReason.OtherFocusReason)

    def _cancel_edit(self):
        self._reset_form()
        self._set_status("")

    def _reset_form(self):
        self._edit_id = None
        self._auto_filled = False
        self._auto_host = ""
        self.email_edit.clear()
        self.label_edit.clear()
        self.host_edit.clear()
        self.port_edit.setText("993")
        self.password_edit.clear()
        self.password_edit.setPlaceholderText("IMAP 授权码 / 应用专用密码")
        self.form_title.setText("添加邮箱")
        self.save_btn.set_text("保存邮箱")
        self.cancel_edit_btn.hide()
        self._update_provider_hint()

    # ---------------- 表单 ----------
    def _toggle_pwd_visible(self):
        self._pwd_visible = not self._pwd_visible
        self.password_edit.setEchoMode(
            QtWidgets.QLineEdit.EchoMode.Normal if self._pwd_visible else QtWidgets.QLineEdit.EchoMode.Password)
        self.eye_btn.set_text("隐藏" if self._pwd_visible else "显示")

    def _auto_detect(self):
        if self._edit_id is not None:
            return
        email = self.email_edit.text().strip()
        prov = provider_for_email(email)
        if not prov:
            return
        host_cur = self.host_edit.text().strip()
        if not host_cur or self._auto_filled:
            name, host, port = prov
            self._auto_host = host
            self._auto_filled = True
            self.host_edit.setText(host)
            self.port_edit.setText(str(port))
            self.provider_hint.setText(f"已自动识别服务商：{name} · {host}:{port}")

    def _host_changed(self):
        # 用户手动改服务器时，不再用邮箱域名覆盖
        if self.host_edit.text().strip() != self._auto_host:
            self._auto_filled = False
        self._update_provider_hint()

    def _update_provider_hint(self):
        host = self.host_edit.text().strip()
        port_txt = self.port_edit.text().strip() or "993"
        if host:
            name = provider_for_host(host)
            if name and name.lower() != host.lower():
                self.provider_hint.setText(f"服务商：{name} · {host}:{port_txt}")
            else:
                self.provider_hint.setText(f"自定义 IMAP：{host}:{port_txt}")
            return
        prov = provider_for_email(self.email_edit.text().strip())
        if prov:
            self.provider_hint.setText(f"自动识别：{prov[0]} · {prov[1]}:{prov[2]}（输入邮箱后会填入）")
        else:
            self.provider_hint.setText("支持 QQ / 163 / 126 / Gmail / Outlook / iCloud，或手动填写自定义 IMAP 服务器")

    def _collect_account(self) -> tuple[dict | None, str]:
        email_addr = self.email_edit.text().strip()
        if not email_addr or "@" not in email_addr:
            return None, "请填写完整的邮箱地址"
        host = self.host_edit.text().strip()
        if not host:
            prov = provider_for_email(email_addr)
            if prov:
                self._auto_detect()
                host = self.host_edit.text().strip()
        if not host:
            return None, "请填写 IMAP 服务器地址"
        try:
            port = int(self.port_edit.text().strip() or "993")
        except ValueError:
            return None, "端口必须是数字"
        if not (1 <= port <= 65535):
            return None, "端口范围应为 1~65535"
        old = next((a for a in self.accounts if a["id"] == self._edit_id), None) if self._edit_id else None
        password = self.password_edit.text()
        if not password and old:
            password = old.get("password") or ""
        if not password:
            return None, "请填写 IMAP 授权码 / 应用专用密码"
        acct = normalize_account({
            "id": self._edit_id or uuid.uuid4().hex[:10],
            "label": self.label_edit.text().strip(),
            "user": email_addr,
            "host": host,
            "port": port,
            "password": password,
            "enabled": old.get("enabled", True) if old else True,
        })
        return acct, ""

    def _on_test(self):
        if self._testing:
            return
        self._auto_detect()
        acct, err = self._collect_account()
        if acct is None:
            self._set_status(err, error=True)
            return
        self._testing = True
        self._test_token += 1
        token = self._test_token
        self.test_btn.set_text("测试中…")
        self._set_status("正在连接 IMAP 服务器…")
        bg.run_bg(test_account, acct,
                  on_done=lambda res, t=token: self._on_test_done(t, res),
                  on_error=lambda exc, t=token: self._on_test_done(t, (False, f"连接失败：{exc}")))

    def _on_test_done(self, token: int, res):
        if token != self._test_token:
            return
        self._testing = False
        self.test_btn.set_text("测试连接")
        ok, msg = res if isinstance(res, (tuple, list)) and len(res) == 2 else (False, str(res))
        self._set_status(str(msg), error=not ok, ok=ok)

    def _on_save(self):
        if self._testing:
            return
        self._auto_detect()
        acct, err = self._collect_account()
        if acct is None:
            self._set_status(err, error=True)
            return
        for a in self.accounts:
            if a["id"] != acct["id"] and a["user"].lower() == acct["user"].lower() \
                    and a["host"].lower() == acct["host"].lower():
                self._set_status("这个邮箱已经绑定过了", error=True)
                return
        if self._edit_id:
            self.accounts = [acct if a["id"] == self._edit_id else a for a in self.accounts]
        else:
            self.accounts.append(acct)
        self._reset_form()
        self._save_accounts("已保存，Wisland 会开始检查新邮件")
        self.email_edit.setFocus(Qt.FocusReason.OtherFocusReason)

    def _delete_account(self, aid: str):
        self.accounts = [a for a in self.accounts if a["id"] != aid]
        if self._edit_id == aid:
            self._reset_form()
        self._save_accounts("已删除邮箱")

    def _set_status(self, text: str, error: bool = False, ok: bool = False):
        self._status = text or ""
        self._status_kind = "ok" if ok and not error else "error" if error else "normal"
        self._set_status_color()

    def _set_status_color(self):
        kind = getattr(self, "_status_kind", "normal")
        col = theme.up() if kind == "error" else (theme.down() if kind == "ok" else theme.text2())
        self.status.setStyleSheet(f"color:{theme.qss_color(col)};background:transparent")
        self.status.setText(getattr(self, "_status", ""))