# 精简 Python 采集 Sidecar 打包目录

打包桌面安装包前，运行以下命令生成**独立可搬家**的精简采集环境至此目录（默认即为 `--portable` 完整离线模式，包含独立 Python 3.12、`python312.dll`、VC++ 运行库及精简采集依赖）：

```bash
uv run python scripts/build_collector_sidecar.py --out src-tauri/resources/collector-sidecar --portable
```

目录结构应包含：
- `app/core/collector/worker.py`
- `python/python.exe`、`python/python312.dll`、`python/python3.dll`、`python/vcruntime140.dll`、`python/msvcp140.dll`（Windows）
- `python/bin/python3`（Linux/macOS）
- `requirements.txt`

> 切勿在分发安装包中使用 `--venv` 模式：虚拟环境依赖构建机上的绝对路径与宿主 `python312.dll`，复制到其他电脑会报错缺失 `python312.dll`。

`douyin-core` 的 `collector.rs` 会优先探测此目录下的独立 `python/` 运行时。
