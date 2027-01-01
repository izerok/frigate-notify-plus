# Rust 预览版说明（v1.0.0-rs.2）

> 这是 Rust 重构的第二个预览版（M2 高级引擎）。它仍是 prerelease，
> **不承诺存量原地升级**：现有 Go 版安装请继续用 `latest` 镜像，
> 不要把本预览版直接套到正在用的数据目录上。`latest` 在正式版
> 发布前始终指向 Go 版。试用请用单独的数据目录，试用前整目录备份。

## 这是什么

- 简易模式五页 + 首装向导（同 rs.1），外加高级模式 5 组 11 页
  （总览 / 规则与过滤 / 静默与场景 / 合并与分组 / 渠道 /
  改道与补推 / 账本 / 链路诊断 / 连接 / HomeKit 与开关 /
  系统设置）。总览、规则、静默、合并四页为真数据真编辑；
  其余页为现有能力入口 + 诚实标注（无假控件，缺接口处明示
  里程碑）。
- 高级判定全量：静默四层（全局/渠道 quiet、全局/逐相机定时
  mute、常驻 config mute）、visit 合并、跨相机 incident 分组、
  cooldown（全局+逐相机）、每小时上限、威胁路由与优先级、
  GenAI 描述/原地更新/等待、升级发送、备用改道、静默后汇总、
  威胁重提醒与确认、区域/子标签/车牌过滤、分类/音频/语义
  触发信号。判定链逐 gate 落账本，41 个 reason code 与 Go 版
  一致。
- 账本全量：13 种 kind、判定五态、筛选/搜索/分页、详情含判定
  链与「为什么没推」、导出（jsonl/csv/json）、反馈标记
  （有用/误报）与噪声报告接口、结构化问通知（明示未用 GenAI）。
- 开关体系全量：global/instant/scheduled/camera/channel/custom
  开关、场景、逐相机运动传感器、逐开关定时计划；MQTT 主题与
  HA 发现主题按 Go 版逐字承接（HA 发现 payload 按标准 schema，
  未与 Go 版抓包对拍，不声称逐字一致）。
- 改参预演：高级「规则与过滤」页内嵌，用未保存草稿对历史
  alert 账本重判，只读不发不写；账本未记录而候选规则需要的
  维度（分数/子标签/车牌/快照/区域/威胁等级）逐条明示
  unknown，不给假结论。
- 模板 Go 兼容层：780 条渲染（260 样本 × 3 上下文）与 Go
  `text/template` 字节级对拍，590 exact + 190 both-error，
  输出分歧 0；失败按站点策略发兜底文本/原始值并记账本。
  已知长尾：`%#v` 结构体类型名、slice 切在 UTF-8 中间、
  错误文案不逐字（行/列/字段定位对齐），迁移扫描会明示。
- 新增可选配置键 `alerts.mute.enabled` / `alerts.mute.cameras`
  （常驻静默，Go 版无此 config 字段）：缺省关闭、旧配置行为
  不变；回滚 Go 版时该键原样保留但不生效。它与动作按钮的
  定时静默（`mute.json`）是两层，互不覆盖。
- 控制台密码、迁移报告同 rs.1（旧配置只读导入，未知项与
  未支持项逐条列出，不静默丢弃）。

## 渠道范围

- 本版可发送的 7 个渠道：Telegram、Bark、ntfy、Gotify、Discord、
  SMTP 邮件、Webhook（含测试发送与快照附图）。
- 后续版本（M3）提供的 5 个渠道：Pushover、Apprise、Mattermost、
  Matrix、Signal。本版界面会明示「后续版本提供」且不可开关；
  旧配置里已启用的这 5 个渠道配置会原样保留，不会被删，也不
  会假装已发送。补推队列、改道编辑、断联回补、备份恢复、
  诊断包、Telegram 动作按钮同在 M3。
- Matrix 加密房间在后续版本也不支持（见迁移报告明示）。

## HomeKit

- 本版不带 HomeKit 协议（M4 提供）。旧数据目录里的 `homekit/`
  配对数据**零触碰**（不读、不写、不删），开关 aid 表原样保留；
  开关/场景/传感器的 homekit_hidden 只落数据。后续版本提供
  HomeKit 时，已配对关系按保留数据继续，不需要因为试用本版
  而重配。
- 试用前仍建议整目录备份一份。

## 怎么试

镜像（双架构 amd64 / arm64，任选其一）：

```sh
docker pull ghcr.io/izerok/frigate-notify-plus:v1.0.0-rs.2
# 或 Docker Hub 镜像：
docker pull zerozzcc/frigate-notify-plus:v1.0.0-rs.2
```

跟随分支头的滚动标签是 `rust-edge`（同上两个仓库），可能随时
变化；要固定版本请用 `v1.0.0-rs.2`。不要用 `latest` 试 Rust
版——它仍是 Go 版。

用仓库里的 `docker-compose.rust.yml` 示例起服务（数据目录须先
对非 root 用户 65534:65534 可写）：

```sh
mkdir -p ./data && sudo chown 65534:65534 ./data
docker compose -f docker-compose.rust.yml up -d
```

裸二进制在 GitHub 预览版发布页的 tar 包里（amd64 / arm64 各
一份，含 compose 示例与本说明），用 `sha256sums.txt` 核对
完整性。

连接 Frigate 时，连接表单是主路径：填 Frigate 地址后会尽力探测
并预填消息服务器，探测不到就展开人话表单手填。无 MQTT 的部署
需要先在 Frigate 侧开启 MQTT；本版没有轮询回退。

## 回滚

- 停掉预览版容器，换回 Go 镜像（`latest` 或你原来的版本标签）
  并指向**原来的数据目录**即可；预览版试用请用单独的数据
  目录，不要与正式在用的目录混用。
- 若已在预览版里改过配置，旧配置的未知项与未支持渠道配置仍
  保留在文件中，换回 Go 版可继续读取；`alerts.mute.*` 等
  Rust 新增可选键会被 Go 版原样保留但不生效。回滚前仍建议备份。

## 已知边界 / 未验清单

- 补推队列查看/重试、断联回补状态、备份恢复、诊断包、渠道
  全字段编辑、定时静默/场景/escalation/信号规则编辑、连接
  全字段编辑、噪声报告页面：接口或页面尚未提供，界面明示
  里程碑（M3 或后续批次），不显示假数据。
- 真 Frigate / 真 MQTT broker / 真渠道发送 / 真 GenAI 尚未
  完成真机验证（当前证据为本地 mock 全链 + 影子对拍 34 例 +
  模板差分 780 条）；HA 发现 payload 未与 Go 版抓包对拍。
- 断线期间的变动可能错过（回补在 M3），界面文案按此明示。
- 好用确认归真机试用反馈；不要把本版当作正式版部署到关键场景。

---

# Rust prerelease notes (v1.0.0-rs.2)

> This is the second prerelease of the Rust rewrite (M2 advanced
> engine). It is still a prerelease and does **not** promise
> in-place upgrade of existing installs: current Go installs should
> stay on the `latest` image and should not point this prerelease
> at a live data directory. `latest` remains the Go release until
> GA. Try it with a separate data directory, and back the whole
> directory up first.

## What this is

- The five simple-mode pages plus the first-run wizard (as in
  rs.1), plus advanced mode: 5 groups, 11 pages (overview, rules
  & filters, silence & scenes, merging & grouping, channels,
  reroute & retry, ledger, link diagnostics, connection, HomeKit
  & switches, system). Overview, rules, silence, and grouping are
  wired to real data and real editing; the remaining pages are
  honest skeletons over existing capability entries — no fake
  controls, and missing APIs are labelled with their milestone.
- The full judgement funnel: four silence layers (global /
  per-profile quiet hours, global / per-camera timed mute,
  standing config mute), visit merging, cross-camera incident
  grouping, cooldown (global + per-camera), hourly caps, threat
  routing and priorities, GenAI descriptions / in-place updates /
  hold-for-GenAI, escalation, fallback rerouting, silence recap,
  threat re-reminders with ack, zone / sublabel / license-plate
  filters, and classification / audio / semantic-trigger signals.
  Every gate lands in the ledger; the 41 reason codes match the
  Go release.
- The full ledger: 13 kinds, five decisions, filter / search /
  pagination, detail views with the gate chain and
  why-not-pushed, export (jsonl/csv/json), feedback marks
  (useful / false alarm) with a noise-report API, and structured
  ask-the-ledger queries (explicitly no GenAI).
- The full switch system: global / instant / scheduled / camera /
  channel / custom switches, scenes, per-camera motion sensors,
  per-switch schedules. MQTT topics and HA discovery topics carry
  over verbatim from the Go release (the HA discovery payload
  follows the standard schema and has not been capture-compared
  against Go, so byte-identical payloads are not claimed).
- Change-preview replay, embedded in the advanced rules page:
  re-judges historical alert rows under your unsaved draft,
  read-only — nothing sent, nothing written. Dimensions the
  ledger never recorded but the candidate rules need (score /
  sublabel / plate / snapshot / zones / threat) are marked
  unknown per row, never guessed.
- The Go template compatibility layer: 780 renders (260 samples ×
  3 contexts) byte-compared against Go `text/template` — 590
  exact + 190 both-error, zero output divergence. Failures send
  fallback text / the raw value per site policy and are recorded
  in the ledger. Known long tail: `%#v` struct type names,
  slicing through the middle of a UTF-8 sequence, and error
  message wording (line/column/field locations do align);
  migration scanning flags these.
- New optional config keys `alerts.mute.enabled` /
  `alerts.mute.cameras` (standing mute; the Go release has no
  such config field): off by default, old configs behave
  identically, and rolling back to Go keeps the keys verbatim but
  inert. This is a separate layer from the timed mute behind
  action buttons (`mute.json`); neither overrides the other.
- Console password and the migration report work as in rs.1 (old
  configs are imported read-only, with unknown and unsupported
  items listed one by one instead of silently dropped).

## Channel scope

- Sending works for 7 channels in this release: Telegram, Bark,
  ntfy, Gotify, Discord, SMTP email, and Webhook (including test
  sends and snapshot attachments).
- Five channels arrive in M3: Pushover, Apprise, Mattermost,
  Matrix, and Signal. This release labels them as coming later
  and does not let you toggle them; if an old config already
  enables them, that configuration is preserved as-is — not
  deleted, and never reported as sent. The retry queue, reroute
  editing, disconnect backfill, backup/restore, diagnostics
  bundles, and Telegram action buttons are also M3.
- Encrypted Matrix rooms will not be supported later either (the
  migration report says so explicitly).

## HomeKit

- This release ships no HomeKit protocol (that is M4). Existing
  `homekit/` pairing data is left completely untouched (not read,
  written, or deleted), the switch aid table is preserved, and
  homekit_hidden on switches/scenes/sensors is stored as data
  only. Trying this release does not force re-pairing when
  HomeKit lands later.
- Back up the whole data directory before trying it anyway.

## Trying it

Images (multi-arch amd64 / arm64, pick either registry):

```sh
docker pull ghcr.io/izerok/frigate-notify-plus:v1.0.0-rs.2
# or the Docker Hub mirror:
docker pull zerozzcc/frigate-notify-plus:v1.0.0-rs.2
```

The rolling branch-head tag is `rust-edge` on both registries and
can change at any time; pin `v1.0.0-rs.2` for a fixed version. Do
not use `latest` to try the Rust build — it is still the Go
release.

Start from the bundled `docker-compose.rust.yml` example (the
data directory must be writable by the non-root user
65534:65534):

```sh
mkdir -p ./data && sudo chown 65534:65534 ./data
docker compose -f docker-compose.rust.yml up -d
```

Bare binaries are in the GitHub prerelease tarballs (one per
architecture, with the compose example and these notes); verify
them against `sha256sums.txt`.

When connecting Frigate, the form is the main path: after you
enter the Frigate address it tries to detect and prefill the
message server, and if detection fails it opens a plain-language
form. Deployments without MQTT must enable MQTT on the Frigate
side first; there is no polling fallback in this release.

## Rolling back

- Stop the prerelease container and switch back to the Go image
  (`latest` or your previous version tag) pointed at your
  **original** data directory. Try the prerelease with a separate
  data directory; do not mix it with the one in production use.
- If you edited config in the prerelease, unknown keys and
  unsupported-channel configuration remain in the file and the Go
  release can keep reading it; Rust-only optional keys such as
  `alerts.mute.*` are kept verbatim but inert under Go. Back up
  before rolling back anyway.

## Known limits / unverified list

- Retry-queue viewing/retry, disconnect-backfill status,
  backup/restore, diagnostics bundles, full channel-field
  editing, scheduled-mute / scene / escalation / signal-rule
  editing, full connection-field editing, and the noise-report
  page: API or UI not delivered yet, labelled in the UI with
  their milestone (M3 or a later batch), never shown as fake
  data.
- Real Frigate / real MQTT broker / real channel sends / real
  GenAI are not yet device-verified (current evidence: local mock
  end-to-end chain, 34 shadow cases, 780 template differential
  renders); the HA discovery payload has not been
  capture-compared against Go.
- Changes during a disconnect can be missed (backfill is M3);
  the UI copy says so.
- Good-to-use confirmation belongs to real-device trial feedback;
  do not deploy this as a production release for critical use.
