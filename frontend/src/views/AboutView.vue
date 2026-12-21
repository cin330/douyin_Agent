<script setup lang="ts">
import { ref } from 'vue'
import {
  Code2,
  Globe,
  Mail,
  Copy,
  Check,
  ExternalLink,
  Bug,
  ShieldCheck,
  Sparkles,
  RefreshCw,
  ScrollText,
  Heart,
  ShieldAlert,
  Scale,
} from '@lucide/vue'
import { bridge, demo, type UpdateCheckResult } from '../api/bridge'
import { useApp, failure } from '../stores/app'
import { APP_VERSION } from '../changelog'
import { FREE_WARNING_TEXT } from '../disclaimer'
import RichEmojiText from '../components/RichEmojiText.vue'
import MarkdownStream from '../components/MarkdownStream.vue'

const AUTHOR_NAME = 'mytu'
const GITHUB_PROFILE = 'https://github.com/cin330'
const GITHUB_REPO = 'https://github.com/cin330/douyin_Agent'
const GITHUB_ISSUES = 'https://github.com/cin330/douyin_Agent/issues/new'
const AUTHOR_EMAIL = 'qi_yu@immytu.shop'

const app = useApp()
const copied = ref(false)
const checking = ref(false)
const updateInfo = ref<UpdateCheckResult | null>(null)

async function openExternal(url: string) {
  try {
    if (demo) {
      window.open(url, '_blank', 'noopener,noreferrer')
      return
    }
    await bridge.openReleaseUrl(url)
  } catch (e) {
    app.toast(failure(e))
  }
}

async function copyEmail() {
  try {
    await navigator.clipboard.writeText(AUTHOR_EMAIL)
    copied.value = true
    app.toast('已复制作者邮箱：' + AUTHOR_EMAIL)
    window.setTimeout(() => (copied.value = false), 2200)
  } catch {
    app.toast('复制失败，请手动复制：' + AUTHOR_EMAIL)
  }
}

async function checkUpdates() {
  checking.value = true
  try {
    const res = await bridge.checkUpdate()
    updateInfo.value = res
    if (res.hasUpdate) {
      app.toast(`发现新版本 v${res.latestVersion}，点击下方按钮可前往下载`)
    } else {
      app.toast(`当前已是最新版本 v${res.currentVersion}`)
    }
  } catch (e) {
    app.toast(failure(e))
  } finally {
    checking.value = false
  }
}

const stackTags = [
  'Tauri v2',
  'Rust · douyin-core',
  'Vue 3 + TypeScript',
  'Candle 本地向量模型',
  'SQLite FTS5',
  'WebCodecs + WebAudio',
  'ChatLab 开放格式',
]
</script>

<template>
  <header class="between wrap">
    <div>
      <h1>关于与作者</h1>
      <p class="subtitle">把散落在抖音私信里的记忆，安静、安全地留在本机。</p>
    </div>
    <span class="version-pill">栖语 v{{ APP_VERSION }}</span>
  </header>

  <section class="panel free-banner" role="note">
    <div class="row free-banner-head">
      <ShieldAlert />
      <strong>永久完全免费声明 · 付费的都是骗子</strong>
    </div>
    <p>{{ FREE_WARNING_TEXT }}</p>
  </section>

  <div class="about-grid">
    <section class="panel author-card stack">
      <div class="author-head">
        <div class="author-badge" aria-hidden="true">
          <img src="/icon-192.png" alt="栖语图标" />
        </div>
        <div class="stack tight">
          <div class="row wrap">
            <h2>{{ AUTHOR_NAME }}</h2>
            <span class="role-tag">栖语 · 作者与维护者</span>
          </div>
          <p class="bio">
            热爱打磨本地优先的个人记忆工具与桌面端体验。希望「栖语」能帮你把那些早安晚安、续火花与深夜长谈，变成随时可回味、永远属于你自己的数字档案
            <RichEmojiText text="[比心][续火花]" />
          </p>
        </div>
      </div>

      <div class="contact-list">
        <div class="contact-item">
          <div class="row">
            <Code2 class="item-icon" />
            <div>
              <strong>GitHub 项目仓库</strong>
              <small>{{ GITHUB_REPO }}</small>
            </div>
          </div>
          <button type="button" class="primary" @click="openExternal(GITHUB_REPO)">
            <ExternalLink />打开仓库
          </button>
        </div>

        <div class="contact-item">
          <div class="row">
            <Globe class="item-icon" />
            <div>
              <strong>作者 GitHub 主页</strong>
              <small>{{ GITHUB_PROFILE }}</small>
            </div>
          </div>
          <button type="button" @click="openExternal(GITHUB_PROFILE)">
            <ExternalLink />访问主页
          </button>
        </div>

        <div class="contact-item">
          <div class="row">
            <Mail class="item-icon" />
            <div>
              <strong>联系邮箱</strong>
              <small>{{ AUTHOR_EMAIL }}</small>
            </div>
          </div>
          <div class="row">
            <button type="button" @click="copyEmail">
              <component :is="copied ? Check : Copy" />{{ copied ? '已复制' : '一键复制' }}
            </button>
            <a class="mail-link" :href="'mailto:' + AUTHOR_EMAIL">发邮件</a>
          </div>
        </div>

        <div class="contact-item">
          <div class="row">
            <Bug class="item-icon" />
            <div>
              <strong>问题反馈与功能建议</strong>
              <small>遇到 Bug 或有新想法？欢迎在 GitHub 提 Issue 交流</small>
            </div>
          </div>
          <button type="button" @click="openExternal(GITHUB_ISSUES)">
            <ExternalLink />提建议 / 报 Bug
          </button>
        </div>
      </div>
    </section>

    <div class="stack side-cards">
      <section class="panel stack">
        <div class="between wrap">
          <h2 class="row"><Sparkles class="item-icon" />版本与更新</h2>
          <small>v{{ APP_VERSION }}</small>
        </div>
        <p class="muted">
          当前运行版本为 <b>栖语 v{{ APP_VERSION }}</b>（桌面离线版），支持一键检查 GitHub Releases 更新与查阅更新公告。
        </p>
        <div class="row wrap">
          <button type="button" class="primary" :disabled="checking" @click="checkUpdates">
            <RefreshCw :class="{ spin: checking }" />{{ checking ? '正在检查…' : '检查更新' }}
          </button>
          <button type="button" @click="app.openChangelog()">
            <ScrollText />查看更新公告
          </button>
        </div>
        <div v-if="updateInfo" class="update-box">
          <strong>
            {{
              updateInfo.hasUpdate
                ? `发现新版本 v${updateInfo.latestVersion}`
                : `当前已是最新 v${updateInfo.currentVersion}`
            }}
          </strong>
          <MarkdownStream
            v-if="updateInfo.releaseNotes"
            class="update-notes"
            :text="updateInfo.releaseNotes"
          />
          <button
            v-if="updateInfo.hasUpdate && updateInfo.releaseUrl"
            type="button"
            class="quiet"
            @click="openExternal(updateInfo.releaseUrl)"
          >
            <ExternalLink />前往下载新版本
          </button>
        </div>
      </section>

      <section class="panel privacy-card stack">
        <h2 class="row"><ShieldCheck class="item-icon" />100% 本地离线隐私承诺</h2>
        <ul class="promise-list">
          <li>所有聊天记录、头像、照片与向量索引均保存在你的本机目录，绝不上传第三方云端服务器。</li>
          <li>本地向量检索由内置 Candle 引擎离线运行；仅在你主动使用 AI 问答且配置了模型密钥时才向所选模型发送脱敏上下文。</li>
          <li>内置应用锁（密码 / Windows Hello）与侧边栏一键「隐身脱敏展示」，保护日常使用与截图分享安全。</li>
        </ul>
      </section>

      <section class="panel stack">
        <div class="between wrap">
          <h2 class="row"><Scale class="item-icon" />MIT 开源协议与免责声明</h2>
          <small>MIT License</small>
        </div>
        <p class="muted">
          本项目基于 <b>MIT 开源协议</b>按「现状（AS IS）」免费提供，与抖音或任何第三方平台无隶属/合作关系。使用产生的账号风控、本地数据保管与分享责任均由使用者自行承担。
        </p>
        <div class="row wrap">
          <button type="button" @click="app.openDisclaimer(false)">
            <Scale />查看完整使用协议与免责声明
          </button>
        </div>
      </section>

      <section class="panel stack">
        <h2 class="row"><Heart class="item-icon" />开源技术栈与致谢</h2>
        <div class="chips">
          <span v-for="tag in stackTags" :key="tag">{{ tag }}</span>
        </div>
        <small class="muted">
          感谢开源社区的每一位贡献者。如喜欢本项目，欢迎去 GitHub 点一颗 Star 支持作者 {{ AUTHOR_NAME }}
          <RichEmojiText text="[赞][憨笑]" />
        </small>
      </section>
    </div>
  </div>
</template>

<style scoped>
.subtitle {
  margin: 4px 0 0;
  color: var(--muted);
  font-size: 13.5px;
}
.version-pill {
  padding: 6px 14px;
  border-radius: 999px;
  font-size: 13px;
  font-weight: 600;
  background: var(--selected);
  color: var(--accent);
}
.free-banner {
  margin-bottom: 16px;
  padding: 14px 18px;
  border-radius: 16px;
  background: color-mix(in srgb, #ef4444 10%, var(--card));
  border: 1px solid color-mix(in srgb, #ef4444 35%, transparent);
  display: grid;
  gap: 6px;
}
.free-banner-head {
  color: #dc2626;
  font-size: 14.5px;
}
[data-theme='dark'] .free-banner-head {
  color: #fca5a5;
}
.free-banner p {
  margin: 0;
  font-size: 13px;
  line-height: 1.65;
}
.about-grid {
  display: grid;
  grid-template-columns: minmax(0, 1.3fr) minmax(0, 1fr);
  gap: 16px;
  align-items: start;
}
.author-card {
  gap: 18px;
}
.author-head {
  display: flex;
  gap: 16px;
  align-items: flex-start;
}
.author-badge {
  width: 68px;
  height: 68px;
  border-radius: 20px;
  overflow: hidden;
  flex-shrink: 0;
  border: 1px solid var(--line);
  background: var(--card);
}
.author-badge img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.tight {
  gap: 6px;
}
.role-tag {
  font-size: 12px;
  padding: 2px 10px;
  border-radius: 999px;
  background: var(--selected);
  color: var(--accent);
  font-weight: 600;
}
.bio {
  margin: 0;
  line-height: 1.7;
  color: var(--ink);
  font-size: 14px;
}
.contact-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.contact-item {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 12px 14px;
  border-radius: 14px;
  background: var(--card);
  border: 1px solid var(--line);
}
.contact-item strong {
  display: block;
  font-size: 14px;
}
.contact-item small {
  display: block;
  color: var(--muted);
  font-size: 12.5px;
  word-break: break-all;
}
.item-icon {
  color: var(--accent);
  flex-shrink: 0;
}
.mail-link {
  padding: 7px 12px;
  border-radius: 10px;
  border: 1px solid var(--line);
  color: var(--ink);
  text-decoration: none;
  font-size: 13px;
}
.mail-link:hover {
  border-color: var(--accent);
  color: var(--accent);
}
.update-box {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 10px 12px;
  border-radius: 12px;
  background: var(--selected);
}
.promise-list {
  margin: 0;
  padding-left: 18px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  font-size: 13.5px;
  line-height: 1.6;
}
.spin {
  animation: spin 1s linear infinite;
}
@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}
@media (max-width: 960px) {
  .about-grid {
    grid-template-columns: 1fr;
  }
}
</style>
