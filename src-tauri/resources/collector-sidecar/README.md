# 精简 Python 采集 Sidecar 打包目录

打包桌面安装包前，运行以下命令生成精简采集环境至此目录：

```bash
uv run python scripts/build_collector_sidecar.py --out src-tauri/resources/collector-sidecar
```

目录结构应包含：
- `app/core/collector/worker.py`
- `.venv/Scripts/python.exe`（Windows）或 `.venv/bin/python`（Linux/macOS）
- `requirements.txt`

`douyin-core` 的 `collector.rs` 会优先探测此目录作为采集子进程运行时。
