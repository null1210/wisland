# -*- coding: utf-8 -*-
"""微信 4.x 详细新消息：只读解密、会话差分、与任务栏闪烁的衔接。"""
import hashlib
import hmac
import os
import sqlite3
import struct
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from Crypto.Cipher import AES
from PySide6 import QtWidgets

from wisland.services.notify import NotifyService, event_body_text, event_summary
from wisland.services.wechat import (
    WeChatMessageService,
    WeChatStore,
    _CONFIG_XOR_MASK,
    decode_config_blob,
    decode_summary,
    decrypt_db_bytes,
    list_weixin_pids,
    verify_enc_key,
)
from wisland.ui.compact import CompactView

PAGE = 4096
KEY = 32
SALT = 16


# ---------------- 测试用 SQLCipher 4 加密工具 ----------------

def _encrypt_page(plain: bytes, key: bytes, salt: bytes, pgno: int) -> bytes:
    iv = hashlib.md5(f"iv-{pgno}".encode()).digest()
    p = bytearray(plain[:PAGE])
    p[PAGE - 80:] = b"\x00" * 80
    cipher = AES.new(key, AES.MODE_CBC, iv)
    if pgno == 1:
        ct = cipher.encrypt(bytes(p[16:PAGE - 80]))
        page = bytearray(salt + ct + iv)
    else:
        ct = cipher.encrypt(bytes(p[:PAGE - 80]))
        page = bytearray(ct + iv)
    mac_salt = bytes(b ^ 0x3A for b in salt)
    mac_key = hashlib.pbkdf2_hmac("sha512", key, mac_salt, 2, dklen=KEY)
    hm = hmac.new(mac_key, bytes(page[SALT:]), hashlib.sha512)
    hm.update(struct.pack("<I", pgno))
    page += hm.digest()
    assert len(page) == PAGE
    return bytes(page)


def _reserve_80(raw: bytes) -> bytes:
    """把普通 SQLite 页改成 SQLCipher 的 80 字节页尾保留布局（供测试造库）。"""
    out = bytearray(raw)
    for pi in range(len(out) // PAGE):
        base = pi * PAGE
        page = out[base:base + PAGE]
        h = 100 if pi == 0 else 0
        ptype = page[h]
        if ptype in (0x0D, 0x0A):
            ncell = struct.unpack_from(">H", page, h + 3)[0]
            cs = struct.unpack_from(">H", page, h + 5)[0]
            ptr0 = h + 8
        elif ptype in (0x05, 0x02):
            ncell = struct.unpack_from(">H", page, h + 3)[0]
            cs = struct.unpack_from(">H", page, h + 5)[0]
            ptr0 = h + 12
        else:
            continue
        if cs < 80:
            continue
        content = bytes(page[cs:PAGE])
        for i in range(ncell):
            at = ptr0 + i * 2
            off = struct.unpack_from(">H", page, at)[0]
            if off >= 80:
                struct.pack_into(">H", page, at, off - 80)
        struct.pack_into(">H", page, h + 5, cs - 80)
        page[cs - 80:cs - 80 + len(content)] = content
        page[PAGE - 80:PAGE] = b"\x00" * 80
        if pi == 0:
            page[20] = 80  # reserved space per page
        out[base:base + PAGE] = page
    return bytes(out)


def _plain_db(tmp: Path, name: str, sql: str) -> bytes:
    p = tmp / (name + f".{time.time_ns()}.plain")
    conn = sqlite3.connect(p)
    conn.execute("PRAGMA page_size=4096")
    conn.execute("PRAGMA journal_mode=DELETE")
    conn.executescript(sql)
    conn.commit()
    conn.close()
    raw = p.read_bytes()
    p.unlink()
    assert len(raw) % PAGE == 0
    return _reserve_80(raw)


def _encrypt_raw(raw: bytes, key: bytes, salt: bytes) -> bytes:
    out = bytearray()
    for i in range(len(raw) // PAGE):
        out += _encrypt_page(raw[i * PAGE:(i + 1) * PAGE], key, salt, i + 1)
    return bytes(out)


def _write_db(path: Path, sql: str, key: bytes, salt: bytes) -> None:
    key_hex = key.hex()
    salt_hex = salt.hex()
    tmp = path.parent
    raw = _plain_db(tmp, path.stem, sql)
    enc = _encrypt_raw(raw, key, salt)
    path.write_bytes(enc)
    # 同一秒内多次重写也要让 mtime_ns 变化
    st = path.stat()
    os.utime(path, ns=(st.st_atime_ns, st.st_mtime_ns + 1_000_000))
    assert key_hex and salt_hex


def _write_wal(path: Path, full_raw: bytes, key: bytes, salt: bytes) -> None:
    salt1, salt2 = 0x11223344, 0x55667788
    header = struct.pack(">IIIIII", 0x377F0682, 3007000, PAGE, 1, salt1, salt2) + b"\x00" * 8
    frames = bytearray()
    n = len(full_raw) // PAGE
    for pgno in range(1, n + 1):
        enc = _encrypt_page(full_raw[(pgno - 1) * PAGE:pgno * PAGE], key, salt, pgno)
        frames += struct.pack(">IIIIII", pgno, n if pgno == n else 0, salt1, salt2, 0, 0)
        frames += enc
    Path(str(path) + "-wal").write_bytes(header + bytes(frames))


CONTACT_SQL = """
CREATE TABLE contact(username TEXT, nick_name TEXT, remark TEXT, chat_room_notify INTEGER, flag INTEGER);
INSERT INTO contact VALUES ('100@chatroom', '项目交流群', '项目群', 1, 0);
INSERT INTO contact VALUES ('200@chatroom', '免打扰群', '', 0, 0);
INSERT INTO contact VALUES ('wxid_zhang', '张三', '', 0, 0);
INSERT INTO contact VALUES ('wxid_li', '小李', '', 0, 0);
INSERT INTO contact VALUES ('wxid_muted', '免打扰好友', '', 0, 512);
INSERT INTO contact VALUES ('wxid_me', '我自己', '', 0, 0);
"""


def session_sql(rows):
    out = ["""CREATE TABLE SessionTable(
        username TEXT, unread_count INTEGER, summary TEXT, last_timestamp INTEGER,
        last_msg_type INTEGER, last_msg_sender TEXT, last_sender_display_name TEXT);"""]
    for r in rows:
        un, uc, sm, ts, mt, ms, md = r
        def q(v):
            if v is None:
                return "NULL"
            if isinstance(v, (int, float)):
                return str(v)
            return "'" + str(v).replace("'", "''") + "'"
        out.append(f"INSERT INTO SessionTable VALUES ({q(un)},{q(uc)},{q(sm)},{q(ts)},{q(mt)},{q(ms)},{q(md)});")
    return "\n".join(out)


class WeChatCryptoAndParseTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def test_sqlcipher_db_and_wal_decrypt_in_memory(self):
        key = hashlib.sha256(b"session-test-key").digest()
        salt = b"0123456789abcdef"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            db = root / "session.db"
            old_sql = session_sql([("wxid_li", 0, "旧消息", 100, 1, "", "")])
            _write_db(db, old_sql, key, salt)
            self.assertTrue(verify_enc_key(key, db.read_bytes()[:PAGE]))
            self.assertFalse(verify_enc_key(b"\x01" * 32, db.read_bytes()[:PAGE]))

            conn = sqlite3.connect(":memory:")
            conn.deserialize(decrypt_db_bytes(str(db), key))
            self.assertEqual(conn.execute("SELECT summary FROM SessionTable").fetchone()[0], "旧消息")
            conn.close()

            # 新内容放进 -wal 帧：基础库保持不变，读取结果应是最新行
            new_sql = session_sql([("wxid_li", 3, "新来的消息", 200, 1, "", "")])
            new_raw = _plain_db(root, "new_session", new_sql)
            _write_wal(db, new_raw, key, salt)
            conn = sqlite3.connect(":memory:")
            conn.deserialize(decrypt_db_bytes(str(db), key))
            row = conn.execute("SELECT unread_count, summary, last_timestamp FROM SessionTable").fetchone()
            conn.close()
            self.assertEqual(row, (3, "新来的消息", 200))

    def test_config_cipher_blob_decode_matches_xor_mask(self):
        key_hex = "ab" * 32
        salt_hex = "cd" * 16
        raw = f"junk x'{key_hex}{salt_hex}' tail".encode()
        blob = bytes(b ^ _CONFIG_XOR_MASK[i % len(_CONFIG_XOR_MASK)] for i, b in enumerate(raw))
        self.assertEqual(decode_config_blob(blob), [(key_hex, salt_hex)])
        self.assertEqual(decode_config_blob(b"nothing"), [])

    def test_summary_decoding_and_placeholders(self):
        import zstandard as zstd
        data = zstd.ZstdCompressor().compress("压缩摘要".encode("utf-8"))
        self.assertEqual(decode_summary(data), "压缩摘要")
        self.assertEqual(decode_summary(b"plain"), "plain")
        self.assertEqual(decode_summary("文本"), "文本")
        self.assertEqual(decode_summary(None), "")

    def test_list_weixin_pids_is_fast_and_does_not_call_psutil(self):
        with patch("psutil.process_iter", side_effect=AssertionError("不应再遍历全部进程/内存信息")):
            t0 = time.perf_counter()
            pids = list_weixin_pids()
            elapsed = time.perf_counter() - t0
        self.assertIsInstance(pids, list)
        self.assertLess(elapsed, 0.3, f"枚举 Weixin 进程耗时过高：{elapsed:.3f}s")


class WeChatStoreTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def make_store(self, root: Path):
        sdir = root / "db_storage"
        (sdir / "session").mkdir(parents=True)
        (sdir / "contact").mkdir(parents=True)
        keys = {
            "session/session.db": hashlib.sha256(b"sess").digest(),
            "contact/contact.db": hashlib.sha256(b"cont").digest(),
        }
        salts = {"session/session.db": b"s" * 16, "contact/contact.db": b"c" * 16}

        def write_sessions(rows):
            _write_db(sdir / "session" / "session.db", session_sql(rows),
                      keys["session/session.db"], salts["session/session.db"])

        _write_db(sdir / "contact" / "contact.db", CONTACT_SQL,
                  keys["contact/contact.db"], salts["contact/contact.db"])
        now = int(time.time())
        base_rows = [
            ("wxid_li", 0, "在吗", now - 100, 1, "", ""),
            ("100@chatroom", 0, "上次群消息", now - 90, 1, "wxid_zhang", "张三"),
        ]
        write_sessions(base_rows)

        def scanner(pid, targets):
            return {rel: keys[rel].hex() for rel, _salt, _page in targets if rel in keys}

        store = WeChatStore(db_dir=sdir, account_discoverer=lambda: [sdir],
                            pid_lister=lambda: [4242], key_scanner=scanner)
        return store, write_sessions, now

    def test_baseline_then_detailed_unread_events(self):
        with tempfile.TemporaryDirectory() as tmp:
            store, write_sessions, now = self.make_store(Path(tmp))
            self.assertEqual(store.poll(), [])  # 首次只建基线，不把旧未读刷出来
            self.assertEqual(len(store._baselines[str(store._db_dir())]), 2)

            # 群聊：未读从 0 -> 2，摘要更新；发送者由 contact 表解析
            write_sessions([
                ("wxid_li", 0, "在吗", now - 100, 1, "", ""),
                ("100@chatroom", 2, "今晚八点开会", now + 5, 1, "wxid_zhang", "张三"),
            ])
            events = store.poll()
            self.assertEqual(len(events), 1)
            e = events[0]
            self.assertEqual(e["kind"], "wechat")
            self.assertEqual(e["source"], "wechat_db")
            self.assertEqual(e["chat"], "项目群")
            self.assertEqual(e["sender"], "项目群")
            self.assertEqual(e["sender_name"], "张三")
            self.assertEqual(e["text"], "今晚八点开会")
            self.assertEqual(e["delta"], 2)
            self.assertEqual(e["time"], float(now + 5))

            # 自己发消息 / 已读回落（未读不增加）不触发
            write_sessions([
                ("wxid_li", 0, "我发出去的消息", now + 20, 1, "", ""),
                ("100@chatroom", 0, "刚刚的群消息", now + 15, 1, "wxid_zhang", "张三"),
            ])
            self.assertEqual(store.poll(), [])

            # 私聊 0 -> 1：只显示联系人名，不带发送者前缀
            write_sessions([
                ("wxid_li", 1, "明天见", now + 30, 1, "", ""),
                ("100@chatroom", 0, "刚刚的群消息", now + 15, 1, "wxid_zhang", "张三"),
            ])
            events = store.poll()
            self.assertEqual(len(events), 1)
            self.assertEqual(events[0]["chat"], "小李")
            self.assertEqual(events[0]["sender_name"], "")
            self.assertEqual(events[0]["text"], "明天见")
            self.assertEqual(events[0]["delta"], 1)

    def test_force_poll_catches_open_chat_but_ignores_old(self):
        with tempfile.TemporaryDirectory() as tmp:
            store, write_sessions, now = self.make_store(Path(tmp))
            self.assertEqual(store.poll(), [])
            # 当前正打开的非免打扰会话未读不增加，但摘要变化时仍由闪烁强制轮询兜底
            write_sessions([
                ("wxid_li", 0, "在吗", now - 100, 1, "", ""),
                ("100@chatroom", 0, "正在查看的群消息", now + 2, 1, "wxid_zhang", "张三"),
            ])
            self.assertEqual(store.poll(False), [])
            events = store.poll(True)
            self.assertEqual(len(events), 1)
            self.assertEqual(events[0]["text"], "正在查看的群消息")
            self.assertEqual(events[0]["delta"], 1)
            # 没有变化时强制轮询也不重复
            self.assertEqual(store.poll(True), [])

    def test_muted_group_and_contact_are_not_notified(self):
        with tempfile.TemporaryDirectory() as tmp:
            store, write_sessions, now = self.make_store(Path(tmp))
            self.assertEqual(store.poll(), [])

            # 免打扰群：即使未读数增长、摘要变化，普通轮询和强制轮询都不提醒
            write_sessions([
                ("wxid_li", 0, "在吗", now - 100, 1, "", ""),
                ("100@chatroom", 0, "上次群消息", now - 90, 1, "wxid_zhang", "张三"),
                ("200@chatroom", 3, "免打扰群里的新消息", now + 5, 1, "wxid_zhang", "张三"),
                ("wxid_muted", 1, "免打扰好友的新消息", now + 6, 1, "", ""),
            ])
            self.assertEqual(store.poll(False), [])
            self.assertEqual(store.poll(True), [])

            # 免打扰期间已同步基线：取消免打扰后不会补发旧消息
            unmuted_sql = CONTACT_SQL.replace(
                "INSERT INTO contact VALUES ('200@chatroom', '免打扰群', '', 0, 0);",
                "INSERT INTO contact VALUES ('200@chatroom', '免打扰群', '', 1, 0);",
            )
            _write_db(
                store._db_dir() / "contact" / "contact.db",
                unmuted_sql,
                hashlib.sha256(b"cont").digest(),
                b"c" * 16,
            )
            events = store.poll(True)
            self.assertEqual([e for e in events if e["chat"] == "免打扰群"], [])

            # 取消免打扰后真正到来的新消息正常提醒
            write_sessions([
                ("wxid_li", 0, "在吗", now - 100, 1, "", ""),
                ("100@chatroom", 0, "上次群消息", now - 90, 1, "wxid_zhang", "张三"),
                ("200@chatroom", 4, "取消免打扰后的新消息", now + 30, 1, "wxid_zhang", "张三"),
                ("wxid_muted", 1, "免打扰好友的新消息", now + 6, 1, "", ""),
            ])
            events = store.poll(False)
            self.assertEqual([e["text"] for e in events], ["取消免打扰后的新消息"])

    def test_key_scan_failure_backs_off_until_pid_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            store, _write_sessions, _now = self.make_store(Path(tmp))
            calls = []

            def bad_scanner(pid, targets):
                calls.append(pid)
                return {}

            store._scan = bad_scanner
            self.assertEqual(store.poll(), [])
            self.assertEqual(store.poll(), [])
            self.assertEqual(calls, [4242])          # 扫描失败后 4 秒内不重复扫描内存
            store._pids = lambda: [5555]
            self.assertEqual(store.poll(), [])
            self.assertEqual(calls, [4242, 5555])    # 微信换了进程立即重试

    def test_no_weixin_process_skips_memory_scan(self):
        with tempfile.TemporaryDirectory() as tmp:
            store, _write_sessions, _now = self.make_store(Path(tmp))
            calls = []
            store._pids = lambda: []
            store._scan = lambda pid, targets: calls.append(pid) or {}
            self.assertEqual(store.poll(), [])
            self.assertEqual(store.poll(), [])
            self.assertEqual(calls, [])

    def test_salt_key_cache_avoids_rescan_when_switching_account(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            now = int(time.time())
            key_a = hashlib.sha256(b"acct-a-key").digest()
            key_b = hashlib.sha256(b"acct-b-key").digest()
            salts = {
                "a_session": b"a" * 16, "a_contact": b"b" * 16,
                "b_session": b"c" * 16, "b_contact": b"d" * 16,
            }
            sdir_a = root / "wxid_a" / "db_storage"
            sdir_b = root / "wxid_b" / "db_storage"
            for sdir, key, ssalt, csalt, text in (
                (sdir_a, key_a, salts["a_session"], salts["a_contact"], "账号A消息"),
                (sdir_b, key_b, salts["b_session"], salts["b_contact"], "账号B消息"),
            ):
                (sdir / "session").mkdir(parents=True)
                (sdir / "contact").mkdir(parents=True)
                _write_db(sdir / "session" / "session.db",
                          session_sql([("wxid_li", 0, text, now - 10, 1, "", "")]), key, ssalt)
                _write_db(sdir / "contact" / "contact.db", CONTACT_SQL, key, csalt)
            salt_a = salts["a_session"].hex()
            calls = []

            def scanner(pid, targets, sink=None):
                calls.append(pid)
                out = {}
                for rel, salt, _page in targets:
                    if salt == salt_a:
                        out[rel] = key_a.hex()
                if sink is not None:
                    sink[salts["b_session"].hex()] = key_b.hex()
                    sink[salts["b_contact"].hex()] = key_b.hex()
                return out

            store = WeChatStore(account_discoverer=lambda: [sdir_a],
                                pid_lister=lambda: [4242], key_scanner=scanner)
            self.assertEqual(store.poll(), [])
            self.assertEqual(calls, [4242])
            store._discover = lambda: [sdir_b]
            self.assertEqual(store.poll(), [])      # 账号 B 的 salt 来自之前 blob 缓存，无需再扫内存
            self.assertEqual(calls, [4242])

    def test_group_body_prefix_and_history_format(self):
        ev = {
            "kind": "wechat", "name": "微信", "source": "wechat_db",
            "sender": "项目群", "chat": "项目群", "sender_name": "张三",
            "text": "今晚八点开会", "time": 1.0, "delta": 1,
        }
        self.assertEqual(event_body_text(ev), "张三：今晚八点开会")
        self.assertEqual(event_summary(ev), "项目群：张三：今晚八点开会")
        private = dict(ev, chat="小李", sender="小李", sender_name="", text="明天见")
        self.assertEqual(event_body_text(private), "明天见")
        self.assertEqual(event_summary(private), "小李：明天见")
        # 已有通用来源保持原样
        self.assertEqual(event_body_text({"text": "内容"}), "内容")
        self.assertEqual(event_summary({"sender": "张三", "text": ""}), "张三 发来消息")

    def test_compact_message_preview_shows_group_sender_detail(self):
        cv = CompactView()
        cv.set_msg({
            "kind": "wechat", "name": "微信", "source": "wechat_db",
            "sender": "项目群", "chat": "项目群", "sender_name": "张三",
            "text": "今晚八点开会", "time": time.time(),
        })
        self.assertEqual(cv._msg_text(), "张三：今晚八点开会")
        self.assertEqual(cv.msg_detail_hint(), "")
        cv.set_msg({"kind": "mail", "name": "邮件", "source": "imap", "subject": "通知", "time": time.time()})
        self.assertEqual(cv.msg_detail_hint(), "点击打开邮箱")
        cv.set_msg({"kind": "wechat", "name": "微信", "source": "flash", "time": time.time()})
        self.assertIn("任务栏提醒不包含消息正文", cv._msg_text())


class WeChatFlashCoordinationTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def make_service(self):
        svc = NotifyService()
        self.addCleanup(svc.deleteLater)
        svc._running = True
        polls = []

        class FakeWechat:
            def request_poll(self, flash=False):
                polls.append(flash)

        svc.wechat = FakeWechat()
        notified = []
        svc.notified.connect(notified.append)
        return svc, notified, polls

    def detail(self, delta=2):
        return {
            "kind": "wechat", "name": "微信", "source": "wechat_db",
            "sender": "项目群", "chat": "项目群", "sender_name": "张三",
            "text": "今晚八点开会", "time": time.time(), "delta": delta,
        }

    def test_flash_waits_for_detail_then_emits_once(self):
        svc, notified, polls = self.make_service()
        with patch("wisland.services.notify.exe_of_hwnd", return_value="weixin.exe"):
            svc.on_flash(1234)
        self.assertEqual(polls, [True])
        self.assertEqual(notified, [], "微信闪烁先等本地详情，不立刻发通用提示")
        self.assertTrue(svc._flash_timer.isActive())
        self.assertIsNotNone(svc._pending_flash)

        svc.on_wechat_message(self.detail(delta=2))
        self.assertFalse(svc._flash_timer.isActive())
        self.assertEqual(len(notified), 1)
        self.assertEqual(notified[0]["source"], "wechat_db")
        self.assertEqual(svc.counts["wechat"], 2)
        self.assertEqual(svc.history[0]["sender_name"], "张三")

    def test_detail_arriving_after_fallback_upgrades_history_without_double_count(self):
        svc, notified, _polls = self.make_service()
        with patch("wisland.services.notify.exe_of_hwnd", return_value="weixin.exe"):
            svc.on_flash(1234)
        svc._flash_fallback()
        self.assertEqual(len(notified), 1)
        self.assertEqual(notified[0]["source"], "flash")
        self.assertEqual(svc.counts["wechat"], 1)

        svc.on_wechat_message(self.detail(delta=2))
        self.assertEqual(len(notified), 2)
        self.assertEqual(notified[-1]["source"], "wechat_db")
        self.assertEqual(svc.history[0]["sender_name"], "张三")
        self.assertEqual(svc.counts["wechat"], 1, "升级通用提示不应重复累加未读数")

    def test_other_apps_flash_still_emit_immediately(self):
        svc, notified, polls = self.make_service()
        with patch("wisland.services.notify.exe_of_hwnd", return_value="qq.exe"):
            svc.on_flash(99)
        self.assertEqual(polls, [])
        self.assertEqual(len(notified), 1)
        self.assertEqual(notified[0]["kind"], "qq")
        self.assertEqual(notified[0]["source"], "flash")

    def test_message_service_signal_forwards_events(self):
        svc = WeChatMessageService(enabled=False)
        got = []
        svc.message.connect(got.append)
        ev = self.detail(1)
        svc._on_polled([ev])
        self.assertEqual(got, [ev])
        svc.request_poll(True)  # 未启动 / 禁用时不应触发后台任务
        self.assertFalse(svc._busy)


if __name__ == "__main__":
    unittest.main()