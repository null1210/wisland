# -*- coding: utf-8 -*-
"""微信 4.x 新消息详情（本地只读）。

Windows 微信 4.x 不会把消息写进系统 Toast（wpndatabase），任务栏闪烁也只带
「微信有新消息」。这里直接读取本机微信自己的会话数据库，拿到 会话/群名、
发送者、消息摘要、未读数，用来替换掉只有标题的「新消息」提示。

链路：
  1. 在 Weixin.exe 可读内存里只读定位 WCDB 的 Config.Cipher 对象，得到
     各库密钥；密钥只留在内存里，不写盘、不注入、不 hook。
  2. 用 SQLCipher 4（AES-256-CBC + HMAC-SHA512）在内存中解密 session.db，
     应用 -wal 增量帧；联系人库只在变化时重读。
  3. 轮询 SessionTable：未读数增加的会话视为新消息，第一次只建基线，不补发
     历史未读。正文只放在内存里，供收起态预览 / 消息页悬停显示。
"""
from __future__ import annotations

import ctypes
import ctypes.wintypes as wt
import hashlib
import hmac
import os
import re
import sqlite3
import struct
import time
from pathlib import Path

from PySide6 import QtCore

from wisland.core.bg import run_bg

PAGE_SZ = 4096
KEY_SZ = 32
SALT_SZ = 16
RESERVE_SZ = 80
SQLITE_HDR = b"SQLite format 3\x00"
WAL_HEADER_SZ = 32
WAL_FRAME_HEADER_SZ = 24

POLL_MS = 700
HISTORY_MAX = 80

# Windows 4.1+/4.2+：WCDB Config.Cipher 的字段名与保存配置 blob 的 XOR 掩码
_CIPHER_NAME = b"com.Tencent.WCDB.Config.Cipher"
_CONFIG_XOR_MASK = bytes.fromhex(
    "d2c7442458020000004889442450488b"
    "450048844c2448488944254048584c24"
)
_MAX_USER_ADDR = 0x0000_8000_0000_0000
_CONFIG_BLOB_MAX = 1024
_LITERAL_RE = re.compile(rb"[xX]'([0-9a-fA-F]{64,192})'")

_MESSAGE_LABELS = {
    3: "[图片]", 34: "[语音]", 43: "[视频]", 47: "[表情]",
    48: "[位置]", 49: "[文件/链接]", 50: "[通话]", 51: "[视频号]",
    10000: "[系统消息]",
}


# ---------------- 纯函数：解析 / 格式化 ----------------

def decode_summary(raw) -> str:
    """SessionTable.summary -> 文本；兼容明文 str 与 zstd 压缩的 bytes。"""
    if raw is None:
        return ""
    if isinstance(raw, (bytes, bytearray)):
        data = bytes(raw)
        if not data:
            return ""
        try:
            import zstandard as zstd
            data = zstd.ZstdDecompressor().decompress(data)
        except Exception:  # noqa: BLE001
            pass
        return data.decode("utf-8", "replace")
    return str(raw)


def clean_summary(text: str) -> str:
    """压成单行摘要，去掉控制字符并限制长度（本地绘制足够）。"""
    s = str(text or "").replace("\x00", "")
    s = re.sub(r"\s+", " ", s).strip()
    return s[:400]


def placeholder_for_type(local_type) -> str:
    try:
        base = int(local_type) & 0xFFFFFFFF
    except (TypeError, ValueError):
        return ""
    return _MESSAGE_LABELS.get(base, "")


def resolve_display_name(contacts: dict[str, str], username: str, fallback: str = "") -> str:
    u = str(username or "")
    if u and contacts.get(u):
        return contacts[u]
    fb = str(fallback or "").strip()
    if fb:
        return fb
    return u


def build_event(row: dict, contacts: dict[str, str], delta: int) -> dict:
    """把一行 SessionTable 记录变成 Wisland 的消息事件。"""
    username = str(row.get("username") or "")
    is_group = "@chatroom" in username
    chat_name = resolve_display_name(contacts, username, "") or "微信"

    raw_summary = decode_summary(row.get("summary"))
    sender_hint = ""
    if is_group and ":\n" in raw_summary:
        head, tail = raw_summary.split(":\n", 1)
        if head and len(head) <= 80 and not re.search(r"\s", head):
            sender_hint, raw_summary = head.strip(), tail
    body = clean_summary(raw_summary)

    sender_name = ""
    if is_group:
        sender_user = str(row.get("last_msg_sender") or "").strip()
        disp = str(row.get("last_sender_display_name") or "").strip()
        if contacts.get(sender_user):
            sender_name = contacts[sender_user]
        elif disp:
            sender_name = disp
        elif sender_hint:
            sender_name = resolve_display_name(contacts, sender_hint)
        if sender_user and sender_name == sender_user and disp:
            sender_name = disp
    if not body:
        body = placeholder_for_type(row.get("last_msg_type")) or ("发来消息" if sender_name else "收到一条消息")

    ts = float(row.get("last_timestamp") or 0)
    unread = max(0, int(row.get("unread_count") or 0))
    return {
        "kind": "wechat",
        "name": "微信",
        "source": "wechat_db",
        "time": ts or time.time(),
        "sender": chat_name,
        "chat": chat_name,
        "sender_name": sender_name,
        "text": body,
        "is_group": is_group,
        "unread": unread,
        "delta": max(1, int(delta or 1)),
    }


# ---------------- SQLCipher 4 内存解密 ----------------

def verify_enc_key(enc_key: bytes, page1: bytes) -> bool:
    """校验 32 字节原始密钥：SQLite 第 1 页 HMAC-SHA512。"""
    if len(enc_key) != KEY_SZ or len(page1) < PAGE_SZ:
        return False
    try:
        salt = page1[:SALT_SZ]
        mac_salt = bytes(b ^ 0x3A for b in salt)
        mac_key = hashlib.pbkdf2_hmac("sha512", enc_key, mac_salt, 2, dklen=KEY_SZ)
        hm = hmac.new(mac_key, page1[SALT_SZ:PAGE_SZ - RESERVE_SZ + 16], hashlib.sha512)
        hm.update(struct.pack("<I", 1))
        return hmac.compare_digest(hm.digest(), page1[PAGE_SZ - 64:PAGE_SZ])
    except Exception:  # noqa: BLE001
        return False


def _decrypt_page(key: bytes, page: bytes, pgno: int) -> bytes:
    from Crypto.Cipher import AES
    iv = page[PAGE_SZ - RESERVE_SZ:PAGE_SZ - RESERVE_SZ + 16]
    cipher = AES.new(key, AES.MODE_CBC, iv)
    if pgno == 1:
        dec = cipher.decrypt(page[SALT_SZ:PAGE_SZ - RESERVE_SZ])
        return SQLITE_HDR + dec + b"\x00" * RESERVE_SZ
    return cipher.decrypt(page[:PAGE_SZ - RESERVE_SZ]) + b"\x00" * RESERVE_SZ


def decrypt_db_bytes(db_path: str, key: bytes) -> bytes:
    """在内存里解出完整 SQLite 镜像（含 -wal 已提交帧），不落明文文件。"""
    with open(db_path, "rb") as f:
        raw = f.read()
    if len(raw) < PAGE_SZ:
        raise ValueError("database too small")
    pages = len(raw) // PAGE_SZ
    out = bytearray(pages * PAGE_SZ)
    for i in range(pages):
        page = raw[i * PAGE_SZ:(i + 1) * PAGE_SZ]
        out[i * PAGE_SZ:(i + 1) * PAGE_SZ] = _decrypt_page(key, page, i + 1)

    wal_path = db_path + "-wal"
    if os.path.exists(wal_path):
        try:
            with open(wal_path, "rb") as wf:
                wal = wf.read()
            if len(wal) > WAL_HEADER_SZ:
                salt1, salt2 = struct.unpack(">II", wal[16:24])
                pos = WAL_HEADER_SZ
                frame = WAL_FRAME_HEADER_SZ + PAGE_SZ
                while pos + frame <= len(wal):
                    fh = wal[pos:pos + WAL_FRAME_HEADER_SZ]
                    pgno = struct.unpack(">I", fh[0:4])[0]
                    fs1, fs2 = struct.unpack(">II", fh[8:16])
                    ep = wal[pos + WAL_FRAME_HEADER_SZ:pos + frame]
                    pos += frame
                    if not pgno or pgno > 2_000_000 or fs1 != salt1 or fs2 != salt2:
                        continue
                    if pgno > pages:
                        out.extend(b"\x00" * ((pgno - pages) * PAGE_SZ))
                        pages = pgno
                    out[(pgno - 1) * PAGE_SZ:pgno * PAGE_SZ] = _decrypt_page(key, ep, pgno)
        except OSError:
            pass
    # 内存反序列化不支持 WAL 标志位，改成普通 rollback 模式字节
    if len(out) >= 20:
        out[18] = 1
        out[19] = 1
    return bytes(out)


def open_db_bytes(data: bytes) -> sqlite3.Connection:
    conn = sqlite3.connect(":memory:")
    conn.deserialize(data)
    return conn


# ---------------- Windows 进程内存只读密钥扫描 ----------------

if os.name == "nt":
    _k32 = ctypes.WinDLL("kernel32", use_last_error=True)

    class _MBI(ctypes.Structure):
        _fields_ = [
            ("BaseAddress", ctypes.c_uint64),
            ("AllocationBase", ctypes.c_uint64),
            ("AllocationProtect", wt.DWORD),
            ("_pad1", wt.DWORD),
            ("RegionSize", ctypes.c_uint64),
            ("State", wt.DWORD),
            ("Protect", wt.DWORD),
            ("Type", wt.DWORD),
            ("_pad2", wt.DWORD),
        ]

    class _PROCESSENTRY32W(ctypes.Structure):
        _fields_ = [
            ("dwSize", wt.DWORD),
            ("cntUsage", wt.DWORD),
            ("th32ProcessID", wt.DWORD),
            ("th32DefaultHeapID", ctypes.c_void_p),
            ("th32ModuleID", wt.DWORD),
            ("cntThreads", wt.DWORD),
            ("th32ParentProcessID", wt.DWORD),
            ("pcPriClassBase", wt.LONG),
            ("dwFlags", wt.DWORD),
            ("szExeFile", wt.WCHAR * 260),
        ]

    class _PROCESS_MEMORY_COUNTERS(ctypes.Structure):
        _fields_ = [
            ("cb", wt.DWORD),
            ("PageFaultCount", wt.DWORD),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
        ]

    _k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    _k32.OpenProcess.restype = wt.HANDLE
    _k32.CloseHandle.argtypes = [wt.HANDLE]
    _k32.CloseHandle.restype = wt.BOOL
    _k32.VirtualQueryEx.argtypes = [wt.HANDLE, ctypes.c_uint64, ctypes.POINTER(_MBI), ctypes.c_size_t]
    _k32.VirtualQueryEx.restype = ctypes.c_size_t
    _k32.ReadProcessMemory.argtypes = [wt.HANDLE, ctypes.c_uint64, ctypes.c_void_p,
                                       ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    _k32.ReadProcessMemory.restype = wt.BOOL
    _k32.CreateToolhelp32Snapshot.argtypes = [wt.DWORD, wt.DWORD]
    _k32.CreateToolhelp32Snapshot.restype = wt.HANDLE
    _k32.Process32FirstW.argtypes = [wt.HANDLE, ctypes.POINTER(_PROCESSENTRY32W)]
    _k32.Process32FirstW.restype = wt.BOOL
    _k32.Process32NextW.argtypes = [wt.HANDLE, ctypes.POINTER(_PROCESSENTRY32W)]
    _k32.Process32NextW.restype = wt.BOOL
    try:
        _k32_get_mem = _k32.K32GetProcessMemoryInfo
        _k32_get_mem.argtypes = [wt.HANDLE, ctypes.POINTER(_PROCESS_MEMORY_COUNTERS), wt.DWORD]
        _k32_get_mem.restype = wt.BOOL
    except AttributeError:  # pragma: no cover - 旧系统兜底
        _k32_get_mem = None
else:  # pragma: no cover - 本项目发 Windows 版
    _k32 = None
    _MBI = None
    _PROCESSENTRY32W = None
    _PROCESS_MEMORY_COUNTERS = None
    _k32_get_mem = None


def _u64(data: bytes, off: int) -> int:
    if off < 0 or off + 8 > len(data):
        return 0
    return struct.unpack_from("<Q", data, off)[0]


def _probable_key(data: bytes) -> bool:
    return (len(data) == KEY_SZ and len(set(data)) >= 15
            and data not in {b"\x00" * KEY_SZ, b"\xff" * KEY_SZ})


def decode_config_blob(blob: bytes) -> list[tuple[str, str | None]]:
    """解开 Config.Cipher 的 XOR 配置 blob，抽取 (密钥hex, salthex|None)。"""
    mask = _CONFIG_XOR_MASK
    decoded = bytes(b ^ mask[i % len(mask)] for i, b in enumerate(blob))
    out: list[tuple[str, str | None]] = []
    for m in _LITERAL_RE.finditer(decoded):
        try:
            run = m.group(1).decode("ascii").lower()
        except UnicodeDecodeError:
            continue
        if len(run) < 64:
            continue
        out.append((run[:64], run[64:96] if len(run) >= 96 else None))
    return out


def _process_rss(pid: int) -> int:
    if _k32 is None or _k32_get_mem is None:
        return 0
    handle = _k32.OpenProcess(0x0410, False, int(pid))      # QUERY_INFORMATION | VM_READ
    if not handle:
        return 0
    try:
        pmc = _PROCESS_MEMORY_COUNTERS()
        pmc.cb = ctypes.sizeof(pmc)
        if _k32_get_mem(handle, ctypes.byref(pmc), pmc.cb):
            return int(pmc.WorkingSetSize)
    except Exception:  # noqa: BLE001
        pass
    finally:
        try:
            _k32.CloseHandle(handle)
        except Exception:  # noqa: BLE001
            pass
    return 0


_PID_CACHE_TTL = 2.0
_pid_cache: tuple[float, list[int]] | None = None


def list_weixin_pids() -> list[int]:
    """只枚举进程名，不调用 psutil（之前用 process_iter + memory_info 会卡 1.8 秒并偶发崩溃）。"""
    global _pid_cache
    if _k32 is None or _PROCESSENTRY32W is None:
        return []
    now = time.monotonic()
    if _pid_cache is not None and now - _pid_cache[0] < _PID_CACHE_TTL:
        return list(_pid_cache[1])
    pids: list[int] = []
    snap = None
    try:
        snap = _k32.CreateToolhelp32Snapshot(0x00000002, 0)   # TH32CS_SNAPPROCESS
        if not snap or snap == ctypes.c_void_p(-1).value:
            return []
        entry = _PROCESSENTRY32W()
        entry.dwSize = ctypes.sizeof(_PROCESSENTRY32W)
        found: list[tuple[int, int]] = []
        ok = _k32.Process32FirstW(snap, ctypes.byref(entry))
        while ok:
            try:
                if str(entry.szExeFile or "").lower() == "weixin.exe":
                    pid = int(entry.th32ProcessID)
                    if pid > 0:
                        found.append((pid, _process_rss(pid)))
            except Exception:  # noqa: BLE001
                pass
            ok = _k32.Process32NextW(snap, ctypes.byref(entry))
        found.sort(key=lambda x: -x[1])
        pids = [pid for pid, _ in found]
        _pid_cache = (now, list(pids))
        return pids
    except Exception:  # noqa: BLE001
        return []
    finally:
        if snap and snap != ctypes.c_void_p(-1).value:
            try:
                _k32.CloseHandle(snap)
            except Exception:  # noqa: BLE001
                pass


def _read_mem(handle, addr: int, size: int) -> bytes:
    if size <= 0:
        return b""
    buf = ctypes.create_string_buffer(size)
    got = ctypes.c_size_t(0)
    if _k32.ReadProcessMemory(handle, ctypes.c_uint64(addr), buf, size, ctypes.byref(got)):
        return buf.raw[:got.value]
    return b""


def _enum_regions(handle) -> list[tuple[int, int, int]]:
    regions: list[tuple[int, int, int]] = []
    addr = 0
    mbi = _MBI()
    readable = {0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80}
    while addr < _MAX_USER_ADDR:
        ret = _k32.VirtualQueryEx(handle, ctypes.c_uint64(addr), ctypes.byref(mbi), ctypes.sizeof(mbi))
        if not ret:
            break
        if (mbi.State == 0x1000 and mbi.Protect in readable
                and 0 < mbi.RegionSize < 500 * 1024 * 1024):
            regions.append((int(mbi.BaseAddress), int(mbi.RegionSize), int(mbi.Protect)))
        nxt = int(mbi.BaseAddress) + int(mbi.RegionSize)
        if nxt <= addr:
            break
        addr = nxt
    return regions


def scan_config_cipher_keys(pid: int, targets: list[tuple[str, str, bytes]],
                            key_sink: dict[str, str] | None = None) -> dict[str, str]:
    """扫描单个 Weixin.exe：targets = [(rel, salt_hex, page1)] -> {rel: keyhex}。

    只扫非可执行页找类名字符串、只扫可写页找指针，避免每次把 1GB 映像全读两遍卡住主线程；
    key_sink 用来缓存 Config.Cipher 里解出来的全部 (salt -> key)，切换账号时不用重新扫内存。
    """
    if os.name != "nt" or _k32 is None or not targets:
        return {}
    handle = _k32.OpenProcess(0x0410, False, int(pid))  # VM_READ | QUERY_INFORMATION
    if not handle:
        return {}
    found: dict[str, str] = {}
    remaining = {rel: (salt, page) for rel, salt, page in targets}
    try:
        regions = _enum_regions(handle)
        needle_addrs: set[int] = set()
        # 类名字符串在 .rdata / 只读数据页；跳过巨大的 EXECUTE_READ 代码段
        for idx, (base, size, protect) in enumerate(regions):
            if protect & 0x10 or protect & 0x20:   # EXECUTE / EXECUTE_READ
                continue
            if idx % 16 == 0:
                time.sleep(0)
            data = _read_mem(handle, base, size)
            if not data:
                continue
            pos = data.find(_CIPHER_NAME)
            while pos >= 0:
                needle_addrs.add(base + pos)
                pos = data.find(_CIPHER_NAME, pos + 1)
        if not needle_addrs:
            return found

        patterns = [struct.pack("<Q", a) + struct.pack("<Q", len(_CIPHER_NAME))
                    for a in sorted(needle_addrs)]
        seen: set[tuple[str, str | None]] = set()
        # 指针只可能出现在可写页（堆 / 已加载模块的 .data）
        for idx, (base, size, protect) in enumerate(regions):
            if not remaining:
                break
            if not (protect & 0x04 or protect & 0x08 or protect & 0x40 or protect & 0x80):
                continue
            if idx % 16 == 0:
                time.sleep(0)
            data = _read_mem(handle, base, size)
            if not data:
                continue
            for pat in patterns:
                pos = data.find(pat)
                while pos >= 0:
                    if not remaining:
                        break
                    node_addr = base + pos - 0x10
                    node = _read_mem(handle, node_addr, 0x50) if node_addr >= 0x10 else b""
                    if (len(node) >= 0x40 and _u64(node, 0x10) in needle_addrs
                            and _u64(node, 0x18) == len(_CIPHER_NAME)):
                        cfg = _u64(node, 0x28)
                        if 0x10000 <= cfg < _MAX_USER_ADDR:
                            obj = _read_mem(handle, cfg + 0x88, 0x28)
                            if len(obj) >= 0x18:
                                dptr, dlen = _u64(obj, 0x8), _u64(obj, 0x10)
                                if (0 < dlen <= _CONFIG_BLOB_MAX
                                        and 0x10000 <= dptr < _MAX_USER_ADDR):
                                    blob = _read_mem(handle, dptr, int(dlen))
                                    if blob and len(blob) == dlen:
                                        for khex, esalt in decode_config_blob(blob):
                                            cand = (khex, esalt)
                                            if cand in seen:
                                                continue
                                            seen.add(cand)
                                            try:
                                                kb = bytes.fromhex(khex)
                                            except ValueError:
                                                continue
                                            if not _probable_key(kb):
                                                continue
                                            if key_sink is not None and esalt:
                                                key_sink.setdefault(esalt, khex)
                                            for rel, (salt, page1) in list(remaining.items()):
                                                if esalt and esalt != salt:
                                                    continue
                                                if verify_enc_key(kb, page1):
                                                    found[rel] = khex
                                                    remaining.pop(rel, None)
                    pos = data.find(pat, pos + 1)
    finally:
        try:
            _k32.CloseHandle(handle)
        except Exception:  # noqa: BLE001
            pass
    return found


# ---------------- 数据目录 / 会话读取 ----------------

def xwechat_roots() -> list[Path]:
    roots: list[Path] = []
    appdata = os.environ.get("APPDATA", "")
    cfg_dir = Path(appdata) / "Tencent" / "xwechat" / "config" if appdata else None
    if cfg_dir and cfg_dir.is_dir():
        try:
            for ini in cfg_dir.glob("*.ini"):
                try:
                    text = ini.read_text(encoding="utf-8", errors="ignore").strip()
                except OSError:
                    continue
                if not text or any(c in text for c in "\r\n\x00") or len(text) > 400:
                    continue
                p = Path(text)
                if not p.is_dir():
                    continue
                if p.name.lower() == "xwechat_files":
                    roots.append(p)
                else:
                    roots.append(p / "xwechat_files")
                    roots.append(p)
        except OSError:
            pass
    try:
        roots.append(Path.home() / "Documents" / "xwechat_files")
    except Exception:  # noqa: BLE001
        pass
    out: list[Path] = []
    seen: set[str] = set()
    for r in roots:
        try:
            key = os.path.normcase(str(r.resolve()))
        except OSError:
            key = os.path.normcase(str(r))
        if key not in seen:
            seen.add(key)
            out.append(r)
    return out


def discover_accounts() -> list[Path]:
    """返回按最近活跃排序的 wxid_*/db_storage 目录。"""
    found: list[tuple[float, Path]] = []
    for root in xwechat_roots():
        if not root.is_dir():
            continue
        try:
            for child in root.iterdir():
                db_dir = child / "db_storage"
                sess = db_dir / "session" / "session.db"
                if child.is_dir() and sess.is_file():
                    m = sess.stat().st_mtime
                    wal = db_dir / "session" / "session.db-wal"
                    if wal.exists():
                        m = max(m, wal.stat().st_mtime)
                    found.append((m, db_dir))
        except OSError:
            continue
    found.sort(key=lambda x: -x[0])
    return [p for _, p in found]


def _file_sig(path: str) -> tuple:
    try:
        st = os.stat(path)
        sig = [st.st_mtime_ns, st.st_size]
    except OSError:
        return (0, 0)
    try:
        stw = os.stat(path + "-wal")
        sig += [stw.st_mtime_ns, stw.st_size]
    except OSError:
        sig += [0, 0]
    return tuple(sig)


class WeChatStore:
    """无 Qt 依赖的只读读取器；测试里可直接构造。"""

    def __init__(self, db_dir: str | os.PathLike | None = None,
                 account_discoverer=None, pid_lister=None, key_scanner=None):
        self._fixed_db_dir = Path(db_dir) if db_dir else None
        self._discover = account_discoverer or discover_accounts
        self._pids = pid_lister or list_weixin_pids
        self._scan = key_scanner or scan_config_cipher_keys
        self._keys: dict[str, dict[str, str]] = {}
        self._pid_sig: tuple[int, ...] = ()
        self._baselines: dict[str, dict[str, tuple[int, int, str]]] = {}
        self._recent_changes: dict[str, dict[str, tuple[int, str, dict]]] = {}
        self._contacts: dict[str, dict[str, str]] = {}
        self._mutes: dict[str, set[str]] = {}
        self._contact_sig: dict[str, tuple] = {}
        self._session_sig: dict[str, tuple] = {}
        self._initialized: set[str] = set()
        self._scan_block: dict[tuple[str, tuple[int, ...]], tuple[float, float]] = {}
        self._salt_keys: dict[str, str] = {}
        self.last_error = ""

    # ----- account / keys -----
    def _db_dir(self) -> Path | None:
        if self._fixed_db_dir is not None:
            return self._fixed_db_dir
        accounts = self._discover()
        return accounts[0] if accounts else None

    def _active_pids(self) -> list[int]:
        pids = tuple(self._pids())
        if pids != self._pid_sig:
            self._keys.clear()
            self._scan_block.clear()
            self._pid_sig = pids
        return list(pids)

    def _ensure_keys(self, db_dir: Path, rels: list[str]) -> dict[str, str]:
        key = str(db_dir)
        cached = self._keys.setdefault(key, {})
        pages: dict[str, bytes] = {}
        salt_by_rel: dict[str, str] = {}
        for rel in rels:
            p = db_dir / rel
            try:
                page1 = p.read_bytes()[:PAGE_SZ]
            except OSError:
                continue
            if len(page1) < PAGE_SZ:
                continue
            salt_by_rel[rel] = page1[:SALT_SZ].hex()
            pages[rel] = page1

        def unresolved() -> list[tuple[str, str, bytes]]:
            out: list[tuple[str, str, bytes]] = []
            for rel, salt in salt_by_rel.items():
                khex = cached.get(rel)
                if khex:
                    try:
                        if verify_enc_key(bytes.fromhex(khex), pages[rel]):
                            continue
                    except ValueError:
                        pass
                out.append((rel, salt, pages[rel]))
            return out

        need = unresolved()
        if need:
            pids = self._active_pids()
            cached = self._keys.setdefault(key, {})   # _active_pids 换进程时可能清过缓存
            # 先从之前 Config.Cipher 里解出的 salt->key 缓存匹配，切账号不用重新扫内存
            matched = False
            for rel, salt, page1 in list(need):
                khex = self._salt_keys.get(salt)
                if khex:
                    try:
                        kb = bytes.fromhex(khex)
                        if _probable_key(kb) and verify_enc_key(kb, page1):
                            cached[rel] = khex
                            matched = True
                    except ValueError:
                        pass
            need = unresolved() if matched else need
            # 微信在登录页 / 版本不匹配时可能找不到密钥：扫描失败后指数退避（2s→30s），
            # 避免反复遍历整个微信内存把 CPU 吃满。
            block_key = (key, tuple(pids))
            now = time.monotonic()
            entry = self._scan_block.get(block_key, (0.0, 2.0))
            if need and pids and now >= entry[0]:
                for pid in pids:
                    try:
                        got = self._scan(pid, need, self._salt_keys)
                    except TypeError:
                        # 兼容测试 / 外部注入的两参数 key_scanner
                        got = self._scan(pid, need)
                    if got:
                        cached.update(got)
                        need = [t for t in need if t[0] not in got]
                    if not need:
                        self._scan_block.pop(block_key, None)
                        break
                if need:
                    delay = min(entry[1] * 2.0 if entry[0] else 2.0, 30.0)
                    delay = max(2.0, delay)
                    self._scan_block[block_key] = (now + delay, delay)
        return {rel: cached[rel] for rel in salt_by_rel if cached.get(rel)}

    # ----- contacts -----
    def _load_contacts(self, db_dir: Path, keys: dict[str, str]) -> dict[str, str]:
        sdir = str(db_dir)
        sig = _file_sig(str(db_dir / "contact" / "contact.db"))
        cached_sig = self._contact_sig.get(sdir)
        if cached_sig == sig and sdir in self._contacts:
            return self._contacts[sdir]
        names: dict[str, str] = {}
        muted: set[str] = set()
        khex = keys.get("contact/contact.db")
        loaded = False
        if khex:
            try:
                data = decrypt_db_bytes(str(db_dir / "contact" / "contact.db"), bytes.fromhex(khex))
                conn = open_db_bytes(data)
                try:
                    cols = {r[1] for r in conn.execute("PRAGMA table_info(contact)")}
                    if "username" in cols:
                        nick_col = "nick_name" if "nick_name" in cols else ("nickname" if "nickname" in cols else "")
                        remark_col = "remark" if "remark" in cols else ""
                        has_notify = "chat_room_notify" in cols
                        has_flag = "flag" in cols
                        sel = ["username"]
                        if nick_col:
                            sel.append(nick_col)
                        else:
                            sel.append("''")
                        if remark_col:
                            sel.append(remark_col)
                        else:
                            sel.append("''")
                        if has_notify:
                            sel.append("chat_room_notify")
                        if has_flag:
                            sel.append("flag")
                        sql = f"SELECT {', '.join(sel)} FROM contact"
                        for row in conn.execute(sql):
                            uname = row[0]
                            if not uname:
                                continue
                            uname = str(uname)
                            nick, remark = row[1], row[2]
                            names[uname] = str(remark or nick or uname)
                            idx = 3
                            notify_val = None
                            flag_val = 0
                            if has_notify:
                                notify_val = row[idx]
                                idx += 1
                            if has_flag:
                                flag_val = row[idx]
                            try:
                                if uname.endswith("@chatroom"):
                                    # 微信 4.x：群聊 contact.chat_room_notify == 0 表示消息免打扰
                                    if has_notify and notify_val is not None and int(notify_val) == 0:
                                        muted.add(uname)
                                elif has_flag and flag_val and (int(flag_val) & 512):
                                    # 单聊：contact.flag 的 512 位表示消息免打扰
                                    muted.add(uname)
                            except (TypeError, ValueError):
                                pass
                finally:
                    conn.close()
                self._contact_sig[sdir] = sig
                loaded = True
            except Exception:  # noqa: BLE001
                pass
        if loaded:
            self._contacts[sdir] = names
            self._mutes[sdir] = muted
        elif sdir not in self._contacts:
            self._contacts[sdir] = names
            self._mutes[sdir] = set()
        return self._contacts[sdir]

    # ----- session rows -----
    def _load_sessions(self, db_dir: Path, key_hex: str) -> list[dict]:
        data = decrypt_db_bytes(str(db_dir / "session" / "session.db"), bytes.fromhex(key_hex))
        conn = open_db_bytes(data)
        try:
            cols = {r[1] for r in conn.execute("PRAGMA table_info(SessionTable)")}
            needed = ["username", "unread_count", "summary", "last_timestamp",
                      "last_msg_type", "last_msg_sender", "last_sender_display_name"]
            sel = []
            for c in needed:
                if c in cols:
                    sel.append(c)
                elif c == "last_timestamp" and "sort_timestamp" in cols:
                    sel.append("sort_timestamp AS last_timestamp")
                else:
                    sel.append(f"NULL AS {c}")
            where = "WHERE last_timestamp > 0" if "last_timestamp" in cols else (
                "WHERE sort_timestamp > 0" if "sort_timestamp" in cols else "")
            sql = (f"SELECT {', '.join(sel)} FROM SessionTable {where} "
                   "ORDER BY last_timestamp ASC")
            rows = conn.execute(sql).fetchall()
        finally:
            conn.close()
        out = []
        for r in rows:
            out.append({
                "username": r[0] or "",
                "unread_count": r[1] or 0,
                "summary": r[2],
                "last_timestamp": r[3] or 0,
                "last_msg_type": r[4] or 0,
                "last_msg_sender": r[5] or "",
                "last_sender_display_name": r[6] or "",
            })
        return out

    # ----- public -----
    def poll(self, force: bool = False) -> list[dict]:
        self.last_error = ""
        try:
            return self._poll(force)
        except Exception as e:  # noqa: BLE001
            self.last_error = f"{type(e).__name__}: {e}"
            return []

    def _poll(self, force: bool) -> list[dict]:
        db_dir = self._db_dir()
        if db_dir is None:
            return []
        sdir = str(db_dir)
        sess_path = str(db_dir / "session" / "session.db")
        sig = _file_sig(sess_path)
        if not force and self._session_sig.get(sdir) == sig and sdir in self._initialized:
            return []

        keys = self._ensure_keys(db_dir, ["session/session.db", "contact/contact.db"])
        skey = keys.get("session/session.db")
        if not skey:
            # 微信未登录 / 进程未启动时拿不到密钥，保持待读，等下一次
            return []

        contacts = self._load_contacts(db_dir, keys)
        muted = self._mutes.get(sdir, set())
        rows = self._load_sessions(db_dir, skey)
        now = time.time()

        base = self._baselines.setdefault(sdir, {})
        first = sdir not in self._initialized
        events: list[dict] = []
        new_base: dict[str, tuple[int, int, str]] = {}
        recent = dict(self._recent_changes.get(sdir, {}))
        for k, (ts0, _fp0, _row0) in list(recent.items()):
            if ts0 < now - 20:
                recent.pop(k, None)

        for row in rows:
            username = str(row.get("username") or "")
            if not username:
                continue
            unread = max(0, int(row.get("unread_count") or 0))
            ts = int(row.get("last_timestamp") or 0)
            body = clean_summary(decode_summary(row.get("summary")))
            fp = hashlib.md5(body.encode("utf-8", "replace")).hexdigest()[:10]
            new_base[username] = (ts, unread, fp)
            if first:
                continue
            if username in muted:
                # 已开启消息免打扰的群聊/联系人：不提醒，但仍同步基线，
                # 以后取消免打扰时不会把免打扰期间积压的旧消息一次补提醒出来。
                recent.pop(username, None)
                continue
            prev = base.get(username)
            if prev is None:
                # 基线之后新建的会话：只有确实有未读且时间很新才提示
                if unread > 0 and ts >= now - 30 and body:
                    events.append(build_event(row, contacts, unread))
                continue
            prev_ts, prev_unread, prev_fp = prev
            delta = max(0, unread - prev_unread)
            advanced = ts > prev_ts or fp != prev_fp
            if delta > 0 and advanced and body:
                events.append(build_event(row, contacts, delta))
                recent.pop(username, None)
            elif advanced and delta == 0 and ts > prev_ts and ts >= now - 20 and body:
                if force:
                    events.append(build_event(row, contacts, 1))
                    recent.pop(username, None)
                else:
                    recent[username] = (ts, fp, dict(row))

        if force and not events:
            # 当前正打开的会话未读数不增长：用刚缓存的变化行兜底；免打扰会话已在上方过滤
            for username, (ts, _fp, row) in list(recent.items()):
                if username not in muted and ts >= now - 20:
                    events.append(build_event(row, contacts, 1))
                recent.pop(username, None)
        self._recent_changes[sdir] = recent

        self._baselines[sdir] = new_base
        self._session_sig[sdir] = sig
        self._initialized.add(sdir)
        events.sort(key=lambda d: d.get("time") or 0)
        if first:
            return []
        return events


# ---------------- Qt 服务 ----------------

class WeChatMessageService(QtCore.QObject):
    message = QtCore.Signal(dict)

    def __init__(self, enabled: bool = True, store: WeChatStore | None = None, parent=None):
        super().__init__(parent)
        self.enabled = bool(enabled)
        self.store = store or WeChatStore()
        self._running = False
        self._busy = False
        self._pending_flash = False
        self._timer = QtCore.QTimer(self)
        self._timer.setInterval(POLL_MS)
        self._timer.timeout.connect(lambda: self.request_poll(False))

    def start(self):
        if not self.enabled:
            return
        self._running = True
        self._timer.start()
        self.request_poll(False)

    def stop(self):
        self._running = False
        self._pending_flash = False
        self._timer.stop()

    def request_poll(self, flash: bool = False):
        if not self.enabled or not self._running:
            return
        if flash:
            self._pending_flash = True
        if self._busy:
            return
        self._busy = True
        force = self._pending_flash
        self._pending_flash = False
        run_bg(self.store.poll, force, on_done=self._on_polled,
               on_error=lambda _e: setattr(self, "_busy", False))

    def _on_polled(self, events):
        self._busy = False
        for d in events or []:
            try:
                self.message.emit(d)
            except Exception:  # noqa: BLE001
                continue
        if self._pending_flash:
            self.request_poll(True)