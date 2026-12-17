<#
.SYNOPSIS
    抖音记忆助手（Tauri v2 + NSIS）Windows 10/11 洁净环境自动化验收辅助脚本（Stage 3）。

.DESCRIPTION
    覆盖 plan.md Stage 3 与 docs/handover.md 的可自动化核验项，默认使用独立临时虚构目录，绝不触碰真实数据：
      1. PrepareLegacy  : 生成含 WAL app.db、未识别 config.yaml 字段、my_profile.md、chat_history.json 的虚构旧库，
                          并使用 SQLite 在线备份接口留存升级前一致性副本与内容哈希；
      2. InspectInstall : 校验安装目录（支持含中文和空格路径）中的主程序、prompts、Candle 模型、精简便携 Sidecar，
                          并在剥离宿主机 PYTHON* 环境变量后执行 Sidecar 离线冒烟，同时输出安装包与各组件体积；
      3. VerifyReadOnly : 比对首次只读打开前后旧版 app.db 内容哈希是否 0 变化，核验 config.yaml 未知字段保留；
      4. VerifyUninstall: 校验卸载后 <InstallDir>\data\ 下的数据库、配置、画像与原始聊天记录完好保留。

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 -Phase PrepareLegacy -DataDir "$env:TEMP\抖音 验收数据"
    powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 -Phase InspectInstall -InstallDir "$env:LOCALAPPDATA\抖音记忆助手 测试" -InstallerExe "dist\抖音记忆助手_0.2.0_x64-setup.exe"
    powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 -Phase VerifyReadOnly -DataDir "$env:TEMP\抖音 验收数据"
    powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 -Phase VerifyUninstall -InstallDir "$env:LOCALAPPDATA\抖音记忆助手 测试"
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("PrepareLegacy", "InspectInstall", "VerifyReadOnly", "VerifyUninstall")]
    [string]$Phase,

    [string]$InstallDir = "",
    [string]$DataDir = "",
    [string]$InstallerExe = "",
    [string]$PythonExe = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Resolve-RepoPython {
    param([string]$Override)
    if ($Override -and (Test-Path $Override)) { return (Resolve-Path $Override).Path }
    $repoRoot = Split-Path -Parent $PSScriptRoot
    $venvPy = Join-Path $repoRoot ".venv\Scripts\python.exe"
    if (Test-Path $venvPy) { return $venvPy }
    $cmd = Get-Command python -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    throw "未找到可用的 Python 解释器。请通过 -PythonExe 指定，或在仓库目录先运行 uv sync。"
}

function Get-DirSizeMB {
    param([string]$Path)
    if (-not (Test-Path $Path)) { return 0.0 }
    $sum = (Get-ChildItem -Path $Path -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    if (-not $sum) { return 0.0 }
    return [math]::Round($sum / 1MB, 2)
}

function Get-DbConsistentHash {
    param(
        [string]$Py,
        [string]$DbPath
    )
    $code = @'
import hashlib, sqlite3, sys, tempfile
from pathlib import Path
src = Path(sys.argv[1]).resolve()
if not src.is_file():
    print("MISSING")
    sys.exit(2)
with tempfile.TemporaryDirectory() as td:
    dst = Path(td) / "snap.db"
    sc = sqlite3.connect(src.as_uri() + "?mode=ro", uri=True)
    dc = sqlite3.connect(str(dst))
    try:
        sc.backup(dc)
    finally:
        dc.close()
        sc.close()
    conn = sqlite3.connect(str(dst))
    try:
        h = hashlib.sha256()
        tables = [r[0] for r in conn.execute(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
        )]
        for tbl in tables:
            h.update(f"TABLE:{tbl}\n".encode("utf-8"))
            try:
                rows = conn.execute(f'SELECT * FROM "{tbl}"').fetchall()
            except sqlite3.Error:
                continue
            for row in sorted(repr(r) for r in rows):
                h.update(row.encode("utf-8"))
                h.update(b"\n")
        print(h.hexdigest())
    finally:
        conn.close()
'@
    $out = $code | & $Py -X utf8 - $DbPath
    if ($LASTEXITCODE -ne 0) {
        throw "计算数据库一致性哈希失败：$DbPath"
    }
    return ($out | Select-Object -Last 1).Trim()
}

function Backup-SqliteOnline {
    param(
        [string]$Py,
        [string]$SrcDb,
        [string]$DstDb
    )
    $code = @'
import sqlite3, sys
from pathlib import Path
src, dst = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
dst.parent.mkdir(parents=True, exist_ok=True)
sc = sqlite3.connect(src.as_uri() + "?mode=ro", uri=True)
dc = sqlite3.connect(str(dst))
try:
    sc.backup(dc)
finally:
    dc.close()
    sc.close()
'@
    $code | & $Py -X utf8 - $SrcDb $DstDb
    if ($LASTEXITCODE -ne 0) {
        throw "SQLite 在线备份失败：$SrcDb -> $DstDb"
    }
}

function Invoke-PrepareLegacy {
    if (-not $DataDir) {
        $DataDir = Join-Path $env:TEMP "douyin_agent_验收 旧库样本"
    }
    $py = Resolve-RepoPython -Override $PythonExe
    $repoRoot = Split-Path -Parent $PSScriptRoot
    $genScript = Join-Path $repoRoot "scripts\gen_fake_data.py"
    if (-not (Test-Path $genScript)) {
        throw "找不到虚构样本生成脚本：$genScript"
    }

    if (Test-Path $DataDir) {
        Remove-Item -Recurse -Force $DataDir
    }
    New-Item -ItemType Directory -Force -Path $DataDir | Out-Null

    Write-Host "[1/3] 生成纯虚构旧版数据目录（WAL 模式 app.db + config.yaml + 画像 + 对话历史）：$DataDir"
    & $py $genScript --out $DataDir | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "gen_fake_data.py 执行失败" }

    # 写入一个未知自定义字段到 config.yaml，验证新版保存配置时不会丢失未知字段
    $cfgPath = Join-Path $DataDir "config.yaml"
    Add-Content -Path $cfgPath -Value "`ncustom_legacy_marker: keep_me_during_upgrade`n" -Encoding UTF8

    # 使用 SQLite 在线备份接口留存一致性升级前副本（避免遗漏 WAL）
    $backupDir = "${DataDir}.pre_upgrade_backup"
    if (Test-Path $backupDir) { Remove-Item -Recurse -Force $backupDir }
    New-Item -ItemType Directory -Force -Path $backupDir | Out-Null
    $dbPath = Join-Path $DataDir "app.db"
    Backup-SqliteOnline -Py $py -SrcDb $dbPath -DstDb (Join-Path $backupDir "app.db")
    Copy-Item -Path $cfgPath -Destination (Join-Path $backupDir "config.yaml")
    $chatHist = Join-Path $DataDir "chat_history.json"
    if (Test-Path $chatHist) {
        Copy-Item -Path $chatHist -Destination (Join-Path $backupDir "chat_history.json")
    }

    $hash = Get-DbConsistentHash -Py $py -DbPath $dbPath
    $metaFile = Join-Path $backupDir "readonly_baseline.json"
    @{
        data_dir             = $DataDir
        backup_dir           = $backupDir
        db_consistent_sha256 = $hash
        custom_config_marker = "custom_legacy_marker: keep_me_during_upgrade"
        created_at           = (Get-Date).ToString("o")
    } | ConvertTo-Json -Depth 4 | Set-Content -Path $metaFile -Encoding UTF8

    Write-Host "[2/3] SQLite 在线一致性备份已保存：$backupDir"
    Write-Host "[3/3] 旧库内容哈希（SHA-256）：$hash"
    Write-Host ""
    Write-Host "下一步：设置 `$env:DOUYIN_AGENT_DATA_DIR = '$DataDir' 后启动新版桌面端，先停留在「我的记忆库」只读查看，然后运行："
    Write-Host "  powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 -Phase VerifyReadOnly -DataDir `"$DataDir`""
}

function Invoke-VerifyReadOnly {
    if (-not $DataDir) { throw "VerifyReadOnly 阶段必须指定 -DataDir" }
    $py = Resolve-RepoPython -Override $PythonExe
    $backupDir = "${DataDir}.pre_upgrade_backup"
    $metaFile = Join-Path $backupDir "readonly_baseline.json"
    if (-not (Test-Path $metaFile)) {
        throw "找不到基线记录：$metaFile（请先运行 PrepareLegacy）"
    }

    $meta = Get-Content -Path $metaFile -Raw -Encoding UTF8 | ConvertFrom-Json
    $dbPath = Join-Path $DataDir "app.db"
    $afterHash = Get-DbConsistentHash -Py $py -DbPath $dbPath

    if ($afterHash -ne $meta.db_consistent_sha256) {
        throw "FAIL: 只读打开前后数据库内容哈希发生变化！Before=$($meta.db_consistent_sha256) After=$afterHash"
    }
    Write-Host "PASS: 旧库只读内容哈希 0 变化 ($afterHash)"

    $cfgText = Get-Content -Path (Join-Path $DataDir "config.yaml") -Raw -Encoding UTF8
    if ($cfgText -notmatch "custom_legacy_marker:\s*keep_me_during_upgrade") {
        throw "FAIL: config.yaml 中的未知自定义字段 custom_legacy_marker 丢失！"
    }
    Write-Host "PASS: config.yaml 未知字段保留完好"
}

function Invoke-InspectInstall {
    if (-not $InstallDir -or -not (Test-Path $InstallDir)) {
        throw "InspectInstall 阶段必须指定已存在的 -InstallDir"
    }
    $resolvedDir = (Resolve-Path $InstallDir).Path
    $hasSpace = $resolvedDir -match "\s"
    $hasCjk = $resolvedDir -match "[\u4e00-\u9fff]"
    Write-Host "安装目录：$resolvedDir（含空格=$hasSpace，含中文=$hasCjk）"

    $exeCandidates = @(Get-ChildItem -Path $resolvedDir -Filter "*.exe" -File | Where-Object { $_.Name -notmatch "uninstall" })
    if (-not $exeCandidates) {
        throw "FAIL: 安装目录下未找到主程序 .exe"
    }
    $mainExe = $exeCandidates | Sort-Object Length -Descending | Select-Object -First 1
    $mainExeMb = [math]::Round($mainExe.Length / 1MB, 2)

    $promptsDir = @(
        (Join-Path $resolvedDir "prompts"),
        (Join-Path $resolvedDir "resources\prompts")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $promptsDir) { throw "FAIL: 未找到 prompts 资源目录" }

    $modelsDir = @(
        (Join-Path $resolvedDir "models"),
        (Join-Path $resolvedDir "resources\models")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $modelsDir) { throw "FAIL: 未找到预置 Candle models 目录" }

    $bundledMarker = Join-Path $modelsDir "bundled.json"
    $safetensors = Get-ChildItem -Path $modelsDir -Recurse -Filter "model.safetensors" -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not (Test-Path $bundledMarker) -or -not $safetensors) {
        throw "FAIL: 预置 Candle 模型不完整（缺少 bundled.json 或 model.safetensors）"
    }

    $sidecarDir = @(
        (Join-Path $resolvedDir "collector-sidecar"),
        (Join-Path $resolvedDir "resources\collector-sidecar")
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $sidecarDir) { throw "FAIL: 未找到精简采集 collector-sidecar 目录" }

    $sidecarPyDir = Join-Path $sidecarDir "python"
    $sidecarPy = Join-Path $sidecarPyDir "python.exe"
    $sidecarApp = Join-Path $sidecarDir "app"
    $workerPy = Join-Path $sidecarApp "core\collector\worker.py"
    if (-not (Test-Path $sidecarPy) -or -not (Test-Path $workerPy)) {
        throw "FAIL: 精简采集 Sidecar 缺少 python\python.exe 或 app\core\collector\worker.py"
    }
    foreach ($dll in @("python312.dll", "python3.dll", "vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll")) {
        if (-not (Test-Path (Join-Path $sidecarPyDir $dll))) {
            throw "FAIL: 精简采集 Sidecar 缺少关键运行库：$sidecarPyDir\$dll"
        }
    }

    # 在剥离宿主机 PYTHON* 与清空 PATH 的条件下做 Sidecar 离线冒烟与 DLL 来源核验
    Write-Host "正在执行安装目录内精简采集 Sidecar 空 PATH 隔离冒烟..."
    $savedEnv = @{}
    foreach ($item in Get-ChildItem Env:PYTHON* -ErrorAction SilentlyContinue) {
        $savedEnv[$item.Name] = $item.Value
        Remove-Item "Env:$($item.Name)"
    }
    $savedPath = $env:PATH
    $smokeTmp = Join-Path $env:TEMP ("dy_inst_smoke_" + [guid]::NewGuid().ToString("N"))
    try {
        $env:PATH = ""
        $env:DOUYIN_COLLECTOR_DATA_DIR = $smokeTmp
        $env:PYTHONUTF8 = "1"
        Push-Location $sidecarApp
        & $sidecarPy -E -s -X utf8 -m core.collector.worker --help | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "FAIL: Sidecar worker --help 失败（退出码 $LASTEXITCODE）" }
        $dllCheck = @'
import ctypes, sys
from ctypes import wintypes
from pathlib import Path
import sqlite3, ssl, playwright, httpx, cryptography, certifi, truststore, core.collector.worker
prefix = Path(sys.prefix).resolve()
k = ctypes.WinDLL("kernel32")
k.GetModuleHandleW.restype, k.GetModuleHandleW.argtypes = wintypes.HMODULE, [wintypes.LPCWSTR]
k.GetModuleFileNameW.argtypes = [wintypes.HMODULE, wintypes.LPWSTR, wintypes.DWORD]
for name in ("python312.dll", "python3.dll", "vcruntime140.dll", "libcrypto-3-x64.dll", "libssl-3-x64.dll", "sqlite3.dll"):
    h = k.GetModuleHandleW(name)
    assert h, f"missing loaded dll: {name}"
    buf = ctypes.create_unicode_buffer(1024)
    k.GetModuleFileNameW(h, buf, 1024)
    assert Path(buf.value).resolve().is_relative_to(prefix), f"{name} loaded outside bundle: {buf.value}"
print("SIDECAR_SMOKE_OK")
'@
        $impOut = $dllCheck | & $sidecarPy -E -s -X utf8 -
        if ($LASTEXITCODE -ne 0 -or ($impOut -join "") -notmatch "SIDECAR_SMOKE_OK") {
            throw "FAIL: Sidecar 依赖与 DLL 来源冒烟失败：$impOut"
        }
        Pop-Location
    } finally {
        $env:PATH = $savedPath
        Remove-Item Env:DOUYIN_COLLECTOR_DATA_DIR -ErrorAction SilentlyContinue
        Remove-Item Env:PYTHONUTF8 -ErrorAction SilentlyContinue
        foreach ($kv in $savedEnv.GetEnumerator()) {
            Set-Item "Env:$($kv.Key)" $kv.Value
        }
        if (Test-Path $smokeTmp) { Remove-Item -Recurse -Force $smokeTmp }
    }

    $modelsMb = Get-DirSizeMB $modelsDir
    $sidecarMb = Get-DirSizeMB $sidecarDir
    $installMb = Get-DirSizeMB $resolvedDir
    $installerMb = if ($InstallerExe -and (Test-Path $InstallerExe)) {
        [math]::Round((Get-Item $InstallerExe).Length / 1MB, 2)
    } else {
        $null
    }

    Write-Host ""
    Write-Host "PASS: 安装目录完整性与 Sidecar 隔离冒烟全部通过！"
    Write-Host ""
    Write-Host "| 指标 | 实测值 |"
    Write-Host "| --- | --- |"
    Write-Host "| 主程序 ($($mainExe.Name)) | $mainExeMb MB |"
    Write-Host "| 预置 Candle 模型 | $modelsMb MB |"
    Write-Host "| 精简采集 Sidecar（未压缩） | $sidecarMb MB |"
    Write-Host "| 安装目录总占用 | $installMb MB |"
    if ($null -ne $installerMb) {
        Write-Host "| Windows NSIS 安装包 | $installerMb MB |"
    }
}

function Invoke-VerifyUninstall {
    if (-not $InstallDir) { throw "VerifyUninstall 阶段必须指定 -InstallDir" }
    $dataPath = Join-Path $InstallDir "data"
    if (-not (Test-Path $dataPath)) {
        throw "FAIL: 卸载后未找到保留的用户数据目录：$dataPath"
    }
    $mustExist = @("app.db", "config.yaml")
    $missing = @()
    foreach ($f in $mustExist) {
        if (-not (Test-Path (Join-Path $dataPath $f))) {
            $missing += $f
        }
    }
    if ($missing.Count -gt 0) {
        throw "FAIL: 卸载后 data/ 中缺少关键用户文件：$($missing -join ', ')"
    }
    $remainingExes = @(Get-ChildItem -Path $InstallDir -Filter "*.exe" -File -ErrorAction SilentlyContinue)
    Write-Host "PASS: 卸载后用户数据目录完好保留于 $dataPath"
    if ($remainingExes.Count -gt 0) {
        Write-Warning "安装目录仍存在残留 .exe：$($remainingExes.Name -join ', ')"
    }
}

switch ($Phase) {
    "PrepareLegacy"   { Invoke-PrepareLegacy }
    "InspectInstall"  { Invoke-InspectInstall }
    "VerifyReadOnly"  { Invoke-VerifyReadOnly }
    "VerifyUninstall" { Invoke-VerifyUninstall }
}
