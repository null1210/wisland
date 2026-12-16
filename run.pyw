# -*- coding: utf-8 -*-
"""双击运行（无控制台）：用 .venv\\Scripts\\pythonw.exe run.pyw"""
import os
import sys
import traceback

ROOT = os.path.dirname(os.path.abspath(__file__))


def _relaunch_windowless():
    """uv 创建的 .venv 里 Scripts\\pythonw.exe 其实是控制台程序，直接用它启动（例如旧的开机自启项、
    电脑管家恢复的启动项）会弹出终端窗口，关掉窗口灵动岛也会退出。
    检测到自己挂在控制台上时，改用基础解释器的 pythonw.exe 重新启动自己并立即退出。"""
    if os.environ.get("WISLAND_CONSOLE") or os.environ.get("WISLAND_RELAUNCHED"):
        return
    try:
        import ctypes
        if not ctypes.windll.kernel32.GetConsoleWindow():
            return
        import subprocess
        base = os.path.dirname(getattr(sys, "_base_executable", "") or sys.executable)
        pyw = os.path.join(base, "pythonw.exe")
        if not os.path.isfile(pyw):
            return
        env = dict(os.environ, WISLAND_RELAUNCHED="1")
        venv_py = os.path.join(sys.prefix, "Scripts", "python.exe")
        if sys.prefix != sys.base_prefix and os.path.isfile(venv_py):
            env["__PYVENV_LAUNCHER__"] = venv_py
        subprocess.Popen([pyw, os.path.abspath(__file__)] + sys.argv[1:], cwd=ROOT, env=env,
                         creationflags=0x00000008 | 0x00000200,   # DETACHED_PROCESS | NEW_PROCESS_GROUP
                         close_fds=True)
    except Exception:
        return
    os._exit(0)


_relaunch_windowless()
sys.path.insert(0, ROOT)
os.chdir(ROOT)

class _Tee:
    """日志始终写入 data/wisland.log；有控制台时同时输出到控制台。"""
    def __init__(self, *streams):
        self.streams = [x for x in streams if x is not None]

    def write(self, s):
        for x in self.streams:
            try:
                x.write(s)
            except Exception:
                pass

    def flush(self):
        for x in self.streams:
            try:
                x.flush()
            except Exception:
                pass


os.makedirs(os.path.join(ROOT, "data"), exist_ok=True)

# 崩溃取证：pythonw 没有控制台，native 崩溃默认什么都不留，闪退之后无从查起。
# crash.log 只记启动/退出/未捕获异常/段错误栈，正常运行时几乎不写。
import atexit
import datetime
import faulthandler
import threading

_crash = open(os.path.join(ROOT, "data", "crash.log"), "a", encoding="utf-8", buffering=1)
# 漏洞（gh-140815）：Qt / COM 内部会抛一些可恢复的 Windows 异常（0x8001010d 等），
# faulthandler 抓到后会转储所有线程栈；若这时别的线程正在 GC 或销毁 code/frame 对象，
# 会在 PyCode_Addr2Line 里访问已释放对象，把进程直接带走（WER 崩溃偏移 0xc20c 即此函数）。
# 该问题在 3.14.1 修复；在 3.14.0 上即使外部通过 PYTHONFAULTHANDLER / 开发模式打开了，
# 这里也强制关闭，只保留 Python 级异常日志。
if sys.version_info[:3] == (3, 14, 0) and os.environ.get("WISLAND_FAULTHANDLER") != "1":
    faulthandler.disable()
else:
    faulthandler.enable(file=_crash, all_threads=True)


def _note(tag, text=""):
    try:
        _crash.write("[%s] %s %s\n" % (datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S"), tag, text))
        _crash.flush()
        os.fsync(_crash.fileno())
    except Exception:
        pass


def _uncaught(tp, val, tb):
    _note("UNCAUGHT")
    traceback.print_exception(tp, val, tb, file=_crash)
    _crash.flush()
    traceback.print_exception(tp, val, tb)          # 同时留在 wisland.log 里


def _thread_uncaught(args):
    _note("THREAD-UNCAUGHT", str(getattr(args.thread, "name", "?")))
    traceback.print_exception(args.exc_type, args.exc_value, args.exc_traceback, file=_crash)
    _crash.flush()


sys.excepthook = _uncaught
threading.excepthook = _thread_uncaught
atexit.register(lambda: _note("EXIT", "normal"))
_note("START", "pid=%d" % os.getpid())

_log = open(os.path.join(ROOT, "data", "wisland.log"), "a", encoding="utf-8", buffering=1)
sys.stdout = _Tee(sys.stdout, _log)
sys.stderr = _Tee(sys.stderr, _log)

try:
    from wisland.app import main
    sys.exit(main())
except SystemExit:
    raise
except ImportError as e:
    traceback.print_exc()
    import ctypes
    recovery = ("请重新运行 Wisland 安装程序以修复运行环境。" if os.path.isfile(os.path.join(ROOT, "runtime", "pythonw.exe"))
                else "请双击项目文件夹里的 setup.bat 安装依赖，再双击 wisland.vbs 启动。")
    ctypes.windll.user32.MessageBoxW(None, f"缺少依赖：{e}\n\n当前 Python：{sys.executable}\n\n{recovery}",
                                    "wisland 启动失败", 0x10)
    sys.exit(1)
except Exception:
    traceback.print_exc()
    raise
