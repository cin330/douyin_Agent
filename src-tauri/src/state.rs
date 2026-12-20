//! 全局共享桌面状态：动态可切换数据路径、应用锁状态、Candle 向量模型缓存与异步任务调度器。

use douyin_core::config::{load_config, AppConfig, Paths};
use douyin_core::embedder::{create_embedder, Embedder};
use douyin_core::interactions::DailyNotificationPayload;
use douyin_core::security;
use douyin_core::tasks::TaskManager;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

pub struct AppState {
    paths: RwLock<Paths>,
    pub tasks: TaskManager,
    embedder: Mutex<Option<(String, Arc<dyn Embedder>)>>,
    pending_daily_reminder: Mutex<Option<DailyNotificationPayload>>,
    locked: AtomicBool,
}

impl AppState {
    pub fn new(paths: Paths) -> Self {
        let configured = security::is_app_lock_configured(&paths);
        let _ = security::write_lock_state(&paths, configured);
        Self {
            paths: RwLock::new(paths),
            tasks: TaskManager::new(),
            embedder: Mutex::new(None),
            pending_daily_reminder: Mutex::new(None),
            locked: AtomicBool::new(configured),
        }
    }

    pub fn resolve() -> Self {
        Self::new(Paths::resolve())
    }

    /// 获取当前生效的数据目录路径快照。
    pub fn paths(&self) -> Paths {
        self.paths
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    /// 运行时切换生效的数据目录，并自动释放旧目录关联的向量模型缓存与刷新锁状态。
    pub fn set_paths(&self, new_paths: Paths) {
        self.unload_embedder();
        if let Ok(mut guard) = self.embedder.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.paths.write() {
            *guard = new_paths.clone();
        }
        let configured = security::is_app_lock_configured(&new_paths);
        // 切换至新数据目录时：若新目录未配置应用锁则保持解锁，否则同步锁定标记
        if !configured {
            self.set_locked(false);
        } else {
            let _ = security::write_lock_state(&new_paths, self.is_locked());
        }
    }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::SeqCst)
    }

    pub fn set_locked(&self, locked: bool) {
        let paths = self.paths();
        let effective = locked && security::is_app_lock_configured(&paths);
        self.locked.store(effective, Ordering::SeqCst);
        let _ = security::write_lock_state(&paths, effective);
    }

    /// 所有敏感数据 IPC 命令入口守卫：锁定时拒绝访问。
    pub fn ensure_unlocked(&self) -> Result<(), String> {
        if self.is_locked() {
            return Err("应用已锁定，请先解锁后再访问数据".to_string());
        }
        Ok(())
    }

    /// 复用已加载的 Embedder 实例，配置或数据目录变更时自动重建。
    pub fn get_embedder(&self, cfg: &AppConfig) -> Arc<dyn Embedder> {
        let paths = self.paths();
        let key = format!(
            "{}:{}:{}:{}:{}:{}:{}",
            paths.data.display(),
            cfg.embedding.provider,
            cfg.embedding.local_model,
            cfg.embedding.model_dir.as_deref().unwrap_or(""),
            cfg.embedding.model,
            cfg.network.mode,
            cfg.network.proxy_url,
        );
        if let Ok(mut guard) = self.embedder.lock() {
            if let Some((k, emb)) = guard.as_ref() {
                if k == &key {
                    return Arc::clone(emb);
                }
            }
            let emb = create_embedder(cfg, &paths);
            *guard = Some((key, Arc::clone(&emb)));
            return emb;
        }
        create_embedder(cfg, &paths)
    }

    /// 按 `embedding.idle_timeout_secs` 检查并释放空闲本地向量模型权重内存（后台建库期间跳过）。
    pub fn evict_idle_embedder(&self) -> bool {
        if self.tasks.has_active_background_task() {
            return false;
        }
        let paths = self.paths();
        let timeout_secs = load_config(&paths)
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
        let paths = self.paths();
        load_config(&paths).map_err(|e| e.to_user_message())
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
