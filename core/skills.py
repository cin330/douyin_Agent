"""回答技能：约束问答 AI 怎么说话、怎么用资料的提示词模块。

内置技能在 prompts/skills/*.md；用户自己写的放 data/skills/*.md，和内置技能同名（文件名相同）就覆盖它，
写 `enabled: false` 可以整个关掉。文件格式（YAML 头 + 正文，正文原样拼进问答的 system prompt）：

    ---
    name: 先接住情绪                 # 界面上显示的名字
    description: 一句话说明这个技能管什么
    always: false                    # true：每次回答都用
    triggers: [难过, 伤心, 想你了]    # 问题里出现这些词（正则，不区分大小写）时才用
    search: true                     # false：用到这个技能时不翻聊天记录（闲聊）
    order: 30                        # 拼接顺序，小的在前
    ---
    ## 先接住情绪
    - ……

文件名以 `_` 开头或叫 README.md 的不算技能。
"""
from __future__ import annotations

import re
from dataclasses import dataclass, field
from pathlib import Path

import yaml

from core.config import ROOT_DIR, Paths

BUILTIN_DIR = ROOT_DIR / "prompts" / "skills"
_FRONT_RE = re.compile(r"\A---[ \t]*\n(.*?)\n---[ \t]*(?:\n|\Z)", re.S)


class SkillError(ValueError):
    pass


@dataclass(frozen=True)
class Skill:
    key: str  # 文件名（不带 .md），关技能时按它记
    name: str
    description: str
    body: str
    always: bool = False
    patterns: tuple[re.Pattern, ...] = field(default=(), compare=False)
    search: bool = True
    order: int = 50
    enabled: bool = True
    custom: bool = False  # 来自 data/skills/

    def matches(self, question: str) -> bool:
        return self.always or any(p.search(question) for p in self.patterns)

    @property
    def when(self) -> str:
        """给界面看的触发条件。"""
        if self.always:
            return "每次回答"
        words = [p.pattern for p in self.patterns[:6]]
        if any(re.search(r"[\\^$()|\[\]]", w) for w in words):
            return "问题符合特定句式时"
        return "问题里提到「" + "」「".join(words) + "」等时"


def _compile(trigger: str) -> re.Pattern:
    try:
        return re.compile(trigger, re.IGNORECASE)
    except re.error:  # 用户写的不是合法正则，就当普通文字匹配
        return re.compile(re.escape(trigger), re.IGNORECASE)


def parse(path: Path, custom: bool = False) -> Skill:
    # utf-8-sig：Windows 记事本保存的文件可能带 BOM
    text = path.read_text(encoding="utf-8-sig").replace("\r\n", "\n")
    m = _FRONT_RE.match(text)
    if not m:
        raise SkillError(f"{path.name}：开头缺少 --- 包起来的 YAML 头")
    try:
        meta = yaml.safe_load(m.group(1)) or {}
    except yaml.YAMLError as e:
        raise SkillError(f"{path.name}：YAML 头格式不对（{str(e).splitlines()[0]}）") from None
    if not isinstance(meta, dict):
        raise SkillError(f"{path.name}：YAML 头应该是「键: 值」的形式")
    body = text[m.end():].strip()
    triggers = meta.get("triggers") or []
    if isinstance(triggers, str):
        triggers = [triggers]
    always = bool(meta.get("always", False))
    if not body:
        raise SkillError(f"{path.name}：正文是空的")
    if not always and not triggers:
        raise SkillError(f"{path.name}：既不是 always: true，也没有写 triggers，永远不会被用到")
    return Skill(
        key=path.stem,
        name=str(meta.get("name") or path.stem),
        description=str(meta.get("description") or ""),
        body=body,
        always=always,
        patterns=tuple(_compile(str(t)) for t in triggers if str(t).strip()),
        search=bool(meta.get("search", True)),
        order=int(meta.get("order", 50)),
        enabled=bool(meta.get("enabled", True)),
        custom=custom,
    )


def _files(folder: Path) -> list[Path]:
    if not folder.is_dir():
        return []
    return sorted(p for p in folder.glob("*.md") if not p.name.startswith("_") and p.name.lower() != "readme.md")


def load_skills(paths: Paths, errors: list[str] | None = None) -> list[Skill]:
    """内置 + 用户自定义（同名覆盖内置）。格式有问题的文件跳过，原因写进 errors。"""
    found: dict[str, Skill] = {}
    for folder, custom in ((BUILTIN_DIR, False), (paths.skills, True)):
        for path in _files(folder):
            try:
                found[path.stem] = parse(path, custom)
            except (SkillError, ValueError, OSError) as e:
                if errors is not None:
                    errors.append(str(e) if isinstance(e, SkillError) else f"{path.name}：{e}")
    return sorted(found.values(), key=lambda s: (s.order, s.key))


def select(skills: list[Skill], question: str, disabled: list[str] | tuple[str, ...] = ()) -> list[Skill]:
    return [s for s in skills if s.enabled and s.key not in disabled and s.matches(question)]


def render(skills: list[Skill]) -> str:
    return "\n\n".join(s.body for s in skills) or "（没有启用回答技能，按常规方式回答即可）"
