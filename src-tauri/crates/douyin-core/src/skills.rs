//! 回答技能解析与路由（复用 `prompts/skills/*.md` 并支持 `data/skills/*.md` 同名覆盖）。

use crate::config::Paths;
use crate::error::{CoreError, Result};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_yaml::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn frontmatter_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)\A---[ \t]*\n(.*?)\n---[ \t]*(?:\n|\z)").unwrap())
}

fn regex_meta_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\\^$()|\[\]]").unwrap())
}

#[derive(Debug, Clone)]
pub struct Skill {
    pub key: String,
    pub name: String,
    pub description: String,
    pub body: String,
    pub always: bool,
    pub trigger_patterns: Vec<String>,
    patterns: Vec<Regex>,
    pub search: bool,
    pub order: i32,
    pub enabled: bool,
    pub custom: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillInfo {
    pub key: String,
    pub name: String,
    pub description: String,
    pub always: bool,
    pub search: bool,
    pub enabled: bool,
    pub custom: bool,
    pub when: String,
}

impl Skill {
    pub fn matches(&self, question: &str) -> bool {
        self.always || self.patterns.iter().any(|p| p.is_match(question))
    }

    pub fn when(&self) -> String {
        if self.always {
            return "每次回答".to_string();
        }
        let words: Vec<&str> = self
            .trigger_patterns
            .iter()
            .take(6)
            .map(String::as_str)
            .collect();
        if words.iter().any(|w| regex_meta_re().is_match(w)) {
            "问题符合特定句式时".to_string()
        } else {
            format!("问题里提到「{}」等时", words.join("」「"))
        }
    }

    pub fn info(&self) -> SkillInfo {
        SkillInfo {
            key: self.key.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            always: self.always,
            search: self.search,
            enabled: self.enabled,
            custom: self.custom,
            when: self.when(),
        }
    }
}

fn compile_trigger(trigger: &str) -> Regex {
    RegexBuilder::new(trigger)
        .case_insensitive(true)
        .build()
        .unwrap_or_else(|_| {
            RegexBuilder::new(&regex::escape(trigger))
                .case_insensitive(true)
                .build()
                .unwrap()
        })
}

pub fn parse_skill(path: &Path, custom: bool) -> Result<Skill> {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown.md");
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    let raw = fs::read_to_string(path)?;
    let text = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(&raw)
        .replace("\r\n", "\n");
    let caps = frontmatter_re().captures(&text).ok_or_else(|| {
        CoreError::Skill(format!("{}：开头缺少 --- 包起来的 YAML 头", fname))
    })?;
    let yaml_str = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let full_end = caps.get(0).map(|m| m.end()).unwrap_or(0);

    let meta_val: Value = serde_yaml::from_str(yaml_str).map_err(|e| {
        let first_line = e.to_string().lines().next().unwrap_or("").to_string();
        CoreError::Skill(format!("{}：YAML 头格式不对（{}）", fname, first_line))
    })?;
    let meta = match meta_val {
        Value::Null => serde_yaml::Mapping::new(),
        Value::Mapping(m) => m,
        _ => {
            return Err(CoreError::Skill(format!(
                "{}：YAML 头应该是「键: 值」的形式",
                fname
            )))
        }
    };

    let body = text[full_end..].trim().to_string();
    if body.is_empty() {
        return Err(CoreError::Skill(format!("{}：正文是空的", fname)));
    }

    let get_key = |k: &str| meta.get(Value::String(k.to_string()));
    let always = get_key("always").and_then(Value::as_bool).unwrap_or(false);
    let triggers: Vec<String> = match get_key("triggers") {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.clone()],
        Some(Value::Sequence(seq)) => seq
            .iter()
            .filter_map(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    if !always && triggers.is_empty() {
        return Err(CoreError::Skill(format!(
            "{}：既不是 always: true，也没有写 triggers，永远不会被用到",
            fname
        )));
    }

    let name = get_key("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| stem.clone());
    let description = get_key("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let search = get_key("search").and_then(Value::as_bool).unwrap_or(true);
    let order = get_key("order").and_then(Value::as_i64).unwrap_or(50) as i32;
    let enabled = get_key("enabled").and_then(Value::as_bool).unwrap_or(true);
    let patterns = triggers.iter().map(|t| compile_trigger(t)).collect();

    Ok(Skill {
        key: stem,
        name,
        description,
        body,
        always,
        trigger_patterns: triggers,
        patterns,
        search,
        order,
        enabled,
        custom,
    })
}

fn list_skill_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension().and_then(|s| s.to_str()) == Some("md")
                && p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|name| !name.starts_with('_') && !name.eq_ignore_ascii_case("readme.md"))
        })
        .collect();
    files.sort();
    files
}

/// 加载内置技能 + 用户自定义技能（同名覆盖内置），按 `(order, key)` 排序。
pub fn load_skills(paths: &Paths, mut errors: Option<&mut Vec<String>>) -> Vec<Skill> {
    let mut found: HashMap<String, Skill> = HashMap::new();
    for (folder, custom) in [
        (paths.builtin_skills_dir(), false),
        (paths.skills(), true),
    ] {
        for file in list_skill_files(&folder) {
            match parse_skill(&file, custom) {
                Ok(skill) => {
                    found.insert(skill.key.clone(), skill);
                }
                Err(e) => {
                    if let Some(errs) = errors.as_deref_mut() {
                        errs.push(e.to_string());
                    }
                }
            }
        }
    }
    let mut list: Vec<Skill> = found.into_values().collect();
    list.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.key.cmp(&b.key)));
    list
}

pub fn select_skills<'a>(
    skills: &'a [Skill],
    question: &str,
    disabled: &[String],
) -> Vec<&'a Skill> {
    skills
        .iter()
        .filter(|s| s.enabled && !disabled.contains(&s.key) && s.matches(question))
        .collect()
}

pub fn render_skills(skills: &[&Skill]) -> String {
    if skills.is_empty() {
        return "（没有启用回答技能，按常规方式回答即可）".to_string();
    }
    skills
        .iter()
        .map(|s| s.body.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn custom_skill_overrides_builtin() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(root.join("prompts/skills")).unwrap();
        fs::create_dir_all(data.join("skills")).unwrap();

        fs::write(
            root.join("prompts/skills/tone.md"),
            "---\nname: 语气\nalways: true\norder: 10\n---\n内置语气",
        )
        .unwrap();
        fs::write(
            data.join("skills/tone.md"),
            "---\nname: 自定义语气\nalways: true\norder: 10\n---\n自定义正文",
        )
        .unwrap();

        let paths = Paths::new(&data, &root);
        let skills = load_skills(&paths, None);
        assert_eq!(skills.len(), 1);
        assert!(skills[0].custom);
        assert_eq!(skills[0].body, "自定义正文");
    }
}
