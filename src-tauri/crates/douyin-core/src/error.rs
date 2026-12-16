//! 核心错误定义：统一面向非技术用户的中文错误提示。

use thiserror::Error;

pub type Result<T> = std::result::Result<T, CoreError>;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("文件读写失败：{0}")]
    Io(#[from] std::io::Error),

    #[error("数据库操作失败：{0}")]
    Db(#[from] rusqlite::Error),

    #[error("YAML 解析或序列化失败：{0}")]
    Yaml(#[from] serde_yaml::Error),

    #[error("JSON 解析或序列化失败：{0}")]
    Json(#[from] serde_json::Error),

    #[error("配置错误：{0}")]
    Config(String),

    #[error("大模型调用失败：{0}")]
    Llm(String),

    #[error("向量模型错误：{0}")]
    Embedding(String),

    #[error("数据导入错误：{0}")]
    Import(String),

    #[error("Cookie 格式错误：{0}")]
    Cookie(String),

    #[error("技能文件错误：{0}")]
    Skill(String),

    #[error("采集器错误：{0}")]
    Collector(String),

    #[error("任务错误：{0}")]
    Task(String),

    #[error("操作已取消")]
    Cancelled,
}

impl CoreError {
    pub fn to_user_message(&self) -> String {
        self.to_string()
    }
}
