//! 全局共享桌面状态：路径解析、Candle 向量模型缓存与异步任务调度器。

use douyin_core::config::{load_config, AppConfig, Paths};
use douyin_core::embedder::{create_embedder, Embedder};
use douyin_core::tasks::TaskManager;
use std::sync::{Arc, Mutex};

pub struct AppState {
    pub paths: Paths,
    pub tasks: TaskManager,
    embedder: Mutex<Option<(String, Arc<dyn Embedder>)>>,
}

impl AppState {
    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            tasks: TaskManager::new(),
            embedder: Mutex::new(None),
        }
    }

    pub fn resolve() -> Self {
        Self::new(Paths::resolve())
    }

    /// 复用已加载的 Embedder 实例，配置变更时自动重建。
    pub fn get_embedder(&self, cfg: &AppConfig) -> Arc<dyn Embedder> {
        let key = format!(
            "{}:{}:{}:{}",
            cfg.embedding.provider,
            cfg.embedding.local_model,
            cfg.embedding.model_dir.as_deref().unwrap_or(""),
            cfg.embedding.model
        );
        if let Ok(mut guard) = self.embedder.lock() {
            if let Some((k, emb)) = guard.as_ref() {
                if k == &key {
                    return Arc::clone(emb);
                }
            }
            let emb = create_embedder(cfg, &self.paths);
            *guard = Some((key, Arc::clone(&emb)));
            return emb;
        }
        create_embedder(cfg, &self.paths)
    }

    pub fn load_config(&self) -> Result<AppConfig, String> {
        load_config(&self.paths).map_err(|e| e.to_user_message())
    }
}
