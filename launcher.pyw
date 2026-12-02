"""安装版的启动入口：python\\pythonw.exe launcher.pyw（桌面图标指向这里）。逻辑在 core/launcher.py。"""
import os
import sys
from pathlib import Path

# pythonw 没有控制台，sys.stdout / stderr 是 None：有库往里写就会报错
if sys.stdout is None or sys.stderr is None:
    sys.stdout = sys.stderr = open(os.devnull, "w", encoding="utf-8")  # noqa: SIM115
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core.launcher import main  # noqa: E402

sys.exit(main())
