//! 异步任务调度与取消管理（基于 Tokio + `CancellationToken`）。

use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskProgressEvent {
    pub task_id: String,
    pub status: String, // "running" | "done" | "cancelled" | "error"
    pub step: String,
    pub progress: f64, // 0.0 ~ 100.0
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

#[derive(Default)]
struct Registry {
    /// 独占后台任务 ID（同步/导入/建库/画像同时只跑一个）
    exclusive_id: Option<String>,
    /// 所有可取消任务（含独占任务和流式问答任务）
    tokens: HashMap<String, CancellationToken>,
}

#[derive(Clone, Default)]
pub struct TaskManager {
    inner: Arc<Mutex<Registry>>,
}

impl TaskManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// 申请启动一个独占后台任务（若已有独占任务在运行则报错）。
    pub fn begin_exclusive(&self) -> Result<(String, CancellationToken)> {
        let mut reg = self
            .inner
            .lock()
            .map_err(|_| CoreError::Task("任务管理器锁异常".to_string()))?;
        if reg.exclusive_id.is_some() {
            return Err(CoreError::Task(
                "当前已有后台任务正在运行，请等待完成或先取消".to_string(),
            ));
        }
        let id = Uuid::new_v4().to_string();
        let token = CancellationToken::new();
        reg.exclusive_id = Some(id.clone());
        reg.tokens.insert(id.clone(), token.clone());
        Ok((id, token))
    }

    /// 申请启动一个可取消的非独占任务（例如流式对话）。
    pub fn begin_cancellable(&self) -> Result<(String, CancellationToken)> {
        let mut reg = self
            .inner
            .lock()
            .map_err(|_| CoreError::Task("任务管理器锁异常".to_string()))?;
        let id = Uuid::new_v4().to_string();
        let token = CancellationToken::new();
        reg.tokens.insert(id.clone(), token.clone());
        Ok((id, token))
    }

    /// 取消指定任务。
    pub fn cancel(&self, task_id: &str) -> bool {
        let Ok(reg) = self.inner.lock() else {
            return false;
        };
        if let Some(token) = reg.tokens.get(task_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// 取消所有活跃任务（如从系统托盘退出程序时统一发出取消信号）。
    pub fn cancel_all(&self) -> usize {
        let Ok(reg) = self.inner.lock() else {
            return 0;
        };
        let mut count = 0;
        for token in reg.tokens.values() {
            token.cancel();
            count += 1;
        }
        count
    }

    /// 当前是否存在正在运行的独占后台任务（采集 / 导入 / 建库 / 画像）。
    pub fn has_active_background_task(&self) -> bool {
        self.inner
            .lock()
            .map(|reg| reg.exclusive_id.is_some())
            .unwrap_or(false)
    }

    /// 任务结束清理句柄。
    pub fn finish(&self, task_id: &str) {
        if let Ok(mut reg) = self.inner.lock() {
            reg.tokens.remove(task_id);
            if reg.exclusive_id.as_deref() == Some(task_id) {
                reg.exclusive_id = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_task_tracks_active_state_and_cancels() {
        let tm = TaskManager::new();
        assert!(!tm.has_active_background_task());
        let (id, tok) = tm.begin_exclusive().unwrap();
        assert!(tm.has_active_background_task());
        assert!(tm.begin_exclusive().is_err());
        assert!(tm.cancel(&id));
        assert!(tok.is_cancelled());
        tm.finish(&id);
        assert!(!tm.has_active_background_task());

        let (id2, tok2) = tm.begin_cancellable().unwrap();
        let (id3, tok3) = tm.begin_exclusive().unwrap();
        assert_eq!(tm.cancel_all(), 2);
        assert!(tok2.is_cancelled());
        assert!(tok3.is_cancelled());
        tm.finish(&id2);
        tm.finish(&id3);
    }
}
