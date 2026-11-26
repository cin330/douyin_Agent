"""初始配置：大模型 Key、向量模型、隐私选项，以及「下一步该做什么」清单。"""
import streamlit as st

from core import ui
from core.config import save_config

# 只列出验证过的服务；其它 OpenAI 兼容服务选「其他」自己填
PRESETS = {
    "DeepSeek（推荐）": ("https://api.deepseek.com", "deepseek-flash"),
    "本地 Ollama（数据不出电脑）": ("http://localhost:11434/v1", ""),
    "其他 OpenAI 兼容服务": ("", ""),
}

paths = ui.paths()
cfg = ui.config()
info = ui.overview()

st.title("初始配置")

# ---------- 进度清单 ----------
steps = [
    ("填写大模型 API Key", cfg.llm_ready, "在下面填好并保存"),
    ("导入聊天记录", info["messages"] > 0, "去「导出与同步」扫码采集，或导入已有文件"),
    ("建立知识库", info["vectors"] > 0, "在「导出与同步」点「采集并建库」或「重新建库」"),
    ("生成个人画像", paths.profile.exists(), "去「我的记忆库」→「AI 眼中的你」"),
]
cols = st.columns(len(steps))
for col, (i, (label, done, hint)) in zip(cols, enumerate(steps, 1), strict=True):
    with col.container(border=True):
        st.markdown(f"{'✅' if done else '⬜'} **{i}. {label}**")
        st.caption("已完成" if done else hint)

# ---------- 大模型 ----------
st.subheader("大模型")
st.caption("用来回答问题、归类视频主题、生成画像。聊天内容发出前会把手机号、链接等隐私信息替换成占位符。")


def _current_preset() -> str:
    for name, (url, _) in PRESETS.items():
        if url and url == cfg.llm.base_url:
            return name
    return "其他 OpenAI 兼容服务"


def _apply_preset() -> None:
    url, model = PRESETS[st.session_state["preset"]]
    if url:
        st.session_state["base_url"] = url
    st.session_state["model"] = model


st.session_state.setdefault("preset", _current_preset())
st.session_state.setdefault("base_url", cfg.llm.base_url)
st.session_state.setdefault("model", cfg.llm.model)
st.selectbox("服务商", list(PRESETS), key="preset", on_change=_apply_preset)
c1, c2 = st.columns(2)
c1.text_input("接口地址（base_url）", key="base_url")
c2.text_input("模型名", key="model", help="DeepSeek 用 deepseek-flash；其它服务商请看它的文档")
api_key = st.text_input("API Key", value=cfg.llm.api_key, type="password",
                        help="只保存在本机 data/config.yaml，不会上传到任何地方")

# ---------- 向量模型 ----------
st.subheader("向量模型")
local = st.radio(
    "把聊天内容转成向量（用于按意思检索）",
    ["本地模型（推荐：免费，聊天内容不出电脑）", "在线 API（OpenAI 兼容的 embeddings 接口）"],
    index=0 if cfg.embedding.provider == "local" else 1,
)
if local.startswith("本地"):
    downloaded = paths.models.exists() and any(paths.models.iterdir())
    st.caption(f"模型 {cfg.embedding.local_model}，约 90MB，" + ("已下载。" if downloaded else "第一次建库时自动下载。"))
    emb_url, emb_model, emb_key = cfg.embedding.base_url, cfg.embedding.model, cfg.embedding.api_key
else:
    c1, c2 = st.columns(2)
    emb_url = c1.text_input("Embedding 接口地址", value=cfg.embedding.base_url)
    emb_model = c2.text_input("Embedding 模型名", value=cfg.embedding.model)
    emb_key = st.text_input("Embedding API Key", value=cfg.embedding.api_key, type="password")
    st.caption("⚠️ 换向量模型后需要重建知识库。")

# ---------- 隐私 ----------
st.subheader("隐私")
masking = st.toggle("发给大模型前脱敏（手机号、身份证、银行卡、邮箱、链接、微信号）", value=cfg.privacy.masking)
groups = st.toggle("把群聊也纳入知识库和画像", value=cfg.privacy.include_groups,
                   help="群聊噪音多，也涉及群里其他人的隐私，默认不纳入")


def _collect():
    new = cfg.model_copy(deep=True)
    new.llm.base_url = st.session_state["base_url"].strip()
    new.llm.model = st.session_state["model"].strip()
    new.llm.api_key = api_key.strip()
    new.embedding.provider = "local" if local.startswith("本地") else "api"
    new.embedding.base_url, new.embedding.model, new.embedding.api_key = emb_url.strip(), emb_model.strip(), emb_key.strip()
    new.privacy.masking, new.privacy.include_groups = masking, groups
    return new


c1, c2, _ = st.columns([1, 1, 4])
if c1.button("保存", type="primary", width="stretch"):
    save_config(_collect(), paths)
    st.toast("已保存")
    st.rerun()
if c2.button("测试连接", width="stretch"):
    from core.llm import LLMClient, LLMError

    new = _collect()
    if not new.llm.model:
        st.error("请先填写模型名")
    else:
        with st.spinner("正在连接……"):
            try:
                reply = LLMClient(new).chat([{"role": "user", "content": "只回复两个字：你好"}], max_tokens=10)
                st.success(f"连接成功，{new.llm.model} 回复：{reply.strip()}（记得点「保存」）")
            except LLMError as e:
                st.error(str(e))
