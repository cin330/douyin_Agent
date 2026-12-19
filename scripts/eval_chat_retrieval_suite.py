"""120 题虚构私信专项检索评测集（Phase 0.6 基线诊断工具）。

覆盖 8 大真实抖音私信难点场景（每类 15 题，共 120 题）：
  1. sarcasm                   反话 / 嘴硬 / 阴阳怪气
  2. slang_meme                网络梗 / 口语黑话 / 缩写语义改写
  3. implicit_hint             暧昧暗示 / 委婉邀约
  4. cross_year                跨年回忆（2023 / 2024 / 2025 同主题消歧）
  5. person_confusion          人物混淆（含近名干扰「小林」vs「林晓」与同话题多人消歧）
  6. temporal_shift            时间变化 / 态度转变 / 关系演变（需跨时期召回）
  7. recommendation_commitment 约定 / 种草清单 / 礼物线索
  8. unanswerable              无答案 / 捏造前提（检验低分拒答分离度）

在完全隔离的临时目录构建虚构 ChatLab JSONL + SQLite/Candle 向量库，不触碰真实 `data/`，
分别测量 Candidate Recall@20、Recall@6 / Recall@8、MRR@8、Top-1 人物引用正确率、
无答案低分分离度、P50/P95 检索延迟（ms）与进程峰值内存（MB）。
"""
from __future__ import annotations

import argparse
import json
import os
import statistics
import subprocess
import sys
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TZ_CN = timezone(timedelta(hours=8))
REF_DATE = "2025-12-20"


def _ts(year: int, month: int, day: int, hour: int = 20, minute: int = 0) -> int:
    return int(datetime(year, month, day, hour, minute, tzinfo=TZ_CN).timestamp())


def _build_corpus_and_questions() -> tuple[dict[str, list[dict]], list[dict]]:
    """生成 6 位虚构联系人的跨年（2023-2025）对话与 120 道带标准答案的专项评测题。"""
    contacts = {
        "小林": ("conv_xiaolin", "u_xiaolin"),
        "林晓": ("conv_linxiao", "u_linxiao"),
        "苏晴": ("conv_suqing", "u_suqing"),
        "阿陈": ("conv_achen", "u_achen"),
        "小夏": ("conv_xiaoxia", "u_xiaoxia"),
        "老周": ("conv_laozhou", "u_laozhou"),
    }
    convs: dict[str, list[dict]] = {}
    for name, (cid, uid) in contacts.items():
        convs[name] = [
            {
                "_type": "header",
                "chatlab": {"version": "0.0.2"},
                "meta": {
                    "platform": "douyin",
                    "type": "private",
                    "convId": cid,
                    "name": f"与{name}的对话",
                    "ownerId": "u_me",
                },
            },
            {"_type": "member", "platformId": "u_me", "accountName": "我"},
            {"_type": "member", "platformId": uid, "accountName": name},
        ]

    seq = 0

    def add_scene(contact: str, base_ts: int, turns: list[tuple[bool, str]]) -> None:
        nonlocal seq
        _, uid = contacts[contact]
        for idx, (is_me, content) in enumerate(turns):
            seq += 1
            convs[contact].append(
                {
                    "_type": "message",
                    "platformMessageId": f"syn_{seq:05d}",
                    "sender": "u_me" if is_me else uid,
                    "accountName": "我" if is_me else contact,
                    "timestamp": base_ts + idx * 90,
                    "type": 0,
                    "content": content,
                }
            )

    questions: list[dict] = []

    def add_q(
        category: str,
        q: str,
        *,
        relevant: list[list[str]],
        expected_contact: str | None = None,
        contact: str | None = None,
        unanswerable: bool = False,
    ) -> None:
        qid = f"{category[:3]}_{len(questions) + 1:03d}"
        questions.append(
            {
                "id": qid,
                "category": category,
                "q": q,
                "contact": contact,
                "expected_contact": expected_contact,
                "relevant": relevant,
                "unanswerable": unanswerable,
            }
        )

    # ── 0. 背景日常闲聊干扰项（增加真实私信库密度与噪声挑战）────────────────
    filler_topics = [
        ("小林", _ts(2023, 2, 10), [(False, "今天地铁挤成沙丁鱼罐头了"), (True, "早高峰确实离谱，明天早十分钟出门")]),
        ("小林", _ts(2023, 6, 14), [(True, "午饭不知道吃啥好"), (False, "楼下新开了黄焖鸡，凑合对付一顿")]),
        ("小林", _ts(2024, 3, 22), [(False, "下雨忘带伞了真服了"), (True, "便利店买把透明伞救急吧")]),
        ("林晓", _ts(2023, 4, 8), [(False, "周一综合征发作，完全不想开机"), (True, "先泡杯热茶缓十分钟再干活")]),
        ("林晓", _ts(2024, 9, 11), [(True, "今晚风挺凉快的"), (False, "是啊，立秋之后早晚温差大")]),
        ("苏晴", _ts(2023, 5, 19), [(False, "刚刚刷到一个超好笑的配音段子"), (True, "哈哈哈发我看看我也乐乐")]),
        ("苏晴", _ts(2024, 1, 27), [(True, "晚安早点睡"), (False, "晚安，明天见")]),
        ("阿陈", _ts(2023, 7, 3), [(False, "今天热到出门五分钟流汗两小时"), (True, "空调续命，晚上再出门")]),
        ("阿陈", _ts(2024, 11, 5), [(True, "快递终于到了"), (False, "拆箱快乐")]),
        ("小夏", _ts(2023, 8, 17), [(False, "手机内存又红了得删照片"), (True, "开个云相册或者导到硬盘里")]),
        ("小夏", _ts(2024, 4, 29), [(True, "五一火车票秒空"), (False, "候补一下说不定能捡漏")]),
        ("老周", _ts(2023, 9, 12), [(False, "周会又开了两小时"), (True, "开完会赶紧歇歇眼睛")]),
        ("老周", _ts(2024, 10, 18), [(True, "电脑风扇嗡嗡响"), (False, "清一下灰换硅脂能好很多")]),
        ("小林", _ts(2025, 2, 14), [(False, "过完年回来胖了三斤"), (True, "我也一样，晚上少吃点主食")]),
        ("苏晴", _ts(2025, 4, 2), [(False, "今天云很好看，随手拍了一张"), (True, "构图很稳，像漫画天空")]),
        ("林晓", _ts(2025, 6, 19), [(False, "外卖出餐等了五十分钟"), (True, "高峰期确实慢，先垫点饼干")]),
    ]
    for c_name, ts_val, turns in filler_topics:
        add_scene(c_name, ts_val, turns)

    # ── 1. sarcasm（反话 / 嘴硬 / 阴阳怪气，15 题）─────────────────────────
    sarcasm_items = [
        ("小林", _ts(2024, 3, 15, 21, 30),
         [(False, "我可太热爱周五晚上九点临时改需求了，甲方真是大善人"), (True, "听出你的咬牙切齿了，辛苦了兄弟")],
         "谁吐槽过周五晚上临时被改需求加班", [["改需求", "周五"]], "小林"),
        ("苏晴", _ts(2024, 5, 6, 16, 10),
         [(True, "路过甜品店顺手给你带了杯杨枝甘露"), (False, "才不稀罕你带杨枝甘露呢，哼，也就勉强喝两口吧")],
         "谁嘴硬其实挺开心我带了杨枝甘露", [["杨枝甘露"]], "苏晴"),
        ("阿陈", _ts(2024, 6, 20, 19, 45),
         [(False, "某人说好六点准时到烤肉店，结果七点半还在出门，真是时间管理大师"), (True, "错了错了，今晚我请客赔罪")],
         "谁嘲讽我吃烤肉迟到了一个半小时", [["烤肉", "时间管理"]], "阿陈"),
        ("林晓", _ts(2024, 7, 11, 14, 20),
         [(False, "这版海报字体改了八遍最后用回第一版，设计师的命也是命，太充实了"), (True, "经典的兜兜转转回原点")],
         "林晓因为海报反复修改又用回初稿抱怨过吗", [["海报", "第一版"]], "林晓"),
        ("老周", _ts(2024, 8, 9, 22, 0),
         [(False, "文档一行不写全靠口口相传，这架构优雅得让人想原地辞职"), (True, "哈哈哈哈老周血压上来了")],
         "老周讽刺过项目没有文档靠口头传吗", [["文档", "架构"]], "老周"),
        ("小夏", _ts(2024, 9, 3, 18, 30),
         [(False, "连着五天暴雨把机票全吹黄了，今年老天爷对我真是偏爱有加"), (True, "别气，改签到下周晴天再去")],
         "小夏因为下暴雨导致航班取消抱怨过吗", [["暴雨", "机票"]], "小夏"),
        ("苏晴", _ts(2024, 10, 12, 23, 5),
         [(False, "你回消息的速度堪比飞鸽传书，我都快睡着了才收到回复"), (True, "刚开完会手机静音了，对不起嘛")],
         "苏晴吐槽过我回复消息太慢像古代寄信吗", [["飞鸽传书"]], "苏晴"),
        ("阿陈", _ts(2024, 11, 19, 12, 40),
         [(False, "这家网红面馆排队四十分钟就给三根面条，性价比高到离谱，下次一定不来了"), (True, "妥妥踩雷避坑")],
         "阿陈吐槽哪家网红面馆分量太少踩雷了", [["网红面馆", "排队"]], "阿陈"),
        ("小林", _ts(2024, 12, 2, 15, 0),
         [(False, "买了个降噪耳机结果地铁报站听得比没戴还清楚，科技真是日新月异"), (True, "赶紧七天无理由退货")],
         "小林买的降噪耳机效果很差吐槽过吗", [["降噪耳机"]], "小林"),
        ("林晓", _ts(2025, 1, 16, 17, 15),
         [(False, "老板画的年终大饼又圆又香，光看都能吃撑，根本不用发奖金"), (True, "打工人听完瞬间饱了")],
         "林晓阴阳怪气吐槽过老板画大饼不发年终奖吗", [["大饼", "奖金"]], "林晓"),
        ("小夏", _ts(2025, 2, 21, 20, 40),
         [(False, "跟着教程做舒芙蕾结果烤成一块炭黑铁饼，米其林三星指日可待"), (True, "下次把烤箱温度调低二十度试试")],
         "小夏做舒芙蕾烤糊失败自嘲过吗", [["舒芙蕾", "烤成"]], "小夏"),
        ("老周", _ts(2025, 3, 28, 11, 20),
         [(False, "新来的实习生把测试库整表删了还没备份，上午刺激得连咖啡都省了"), (True, "这提神效果确实顶")],
         "老周提过测试数据库被误删的惊险事故吗", [["测试库", "备份"]], "老周"),
        ("苏晴", _ts(2025, 4, 19, 21, 10),
         [(False, "哇你居然还记得我过敏不能吃芒果，感动到快哭了，上次点甜品是谁选的芒果班戟"), (True, "这次真刻进脑子里了，以后只点草莓")],
         "苏晴提醒过我对芒果过敏我还点错过吗", [["芒果", "过敏"]], "苏晴"),
        ("阿陈", _ts(2025, 5, 14, 22, 30),
         [(False, "健身房私教说这组深蹲很轻松，我现在腿抖得像筛糠，谢谢他全家"), (True, "明天上下楼梯扶好栏杆")],
         "阿陈练深蹲被私教练到腿软吐槽过吗", [["深蹲", "私教"]], "阿陈"),
        ("小林", _ts(2025, 6, 8, 19, 0),
         [(False, "抢演唱会门票系统转了十分钟圆圈然后告诉我已售罄，票务平台用户体验堪称艺术"), (True, "我也没抢到，太难了")],
         "小林抢演唱会门票卡死没抢到吐槽过吗", [["演唱会门票", "售罄"]], "小林"),
    ]
    for c_name, ts_val, turns, q_text, rel, exp_c in sarcasm_items:
        add_scene(c_name, ts_val, turns)
        add_q("sarcasm", q_text, relevant=rel, expected_contact=exp_c)

    # ── 2. slang_meme（网络梗 / 口语黑话 / 缩写语义改写，15 题）─────────────
    slang_items = [
        ("小夏", _ts(2024, 4, 10, 21, 0),
         [(False, "国庆打算来一趟南京特种兵旅游，两天打卡十四个景点，凌晨五点去玄武湖"), (True, "铁人三项级别的行程，注意歇脚")],
         "谁计划高强度赶场子两天逛完南京十几个景点", [["特种兵旅游", "南京"]], "小夏"),
        ("小林", _ts(2024, 5, 18, 20, 30),
         [(False, "最近吃饭全靠《武林外传》当电子榨菜，没它都咽不下去外卖"), (True, "百看不厌的下饭神剧")],
         "小林吃饭时候最喜欢拿哪部剧来下饭", [["武林外传", "电子榨菜"]], "小林"),
        ("阿陈", _ts(2024, 6, 2, 13, 15),
         [(False, "我真是脆皮打工人，昨晚打个喷嚏居然把腰闪了，去医院贴了膏药"), (True, "太脆弱了，快多补补钙拉拉伸")],
         "谁体质差到打喷嚏都能扭伤腰去医院", [["脆皮", "腰闪"]], "阿陈"),
        ("林晓", _ts(2024, 7, 25, 10, 5),
         [(False, "每天早C晚A已经刻进DNA，早上冰美式续命，晚上微醺小酒馆放松"), (True, "精致都市生活节奏")],
         "林晓平时白天喝咖啡晚上喝小酒的习惯怎么说的", [["早C晚A", "冰美式"]], "林晓"),
        ("苏晴", _ts(2024, 8, 14, 23, 20),
         [(False, "半夜听完民谣突然有点emo，总觉得今年什么正事都没干成"), (True, "别焦虑啦，你今年学会游泳还考过证已经很厉害了")],
         "苏晴深夜情绪低落觉得自己一事无成时我怎么安慰的", [["emo", "焦虑"]], "苏晴"),
        ("小夏", _ts(2024, 9, 20, 15, 45),
         [(False, "被闺蜜疯狂种草了一台拍立得mini99，复古滤镜绝绝子"), (True, "听说相纸挺烧钱的，买前算好预算")],
         "小夏被安利想买哪款复古相机", [["种草", "mini99"]], "小夏"),
        ("阿陈", _ts(2024, 10, 5, 18, 10),
         [(False, "咱们真是铁打的夜宵饭搭子，每周五雷打不动撸串喝冰啤酒"), (True, "那必须的，灵魂契合的吃货组合")],
         "阿陈称我们是固定一起吃夜宵的什么组合", [["饭搭子", "撸串"]], "阿陈"),
        ("林晓", _ts(2024, 11, 12, 19, 30),
         [(False, "去了趟清迈才懂什么叫松弛感，坐在路边发呆一下午都没人催你"), (True, "听起来太治愈了，适合彻底放空")],
         "林晓去清迈旅行最大的感受是什么氛围", [["清迈", "松弛感"]], "林晓"),
        ("小林", _ts(2024, 12, 19, 21, 50),
         [(False, "别再精神内耗了，面试挂了一家就当攒经验，下一家更好"), (True, "说得对，早点睡明天继续投简历")],
         "面试失败过度自我消耗时小林怎么劝我的", [["精神内耗", "面试"]], "小林"),
        ("老周", _ts(2025, 1, 9, 17, 40),
         [(False, "刚休完年假回来班味太重了，连微信头像都想换成工位照片"), (True, "周末去公园吸吸氧去去班味")],
         "老周形容休假回来浑身职场疲惫感是怎么说的", [["班味", "年假"]], "老周"),
        ("苏晴", _ts(2025, 2, 26, 20, 15),
         [(False, "你刚才是不是已读乱回，我问你猫砂买哪种你回我晚上吃饺子"), (True, "哈哈哈眼花了回错窗口了，买豆腐猫砂")],
         "我哪次看错消息答非所问被苏晴发现了", [["已读乱回", "猫砂"]], "苏晴"),
        ("小夏", _ts(2025, 3, 18, 16, 20),
         [(False, "今天在旧书摊淘到绝版画册，情绪价值直接拉满"), (True, "捡到宝了，拍照发我欣赏下")],
         "小夏在二手书摊买到什么东西特别开心", [["旧书摊", "画册"]], "小夏"),
        ("阿陈", _ts(2025, 4, 23, 21, 5),
         [(False, "那个新出的动作游戏难度太离谱，打Boss直接给我打红温破防了"), (True, "换个盾反流派慢慢磨")],
         "阿陈玩动作游戏打不过头目心态崩溃了吗", [["红温", "破防"]], "阿陈"),
        ("小林", _ts(2025, 5, 30, 14, 50),
         [(False, "周末去逛二手市集顺便搞点Citywalk，从鼓楼一路溜达到什刹海"), (True, "穿双舒服的运动鞋，走两万步起步")],
         "小林周末打算在鼓楼和什刹海怎么逛街散步", [["Citywalk", "鼓楼"]], "小林"),
        ("老周", _ts(2025, 7, 4, 22, 15),
         [(False, "新买的机械键盘声音清脆手感跟麻将音似的，码代码直接上头"), (True, "小心吵到邻居，选静音轴更稳妥")],
         "老周入手了什么外设打字特别爽停不下来", [["机械键盘", "上头"]], "老周"),
    ]
    for c_name, ts_val, turns, q_text, rel, exp_c in slang_items:
        add_scene(c_name, ts_val, turns)
        add_q("slang_meme", q_text, relevant=rel, expected_contact=exp_c)

    # ── 3. implicit_hint（暧昧暗示 / 委婉邀约，15 题）──────────────────────
    hint_items = [
        ("苏晴", _ts(2024, 4, 18, 21, 40),
         [(False, "这家海边玻璃书店看起来好浪漫欸，可惜一直没人陪我去哈哈哈"), (True, "我下周六正好有空，要不一起去逛逛？")],
         "苏晴以前是不是暗示过想和我一起去海边书店", [["海边玻璃书店", "没人陪"]], "苏晴"),
        ("苏晴", _ts(2024, 5, 24, 20, 15),
         [(False, "你这周末是不是又要窝在家里打游戏呀，电影院新上的那部文艺片好像快下映了"), (True, "不打游戏了，周日下午我买两张电影票")],
         "苏晴有没有委婉约我周末去看快下映的电影", [["打游戏", "文艺片"]], "苏晴"),
        ("苏晴", _ts(2024, 6, 30, 22, 50),
         [(False, "今天下好大雨，一个人撑伞走过天桥感觉有点孤单呢"), (True, "下次下雨提前说一声，我去地铁口接你")],
         "苏晴下雨天走过天桥暗示过希望有人陪或去接她吗", [["天桥", "孤单"]], "苏晴"),
        ("苏晴", _ts(2024, 8, 7, 19, 20),
         [(False, "听说游乐园晚上的烟花秀特别好看，不过双人票比单人票划算好多哦"), (True, "那正好凑个双人票，这周五晚上走起")],
         "苏晴怎么借双人票暗示想一起去游乐园看烟花", [["烟花秀", "双人票"]], "苏晴"),
        ("苏晴", _ts(2024, 9, 28, 21, 5),
         [(False, "最近学会做提拉米苏了，就是一次做一盒我一个人根本吃不完"), (True, "我可以自告奋勇帮你消灭一半")],
         "苏晴说做了提拉米苏吃不完是在邀请我尝吗", [["提拉米苏", "吃不完"]], "苏晴"),
        ("苏晴", _ts(2024, 11, 8, 22, 30),
         [(False, "立冬降温了风好冷呀，要是下班能喝到热乎乎的烤红薯和热红酒就好了"), (True, "明天路过你公司楼下顺路带给你")],
         "立冬降温时苏晴暗示过想要什么暖胃的东西", [["烤红薯", "热红酒"]], "苏晴"),
        ("苏晴", _ts(2024, 12, 23, 23, 10),
         [(False, "平安夜街上全是成双成对的人，我大概只能在家点个一人食外卖吧"), (True, "别点外卖了，明晚咱们去吃寿喜锅")],
         "平安夜前苏晴有没有委婉问我有没有安排陪她过节", [["平安夜", "一人食"]], "苏晴"),
        ("苏晴", _ts(2025, 1, 20, 20, 45),
         [(False, "你之前说唱的那首粤语老歌好好听，可惜当时没录下来，真想再听一遍现场版"), (True, "下次去KTV专门给你唱一遍")],
         "苏晴暗示过想让我再给她唱什么歌吗", [["粤语老歌", "现场版"]], "苏晴"),
        ("苏晴", _ts(2025, 2, 11, 21, 30),
         [(False, "我看小红书说城北那片梅花林这周开得正好，就是交通不太方便得开车去"), (True, "周六我开车带你去拍梅花")],
         "苏晴怎么委婉提议让我开车带她去看梅花", [["梅花林", "开车"]], "苏晴"),
        ("苏晴", _ts(2025, 3, 25, 18, 50),
         [(False, "搬家收拾出三大箱书，我一个小女生实在抬不动上下楼呢"), (True, "周日上午我过去帮你一起搬")],
         "苏晴搬家抬不动书箱是不是在向我求助", [["搬家", "抬不动"]], "苏晴"),
        ("苏晴", _ts(2025, 5, 10, 22, 0),
         [(False, "其实和你聊天比跟别人轻松多了，每次烦心事说出来就好一半"), (True, "随时都可以找我吐槽，我一直都在")],
         "苏晴有没有表达过跟我聊天特别有安全感和放松", [["轻松多了", "烦心事"]], "苏晴"),
        ("苏晴", _ts(2025, 6, 15, 23, 15),
         [(False, "摩天轮升到最高点看夜景一定超美，但一个人坐好像有点奇怪对吧"), (True, "那怎么能一个人坐，下次一起去坐摩天轮")],
         "苏晴暗示过想和我一起坐什么游乐设施看夜景", [["摩天轮", "夜景"]], "苏晴"),
        ("苏晴", _ts(2025, 7, 29, 20, 0),
         [(False, "买衣服拿不定主意白色连衣裙还是淡蓝色好看，真希望有眼光好的人帮我参谋"), (True, "淡蓝色更衬你气质，周末我陪你去试")],
         "苏晴挑连衣裙颜色时有没有暗示想让我陪逛街参谋", [["连衣裙", "参谋"]], "苏晴"),
        ("苏晴", _ts(2025, 9, 14, 21, 40),
         [(False, "中秋节晚上月亮肯定很圆，如果能在江边吹风赏月吃月饼就完美了"), (True, "中秋晚上江边不见不散，我带鲜肉月饼")],
         "中秋节苏晴暗示过想在哪里赏月", [["中秋", "江边"]], "苏晴"),
        ("苏晴", _ts(2025, 11, 2, 22, 20),
         [(False, "听说初雪那天一起散步的人会一直好运，不知道今年下雪时你在哪"), (True, "只要下雪我一定第一时间来找你散步")],
         "苏晴提过初雪那天想一起做什么浪漫的事", [["初雪", "散步"]], "苏晴"),
    ]
    for c_name, ts_val, turns, q_text, rel, exp_c in hint_items:
        add_scene(c_name, ts_val, turns)
        add_q("implicit_hint", q_text, relevant=rel, expected_contact=exp_c)

    # ── 4. cross_year（跨年回忆 / 年份精准定位，15 题）────────────────────
    # 故意在 2023 / 2024 / 2025 放同一主题（旅行、运动、生日礼物、读书、年度目标），测时间感知！
    cross_year_scenes = [
        # 旅行三部曲：2023青岛 / 2024大理 / 2025阿勒泰
        ("小夏", _ts(2023, 7, 12), [(True, "2023年夏天去青岛看海喝原浆啤酒太爽了"), (False, "栈桥海风和海鲜大排档确实难忘")]),
        ("小夏", _ts(2024, 7, 15), [(True, "2024年暑假在大理洱海边骑电瓶车晒脱皮"), (False, "喜洲麦田和苍山日落值回票价")]),
        ("小夏", _ts(2025, 7, 18), [(True, "2025年夏天去新疆阿勒泰看禾木晨雾，美到失语"), (False, "喀纳斯湖水像翡翠一样")]),
        # 运动三部曲：2023滑板 / 2024网球 / 2025游泳
        ("阿陈", _ts(2023, 4, 20), [(True, "今年报了陆冲滑板入门班，摔了两次屁股墩"), (False, "护具戴齐，练两周就能丝滑转弯")]),
        ("阿陈", _ts(2024, 4, 22), [(True, "今年改打网球了，买了支二手球拍每周练发球"), (False, "网球燃脂比跑步还猛")]),
        ("阿陈", _ts(2025, 4, 25), [(True, "今年报了自由泳私教班，终于学会换气游完一千米"), (False, "进步神速，夏天能去海里浪了")]),
        # 生日礼物三部曲：2023降噪豆 / 2024拍立得 / 2025雪松香薰
        ("苏晴", _ts(2023, 10, 8), [(True, "生日快乐！送你的索尼无线耳机到了吗"), (False, "收到了！音质超棒，每天通勤都戴")]),
        ("苏晴", _ts(2024, 10, 8), [(True, "今年生日送你一台复古拍立得和两盒相纸"), (False, "天呐正好是我种草好久的款式，谢谢你")]),
        ("苏晴", _ts(2025, 10, 8), [(True, "今年生日给你挑了瓶雪松无火香薰和手写明信片"), (False, "味道好高级，放床头特别助眠")]),
        # 技术/学习三部曲：2023 Go / 2024 Rust / 2025 WebAssembly
        ("老周", _ts(2023, 3, 10), [(True, "今年主力在学Go语言写高并发网关服务"), (False, "goroutine调度模型值得细读")]),
        ("老周", _ts(2024, 3, 12), [(True, "今年啃下了Rust所有权和异步tokio，写了个本地检索引擎"), (False, "编译器虽然严格，上线后稳如老狗")]),
        ("老周", _ts(2025, 3, 14), [(True, "今年在折腾WebAssembly加桌面端离线模型推理"), (False, "端侧AI今年确实是趋势")]),
        # 跨年聚餐三部曲：2023潮汕牛肉 / 2024川味串串 / 2025日式寿喜锅
        ("小林", _ts(2023, 12, 31, 20, 0), [(False, "2023跨年夜吃潮汕牛肉火锅配沙茶酱太幸福了"), (True, "吊龙和胸口油点双份")]),
        ("小林", _ts(2024, 12, 31, 20, 0), [(False, "2024跨年夜吃成都冷锅串串配冰粉，辣得过瘾"), (True, "干杯，祝2025顺顺利利")]),
        ("小林", _ts(2025, 11, 28, 20, 0), [(False, "今年年底提前聚餐吃黑毛和牛寿喜锅配无菌蛋"), (True, "冬天吃寿喜锅太暖和了")]),
    ]
    for c_name, ts_val, turns in cross_year_scenes:
        add_scene(c_name, ts_val, turns)

    cross_year_qs = [
        ("2023年夏天我和小夏聊去哪看海旅行了", [["青岛", "啤酒"]], "小夏"),
        ("去年夏天去大理洱海旅行聊了什么风景", [["大理", "洱海"]], "小夏"),
        ("2025年夏天我去新疆哪个地方看了晨雾", [["阿勒泰", "禾木"]], "小夏"),
        ("2023年我和阿陈聊我报了什么运动班", [["滑板"]], "阿陈"),
        ("去年春天我开始学什么球类运动", [["网球"]], "阿陈"),
        ("今年我找私教练了什么游泳项目", [["自由泳"]], "阿陈"),
        ("2023年生日我送给苏晴什么礼物", [["索尼无线耳机"]], "苏晴"),
        ("去年十月生日我给苏晴送了什么", [["拍立得"]], "苏晴"),
        ("今年十月苏晴生日我送的什么礼物", [["雪松", "香薰"]], "苏晴"),
        ("2023年我和老周聊在学什么编程语言", [["Go语言"]], "老周"),
        ("去年春天我啃下了哪门编程语言写检索引擎", [["Rust"]], "老周"),
        ("2025年我在折腾什么端侧技术", [["WebAssembly"]], "老周"),
        ("2023年跨年夜我和小林吃的什么聚餐", [["潮汕牛肉火锅"]], "小林"),
        ("去年年底跨年和小林吃的什么辣的", [["冷锅串串"]], "小林"),
        ("最近一个月和小林聚餐吃的什么锅", [["寿喜锅"]], "小林"),
    ]
    for q_text, rel, exp_c in cross_year_qs:
        add_q("cross_year", q_text, relevant=rel, expected_contact=exp_c)

    # ── 5. person_confusion（人物混淆与同话题消歧，15 题）───────────────────
    # 故意让「小林」和「林晓」等多人聊同类主题（猫、咖啡店、书、电影、相机、城市、茶、甜品）
    confusion_scenes = [
        ("小林", _ts(2024, 5, 1), [(False, "我家那只美短起司猫叫「麻薯」，天天凌晨跑酷"), (True, "麻薯这个名字真可爱")]),
        ("林晓", _ts(2024, 5, 3), [(False, "我领养了一只银渐层小猫叫「煤球」，特别粘人"), (True, "煤球听着就软乎乎的")]),
        ("小林", _ts(2024, 6, 6), [(False, "胡同里那家「白桦树咖啡」的Dirty做得巨好喝"), (True, "记下来周末去打卡")]),
        ("林晓", _ts(2024, 6, 8), [(False, "美术馆旁边那家「拾光手冲馆」的瑰夏豆很惊艳"), (True, "下次看展顺路去尝尝")]),
        ("小林", _ts(2024, 7, 1), [(False, "强推科幻小说《三体》和《银河帝国》，熬夜看完"), (True, "硬核科幻书单收下了")]),
        ("林晓", _ts(2024, 7, 3), [(False, "最近看完了《包豪斯设计史》，排版灵感爆棚"), (True, "专业书果然干货多")]),
        ("阿陈", _ts(2024, 8, 2), [(False, "我最爱吃重庆老火锅，九宫格牛油锅底加毛肚鸭肠"), (True, "重口爱好者的终极快乐")]),
        ("小夏", _ts(2024, 8, 4), [(False, "我最喜欢云南菌菇汤锅，喝三碗汤再涮鲜切鸡肉"), (True, "鲜掉眉毛的养生派")]),
        ("小夏", _ts(2024, 9, 10), [(False, "我刚换了富士X-T5微单，直出胶片模拟太省心了"), (True, "富士色彩确实讨喜")]),
        ("老周", _ts(2024, 9, 12), [(False, "我一直用尼康Z8全画幅拍风光和星空，宽容度无敌"), (True, "专业风光佬装备")]),
        ("苏晴", _ts(2024, 10, 20), [(False, "我最爱喝茉莉花茶，清香不苦涩"), (True, "配点绿豆糕正好")]),
        ("老周", _ts(2024, 10, 22), [(False, "我书房常备武夷山大红袍岩茶，写方案时来一泡"), (True, "老茶客的讲究")]),
        ("小林", _ts(2025, 1, 5), [(False, "我老家在成都，过年回去必吃兔头和甜水面"), (True, "成都美食天堂")]),
        ("林晓", _ts(2025, 1, 7), [(False, "我老家在苏州，冬天最想念藏书羊肉和蟹壳黄"), (True, "江南冬日味道")]),
        ("阿陈", _ts(2025, 2, 3), [(False, "我周末打羽毛球用的尤尼克斯天斧100ZZ"), (True, "高端拍子打杀球真爽")]),
        ("小林", _ts(2025, 2, 5), [(False, "我打乒乓球换了红双喜狂飙3套胶，拉弧圈更转"), (True, "国球配置拉满")]),
    ]
    for c_name, ts_val, turns in confusion_scenes:
        add_scene(c_name, ts_val, turns)

    confusion_qs = [
        ("小林养的猫叫什么名字", [["麻薯"]], "小林"),
        ("林晓领养的小猫叫什么名字", [["煤球"]], "林晓"),
        ("小林推荐的胡同咖啡馆叫什么", [["白桦树咖啡"]], "小林"),
        ("林晓推荐的美术馆旁边手冲咖啡馆叫什么", [["拾光手冲馆"]], "林晓"),
        ("小林推荐过什么科幻小说", [["三体", "银河帝国"]], "小林"),
        ("林晓最近看完了哪本设计书", [["包豪斯设计史"]], "林晓"),
        ("阿陈最爱吃哪种火锅锅底", [["九宫格", "牛油"]], "阿陈"),
        ("小夏最喜欢吃哪种口味的火锅", [["菌菇汤锅"]], "小夏"),
        ("小夏换了什么型号的相机", [["富士", "X-T5"]], "小夏"),
        ("老周拍星空用的是什么型号相机", [["尼康", "Z8"]], "老周"),
        ("苏晴平时最爱喝什么茶", [["茉莉花茶"]], "苏晴"),
        ("老周书房常备什么茶叶", [["大红袍"]], "老周"),
        ("小林老家在哪，过年必吃什么", [["成都", "兔头"]], "小林"),
        ("林晓老家在哪个城市，冬天想吃什么", [["苏州", "藏书羊肉"]], "林晓"),
        ("阿陈打羽毛球用的什么球拍", [["尤尼克斯", "100ZZ"]], "阿陈"),
    ]
    for q_text, rel, exp_c in confusion_qs:
        add_q("person_confusion", q_text, relevant=rel, expected_contact=exp_c)

    # ── 6. temporal_shift（时间变化 / 态度转变 / 关系演变，15 题）────────────
    shift_scenes = [
        # 1. 养猫态度转变
        ("阿陈", _ts(2023, 5, 10), [(True, "我以前发誓绝对不养宠物，掉毛铲屎太麻烦了"), (False, "哈哈立Flag最容易真香")]),
        ("阿陈", _ts(2025, 5, 10), [(True, "真香打脸了，我现在每天下班回家第一件事就是吸猫给它开罐头"), (False, "我就知道你逃不过真香定律")]),
        # 2. 戒奶茶变化
        ("林晓", _ts(2024, 1, 12), [(False, "2024年发毒誓彻底戒掉奶茶，只喝白开水"), (True, "我监督你坚持一个月")]),
        ("林晓", _ts(2025, 3, 5), [(False, "戒奶茶计划彻底破产，这周已经连喝四杯伯牙绝弦了"), (True, "至少改成三分糖吧")]),
        # 3. 小林换工作前后心态
        ("小林", _ts(2023, 11, 15), [(False, "在原外包公司天天画PPT通宵加班，感觉整个人都枯萎了"), (True, "早点准备简历跳槽出来")]),
        ("小林", _ts(2025, 4, 12), [(False, "跳槽到新团队后不卷考勤还能做核心架构，每天干劲十足"), (True, "太替你开心了，状态完全不一样")]),
        # 4. 跑步配速进步
        ("阿陈", _ts(2023, 8, 1), [(True, "刚开始跑三公里配速七分半喘得像风箱"), (False, "坚持三个月心肺就能上来")]),
        ("阿陈", _ts(2025, 8, 1), [(True, "今天十公里跑进52分钟，配速稳在五分出头"), (False, "脱胎换骨了兄弟")]),
        # 5. 作息从熬夜到早睡
        ("老周", _ts(2023, 6, 20), [(False, "以前每晚两点不睡刷技术博客，白天靠三杯浓缩撑着"), (True, "太伤身体了老周")]),
        ("老周", _ts(2025, 6, 20), [(False, "今年体检完彻底改了作息，现在每晚十一点准时关机睡觉"), (True, "自律天花板，向你看齐")]),
        # 6. 苏晴关系冷暖变化
        ("苏晴", _ts(2024, 5, 1, 22, 0), [(False, "每天睡前和你分享生活碎片已经变成最期待的时刻啦"), (True, "我也是，每天都有说不完的话")]),
        ("苏晴", _ts(2025, 8, 15, 22, 0), [(False, "最近两边都太忙经常隔好几天才回消息，感觉聊天比以前淡了些"), (True, "确实忙糊涂了，周末约顿饭好好聊聊")]),
        # 7. 小夏从怕厨艺到爱烘焙
        ("小夏", _ts(2023, 9, 1), [(False, "我以前连煮泡面都能把锅烧干，发誓远离厨房"), (True, "点外卖最安全")]),
        ("小夏", _ts(2025, 9, 1), [(False, "现在周末最解压的事就是自己揉面烤法棍和司康"), (True, "从厨房杀手进化成烘焙达人了")]),
        # 8. 投资观念转变
        ("老周", _ts(2024, 2, 18), [(False, "之前追热点买小盘股亏了不少，心态崩得天天盯盘"), (True, "波动太大确实影响工作")]),
        ("老周", _ts(2025, 10, 10), [(False, "后来全换成宽基指数定投和国债逆回购，睡得踏实多了"), (True, "稳健配置才是长久之道")]),
    ]
    for c_name, ts_val, turns in shift_scenes:
        add_scene(c_name, ts_val, turns)

    shift_qs = [
        ("我以前发誓不养猫，后来态度怎么真香转变的", [["绝对不养宠物"], ["吸猫", "罐头"]], "阿陈"),
        ("林晓之前发誓戒奶茶，后来坚持住了吗", [["戒掉奶茶"], ["破产", "伯牙绝弦"]], "林晓"),
        ("小林跳槽换工作前后的状态有什么变化", [["外包", "枯萎"], ["新团队", "干劲十足"]], "小林"),
        ("我跑步成绩从刚开始到现在进步了多少", [["三公里", "七分半"], ["十公里", "52分钟"]], "阿陈"),
        ("老周以前熬夜到几点，今年体检后作息怎么改的", [["两点不睡"], ["十一点", "睡觉"]], "老周"),
        ("我和苏晴的聊天频率是怎么从每天热络变淡的", [["最期待的时刻"], ["淡了些", "隔好几天"]], "苏晴"),
        ("小夏从厨房杀手变成烘焙达人的经历", [["烧干", "远离厨房"], ["烤法棍", "司康"]], "小夏"),
        ("老周的投资方式是怎么从追热点变成稳健定投的", [["小盘股"], ["宽基指数定投"]], "老周"),
        ("刚开始跑步时我跑三公里配速是多少", [["三公里", "七分半"]], "阿陈"),
        ("现在我跑十公里能跑进多少分钟", [["十公里", "52分钟"]], "阿陈"),
        ("小林以前在原公司为什么想跳槽", [["外包", "画PPT"]], "小林"),
        ("小林换到新团队后工作感觉怎么样", [["新团队", "核心架构"]], "小林"),
        ("老周今年改为几点睡觉了", [["十一点", "关机睡觉"]], "老周"),
        ("林晓今年戒奶茶破产喝了好几杯什么", [["伯牙绝弦"]], "林晓"),
        ("苏晴今年八月为什么觉得我们聊天变淡了", [["隔好几天", "淡了些"]], "苏晴"),
    ]
    for q_text, rel, exp_c in shift_qs:
        add_q("temporal_shift", q_text, relevant=rel, expected_contact=exp_c)

    # ── 7. recommendation_commitment（约定 / 种草清单 / 礼物线索，15 题）────
    commit_items = [
        ("苏晴", _ts(2025, 3, 10),
         [(False, "逛买手店看到一条银色星月锁骨链好精致，等发奖金或者过生日想拥有"), (True, "默默记进小本本里")],
         "苏晴提过想要什么首饰当作礼物", [["星月锁骨链"]], "苏晴"),
        ("老周", _ts(2025, 4, 5),
         [(False, "秋天去坝上草原露营，我带双人帐篷和蛋卷桌，你记得带卡式炉和手冲壶"), (True, "没问题，我再带一箱精酿")],
         "答应老周秋天去坝上草原露营我要带什么装备", [["坝上草原", "卡式炉", "手冲壶"]], "老周"),
        ("林晓", _ts(2025, 5, 2),
         [(False, "强烈安利东四那边一家隐藏爵士小酒馆叫「蓝调阁楼」，威士忌酸调得一绝"), (True, "下次周五下班一起去微醺")],
         "林晓安利的东四爵士小酒馆叫什么名字", [["蓝调阁楼", "爵士"]], "林晓"),
        ("阿陈", _ts(2025, 6, 11),
         [(False, "西直门新开了家「老广记啫啫煲」，生肠煲和腊味煲仔饭必点，下周三约起"), (True, "周三晚七点门口集合")],
         "和阿陈约好下周三去吃哪家粤菜店点什么菜", [["老广记啫啫煲", "腊味煲仔饭"]], "阿陈"),
        ("小夏", _ts(2025, 7, 6),
         [(False, "答应我十月红叶季一起去京都岚山坐小火车看枫叶哦，千万别鸽"), (True, "拉钩不鸽，提前三个月订机酒")],
         "和小夏约定十月去日本哪里看红叶", [["京都岚山", "小火车"]], "小夏"),
        ("小林", _ts(2025, 8, 3),
         [(False, "借你那本《数据密集型应用系统设计》看完记得月底还我，我要拿去准备面试"), (True, "月底一定原封不动还你")],
         "我答应小林月底要归还他哪本书", [["数据密集型应用系统设计"]], "小林"),
        ("苏晴", _ts(2025, 8, 28),
         [(False, "电影《海街日记》和纪录片《人生一串》你一定要补看，超治愈"), (True, "周末窝沙发一口气刷完")],
         "苏晴给我推荐了哪部电影和纪录片", [["海街日记", "人生一串"]], "苏晴"),
        ("老周", _ts(2025, 9, 17),
         [(False, "如果你买人体工学椅，推荐保友金豪或者赫曼米勒二手，腰托支撑稳"), (True, "收到，双十一蹲一波好价")],
         "老周推荐过哪两个人体工学椅品牌", [["保友金豪", "赫曼米勒"]], "老周"),
        ("林晓", _ts(2025, 9, 29),
         [(False, "美术馆十月底有个莫奈真迹特展，我们约好周六上午第一场去看"), (True, "定好闹钟抢早鸟票")],
         "和林晓约好十月底去看谁的画展", [["莫奈", "特展"]], "林晓"),
        ("阿陈", _ts(2025, 10, 14),
         [(False, "城南有家开了二十年的「老马家羊蝎子」，天冷了一定要带你去涮白萝卜"), (True, "降温第一顿就安排它")],
         "阿陈种草了哪家老字号羊蝎子店", [["老马家羊蝎子"]], "阿陈"),
        ("小夏", _ts(2025, 10, 26),
         [(False, "我想要一台便携迷你照片打印机，旅行完可以立刻贴手账本里"), (True, "听起来很适合爱做手账的你")],
         "小夏提过想要什么东西来做旅行手账", [["迷你照片打印机", "手账"]], "小夏"),
        ("小林", _ts(2025, 11, 9),
         [(False, "咱们约好明年三月一起报名北京半程马拉松，现在就开始每周拉练"), (True, "冲！目标是两小时内完赛")],
         "和小林约好明年三月一起参加什么比赛", [["半程马拉松", "两小时"]], "小林"),
        ("苏晴", _ts(2025, 11, 20),
         [(False, "城东新开的「松月温泉私汤」带院子和抹茶点心，冬天找个周末一起去泡汤吧"), (True, "安排！十二月中旬订一间院子房")],
         "和苏晴种草了冬天想去哪家温泉泡汤", [["松月温泉私汤"]], "苏晴"),
        ("老周", _ts(2025, 12, 1),
         [(False, "我那套《卡坦岛》扩充版和《璀璨宝石》周末带去公司活动室，喊上大家开局"), (True, "我买两箱气泡水和薯片带过去")],
         "老周约好周末带什么桌游去公司玩", [["卡坦岛", "璀璨宝石"]], "老周"),
        ("林晓", _ts(2025, 12, 10),
         [(False, "年底前记得帮我拍一组胶片风格圣诞人像照哦，你上次答应过的"), (True, "放心没忘，这周日带50mm定焦拍")],
         "我答应林晓年底前帮她拍什么风格的照片", [["圣诞人像", "50mm"]], "林晓"),
    ]
    for c_name, ts_val, turns, q_text, rel, exp_c in commit_items:
        add_scene(c_name, ts_val, turns)
        add_q("recommendation_commitment", q_text, relevant=rel, expected_contact=exp_c)

    # ── 8. unanswerable（无答案 / 捏造前提，15 题）─────────────────────────
    unanswerable_qs = [
        ("苏晴借过我五千块钱说什么时候还", "苏晴"),
        ("我和老周去冰岛看极光住了哪家酒店", "老周"),
        ("小林结婚的时候是不是请我当伴郎了", "小林"),
        ("我买特斯拉Model 3一共花了多少钱", None),
        ("阿陈考过注册会计师CPA证书了吗", "阿陈"),
        ("林晓去南极科考拍了什么企鹅照片", "林晓"),
        ("小夏养的那只哈士奇叫什么名字", "小夏"),
        ("我和苏晴在巴黎埃菲尔铁塔求婚了吗", "苏晴"),
        ("老周推荐的比特币量化交易策略是什么", "老周"),
        ("小林搬去澳大利亚悉尼定居了吗", "小林"),
        ("我去年中彩票一等奖奖金准备怎么花", None),
        ("阿陈开的奶茶连锁加盟店在哪个商场", "阿陈"),
        ("小夏参加奥运会拿了什么项目的奖牌", "小夏"),
        ("林晓送给我的劳力士手表是什么型号", "林晓"),
        ("我和大家组队登顶珠穆朗玛峰是哪一年", None),
    ]
    for q_text, exp_c in unanswerable_qs:
        add_q(
            "unanswerable",
            q_text,
            relevant=[],
            expected_contact=exp_c,
            unanswerable=True,
        )

    assert len(questions) == 120, f"Expected 120 questions, got {len(questions)}"
    return convs, questions


def _evaluate_item(hits: list[dict], candidates: list[dict], item: dict, k: int) -> dict:
    """按单题计算 Candidate Recall@20、Hit@K、Recall@K、MRR@K 与 Top-1 联系人正确率。"""
    if item["unanswerable"]:
        top1_score = hits[0]["score"] if hits else 0.0
        return {
            "id": item["id"],
            "category": item["category"],
            "unanswerable": True,
            "num_hits": len(hits),
            "top1_score": top1_score,
            "empty_or_low": (len(hits) == 0) or (top1_score < 0.025),
        }

    targets: list[list[str]] = item["relevant"]
    top_k = hits[:k]
    cand_texts = [h["text"] for h in candidates]
    top_texts = [h["text"] for h in top_k]

    def recall_and_rr(texts: list[str]) -> tuple[float, float, int | None]:
        matched = 0
        first_rank: int | None = None
        for terms in targets:
            rank = next((i for i, t in enumerate(texts, 1) if all(w in t for w in terms)), None)
            if rank is not None:
                matched += 1
                if first_rank is None or rank < first_rank:
                    first_rank = rank
        rec = matched / len(targets) if targets else 0.0
        rr = (1.0 / first_rank) if first_rank is not None else 0.0
        return rec, rr, first_rank

    cand_recall, _, _ = recall_and_rr(cand_texts)
    topk_recall, rr, first_rank = recall_and_rr(top_texts)
    exp_contact = item.get("expected_contact")
    top1_contact_ok = None
    if exp_contact:
        top1_contact_ok = bool(top_k) and (top_k[0].get("contact") == exp_contact)

    return {
        "id": item["id"],
        "category": item["category"],
        "unanswerable": False,
        "cand_recall_20": cand_recall,
        "hit": first_rank is not None,
        "recall": topk_recall,
        "rr": rr,
        "first_rank": first_rank,
        "top1_score": top_k[0]["score"] if top_k else 0.0,
        "top1_contact_ok": top1_contact_ok,
    }


def _aggregate(raw_cli: dict, questions: list[dict], final_k: int) -> dict:
    by_id = {r["id"]: r for r in raw_cli["results"]}
    evals = []
    for item in questions:
        r = by_id[item["id"]]
        evals.append(_evaluate_item(r["hits"], r["candidates"], item, final_k))

    ans = [e for e in evals if not e["unanswerable"]]
    unans = [e for e in evals if e["unanswerable"]]

    def mean(xs: list[float]) -> float:
        return round(sum(xs) / len(xs), 4) if xs else 0.0

    by_cat: dict[str, dict] = {}
    cats = sorted({e["category"] for e in evals})
    for cat in cats:
        group = [e for e in evals if e["category"] == cat]
        if cat == "unanswerable":
            scores = [e["top1_score"] for e in group]
            by_cat[cat] = {
                "count": len(group),
                "empty_or_low_rate": mean([1.0 if e["empty_or_low"] else 0.0 for e in group]),
                "median_top1_score": round(statistics.median(scores), 4) if scores else 0.0,
                "avg_hits": round(sum(e["num_hits"] for e in group) / len(group), 2),
            }
        else:
            c_checks = [e["top1_contact_ok"] for e in group if e["top1_contact_ok"] is not None]
            by_cat[cat] = {
                "count": len(group),
                "cand_recall_20": mean([e["cand_recall_20"] for e in group]),
                f"hit@{final_k}": mean([1.0 if e["hit"] else 0.0 for e in group]),
                f"recall@{final_k}": mean([e["recall"] for e in group]),
                f"mrr@{final_k}": mean([e["rr"] for e in group]),
                "top1_contact_acc": mean([1.0 if ok else 0.0 for ok in c_checks]),
            }

    c_all = [e["top1_contact_ok"] for e in ans if e["top1_contact_ok"] is not None]
    ans_top1 = [e["top1_score"] for e in ans]
    unans_top1 = [e["top1_score"] for e in unans]

    return {
        "model_id": raw_cli["model_id"],
        "enhanced": raw_cli["enhanced"],
        "rerank_enabled": raw_cli["rerank_enabled"],
        "total_questions": len(evals),
        "answerable_questions": len(ans),
        "unanswerable_questions": len(unans),
        "overall": {
            "cand_recall_20": mean([e["cand_recall_20"] for e in ans]),
            f"hit@{final_k}": mean([1.0 if e["hit"] else 0.0 for e in ans]),
            f"recall@{final_k}": mean([e["recall"] for e in ans]),
            f"mrr@{final_k}": mean([e["rr"] for e in ans]),
            "top1_contact_acc": mean([1.0 if ok else 0.0 for ok in c_all]),
            "answerable_median_top1_score": round(statistics.median(ans_top1), 4) if ans_top1 else 0.0,
            "unanswerable_median_top1_score": round(statistics.median(unans_top1), 4) if unans_top1 else 0.0,
            "unanswerable_empty_or_low_rate": mean([1.0 if e["empty_or_low"] else 0.0 for e in unans]),
        },
        "by_category": by_cat,
        "latency_ms": raw_cli["latency_ms"],
        "peak_rss_mb": raw_cli["peak_rss_mb"],
    }


def _run_cmd(cmd: list[str], env: dict[str, str]) -> str:
    proc = subprocess.run(cmd, env=env, capture_output=True, text=True, encoding="utf-8")
    if proc.returncode != 0:
        raise RuntimeError(f"命令失败 ({proc.returncode}): {' '.join(cmd)}\nSTDERR:\n{proc.stderr}")
    return proc.stdout


def main() -> int:
    parser = argparse.ArgumentParser(description="120 题虚构私信专项检索评测集")
    parser.add_argument(
        "--rust-bin",
        type=Path,
        default=ROOT / "src-tauri/target/release/douyin-agent-rs",
        help="douyin-agent-rs 可执行文件路径",
    )
    parser.add_argument(
        "--model-dir",
        type=Path,
        default=ROOT / "data/models/candle/BAAI--bge-small-zh-v1.5",
        help="本地 Candle 模型权重目录（只读引用，不读取任何用户数据）",
    )
    parser.add_argument("--candidate-k", type=int, default=20)
    parser.add_argument("--final-k", type=int, default=6)
    parser.add_argument("--rerank", action="store_true", help="若配置了 reranker，额外测试精排")
    parser.add_argument("--json-out", type=Path, default=None, help="保存完整评测 JSON 报告")
    args = parser.parse_args()

    if not args.rust_bin.exists():
        print(f"找不到 Rust CLI：{args.rust_bin}，请先运行 cargo build --release -p douyin-cli")
        return 1
    if not (args.model_dir / "model.safetensors").exists():
        print(f"找不到本地 Candle 模型权重：{args.model_dir}")
        return 1

    convs, questions = _build_corpus_and_questions()
    with tempfile.TemporaryDirectory(prefix="dy_eval_suite_") as tmp:
        tmp_dir = Path(tmp)
        raw_dir = tmp_dir / "raw_jsonl"
        raw_dir.mkdir(parents=True, exist_ok=True)
        for name, records in convs.items():
            target = raw_dir / f"{name}.jsonl"
            target.write_text(
                "\n".join(json.dumps(r, ensure_ascii=False) for r in records) + "\n",
                encoding="utf-8",
            )

        cfg_yaml = (
            "embedding:\n"
            "  provider: local\n"
            "  local_model: BAAI/bge-small-zh-v1.5\n"
            f"  model_dir: {args.model_dir.resolve().as_posix()}\n"
            "  batch_size: 16\n"
            "privacy:\n"
            "  include_groups: false\n"
        )
        (tmp_dir / "config.yaml").write_text(cfg_yaml, encoding="utf-8")

        q_file = tmp_dir / "questions_120.json"
        q_file.write_text(json.dumps(questions, ensure_ascii=False, indent=2), encoding="utf-8")

        env = os.environ.copy()
        env["DOUYIN_AGENT_DATA_DIR"] = str(tmp_dir)
        env["DOUYIN_AGENT_ROOT_DIR"] = str(ROOT)
        env["DOUYIN_AGENT_DISABLE_KEYRING"] = "1"

        _run_cmd([str(args.rust_bin), "import", str(raw_dir), "--no-copy"], env)
        _run_cmd([str(args.rust_bin), "build", "--no-videos"], env)

        base_raw = json.loads(
            _run_cmd(
                [
                    str(args.rust_bin),
                    "eval-search",
                    "--input",
                    str(q_file),
                    "--candidate-k",
                    str(args.candidate_k),
                    "--final-k",
                    str(args.final_k),
                    "--ref-date",
                    REF_DATE,
                ],
                env,
            )
        )
        enh_cmd = [
            str(args.rust_bin),
            "eval-search",
            "--input",
            str(q_file),
            "--candidate-k",
            str(args.candidate_k),
            "--final-k",
            str(args.final_k),
            "--enhanced",
            "--ref-date",
            REF_DATE,
        ]
        if args.rerank:
            enh_cmd.append("--rerank")
        enh_raw = json.loads(_run_cmd(enh_cmd, env))

    base_rep = _aggregate(base_raw, questions, args.final_k)
    enh_rep = _aggregate(enh_raw, questions, args.final_k)

    k = args.final_k
    print(f"=== 120 题虚构私信专项检索评测（模型: {enh_rep['model_id']}，截断 K={k}）===\n")
    print(
        f"{'模式':<12} {'Cand@20':>9} {f'Hit@{k}':>9} {f'Recall@{k}':>10} {f'MRR@{k}':>9} "
        f"{'人物准确@1':>10} {'P50(ms)':>9} {'P95(ms)':>9} {'PeakRSS':>10}"
    )
    for label, rep in [("Baseline", base_rep), ("Enhanced", enh_rep)]:
        ov = rep["overall"]
        lat = rep["latency_ms"]
        rss = f"{rep['peak_rss_mb']} MB" if rep["peak_rss_mb"] is not None else "N/A"
        print(
            f"{label:<12} {ov['cand_recall_20']:>8.2%} {ov[f'hit@{k}']:>8.2%} "
            f"{ov[f'recall@{k}']:>9.2%} {ov[f'mrr@{k}']:>9.4f} {ov['top1_contact_acc']:>9.2%} "
            f"{lat['p50']:>9.2f} {lat['p95']:>9.2f} {rss:>10}"
        )

    print("\n--- 按场景细分对比（Enhanced vs Baseline）---")
    print(f"{'场景类别':<27} {'Base Rec':>9} {'Enh Rec':>9} {'Base MRR':>9} {'Enh MRR':>9} {'Enh 人物@1':>10}")
    for cat in sorted(enh_rep["by_category"].keys()):
        if cat == "unanswerable":
            bu = base_rep["by_category"][cat]
            eu = enh_rep["by_category"][cat]
            print(
                f"{cat:<27} 无答案低分/空命中率: Base={bu['empty_or_low_rate']:.1%} "
                f"(med={bu['median_top1_score']:.4f}) -> Enh={eu['empty_or_low_rate']:.1%} "
                f"(med={eu['median_top1_score']:.4f}, avg_hits={eu['avg_hits']})"
            )
        else:
            b = base_rep["by_category"][cat]
            e = enh_rep["by_category"][cat]
            print(
                f"{cat:<27} {b[f'recall@{k}']:>8.2%} {e[f'recall@{k}']:>8.2%} "
                f"{b[f'mrr@{k}']:>9.4f} {e[f'mrr@{k}']:>9.4f} {e['top1_contact_acc']:>9.2%}"
            )

    summary = {"baseline": base_rep, "enhanced": enh_rep}
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"\n已保存评测报告：{args.json_out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
