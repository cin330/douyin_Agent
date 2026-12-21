<script setup lang="ts">
import { ref } from 'vue'
import { Sparkles, RefreshCw, Download, ExternalLink } from '@lucide/vue'
import { bridge, type UpdateCheckResult } from '../api/bridge'
import { failure } from '../stores/app'
import { LATEST_ANNOUNCEMENT, RELEASES_PAGE_URL, formatBytesMb } from '../changelog'
import Overlay from './Overlay.vue'
import MarkdownStream from './MarkdownStream.vue'

const emit = defineEmits<{ close: [] }>()

const checking = ref(false)
const updateResult = ref<UpdateCheckResult | null>(null)
const updateError = ref('')

async function checkNow() {
  if (checking.value) return
  checking.value = true
  updateError.value = ''
  try {
    updateResult.value = await bridge.checkUpdate()
  } catch (e) {
    updateError.value = failure(e)
  } finally {
    checking.value = false
  }
}

async function openLink(url: string) {
  try {
    await bridge.openReleaseUrl(url)
  } catch (e) {
    updateError.value = failure(e)
  }
}
</script>

<template>
  <Overlay :title="LATEST_ANNOUNCEMENT.headline" @close="emit('close')">
    <div class="stack changelog-modal">
      <div class="between wrap changelog-meta">
        <span class="changelog-badge row">
          <Sparkles />版本 v{{ LATEST_ANNOUNCEMENT.version }}
        </span>
        <small>更新日期：{{ LATEST_ANNOUNCEMENT.date }}</small>
      </div>
      <p class="changelog-summary">{{ LATEST_ANNOUNCEMENT.summary }}</p>

      <div class="changelog-body stack">
        <section
          v-for="sec in LATEST_ANNOUNCEMENT.sections"
          :key="sec.title"
          class="changelog-group"
        >
          <div class="row changelog-group-head">
            <span class="changelog-tag">{{ sec.tag }}</span>
            <h3>{{ sec.title }}</h3>
          </div>
          <ul>
            <li v-for="item in sec.items" :key="item">
              <MarkdownStream class="changelog-item-md" :text="item" />
            </li>
          </ul>
        </section>
      </div>

      <div v-if="updateResult" class="update-banner" :class="{ fresh: updateResult.hasUpdate }">
        <div class="between wrap">
          <strong>
            {{
              updateResult.hasUpdate
                ? `发现新版本 v${updateResult.latestVersion}`
                : `当前已是最新版本（v${updateResult.currentVersion}）`
            }}
          </strong>
          <div class="row wrap">
            <button
              v-if="updateResult.hasUpdate && updateResult.installerAsset"
              type="button"
              class="primary"
              @click="openLink(updateResult.installerAsset.downloadUrl)"
            >
              <Download />下载安装包
              <small v-if="updateResult.installerAsset.size">
                ({{ formatBytesMb(updateResult.installerAsset.size) }})
              </small>
            </button>
            <button
              type="button"
              class="quiet"
              @click="openLink(updateResult.releaseUrl || RELEASES_PAGE_URL)"
            >
              <ExternalLink />发布页
            </button>
          </div>
        </div>
        <MarkdownStream
          v-if="updateResult.releaseNotes"
          class="update-notes"
          :text="updateResult.releaseNotes"
        />
      </div>
      <p v-else-if="updateError" class="error">{{ updateError }}</p>

      <div class="actions">
        <button type="button" :disabled="checking" @click="checkNow">
          <RefreshCw />{{ checking ? '检查中…' : '检查更新' }}
        </button>
        <button type="button" class="primary" @click="emit('close')">我知道了</button>
      </div>
    </div>
  </Overlay>
</template>
