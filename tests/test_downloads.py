# -*- coding: utf-8 -*-
"""浏览器 / 网盘下载进度监视与控制页下载卡片的回归测试。"""
import os
import sqlite3
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6 import QtCore, QtGui, QtWidgets

from wisland.core.config import cfg
from wisland.services.downloads import (DownloadMonitor, chromium_time, partial_target,
                                        read_chromium_downloads)

DOWNLOAD_CFG = {"enabled": True, "interval_ms": 1000, "dirs": [], "max_rows": 3,
                "stale_s": 20, "done_keep_s": 5}


def chrome_ts(unix: float) -> int:
    return int((unix + 11644473600.0) * 1_000_000)


def make_history(path: Path, rows: list[tuple]):
    con = sqlite3.connect(path)
    con.execute("""CREATE TABLE downloads (
        id INTEGER PRIMARY KEY, guid TEXT, current_path TEXT, target_path TEXT,
        received_bytes INTEGER, total_bytes INTEGER, state INTEGER,
        start_time INTEGER, end_time INTEGER)""")
    con.executemany(
        "INSERT INTO downloads (id, guid, current_path, target_path, received_bytes, total_bytes, state, "
        "start_time, end_time) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)", rows)
    con.commit()
    con.close()


def task_dict(**over):
    base = {
        "id": "browser:Edge:x:1:0", "source": "browser", "app": "Edge", "name": "文件.zip",
        "path": r"C:\Users\Plume\Downloads\文件.zip", "current_path": r"C:\Users\Plume\Downloads\文件.zip.crdownload",
        "received": 50, "total": 100, "percent": 50.0, "state": "downloading", "speed": 1024.0,
        "folder": r"C:\Users\Plume\Downloads", "started": 10.0, "ended": 0.0,
    }
    base.update(over)
    return base


class DownloadMonitorTests(unittest.TestCase):
    def setUp(self):
        for override in (patch.dict(cfg.data, {"downloads": dict(DOWNLOAD_CFG)}),
                         patch.object(cfg, "save")):
            override.start()
            self.addCleanup(override.stop)

    def test_partial_suffix_classification(self):
        self.assertEqual(partial_target("电影.mp4.baiduyun.p.downloading"), ("电影.mp4", "百度网盘"))
        self.assertEqual(partial_target("setup.exe.xltd"), ("setup.exe", "迅雷"))
        self.assertEqual(partial_target("movie.mkv.td"), ("movie.mkv", "迅雷"))
        self.assertEqual(partial_target("ubuntu.iso.crdownload"), ("ubuntu.iso", "浏览器"))
        self.assertEqual(partial_target("资料.zip.downloading"), ("资料.zip", "网盘"))
        self.assertEqual(partial_target("archive.zip.bc!"), ("archive.zip", "BT 下载"))
        self.assertIsNone(partial_target("normal.txt"))
        self.assertIsNone(partial_target(".crdownload"))

    def test_chromium_history_parses_active_and_only_recent_completion(self):
        now = 2_000_000_000.0
        with tempfile.TemporaryDirectory() as tmp:
            db = Path(tmp) / "History"
            make_history(db, [
                (1, "g1", r"C:\dl\movie.mp4.crdownload", r"C:\dl\movie.mp4", 25, 100, 0, chrome_ts(now - 10), 0),
                (2, "g2", r"C:\dl\song.mp3", r"C:\dl\song.mp3", 50, 50, 1, chrome_ts(now - 20), chrome_ts(now - 2)),
                (3, "g3", r"C:\dl\old.bin", r"C:\dl\old.bin", 10, 10, 1, chrome_ts(now - 200), chrome_ts(now - 100)),
                (4, "g4", r"C:\dl\broken.zip", r"C:\dl\broken.zip", 5, 100, 3, chrome_ts(now - 10), 0),
            ])
            tasks = read_chromium_downloads(str(db), "Edge", now, keep_done_s=5.0)
        self.assertEqual([t["state"] for t in tasks], ["downloading", "completed"])
        active = tasks[0]
        self.assertEqual(active["name"], "movie.mp4")
        self.assertEqual(active["path"], r"C:\dl\movie.mp4")
        self.assertEqual(active["received"], 25)
        self.assertAlmostEqual(active["percent"], 25.0)
        self.assertEqual(tasks[1]["name"], "song.mp3")
        self.assertEqual(tasks[1]["percent"], 100.0)
        self.assertAlmostEqual(chromium_time(chrome_ts(now)), now, places=3)

    def test_partial_file_speed_and_completion_signal(self):
        now = time.time()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            partial = root / "big.bin.baiduyun.p.downloading"
            partial.write_bytes(b"x" * 100)
            os.utime(partial, (now, now))
            mon = DownloadMonitor(history_files=[], dirs=[tmp])
            events = []
            mon.finished.connect(events.append)

            d1 = mon.poll_once(now=now, mono=100.0)
            self.assertTrue(d1["ok"])
            self.assertEqual(len(d1["tasks"]), 1)
            t1 = d1["tasks"][0]
            self.assertEqual((t1["app"], t1["name"], t1["state"]), ("百度网盘", "big.bin", "downloading"))
            self.assertEqual(t1["received"], 100)
            self.assertIsNone(t1["percent"])
            self.assertEqual(t1["speed"], 0.0)

            partial.write_bytes(b"x" * 300)
            os.utime(partial, (now + 1, now + 1))
            d2 = mon.poll_once(now=now + 1.0, mono=101.0)
            t2 = d2["tasks"][0]
            self.assertEqual(t2["received"], 300)
            self.assertAlmostEqual(t2["speed"], 200.0, places=3)

            final = root / "big.bin"
            partial.rename(final)
            os.utime(final, (now + 2, now + 2))
            d3 = mon.poll_once(now=now + 2.0, mono=102.0)
            self.assertTrue(events, "临时文件变成成品后应发出完成信号")
            self.assertEqual(events[0]["name"], "big.bin")
            self.assertEqual(d3["tasks"][0]["state"], "completed")
            self.assertEqual(d3["tasks"][0]["percent"], 100.0)

            d4 = mon.poll_once(now=now + 9.0, mono=109.0)
            self.assertFalse(d4["ok"])
            self.assertEqual(d4["tasks"], [])

    def test_browser_download_completion_emits_finished_once(self):
        now = time.time()
        with tempfile.TemporaryDirectory() as tmp:
            db = Path(tmp) / "History"
            started = chrome_ts(now - 5)
            make_history(db, [
                (1, "g1", r"C:\dl\file.zip.crdownload", r"C:\dl\file.zip", 40, 100, 0, started, 0),
            ])
            mon = DownloadMonitor(history_files=[("Edge", str(db))], dirs=[])
            events = []
            mon.finished.connect(events.append)
            d1 = mon.poll_once(now=now, mono=1.0)
            self.assertEqual(d1["tasks"][0]["state"], "downloading")

            db.unlink()
            make_history(db, [
                (1, "g1", r"C:\dl\file.zip", r"C:\dl\file.zip", 100, 100, 1, started, chrome_ts(now + 1 - 0.2)),
            ])
            d2 = mon.poll_once(now=now + 1.0, mono=2.0)
            self.assertEqual(events[0]["name"], "file.zip")
            self.assertEqual(d2["tasks"][0]["state"], "completed")
            mon.poll_once(now=now + 1.5, mono=2.5)
            self.assertEqual(len(events), 1, "同一个完成事件不应重复通知")

    def test_stale_partial_ignored_and_browser_task_deduplicates_partial(self):
        now = time.time()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            stale = root / "old.zip.part"
            stale.write_bytes(b"old")
            os.utime(stale, (now - 1000, now - 1000))
            mon = DownloadMonitor(history_files=[], dirs=[tmp])
            self.assertFalse(mon.poll_once(now=now, mono=10.0)["ok"])

            (root / "dupe.zip.part").write_bytes(b"x" * 20)
            os.utime(root / "dupe.zip.part", (now, now))
            db = root / "History"
            make_history(db, [
                (1, "g1", str(root / "dupe.zip.crdownload"), str(root / "dupe.zip"),
                 20, 100, 0, chrome_ts(now - 2), 0),
            ])
            mon2 = DownloadMonitor(history_files=[("Edge", str(db))], dirs=[tmp])
            d = mon2.poll_once(now=now, mono=10.0)
            self.assertEqual(len(d["tasks"]), 1)
            self.assertEqual(d["tasks"][0]["source"], "browser")
            self.assertEqual(d["tasks"][0]["percent"], 20.0)

    def test_disabled_monitor_returns_empty(self):
        cfg.set("downloads.enabled", False, save=False)
        mon = DownloadMonitor(history_files=[], dirs=[])
        self.assertFalse(mon.poll_once(now=time.time(), mono=1.0)["ok"])


class DownloadUiTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QtWidgets.QApplication.instance() or QtWidgets.QApplication([])

    def setUp(self):
        for override in (patch.dict(cfg.data, {"downloads": dict(DOWNLOAD_CFG)}),
                         patch.object(cfg, "save")):
            override.start()
            self.addCleanup(override.stop)

    @staticmethod
    def fake_ctx():
        noop = lambda *a, **k: None  # noqa: E731
        return SimpleNamespace(
            audio=SimpleNamespace(toggle_mute=noop, set_volume=noop, muted=lambda: False),
            brightness=SimpleNamespace(set=noop, refresh=noop),
            radio=SimpleNamespace(refresh=noop, set_bluetooth=noop, set_wifi=noop),
            clash=SimpleNamespace(set_sysproxy=noop, set_tun=noop, set_mode=noop, select=noop,
                                  test_delay=noop, open_app=noop, updated=SimpleNamespace(connect=noop)),
            torrent=SimpleNamespace(toggle_pause=noop, open_ui=noop),
        )

    def test_progress_card_shows_tasks_and_updates_height(self):
        from wisland.ui.pages.system import ControlsPage
        page = ControlsPage(self.fake_ctx())
        self.addCleanup(page.deleteLater)
        page.resize(640, 480)
        self.assertTrue(page.dlp_card.isHidden())
        self.assertEqual(page.preferred_height(), 252)

        tasks = [
            task_dict(id="a", name="a.zip", percent=40.0, received=40, total=100, speed=2048.0),
            task_dict(id="b", name="b.mp4", app="迅雷", source="partial", percent=None, received=1024, total=0,
                      speed=512.0, state="downloading"),
            task_dict(id="c", name="c.bin", app="夸克", state="paused", percent=65.0, received=65, total=100,
                      speed=0.0),
            task_dict(id="d", name="d.pdf", state="completed", percent=100.0, received=99, total=99,
                      speed=0.0),
        ]
        page.set_downloads({"ok": True, "tasks": tasks, "count": 3, "down": 2560.0})
        self.assertFalse(page.dlp_card.isHidden())
        self.assertEqual(len(page.dlp_list.tasks), 4)
        self.assertEqual(page.dlp_list.height(), 3 * page.dlp_list.ROW_H + 18)
        self.assertEqual(page.preferred_height(), 252 + 8 + 46 + page.dlp_list.height())
        self.assertIn("3 个任务", page.dlp_sum.text())

        # qBittorrent / Aria2 的任务也并入同一张下载进度卡片
        page.set_torrent({"ok": True, "app": "qBittorrent", "down": 4096.0, "up": 0.0, "active": 1,
                          "tasks": [task_dict(id="qb:1", source="torrent", app="qBittorrent", name="seed.iso")]})
        self.assertTrue(any(t.get("app") == "qBittorrent" for t in page.dlp_list.tasks))

        page.set_downloads({"ok": False, "tasks": [], "count": 0, "down": 0.0})
        page.set_torrent({"ok": False})
        self.assertTrue(page.dlp_card.isHidden())
        self.assertEqual(page.preferred_height(), 252)

    def test_download_list_paints_all_states(self):
        from wisland.ui.pages.system import DownloadList
        dl = DownloadList()
        self.addCleanup(dl.deleteLater)
        dl.resize(560, 170)
        dl.set_tasks([
            task_dict(id="a", state="downloading", percent=42.0, speed=2_000_000.0, received=42_000_000,
                      total=100_000_000),
            task_dict(id="b", state="downloading", app="迅雷", source="partial", percent=None, total=0,
                      received=3_000_000, speed=500_000.0),
            task_dict(id="c", state="paused", percent=10.0, speed=0.0),
            task_dict(id="d", state="completed", app="夸克", percent=100.0, speed=0.0),
        ], max_rows=4)
        img = QtGui.QImage(560, 220, QtGui.QImage.Format.Format_ARGB32)
        img.fill(0)
        dl.render(img)
        self.assertFalse(img.isNull())

    def test_download_progress_is_smoothed_between_samples(self):
        """新样本到来时进度条保持当前显示值并平滑追过去，且两次轮询之间按速度连续推进。"""
        from wisland.ui.pages.system import DownloadList
        dl = DownloadList()
        self.addCleanup(dl.deleteLater)
        dl.resize(560, 170)
        clock = [100.0]
        with patch("wisland.ui.pages.system.time.monotonic", side_effect=lambda: clock[0]):
            dl.set_tasks([task_dict(id="a", percent=40.0, received=40, total=100, speed=0.0)], max_rows=3)
            self.assertAlmostEqual(dl._motion["a"]["disp"], 40.0)

            clock[0] += 1.0
            dl.set_tasks([task_dict(id="a", percent=42.0, received=42, total=100, speed=2.0)], max_rows=3)
            self.assertAlmostEqual(dl._motion["a"]["disp"], 40.0, msg="新样本到达时不应瞬间跳到 42%")

            vals = []
            for _ in range(30):
                clock[0] += 0.02
                dl._advance(0.02, clock[0])
                vals.append(dl._motion["a"]["disp"])
            self.assertTrue(all(b >= a for a, b in zip(vals, vals[1:])), "显示进度必须单调平滑推进")
            self.assertGreater(vals[-1], 41.0)
            self.assertLess(vals[-1], 44.0)

    def test_download_list_keeps_smooth_state_when_order_changes(self):
        from wisland.ui.pages.system import DownloadList
        dl = DownloadList()
        self.addCleanup(dl.deleteLater)
        dl.set_tasks([task_dict(id="a", percent=40.0), task_dict(id="b", name="b.zip", percent=10.0)])
        dl.set_tasks([task_dict(id="b", name="b.zip", percent=12.0), task_dict(id="a", percent=43.0)])
        self.assertAlmostEqual(dl._motion["a"]["disp"], 40.0)
        self.assertAlmostEqual(dl._motion["b"]["disp"], 10.0)
        self.assertAlmostEqual(dl._motion["a"]["goal"], 43.0)
        self.assertAlmostEqual(dl._motion["b"]["goal"], 12.0)

    def test_download_completion_eases_to_full_bar(self):
        from wisland.ui.pages.system import DownloadList
        dl = DownloadList()
        self.addCleanup(dl.deleteLater)
        with patch("wisland.ui.pages.system.time.monotonic", return_value=200.0):
            dl.set_tasks([task_dict(id="a", percent=90.0, state="downloading")])
            dl.set_tasks([task_dict(id="a", percent=100.0, state="completed",
                                    received=100, total=100, speed=0.0)])
            self.assertAlmostEqual(dl._motion["a"]["disp"], 90.0)
            for _ in range(80):
                dl._advance(0.016, 200.0)
            self.assertAlmostEqual(dl._motion["a"]["disp"], 100.0, places=2)

    def test_compact_download_preview_shows_while_downloading_and_paints(self):
        from wisland.ui.compact import CompactView, H_DL, W_SIDE_DL, H_SIDE_DL
        cv = CompactView()
        cv.set_download([
            task_dict(id="a", name="电影.mkv", percent=40.0, received=40, total=100, speed=2048.0),
            task_dict(id="b", name="资料.zip", state="paused", percent=65.0, speed=0.0),
        ])
        self.assertEqual(cv.mode(), "download")
        self.assertTrue(cv.busy())
        self.assertEqual(cv.download["name"], "电影.mkv", "有下载中的任务时优先显示它")
        self.assertEqual(cv.download["count"], 2)
        w, h = cv.size_hint()
        self.assertEqual(h, H_DL)
        self.assertGreaterEqual(w, 276)
        cv.vertical = True
        self.assertEqual(cv.size_hint(), (W_SIDE_DL, H_SIDE_DL))
        cv.vertical = False

        # 横向 / 纵向都能完整绘制不崩溃
        for vertical in (False, True):
            cv.vertical = vertical
            cv.mode()
            cv._mode_t -= 1.0
            w, h = cv.size_hint()
            img = QtGui.QImage(int(w), int(h), QtGui.QImage.Format.Format_ARGB32)
            img.fill(0)
            p = QtGui.QPainter(img)
            cv.paint(p, QtCore.QRectF(0, 0, w, h), 1.0, 0.0)
            p.end()
            self.assertFalse(img.isNull())

        # 全部结束后回到普通收起态
        cv.set_download([task_dict(id="a", state="completed", percent=100.0)])
        self.assertIsNone(cv.download)
        self.assertEqual(cv.mode(), "idle")

    def test_compact_download_preview_smooths_progress_between_polls(self):
        from wisland.ui.compact import CompactView
        clock = [100.0]
        with patch("wisland.ui.compact.time.monotonic", side_effect=lambda: clock[0]):
            cv = CompactView()
            cv.set_download([task_dict(id="a", percent=40.0, received=40, total=100, speed=0.0)])
            self.assertAlmostEqual(cv._dl_disp, 40.0)

            clock[0] += 1.0
            cv.set_download([task_dict(id="a", percent=42.0, received=42, total=100, speed=2.0)])
            self.assertAlmostEqual(cv._dl_disp, 40.0, msg="新样本到达时不应瞬间跳到 42%")

            vals = []
            for _ in range(30):
                clock[0] += 0.02
                cv._advance_download(clock[0])
                vals.append(cv._dl_disp)
            self.assertTrue(all(b >= a for a, b in zip(vals, vals[1:])), "显示进度必须单调平滑推进")
            self.assertGreater(vals[-1], 41.0)
            self.assertLess(vals[-1], 45.0)

            # 其他来源的重复合并刷新不应打断按速度外推
            clock[0] += 0.5
            cv.set_download([task_dict(id="a", percent=42.0, received=42, total=100, speed=2.0)])
            cv._advance_download(clock[0])
            self.assertGreater(cv._dl_disp, 42.0)

    def test_compact_download_preview_priority_and_unknown_size(self):
        from wisland.ui.compact import CompactView
        cv = CompactView()
        cv.set_download([task_dict(id="partial", name="big.bin", percent=None, total=0, state="downloading")])
        self.assertIsNone(cv._dl_disp, "总大小未知时显示流动进度条")
        cv.vertical = True
        cv.mode()
        cv._mode_t -= 1.0
        img = QtGui.QImage(164, 158, QtGui.QImage.Format.Format_ARGB32)
        img.fill(0)
        p = QtGui.QPainter(img)
        cv.paint(p, QtCore.QRectF(0, 0, 164, 158), 1.0, 0.0)
        p.end()
        self.assertFalse(img.isNull())
        cv.vertical = False

        # 消息预览 / 临时活动优先级高于下载预览，结束后回到下载预览
        cv.set_msg({"sender": "张三", "name": "微信", "kind": "wechat", "time": time.time()})
        cv.set_view("msg")
        self.assertEqual(cv.mode(), "msg")
        cv.clear_msg()
        cv.set_view("clock")
        self.assertEqual(cv.mode(), "download")
        cv.show_activity({"glyph": "x", "title": "音量", "sub": "50%"}, 2.0)
        self.assertEqual(cv.mode(), "activity")
        cv.activity["until"] = time.monotonic() - 1
        self.assertEqual(cv.mode(), "download")

    def test_compact_multi_download_hover_expands_each_task_progress(self):
        from wisland.ui.compact import CompactView, H_DL, H_SIDE_DL, DL_ROW_H
        cv = CompactView()
        tasks = [
            task_dict(id="a", name="电影.mkv", percent=40.0, received=40, total=100, speed=2048.0),
            task_dict(id="b", name="资料.zip", percent=20.0, received=20, total=100, speed=1024.0),
            task_dict(id="c", name="系统.iso", state="paused", percent=60.0, received=60,
                      total=100, speed=0.0),
        ]
        cv.set_download(tasks)
        _, base_h = cv.size_hint()
        self.assertEqual(base_h, H_DL)
        self.assertTrue(cv.download_multi())
        cv.set_download_hover(True)
        self.assertTrue(cv.download_hover)
        extras, more = cv._dl_detail_rows()
        self.assertEqual([t["name"] for t in extras], ["资料.zip", "系统.iso"])
        self.assertEqual(more, 0)
        w, h = cv.size_hint()
        self.assertAlmostEqual(h, base_h + 8 + 2 * DL_ROW_H + 6)

        # 横向 / 纵向展开都能完整绘制
        for vertical in (False, True):
            cv.vertical = vertical
            cv.mode()
            cv._mode_t -= 1.0
            w, h = cv.size_hint()
            if vertical:
                self.assertGreater(h, H_SIDE_DL)
            img = QtGui.QImage(int(w) + 20, int(h) + 20, QtGui.QImage.Format.Format_ARGB32)
            img.fill(0)
            p = QtGui.QPainter(img)
            cv.paint(p, QtCore.QRectF(10, 10, w, h), 1.0, 0.0)
            p.end()
            self.assertFalse(img.isNull())

        cv.vertical = False
        cv.set_download_hover(False)
        self.assertEqual(cv.size_hint()[1], H_DL)

        # 任务少于两个时不再展开列表
        cv.set_download_hover(True)
        cv.set_download([tasks[0]])
        self.assertFalse(cv.download_hover)
        self.assertEqual(cv.size_hint()[1], H_DL)

    def test_compact_multi_download_keeps_each_task_smooth_and_caps_visible_rows(self):
        from wisland.ui.compact import CompactView, DL_MAX_EXTRA, DL_ROW_H
        clock = [100.0]
        with patch("wisland.ui.compact.time.monotonic", side_effect=lambda: clock[0]):
            cv = CompactView()
            cv.set_download([
                task_dict(id="a", name="a.bin", percent=40.0, received=40, total=100, speed=2.0),
                task_dict(id="b", name="b.bin", percent=20.0, received=20, total=100, speed=1.0),
            ])
            clock[0] += 1.0
            cv.set_download([
                task_dict(id="a", name="a.bin", percent=42.0, received=42, total=100, speed=2.0),
                task_dict(id="b", name="b.bin", percent=23.0, received=23, total=100, speed=1.0),
            ])
            self.assertAlmostEqual(cv._dl_disp, 40.0)
            self.assertAlmostEqual(cv._dl_motions["a"]["disp"], 40.0)
            self.assertAlmostEqual(cv._dl_motions["b"]["disp"], 20.0)
            for _ in range(20):
                clock[0] += 0.02
                cv._advance_download(clock[0])
            self.assertGreater(cv._dl_motions["a"]["disp"], 41.0)
            self.assertGreater(cv._dl_motions["b"]["disp"], 21.0)
            self.assertAlmostEqual(cv._dl_disp, cv._dl_motions["a"]["disp"])

        # 任务很多时只展开有限行，并给出剩余数量
        many = [task_dict(id=f"t{i}", name=f"f{i}.zip", percent=10.0) for i in range(7)]
        cv.set_download(many)
        cv.set_download_hover(True)
        extras, more = cv._dl_detail_rows()
        self.assertEqual(len(extras), DL_MAX_EXTRA)
        self.assertEqual(more, 7 - 1 - DL_MAX_EXTRA)
        _, h = cv.size_hint()
        self.assertGreater(h, 46 + DL_MAX_EXTRA * DL_ROW_H)


if __name__ == "__main__":
    unittest.main()