import { describe, expect, it } from 'vitest'
import demoBridge from './api/demo'

describe('Phase 8 治理与自定义数据存放位置（演示桥接行为）', () => {
  it('支持自定义数据存放位置切换、迁移计数与恢复默认', async () => {
    const init = await demoBridge.getDataLocation()
    expect(init.currentDir).toBe('data')

    const changed = await demoBridge.changeDataLocation('D:\\MyQiyuData', true)
    expect(changed.currentDir).toBe('D:\\MyQiyuData')
    expect(changed.migratedFiles).toBeGreaterThan(0)
    expect((await demoBridge.getDataLocation()).customDir).toBe('D:\\MyQiyuData')

    const reset = await demoBridge.resetDataLocation(false)
    expect(reset.currentDir).toBe('data')
    expect((await demoBridge.getDataLocation()).customDir).toBeNull()
  })

  it('应用锁支持设置、锁定、密码校验与忘记密码安全重置', async () => {
    const s1 = await demoBridge.setAppLockPassword({
      newPassword: 'qiyu-2026',
      autoLockMinutes: 15,
      windowsHelloEnabled: true,
    })
    expect(s1.configured).toBe(true)
    expect(s1.locked).toBe(false)

    const s2 = await demoBridge.lockApp()
    expect(s2.locked).toBe(true)

    await expect(demoBridge.unlockAppWithPassword('wrong')).rejects.toContain('不正确')
    const s3 = await demoBridge.unlockAppWithPassword('qiyu-2026')
    expect(s3.locked).toBe(false)

    await demoBridge.lockApp()
    const resetRes = await demoBridge.forgotAppLockReset(true)
    expect(resetRes.clearedSecrets).toBe(true)
    expect(resetRes.preservedDatabase).toBe(true)
    expect((await demoBridge.getAppLockStatus()).configured).toBe(false)
  })

  it('存储空间透视、缓存清理、诊断探针与定时同步计划闭环', async () => {
    const usage = await demoBridge.getStorageUsage()
    expect(usage.categories).toHaveLength(6)
    expect(usage.reclaimableBytes).toBeGreaterThan(0)

    const cleaned = await demoBridge.clearReclaimableCache()
    expect(cleaned.freedBytes).toBeGreaterThan(0)
    expect(cleaned.remainingReclaimableBytes).toBe(0)

    const diag = await demoBridge.runDiagnostics()
    expect(diag.items).toHaveLength(5)
    expect(diag.overall).toBe('ok')

    const saved = await demoBridge.saveSyncSchedule({
      name: '每周同步小王',
      convNames: ['小王'],
      frequency: 'weekly',
      hour: 21,
      weekday: 6,
      enabled: true,
      autoBuild: true,
    })
    expect(saved.convNames).toEqual(['小王'])
    expect(await demoBridge.toggleSyncSchedule(saved.id, false)).toBe(true)
    expect(await demoBridge.deleteSyncSchedule(saved.id)).toBe(true)

    const runs = await demoBridge.listSyncRuns(10)
    expect(runs.length).toBeGreaterThan(0)
    expect(runs[0]!.failedConvs).toBeGreaterThan(0)
  })
})
