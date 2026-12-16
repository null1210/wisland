# -*- coding: utf-8 -*-
"""多邮箱（IMAP）绑定、详细新邮件预览、邮箱管理对话框测试。"""
import email
import email.policy
import imaplib
import time
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from PySide6 import QtCore, QtWidgets

from wisland.core.config import cfg
from wisland.services import mailcheck as mc
from wisland.services.notify import NotifyService, event_body_text, event_summary
from wisland.ui import mail_dialog as md
from wisland.ui.compact import CompactView
from wisland.ui.mail_dialog import MailAccountsDialog
from wisland.ui.pages.home import MessagesPage
from wisland.ui.widgets import PillButton


class _FakeIMAP:
    def __init__(self, uids=b"3 1 2", raw=b""):
        self.uids = uids
        self.raw = raw
        self.fetched = []
        self.logged_out = False
        self.selected = None

    def select(self, name, readonly=False):
        self.selected = (name, readonly)
        return "OK", [b"1"]

    def uid(self, cmd, *args):
        if cmd.lower() == "search":
            return "OK", [self.uids]
        if cmd.lower() == "fetch":
            self.fetched.append(args[0])
            return "OK", [(b"1 (BODY[] {99})", self.raw)]
        return "NO", []

    def logout(self):
        self.logged_out = True


def _sample_raw() -> bytes:
    """生成一封带中文发件人、主题、纯文本正文与附件的邮件。"""
    msg = email.message.EmailMessage(policy=email.policy.default)
    msg["From"] = "客户甲 <client@example.com>"
    msg["Subject"] = "季度报价单与交期"
    msg["Date"] = "Tue, 15 Dec 2026 10:00:00 +0800"
    msg.set_content("您好，附件是最新的报价单。\n\n请查收。")
    msg.add_alternative("<p>您好，<b>附件</b>是最新的报价单。</p>", subtype="html")
    msg.add_attachment(b"fake-pdf-bytes", maintype="application", subtype="pdf", filename="报价单.pdf")
    return msg.as_bytes()


class MailHelperTests(unittest.TestCase):
    def test_provider_and_webmail(self):
        self.assertEqual(mc.provider_for_email("12345@qq.com")[:2], ("QQ 邮箱", "imap.qq.com"))
        self.assertEqual(mc.provider_for_email("a@foxmail.com")[:2], ("QQ 邮箱", "imap.qq.com"))
        self.assertEqual(mc.provider_for_email("a@163.com")[:2], ("163 邮箱", "imap.163.com"))
        self.assertEqual(mc.provider_for_email("a@gmail.com")[:2], ("Gmail", "imap.gmail.com"))
        self.assertIsNone(mc.provider_for_email("a@unknown.invalid"))
        self.assertEqual(mc.webmail_url("x@qq.com"), "https://mail.qq.com/")
        self.assertEqual(mc.webmail_url("x@163.com"), "https://mail.163.com/")
        self.assertEqual(mc.webmail_url("x@foo.com|imap.gmail.com"), "https://mail.google.com/")
        self.assertEqual(mc.webmail_url("x@unknown.invalid"), "")
        self.assertEqual(mc.webmail_url(""), "")

    def test_normalize_account_and_label(self):
        a = mc.normalize_account({"user": " a@qq.com ", "host": " imap.qq.com ", "port": "abc",
                                  "label": " 工作邮箱 ", "password": "p"})
        self.assertEqual(a["id"], "a@qq.com|imap.qq.com")
        self.assertEqual(a["port"], 993)
        self.assertEqual(a["label"], "工作邮箱")
        self.assertEqual(mc.account_label(a), "工作邮箱")
        self.assertEqual(mc.account_label({"user": "b@163.com"}), "b@163.com")
        self.assertEqual(mc.account_label({}), "邮箱")
        self.assertFalse(mc.normalize_account({"enabled": False})["enabled"])

    def test_parse_message_plain_and_headers(self):
        info = mc.parse_message(_sample_raw())
        self.assertEqual(info["sender"], "客户甲")
        self.assertEqual(info["sender_email"], "client@example.com")
        self.assertEqual(info["subject"], "季度报价单与交期")
        self.assertIn("附件是最新的报价单", info["text"])
        self.assertNotIn("报价单.pdf", info["text"])
        self.assertNotIn("fake-pdf-bytes", info["text"])
        self.assertEqual(info["time"], 1797300000.0)

    def test_html_fallback_and_body_truncation(self):
        msg = email.message.EmailMessage(policy=email.policy.default)
        msg["From"] = "sender@example.com"
        msg["Subject"] = "HTML only"
        msg["Date"] = "Tue, 15 Dec 2026 10:00:00 +0800"
        msg.set_content("<script>bad()</script><p>第一段</p><br><b>第二段</b>"
                        + ("很长" * 400), subtype="html")
        info = mc.parse_message(msg.as_bytes())
        self.assertEqual(info["sender"], "sender@example.com")
        self.assertIn("第一段", info["text"])
        self.assertIn("第二段", info["text"])
        self.assertNotIn("bad()", info["text"])
        self.assertLessEqual(len(info["text"]), mc.BODY_PREVIEW_LEN)
        self.assertTrue(info["text"].endswith("…"))

    def test_invalid_raw_message_has_defaults(self):
        info = mc.parse_message(b"", fallback_time=123.0)
        self.assertEqual(info["sender"], "未知发件人")
        self.assertEqual(info["subject"], "")
        self.assertEqual(info["text"], "")
        self.assertEqual(info["time"], 123.0)

    def test_build_mail_event(self):
        acct = {"user": "me@163.com", "host": "imap.163.com", "label": "个人邮箱"}
        ev = mc.build_mail_event(acct, {"uid": "7", "sender": "客户", "sender_email": "c@x.com",
                                       "subject": "主题", "text": "正文", "time": 100.0})
        self.assertEqual(ev["kind"], "mail")
        self.assertEqual(ev["source"], "imap")
        self.assertEqual(ev["account"], "me@163.com")
        self.assertEqual(ev["account_label"], "个人邮箱")
        self.assertEqual(ev["uid"], "7")
        self.assertEqual(ev["sender"], "客户")
        self.assertEqual(ev["text"], "正文")

    def test_friendly_errors(self):
        self.assertIn("登录失败", mc._friendly_error(imaplib.IMAP4.error("LOGIN failed")))
        self.assertIn("超时", mc._friendly_error(TimeoutError()))


class MailCheckAccountTests(unittest.TestCase):
    def setUp(self):
        self.acct = {"id": "a1", "user": "me@qq.com", "host": "imap.qq.com",
                     "port": 993, "password": "auth-code", "label": "工作"}

    def test_first_check_baseline_does_not_fetch(self):
        fake = _FakeIMAP(uids=b"3 1 2")
        with patch.object(mc, "_login", return_value=fake):
            uids, details = mc.check_account(self.acct, None)
        self.assertEqual(uids, {"1", "2", "3"})
        self.assertEqual(details, [])
        self.assertEqual(fake.fetched, [])
        self.assertTrue(fake.logged_out)
        self.assertEqual(fake.selected, ("INBOX", True))

    def test_later_check_only_fetches_new_unseen(self):
        fake = _FakeIMAP(uids=b"1 2 3", raw=_sample_raw())
        with patch.object(mc, "_login", return_value=fake):
            uids, details = mc.check_account(self.acct, {"1", "2"})
        self.assertEqual(uids, {"1", "2", "3"})
        self.assertEqual(fake.fetched, ["3"])
        self.assertEqual(len(details), 1)
        self.assertEqual(details[0]["uid"], "3")
        self.assertEqual(details[0]["subject"], "季度报价单与交期")
        self.assertEqual(details[0]["sender"], "客户甲")

    def test_missing_credentials_raise(self):
        with self.assertRaises(ValueError):
            mc.check_account({"user": "a@qq.com", "host": "imap.qq.com", "password": ""}, None)

    def test_test_account_success_and_failure(self):
        fake = _FakeIMAP(uids=b"1 2 3 4")
        with patch.object(mc, "_login", return_value=fake):
            ok, msg = mc.test_account(self.acct)
        self.assertTrue(ok)
        self.assertIn("未读 4 封", msg)
        with patch.object(mc, "_login", side_effect=imaplib.IMAP4.error("auth failed")):
            ok, msg = mc.test_account(self.acct)
        self.assertFalse(ok)
        self.assertIn("登录失败", msg)

    def test_test_account_requires_fields(self):
        ok, msg = mc.test_account({"user": "bad", "host": "", "password": ""})
        self.assertFalse(ok)
        self.assertIn("邮箱地址", msg)


class MailCheckServiceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def setUp(self):
        p1 = patch.dict(cfg.data, {"mail": {"imap": [], "interval_s": 120}})
        p2 = patch.object(cfg, "save")
        p1.start()
        p2.start()
        self.addCleanup(p1.stop)
        self.addCleanup(p2.stop)
        self.svc = mc.MailCheckService()
        self.addCleanup(self.svc.stop)
        self.addCleanup(self.svc.deleteLater)

    def test_set_accounts_normalizes_and_sets_interval(self):
        changed = []
        self.svc.accounts_changed.connect(lambda: changed.append(1))
        self.svc._known = {"old": {"1"}, "keep": {"2"}}
        with patch.object(self.svc, "_reload_timer") as reload_timer, \
                patch.object(self.svc, "request_check") as request_check:
            self.svc._running = True
            self.svc.set_accounts([
                {"id": "keep", "user": " a@qq.com ", "host": "imap.qq.com", "password": "p"},
                {"id": "new", "user": "b@163.com", "host": "imap.163.com", "password": "p", "enabled": False},
            ])
        saved = cfg.get("mail.imap")
        self.assertEqual(len(saved), 2)
        self.assertEqual(saved[0]["user"], "a@qq.com")
        self.assertFalse(saved[1]["enabled"])
        self.assertEqual(cfg.get("mail.interval_s"), 60)
        self.assertEqual(changed, [1])
        self.assertNotIn("old", self.svc._known)
        self.assertIn("keep", self.svc._known)
        reload_timer.assert_called_once()
        request_check.assert_called_once_with(immediate=True)

    def test_active_accounts_filters_disabled_or_incomplete(self):
        cfg.set("mail.imap", [
            {"id": "ok", "user": "a@qq.com", "host": "imap.qq.com", "password": "p"},
            {"id": "disabled", "user": "b@qq.com", "host": "imap.qq.com", "password": "p", "enabled": False},
            {"id": "nopwd", "user": "c@qq.com", "host": "imap.qq.com", "password": ""},
        ])
        self.assertEqual([a["id"] for a in self.svc.active_accounts()], ["ok"])

    def test_webmail_for_custom_domain_uses_bound_host(self):
        cfg.set("mail.imap", [
            {"id": "corp", "user": "me@mycorp.cn", "host": "imap.exmail.qq.com", "password": "p"},
        ])
        self.assertEqual(self.svc.webmail_for("me@mycorp.cn"), "https://exmail.qq.com/")
        self.assertEqual(self.svc.webmail_for("x@qq.com"), "https://mail.qq.com/")
        self.assertEqual(self.svc.webmail_for("unknown@nowhere.invalid"), "")

    def test_thunderbird_migration_runs_once(self):
        cfg.data["mail"]["thunderbird_migrated"] = False
        tb = [{"id": "tb", "user": "old@qq.com", "host": "imap.qq.com", "password": ""}]
        with patch.object(mc, "thunderbird_accounts", return_value=tb):
            self.svc._migrate_thunderbird_once()
        self.assertTrue(cfg.get("mail.thunderbird_migrated"))
        self.assertEqual(cfg.get("mail.imap")[0]["user"], "old@qq.com")
        # 用户删掉全部邮箱后再次启动，不应把 Thunderbird 账户重新加回来
        cfg.set("mail.imap", [])
        with patch.object(mc, "thunderbird_accounts", return_value=tb) as tb_mock:
            self.svc._migrate_thunderbird_once()
        tb_mock.assert_not_called()
        self.assertEqual(cfg.get("mail.imap"), [])

    def test_check_all_aggregates_success_and_error(self):
        a1 = {"id": "a1", "user": "a@qq.com", "host": "imap.qq.com", "password": "p"}
        a2 = {"id": "a2", "user": "b@163.com", "host": "imap.163.com", "password": "p"}

        def fake_check(acct, known):
            if acct["id"] == "a1":
                self.assertIsNone(known)
                return {"1", "2"}, [{"uid": "2", "sender": "客户", "sender_email": "c@x.com",
                                     "subject": "主题", "text": "正文", "time": 10.0}]
            raise imaplib.IMAP4.error("auth failed")

        with patch.object(mc, "check_account", side_effect=fake_check):
            results, errors = self.svc._check_all([(a1, None), (a2, None)])
        self.assertEqual(len(results), 1)
        self.assertEqual(results[0][0], "a1")
        self.assertIn("a2", errors)
        self.assertIn("登录失败", errors["a2"])

        got = []
        self.svc.new_mail.connect(got.append)
        cfg.set("mail.imap", [a1])
        self.svc._done((results, errors))
        self.assertEqual(len(got), 1)
        ev = got[0]
        self.assertEqual(ev["kind"], "mail")
        self.assertEqual(ev["source"], "imap")
        self.assertEqual(ev["subject"], "主题")
        self.assertEqual(ev["account"], "a@qq.com")
        self.assertEqual(self.svc._known["a1"], {"1", "2"})
        self.assertIn("a2", self.svc.last_errors)
        self.assertFalse(self.svc._busy)


class NotifyMailTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def test_body_and_summary_for_imap_mail(self):
        ev = {"kind": "mail", "source": "imap", "sender": "客户甲", "sender_email": "c@x.com",
              "subject": "报价单", "text": "请查收附件", "account": "me@qq.com",
              "account_label": "工作邮箱"}
        self.assertEqual(event_body_text(ev), "主题：报价单\n请查收附件")
        self.assertEqual(event_summary(ev), "[工作邮箱] 客户甲：报价单")
        ev2 = dict(ev, subject="", text="正文只有这些")
        self.assertEqual(event_body_text(ev2), "正文只有这些")
        self.assertEqual(event_summary(ev2), "[工作邮箱] 客户甲：正文只有这些")
        ev3 = {"kind": "mail", "source": "imap", "sender": "客户", "subject": "", "text": ""}
        self.assertEqual(event_body_text(ev3), "")
        self.assertEqual(event_summary(ev3), "客户")

    def test_emit_mail_keeps_sender_only_for_imap(self):
        svc = NotifyService()
        got = []
        svc.notified.connect(got.append)
        ev = {"kind": "mail", "name": "邮件", "source": "imap", "sender": "客户", "subject": "主题",
              "text": "正文", "account": "me@qq.com", "account_label": "me@qq.com"}
        svc.on_mail_message(ev)
        self.assertEqual(len(got), 1)
        self.assertEqual(got[0]["sender"], "客户")
        self.assertEqual(svc.counts.get("mail"), 1)
        self.assertTrue(svc._mail_detail_enabled() is False)
        svc.mailcheck = SimpleNamespace(active_accounts=lambda: [{"id": "a"}])
        self.assertTrue(svc._mail_detail_enabled())
        svc.on_mail_message({"kind": "mail", "name": "邮件", "source": "flash", "sender": "x"})
        self.assertNotIn("sender", got[-1])

    def test_compact_mail_preview_fields(self):
        cv = CompactView()
        ev = {"kind": "mail", "source": "imap", "sender": "客户甲", "subject": "报价单",
              "text": "请查收附件", "account": "me@qq.com", "account_label": "工作邮箱",
              "time": time.time()}
        cv.msg = ev
        cv.view = "msg"
        self.assertEqual(cv._msg_app_name(ev), "工作邮箱")
        self.assertIn("主题：报价单", cv._msg_text())
        self.assertEqual(cv.msg_detail_hint(), "点击打开邮箱")
        cv.msg = {"kind": "wechat", "chat": "张三", "sender": "张三", "text": "你好"}
        self.assertEqual(cv.msg_detail_hint(), "")


class FakeMailCheck(QtCore.QObject):
    accounts_changed = QtCore.Signal()

    def __init__(self, accounts=None):
        super().__init__()
        self._accounts = [mc.normalize_account(a) for a in (accounts or [])]
        self.set_calls = []
        self.requested = []

    def accounts(self):
        return [dict(a) for a in self._accounts]

    def set_accounts(self, accounts):
        self._accounts = [mc.normalize_account(a) for a in (accounts or [])]
        self.set_calls.append([dict(a) for a in self._accounts])
        self.accounts_changed.emit()

    def webmail_url(self, account):
        return mc.webmail_url(account)


class MailAccountsDialogTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def setUp(self):
        self.backend = FakeMailCheck()
        self.ctx = SimpleNamespace(mailcheck=self.backend)

    def _dialog(self):
        dlg = MailAccountsDialog(self.ctx)
        self.addCleanup(dlg.deleteLater)
        self.addCleanup(dlg.hide)
        return dlg

    def test_add_email_auto_detect_and_validation(self):
        dlg = self._dialog()
        dlg.show_manage()
        self.assertEqual(len(dlg.rows), 0)
        self.assertEqual(dlg.list_count.text(), "")

        dlg.email_edit.setText("invalid")
        dlg.password_edit.setText("secret")
        dlg._on_save()
        self.assertIn("完整的邮箱地址", dlg.status.text())
        self.assertEqual(self.backend.set_calls, [])

        dlg.email_edit.setText("demo@qq.com")
        dlg._auto_detect()
        self.assertEqual(dlg.host_edit.text(), "imap.qq.com")
        self.assertEqual(dlg.port_edit.text(), "993")
        self.assertIn("QQ 邮箱", dlg.provider_hint.text())

        dlg.password_edit.setText("")
        dlg._on_save()
        self.assertIn("授权码", dlg.status.text())
        self.assertEqual(self.backend.set_calls, [])

        dlg.password_edit.setText("auth-code")
        dlg._on_save()
        self.assertEqual(len(self.backend.set_calls), 1)
        acct = self.backend.accounts()[0]
        self.assertEqual(acct["user"], "demo@qq.com")
        self.assertEqual(acct["host"], "imap.qq.com")
        self.assertEqual(acct["password"], "auth-code")
        self.assertTrue(acct["enabled"])
        self.assertTrue(acct["id"])
        self.assertEqual(len(dlg.rows), 1)
        self.assertEqual(dlg.rows[0].title.text(), "demo@qq.com")
        self.assertIn("imap.qq.com:993", dlg.rows[0].sub.text())
        self.assertEqual(dlg.email_edit.text(), "")
        self.assertIn("已保存", dlg.status.text())

    def test_manual_host_not_overwritten_by_email(self):
        dlg = self._dialog()
        dlg.show_manage()
        dlg.email_edit.setText("me@163.com")
        dlg.host_edit.setText("imap.custom.example")
        self.assertIn("自定义 IMAP", dlg.provider_hint.text())
        dlg._auto_detect()
        self.assertEqual(dlg.host_edit.text(), "imap.custom.example")
        self.assertIn("自定义 IMAP", dlg.provider_hint.text())

    def test_duplicate_email_rejected(self):
        self.backend = FakeMailCheck([{"id": "e1", "user": "a@qq.com", "host": "imap.qq.com",
                                       "password": "p"}])
        self.ctx = SimpleNamespace(mailcheck=self.backend)
        dlg = self._dialog()
        dlg.show_manage()
        dlg.email_edit.setText("a@qq.com")
        dlg.password_edit.setText("p")
        dlg._on_save()
        self.assertIn("已经绑定过", dlg.status.text())
        self.assertEqual(len(self.backend.accounts()), 1)

    def test_edit_keeps_password_and_toggle_delete(self):
        self.backend = FakeMailCheck([{"id": "e1", "user": "work@163.com", "host": "imap.163.com",
                                       "password": "old-secret"}])
        self.ctx = SimpleNamespace(mailcheck=self.backend)
        dlg = self._dialog()
        dlg.show_manage()
        self.assertEqual(len(dlg.rows), 1)

        dlg._edit_account("e1")
        self.assertEqual(dlg.form_title.text(), "编辑邮箱")
        self.assertEqual(dlg.save_btn.text, "保存修改")
        self.assertFalse(dlg.cancel_edit_btn.isHidden())
        self.assertEqual(dlg.password_edit.text(), "")
        self.assertIn("保持原授权码", dlg.password_edit.placeholderText())
        dlg.label_edit.setText("工作邮箱")
        dlg.password_edit.setText("")
        dlg._on_save()
        acct = self.backend.accounts()[0]
        self.assertEqual(acct["password"], "old-secret")
        self.assertEqual(acct["label"], "工作邮箱")
        self.assertEqual(dlg.rows[0].title.text(), "工作邮箱")
        self.assertIn("work@163.com", dlg.rows[0].sub.text())
        self.assertEqual(dlg.form_title.text(), "添加邮箱")
        self.assertTrue(dlg.cancel_edit_btn.isHidden())

        dlg._toggle_account("e1")
        self.assertFalse(self.backend.accounts()[0]["enabled"])
        self.assertIn("已停用", dlg.rows[0].sub.text())
        dlg._toggle_account("e1")
        self.assertTrue(self.backend.accounts()[0]["enabled"])

        dlg._delete_account("e1")
        self.assertEqual(self.backend.accounts(), [])
        self.assertEqual(len(dlg.rows), 0)
        self.assertEqual(dlg.list_scroll.height(), 54)
        self.assertIn("已删除", dlg.status.text())

    def test_edit_cancel_restores_add_form(self):
        self.backend = FakeMailCheck([{"id": "e1", "user": "work@163.com", "host": "imap.163.com",
                                       "password": "p"}])
        self.ctx = SimpleNamespace(mailcheck=self.backend)
        dlg = self._dialog()
        dlg.show_manage()
        dlg._edit_account("e1")
        dlg._cancel_edit()
        self.assertEqual(dlg.form_title.text(), "添加邮箱")
        self.assertEqual(dlg.email_edit.text(), "")
        self.assertEqual(dlg.save_btn.text, "保存邮箱")

    def test_test_connection_success_and_error(self):
        dlg = self._dialog()
        dlg.show_manage()
        dlg.email_edit.setText("demo@gmail.com")
        dlg._auto_detect()
        dlg.password_edit.setText("app-password")
        calls = []

        def fake_run_bg(fn, *args, on_done=None, on_error=None):
            calls.append((fn, args, on_done, on_error))

        with patch.object(md.bg, "run_bg", side_effect=fake_run_bg):
            dlg._on_test()
            self.assertTrue(dlg._testing)
            self.assertEqual(dlg.test_btn.text, "测试中…")
            self.assertEqual(len(calls), 1)
            fn, args, on_done, _err = calls[0]
            self.assertIs(fn, mc.test_account)
            self.assertEqual(args[0]["host"], "imap.gmail.com")
            on_done((True, "连接成功 · 未读 2 封"))
        self.assertFalse(dlg._testing)
        self.assertEqual(dlg.test_btn.text, "测试连接")
        self.assertIn("连接成功", dlg.status.text())

        with patch.object(md.bg, "run_bg", side_effect=fake_run_bg):
            dlg._on_test()
            self.assertTrue(dlg._testing)
            self.assertEqual(len(calls), 2)
            calls[-1][2]((False, "登录失败，请检查邮箱地址和 IMAP 授权码"))
        self.assertFalse(dlg._testing)
        self.assertIn("登录失败", dlg.status.text())

    def test_password_visibility_toggle(self):
        dlg = self._dialog()
        self.assertEqual(dlg.password_edit.echoMode(), QtWidgets.QLineEdit.EchoMode.Password)
        dlg._toggle_pwd_visible()
        self.assertEqual(dlg.password_edit.echoMode(), QtWidgets.QLineEdit.EchoMode.Normal)
        self.assertEqual(dlg.eye_btn.text, "隐藏")
        dlg._toggle_pwd_visible()
        self.assertEqual(dlg.password_edit.echoMode(), QtWidgets.QLineEdit.EchoMode.Password)
        self.assertEqual(dlg.eye_btn.text, "显示")

    def test_many_accounts_scroll_and_long_email_keeps_buttons(self):
        accts = [{"id": f"e{i}", "user": f"very-long-mailbox-name-{i}@some-company.example",
                  "host": "imap.some-company.example", "password": "p"} for i in range(5)]
        self.backend = FakeMailCheck(accts)
        self.ctx = SimpleNamespace(mailcheck=self.backend)
        dlg = self._dialog()
        dlg.show_manage()
        self.app.processEvents()
        self.assertEqual(dlg.list_scroll.height(), 182)
        self.assertGreater(dlg.list_scroll.verticalScrollBar().maximum(), 0)
        row = dlg.rows[0]
        self.assertLessEqual(row.del_btn.geometry().right(), row.width())
        self.assertLessEqual(row.edit_btn.geometry().right(), row.del_btn.geometry().left())

    def test_messages_page_exposes_mail_accounts_entry(self):
        class _Dlg:
            shown = 0

            def show_manage(self):
                self.shown += 1

        dlg = _Dlg()
        ctx = SimpleNamespace(notify=SimpleNamespace(counts={}, history=[]),
                              mailcheck=FakeMailCheck(), mail_dialog=dlg,
                              island=None, windows=SimpleNamespace())
        page = MessagesPage(ctx)
        self.addCleanup(page.deleteLater)
        btns = [b for b in page.findChildren(PillButton) if b.text == "邮箱账户"]
        self.assertEqual(len(btns), 1)
        page._open_mail_accounts()
        self.assertEqual(dlg.shown, 1)

    def test_close_hides_and_reopen_discards_stale_test(self):
        dlg = self._dialog()
        dlg.show_manage()
        dlg._testing = True
        dlg.test_btn.set_text("测试中…")
        dlg._on_test_done(dlg._test_token, (True, "连接成功"))
        self.assertIn("连接成功", dlg.status.text())
        dlg._close()
        self.assertTrue(dlg.isHidden())
        # 重新打开时，上一次仍在后台进行的测试结果必须失效
        old_token = dlg._test_token
        dlg.show_manage()
        self.assertEqual(dlg.test_btn.text, "测试连接")
        dlg._on_test_done(old_token, (True, "旧结果"))
        self.assertNotIn("旧结果", dlg.status.text())


if __name__ == "__main__":
    unittest.main()