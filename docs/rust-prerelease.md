# Rust 预览版说明（v1.0.0-rs.1）

> 这是 Rust 重构的第一个预览版（简易模式最小可用版）。它**不承诺存量
> 原地升级**：现有 Go 版安装请继续用 `latest` 镜像，不要把本预览版
> 直接套到正在用的数据目录上。`latest` 在正式版发布前始终指向 Go 版。

## 这是什么

- 全新 Rust 后端 + 简易模式五页（首页 / 连接 / 相机 / 通知渠道 /
  推送）+ 首装向导四步，适合新装试用和反馈问题。
- 变动通知与定时推送可用；高级规则若已在旧配置中启用会继续生效，
  简易页会明示「高级规则仍在生效」，高级编辑界面在后续版本提供。
- 控制台密码可用；迁移报告可查看（旧配置只读导入，未知项与未支持
  项会逐条列出，不静默丢弃）。

## 渠道范围

- 本版可发送的 7 个渠道：Telegram、Bark、ntfy、Gotify、Discord、
  SMTP 邮件、Webhook（含测试发送与快照附图）。
- 后续版本提供的 5 个渠道：Pushover、Apprise、Mattermost、Matrix、
  Signal。本版界面会明示「后续版本提供」且不可开关；旧配置里已启用
  的这 5 个渠道配置会原样保留，不会被删，也不会假装已发送。
- Matrix 加密房间在后续版本也不支持（见迁移报告明示）。

## HomeKit

- 本版不带 HomeKit 协议。旧数据目录里的 `homekit/` 配对数据**零
  触碰**（不读、不写、不删），开关的 aid 表原样保留；后续版本提供
  HomeKit 时，已配对关系按保留数据继续，不需要因为试用本版而重配。
- 试用前仍建议整目录备份一份。

## 怎么试

镜像（双架构 amd64 / arm64，任选其一）：

```sh
docker pull ghcr.io/izerok/frigate-notify-plus:v1.0.0-rs.1
# 或 Docker Hub 镜像：
docker pull zerozzcc/frigate-notify-plus:v1.0.0-rs.1
```

跟随分支头的滚动标签是 `rust-edge`（同上两个仓库），可能随时变化；
要固定版本请用 `v1.0.0-rs.1`。不要用 `latest` 试 Rust 版——它仍是
Go 版。

用仓库里的 `docker-compose.rust.yml` 示例起服务（数据目录须先对
非 root 用户 65534:65534 可写）：

```sh
mkdir -p ./data && sudo chown 65534:65534 ./data
docker compose -f docker-compose.rust.yml up -d
```

裸二进制在 GitHub 预览版发布页的 tar 包里（amd64 / arm64 各一份，
含 compose 示例与本说明），用 `sha256sums.txt` 核对完整性。

连接 Frigate 时，连接表单是主路径：填 Frigate 地址后会尽力探测并
预填消息服务器，探测不到就展开人话表单手填。无 MQTT 的部署需要先
在 Frigate 侧开启 MQTT；本版没有轮询回退。连接卡在哪一步是本版的
首要观测项，反馈时请说明卡点（地址填法、探测结果、表单报错原文）。

## 回滚

- 停掉预览版容器，换回 Go 镜像（`latest` 或你原来的版本标签）并
  指向**原来的数据目录**即可；预览版试用请用单独的数据目录，不要
  与正式在用的目录混用。
- 若已在预览版里改过配置，旧配置的未知项与未支持渠道配置仍保留在
  文件中，换回 Go 版可继续读取；回滚前仍建议备份。

## 已知边界

- 高级模式编辑、账本诊断、补推队列、备份恢复、HomeKit 协议均在
  后续版本；本版高级入口是只读清单与迁移报告。
- 断线期间的变动可能错过（回补在后续版本），界面文案按此明示。
- 真机 / 真渠道 / 真 HomeKit 尚未完成验证；欢迎试用反馈，但不要把
  本版当作正式版部署到关键场景。

---

# Rust prerelease notes (v1.0.0-rs.1)

> This is the first prerelease of the Rust rewrite (simple-mode MVP).
> It does **not** promise in-place upgrade of existing installs:
> current Go installs should stay on the `latest` image and should
> not point this prerelease at a live data directory. `latest`
> remains the Go release until GA.

## What this is

- A new Rust backend plus the five simple-mode pages (home, connect,
  cameras, channels, push) and a four-step first-run wizard, meant
  for fresh installs and feedback.
- Change notifications and scheduled summaries work. Advanced rules
  already enabled in an old config keep taking effect and the simple
  pages say so; the advanced editing UI arrives in a later release.
- Console password works; the migration report is available (old
  configs are imported read-only, with unknown and unsupported items
  listed one by one instead of silently dropped).

## Channel scope

- Sending works for 7 channels in this release: Telegram, Bark,
  ntfy, Gotify, Discord, SMTP email, and Webhook (including test
  sends and snapshot attachments).
- Five channels arrive in a later release: Pushover, Apprise,
  Mattermost, Matrix, and Signal. This release labels them as
  coming later and does not let you toggle them; if an old config
  already enables them, that configuration is preserved as-is — not
  deleted, and never reported as sent.
- Encrypted Matrix rooms will not be supported later either (the
  migration report says so explicitly).

## HomeKit

- This release ships no HomeKit protocol. Existing `homekit/`
  pairing data in a data directory is left completely untouched
  (not read, written, or deleted) and the switch aid table is
  preserved, so trying this release does not force re-pairing when
  HomeKit lands later.
- Back up the whole data directory before trying it anyway.

## Trying it

Images (multi-arch amd64 / arm64, pick either registry):

```sh
docker pull ghcr.io/izerok/frigate-notify-plus:v1.0.0-rs.1
# or the Docker Hub mirror:
docker pull zerozzcc/frigate-notify-plus:v1.0.0-rs.1
```

The rolling branch-head tag is `rust-edge` on both registries and
can change at any time; pin `v1.0.0-rs.1` for a fixed version. Do
not use `latest` to try the Rust build — it is still the Go release.

Start from the bundled `docker-compose.rust.yml` example (the data
directory must be writable by the non-root user 65534:65534):

```sh
mkdir -p ./data && sudo chown 65534:65534 ./data
docker compose -f docker-compose.rust.yml up -d
```

Bare binaries are in the GitHub prerelease tarballs (one per
architecture, with the compose example and these notes); verify
them against `sha256sums.txt`.

When connecting Frigate, the form is the main path: after you enter
the Frigate address it tries to detect and prefill the message
server, and if detection fails it opens a plain-language form.
Deployments without MQTT must enable MQTT on the Frigate side
first; there is no polling fallback in this release. Where the
connection flow gets stuck is the top observation item for this
prerelease — when reporting, include how you entered the address,
what detection returned, and the exact form error.

## Rolling back

- Stop the prerelease container and switch back to the Go image
  (`latest` or your previous version tag) pointed at your
  **original** data directory. Try the prerelease with a separate
  data directory; do not mix it with the one in production use.
- If you edited config in the prerelease, unknown keys and
  unsupported-channel configuration remain in the file and the Go
  release can keep reading it; back up before rolling back anyway.

## Known limits

- Advanced-mode editing, ledger diagnostics, the retry queue,
  backup/restore, and the HomeKit protocol all land in later
  releases; the advanced entry in this release is a read-only list
  plus the migration report.
- Changes during a disconnect can be missed (backfill comes later);
  the UI copy says so.
- Real-device, real-channel, and real-HomeKit verification is not
  complete yet. Feedback is welcome, but do not deploy this as a
  production release for critical use.
