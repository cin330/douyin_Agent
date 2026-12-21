export interface DisclaimerClause {
  title: string
  body: string
}

export const DISCLAIMER_VERSION = '2026-12-21-v1'
export const DISCLAIMER_STORAGE_KEY = 'qiyu_disclaimer_accepted_ver'
export const DISCLAIMER_TITLE = '栖语 · 使用协议、免费声明与免责声明'
export const FREE_WARNING_TEXT =
  '本软件基于 MIT 协议 100% 永久免费开源，从未在任何平台售卖或授权付费分发。凡是向您收费、倒卖安装包、付费加群或收费代装的都是骗子！如花钱获取请立即申请退款并举报。唯一官方免费地址：https://github.com/cin330/douyin_Agent'

export const DISCLAIMER_CLAUSES: DisclaimerClause[] = [
  {
    title: '一、项目性质与非官方声明',
    body: '本软件为个人发起的开源学习与本地数据整理工具，与字节跳动、抖音、微信、QQ、Telegram 及任何第三方平台均无隶属、授权或合作关系。相关品牌商标与表情资源权益归原权利人所有。',
  },
  {
    title: '二、合法使用边界与禁止行为',
    body: '您仅可将本软件用于整理本人合法登录并拥有访问权限的个人聊天记录。严禁未经授权抓取、窥探、传播他人隐私，严禁用于违法违规、灰黑产营销、骚扰或倒卖。一切违规使用后果由使用者本人独立承担。',
  },
  {
    title: '三、账号安全与平台规则风险自负',
    body: '任何登录、消息拉取、语音转写或定时同步操作均可能触发目标平台风控、限流、验证码拦截或账号受限。使用相关功能即表示您充分知悉并自愿承担全部账号风险，作者不对任何账号异常承担责任。',
  },
  {
    title: '四、本地数据保管与分享脱敏责任',
    body: '所有聊天记录、照片、头像、索引和密钥仅保存在您的本机，作者无法访问或远程恢复。若您主动关闭脱敏预览导出原版海报/短片，或导出离线 HTML / Markdown 档案，请仅限本机私密留念；因自行分享转发导致的隐私泄露由您自行负责。',
  },
  {
    title: '五、第三方大模型与 AI 回复免责',
    body: '若您自行配置第三方大模型 API、代理或加速镜像，相关费用、合规与隐私责任受对应服务商条款约束。AI 助手生成的心象、分析与回复建议仅供参考娱乐，不构成法律、医疗、心理或财务依据。',
  },
  {
    title: '六、MIT 开源许可与责任豁免（AS IS）',
    body: '本软件基于 MIT License 按「现状（AS IS）」免费提供，不附带任何明示或默示担保。在法律允许的最大范围内，作者 mytu 及贡献者不对因使用或无法使用本软件导致的任何直接或间接损失承担责任。',
  },
  {
    title: '七、侵权通知与联系反馈',
    body: '如涉及合法权益反馈或合规沟通，请通过官方联系邮箱 qi_yu@immytu.shop 或 GitHub Issues 联系作者，核实后将第一时间配合处理。',
  },
]

export function isDisclaimerAccepted(): boolean {
  try {
    return localStorage.getItem(DISCLAIMER_STORAGE_KEY) === DISCLAIMER_VERSION
  } catch {
    return false
  }
}

export function shouldShowDisclaimer(): boolean {
  return !isDisclaimerAccepted()
}

export function acceptDisclaimer(): void {
  try {
    localStorage.setItem(DISCLAIMER_STORAGE_KEY, DISCLAIMER_VERSION)
  } catch {
    // 忽略受限环境下的存储异常
  }
}
