# Code Signing Policy / 代码签名政策

## Project Overview

**Qiyu (栖语)** (`cin330/douyin_Agent`) is a 100% open-source, MIT-licensed, local-first desktop application built with Tauri v2, Rust, and Vue 3. It helps users archive, browse, analyze, and search their own local direct-message chat history completely offline on their own computer.

## Code Signing Notice

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

> Release binaries are built exclusively on GitHub-hosted runners via [`.github/workflows/release.yml`](.github/workflows/release.yml) from public, reproducible source commits in this repository.

## Team Roles

| Role | GitHub Account | Responsibility |
| --- | --- | --- |
| **Author / Maintainer** | `@cin330` (mytu) | Writes, maintains, and publishes open-source code under the MIT License. |
| **Reviewer** | `@cin330` + Automated GitHub Actions CI | Reviews all pull requests and enforces automated lint, unit test, parity, and privacy checks before merging to `main`. |
| **Approver** | `@cin330` (mytu) | Reviews and approves official tagged release signing requests in SignPath. |

## Privacy & Telemetry Policy

- **Zero Telemetry & Local-First Storage**: Qiyu does **not** collect analytics, telemetry, crash reports, device identifiers, or user chat data. All chat archives, SQLite databases, local vector embeddings (`BAAI/bge-small-zh-v1.5` via Candle), avatars, and settings remain strictly on the user's own local machine.
- **No Author Servers**: The author operates no backend servers that receive user data.
- **User-Initiated External Connections Only**:
  1. **Optional AI Chat / Summarization**: Only when the user explicitly configures their own LLM API key / endpoint (or local Ollama) and submits a query; sensitive fields are masked locally by default before sending.
  2. **Optional Update Check**: Only when the user manually clicks "Check for Updates", performing a read-only HTTPS GET request to GitHub Releases API (`api.github.com/repos/cin330/douyin_Agent/releases/latest`) with SHA-256 verification.

## Verification & Anti-Scam Notice

- Official downloads are published **exclusively** on [GitHub Releases](https://github.com/cin330/douyin_Agent/releases) together with `SHA256SUMS.txt`.
- This project is **100% free forever** under the [MIT License](LICENSE). Anyone charging money for downloads or installers is unauthorized.
- Contact: `qi_yu@immytu.shop` | Issues: `https://github.com/cin330/douyin_Agent/issues`
