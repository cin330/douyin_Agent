"""初始配置：大模型 Key、向量模型、隐私选项，以及「下一步该做什么」清单。"""
import streamlit as st

from core import ui
from core.config import save_config
from core.providers import CUSTOM, CUSTOM_NOTE, PRESETS, candidates, normalize_base_url, preset_for

# 几家主流厂商做成预设；其它服务（包括中转站）选「其他」自己填，见 core/providers.py
NAMES = [p.name for p in PRESETS] + [CUSTOM]
# 对方不支持、已自动绕过的参数（LLMClient.dropped）
DROPPED = {"response_format": "JSON 模式", "extra_body": "思考模式开关", "temperature": "temperature 参数",
           "max_tokens": "max_tokens 参数"}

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


def _preset():
    return next((p for p in PRESETS if p.name == st.session_state["preset"]), None)


def _apply_preset() -> None:
    p = _preset()  # 「其他」：清空，让用户填中转站或别家的地址
    st.session_state["base_url"], st.session_state["model"] = (p.base_url, p.model) if p else ("", "")
    st.session_state.pop("models", None)


def _pick_model() -> None:
    if st.session_state.get("model_pick"):
        st.session_state["model"] = st.session_state["model_pick"]


def _llm_cfg():
    new = cfg.model_copy(deep=True)
    new.llm.base_url = normalize_base_url(st.session_state["base_url"])
    new.llm.model = st.session_state["model"].strip()
    new.llm.api_key = st.session_state["api_key"].strip()
    return new


def _test_connection(new) -> str:
    """按 JSON 格式问一句（建库和画像要用 JSON），顺带看出对方不支持哪些参数；只写了域名的地址 404 时试加 /v1。

    成功返回提示文字，失败抛 LLMError。
    """
    import openai

    from core.llm import LLMClient, LLMError

    urls = candidates(new.llm.base_url)
    for i, url in enumerate(urls):
        new.llm.base_url = url
        client = LLMClient(new)
        try:
            client.chat_json([{"role": "user", "content": '只回复这段 JSON，不要任何别的文字：{"ok": true}'}])
        except LLMError as e:
            if i + 1 < len(urls) and isinstance(e.__cause__, openai.NotFoundError):
                continue
            raise
        break
    note = f"连接成功，{new.llm.model} 能正常回答"
    if url != normalize_base_url(st.session_state["base_url"]):
        st.session_state["fixed_base_url"] = url
        note += f"；接口地址已自动改成 {url}"
    if client.dropped:
        note += f"（这家不支持{'、'.join(DROPPED[k] for k in sorted(client.dropped))}，程序会自动绕过）"
    return note + "。记得点「保存」"


@st.fragment  # 填表、切换选项、获取模型列表、测试连接都只重跑表单这一块；保存后再整页刷新（进度清单、侧边栏要更新）
def config_form() -> None:
    # ---------- 大模型 ----------
    st.subheader("大模型")
    st.caption("用来回答问题、归类视频主题、生成画像。聊天内容发出前会把手机号、链接等隐私信息替换成占位符。")
    # 获取模型列表、测试连接时自动纠正过的地址：输入框画出来之前才能改它的值，所以存下来、刷新一次再填
    if (fixed_url := st.session_state.pop("fixed_base_url", None)) is not None:
        st.session_state["base_url"] = fixed_url
    current = preset_for(cfg.llm.base_url)
    st.session_state.setdefault("preset", current.name if current else CUSTOM)
    st.session_state.setdefault("base_url", cfg.llm.base_url)
    st.session_state.setdefault("model", cfg.llm.model)
    st.session_state.setdefault("api_key", cfg.llm.api_key)
    st.selectbox("服务商", NAMES, key="preset", on_change=_apply_preset)
    if p := _preset():
        st.caption((f"{p.note}。" if p.note else "") + f"Key 在 [{p.site}]({p.site}) 申请。")
    else:
        st.caption(CUSTOM_NOTE)
    c1, c2 = st.columns(2)
    c1.text_input("接口地址（base_url）", key="base_url", placeholder="https://example.com/v1")
    c2.text_input("模型名", key="model", placeholder="可以点「获取模型列表」挑一个")
    st.text_input("API Key", key="api_key", type="password", help="只保存在本机 data/config.yaml，不会上传到任何地方")

    if st.button("获取模型列表", disabled=not st.session_state["base_url"].strip()):
        from core.llm import LLMError
        from core.providers import find_models

        with st.spinner("正在获取……"):
            try:
                url, models = find_models(st.session_state["base_url"], st.session_state["api_key"].strip())
            except LLMError as e:
                st.session_state.pop("models", None)
                st.error(str(e))
            else:
                st.session_state["models"] = models
                note = f"找到 {len(models)} 个模型，在下面选一个"
                if url != normalize_base_url(st.session_state["base_url"]):
                    st.session_state["fixed_base_url"] = url
                    note += f"；接口地址已自动改成 {url}"
                st.session_state["models_note"] = note
                st.rerun()
    if note := st.session_state.pop("models_note", None):
        st.success(note)
    if models := st.session_state.get("models"):
        st.selectbox(f"从列表里选模型（共 {len(models)} 个，可以输入文字搜索）", models, index=None, key="model_pick",
                     on_change=_pick_model, placeholder="选好会自动填进上面的「模型名」")
    with st.expander("高级"):
        concurrency = st.number_input(
            "同时请求数", min_value=1, max_value=16, value=cfg.llm.max_concurrency,
            help="建库归类视频、生成画像时同时发几个请求。用中转站或免费额度时如果报「请求太频繁」，就调小")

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
        new = _llm_cfg()
        new.llm.max_concurrency = int(concurrency)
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
        from core.llm import LLMError

        new = _collect()
        if not new.llm.model:
            st.error("请先填写模型名，或点「获取模型列表」挑一个")
        else:
            with st.spinner("正在连接……"):
                try:
                    st.session_state["test_note"] = _test_connection(new)
                except LLMError as e:
                    st.error(str(e))
                else:
                    st.rerun()
    if note := st.session_state.pop("test_note", None):
        st.success(note)


config_form()
