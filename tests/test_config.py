from core.config import AppConfig, load_config, save_config


def test_defaults_when_missing(paths):
    cfg = load_config(paths)
    assert cfg.chunk.max_chars == 400
    assert not cfg.is_ready


def test_roundtrip_keeps_chinese(paths):
    cfg = AppConfig()
    cfg.llm.api_key = "sk-test"
    cfg.owner_id = "我的ID"
    save_config(cfg, paths)
    loaded = load_config(paths)
    assert loaded.owner_id == "我的ID"
    assert loaded.is_ready
    assert "我的ID" in paths.config.read_text(encoding="utf-8")


def test_local_models_need_no_key(paths):
    cfg = AppConfig()
    assert cfg.embedding_ready and not cfg.llm_ready  # 默认本地 Embedding，大模型要 Key
    cfg.llm.base_url = "http://localhost:11434/v1"
    assert cfg.is_ready
    cfg.embedding.provider = "api"
    assert not cfg.embedding_ready


def test_saved_file_only_pins_changed_values(paths):
    cfg = AppConfig()
    cfg.chunk.gap_minutes = 60
    save_config(cfg, paths)
    text = paths.config.read_text(encoding="utf-8")
    assert "api_key" in text and "gap_minutes: 60" in text
    assert "max_chars" not in text and "batch_size" not in text  # 默认值不写死
    assert load_config(paths).chunk.gap_minutes == 60
