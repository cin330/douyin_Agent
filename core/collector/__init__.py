"""采集层：登录抖音、拉取私信、输出 ChatLab JSONL。

抖音相关的核心逻辑来自 douyin-chat-export（MIT），以最小改动的方式放在 upstream/ 下，
见 upstream/UPSTREAM.md。本包只做适配：浏览器通道、数据目录、进度输出、中文错误提示。
"""
