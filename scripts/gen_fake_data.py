"""生成可复用、完全离线的纯虚构 ChatLab v0.0.2 测试样本与旧版数据目录。

用途：
  1. 为 Python ↔ Rust 黄金对拍测试（Parity Test）提供固定输入；
  2. 生成旧版 Python 建好的 WAL 模式 app.db、config.yaml、my_profile.md、chat_history.json，
     用于验证新版 Rust 只读校验、旧库原地升级与聊天历史迁移；
  3. 生成带相关标注的离线检索评测题集（支持 Hit@K / Recall@8 / MRR）；
  4. 通过 --scale 生成大规模虚构样本（如 10,000 条消息）用于性能基准测试。

所有昵称、账号、视频 ID、链接、号码均为虚构测试占位值，不包含任何真实用户数据。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import sqlite3
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

# 固定基准时间（2024-05-10 20:00:00 +08:00 = 1715342400）
BASE_TS_2024 = 1715342400
BASE_TS_2025 = 1742035200  # 2025-03-15 18:40:00 +08:00


class DeterministicEmbedder:
    """零网络、确定性 512 维哈希向量器，完全兼容 core.embedder.Embedder 协议。"""

    model_id = "fake-deterministic-512"
    remote = False
    dim = 512

    def _encode_one(self, text: str, *, is_query: bool = False) -> list[float]:
        import math

        vec = [0.0] * self.dim
        src = (text or "").strip()
        prefix = "query:" if is_query else "doc:"
        grams = [src[i : i + 2] for i in range(max(1, len(src) - 1))] if src else [prefix]
        for g in grams:
            digest = hashlib.sha256(g.encode("utf-8")).digest()
            idx = int.from_bytes(digest[:2], "little") % self.dim
            sign = 1.0 if (digest[2] & 1) == 0 else -1.0
            vec[idx] += sign
        norm = math.sqrt(sum(v * v for v in vec)) or 1.0
        return [v / norm for v in vec]

    def embed_documents(self, texts: list[str], on_progress=None):
        import numpy as np

        rows = [self._encode_one(t, is_query=False) for t in texts]
        if on_progress:
            on_progress(len(texts), len(texts))
        return np.asarray(rows, dtype=np.float32) if rows else np.zeros((0, self.dim), dtype=np.float32)

    def embed_query(self, text: str):
        import numpy as np

        return np.asarray(self._encode_one(text, is_query=True), dtype=np.float32)


def _private_xiaolin_lines() -> list[str]:
    """私聊 JSONL 样本：覆盖文本、表情、语音、图片、回复、分享视频、毫秒时间戳、坏行、系统/撤回、重复 ID。"""
    t0 = BASE_TS_2024
    records: list[dict | str] = [
        {
            "_type": "header",
            "chatlab": {"version": "0.0.2"},
            "meta": {
                "platform": "douyin",
                "type": "private",
                "convId": "fake_conv_xiaolin",
                "name": "与小林的对话",
                "ownerId": "fake_me_001",
            },
        },
        {"_type": "member", "platformId": "fake_me_001", "accountName": "测试本人"},
        {"_type": "member", "platformId": "fake_xiaolin", "accountName": "小林"},
        # 2024 爬山约伴（正常文字 + 回复 + 表情）
        {
            "_type": "message",
            "platformMessageId": "xl_001",
            "sender": "fake_xiaolin",
            "accountName": "小林",
            "timestamp": t0,
            "type": 0,
            "content": "这周末去不去香山看日出？听说红叶刚冒头。",
        },
        {
            "_type": "message",
            "platformMessageId": "xl_002",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t0 + 180,
            "type": 0,
            "content": "去呀！周六早上六点在地铁口碰头，我带保温杯和三明治。",
            "replyTo": {
                "replyToAuthor": "小林",
                "replyToContent": "这周末去不去香山看日出？听说红叶刚冒头。",
            },
        },
        {
            "_type": "message",
            "platformMessageId": "xl_003",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": (t0 + 210) * 1000,  # 毫秒时间戳，验证统一转秒
            "type": 5,
            "content": "[赞][微笑]",
        },
        # 语音带转写 + 图片
        {
            "_type": "message",
            "platformMessageId": "xl_004",
            "sender": "fake_xiaolin",
            "accountName": "小林",
            "timestamp": t0 + 300,
            "type": 2,
            "content": "[语音 8秒] 我顺便把微单相机和三脚架带上，拍延时一定好看。",
        },
        {
            "_type": "message",
            "platformMessageId": "xl_005",
            "sender": "fake_xiaolin",
            "accountName": "小林",
            "timestamp": t0 + 360,
            "type": 1,
            "content": "[图片]",
        },
        # 分享视频（带结构化 douyinShare）
        {
            "_type": "message",
            "platformMessageId": "xl_006",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t0 + 900,
            "type": 24,
            "content": "[分享视频] 三分钟学会手冲耶加雪菲 #咖啡 #手冲 | @咖啡实验员 | https://www.douyin.com/video/9000000000000000001",
            "douyinShare": {
                "type": "video",
                "itemId": "9000000000000000001",
                "title": "三分钟学会手冲耶加雪菲 #咖啡 #手冲",
                "author": "咖啡实验员",
            },
        },
        # 系统消息与撤回（应被清洗丢弃）
        {
            "_type": "message",
            "platformMessageId": "xl_sys_1",
            "sender": "fake_xiaolin",
            "timestamp": t0 + 950,
            "type": 80,
            "content": "[系统消息]",
        },
        {
            "_type": "message",
            "platformMessageId": "xl_recall_1",
            "sender": "fake_xiaolin",
            "timestamp": t0 + 960,
            "type": 81,
            "content": "小林撤回了一条消息",
        },
        # 缺时间戳（应计入 no_timestamp）
        {
            "_type": "message",
            "platformMessageId": "xl_nots",
            "sender": "fake_xiaolin",
            "type": 0,
            "content": "这条没有时间戳会被跳过",
        },
        # 坏 JSON 行（应计入 bad_lines）
        "{broken json line for parity test",
        # 重复 ID（同内容，应去重）
        {
            "_type": "message",
            "platformMessageId": "xl_001",
            "sender": "fake_xiaolin",
            "accountName": "小林",
            "timestamp": t0,
            "type": 0,
            "content": "这周末去不去香山看日出？听说红叶刚冒头。",
        },
        # 隔天复习考试话题（触发新对话块）
        {
            "_type": "message",
            "platformMessageId": "xl_007",
            "sender": "fake_xiaolin",
            "accountName": "小林",
            "timestamp": t0 + 86400 * 5,
            "type": 0,
            "content": "最近准备软考架构师考试复习，案例分析题总觉得时间不够用。",
        },
        {
            "_type": "message",
            "platformMessageId": "xl_008",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t0 + 86400 * 5 + 420,
            "type": 0,
            "content": "先把近五年真题刷两遍，论文模板提前背熟，考试前一周每天掐表练一套。",
        },
        # 2025 年新增猫咪视频分享与读书讨论
        {
            "_type": "message",
            "platformMessageId": "xl_009",
            "sender": "fake_xiaolin",
            "accountName": "小林",
            "timestamp": BASE_TS_2025,
            "type": 24,
            "content": "[分享视频] 橘猫偷吃小鱼干被当场抓包 #萌宠 #猫咪 | @橘猫日记 | https://www.douyin.com/video/9000000000000000002",
            "douyinShare": {
                "type": "video",
                "itemId": "9000000000000000002",
                "title": "橘猫偷吃小鱼干被当场抓包 #萌宠 #猫咪",
                "author": "橘猫日记",
            },
        },
        {
            "_type": "message",
            "platformMessageId": "xl_010",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": BASE_TS_2025 + 120,
            "type": 0,
            "content": "哈哈哈哈这只橘猫表情太有戏了！对了你上周推荐的《设计心理学》我快看完了。",
        },
    ]
    return [r if isinstance(r, str) else json.dumps(r, ensure_ascii=False) for r in records]


def _private_achen_doc() -> dict:
    """整体 JSON 格式私聊样本：覆盖跨年、深夜聊天、脱敏占位符测试（全为虚构号码/地址）。"""
    t0 = BASE_TS_2024 + 86400 * 20  # 2024-05-30
    late_night = t0 + 3600 * 5  # 凌晨 01:00 左右
    t2025 = BASE_TS_2025 + 86400 * 10
    return {
        "chatlab": {"version": "0.0.2"},
        "meta": {
            "platform": "douyin",
            "type": "private",
            "convId": "fake_conv_achen",
            "name": "阿陈",
            "ownerId": "fake_me_001",
        },
        "members": [
            {"platformId": "fake_me_001", "accountName": "测试本人"},
            {"platformId": "fake_achen", "accountName": "阿陈"},
        ],
        "messages": [
            {
                "platformMessageId": "ac_001",
                "sender": "fake_achen",
                "accountName": "阿陈",
                "timestamp": t0,
                "type": 0,
                "content": "下个月去云南大理环洱海骑行吗？我已经把民宿攻略整理好了。",
            },
            {
                "platformMessageId": "ac_002",
                "sender": "fake_me_001",
                "accountName": "测试本人",
                "timestamp": t0 + 240,
                "type": 0,
                "content": "必须去！攻略发我邮箱 demo.user@example.com，顺便留个备用电话 13800138000 和微信号 vx: demo_wechat_99。",
            },
            {
                "platformMessageId": "ac_003",
                "sender": "fake_achen",
                "accountName": "阿陈",
                "timestamp": t0 + 480,
                "type": 0,
                "content": "文档放在 https://example.invalid/dali-trip 了，咱们再核对下高铁班次。",
            },
            # 深夜聊天样本（覆盖热力图凌晨时段）
            {
                "platformMessageId": "ac_004",
                "sender": "fake_me_001",
                "accountName": "测试本人",
                "timestamp": late_night,
                "type": 0,
                "content": "凌晨一点还在调 Rust 代码，终于把向量检索延迟压到 1 毫秒以内了！",
            },
            {
                "platformMessageId": "ac_005",
                "sender": "fake_achen",
                "accountName": "阿陈",
                "timestamp": late_night + 90,
                "type": 0,
                "content": "太卷了兄弟，早点睡，明天早上还要去打羽毛球呢。",
            },
            # 2025 年美食与健身话题
            {
                "platformMessageId": "ac_006",
                "sender": "fake_achen",
                "accountName": "阿陈",
                "timestamp": t2025,
                "type": 0,
                "content": "城西新开了家潮汕牛肉火锅，吊龙和匙柄特别新鲜，周五晚上约一波？",
            },
            {
                "platformMessageId": "ac_007",
                "sender": "fake_me_001",
                "accountName": "测试本人",
                "timestamp": t2025 + 600,
                "type": 0,
                "content": "周五下班直接过去！刚好这周跑完三次五公里可以放纵吃一顿火锅。",
            },
            {
                "platformMessageId": "ac_008",
                "sender": "fake_me_001",
                "accountName": "测试本人",
                "timestamp": t2025 + 900,
                "type": 24,
                "content": "[分享视频] 潮汕牛肉火锅蘸料黄金比例 #美食 #火锅 | @阿强爱做菜 | https://www.douyin.com/video/9000000000000000003",
                "douyinShare": {
                    "type": "video",
                    "itemId": "9000000000000000003",
                    "title": "潮汕牛肉火锅蘸料黄金比例 #美食 #火锅",
                    "author": "阿强爱做菜",
                },
            },
        ],
    }


def _group_comma_lines() -> list[str]:
    """群聊样本：群名含英文逗号，测试采集筛选与 include_groups 过滤。"""
    t0 = BASE_TS_2025 + 86400 * 25
    records = [
        {
            "_type": "header",
            "chatlab": {"version": "0.0.2"},
            "meta": {
                "platform": "douyin",
                "type": "group",
                "groupId": "fake_group_001",
                "name": "周末爬山,摄影小队",
                "ownerId": "fake_me_001",
            },
        },
        {"_type": "member", "platformId": "fake_me_001", "accountName": "测试本人"},
        {"_type": "member", "platformId": "fake_xiaolin", "accountName": "小林"},
        {"_type": "member", "platformId": "fake_achen", "accountName": "阿陈"},
        {
            "_type": "message",
            "platformMessageId": "gp_001",
            "sender": "fake_xiaolin",
            "accountName": "小林",
            "timestamp": t0,
            "type": 0,
            "content": "大家周日去百望山拍日落吗？群里接龙报个名。",
        },
        {
            "_type": "message",
            "platformMessageId": "gp_002",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t0 + 300,
            "type": 0,
            "content": "我报名！带 35mm 定焦镜头。",
        },
        {
            "_type": "message",
            "platformMessageId": "gp_003",
            "sender": "fake_achen",
            "accountName": "阿陈",
            "timestamp": t0 + 600,
            "type": 0,
            "content": "+1，下山顺路去吃烤肉。",
        },
    ]
    return [json.dumps(r, ensure_ascii=False) for r in records]


def _benchmark_lines(count: int) -> list[str]:
    """生成指定条数的规模化虚构消息，用于 1 万条导入/统计与 3.9k 切块性能基准。"""
    topics = [
        "周末一起去公园慢跑顺便喝杯手冲咖啡",
        "最近在整理读书笔记和学习计划感觉效率高了不少",
        "刚看到一个做家常红烧肉和清蒸鲈鱼的美食教程",
        "下个月放假准备去海边吹风看日出顺便拍点风景照",
        "今天加班调完接口性能优化后响应快了很多",
        "晚上去打了一场羽毛球出了一身汗特别解压",
    ]
    records: list[dict] = [
        {
            "_type": "header",
            "chatlab": {"version": "0.0.2"},
            "meta": {
                "platform": "douyin",
                "type": "private",
                "convId": "fake_conv_bench",
                "name": "与压测好友的对话",
                "ownerId": "fake_me_001",
            },
        },
        {"_type": "member", "platformId": "fake_me_001", "accountName": "测试本人"},
        {"_type": "member", "platformId": "fake_bench", "accountName": "压测好友"},
    ]
    ts = BASE_TS_2024
    for i in range(count):
        # 每 3 条拉大一次间隔（45 分钟），让切块数大约接近 count / 2.5，贴近 3.9k 块基准
        ts += 2700 if (i > 0 and i % 3 == 0) else 60
        is_me = i % 2 == 0
        records.append(
            {
                "_type": "message",
                "platformMessageId": f"bench_{i:06d}",
                "sender": "fake_me_001" if is_me else "fake_bench",
                "accountName": "测试本人" if is_me else "压测好友",
                "timestamp": ts,
                "type": 0,
                "content": f"{topics[i % len(topics)]}（第{i + 1}条测试记录）",
            }
        )
    return [json.dumps(r, ensure_ascii=False) for r in records]


def eval_questions() -> list[dict]:
    """与上述纯虚构样本一一对应的离线检索评测题集（含 relevant 标注，可算 Hit@K / Recall@8 / MRR）。"""
    return [
        {
            "id": "q01",
            "q": "我们约过去哪里看日出爬山",
            "contact": "小林",
            "expect": ["香山"],
            "relevant": [["香山", "日出"]],
        },
        {
            "id": "q02",
            "q": "小林带什么器材去拍延时",
            "contact": "小林",
            "expect": ["微单相机"],
            "relevant": [["微单相机", "三脚架"]],
        },
        {
            "id": "q03",
            "q": "我分享过什么手冲咖啡视频",
            "expect": ["耶加雪菲"],
            "relevant": [["耶加雪菲", "咖啡"]],
        },
        {
            "id": "q04",
            "q": "考试复习聊了什么备考方法",
            "expect": ["真题"],
            "relevant": [["架构师", "真题"]],
        },
        {
            "id": "q05",
            "q": "谁分享过橘猫的视频",
            "expect": ["橘猫"],
            "relevant": [["橘猫", "小鱼干"]],
        },
        {
            "id": "q06",
            "q": "小林上周推荐了哪本书",
            "contact": "小林",
            "expect": ["设计心理学"],
            "relevant": [["设计心理学"]],
        },
        {
            "id": "q07",
            "q": "和阿陈计划去哪里环湖骑行",
            "contact": "阿陈",
            "expect": ["洱海"],
            "relevant": [["大理", "洱海"]],
        },
        {
            "id": "q08",
            "q": "凌晨一点我在调什么代码",
            "expect": ["Rust"],
            "relevant": [["Rust", "向量检索"]],
        },
        {
            "id": "q09",
            "q": "周五晚上约了吃什么火锅",
            "contact": "阿陈",
            "expect": ["潮汕牛肉火锅"],
            "relevant": [["潮汕牛肉火锅", "吊龙"], ["火锅蘸料"]],
        },
        {
            "id": "q10",
            "q": "我们运动打羽毛球或跑步聊过什么",
            "expect": ["羽毛球"],
            "relevant": [["羽毛球"], ["五公里"]],
        },
    ]


def _private_xiaoxia_lines() -> list[str]:
    """扩展评测用私聊样本（小夏）：覆盖演出、烘焙、宠物、旅行、数码、阅读等多样化记忆。"""
    t0 = BASE_TS_2024 + 86400 * 35
    t1 = BASE_TS_2024 + 86400 * 90
    t2 = BASE_TS_2025 + 86400 * 18
    t3 = BASE_TS_2025 + 86400 * 48
    records = [
        {
            "_type": "header",
            "chatlab": {"version": "0.0.2"},
            "meta": {
                "platform": "douyin",
                "type": "private",
                "convId": "fake_conv_xiaoxia",
                "name": "与小夏的对话",
                "ownerId": "fake_me_001",
            },
        },
        {"_type": "member", "platformId": "fake_me_001", "accountName": "测试本人"},
        {"_type": "member", "platformId": "fake_xiaoxia", "accountName": "小夏"},
        {
            "_type": "message",
            "platformMessageId": "xx_001",
            "sender": "fake_xiaoxia",
            "accountName": "小夏",
            "timestamp": t0,
            "type": 0,
            "content": "抢到下周五民谣音乐节草坪区的早鸟票啦，就在朝阳公园东门那边。",
        },
        {
            "_type": "message",
            "platformMessageId": "xx_002",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t0 + 200,
            "type": 0,
            "content": "太牛了！我带野餐垫和冰美式，晚上散场还能去吃烧烤。",
        },
        {
            "_type": "message",
            "platformMessageId": "xx_003",
            "sender": "fake_xiaoxia",
            "accountName": "小夏",
            "timestamp": t1,
            "type": 0,
            "content": "周末试烤了巴斯克芝士蛋糕，220度烤22分钟表面焦糖色刚好，下次切一块给你尝。",
        },
        {
            "_type": "message",
            "platformMessageId": "xx_004",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t1 + 150,
            "type": 0,
            "content": "流口水了！我刚好买了一包桂花乌龙茶，配芝士蛋糕绝了。",
        },
        {
            "_type": "message",
            "platformMessageId": "xx_005",
            "sender": "fake_xiaoxia",
            "accountName": "小夏",
            "timestamp": t2,
            "type": 0,
            "content": "新入手了一台富士微单配定焦镜头，打算清明去杭州西湖边拍樱花。",
        },
        {
            "_type": "message",
            "platformMessageId": "xx_006",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t2 + 300,
            "type": 0,
            "content": "记得带上偏振镜和备用电池，清晨苏堤人最少光线也柔和。",
        },
        {
            "_type": "message",
            "platformMessageId": "xx_007",
            "sender": "fake_xiaoxia",
            "accountName": "小夏",
            "timestamp": t3,
            "type": 24,
            "content": "[分享视频] 十分钟拉花入门教程 #拿铁 #咖啡 | @牛奶泡沫君 | https://www.douyin.com/video/9000000000000000004",
            "douyinShare": {
                "type": "video",
                "itemId": "9000000000000000004",
                "title": "十分钟拉花入门教程 #拿铁 #咖啡",
                "author": "牛奶泡沫君",
            },
        },
        {
            "_type": "message",
            "platformMessageId": "xx_008",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t3 + 180,
            "type": 0,
            "content": "等我把磨豆机升级完就开始练郁金香拉花，现在奶泡打得还太粗。",
        },
    ]
    return [json.dumps(r, ensure_ascii=False) for r in records]


def _private_laozhou_lines() -> list[str]:
    """扩展评测用私聊样本（老周）：覆盖技术排障、露营装备、健康体检、桌游与礼物建议。"""
    t0 = BASE_TS_2024 + 86400 * 50
    t1 = BASE_TS_2024 + 86400 * 120
    t2 = BASE_TS_2025 + 86400 * 30
    t3 = BASE_TS_2025 + 86400 * 62
    records = [
        {
            "_type": "header",
            "chatlab": {"version": "0.0.2"},
            "meta": {
                "platform": "douyin",
                "type": "private",
                "convId": "fake_conv_laozhou",
                "name": "老周",
                "ownerId": "fake_me_001",
            },
        },
        {"_type": "member", "platformId": "fake_me_001", "accountName": "测试本人"},
        {"_type": "member", "platformId": "fake_laozhou", "accountName": "老周"},
        {
            "_type": "message",
            "platformMessageId": "lz_001",
            "sender": "fake_laozhou",
            "accountName": "老周",
            "timestamp": t0,
            "type": 0,
            "content": "线上 SQLite 数据库偶发 database is locked，后来开 WAL 模式并加了 30 秒 busy_timeout 就稳了。",
        },
        {
            "_type": "message",
            "platformMessageId": "lz_002",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t0 + 240,
            "type": 0,
            "content": "对，而且备份 WAL 库一定要用 SQLite 官方 backup 接口，直接复制文件容易漏掉 wal 日志。",
        },
        {
            "_type": "message",
            "platformMessageId": "lz_003",
            "sender": "fake_laozhou",
            "accountName": "老周",
            "timestamp": t1,
            "type": 0,
            "content": "国庆去草原天路露营，天幕和蛋卷桌我都塞后备箱了，你记得带睡袋和营地灯。",
        },
        {
            "_type": "message",
            "platformMessageId": "lz_004",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t1 + 180,
            "type": 0,
            "content": "收到！我还准备了卡式炉和小锅，晚上煮部队锅肯定暖和。",
        },
        {
            "_type": "message",
            "platformMessageId": "lz_005",
            "sender": "fake_laozhou",
            "accountName": "老周",
            "timestamp": t2,
            "type": 0,
            "content": "周六下午来我家玩卡坦岛和璀璨宝石桌游吧，顺便给你看我刚拼完的乐高保时捷模型。",
        },
        {
            "_type": "message",
            "platformMessageId": "lz_006",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t2 + 120,
            "type": 0,
            "content": "好呀，我顺路买两盒芒果千层和气泡水带过去。",
        },
        {
            "_type": "message",
            "platformMessageId": "lz_007",
            "sender": "fake_me_001",
            "accountName": "测试本人",
            "timestamp": t3,
            "type": 0,
            "content": "刚拿到年度体检报告，医生提醒久坐容易颈椎劳损，建议买个升降桌加人体工学椅。",
        },
        {
            "_type": "message",
            "platformMessageId": "lz_008",
            "sender": "fake_laozhou",
            "accountName": "老周",
            "timestamp": t3 + 300,
            "type": 0,
            "content": "确实！每天定时站立办公一小时再做十分钟拉伸，肩膀酸痛会缓解很多。",
        },
    ]
    return [json.dumps(r, ensure_ascii=False) for r in records]


def eval_questions_full() -> list[dict]:
    """25 题完整检索质量评测集（包含 10 题冒烟集 + 15 题语义改写、跨联系人、技术与生活扩展题）。"""
    return eval_questions() + [
        {
            "id": "q11",
            "q": "民谣音乐节在哪个公园举办，我要带什么过去",
            "contact": "小夏",
            "expect": ["朝阳公园"],
            "relevant": [["朝阳公园", "野餐垫"]],
        },
        {
            "id": "q12",
            "q": "巴斯克芝士蛋糕烤几度烤多久，我打算配什么茶",
            "contact": "小夏",
            "expect": ["220度"],
            "relevant": [["巴斯克芝士蛋糕", "220度", "桂花乌龙茶"]],
        },
        {
            "id": "q13",
            "q": "清明节去西湖拍樱花要带哪些摄影配件",
            "contact": "小夏",
            "expect": ["偏振镜"],
            "relevant": [["西湖", "樱花", "偏振镜"]],
        },
        {
            "id": "q14",
            "q": "谁发过拿铁拉花教程视频",
            "expect": ["拉花"],
            "relevant": [["拉花", "拿铁"]],
        },
        {
            "id": "q15",
            "q": "我们之前聊过关于咖啡的有哪些内容",
            "expect": ["咖啡"],
            "relevant": [["耶加雪菲", "咖啡"], ["拉花", "咖啡"]],
        },
        {
            "id": "q16",
            "q": "SQLite 报错锁库是怎么解决的，备份要注意什么",
            "contact": "老周",
            "expect": ["WAL"],
            "relevant": [["WAL", "busy_timeout", "backup"]],
        },
        {
            "id": "q17",
            "q": "国庆去草原天路露营谁带天幕谁带卡式炉",
            "contact": "老周",
            "expect": ["草原天路"],
            "relevant": [["草原天路", "天幕", "卡式炉"]],
        },
        {
            "id": "q18",
            "q": "周六去老周家玩什么桌游，我还带什么甜品",
            "contact": "老周",
            "expect": ["卡坦岛"],
            "relevant": [["卡坦岛", "璀璨宝石", "芒果千层"]],
        },
        {
            "id": "q19",
            "q": "体检报告出来后医生对颈椎和办公设备提了什么建议",
            "expect": ["升降桌"],
            "relevant": [["体检报告", "颈椎", "升降桌"]],
        },
        {
            "id": "q20",
            "q": "哪两次聊天提到了拍照或者相机镜头",
            "expect": ["相机"],
            "relevant": [["微单相机", "三脚架"], ["富士微单", "偏振镜"]],
        },
        {
            "id": "q21",
            "q": "我想找关于露营或户外看日出骑行的计划",
            "expect": ["香山"],
            "relevant": [["香山", "日出"], ["大理", "洱海"], ["草原天路", "露营"]],
        },
        {
            "id": "q22",
            "q": "有没有聊过编程开发、Rust 或者数据库技术话题",
            "expect": ["Rust"],
            "relevant": [["Rust", "向量检索"], ["SQLite", "WAL"]],
        },
        {
            "id": "q23",
            "q": "和阿陈一起分享过的美食视频是什么",
            "contact": "阿陈",
            "expect": ["蘸料"],
            "relevant": [["潮汕牛肉火锅蘸料"]],
        },
        {
            "id": "q24",
            "q": "老周拼完的乐高是什么车型",
            "contact": "老周",
            "expect": ["保时捷"],
            "relevant": [["乐高保时捷"]],
        },
        {
            "id": "q25",
            "q": "谁给过我备考软考架构师的复习建议",
            "contact": "小林",
            "expect": ["软考"],
            "relevant": [["软考架构师", "论文模板"]],
        },
    ]


def write_extended_fixtures(raw_dir: Path) -> list[Path]:
    """写入扩展评测会话（小夏、老周），与基础样本组合支撑 25 题完整检索质量评测。"""
    raw_dir.mkdir(parents=True, exist_ok=True)
    p1 = raw_dir / "private_xiaoxia.jsonl"
    p1.write_text("\n".join(_private_xiaoxia_lines()) + "\n", encoding="utf-8")
    p2 = raw_dir / "private_laozhou.jsonl"
    p2.write_text("\n".join(_private_laozhou_lines()) + "\n", encoding="utf-8")
    return [p1, p2]


def write_raw_fixtures(raw_dir: Path, *, scale: int = 0) -> list[Path]:
    raw_dir.mkdir(parents=True, exist_ok=True)
    written: list[Path] = []

    p1 = raw_dir / "private_xiaolin.jsonl"
    p1.write_text("\n".join(_private_xiaolin_lines()) + "\n", encoding="utf-8")
    written.append(p1)

    p2 = raw_dir / "private_achen.json"
    p2.write_text(json.dumps(_private_achen_doc(), ensure_ascii=False, indent=2), encoding="utf-8")
    written.append(p2)

    p3 = raw_dir / "group_weekend_comma.jsonl"
    p3.write_text("\n".join(_group_comma_lines()) + "\n", encoding="utf-8")
    written.append(p3)

    if scale > 0:
        p4 = raw_dir / f"bench_{scale}.jsonl"
        p4.write_text("\n".join(_benchmark_lines(scale)) + "\n", encoding="utf-8")
        written.append(p4)

    return written


def build_legacy_data_dir(
    data_dir: Path,
    *,
    scale: int = 0,
    offline_embedder: bool = True,
) -> dict:
    """用旧版 Python 引擎在独立目录构建完整 data/（含 WAL app.db、config.yaml、画像、对话历史、评测集）。"""
    import yaml

    from core import build as build_mod
    from core import chatlog, db, loader
    from core.config import Paths, load_config, save_config
    from core.embedder import get_embedder
    from core.masking import Masker

    paths = Paths(data_dir).ensure()
    raw_files = write_raw_fixtures(paths.raw_jsonl, scale=scale)

    # 写 config.yaml（附带一个未识别字段，验证 Rust 保存配置时是否保留）
    cfg = load_config(paths)
    cfg.llm.base_url = "https://example.invalid/v1"
    cfg.llm.model = "mock-chat-model"
    cfg.llm.api_key = "sk-fake-test-key-0000"
    cfg.privacy.masking = True
    cfg.privacy.include_groups = False
    save_config(cfg, paths)
    raw_cfg = yaml.safe_load(paths.config.read_text(encoding="utf-8")) or {}
    raw_cfg["custom_preserved_flag"] = "keep-me-on-save"
    paths.config.write_text(yaml.safe_dump(raw_cfg, allow_unicode=True, sort_keys=False), encoding="utf-8")

    # 用 Python 导入并切块、建索引
    reports, _owner = loader.import_paths([paths.raw_jsonl], paths=paths, cfg=cfg, copy=False)
    emb = DeterministicEmbedder() if offline_embedder else get_embedder(cfg, paths)
    build_report = build_mod.build(
        paths=paths,
        cfg=cfg,
        rebuild=True,
        classify_videos=False,
        embedder=emb,
    )
    chunk_count = build_report.chunks_total

    with db.session(paths) as conn:
        # 写入一条脱敏映射用于校验兼容性
        masker = Masker(conn)
        masker.mask("联系 demo.user@example.com 或 13800138000")
        masker.save()

        first_row = conn.execute("SELECT id FROM chunks ORDER BY id LIMIT 1").fetchone()
        first_chunk_id = first_row["id"] if first_row else "fake_chunk_0"

    # 写旧版画像与对话历史
    paths.profile.write_text(
        "# 我的个人画像（测试样本）\n\n喜欢周末爬山、手冲咖啡和研究技术，常与小林、阿陈聊日常。\n",
        encoding="utf-8",
    )
    chatlog.save(
        [
            {"role": "user", "content": "我们约过去哪里爬山？"},
            {
                "role": "assistant",
                "content": "你和小林约过周末去香山看日出 [1]。",
                "sources": [{"contact": "小林", "time": "2024-05-10 20:00", "text": "这周末去不去香山看日出？"}],
                "skills": ["事实检索"],
                "ids": [first_chunk_id],
            },
        ],
        paths,
    )

    # 写离线评测题集
    eval_file = paths.eval / "questions.yaml"
    eval_file.parent.mkdir(parents=True, exist_ok=True)
    eval_file.write_text(yaml.safe_dump(eval_questions(), allow_unicode=True, sort_keys=False), encoding="utf-8")

    # 返回库摘要（验证 WAL 模式已开启）
    with sqlite3.connect(paths.db) as c:
        journal_mode = c.execute("PRAGMA journal_mode").fetchone()[0]
        msg_count = c.execute("SELECT COUNT(*) FROM messages").fetchone()[0]
        conv_count = c.execute("SELECT COUNT(*) FROM conversations").fetchone()[0]
        vec_count = c.execute("SELECT COUNT(*) FROM chunk_vectors").fetchone()[0]

    return {
        "data_dir": str(data_dir),
        "raw_files": [str(p) for p in raw_files],
        "import_reports": [
            {
                "source": r.source,
                "conv_id": r.conv_id,
                "conv_name": r.conv_name,
                "conv_type": r.conv_type,
                "added": r.added,
                "duplicates": r.duplicates,
                "dropped": r.dropped,
                "bad_lines": r.bad_lines,
                "no_timestamp": r.no_timestamp,
            }
            for r in reports
        ],
        "journal_mode": journal_mode,
        "messages": msg_count,
        "conversations": conv_count,
        "chunks": chunk_count,
        "vectors": vec_count,
        "eval_file": str(eval_file),
    }


def main() -> int:
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(errors="replace")

    parser = argparse.ArgumentParser(description="生成纯虚构 ChatLab 测试样本与旧版数据目录")
    parser.add_argument("--out", type=Path, required=True, help="输出目录（建议使用临时目录，勿指向真实 data/）")
    parser.add_argument("--raw-only", action="store_true", help="仅生成 raw_jsonl/ 原始样本，不调用 Python 建库")
    parser.add_argument("--scale", type=int, default=0, help="额外生成 N 条压测消息（如 10000）")
    parser.add_argument(
        "--real-embedder",
        action="store_true",
        help="建库时使用真实本地模型（默认使用零网络确定性哈希向量器）",
    )
    args = parser.parse_args()

    if args.raw_only:
        files = write_raw_fixtures(args.out, scale=args.scale)
        print(json.dumps({"raw_files": [str(p) for p in files]}, ensure_ascii=False, indent=2))
        return 0

    summary = build_legacy_data_dir(args.out, scale=args.scale, offline_embedder=not args.real_embedder)
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
