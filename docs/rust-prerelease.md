# Rust 候选版说明（v1.0.0-rc.1）

> 这是 Rust 重构的 M3 候选版（rc.1）。它仍是 prerelease，
> **不承诺存量原地升级**：现有 Go 版安装请继续用 `latest` 镜像，
> 不要把本候选版直接套到正在用的数据目录上。`latest` 在正式版
> 发布前始终指向 Go 版。试用请用单独的数据目录，试用前整目录备份。

## 这是什么

- 简易模式五页 + 首装向导，高级模式 5 组 11 页（总览 / 规则与
  过滤 / 静默与场景 / 合并与分组 / 渠道 / 改道与补推 / 账本 /
  链路诊断 / 连接 / HomeKit 与开关 / 系统设置），真数据真编辑，
  无假控件；链路诊断为图形拓扑页，未知段显灰不假绿。
- 高级判定全量：静默四层、visit 合并、跨相机 incident 分组、
  cooldown、每小时上限、威胁路由与优先级、GenAI 描述/原地
  更新/等待、升级发送、备用改道、静默后汇总、威胁重提醒与
  确认、区域/子标签/车牌过滤、分类/音频/语义触发信号；判定链
  逐 gate 落账本。账本含筛选/搜索/分页、详情判定链、导出、
  反馈标记与噪声报告。开关体系、MQTT 主题与 HA 发现按 Go 版
  承接。改参预演只读重判，未知维度明示 unknown。
- 模板 Go 兼容层：780 条渲染与 Go `text/template` 字节级对拍，
  输出分歧 0；已知长尾（`%#v` 类型名、UTF-8 切片、错误文案）
  迁移扫描会明示。
- M3 新增：补推队列（默认关，失败投递持久化重试；Pushover
  紧急优先级与 SMTP 永不入队）、备用渠道改道、MQTT 断联回补
  （默认关）、断联告警（Frigate/MQTT/相机三源，默认关，只受
  全局开关门控）、外部心跳（monitor，URL 为密钥，不出现在
  状态/日志/配置接口）、备份/恢复、口令加密导出（Argon2id +
  XChaCha20-Poly1305）、诊断包、Frigate profile 双向、更新
  横幅（只提示不自更新）、Telegram 内联按钮与 ntfy/Gotify
  动作按钮、Bark/ntfy 确认同步。

## 渠道范围与行为变化（重要）

- 12 个渠道全部可发送：Telegram、Bark、ntfy、Gotify、Discord、
  SMTP 邮件、Webhook、Pushover、Apprise API、Mattermost、
  Matrix、Signal；简易模式亦可编辑全部 12 个。
- **Matrix E2EE 例外**：加密房间明确不支持——发送显式失败
  （`matrix_e2ee_unsupported`，不进补推队列），绝不向加密房间
  发明文、绝不假装成功；加密状态无法确认时同样停止发送。
  请用未加密房间或换渠道。Go 版 `matrix.db` 加密存储已放弃。
- **SMTP 明文凭证强制 TLS（行为变化）**：除 `-noenc`/`noauth`
  外的凭证机制现在强制 TLS；旧配置 `tls=false + plain + 凭证`
  会显式失败，不再明文发凭证。需要明文的内网中继请显式改
  `plain-noenc`/`login-noenc` 并知悉风险。
- **SMTP authtype 支持集**：plain / plain-noenc / login /
  login-noenc / noauth / xoauth2（实测支持，password 字段填
  OAuth2 access token，token 获取/刷新由用户侧负责）/
  autodiscover。cram-md5、scram-sha-1、scram-sha-256（含 -plus）
  明确不支持，配置校验与迁移报告会点名警告，发送显式失败。
- **动作按钮兼容**：Telegram 按钮为 fn2 签名回调；Go 时代 fn1
  无签名按钮仍可点、账本可见（legacy 标记），但长期接受存在
  重放窗口，属 Go parity 风险。ntfy/Gotify 按钮需配
  `alerts.actions.callback_base_url` 为手机可达地址。
- **`actions_secret` 不导出**：默认备份与加密导出都不含动作
  签名密钥。本机恢复后旧按钮继续有效；跨机恢复后旧按钮失效，
  需重新触发通知（设计如此，SPEC §6.4）。
- 默认备份不含 HomeKit 配对/控制台密码哈希/动作密钥，但含
  config 内渠道凭证，请按密钥文件保管；跨机迁移用加密导出
  （口令 ≥8 位，无找回）。

## HomeKit

- 本版不带 HomeKit 协议（M4 提供，Null bridge）。`homekit/`
  配对数据默认零触碰，仅显式加密导出/导入可搬运；开关 aid 表
  原样保留。试用前仍建议整目录备份一份。

## 怎么试

镜像（双架构 amd64 / arm64，任选其一）：

```sh
docker pull ghcr.io/izerok/frigate-notify-plus:v1.0.0-rc.1
# 或 Docker Hub 镜像：
docker pull zerozzcc/frigate-notify-plus:v1.0.0-rc.1
```

跟随分支头的滚动标签是 `rust-edge`（同上两个仓库），可能随时
变化；要固定版本请用 `v1.0.0-rc.1`。不要用 `latest` 试 Rust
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

- 停掉候选版容器，换回 Go 镜像（`latest` 或你原来的版本标签）
  并指向**原来的数据目录**即可；试用请用单独的数据目录，
  不要与正式在用的目录混用。
- 若已在候选版里改过配置，未知项与渠道配置仍保留在文件中，
  换回 Go 版可继续读取；`alerts.mute.*` 等 Rust 新增可选键
  会被 Go 版原样保留但不生效。回滚前仍建议备份。

## 已知边界 / 未验清单

- 真渠道真发（12/12 目前为 mock 验证）、真 Frigate/MQTT
  broker、真 Telegram bot 回调、真 HomeKit（M4）、arm64/musl
  真机冒烟均未完成真机验证；当前证据为本地 mock 全链、种子
  真后端、影子对拍 34 例与模板差分 780 条。
- 向导第 3 步仍仅常用 7 渠道；sentinel/monitor/断联明细无
  独立 UI 消费（链路页呈现开关态）。
- 好用确认归真机试用反馈（当前为零）；不要把本版当作正式版
  部署到关键场景。

---

# Rust release candidate notes (v1.0.0-rc.1)

> This is the M3 release candidate (rc.1) of the Rust rewrite. It
> is still a prerelease and does **not** promise in-place upgrade
> of existing installs: current Go installs should stay on the
> `latest` image and should not point this candidate at a live
> data directory. `latest` remains the Go release until GA. Try
> it with a separate data directory, and back the whole directory
> up first.

## What this is

- Five simple-mode pages plus the first-run wizard, and advanced
  mode: 5 groups, 11 pages (overview, rules & filters, silence &
  scenes, merging & grouping, channels, reroute & retry, ledger,
  link diagnostics, connection, HomeKit & switches, system) —
  real data, real editing, no fake controls. Link diagnostics is
  a graphical topology page; unknown segments render grey, never
  fake-green.
- The full judgement funnel (four silence layers, visit merging,
  cross-camera incident grouping, cooldown, hourly caps, threat
  routing, GenAI describe/update/hold, escalation, standby
  reroute, silence recap, re-remind/ack, zone/sublabel/plate
  filters, classification/audio/semantic signals) with every gate
  in the ledger; ledger search/export/feedback/noise report; the
  switch system with Go-compatible MQTT/HA discovery topics;
  read-only change-preview replay with explicit unknowns.
- The Go template compatibility layer: 780 renders byte-compared
  against Go `text/template`, zero output divergence; known long
  tail (`%#v` type names, UTF-8 slicing, error wording) is
  flagged by the migration scan.
- New in M3: redelivery queue (off by default; Pushover emergency
  priority and SMTP never queue), standby reroute, MQTT backfill
  (off by default), disconnect alerts (Frigate/MQTT/camera, off
  by default, gated by the global switch only), external
  heartbeat (monitor; the URL is a credential and never appears
  in status/logs/config APIs), backup/restore, passphrase-sealed
  export (Argon2id + XChaCha20-Poly1305), diagnostics bundle,
  Frigate profile read/write, update banner (notify only, never
  self-updates), Telegram inline buttons and ntfy/Gotify action
  buttons, Bark/ntfy ack sync.

## Channel scope and behaviour changes (important)

- All 12 channels send: Telegram, Bark, ntfy, Gotify, Discord,
  SMTP email, Webhook, Pushover, Apprise API, Mattermost, Matrix,
  Signal; simple mode can edit all 12.
- **Matrix E2EE exception**: encrypted rooms are explicitly
  unsupported — sending fails with `matrix_e2ee_unsupported`
  (never queued), plaintext is never sent into an encrypted room,
  and success is never faked; an unconfirmable encryption state
  also stops the send. Use an unencrypted room or another
  channel. The Go `matrix.db` crypto store is abandoned.
- **SMTP plaintext credentials now require TLS (behaviour
  change)**: credential mechanisms other than `-noenc`/`noauth`
  force TLS; an old `tls=false + plain + credentials` config now
  fails explicitly instead of sending credentials in cleartext.
  For a plaintext LAN relay, switch explicitly to
  `plain-noenc`/`login-noenc` and accept the risk.
- **SMTP authtype support set**: plain / plain-noenc / login /
  login-noenc / noauth / xoauth2 (measured as supported; put the
  OAuth2 access token in the password field — token acquisition
  and refresh stay on your side) / autodiscover. cram-md5,
  scram-sha-1 and scram-sha-256 (incl. -plus) are explicitly
  unsupported: validation and the migration report name them and
  sending fails explicitly.
- **Action-button compatibility**: Telegram buttons are fn2
  signed callbacks; Go-era fn1 unsigned buttons still work and
  are ledger-visible (legacy marker), with a long-lived replay
  window kept for Go parity. ntfy/Gotify buttons need
  `alerts.actions.callback_base_url` set to a phone-reachable
  address.
- **`actions_secret` is never exported**: neither default backups
  nor the sealed export carry the action signing secret. Buttons
  keep working after a same-machine restore; after a cross-machine
  restore old buttons stop working and need a fresh notification
  (by design, SPEC §6.4).
- Default backups exclude HomeKit pairing, the console password
  hash and the action secret, but do contain channel credentials
  from the config — store them like secret files. Use the sealed
  export for cross-machine moves (passphrase ≥ 8 chars, no
  recovery).

## HomeKit

- No HomeKit protocol in this release (M4; Null bridge).
  `homekit/` pairing data is untouched by default and only moves
  via the explicit sealed export/import; the switch aid table is
  preserved. Back up the whole data directory before trying it
  anyway.

## Trying it

Images (multi-arch amd64 / arm64, pick either registry):

```sh
docker pull ghcr.io/izerok/frigate-notify-plus:v1.0.0-rc.1
# or the Docker Hub mirror:
docker pull zerozzcc/frigate-notify-plus:v1.0.0-rc.1
```

The rolling branch-head tag is `rust-edge` on both registries and
can change at any time; pin `v1.0.0-rc.1` for a fixed version. Do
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

- Stop the candidate container and switch back to the Go image
  (`latest` or your previous version tag) pointed at your
  **original** data directory. Try the candidate with a separate
  data directory; do not mix it with the one in production use.
- If you edited config in the candidate, unknown keys and channel
  configuration remain in the file and the Go release can keep
  reading it; Rust-only optional keys such as `alerts.mute.*` are
  kept verbatim but inert under Go. Back up before rolling back
  anyway.

## Known limits / unverified list

- Real channel sends (12/12 is mock-verified so far), a real
  Frigate/MQTT broker, a real Telegram bot, real HomeKit (M4)
  and arm64/musl device smoke are not yet device-verified;
  current evidence is the local mock chain, a seeded real
  backend, 34 shadow cases and 780 template differential renders.
- Wizard step 3 still lists only the common 7 channels;
  sentinel/monitor/disconnect detail has no dedicated UI consumer
  yet (the link page shows switch state).
- Good-to-use confirmation belongs to real-device trial feedback
  (currently zero); do not deploy this as a production release
  for critical use.
