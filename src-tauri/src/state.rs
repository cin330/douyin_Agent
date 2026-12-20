//! 全局共享桌面状态：路径解析、Candle 向量模型缓存（支持空闲自动释放）与异步任务调度器。

use douyin_core::config::{load_config, AppConfig, Paths};
use douyin_core::embedder::{create_embedder, Embedder};
use douyin_core::interactions::DailyNotificationPayload;
use douyin_core::tasks::TaskManager;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct AppState {
    pub paths: Paths,
    pub tasks: TaskManager,
    embedder: Mutex<Option<(String, Arc<dyn Embedder>)>>,
    pending_daily_reminder: Mutex<Option<DailyNotificationPayload>>,
}

impl AppState {
    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            tasks: TaskManager::new(),
            embedder: Mutex::new(None),
            pending_daily_reminder: Mutex::new(None),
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

    /// 按 `embedding.idle_timeout_secs` 检查并释放空闲本地向量模型权重内存（后台建库期间跳过）。
    pub fn evict_idle_embedder(&self) -> bool {
        if self.tasks.has_active_background_task() {
            return false;
        }
        let timeout_secs = load_config(&self.paths)
            .map(|c| c.embedding.idle_timeout_secs)
            .unwrap_or(300);
        if timeout_secs == 0 {
            return false;
        }
        let emb = self
            .embedder
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(_, e)| Arc::clone(e)));
        emb.is_some_and(|e| e.unload_if_idle(Duration::from_secs(timeout_secs)))
    }

    /// 立即释放当前驻留的本地向量模型权重。
    pub fn unload_embedder(&self) -> bool {
        let emb = self
            .embedder
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(_, e)| Arc::clone(e)));
        emb.is_some_and(|e| e.unload())
    }

    pub fn load_config(&self) -> Result<AppConfig, String> {
        load_config(&self.paths).map_err(|e| e.to_user_message())
    }

    pub fn set_daily_reminder(&self, payload: DailyNotificationPayload) {
        if let Ok(mut guard) = self.pending_daily_reminder.lock() {
            *guard = Some(payload);
        }
    }

    pub fn take_daily_reminder(&self) -> Option<DailyNotificationPayload> {
        self.pending_daily_reminder
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    pub fn peek_daily_reminder(&self) -> Option<DailyNotificationPayload> {
        self.pending_daily_reminder
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }
}
