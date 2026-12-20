export interface ChangelogSection {
  tag: string
  title: string
  items: string[]
}

export interface ChangelogAnnouncement {
  id: string
  version: string
  date: string
  headline: string
  summary: string
  sections: ChangelogSection[]
}

export const APP_VERSION = '0.2.0'
export const CHANGELOG_STORAGE_KEY = 'qiyu_changelog_seen_id'
export const RELEASES_PAGE_URL = 'https://github.com/cin330/douyin_Agent/releases'

export const LATEST_ANNOUNCEMENT: ChangelogAnnouncement = {
  id: 'v0.2.0-douyin-emoji-avatar-gender-about',
  version: APP_VERSION,
  date: '2026-12-20',
  headline: '栖语 v0.2.0 重大更新公告',
  summary:
    '内置 451 张官方真实抖音表情全链路渲染、联系人真实头像与性别标注筛选、不断联/早晚安/续火花仪式感卡片、拾光未脱敏原版导出、单人离线 HTML/Markdown 档案导出、一键隐身展示与 DeepSeek 工具调用兼容修复。',
  sections: [
    {
      tag: '本次升级',
      title: '抖音真实表情、好友头像性别、离线档案导出与作者页',
      items: [
        '内置 451 张抖音官方真实表情（离线可用），覆盖高频表情榜（点击直达原话）、聊天档案、原话抽屉、拾光海报长图与 9:16 短片。',
        '接通本地好友真实头像自动回查与展示；支持采集自动识别与手动标注联系人性别（男/女），并在聊天档案按性别筛选。',
        '新增「不断联纪录 & 早晚安/续火花」抖音专属互动卡片、侧边栏一键「隐身展示」（Ctrl+Shift+H）以及单人聊天档案离线 HTML / Markdown 留念导出。',
        '放开拾光未脱敏原版导出（长图/拼图/逐张 PNG/9:16 短片均支持），修复 DeepSeek DSML 工具调用原始标记泄漏，并新增「关于作者（mytu）」页面。',
      ],
    },
    {
      tag: '视觉焕新',
      title: '弥散渐变毛玻璃 UI、点阵数字与全新交互趋势图',
      items: [
        '全新浅色/深色弥散渐变背景、半透明毛玻璃卡片与统一设计变量（tokens.css），侧边栏与页面/标签切换增加平滑过渡动效。',
        '记忆空间顶部指标与当月收发彩卡采用 5×7 点阵数字动效展示；消息趋势改用轻量 SVG 折线与柱状图，支持鼠标悬停预览与键盘方向键切换月份。',
      ],
    },
    {
      tag: '新增',
      title: '软件检查更新与版本公告',
      items: [
        '在「模型设置」新增「软件版本与更新」卡片，支持一键检查 GitHub Releases 新版本、查看更新日志并快速跳转安装包下载。',
        '支持随时重看本次版本更新公告；检查更新严格仅在手动点击时发起只读请求，不上传任何聊天或个人配置。',
      ],
    },
    {
      tag: '记忆空间',
      title: '全员 / 单人 / 自定义圈子统一筛选与范围化心象',
      items: [
        '顶部统一支持全员、单人与多人自定义圈子预设筛选，支持年份与自定义日期区间，热力图原话下钻与双边互动指标同步跟随当前范围。',
        '心象快照按「范围 × 年份」独立保存并保留「人工补充」；栖语 AI 选中单个联系人时自动融合其专属画像。',
      ],
    },
    {
      tag: '互动分析',
      title: '视频共鸣、关系生命周期、本地火花与那年今日',
      items: [
        '新增视频共鸣图谱、兴趣同频指数与主题搭子标签，支持按周/月查看关系生命周期曲线并点击转折点回看原话。',
        '新增本地火花（双方连续互动天数、深夜陪伴、双向回复速度）以及「那年今日 / 渐淡提醒」，可按需开启隐藏正文的隐私安全每日托盘通知。',
      ],
    },
    {
      tag: '时间记忆',
      title: '承诺与种草清单、事件摘要、双年度对比与记忆卡片',
      items: [
        '自动提取对话中的承诺、约定、种草与推荐清单，支持查看原话、标记完成或忽略，并在重复建库时保留已处理状态。',
        '检索支持「最近 / 这阵子 / 以前 / 刚认识」等时间偏置与事件摘要（Episode）；新增双年度变化对比及可审计、可启停的个人事实记忆卡片。',
      ],
    },
    {
      tag: '效率与分享',
      title: '随手帮回浮窗与六章年度记忆海报 PNG 导出',
      items: [
        '支持全局快捷键（默认 Ctrl+Alt+R，支持自定义与恢复默认）唤起置顶「随手帮回」浮窗，读取剪贴板推荐联系人并生成 3 条风格回复候选。',
        '「拾光」升级为六章年度记忆海报，支持深夜节律、双向天平、原文证据链、脱敏预览以及自选章节 PNG 长图导出。',
      ],
    },
    {
      tag: '开放与跨平台',
      title: '本地只读 MCP、多平台人物合并与精简验证准备',
      items: [
        'CLI 新增 `douyin-agent-rs mcp` 本地只读 MCP 服务，强制联系人白名单（空白名单不返回数据）与全程脱敏。',
        '导入器扩展微信、QQ、Telegram 原生 JSON 与 ChatLab 适配，支持将同一人在不同平台的会话合并/拆分并在原话抽屉标注平台来源。',
        '新增原生采集对拍检查（完整保留 Sidecar 回退）与 Candle INT8 量化加载/自动回退 FP32 验证能力。',
      ],
    },
  ],
}

export function shouldShowChangelog(): boolean {
  try {
    return localStorage.getItem(CHANGELOG_STORAGE_KEY) !== LATEST_ANNOUNCEMENT.id
  } catch {
    return false
  }
}

export function markChangelogSeen(): void {
  try {
    localStorage.setItem(CHANGELOG_STORAGE_KEY, LATEST_ANNOUNCEMENT.id)
  } catch {
    // 忽略受限存储环境错误
  }
}

export function formatBytesMb(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return ''
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}
