# 预置 Candle 向量模型目录

打包离线桌面安装包前，将 `BAAI/bge-small-zh-v1.5` 的 Candle 权重文件放入此目录：

- `bundled.json`（内容：`{"model": "BAAI/bge-small-zh-v1.5"}`）
- `candle/config.json`
- `candle/tokenizer.json`
- `candle/model.safetensors`

运行时 `douyin-core` 会优先使用安装目录中的预置模型，无需联网下载。
