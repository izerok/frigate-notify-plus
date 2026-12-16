# Changelog

## [v0.23.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.23.0) - Dec 16 2026

「时钟可见·数字对账」第十八轮：按什么时间生效说清，同屏数字同源，失败不再装成功，症状词搜得到。静默时段、定时静默、统计摘要一直按服务器本地时走，但界面从不显示服务器时区——容器没设 `TZ` 时是 UTC，用户按手机时间填 23:00–07:00 会整体错位且无处可查；现在全局静默时段卡、定时静默卡、统计摘要卡与备份与安全页都显示「按服务器时间 {时区}（现在 HH:MM）生效」，与浏览器时区不一致时明示按服务器时间算（`/api/v1/status` 新增 `server_time`/`server_timezone`/`server_tz_offset_minutes`，additive；纯解释层，判定不变）。总览近 24 小时趋势此前用最新 100 条历史镜像算，日发超过 100 条静默少算、与同屏 24 小时账本汇总对不上；账本 summary 新增 `sent_by_hour` 24 小时桶（sent+partial、合并计数），趋势改吃账本桶与扰动卡同源，标签带账本总发送数（旧后端无字段时才回退镜像）。账本汇总加载失败不再清空 chips 冒充没数据、「为什么没发」条也不再留旧结论，两处同换错误行+重试；「立即检查更新」失败明说并在版本盒保留「这次检查没查成…下面是上次结果」，不再像刚确认最新。症状搜索补齐审计零命中词：没图/看不到图/图片不显示/高清/模糊、通知延迟/太慢、没解说/没有描述、只发严重/严重才发、只报人/只看人/车牌/音频/声音事件、按钮没反应/回调、时间不对/时区、忘记密码、导出/导入配置、转码/视频片段、配置档、断连、测试通知、每日总结/统计摘要及英文对应词，首命中直达能修它的设置。现行文案术语定版「断联」（UI、后端断联告警标题、README 与 docs；旧账本 detail 双拼写仍可渲染，搜索双词都钉；历史 changelog 条目保留当时用词）。全部 toast 改显式类型（131 处），不再靠正则猜颜色，含「失败/failed」的成功消息保持绿色；静默乐观行残缺 HTML 修复。存量零迁移、零新配置键、判定行为零变更。诚实限制：真机时区错位实景（容器未设 TZ + 手机异时区）与真渠道未验；跨相机事件分组、规则预演、可靠性一键包不在本轮；全局静默时段只拦新事件的行为仍未改、待拍板；好用仍待真机确认，不宣称完成。

"Clock visible, numbers reconciled" round 18: say which clock a schedule runs on, draw same-screen numbers from one source, stop failures dressing as success, and make symptom words searchable. Quiet hours, timed mute and the statistics digest always ran on server local time, but the console never showed the server timezone — a container without `TZ` is UTC, so 23:00–07:00 typed from a phone silently shifted with nowhere to check; the global quiet-hours card, timed-mute card, statistics-digest card and Backup & security now show "runs on server time {tz} (now HH:MM)" and warn when this device's timezone differs (`/api/v1/status` gains additive `server_time`/`server_timezone`/`server_tz_offset_minutes`; explanation only, gating unchanged). The overview 24-hour trend was computed from the newest-100 history mirror and silently undercounted days with more than 100 sends, disagreeing with the 24-hour ledger summary beside it; the ledger summary gains `sent_by_hour` (24 hourly sent+partial buckets, coalesced repeats counted) and the trend now draws from it — the same source as the disturbance card — with the ledger total in its label (the mirror remains only as a fallback for old backends). A failed ledger-summary load no longer clears the chips into "no data" or leaves an old why-not conclusion: both show an error line with retry. A failed forced update check now toasts and stays in the version box as "this check did not get through — below is the last result", never looking like a fresh "up to date". Symptom search covers the audit's zero-hit words — no image/blurry, notification delay, no description, severe only, people only, licence plate, audio event, button does nothing, wrong time/timezone, forgot password, export/import config, transcode, callback, config set, disconnect, test notification, daily summary, plus the Chinese equivalents — landing first on the setting that fixes each. Current wording settles on 断联 for disconnects (UI, backend alert titles, README and docs; legacy ledger details still render, search pins both spellings, historical changelog entries keep their original wording). Every toast (131 call sites) now passes an explicit kind instead of regex-guessing colour, so a success containing "failed" stays green; the optimistic mute row's malformed HTML is fixed. Zero migration, no new config keys, no gating behaviour changes. Honest limits: a real timezone-mismatch scene (container without TZ, phone in another zone) and real channels are unverified; cross-camera grouping, rule replay and a one-tap reliability pack are not in this round; global quiet hours still stop new events only, behaviour unchanged pending a decision; good-to-use still awaits real-device confirmation and is not claimed complete.

## [v0.22.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.22.0) - Dec 16 2026

「静默讲清·断联回补」第十七轮：静默吞了什么说清，断联漏了什么补回且不重响。已发告警的 GenAI 更新被定时静默或渠道静默时段全拦时，账本给出专属人话——更新没发出去、原消息保持不变、静默至几点（`detail_code=muted_update`，reason_code 不变）；等 GenAI 的首发（hold）在静默期被拦单独点名（`held_muted`），不与更新混同；静默结束补报新增被吞更新计数（仅更新被吞也会补报，旧补报状态文件零迁移）。定时静默卡新增折叠四层对照表（定时静默/全局静默时段/渠道静默时段/开关 × 新事件/GenAI 更新/升级提醒/断联告警），并如实写明**全局静默时段目前只拦新事件，已发告警的更新和纯音频仍会到**——本轮只解释、未改行为，是否改拦待拍板。新增可选 **MQTT review 回补**（新键 `alerts.general.mqtt_backfill.enabled`，默认关；关时不拉 API、不写状态文件，行为与 v0.21 一致）：MQTT 重连或进程启动时（reviews 模式）向 Frigate 拉取缺口（水位持久化、拉取窗封底 6 小时/上限 200 条），45 分钟内逐条最多补 5 条、走全部门禁按当前开关/静默复检，超量合并一条汇总；账本已记录的 review 跳过不重响；补回处理/跳过已发/过期未补三数写进总览、回补卡与账本（空跑不记账），补回条目标「断联补回」；`GET /status` 与 `GET /delivery_queue` 新增 `mqtt_backfill` 快照（additive）。搜索补齐漏报/回补/没更新/静默了还响与 missed/backfill/update not sent 首命中回补卡/定时静默（此前零相关命中）。存量零迁移。诚实限制：真 Frigate/broker 断联与真渠道更新编辑未验；回补按 review 最终态重放（升级过程不重建）；过期数只覆盖拉回窗口内的；events 模式无回补；全局静默时段行为未改待拍板；好用仍待真机确认，不宣称完成。

"Silence explained + backfill" round 17: say what a mute swallowed, and recover what an outage dropped without ringing twice. When a timed mute or a channel quiet-hours window swallows the GenAI update of an already-sent alert, the ledger now says so in plain words — the update never went out, the original message stays unchanged, muted until when (`detail_code=muted_update`, reason_code unchanged); a held first alert waiting on GenAI that a mute drops is named separately (`held_muted`), not confused with an update; the silence-end recap counts swallowed updates (and fires even when only updates were swallowed; old recap state needs no migration). The timed-mute card gains a folded four-layer table (timed mute / global quiet hours / channel quiet hours / switches × new events / GenAI updates / escalation / disconnect alerts) that honestly states **global quiet hours only stop new events today — updates of already-sent alerts and audio-only alerts can still arrive**; this round explains only and does not change that behaviour, which awaits a decision. New opt-in **MQTT review backfill** (`alerts.general.mqtt_backfill.enabled`, off by default; while off it makes no API calls and writes no state file, matching v0.21): on MQTT reconnect or startup (reviews mode) it pulls the gap from Frigate (persisted watermark, 6-hour pull floor, 200-entry cap), replays at most 5 entries within 45 minutes through all gates re-checked against current switches/mutes, folds overflow into one summary, skips reviews the ledger already recorded, and reports recovered / skipped-already-sent / expired counts on the overview, the backfill card and the ledger (empty runs write no ledger entry); recovered entries are labelled "recovered after outage"; `GET /status` and `GET /delivery_queue` gain an additive `mqtt_backfill` snapshot. Search learns missed alert / backfill / update not sent (and the Chinese equivalents), landing on the backfill card or timed mute first instead of zero relevant hits. Zero migration. Honest limits: real Frigate/broker outages and real-channel update edits are unverified; backfill replays each review's final state (the escalation path is not rebuilt); the expired count only covers the pulled window; events mode has no backfill; global quiet-hours behaviour is unchanged pending a decision; good-to-use still awaits real-device confirmation and is not claimed complete.

## [v0.21.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.21.0) - Dec 16 2026

「手动出口」第十六轮：自动补推之外给人两个按钮，渠道坏到什么程度说清。待补推从一句话升级为补推卡逐条列表（渠道/相机/已试次数/下次时间/失败分类人话，最多显示 10 条余数明示），每条「立即重试」跳过退避现在就发——开关/静默门禁复检与同档案 FIFO 顺序照常，不插队；「取消这条」经确认弹窗丢掉误报，账本记 `manual_cancelled` 不静默消失，开关关着暂停时也能取消清理；正在发送的条目两个动作都拒绝（可能已送达，以真实结果记账）。新接口 `POST /api/v1/delivery_queue/retry|cancel`（只收条目 id，不收载荷/地址；未知 id 404、关着重试 409、发送中 409）。渠道状态新增连续失败计数 `consecutive_failures`（成功清零、累计不变），总览异常整句追加「已连续失败 N 次」。搜索补齐立即重试/取消补推/连续失败/渠道挂了与 retry now/cancel resend/consecutive failures 首命中补推卡（此前零相关命中）。零新配置键、零迁移；补推关着时除显式取消外与 v0.20 一致。好用仍待真机/真渠道确认，不宣称完成；手动重发已过期条目、渠道熔断、MQTT 断联期 review 回补未含。

"Manual exit" round 16: two buttons beside the automatic resend, and channel health that says how bad it is. Pending resends go from one sentence to a per-entry list on the delivery card (channel / camera / attempts / next try / classified failure in plain words, first 10 shown with the remainder stated), each with Retry now — skip the backoff and send immediately, with switch/mute gates re-checked and per-profile FIFO order kept, no queue-jumping — and Cancel this one, which confirms first, drops a false alarm, and records `manual_cancelled` in the ledger instead of vanishing silently; cancelling also clears a paused queue while the switch is off. An entry already sending refuses both actions (it may have delivered; the real outcome is recorded). New endpoints `POST /api/v1/delivery_queue/retry|cancel` take only the entry id, never a payload or address (unknown id 404, retry while off 409, in-flight 409). Channel status gains `consecutive_failures` (reset on success, cumulative count unchanged) and the overview sentence carries the streak. Search learns retry now / cancel resend / consecutive failures (and the Chinese equivalents), landing on the delivery card first instead of zero relevant hits. Zero new config keys, zero migration; with resending off, behaviour matches v0.20 apart from the explicit cancel. Good-to-use still awaits real-device/real-channel confirmation; not claimed complete. Manual resend of expired entries, channel circuit-breaking and MQTT review backfill during outages are not in this round.

## [v0.20.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.20.0) - Dec 16 2026

「投递层」第十五轮：上一轮补了发不出去的出口（改道/补报/再提醒），这一轮补投递本身——失败要看得见、渠道恢复要补得上、心跳与断联状态要诚实。全部默认关，存量行为变化为零。投递结果回写历史：12 个渠道的失败都记结构化分类（`error_category`/`http_status`/`retryable`，错误只存分类代码如 `http_503`/`network`/`timeout`/`config`，绝不存目标 URL 与密钥），历史四态——已送达（补推后已送达+次数）/待补推（下次时间+分类）/失败（分类人话）/已过期未补推。待补推队列（`alerts.general.delivery_retry{enabled=false, max_age_hours=6, max_entries=100}`，默认关）：可重试失败（传输错误/408/425/429/5xx）的普通告警与断联/恢复告警入队，退避 30 秒→封顶 30 分钟+抖动、`Retry-After` 优先，per-profile FIFO 单飞、全局并发 ≤2，队列文件只存事件元数据与档案引用（无 payload/URL/快照字节，补推时重拉快照、拉不到发纯文本），重启续补，过期/超上限丢弃并记历史不静默消失；补推前复检开关与静默，不重复消费冷却与小时上限。诚实限制：at-least-once，崩溃窗口可能重复 1 条；SMTP、Pushover 紧急优先级、测试、GenAI 更新、升级、摘要、再提醒永不入队；备用渠道已送达则主渠道不入队（零重复）。HTTP 层随队列开关：429/503/504 请求内退避重试并读 `Retry-After`（500/502 不在请求内重发防已接受后重复，进队列），开关关时与旧行为逐项一致。外部心跳（`monitor`）：修失败状态被无条件覆盖为 ok 的 bug，改热加载（改配置 ≤1 秒生效免重启），失败 1 次快速重试，控制台新增心跳卡片（地址打码 host/••••、测试按钮只 ping 已保存地址不接受请求体 URL、状态整句含上次成功与连续失败数、period/grace 人话：接收端宽限至少 2–3 倍间隔）。断联恢复：状态持久化（`disconnect_state.json`，仅断联告警开时写），重启不丢已告警故障的恢复通知、启动宽限内不误报；可选长故障提醒 `reminder_minutes`（默认 0=永不）。控制台：提醒规则页一个补推总开关（高级数折叠）+待补推整句、心跳卡、断联提醒字段，搜索补推/心跳/断联恢复/retry/heartbeat 首命中对应卡片，深链 `#/policy/general/delivery|heartbeat|disconnect`，i18n 新增 76 键中英 parity。新键均为可选，存量零迁移。好用仍待真机/真渠道确认，不宣称完成；手动重发、渠道熔断、MQTT 断联期 review 回补未含。

"Delivery layer" round 15: the previous round added exits for undeliverable alerts (reroute/recap/re-reminder); this round fixes delivery itself — failures must be visible, a recovered channel must catch up, heartbeat and disconnect state must be honest. All off by default, zero behaviour change for existing installs. Delivery results write back to history: failures from all 12 channels record a structured classification (`error_category`/`http_status`/`retryable`; the error is only a category code such as `http_503`/`network`/`timeout`/`config`, never the target URL or secret), and history shows four honest states — delivered (including after redelivery, with attempts), waiting to redeliver (next time + category), failed (plain-language category), expired without redelivery. Retry queue (`alerts.general.delivery_retry{enabled=false, max_age_hours=6, max_entries=100}`, off by default): retryable failures (transport errors / 408 / 425 / 429 / 5xx) of ordinary and disconnect/recovery alerts queue up and redeliver with backoff from 30s capped at 30 minutes plus jitter, `Retry-After` first, per-profile FIFO single-flight, global concurrency ≤2; the queue file stores only event metadata and profile references (no payload/URL/snapshot bytes; snapshots are re-fetched on redelivery, plain text if unavailable), survives restarts, and expiry/overflow drops are recorded in history, never silent; switches and mutes are re-checked before redelivery, cooldown and hourly caps are not consumed twice. Honest limits: at-least-once, so a crash at the wrong moment can repeat one alert; SMTP, Pushover emergency priority, tests, GenAI updates, escalations, summaries and re-reminders never queue; if a standby channel already delivered, the primary never queues (zero duplicates). HTTP layer follows the queue switch: 429/503/504 retry in-request with backoff and `Retry-After` (500/502 are not resent in-request, to avoid duplicates after acceptance; they go to the queue), and with the switch off behaviour is identical to before. External heartbeat (`monitor`): fixes the bug where failure state was unconditionally overwritten with ok, hot-reloads config (≤1s, no restart), one quick retry on failure, and a new console card (masked host/•••• URL, test button that only pings the saved address and accepts no URL in the request, plain-sentence state with last success and consecutive failures, period/grace guidance: receiver grace at least 2–3× the interval). Disconnect recovery: state persists (`disconnect_state.json`, written only when disconnect alerts are on), so a restart no longer loses the recovery notice for an already-alerted outage and never false-alarms inside the startup grace; optional long-outage reminder `reminder_minutes` (default 0 = never). Console: one retry switch on the policy page (advanced numbers folded) with a plain-sentence queue state, heartbeat card, disconnect reminder field; search for retry/heartbeat/补推/心跳/断联恢复 lands on the matching card, deep links `#/policy/general/delivery|heartbeat|disconnect`, 76 new i18n keys with zh/en parity. New keys are optional, zero migration. Good-to-use still awaits real-device/real-channel confirmation; not claimed complete. Manual resend, channel circuit-breaking and MQTT review backfill during outages are not in this round.

## [v0.19.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.19.0) - Dec 16 2026

「投递闭环」第十四轮：界面层异常已经诚实，这一轮补投递层——发不出去、静默期间发生了什么、发出去没人看，三件事各有一个出口，全部默认关，存量行为变化为零。静默结束补报（`alerts.general.silence_recap.enabled`，默认关）：全部静默/单相机静默/静默时段期间被拦事件按范围累积（同 review 只计一次），手动解除立即补报、到期与时段结束由 watcher 补报，只发 1 条汇总（数量/最高威胁/相机/对象/时段），没拦下不发，状态持久化重启不丢，补报尊重全局开关/仍在生效的静默/每小时上限，发与不发都记账本（kind `silence_recap`）。渠道失效改道（每档案 `fallback: {provider, index}`，默认无）：仅当主渠道失败且其他渠道也没送达时改道一次，只改一跳、已送达绝不重复响、同一备用只改一次，备用可为未启用待命档案（渠道开关关着仍阻断），测试与 GenAI 更新不改道，账本行级显示「已改道到 X」、详情带来源与主渠道错误，未知/越界/自指备用保存时拒绝。高威胁再提醒（`alerts.general.threat_reremind`，默认关，默认每 10 分钟至多 2 次，硬顶间隔 5–60 分钟/1–3 次/全系统每小时 6 次/并发链 8 条）：只对已实际送达的 Critical 告警 arm，每 review 一次、后续更新不续命；重复走同一投递漏斗（开关/静默/静默时段/每小时上限全生效，被拦即停不补发），确认（按钮或控制台历史新增确认）/静默/关开关/次数满/重启即停链，账本 kind `reremind` 可查。控制台：策略页补报开关、渠道卡改道下拉、威胁段再提醒开关+间隔/次数、历史 Critical 未确认条目确认动作，中英严格分开（i18n 1866=1866）。新键均为可选，存量零迁移。好用仍待真机确认，不宣称完成；重试队列/外部心跳/断联恢复通知未含，排下轮。

"Delivery closure" round 14: the interface layer already reports failure honestly; this round closes the delivery layer — could not send, what happened while muted, sent but nobody saw it — each with one exit, all off by default, zero behaviour change for existing installs. Silence-end recap (`alerts.general.silence_recap.enabled`, off by default): events held back by a global mute, a per-camera mute or quiet hours accumulate per scope (one count per review); unmuting recaps immediately, expiry and quiet-hours end recap via a watcher; exactly one summary (count / highest threat / cameras / labels / window), nothing held back means nothing sent, state persists across restarts, the recap respects the global switch, still-active mutes and the hourly cap, and sent or dropped it is recorded (kind `silence_recap`). Standby rerouting (per-profile `fallback: {provider, index}`, none by default): reroutes once only when the primary failed and no other channel delivered, one hop, never a duplicate ring, the same standby is used at most once per alert, the standby may be a disabled profile kept for this (a closed channel switch still blocks it), tests and GenAI updates never reroute, the ledger row says "rerouted to X" with source and primary error in the detail, and unknown/out-of-range/self-referencing standbys are rejected on save. Critical re-reminders (`alerts.general.threat_reremind`, off by default, every 10 minutes up to 2 repeats, hard caps 5–60 minute interval / 1–3 repeats / 6 per hour system-wide / 8 concurrent chains): arms only on a Critical alert that actually delivered, once per review, later updates never extend it; repeats go through the same delivery funnel (switch, mutes, quiet hours and the hourly cap all apply; blocked means the chain stops, no catch-up), and acknowledgement (buttons or the new console history action), muting, switching it off, exhausting the repeats or restarting stops the chain, all visible in the ledger (kind `reremind`). Console: recap switch on the policy page, reroute dropdown on each channel card, re-reminder switch with interval/count on the threat section, acknowledge action on unacknowledged Critical history rows; Chinese and English strictly separated (i18n 1866=1866). New keys are optional, zero migration. Good-to-use still awaits real-device confirmation; not claimed complete. Retry queue, external heartbeat and disconnect-recovery notices are not in this round; they are queued next.

## [v0.18.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.18.0) - Dec 16 2026

「诚实状态」第十三轮：状态不再假绿，改参不用等一天。静默/撤销/失败回滚同帧重渲染总览各面，假绿窗 30 秒→0 秒，pill 改黄「全部静默到 HH:MM」；静默可带可选原因（维护/客人/睡觉/其他），各处显示原因+到期自动恢复，快速静默仍 1 点。零渠道 pill 中性灰「未配置渠道」；哨兵「现在正常」、今日失败降黄，时间窗一眼分清。威胁页逐渠道预览普通/可疑/严重在手机上的实际效果（读表单现值、静默时段全压下明示）。策略页「用昨天数据预演」按现值回放昨日已发送（模拟 20 条→均衡约 2 条，粗略口径明示）。移动菜单上翻、控件≥32px、引导第 4 步单一主动作、保存脏态分级。零新配置键（静默原因为 mute.json 可选字段），存量零迁移。好用仍待真机确认，不宣称完成。

"Honest state" round 13: state stops faking green, and tuning no longer means waiting a day. Mute / unmute / failed-mute rollback repaint every overview surface in the same frame (fake-green window 30s → 0s) and the pill turns yellow "All muted until HH:MM"; a mute can carry an optional reason (maintenance / guests / sleeping / other) shown with its expiry everywhere, quick mute still one tap. No channels means a neutral grey "No channels yet" pill; the sentinel says "OK now" and turns yellow when today had failures, so time windows read at a glance. The threat page previews per enabled channel what ordinary / suspicious / severe does on your phone, from the form's current values, quiet-hours suppression spelled out. The policy page replays yesterday's sent alerts against on-screen values before saving (simulated 20 → about 2 on Balanced, rough edges stated). Mobile menus flip up, controls are at least 32px, wizard step 4 has one primary action, the save button shows its dirty count. Zero new config keys (mute reason is an optional mute.json field), zero migration. Good-to-use still awaits real-device confirmation; not claimed complete.

## [v0.17.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.17.0) - Dec 16 2026

「一次到访一条」第十二轮：防刷屏合并、为什么没发、静默哨兵、首屏三问四件套。同相机同标签静默窗内重复合并为一条、停下后一条汇总（持续时长+次数），策略页安静/均衡/灵敏/不合并三档代替秒数（洪泛模拟 10 分钟 20 条→均衡 1+1）；已设冷却的存量配置节奏不变、合并暂不启用并明示，选档后两门叠加。账本顶部「最近为什么没发」聚合条（24h 主要抑制原因×次数+失败数，一点过滤），逐条修复补齐合并抑制。静默哨兵：断连监控改常观察（告警仍按原开关），总览 Frigate/MQTT/相机/渠道绿黄红一义+断联时长。首屏三问置顶：要处理吗/静默状态/最近发了什么。新增可选键 `alerts.general.visit_merge`，存量零迁移。好用仍待真机确认，不宣称完成。

"One visit, one alert" round 12: visit merging, why-not, silent-failure sentinel and first-screen three questions. Repeat alerts for the same camera and label inside a quiet window merge into one, followed by a single summary (duration + count) when activity stops; Quiet / Balanced / Sensitive / Off on the policy page replaces tuning seconds (flood simulation: 20 alerts in 10 minutes → 1 + 1 summary on Balanced). Existing configs with a cooldown keep their exact rhythm with merging off and clearly labelled, until a level is chosen and both gates stack. The ledger gains a "why not lately" aggregate strip (top held-back reasons of 24h with counts plus failures, one tap to filter) and a fix shortcut for visit-merged rows. The sentinel watches disconnects continuously (alerts still follow the existing switch) and shows Frigate / MQTT / cameras / channels in one green-yellow-red language with downtime. Three questions top the overview: anything to handle, mute state, last sent. One new optional key `alerts.general.visit_merge`, zero migration. Good-to-use still awaits real-device confirmation; not claimed complete.

## [v0.16.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.16.0) - Dec 16 2026

「只说一遍」第十一轮：社区学习审计 + 四旅程找茬的排名项落地。诚实链此前已强，这一轮治「说得多、重复说」与假预选：向导节奏卡真预选（不点完成也写冷却 60+上限 30，预选态从已保存配置推导、存量不改写）、总览去重（需要处理 3→1、最近投递 2→0、今日失败 4→2、页高 1313→1219px）、问通知一下直开、过期/未知中性灰不假绿+首载全断单一错误卡、策略页冷却/上限首屏、移动删除弹窗取消在上、切语言关菜单回焦点、行菜单第二下不被吞、Review/Alert 人话、标题位置在前一键模板。零新配置键、存量零迁移。好用仍待真机确认，不宣称完成。

"Say it once" round 11: ranked items from a community-learning audit and a four-journey fault-finding audit. The honesty chain was already strong; this round fixes repetition and fake pre-selection: the wizard pace card truly pre-selects (finishing untouched writes cooldown 60s + cap 30/hour, state derived from saved config, existing values never rewritten), the overview deduplicates (needs-attention 3→1 mentions, last delivery 2→0 outside the list, today's failures 4→2, page 1313→1219px), Ask opens in one tap, unknown/stale is neutral grey and never fake-green with a single error card on a fully-down first load, policy leads with cooldown/cap, mobile delete sheets put Cancel on top, language switching closes the menu and restores focus, row menus stop swallowing the second tap, Review/Alert gets plain words, and the title field gets a location-first preset. Zero new config keys, zero migration. Good-to-use still awaits real-device confirmation; not claimed complete.

## [v0.15.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.15.0) - Dec 16 2026

「诚实」第十轮：两份审计（四旅程、敢长期开着）排名项落地。保存链此前已诚实，这一轮补默认与总览：版本号单一事实源+发版门禁（修 v0.14.0 自报 v0.13.0）、非向导新装防刷屏起步值（存量零迁移）、总览今日失败计入要你处理且口径统一去重、诊断包 2.0 与错误面直达、能力矩阵三路可达、移动策略首屏去芯片墙、问通知折叠、测试按 test_id 报逐渠道真值。零新配置键。好用仍待真机确认，不宣称完成。

"Honesty" round 10: ranked items from two audits (four journeys; safe to leave running). The save chain was already truthful; this round fixes defaults and the overview: version single source of truth with a release gate (v0.14.0 reported v0.13.0), anti-spam starter values for non-wizard first channels (zero migration), today's failures in Needs attention with one time window and no duplicated facts, diagnostic bundle 2.0 reachable from every error surface, capability matrix reachable three ways, mobile policy first screen without the chip wall, Ask filters folded, and test outcomes reported per dispatch by test id. Zero new config keys. Good-to-use still awaits real-device confirmation; not claimed complete.

## [v0.14.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.14.0) - Dec 16 2026

「社区学习落地」第九轮：对照同类通知产品与设计实践的语义审计，落地排名项。总览首屏先答四问、近 24 小时打扰量与最吵相机一眼可见；12 渠道能力矩阵显形、信任说明贴在填密钥的动作旁；测试失败三段式（发生了什么/什么还安全/下一步点哪）。零新配置键、零迁移（账本 summary 新增只读字段 by_camera_sent）。好用仍待真机确认，不宣称完成。

"Community learning" round 9: ranked items from a semantic audit against peer notification products and design practice. The overview answers four questions first, with last-24-hours disturbance and the noisiest camera in view; a 12-channel capability matrix with the trust line beside the key fields; three-part test failures (what happened / what is still safe / next step). Zero new config keys and zero migration (one additive read-only ledger-summary field, by_camera_sent). Good-to-use still awaits real-device confirmation; not claimed complete.

## [v0.13.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.13.0) - Dec 16 2026

「运维与交互」第八轮：两份审计（四旅程真跑、交互态真跑）的排名项逐项修复。控制台里终于能看日志、下载诊断包；恢复备份不再藏在「预演」后面；升级横幅给步骤；移动菜单不再溢出屏外，Alt+Z 撤最新一条。零新配置键、零迁移（新增两个只读诊断接口）。好用仍待真机确认，不宣称完成。

"Ops & interaction" round 8: every ranked item from the two audits (four-journey walkthrough and interaction-state probes). The console can finally show logs and download a diagnostic bundle; backup restore no longer hides behind "Preview"; the upgrade banner carries its steps; mobile menus stay on-screen and Alt+Z undoes the newest action. Zero new config keys and zero migration (two new read-only diagnostics endpoints). Good-to-use still awaits real-device confirmation; not claimed complete.

### 运维旅程 Ops journeys

 - 日志与诊断入口：备份与安全新增「日志与诊断」卡——版本/健康/日志路径、最近 30 行日志（密钥与带凭据链接打码）、一键下载诊断包（版本、健康、脱敏配置、最近 100 行脱敏日志）；新接口 `GET /api/v1/diagnostics[/download]`，设了控制台密码时同样受密码保护。运维搜索别名补齐：日志/诊断/报bug 直达诊断卡（此前日志落账本、诊断零命中），迁移/换手机/换机器直达备份（此前零命中），导出给备份+账本双结果，MQTT 设置直达 Frigate 连接（此前首命中泛「设置」）。
 - 备份恢复正名与挑份信息：「预演」改「预演并恢复」、「导入备份…」改「导入并预演…」；内容列说人话（配置、开关与场景、静默、统计、消息模板）替代「5 项」，挑份不再靠时间猜；下载出 ⋯ 菜单常显（脱敏下载/删除仍在菜单）；页顶提醒备份与数据同盘、偶尔下载一份到别处；说明墙去掉内部名 actions_secret。
 - 升级横幅给步骤+版本卡补全：横幅加升级三步（先备份→换 tag 重启→确认版本号，回滚换回旧 tag）、「升级前先备份」直达备份卡、升级说明链接，中性色不再混故障行；版本卡显最新版/检查结果/上次检查时间、「立即检查」（`?force=1`，30 秒限频）、查失败与已最新分得清、已跳过版本可撤销跳过。永不自更新不变。
 - 策略冷却统一命名+分钟预设：所有冷却标签都带「冷却」字样（冷却：两次提醒…/单相机冷却/信号冷却），预设 chips 不限制/1/5/10/30 分钟直接写秒数、免心算 600；删「定时总结（统计版）」旧子名残留。
 - 向导前置预告：第 1 步底部预告第 3 步要准备的渠道与前置（装 Bark App/建 Telegram bot，提前准备不用中断）；第 2 步明说 GenAI 解说需 Frigate 先配 descriptions 生成器并给说明链接。
 - Logs & diagnostics entry: a new card on Backup & security — version/health/log path, the last 30 log lines (secrets and credential-bearing links masked) and a one-click diagnostic bundle (version, health, redacted config, last 100 redacted log lines); new `GET /api/v1/diagnostics[/download]`, gated by the console password like every `/api/v1/` route. Ops search aliases completed: 日志/诊断/报bug land on the diagnostics card (日志 used to land on the ledger, 诊断 had zero hits), 迁移/换手机 land on backups (zero hits before), 导出 returns backup + ledger, MQTT 设置 lands on the Frigate connection (generic Settings used to win).
 - Backup restore naming and picking info: "Preview" becomes "Preview & restore", "Import backup…" becomes "Import & preview…"; the contents column lists plain words (config, switches & scenes, mutes, stats, templates) instead of "5 items", so picking a snapshot is not guesswork by timestamp; Download leaves the overflow menu (redacted download/delete stay inside); an offsite reminder notes backups share the data disk; the internal name actions_secret leaves the note wall.
 - Upgrade steps and a complete version card: the banner carries the three steps (back up, switch tag and restart, confirm the version; roll back by switching back), a back-up-first button into the backup card and a guide link, in neutral styling; the version card shows latest/result/last-checked, a Check now button (`?force=1`, 30s rate limit), check-failed told apart from up-to-date, and skipped versions can be un-skipped. Still never self-updates.
 - Cooldown unified naming and minute presets: every cooldown label says Cooldown, preset chips (no limit/1/5/10/30 min) write the stored seconds with no mental math; the stale digest sub-name is removed.
 - Wizard forewarning: step 1 ends with what step 3 will need (install the Bark app / create the Telegram bot ahead of time); step 2 states the GenAI prerequisite (Frigate needs a descriptions provider) with a guide link.

### 交互态 Interaction states

 - 移动「更多操作」菜单左溢出修复：弹窗菜单限宽 100vw-16px 并在打开时钳回屏内（此前 390px 下 x=-94、左半截被裁，改 YAML/下备份/导入这条路基本废了）。
 - 行菜单治理：开关/场景的 … 菜单与主题/更多菜单同规矩——互斥（连开两个不再叠着遮挡）、Esc 关闭并回焦、点空白关闭。
 - toast 队列可见+Alt+Z 撤最新：排队中的提示以「还有 N 条排队中」pill 显示，只有最新一条带 (Alt+Z) 标记；Alt+Z 撤最新一条（含还在排队的，此前撤的是最旧可见条、最新条在队列里看不见）。
 - 弹窗三件套一致：打开锁背景滚动（此前滚轮能把背后页面滚走 800px），点 backdrop 按安全侧关闭（确认=取消、守卫=留下、登录不可点关），焦点回位一致（quickAdd Esc 回触发按钮不再落 BODY）；弹窗打开时 toast 降到 backdrop 之下不再盖住弹窗按钮。
 - 移动弹窗安全默认顺序：确认弹窗改底 sheet（此前顶锚+下方大片空 backdrop），取消在拇指最近处且保持初始焦点，危险确认在其上方。
 - Mobile more-actions menu overflow fixed: popover menus are capped at 100vw-16px and clamped into the viewport on open (at 390px the menu used to sit at x=-94 with its left half cropped, breaking the YAML/backup/import path on phones).
 - Row-menu governance: switch/scene … menus follow the same rules as theme/more menus — mutually exclusive (two no longer stack and occlude), Esc closes and refocuses, outside click closes.
 - Visible toast queue and Alt+Z on the newest: queued toasts show as a "+N more waiting" pill, only the newest action toast carries the (Alt+Z) hint, and Alt+Z undoes the newest action including one still queued (it used to hit the oldest visible undo while the newest sat invisible in the queue).
 - Modal consistency: opening a dialog locks background scroll (the wheel used to scroll the page 800px behind it), backdrop tap dismisses on the safe side (confirm = cancel, guard = stay, login not dismissible), focus restore is consistent (quick-add Esc returns to its trigger, not BODY), and toasts drop under the backdrop so they never cover dialog buttons.
 - Mobile dialog safe order: confirms dock as a bottom sheet (no more top-anchored sheet over empty backdrop) with cancel thumb-closest and initially focused, the danger confirm above it.

### 升级注意 Upgrade notes

 - 零新配置键、零迁移；新增只读接口 `GET /api/v1/diagnostics` 与 `/api/v1/diagnostics/download`（诊断包脱敏，设了控制台密码时受密码保护），`/api/v1/version/check` 新增 `?force=1` 与 `check_error` 字段。旧 hash 路由别名、七主题×深浅、中英对等保留。
 - Zero new config keys and zero migration; new read-only `GET /api/v1/diagnostics` and `/api/v1/diagnostics/download` (redacted bundle, password-gated when a console password is set), and `/api/v1/version/check` gains `?force=1` plus a `check_error` field. Old hash-route aliases, seven themes × light/dark and zh/en parity kept.

## [v0.12.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.12.0) - Dec 15 2026

「首次与异常」第七轮：三份审计（日常/异常旅程、首次/运维旅程与文档一致性）的排名项逐项修复。按向导默认走 MQTT 不再存坏地址，手机新装直达向导，断连说清影响与时长，总览数字都标时间窗。零新配置键；存量写坏的 MQTT host:port 值在加载/保存时自动归一化纠正（纠正的是已存坏的值，普通配置零变化）。好用仍待真机确认，不宣称完成。

"First-run & failure" round 7: every ranked item from the audits (daily/failure journeys, first-run/operations journeys and documentation consistency). Following the wizard defaults no longer saves a broken MQTT address, a fresh phone lands on the wizard, disconnects state their impact and duration, and every dashboard number carries its time window. Zero new config keys; an existing broken MQTT host:port server value is normalised on load/save (only the already-broken value is corrected, ordinary configs are untouched). Good-to-use still awaits real-device confirmation; not claimed complete.

### 首次引导 First run

 - 修向导 MQTT 地址存坏（P0）：向导保存时把主机与端口分开写（此前默认路径存成 `server=host:1883, port=1883`，拨号拼成双端口，新装 MQTT 必断）；Frigate 连接页补 MQTT 端口字段（非 1883 broker 不再只能改 YAML）；向导第 2 步补可选 MQTT 用户名/密码（密码不入 sessionStorage）。存量配置里写坏的 host:port 在加载/保存时自动归一化，幂等、带表测。
 - 修移动双页同显（P1）：移动端每路由恰一页可见（此前 fresh 首屏是空总览、向导在滚 2 屏外，`#/system` 同病）；新装手机直达向导首屏，底栏高亮与当前页一致。
 - Wizard MQTT address fixed (P0): the wizard now saves host and port separately (the default path used to store `server=host:1883, port=1883`, dialling a double-port address, so a fresh install's MQTT never connected); the Frigate connection page gains the MQTT port field (non-1883 brokers no longer need YAML); wizard step 2 gains optional MQTT username/password (the password never enters sessionStorage). Existing configs with a broken host:port value are normalised on load/save, idempotently and table-tested.
 - Mobile double-page fixed (P1): exactly one page is visible per mobile route (a fresh phone used to open on an empty overview with the wizard two screens down; `#/system` had the same bug); fresh phones land on the wizard first screen and the bottom-bar highlight matches the current page.

### 断连与数字 Disconnects & numbers

 - 断连报影响：「需要处理」不再只有一行「MQTT 未连接」——写明影响（MQTT 断 = 新事件不触发通知、AI 描述与开关暂停；Frigate API 断分 MQTT 仍通/WebAPI 两口径）、上次事件时间与距今、首次发现断连距今（持久保存，恢复自动清除）；顶栏由绿「通知开启」变为「通知开启 · 连接异常」，恢复自动回绿。
 - 数字标时间窗：被拦下（今日）/投递成功率（今日）/今日失败/渠道（当前）同屏各标口径；账本摘要失败回退本次运行时标签自动改「（本次运行）」，不冒充今日；侧栏徽标明说本次运行累计与今日口径不同。
 - 品牌与英文截断清零：侧栏品牌完整显示 `Frigate Notify`（版本 chip 换行对齐），英文状态行允许换行、搜索占位与统计副文缩短去省略号。
 - Disconnects state their impact: Needs attention no longer shows a bare "MQTT not connected" line — it states what breaks (MQTT down = new events will not trigger, AI descriptions and switches pause; Frigate API down distinguishes MQTT-still-up from WebAPI), the last event time and how long ago, and how long the outage has lasted (persisted, cleared on recovery); the top bar switches from green "Notifications on" to a connection-issue state and back on recovery.
 - Numbers carry windows: held back (today) / delivery success (today) / failed today / channels (current) each label their window; when the ledger summary falls back to this run's counters the label says "(this run)" instead of posing as today; the sidebar badge states it is this run's total, a different window from today.
 - Brand and English truncation gone: the sidebar shows the full `Frigate Notify` (version chip wraps), the English status line may wrap, and the search placeholder and stat subtitles are shortened to drop their ellipses.

### 日常摩擦 Daily friction

 - 标记误报与切场景可撤销：toast 带撤销（Alt+Z 同静默待遇），场景 toast 带场景名、撤销回上一场景；误点恢复 2+ 步 → 1 点击。
 - 加渠道入口前置：渠道区顶部「添加渠道」主按钮开快速添加弹窗（此前藏页底折叠，3 点击+滚到底）；常用预设默认折叠，不再占首屏。
 - 账本超长标题 2 行截断+省略号，悬停看全文（此前单行占 4 行、一屏 2 条）；紧凑模式保持 1 行。
 - 会话过期弹窗明说：标题「登录已过期」+「未保存修改还留在这页，可继续保存」，关键信息不再藏在被遮的 toast 里；编辑保留。
 - 设密码加确认框与显示/隐藏切换：两次不一致字段级报错且不发请求，打错不再锁死自己。
 - False-alarm marking and scene switches are undoable: the toast carries Undo (Alt+Z, same as mute), the scene toast names the scene and Undo returns to the previous one; recovering from a mis-tap drops from 2+ steps to 1 click.
 - Add channel up front: a primary Add channel button at the top of the channels section opens the quick-add dialog (it used to hide in a fold at the page bottom, 3 clicks plus a scroll); common presets start folded instead of occupying the first screen.
 - Over-long ledger titles clamp to two lines with an ellipsis and the full text on hover (one title used to take 4 lines, 2 entries per screen); compact mode stays one line.
 - The session-expired dialog says so: "Session expired" plus "your unsaved edits are still on this page and can be saved", instead of hiding the key fact in a covered toast; edits are kept.
 - Setting a password gains a confirm field and show/hide toggles: a mismatch errors on the field without sending a request, so a typo no longer locks you out.

### 文档一致性 Documentation consistency

 - 三步→四步全域同步（英文 README/英文站/中文站安装与首次引导），中文首次引导整页按现行四步重写（事件来源/测试完成态/提醒节奏/密码卡）；`alerts.general.language` 补进配置参考；英文文档中文串清理（controls/file/index 等），旧术语（门控链/抑制/digest/snooze/状态页）叙述跟定版术语，API 字段名保留。
 - Three steps → four steps everywhere (English README/site, Chinese install and first-run pages), the Chinese first-run page rewritten for the current four steps (event source / test completion / reminder pace / password card); `alerts.general.language` documented in the config reference; Chinese strings removed from the English docs (controls/file/index and more) and stale terms (gate chain / suppressed / digest / snooze / status page) aligned with the settled terminology in prose, API field names kept.

### 升级注意 Upgrade notes

 - 零新配置键、零迁移；唯一自动变化是纠正已存坏的 MQTT `server=host:port` 值（拆回主机+端口，用户本意），普通配置零变化。旧 hash 路由别名、七主题×深浅、中英对等保留。
 - Zero new config keys and zero migration; the only automatic change corrects an already-broken MQTT `server=host:port` value back into host + port (what was meant all along) — ordinary configs are untouched. Old hash-route aliases, seven themes × light/dark and zh/en parity kept.

## [v0.11.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.11.0) - Dec 15 2026

「可信与好用」第六轮：三份审计（首次旅程/可发现性、术语/错误恢复、移动日常）加一份中英分离审计的排名项逐项修复。保存先落盘才报成功，渠道失败后能自己恢复，报错都给下一步，中英切换零残留，搜索听得懂症状。存量配置零迁移（新增通知语言为可选设置，默认中文），旧 hash 路由别名保留，七主题×深浅保留。好用仍待真机确认，不宣称完成。

"Trust & usability" round 6: every ranked item from three audits (first journey/discoverability, terminology/error recovery, mobile daily use) plus a Chinese/English separation audit. Saves land on disk before they claim success, channels recover on their own, every error carries a next step, language switching leaves zero residue, and search understands symptoms. Zero migration for existing configs (the new notification language is optional, default Chinese), old hash-route aliases kept, seven themes × light/dark kept. Good-to-use still awaits real-device confirmation; not claimed complete.

### 保存真实性与冲突 Save truthfulness & conflicts

 - 保存改为同步落盘后生效：写盘失败返回错误，界面明说「没生效、修改还留在这页」并给重试保存（重试真能存上），旧配置继续运行；不再出现报了「已保存」重启却丢、或保存后表单被旧值刷回。
 - 两处同时编辑不再后写静默覆盖：配置带版本标记，过期保存返回 409 并弹三选一（继续编辑/覆盖/查看最新）；YAML 保存同等。不带版本标记的旧客户端照常保存。会话过期重登不再冲掉未保存编辑；登录失败区分密码错与连不上后端。
 - Saves are synchronous: success is reported only after the config is on disk. A failed write says plainly that nothing took effect, your edits stay on the page, Retry really saves, and the old config keeps running — no more "saved" that vanishes on restart or a form refreshed back to old values.
 - Editing in two places no longer ends in a silent overwrite: the config carries a version token, a stale save returns 409 and offers keep-editing / overwrite / view-latest; YAML saves behave the same. Older clients without the token save as before. Re-login after session expiry keeps unsaved edits; login failures distinguish a wrong password from an unreachable backend.

### 渠道恢复与错误下一步 Channel recovery & error next steps

 - 渠道健康按最近一次成败判定：失败一次不再异常到重启，成功即清除异常并在渠道卡留一行「上次失败（时间），其后已恢复正常」；失败次数标注为本次运行累计。
 - 全部错误走统一层：分类人话（密钥被拒/目标不存在/限流/对方服务错误/连不上/未识别）+ 下一步 + 数据去向，原文进详情不打头；测试失败给「去修改」直达对应渠道的密钥/ID 字段；后端校验报错映射为人话字段标签，不再带内部路径，中英严格分开。
 - Channel health follows the most recent outcome: one failure no longer marks a channel broken until restart; the next success clears it and leaves a "last failed (time), recovered since" line, with the failure count labelled as this run's total.
 - Every error goes through one layer: classified plain language (key rejected / target not found / rate-limited / provider error / unreachable / unrecognised) + a next step + where your data stands, raw text in the details only; test failures jump to the exact key/ID field; backend validation messages map to human field labels with no internal paths, Chinese and English strictly separated.

### 中英分离与通知语言 Language separation & notification language

 - 切换界面语言整页重渲染：12 条路由中→英、英→中残留字符串 161 → 0，含未保存编辑、密码输入、模板草稿在切换后保留；词典 1676 = 1676，英文值含中文 0 处。账本条目带结构化代码按界面语言渲染，旧条目照常显示、导出不变。
 - 新增通知语言设置 `alerts.general.language`（zh/en，未设 = 中文，零迁移）：断连告警、统计、定时总结等后端生成的文字跟它走；控制台界面语言仍是浏览器设置，预览跟界面语言。
 - Switching the UI language re-renders the whole console: residue across 12 routes drops from 161 strings to 0 in both directions, with unsaved edits, password inputs and template drafts preserved; dictionary parity 1676 = 1676, zero Chinese in English values. Ledger entries carry structured codes rendered in the UI language; old entries still display and exports are unchanged.
 - New notification-language setting `alerts.general.language` (zh/en, unset = Chinese, zero migration): backend-generated text — disconnect alerts, statistics, scheduled summaries — follows it; the console UI language stays a browser setting and previews follow the UI language.

### 学习成本与移动 Learning cost & mobile

 - 搜索加症状层：40 条口语查询零命中 15 → 0（中英界面同）。没收到/为什么没发→「没收到通知？看被拦下的」账本，刷屏/重复通知→冷却，晚上别发/免打扰→静默时段，现在别发/太吵→定时静默，问通知能搜到自己；三处静默入口互相说明区别。
 - 向导第 4 步完成态：测试成功有持久「已送达（时间）」+ 去账本看这条，主按钮随状态走（发送测试 → 完成，去总览），排障提示按渠道点名字段；必填加 * 标记、预填默认值带「默认」徽标。向导后总览有「等第一条真实通知」等待卡（测试/事件来源/相机/账本自查），第一条真实通知到达后变已送达卡。
 - 账本被拦下/失败行一键去修（冷却/每小时上限字段、解除静默、静默时段、对应渠道卡、开关、过滤规则）；「门控链」改名「判定过程」。渠道页新装入口 21 → 5（4 个推荐 + 折叠其余）。
 - 移动端总览快捷控制前置到统计之前（静默 1 小时恒在首屏），需要处理在手机上收成一行+「还有 n 项」；顶栏暂停给撤销、暂停态进需要处理可一键恢复；问通知预设问题一键查，手机上不再自动弹键盘。
 - Symptom search: zero-hits in a 40-query colloquial battery drop 15 → 0 in both UIs. "No notification" lands on the held-back ledger, "too many" on cooldown, "quiet at night" on quiet hours, "too loud right now" on the timed mute, and Ask finds itself; the three silence entries explain how they differ.
 - Wizard step 4 completion state: a persistent "delivered (time)" pill with a ledger link, the primary button follows state (send test → finish to dashboard), troubleshooting hints name the channel's own fields; required fields carry *, prefilled values a "default" badge. After the wizard the dashboard shows a first-real-alert waiting card (test/source/cameras/ledger self-checks) that flips to delivered when the first real alert lands.
 - Held-back/failed ledger rows carry a one-tap fix (cooldown/cap field, lift mute, quiet hours, that channel's card, switches, filter rules); "gate chain" is renamed "decision steps". Fresh channels page: 21 add entries → 5 (4 recommended + the rest folded).
 - Mobile dashboard puts quick controls before stats (mute 1h always in the first screen), Needs attention collapses to one row + "n more" on phones; the top-bar pause gets Undo and a paused row in Needs attention with resume; Ask preset questions run in one tap and mobile no longer auto-opens the keyboard.

### 升级注意 Upgrade notes

 - 配置与数据零迁移；通知语言未设时为中文（与升级前行为一致），在通知策略里可改英文，与控制台界面语言互不影响。旧客户端不带版本标记照常保存；账本旧条目与导出格式不变。旧书签 hash 路由别名继续有效。
 - Zero config/data migration; with the notification language unset it stays Chinese (same as before) and can be switched to English in Notification policy, independent of the console UI language. Older clients without the version token save as before; old ledger entries and the export format are unchanged. Old hash-route bookmarks keep working.

## [v0.10.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.10.0) - Dec 15 2026

「学习成本」第五轮：新用户第一屏先说清这是什么，高级功能有入口，同一概念只用一个名字。控制台为主、零后端接口变化；存量配置零迁移（防刷屏默认只由向导写给新装），旧 hash 路由别名保留，七主题×深浅与中英双语对等保留。好用仍待真机确认，不宣称完成。

"Learning cost" round 5: the first screen says what this is, advanced features get entrances, and one concept keeps one name. Console-first, zero backend API changes; existing configs are never migrated (the anti-flood default is written by the wizard for new installs only), old hash-route aliases kept, seven themes × light/dark and zh/en parity kept. Good-to-use still awaits real-device confirmation; not claimed complete.

### 首次使用 First use

 - 向导首屏加一句话产品定义（「Frigate 看到人或车时，把带 AI 描述的通知发到你的手机」）；未配置状态丸改「待完成首次引导」（不再报「系统异常」），完成引导前侧栏副标降噪（不露冷却/MQTT/模式枚举），模式副标改人话（仅提醒/每次检测都提醒）。
 - 新装防刷屏：向导保存第一个渠道时写入冷却 60 秒；完成页可二选一「及时一点」（60 秒）/「安静一点」（5 分钟+每小时最多 30 条）。重跑向导的存量配置不改冷却/上限，零迁移。
 - 完成页安全卡：控制台无密码时显式提醒（仅限局域网、勿暴露 8000 端口）+「去设置密码」直达备份与安全密码卡；已设密码则显示已设置。
 - 选渠道有决策辅助：向导下拉与渠道页未配置区，12 个渠道各一行平台/自建/公网提示（Bark iPhone 首选、ntfy 可官方可自建、Telegram 需 bot…）。
 - Product definition on the wizard first screen; the unconfigured pill reads "Setup not finished" (not "System issue") and sidebar subtitles stay quiet until setup is done; mode subtitles read in plain language.
 - Anti-flood for new installs: saving the first channel in the wizard writes a 60s cooldown; the completion step offers timely (60s) vs quieter (5 min + 30/hour). Re-running the wizard on an existing config changes neither — zero migration.
 - Completion security card: when the console has no password, an explicit LAN-only warning with a set-password shortcut; when a password exists it says so.
 - Channel picker decision aids: one platform/self-host/public hint per channel (12) in the wizard dropdown and the channels page.

### 可发现性 Discoverability

 - 定时总结进策略页目录首行（冷却/每小时上限/静默时段/定时总结，跨页签跳转），目录加「本页目录」标签区分页签与锚点；策略里的「问通知」芯片改名「问通知设置」，不再与账本的问通知功能同名。
 - 问通知在总览最近通知旁有入口（1 点击）；向导完成后总览一次性提示四处日常功能（标有用/误报→反馈建议、问通知、定时总结、Frigate 配置档），可关闭、只出现一次。
 - 备份与安全加页内目录（备份/密码/HomeKit/MQTT/版本/演示），密码卡提到第二位。
 - Scheduled summaries join the policy directory's first row (cooldown / hourly cap / quiet hours / scheduled summaries, jumping across tabs) with an "On this page" label separating tabs from anchors; the policy Ask chip is renamed "Ask settings" so it no longer collides with the ledger Ask feature.
 - Ask gets an entrance next to Recent notifications on Overview (1 click); after the wizard, a one-time dismissible tip card seeds feedback marking, Ask, scheduled summaries and Frigate config sets.
 - Backup & security gains an in-page directory; the password card moves to second place.

### 术语 Terminology

 - profile 一词两义清账：渠道实例叫「渠道配置」/channel，Frigate 整套配置叫「配置档（Profile）」/config set (Profile)，含场景绑定与信号页；GenAI provider 中文改「GenAI 服务」。
 - 定版：静默/静默时段（弃安静/静音/小睡）、账本（弃文案里的历史，history.jsonl 文件名保留并标注）、定时总结单名（统计版为无 AI 回退）、被拦下（弃被抑制/拦截三词叠放）、能正常发送的渠道；枚举下拉去掉括号英文；有用/误报加宾语（这条有用/这条误报）。
 - 总览四数卡副标人话化（被拦下的=按规则没发的点看原因；渠道分母=已启用渠道）；README 三步改四步、install 镜像 tag 与 docs 功能史同步到 v0.10.0。
 - Profile disambiguated: channel instances are channels, Frigate whole-config sets are config sets (Profile), including scene binding and the signals section.
 - Settled terms: mute/quiet hours, ledger, scheduled summary (statistics version = no-AI fallback), held back, channels sending OK; enum dropdowns drop parenthetical English in zh; feedback buttons name their object.
 - Plain-language dashboard stat subtitles; README four steps, install image tag and docs history synced to v0.10.0.

### 升级注意 Upgrade notes

 - 配置与数据零迁移；冷却/每小时上限只在新装向导或完成页主动选择时写入。旧书签 hash 路由别名继续有效。
 - Zero config/data migration; cooldown/hourly cap are written only by a new-install wizard save or an explicit pace choice. Old hash-route bookmarks keep working.

## [v0.9.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.9.0) - Dec 15 2026

「学习成本与好用深度」第四轮：三份审计（首次使用/触控/PTR、性能/无障碍、搜索/预览/空状态/文档）的排名项逐项修复。控制台为主、后端两处小改（模板保存执行校验与运行时降级、控制台 gzip/ETag）；配置格式零迁移，旧 hash 路由别名保留，七主题×深浅与中英双语对等保留。好用仍待真机确认，不宣称完成。

"Learning cost & usability depth" round 4: every ranked item from three audits (first use / touch / PTR, performance / accessibility, search / preview / empty states / docs), fixed one by one. Mostly console, two small backend changes (template save execute-validation with runtime fallback, console gzip/ETag); zero config migration, old hash-route aliases kept, seven themes × light/dark and zh/en parity kept. Good-to-use still awaits real-device confirmation; not claimed complete.

### 首次使用与错误恢复 First use & error recovery

 - 向导测试失败/超时不再沉默：失败 pill 带渠道报错 +「回去修改」，超时 15s→10s 带查看账本；回去改凭据改的是同一个渠道，不再重复建一个。向导状态存 sessionStorage，刷新/切走回来不丢步数与已填字段。
 - 向导变短：MQTT 地址按 Frigate 主机预填（手填 4→3），检查并入「下一步」（点击 8→7），第 3 步只显必填（Bark 1 项），chatid 空值+示例+来源说明，切换渠道保留已填字段。
 - 保存冲突（409）不再说「请刷新」：弹窗三选——查看最新配置（放弃我的修改）/ 仍然保存（覆盖）/ 继续编辑，修改不丢。API 恢复后停在错误态的页面自动重载，不用手动点重试。
 - Wizard test failure/timeout is no longer silent: failure pill carries the provider error plus Back-to-fix, timeout 15s→10s with a ledger link; fixing credentials edits the same channel instead of duplicating it. Wizard state persists in sessionStorage across reloads.
 - Shorter wizard: MQTT prefilled from the Frigate host (typed fields 4→3), connection check merged into Next (clicks 8→7), step 3 shows required fields only (Bark: 1), chatid starts empty with example and sourcing help, switching provider keeps typed fields.
 - Save conflict (409) no longer says "refresh": a three-way choice — view latest (discard my edits) / save anyway (overwrite) / keep editing — with no edit loss. Pages stuck in a load-error state auto-reload when the API returns.

### 搜索、空状态与预览 Search, empty states & preview

 - 搜索懂人话：拼音全拼+首字母、错字近似、多词短语、口语意图词（历史/免打扰/太吵/快照/微信…）、未配置渠道与相机/场景/开关实体入索引，无结果给建议 chip。审计电池 387 条命中 30%→100%。
 - 空状态下一步按钮化：账本筛选空与真空分开（共 N 条被筛掉+清除筛选），渠道/反馈/场景/开关/路由空状态都带 1 击动作。
 - 模板预览诚实化：改名「正文模板样例（不含标题/图片/按钮）」，样例随界面语言，变量 chips 补齐并插入当前 tab，标注每套模板的去向与 Telegram/Pushover 长度上限；预览报错显示后端字段/行号，保存前用样例事件执行校验，坏模板运行时降级为回退文本、不再杀进程。
 - Search speaks human: pinyin (full + initials), typo tolerance, multi-word phrases, colloquial intent words, unconfigured channels and camera/scene/switch entities in the index, suggestion chips on no match. Audit battery: 387 queries, 30% → 100% hits.
 - Empty states carry the next step: ledger filtered-empty vs true-empty split (N hidden + clear filters); channels/feedback/scenes/switches/routing empties all have a one-click action.
 - Honest template preview: renamed "Body template sample (title/image/buttons not shown)", sample follows UI language, complete variable chips inserting into the active tab, used-by line and Telegram/Pushover length caps; preview errors name the field/line, save validates by executing against the sample event, and a bad template degrades to fallback text at runtime instead of killing the process.

### 触控、对比度与无障碍 Touch, contrast & accessibility

 - 移动触控普查 82 个有效 <44px 目标清零（help「?」44 命中区、复选行 44、快捷开关 44、反馈小时条改峰值按钮等）；PTR 内容跟随、72px 触发、退回取消不滚页、斜拉不误触。
 - 对比度：深色侧栏角标 2.05–2.77→6.53，classic/green/argon 浅色 faint 文本 3.28–4.28→≥5.32，关态开关描边、禁用主按钮全部达标（14 组实测）。
 - 5 秒轮询不再摧毁键盘焦点；静默/测试后焦点落到结果控件；侧栏变 nav 地标+真链接（可新开标签页），账本结果数 live region 播报，策略页无标签输入补齐，账本日期组 H3→H2，分段控件 roving tabindex，静默从第 51 个 Tab 变成 Alt+M 快捷键+跳到快捷控制链接（按钮上写明）。
 - Mobile touch census: 82 effective sub-44px targets → 0 (help "?" 44px hit area, checkbox rows 44, quick switches 44, feedback hour bars become one peak button); PTR content follows, 72px arm, retreat-cancel does not scroll, diagonals do not arm.
 - Contrast: dark sidebar badge 2.05–2.77 → 6.53, classic/green/argon light faint text 3.28–4.28 → ≥5.32, switch-off outline and disabled primary fixed (14 combos measured).
 - The 5s poll no longer destroys keyboard focus; silence/test land focus on the resulting control; sidebar is a nav landmark with real links, ledger result count is announced, policy inputs are labelled, ledger date groups are H2, segmented controls use roving tabindex, and mute goes from tab stop 51 to an Alt+M shortcut plus a skip-to-quick-controls link (documented on the button).

### 性能 Performance

 - 页面懒初始化：启动不再构建全部页面（配置表单/开关页/配置目录/总览镜像按需构建）；账本与开关列表分块渲染（首屏 15/12 行，其余滚动/空闲补齐）；离屏行 content-visibility；账本骨架按行几何；控制台 HTML 预压缩 gzip（约 850KB→210KB）+ ETag 304 重验证。
 - Lazy page init: boot no longer builds every page (config form / controls / config home / dashboard mirrors build on first visit); ledger and switch lists render in chunks (first 15/12 rows, rest on scroll/idle); offscreen rows use content-visibility; ledger skeleton matches row geometry; console HTML is precompressed gzip (~850KB → ~210KB) with ETag 304 revalidation.

### 升级注意 Upgrade notes

 - 配置与数据零迁移；旧书签 hash 路由别名继续有效。模板保存现在会执行校验：以前能存下、发送时才崩的坏模板会被 422 拒绝并指出字段——这是有意的，存量坏模板运行时降级为回退文本并记账本。
 - Zero config/data migration; old hash-route bookmarks keep working. Template save now execute-validates: a bad template that used to save and crash at send time is rejected with 422 naming the field — intentional; an already-stored bad template degrades to fallback text and is recorded in the ledger.

## [v0.8.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.8.0) - Dec 15 2026

「交互体验」第三轮：旅程走查（8 条）与交互质量审计的全部排名项逐项修复。纯控制台改动：后端 API 与配置格式零迁移，旧 hash 路由别名保留，七主题×深浅与中英双语对等保留。

"Interaction experience" round 3: every ranked item from the journey walkthrough (8 journeys) and the interaction-quality audit, fixed one by one. Console-only: zero backend/config migration, old hash-route aliases kept, seven themes × light/dark and zh/en parity kept.

### 加载与刷新 Loading & refresh

 - 骨架屏按容器实测内容定高（行块骨架 + aria-busy 预留高度 + 会话高度缓存）：CLS 账本 0.501→0.017、开关 0.311→0、备份 0.249→0.051、移动总览 0.517→0.032，桌面/移动 14 组合全 <0.1。
 - 下拉刷新三缺陷修复：文案只在真过 110px 触发阈值后才说「松开刷新」；「已更新」等数据真回来才发；touchcancel 复位；斜拉/横滑容器不误触发。
 - Skeletons are sized to the content they stand in for (row blocks + reserved heights + session height cache): CLS ledger 0.501→0.017, controls 0.311→0, backup 0.249→0.051, mobile dashboard 0.517→0.032; all 14 page×form-factor combinations under 0.1.
 - Pull-to-refresh: the label only says "release" past the real 110px threshold, "updated" waits for the loads to settle, touchcancel resets, diagonal/horizontal pulls disarm.

### 反馈与保存 Feedback & saving

 - 静默 toast 与内联到期统一本地时间（不再空白、不再 UTC 原始串）；撤销可达性：toast 焦点暂停计时、Alt+Z 撤销、目标加大。
 - 未保存/未启用/必填为空的渠道点「发送测试」不再报假成功：未启用提示先启用，必填定位字段，未保存走「保存并测试」。
 - 保存 diff 人话化（新增渠道显示启用状态与服务器地址，密钥只说已填，不再露截断 JSON/英文路径）；单字段低风险改动直接保存 + 撤销 toast，免确认一步。
 - Mute toasts and inline expiry show local time (never blank, never raw UTC); undo is reachable: toast timers pause on focus, Alt+Z undoes, targets are bigger.
 - Testing an unsaved/disabled/half-filled channel no longer fakes success: enable first, fill the named field, or save-then-test.
 - The save diff reads like a sentence (enabled state, server address, secrets as "filled" — no truncated JSON or English paths); a single low-risk field saves immediately with an undo toast.

### 键盘、校验与竞态 Keyboard, validation & races

 - 焦点全程不丢：添加渠道落新卡首字段、搜索跳转落目标页、确认框触发元素被替换时回落页面、去修落地进出错字段；文本输入（含搜索框）焦点环可见。
 - 校验 blur 触发 + aria-describedby 关联 + 打字复检 + 提交一次标全所有问题。
 - 双击守卫全覆盖：api 层相同在飞变更去重 + 36 个变更入口 withBusy；反馈标记乐观更新三连击只发一次；确认框并发排队不再悬死 Promise；toast 不再压住底部保存条。
 - Focus never drops: add-channel lands in the new card, search jumps land in the page, detached confirm triggers fall back to the page, fix-it lands on the failing field; text inputs (search included) show a real focus ring.
 - Validation on blur with aria-describedby, revalidation while typing, and all problems marked at once on submit.
 - Double-submit guards everywhere: identical in-flight mutations dedupe in the API layer, 36 mutation entry points are busy-guarded, feedback marking is optimistic (triple-click = one POST), concurrent confirms queue instead of stranding a promise, toasts clear the save dock.

### 移动与信息架构 Mobile & IA

 - 移动总览：静默键进首屏（场景行下），四数卡/需要处理压缩，开关恢复正常尺寸，顶栏图标带文字标签，策略页小目标大幅减少。
 - 搜索排序去噪：冷却→发送规则、主题→应用与外观、密码→控制台密码，去重且无无关结果。
 - 账本汇总 chip 即结果筛选（再点取消），次级筛选收进「更多筛选」；备份行只留预演、其余进 ⋯，内容列改项数；侧栏渠道副标显示异常数。
 - 向导/快速添加常用渠道靠前、字段带示例 placeholder、克隆渠道预填官方服务器；动效收敛为两个时长令牌，JS 平滑滚动尊重 reduced-motion。
 - Mobile dashboard: silence sits under the scenes inside the first screen, stat/needs cards compress, switches return to normal size, topbar icons are labeled, small targets on the policy page drop sharply.
 - Search ranking de-noised (cooldown → Sending rules, theme → App & appearance, password → Console password), deduplicated, no unrelated hits.
 - Ledger summary chips are the result filter (tap again to clear) with secondary filters folded away; backup rows keep only Rehearse visible with the rest in the overflow menu and contents as a count; the sidebar channel subtitle shows the failing count.
 - Wizard/quick-add list common channels first with example placeholders and official server defaults; motion collapses to two duration tokens and JS smooth scrolling respects reduced-motion.

### 升级注意 Upgrade notes

 - 纯控制台版本：配置与后端零迁移，旧书签 hash 路由别名继续有效。单字段保存不再弹确认（toast 可撤销）；多字段/结构/密钥改动仍走确认预览。
 - Console-only release: zero config/backend migration, old hash-route bookmarks keep working. Single-field saves skip the confirm modal (undo in the toast); multi-field, structural and secret changes still preview first.

## [v0.7.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.7.0) - Dec 15 2026

「彻底优化」第二轮：布局允许重构。设计令牌收敛、说明墙拆解、总览/渠道/搜索重构、移动与平板补齐。纯控制台改动：后端 API 与配置格式零迁移，旧 hash 路由别名保留，七主题×深浅与中英双语对等保留。

"Thorough optimization" round 2, layout restructure allowed: design-token convergence, the help-text wall dismantled, dashboard/channels/search rebuilt, mobile and tablet completed. Console-only: zero backend/config migration, old hash-route aliases kept, seven themes × light/dark and zh/en parity kept.

### 设计系统与密度 Design system & density

 - 字号收敛为 7 级令牌、间距吸附 4px 网格、圆角 4 级、阴影 3 级 elevation；语义色立规（绿只表健康、红只表失败/危险、开关开=主题色）；按钮三级层级（primary/secondary/ghost+危险红字）；卡片嵌套去边框去影。
 - 字段说明默认收进「?」折叠，「显示全部说明」全局开关；长段落收进「这页怎么工作」；策略页子区（代理/回调/反馈/信号/问通知/升级/摘要/断连）折叠为摘要行，页签吸顶+锚点目录；策略页桌面 4000px→约 1900px（≤2 屏）。
 - 账本：问通知桌面也折叠、分页 20 条、日期快捷（今天/7 天/全部）、首条记录 555px→413px；密度单选修复。
 - Type collapses to 7 tokens, spacing snaps to a 4px grid, radius to 4 levels, shadows to 3 elevations; semantic colour rules (green = healthy only, red = failure/danger only, switch-on = accent); three-level button hierarchy; nested cards lose borders/shadows.
 - Field help folds behind "?" with a global show-all-help toggle; long prose folds into "How this page works"; policy subsections (proxy/callbacks/feedback/signals/ask/escalation/digest/disconnect) become summary rows with sticky tabs + anchor TOC; policy page 4000px → ~1900px desktop (≤2 screens).
 - Ledger: ask folds on desktop too, 20 per page, date shortcuts (today/7d/all), first record 555px → 413px; density single-select fixed.

### 布局重构 Layout restructure

 - 总览「需要处理」置顶并带直达修复（去修跳渠道卡展开高亮/发送测试/查看账本）；统计卡加 24h 趋势火花线；自检折进技术详情。
 - 渠道卡整头可点展开、「发送测试」常驻卡头、最近失败红点；开关统一为拨杆（role=switch）；行内次级动作收进「…」菜单；场景已生效禁用按钮。
 - 搜索索引重建：别名（摄像头→相机、误报→反馈、静音→静默、密码→备份…）、去重、精确标题优先；反馈行加「查看这些通知/去建规则」动作，不再死胡同。
 - Dashboard "Needs attention" moves to the top with direct-fix actions (fix jumps to the expanded channel card, send test, view ledger); stat cards gain 24h trend sparklines; self-check folds into technical details.
 - Channel card headers are clickable, test-send is persistent in the header, recent failures get a dot; switches unify as toggles (role=switch); secondary row actions move into a "…" menu; the active scene's button disables.
 - Search index rebuilt with aliases (camera/false-alarm/mute/password…), de-duplication and exact-title priority; feedback rows gain "view these notifications / create a rule" actions instead of a dead end.

### 移动与平板 Mobile & tablet

 - 开关标签不再被拨杆压字（P0）；控制行两段式，说明永不竖排；备份/反馈表卡片化；721–1024px 图标栏+触控密度；确认弹窗底部 sheet；下拉刷新+切回前台刷新（只读页）；12px 字号地板（<12px 节点 638→0）。
 - Switch labels are no longer crushed by the toggle (P0); control rows go two-tier so descriptions never render vertically; backup/feedback tables become cards; 721–1024px gets an icon rail with touch density; confirms become bottom sheets; pull-to-refresh + visibilitychange refresh on read-only pages; 12px font floor (<12px nodes 638 → 0).

### 升级注意 Upgrade notes

 - 纯控制台版本：配置与后端零迁移，旧书签 hash 路由别名继续有效。说明默认折叠——需要时点字段旁「?」或页头「显示全部说明」。
 - Console-only release: zero config/backend migration, old hash-route bookmarks keep working. Help is folded by default — use the "?" beside a field or "Show all help" in the page header.

## [v0.6.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.6.0) - Dec 13 2026

「好用打磨」第一轮：修浅/深切换感知 bug，反馈层、可达性、视觉节奏三波一次做完。旧配置原样加载，后端 API 与配置格式不变（仅新增忽略建议撤销端点）。

"Usability polish" round 1: the light/dark perceived bug fixed, and the feedback layer, accessibility and visual rhythm waves land together. Old configs load unchanged; backend API and config format are unchanged (one new undismiss endpoint).

### 外观与反馈层 Appearance & feedback layer

 - 夜巡主题浅色模式侧栏改浅色系（深墨只留深色模式），切浅色整壳一起变浅；七主题×深浅对比度逐对 ≥4.5 复测，CI 新增 appearance 真点击阶段。
 - Toast 改队列：最多 3 条、独立定时器不再互杀、级别配色、可关闭、悬停暂停、低风险操作带「撤销」（静默、忽略建议）；长提示按字数延长停留，读得完。
 - 核心控制乐观更新+忙碌态：开关/场景/静默/通知丸点击即翻转，失败回滚+人话错误；双击不再重复提交。
 - 统一错误组件（人话+下一步+技术详情折叠+重试）替换永久「加载中…」与原始 JSON/Go 错误；后端断连有全局陈旧横幅与数据时间戳，不再假装「系统正常」，恢复自动提示。
 - 幻影脏修复：旧配置缺字段不再报「N 处修改」拦截导航；弹窗焦点管理（聚焦/Tab 陷阱/还原）；20 处原生 confirm 与改名 prompt 换主题化确认弹窗。
 - Yexun light mode gets a light sidebar (deep ink is dark-only); switching to light flips the whole shell. All seven themes × light/dark contrast-checked ≥4.5, with a new real-click appearance phase in CI.
 - Toasts are a queue: max 3 visible, independent timers, kind colours, close, hover-pause, and Undo on low-risk actions (mute, dismiss proposal); long messages stay longer so they can be read.
 - Core controls flip optimistically with busy state (switches/scenes/mute/pill), roll back with a plain-language error on failure, and double-clicks no longer double-submit.
 - A unified error component (plain language + next step + folded details + retry) replaces permanent "Loading…" and raw JSON/Go errors; a stale-data banner with timestamp appears when the backend dies instead of a lying "system normal", with a recovery toast.
 - Phantom-dirty fixed (missing fields in old configs no longer report phantom edits or block navigation); modal focus management (focus in, Tab trap, restore); all 20 native confirms and the rename prompt become themed dialogs.

### 可达性 Accessibility

 - 全局搜索键盘：侧栏方向键不再劫持搜索框，↑/↓/Enter/Esc 全通，Ctrl/Cmd+K 任意处唤起，移动端顶栏搜索入口；skip-link 真移焦点、不污染 hash。
 - 死点击接线：总览统计卡、账本汇总 chips、账本行、反馈时段图全部深链到对应筛选；账本一键清除筛选；移动端问通知/筛选折叠，记录进首屏。
 - 发送测试常驻渠道卡并显示进度；有用/误报常驻弱化不再悬停才现；表单客户端校验（空名/坏 slug/短密码就地标红聚焦）；引导被拦高亮下一步；模板预览进页即渲染、保存条不串页。
 - 骨架屏+aria-busy；移动触控目标 ≥44px、输入框 ≥16px 不再 iOS 放大；通知策略规则卡折叠为摘要行；错误文案人话分层。
 - Search keyboard: sidebar arrows no longer hijack the search box; ↑/↓/Enter/Esc work, Ctrl/Cmd+K opens from anywhere, mobile gets a topbar search entry; the skip link really moves focus without polluting the hash.
 - Dead clicks wired: dashboard stat cards, ledger chips, ledger rows and the feedback hour chart deep-link into matching filters; one-tap clear-filters; mobile ask/filters collapse so records reach the first screen.
 - Test-send is persistent in the channel card with visible progress; useful/false-alarm buttons are always visible (weakened); client-side form validation marks and focuses the problem; wizard blocks highlight the next step; template preview renders on entry and the save bar stays on its page.
 - Skeletons + aria-busy; mobile touch targets ≥44px and inputs ≥16px (no iOS zoom); policy rule cards collapse to summary lines; error copy is layered plain-language first.

### 节奏细节 Rhythm details

 - hover 补齐（开关/场景键/静默键/统计卡）；按钮高度令牌收敛 36/30 两档（移动 44）；卡片内边距两档令牌；侧栏副标题不再常驻截断；开关行 toggle 固定右列对齐；紧凑密度真紧凑（账本行高约 -43%）；账本状态去重（状态只在 pill 出现一次，决策行只留原因/失败渠道）；MQTT 主题每行复制按钮；HomeKit QR 缩到 140px；术语统一：静默（不再静音）、相机（不再摄像头）、配置/设置分工，英文 Mute 一词到底；空状态给下一步动作（发测试通知/添加渠道）；未建场景键显示「+ 未建」，移动端不再靠 tooltip 猜。
 - Hover states everywhere they were missing (switches/scene keys/mute/stat cards); button heights converge on 36/30 tokens (44 on mobile); two card-padding tiers; sidebar subtitles no longer truncate; switch toggles align in a fixed right column; compact density is really compact (ledger rows ≈43% shorter); ledger status de-duplicated (status lives in the pill only, the decision line keeps reason/failed channels); copy button on every MQTT topic row; HomeKit QR down to 140px; terminology unified （静默 not 静音， 相机 not 摄像头， 配置/设置 split, English "Mute" throughout); empty states offer the next action (send test / add channel); unbuilt scene keys read "+ Not set up" instead of relying on a tooltip mobile cannot show.

### Frigate 0.18.4 兼容 Frigate 0.18.4 compatibility

 - 核查结论：Frigate 0.18.3 与 0.18.4 官方发布说明均为安全修复（NGINX2Root CVE-2026-123007、请求走私鉴权绕过 GHSA-mfpr-ww27-42p4、nginx-vod-module 更新）+ 文档，无 API/MQTT 字段或主题的破坏性变更；本项目使用的 `/api/events`、`/api/review`、`/api/config`、`/api/stats`、`/api/profile(s)` 与 `frigate/events`、`frigate/reviews`、`frigate/profile/*`、audio/classification 主题均不受影响，无需改代码。建议 Frigate 升到 0.18.4（安全修复），升级与本版本无关、可独立进行。注：此为发布说明级核查，未在真机 0.18.4 上实测。
 - Verified against the official Frigate 0.18.3/0.18.4 release notes: both are security fixes (NGINX2Root CVE-2026-123007, request-smuggling auth bypass GHSA-mfpr-ww27-42p4, nginx-vod-module bump) plus docs, with no breaking API/MQTT field or topic changes. The endpoints and topics this project uses (`/api/events`, `/api/review`, `/api/config`, `/api/stats`, `/api/profile(s)`, `frigate/events`, `frigate/reviews`, `frigate/profile/*`, audio/classification) are unaffected; no code change needed. Upgrading Frigate to 0.18.4 is recommended for the security fixes and is independent of this release. Note: this is a release-notes-level check, not a live 0.18.4 test.

### 升级注意 Upgrade notes

 - 纯控制台打磨：配置格式、通知行为、开关/HomeKit/MQTT 行为不变，升级即换镜像 tag，`/data` 不动。术语变化：界面「静音」统一为「静默」、「摄像头」统一为「相机」，功能不变。
 - Console-only polish: config format, notification behaviour and switch/HomeKit/MQTT behaviour are unchanged; upgrading is an image-tag swap, `/data` untouched. Wording only: 静音→静默 and 摄像头→相机 in the UI, same features.

## [v0.5.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.5.0) - Dec 12 2026

「控制台信息架构重构」：按任务分层代替按功能出身分层——监控（看）/ 控制（动）/ 配置（改）/ 系统（管）四组十项，设置目录页取消。视觉体系不动（Carbon 默认、七主题×深浅保留），后端零改动、配置格式零变化、旧配置原样加载；旧书签 hash 路由全部别名重定向。

"Console IA refactor": organised by task instead of by feature origin — Monitor / Control / Configure / System, four groups and ten items, settings directory page removed. The visual system is untouched (Carbon default, seven themes × light/dark kept), the backend is unchanged, the config format is unchanged and old configs load as-is; every old bookmark hash route redirects to its new home.

### 四组导航与一屏总览 Four-group navigation & one-screen overview

 - 侧栏十项四组、不再有展开子项：监控（总览 / 投递账本 / 反馈与噪音）、控制（开关与场景）、配置（通知渠道 / 通知策略 / Frigate 连接 / 消息模板）、系统（备份与安全 / 应用与外观）。设置目录页取消，其状态摘要迁为导航副标/徽标（今日已发送、投递失败数、待处理建议数、渠道/策略状态等）；设置搜索改为全局搜索，跳配置项。消息模板从目录卡提升为正式导航项，主题/深浅/语言收进应用与外观。
 - 总览重构为一屏：顶部四数条（今日已发送 / 被抑制及主因 / 投递成功率 / 渠道健康）、「需要处理」区置顶聚合渠道失败、断连、待批准反馈建议与更新横幅（无事时整区消失）、最近通知紧凑行（点行深链账本对应条目 `#/history/entry/…`）、快捷控制卡（场景三键 + 常用开关 + 静默 1 小时）。移动底栏五项：总览 / 账本 / 反馈 / 开关与场景 / 配置（配置进二级列表）。
 - The sidebar is ten items in four groups with no expandable sub-items: Monitor (Overview / Delivery ledger / Feedback & noise), Control (Switches & scenes), Configure (Channels / Notification policy / Frigate connection / Message templates), System (Backup & security / App & appearance). The settings directory page is gone; its status summaries moved into nav subtitles/badges (sent today, delivery failures, pending proposals, channel/policy state), settings search is global, Message templates is a first-class nav item, and theme/mode/language live in App & appearance.
 - The Overview fits one screen: a four-number strip (sent today / suppressed with top reason / delivery success rate / channel health), a Needs-attention zone aggregating channel failures, disconnects, pending feedback proposals and the update banner (the whole zone disappears when there is nothing to do), compact recent-alert rows that deep-link into the ledger (`#/history/entry/…`), and a quick-controls card (scene keys, frequent switches, mute 1 hour). Mobile bottom bar: Overview / Ledger / Feedback / Switches & scenes / Configure (Configure opens a second-level list).

### 通知策略 Notification policy

 - 路由规则 + 通用提醒 + GenAI + 威胁优先级 + 静默与过滤五页合并为「通知策略」一页四页签：发送规则（路由规则在上、通用提醒在下）/ GenAI / 威胁优先级 / 安静与过滤。统一保存条吸底，未保存计数按页签显示，页签间切换不丢编辑；离开通知策略组时有未保存拦截（保存并离开 / 放弃 / 留下）。字段路径与保存通道不变——后端零改动、配置零迁移。
 - Routing, general, GenAI, threat-priority and quiet-hours settings merge into one Notification policy page with four tabs: Sending rules (routing on top, general below) / GenAI / Threat priority / Quiet & filters. One sticky save bar counts unsaved edits per tab, tab switches keep edits in place, and leaving the policy group with unsaved changes is intercepted (save & leave / discard / stay). Field paths and the save channel are unchanged — zero backend change, zero config migration.

### 开关与场景拆分 Switches & scenes split

 - 原控制开关页（全站最长）拆分：开关与场景只留日常操作面——场景置顶（一键激活）、开关列表（每开关定时计划内联）、新增定时静默卡（按相机 / 全部静默，与总览快捷静默同一后端）、移动传感器；场景新建/编辑与新建开关表单折叠收起。一次性内容进备份与安全：HomeKit 配对二维码/配对码与桥接操作、MQTT 主题说明、MQTT 演示客户端、HomeKit 小贴士。Frigate profile 状态/切换卡迁到 Frigate 连接页。
 - The old controls page (the longest in the console) splits: Switches & scenes keeps only the daily operation surface — scenes first with one-tap activate keys, the switch list (per-switch schedules inline), a new timed-mute card (per-camera and mute-all, same backend as the Overview quick mute) and motion sensors; scene create/edit and the new-switch form fold away. One-time content moves to Backup & security: HomeKit pairing QR/PIN and bridge actions, MQTT topic docs, the MQTT demo client and HomeKit tips. The Frigate profile status/switch card moves to the Frigate connection page.

### 旧路由别名 Old-route aliases

 - 全部旧 hash 路由别名重定向，书签不失效：`#/status` → 总览，`#/settings` / `#/config` → 配置列表，`#/config/<section>[/<leaf>]` → 对应新页（通知策略五节落到对应页签、深链 leaf 保留），`#/config/controls` → 开关与场景，`#/controls/{mqtt,homekit,demo,tips}` 与 `#/config/controls/{mqtt,homekit,demo,tips}` → 备份与安全对应 leaf，`#/controls/profile` → Frigate 连接 profile 卡。新规范路由：`#/dashboard`、`#/history`、`#/feedback`、`#/controls`、`#/channels`、`#/policy/{rules,genai,threat,quiet}`、`#/frigate`、`#/templates`、`#/system`、`#/app`。
 - Every old hash route redirects, so bookmarks survive: `#/status` → Overview, `#/settings` / `#/config` → the Configure list, `#/config/<section>[/<leaf>]` → the matching new page (the five policy sections land on their tab, deep-link leaves kept), `#/config/controls` → Switches & scenes, `#/controls/{mqtt,homekit,demo,tips}` and `#/config/controls/{mqtt,homekit,demo,tips}` → the matching Backup & security leaf, `#/controls/profile` → the profile card on Frigate connection. Canonical routes: `#/dashboard`, `#/history`, `#/feedback`, `#/controls`, `#/channels`, `#/policy/{rules,genai,threat,quiet}`, `#/frigate`, `#/templates`, `#/system`, `#/app`.

### 升级注意 Upgrade notes

 - 纯控制台重构：后端 API、配置格式、通知行为、开关/HomeKit/MQTT 行为全部不变，升级即换镜像 tag，`/data` 不动，旧配置原样加载、无需迁移。唯一变化是东西的位置——找不到时用全局设置搜索，或直接打开旧书签（别名会带到新家）。
 - Console-only refactor: backend API, config format, notification behaviour and switch/HomeKit/MQTT behaviour are all unchanged; upgrading is an image-tag swap, `/data` is untouched and old configs load with no migration. The only change is where things live — use the global settings search, or open an old bookmark and the alias takes you to the new home.

## [v0.4.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.4.0) - Dec 12 2026

「摘要与反馈」：摘要说清通知情况，误报有处标记、调参有据可依，账本可以直接提问，Frigate profile 与新信号进控制台。旧配置原样加载；默认行为变化见「升级注意」。

"Digest & feedback": digests report the notification situation, false alarms can be marked and tuning gets evidence, the ledger answers questions, and Frigate profiles plus new signals join the console. Old configs load unchanged; default-behaviour changes are under Upgrade notes.

### GenAI 摘要 2.0 GenAI digest 2.0

 - 定时摘要合并投递账本叙事：chat prompt 附确定性账本事实块（已发/部分失败/被抑制计数、抑制主因 Top 3、相机排行、威胁分布、确认数、渠道失败数；长窗口账本保留不足时改用小时统计桶并注明口径），默认提示词改为「发生了什么 / 通知情况」两段式，自定义提示词时事实块附在末尾。`genai.schedules[].include_ledger` 默认开（旧定时升级后摘要变丰富，可关回旧行为）。回退链定版 chat → summarize（有 concerns 时）→ 同窗口统计摘要 → 事件列表，`genai.schedules[].fallback` 可选 `stats`（默认）/`list`/`none`；每一档在账本条目 detail 与 `reason_args.digest_source` 标注来源，不假装是 GenAI 写的。控制台 schedule 卡新增账本叙事开关、回退档选择与「预览摘要」（`POST /api/v1/digest/preview`，真调 Frigate GenAI、不发送、30 秒缓存、来源徽标）。统计摘要补上抑制/失败主因一行（小时桶 ByReason 此前只记不用）。旧配置原样加载。
 - Scheduled digests merge the delivery-ledger narrative: the chat prompt carries a deterministic ledger facts block (sent/partial/suppressed counts, top-3 suppression reasons, camera ranking, threat mix, acks, channel failures; hourly stats buckets with the basis named when ledger retention cannot cover the window), the default prompt is two-section (what happened / notification situation), and a custom prompt still gets the facts block appended. `genai.schedules[].include_ledger` defaults on (existing schedules get richer digests after upgrading; turn it off for the old behaviour). The fallback chain is chat -> summarize (concern windows) -> same-window stats digest -> event list, with `genai.schedules[].fallback` = `stats` (default) / `list` / `none`; every rung is labelled in the ledger entry detail and `reason_args.digest_source`, never masquerading as GenAI output. Schedule cards gain the ledger toggle, fallback picker and "Preview digest" (`POST /api/v1/digest/preview`, really calls Frigate GenAI, sends nothing, 30s cache, source badge). The stats digest gains a suppression/failure top-reasons line (the hourly buckets' ByReason was recorded but never aggregated). Old configs load unchanged.

### 反馈闭环 Feedback loop

 - 通知可标「有用 / 误报」：统一动作模型新增 `useful` / `false_alarm`（Telegram `fn1:u:` / `fn1:f:`、ntfy/Gotify 签名回调、控制台账本行按钮），与 ack 独立（ack=已处理，反馈=质量判断）。默认按钮集不变，须在 profile 的 `action_buttons` 里显式选入才出现（ntfy 3 席上限不被挤占）。标记追加写入 `feedback.jsonl` 并快照相机/标签/区域/威胁维度，账本条目回写 `feedback/feedback_at/feedback_via`；可改标、可撤销，保留 180 天。
 - Mark notifications useful / false alarm: the unified action model gains `useful` / `false_alarm` (Telegram `fn1:u:` / `fn1:f:`, signed ntfy/Gotify callbacks, console ledger-row buttons), independent of ack (ack = handled, feedback = quality judgement). Default button sets are unchanged — the buttons appear only where a profile explicitly selects them in `action_buttons`, so ntfy's 3 slots are never crowded out. Marks append to `feedback.jsonl` with a camera/label/zone/threat dimension snapshot and write back onto the ledger entry (`feedback/feedback_at/feedback_via`); re-marking and revoking work, retention is 180 days.
 - 控制台新增独立「反馈与噪音」页：标记覆盖率提示、相机×标签与相机×区域噪音排行（已发/已标记/误报/误报率/确认率）、误报时段分布。确定性建议引擎五族（安静渠道路由、max_threat=0 路由、单区域集中、相机冷却提高、有用却被抑制），每条带证据数字；**永不静默自动调参**——批准时服务端重算校验、自动备份、重载、验证，失败整体回滚；配置模型表达不了的修复（如区域反选）只出报告不出补丁。忽略 30 天。`alerts.feedback.enabled/min_samples/window_days`（默认 true/5/14）；`feedback.jsonl` / `proposals.json` 不进备份。旧配置原样加载。
 - New standalone console page "Feedback & noise": marking-coverage banner, camera x label and camera x zone noise rankings (sent/marked/false/false rate/ack rate), and the false-alarm hour distribution. A deterministic five-family proposal engine (quiet-channel routing, max_threat=0 routing, single-zone concentration, camera-cooldown raise, useful-but-suppressed) shows its evidence numbers; **never silent auto-tuning** — approval recomputes and revalidates server-side, backs up, reloads, verifies, and rolls back wholesale on failure; fixes the config model cannot express (e.g. zone exclusion) degrade to report text with no patch. Dismiss hides a proposal for 30 days. `alerts.feedback.enabled/min_samples/window_days` (default true/5/14); `feedback.jsonl` / `proposals.json` stay out of backups. Old configs load unchanged.

### 问通知 Ask the notifications

 - 账本页顶部「问通知」：结构化模式永远可用、确定性——时间窗/相机/结果/原因/关键词筛选复用账本查询，结果为聚合事实卡（计数/抑制主因/相机/威胁/确认/反馈）+ 依据条目（点条目定位账本），无 GenAI 也完整可用。点「用 GenAI 回答」才调 Frigate chat：prompt 只喂问题、聚合事实与至多 200 行条目（超限截断并注明），约束只依据给定数据、数据不足明说不知道；回答带「GenAI 生成 · 依据 N 条账本记录 · 可能有误」徽标、依据可展开，失败降级为结构化结果 + 原因码。永不定时、永不自动提问；GenAI 模式同 IP 限速 10 次/分钟。`alerts.general.ask_genai_enabled` 默认开（仅手动触发），关则隐藏按钮并拒绝 GenAI 提问，结构化查询不受影响。账本文本会发给 Frigate 配置的 GenAI provider（可能是云端），首次使用控制台明示。
 - "Ask the notifications" atop the ledger page: structured mode is always available and deterministic — window/camera/result/reason/keyword filters reuse the ledger query and return aggregate fact cards (counts, top suppression reasons, cameras, threat, acks, feedback) plus evidence entries, complete without GenAI. Only clicking "Answer with GenAI" calls Frigate chat: the prompt carries just the question, the aggregate facts and at most 200 entry lines (truncation stated), constrained to the given data and to saying so when data is insufficient; the answer is badged "GenAI-generated · based on N ledger entries · may be wrong" with expandable evidence, and failures degrade to the structured result with a reason code. Never scheduled, never automatic; GenAI mode is rate-limited to 10 asks/minute per IP. `alerts.general.ask_genai_enabled` defaults on (manual trigger only); off hides the button and refuses GenAI asks, structured queries unaffected. Ledger text goes to the GenAI provider configured in Frigate (possibly cloud), and the console says so on first use.

### 新信号与 Frigate profile Signals & Frigate profiles

 - **Profile 双向控制**（Frigate 0.18+）：订阅 retained `{prefix}/profile/state` 显示当前 profile，控制页 profile 卡经 MQTT `{prefix}/profile/set` 切换/停用（`none`），无需 Frigate 管理员 HTTP 会话；可用列表读 `GET /api/profiles`，失败降级手填（该端点正式文档未成页，形态变化只降级不报错）。场景可绑定 `frigate_profile`（空=不动、`none`=停用），场景定时由此兼作 Frigate 官方留白的 profile 调度；场景须等 profile 回声匹配才读作激活。切换会清除 Frigate 全部 runtime toggle 覆盖，卡片明示警告；Frigate <0.18 整卡禁用说明。profile 变化记账 `kind=system` 并标注本机/外部来源。`alerts.profiles.enabled` 默认开（只读展示 + 显式点击切换，永不自动切换）。
 - **Profile control** (Frigate 0.18+): the retained `{prefix}/profile/state` topic feeds the active profile, and the controls-page card switches/deactivates over MQTT `{prefix}/profile/set` (`none`), no Frigate admin HTTP session needed; the available list reads `GET /api/profiles` and degrades to typing a name when that call fails (the endpoint has no published docs page, so shape changes degrade, never break). Scenes can bind `frigate_profile` (empty = untouched, `none` = deactivate), so scene schedules double as the profile scheduler Frigate deliberately does not ship; a scene reads active only once the profile echo matches. Switching clears all Frigate runtime toggle overrides and the card says so; on Frigate < 0.18 the card is disabled with an explanation. Profile changes land in the ledger as `kind=system` with their source (this console/scene vs external). `alerts.profiles.enabled` defaults on (state display plus explicit clicks only, never automatic switching).
 - **状态分类 / 音频信号规则**：`alerts.signals.classification[]`（相机/模型/状态集）与 `alerts.signals.audio[]`（相机/类型，如 smoke_alarm、glass_break、scream，仅 ON 边沿 + 每规则冷却，默认 300 秒）命中走即时通知漏斗（开关/静音/小时上限），账本记 `kind=signal`，冷却内重复记抑制 `signal_cooldown`。默认无规则 = 零行为变化；未配置的分类模型只跟踪内存状态供展示、不记账不通知，状态主题非 retained，未见首次变化如实显示「未知」。音频转写文本永不推送；定时摘要可 `include_transcription: true`（默认关）并入 prompt，仅在有摘要开启时才捕获。
 - **State-classification / audio signal rules**: `alerts.signals.classification[]` (camera/model/states) and `alerts.signals.audio[]` (camera/types such as smoke_alarm, glass_break, scream; ON edge only plus per-rule cooldown, default 300s) run through the instant-notification funnel (switches/mute/hourly cap) and land in the ledger as `kind=signal`, with in-cooldown repeats recorded suppressed (`signal_cooldown`). No rules by default means zero behaviour change; unconfigured classification models are tracked in memory for display only — no ledger entry, no notification — and since the state topic is not retained, the console honestly shows "unknown" before the first change. Audio transcription text is never pushed; a GenAI schedule can opt in with `include_transcription: true` (default off) to merge lines into its prompt, captured only while some schedule opts in.
 - **对象分类 / 人脸 / 车牌回写**：`tracked_object_update` 的 classification/face/lpr 不再丢弃——按事件回写账本条目 `signals[]`（值 + 分数，条目详情可见）；识别值命中路由规则 `sublabels` 时向该规则 targets 补发一条（每事件×规则至多一次，初发时识别通常未到、家人专属规则此前永远匹配不上），未命中只回写不通知。
 - **Object classification / face / plate write-back**: `tracked_object_update` classification/face/lpr updates are no longer dropped — they write back onto the event's ledger entry (`signals[]` with value and score, shown in the entry detail); when the recognised value matches a routing rule's `sublabels`, one follow-up alert goes to that rule's targets (at most once per event and rule — recognition usually lands after the initial alert, so a "family only" rule could never match it), and unmatched updates only write back.

### 升级注意 Upgrade notes

 - 定时 GenAI 摘要默认带账本叙事（`include_ledger` 默认开），旧定时升级后摘要形态变丰富，可逐条关回旧行为；GenAI 失败默认回退统计摘要（`fallback: stats`），不再只记日志、不再丢摘要。
 - 统计摘要多一行抑制/失败主因。控制台多「反馈与噪音」页、账本「问通知」区与 profile 卡，无标记/无 profile 时为空态不报错；反馈按钮默认集不变，须 profile 显式选入。
 - 其余新功能默认无规则/不触发：信号规则默认空、转写进摘要默认关、profile 永不自动切换。`feedback.jsonl` / `proposals.json` 不进备份，恢复后已忽略建议可能重现。升级即换镜像 tag，`/data` 不动。
 - Scheduled GenAI digests carry the ledger narrative by default (`include_ledger` on): existing schedules get richer digests after upgrading, each can opt back out; GenAI failure now falls back to the stats digest (`fallback: stats`) instead of only logging and dropping the digest.
 - The stats digest gains a suppression/failure top-reasons line. The console gains the Feedback & noise page, the Ask box and the profile card, all empty-state (never errors) with no marks or no profiles; feedback buttons stay out of default sets until a profile selects them.
 - Everything else defaults to no rules / no trigger: signal rules empty, transcription into digests off, profiles never switch by themselves. `feedback.jsonl` / `proposals.json` stay out of backups, so a dismissed proposal may reappear after a restore. Upgrading is an image-tag swap; `/data` is untouched.

## [v0.3.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.3.0) - Dec 12 2026

「可信与可操作」：通知为什么没发、发到哪了、点按钮能不能真生效，这一版都给得出可查的答案。旧配置原样加载；三处默认行为变化见「升级注意」。

"Trustworthy and actionable": why an alert did not fire, where it landed, and whether a button tap really worked are all answerable now. Old configs load unchanged; three default-behaviour changes are called out under Upgrade notes.

### 投递账本 Delivery ledger

 - 历史页升级为投递账本：每次决策都记账——已发、部分失败、失败、被抑制、等待 GenAI。抑制带机器可读 `reason_code`（安静时段、区域/标签/分数过滤、冷却、静音、开关关闭、无可用渠道、路由无目标等）与逐门 pass/drop 门控链；同一 review 同因重复抑制合并计数。已发条目带每渠道投递结果，单渠道失败不再显示为全发成功。筛选/分页/导出服务端完成，新增 `GET /api/v1/ledger/summary` 汇总；保留条数 `alerts.general.ledger_retention`（默认 2000，旧 `history_retention` 仍作初始值），旧 `history.jsonl` 行原样可读、只是没有门控明细。
 - The history page is now a delivery ledger: every decision is recorded — sent, partial, failed, suppressed, held for GenAI. Suppressions carry a machine-readable `reason_code` (quiet hours, zone/label/score filters, cooldown, mute, switch off, no eligible channel, routing to nobody, …) and the gate-by-gate chain; repeats for the same review merge with a count. Sent entries carry per-channel results, so a partial failure no longer reads as success. Filtering/pagination/export are server-side, `GET /api/v1/ledger/summary` aggregates a window, retention is `alerts.general.ledger_retention` (default 2000; legacy `history_retention` still seeds it), and pre-ledger `history.jsonl` lines load unchanged without gate detail.

### 动作按钮 Action buttons

 - 一套动作模型（确认 / 小睡 30 分钟 / 静默 1 小时 / 静默到明早 / 全部静默 / 恢复）覆盖 Telegram、ntfy、Gotify：确认会停升级、取消等待中的 GenAI 扣发、同步 Bark/ntfy 副本并记账；静默只落定时静音层，不碰控制开关。ntfy/Gotify 按钮由手机/浏览器直连控制台回调（`alerts.actions.callback_base_url`，72 小时 HMAC 签名 token，免控制台密码、限速、CORS 预检），故须同局域网、VPN 或公网 HTTPS 反代——外网蜂窝无 VPN 时点按无反应，控制台如实明示。Gotify 按钮只在网页版 ≥3.2.0 显示，安卓 App 不显示（点通知开 review 页的 `click.url` 安卓可用）；Gotify token 改走 `X-Gotify-Key` 头，不再进 URL。ntfy 开按钮后 view 动作降为点按链接，`sequence_id` 让 GenAI 更新原地替换、别处确认可清除。Bark 无按钮，改为默认原地更新（见升级注意），别处确认同步更新或按 `ack_action` 删除。按钮签名密钥不进备份，恢复后旧按钮失效。
 - One action model (ack / snooze 30m / silence 1h / silence until morning / silence all / restore) across Telegram, ntfy and Gotify: ack stops escalation, cancels a pending GenAI hold, syncs the Bark/ntfy copies and is ledger-recorded; silences land on the timed-mute layer only. ntfy/Gotify taps call the console directly from the phone/browser (`alerts.actions.callback_base_url`, 72h HMAC token, no console password, rate-limited, CORS preflight), so they need the same LAN, a VPN, or a public HTTPS reverse proxy — on mobile data without a VPN a LAN address does nothing, and the console says so. Gotify buttons render only in the web UI >= 3.2.0, not the Android app (the new `click.url` review link does work there); the Gotify token now travels in the `X-Gotify-Key` header instead of the URL. With ntfy buttons on, the view action demotes to the click URL and `sequence_id` replaces the notification in place on GenAI update / clears it on ack elsewhere. Bark has no buttons and updates in place instead (see Upgrade notes), with ack syncing or deleting per `ack_action`. The button signing secret is not in backups; old buttons stop working after a restore.

### 路由 Routing

 - 规则新增 `max_threat`（威胁区间，如低威胁只发安静渠道；威胁未知不命中带上限的规则）、`enabled` 启停、`triggers`/`min_trigger_score` 语义触发器条件；`alerts.routing.no_match: none` 严格路由（无命中不发，默认 `all` 保持旧行为）。`alerts.routing.semantic_triggers.enabled`（默认关）消费 Frigate `{prefix}/triggers`，触发器只经点名它的规则发送、无规则不发，避免与 review 告警重复；命中规则与威胁依据进账本解释，`send_after_genai` 扣发释放时按已知威胁重算名单（只收窄）。
 - Rules gain `max_threat` (threat bands, e.g. low threat only to the quiet channel; unknown threat never matches a capped rule), an `enabled` switch, and `triggers`/`min_trigger_score` semantic-trigger conditions; `alerts.routing.no_match: none` is strict routing (default `all` keeps previous behaviour). `alerts.routing.semantic_triggers.enabled` (default off) consumes Frigate's `{prefix}/triggers`; a trigger sends only through a rule naming it, so it never double-notifies next to the review alert. Matched rules and the threat basis land in the ledger explanation, and a `send_after_genai` hold re-routes on release with the threat as then known (narrowing only).

### 备份 Backup

 - 恢复前可预演（已存备份或上传文件，上传不落盘）：完整性、离线配置校验、文件/配置节差异、开关数、版本对比、密钥存在性与拦截项，不触碰现状态。恢复本身改用同一离线校验，Frigate 当时不可达不再挡住恢复。脱敏导出（`?redacted=1`）剥离密钥供分享排查，清单标记 `redacted`，新版拒绝恢复并说明；旧版不认识该标记、会照常恢复脱敏包，切勿把脱敏包喂给旧版。
 - Rehearse a restore first (stored backup or upload; uploads never touch disk): integrity, offline config validation, file/config-section diff, switch counts, version comparison, secret presence and blockers, without touching live state. Restore itself now uses the same offline validation, so Frigate being unreachable no longer blocks it. The redacted export (`?redacted=1`) strips secrets for sharing and marks the manifest `redacted`; this version refuses to restore it and explains why — older versions do not know the marker and would restore it as-is, so never feed a redacted export to an older version.

### 版本、日志与指标 Version, logs & metrics

 - 更新横幅：服务端至多每 6 小时查一次 GitHub 发布、缓存结果，只提示永不自动更新，可跳过此版本；`alerts.general.update_check_enabled` 默认开、关则零外联。可选 Prometheus 指标 `GET /metrics`（`alerts.general.metrics_enabled`，默认关、关时 404；设了控制台密码时同样受保护；无相机 label）。日志密钥脱敏审计：渠道 URL 中的 token（Telegram bot、Discord/Mattermost webhook、Bark device key、Gotify query 等）在日志、账本错误与状态页中一律打码，`FN_JSONLOG=0` 不再误开 JSON 控制台日志。
 - Update banner: the server checks the GitHub releases feed at most every 6 hours and caches it; it only notifies, never self-updates, and a version can be skipped. `alerts.general.update_check_enabled` defaults on; off means zero outbound checks. Optional Prometheus metrics at `GET /metrics` (`alerts.general.metrics_enabled`, default off with a plain 404; behind the console password when one is set; no camera label). Log secret-redaction audit: channel tokens embedded in URLs (Telegram bot, Discord/Mattermost webhooks, Bark device key, Gotify query, …) are masked in logs, ledger errors and the status page, and `FN_JSONLOG=0` no longer enables JSON console logs by accident.

### 升级注意 Upgrade notes

 - 三处默认行为变化：① Bark 原地更新默认开（`update_in_place`，需 App ≥1.5.2、bark-server ≥2.2.5；旧版忽略 id、退化为堆叠，可关）；② Gotify 点通知改开 Frigate review 页（`click.url`），token 改走请求头；③ 更新检查默认开（每 6 小时一次 GitHub 发布请求，不带用户数据，可关）。其余新功能默认关或保持旧行为，旧配置无需改动。
 - Three default-behaviour changes: (1) Bark in-place updates default on (`update_in_place`; needs app >= 1.5.2 and bark-server >= 2.2.5; older versions ignore the id and stack as before; can be turned off); (2) tapping a Gotify notification now opens the Frigate review (`click.url`) and the token moves to a header; (3) the update check defaults on (one GitHub releases request every 6 hours, no user data, can be turned off). Everything else new defaults off or preserves previous behaviour; no config changes are required.

## [v0.2.2](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.2.2) - Dec 12 2026

### 界面 Console
 - Card-header title squeeze fixed: card/section titles keep a readable minimum width and the subtitle wraps below instead of compressing the title into a narrow multi-line column. This fixes the English dashboard "Channel delivery" title wrapping into its subtitle at desktop widths, and the same pattern on "System health" at mobile width; audited dashboard/controls/history headers in zh+en at 1440/1280/1024/390 across Carbon light/dark and 夜巡 dark with no remaining overlap or page overflow.

## [v0.2.1](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.2.1) - Dec 12 2026

### 文档 Documentation
 - Documentation, README and static-site refresh: solved-problems narrative, task-oriented docs （开始/通知/控制/运维 · Get started/Notifications/Control/Operations) with the config reference as appendix, Carbon-theme screenshots captured separately for Chinese and English, Docker Hub image documented alongside GHCR. No functional changes.

## [v0.2.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.2.0) - Dec 11 2026

### 界面 Console
 - Theme system rebuilt (v0.2.0 WS-A): theme and appearance are now two orthogonal axes — seven themes （夜巡 Night Watch, the new default; Carbon; 纸庭 Paper Court; 雾港 Fog Harbor; 经典 Classic; 护眼； Argon), each with light and dark variants, and a global appearance preference （跟随系统 / 浅色 / 深色） switchable from a topbar sun/moon toggle, the theme popover, and a mini segmented control at the sidebar foot. Maofan is removed (a stored maofan falls back to 夜巡）; the old 浅色/深色 themes merge into 经典 with a one-time migration that carries the implied appearance; 护眼 and Argon gain dark variants. A token-driven component polish layer lands across all themes: real button proportions and states, pill switches with a dot (ON is the soft green tier, distinct from the recessed OFF), ringed status pills, taller inputs with focus rings, inset-track segmented controls, and hover lift on cards/rows
 - Sidebar menu optimized (v0.2.0 WS-A): the 监控/管理 group labels give way to a hairline separator; the version moves into a chip on the brand row (the duplicate version line is gone); the status strip aligns to the nav width and is a real button into the dashboard; 通知记录 carries a red failure-count badge and 通知渠道 an anomaly dot, both fed by the status data the page already loads; the 设置 sub-list becomes a nested panel with the current section raised inside it, the parent row bold, the chevron hit area 26→34px, and expand/collapse animates (reduced-motion respected); the collapsed rail keeps its status dot (the old blanket span-hiding swallowed it), shows failure/anomaly/sub-page dots, marks the current section including settings sub-pages, and gains hover/focus tooltips; arrow keys move within the sidebar. Sub-items stay in the sidebar, directory chips and the mobile bottom bar are unchanged

### 通知 Notifications
 - Send after GenAI (v0.2.0 WS-B): every channel profile gains a 「GenAI 生成后发送」 option (`send_after_genai`, default off). When on, that profile's notification is held until the review's GenAI metadata arrives and then sent ONCE with the GenAI content — Bark and the other push channels no longer send an immediate alert plus a second GenAI update, and Telegram sends a single finished message (snapshot/clip, silence buttons) instead of snapshot-first plus caption edit. While GenAI is disabled the console toggle cannot be selected and a config save that newly enables it is rejected; disabling GenAI later leaves the flag inert (immediate send). The hold is bounded by `alerts.general.genai.wait_timeout_seconds` (default 120, console field under GenAI settings): on expiry the plain notification goes out anyway and a late GenAI update still follows the normal update path, so an alert is delayed, never swallowed. `update_notif: false` still releases holds (no update to other profiles). Eligibility is decided at event time; switches/timed mutes are re-checked at send time, so silencing during the wait suppresses the held send. History records the hold and its outcome （等待 GenAI 生成后发送 / GenAI 生成后发送 / 等待超时 / 未发送）, stats count only the actual send. Pending holds persist in `$DATA_DIR/genai_wait.json` and resume across restarts. Reviews mode only; test notifications, summaries and disconnect alerts unaffected
 - Telegram inline silence buttons (v0.2.0 WS-B): per-profile opt-in (`alerts.telegram[].buttons_enabled`, default off, console toggle with the exclusivity warning beside it). Notifications carry [静默 1 小时] [静默到明早] / [全部静默 1 小时]; a tap applies a timed mute (per-camera, or the new all-cameras timed-mute layer — never the HomeKit/MQTT control switches, summaries silenced too, console mute list shows and cancels it) and the keyboard swaps in place to [已静默至 HH:MM · 点此恢复]. GenAI caption edits and snapshot→clip replacement re-send the keyboard computed from current mute state, so buttons survive the whole message evolution; scheduled summaries carry none, test notifications carry a path-check button that never mutes, and an over-long camera name degrades to no buttons instead of failing the send. Taps arrive via `getUpdates` long polling (outbound only, proxy-aware dedicated client, one poller per unique token, config-reload reconciliation stops the old poller first, offset persisted in `telegram_state.json` by token hash, first enable drains the backlog, taps queued during downtime are not executed late). Exclusivity guardrails: startup `getWebhookInfo` precheck (an existing webhook is never deleted unilaterally), 409 → long backoff, both surfaced as conflict state on the console profile card and `GET /api/v1/telegram/buttons`; chat whitelist enforced, group members can tap. Polling is fully isolated from sending. **Use a dedicated bot**: enabling buttons takes over all updates for that token. `mute.json` gains an optional global field (legacy flat files still load); mute API gains `scope=global`
 - Disconnect alerts + Bark LAN image fallback (v0.2.0 WS-B): new `alerts.general.disconnect_alerts` (console card 通用提醒 → 断连告警； enabled, threshold_minutes default 5, per-source toggles, targets) watches the Frigate API (`/api/version` probe every 30s, also keeping the dashboard health tile current), the MQTT broker connection, and per-camera frame flow (`camera_fps` 0 in `/api/stats`, only while the API answers so a Frigate outage does not double-alert every camera). An outage must persist past the threshold for one alert, recovery sends one more; blips and flapping never spam, and a 90s startup grace covers the initial connect. System alerts respect the global switch only — camera/instant/scheduled/channel switches do not gate them and they bypass the hourly cap; outcomes land in history with the usual result classification. Bark snapshot images no longer require `frigate.public_url`: without one, the image URL uses the Frigate LAN address, so the phone shows the snapshot on LAN/VPN and simply misses the image outside (Bark has no base64 image support — the APNs payload cap rules it out); summary notifications still carry no image
 - History enhancement + statistics digest (v0.2.0 WS-B): history retention is configurable (`alerts.general.history_retention`, 100–5000, default 100, console field under 通用提醒； lowering trims immediately, on disk too). `GET /api/v1/history` filters and paginates server-side (`camera`, `result` sent/failed/muted/filtered, `channel`, `q`, `from`/`to` RFC3339, `limit`/`offset`) and returns `total` plus camera/provider facets and the retention in force; entries carry an explicit `result` category (derived for pre-v0.2.0 entries). The history page uses it: date-range inputs, 加载更多 pagination, and 导出 JSON / 导出 CSV buttons (`GET /api/v1/history/export?format=json|csv`, current filters applied); the dashboard mirror fetches only the newest 100. New daily/weekly statistics digest (`alerts.general.stats_digest`: enabled, frequency, time, weekday, targets; console card with preview and send-now, `POST /api/v1/stats_digest/preview|run`): counts by result, camera ranking, per-channel deliveries, busiest hours and recent failures over the last 24 hours / 7 days. Aggregation runs on hourly counters persisted to `$DATA_DIR/stats.json` (90 days kept, test notifications excluded), so a 100-entry history retention cannot starve a weekly digest; a window that predates counting says so in the text. The digest rides the scheduled-summary path — scheduled-kind switches and the hourly cap apply, and the outcome is recorded in history
 - Bark notifications now carry the event snapshot: the payload gains Bark's `image` field, addressed by `frigate.public_url` (the same mechanism as Gotify's big image; snapshot bbox/timestamp/crop modifiers carry over). The phone fetches the image URL, so the public URL must be reachable from the phone; without a public URL, Bark stays text-only. Summary notifications carry no image. The Bark card's icon hint in the console says so in both languages

### 控制 Controls
 - Motion sensors + multi-zone routing (v0.2.0 WS-C): each camera can opt in to a HomeKit MotionSensor accessory (`<camera> 移动`, hideable, aid kept) plus a retained MQTT state topic (`<prefix>/sensor/<camera>/motion`, `ON`/`OFF`), from the new 移动传感器 console card or `POST /api/v1/controls/sensors/<camera>/enabled`. The trigger is Frigate's detection pipeline — a review carrying detections, or a tracked-object event — not raw pixel motion; audio-only reviews do not trigger, and notification switches/quiet hours/filters deliberately do not gate it. The sensor auto-resets after a global quiet period (default 60s, console-adjustable); live state is in-memory, definitions persist in `switches.json` as optional fields (old files load unchanged), sensor aids draw from the custom pool and are never reused, and deleting a camera deletes its sensor. Zone conditions in routing rules and per-provider filters now match the union of current zones, the review zone list and `entered_zones` (an object that passed through the driveway counts for a driveway rule); the global zone allow/block filter keeps its current-zone semantics, and the console already offered Frigate's configured zones as chips on those fields
 - Per-switch schedules and scenes (v0.2.0 WS-C): every switch can carry timed rules （定时计划 button on its console row; `PUT /api/v1/controls/schedule/<slug>`) — weekdays 08:00 OFF, 18:00 ON — applied through the normal flip path so MQTT retained state, the HomeKit accessory and `last_command_source` （定时计划） stay in sync. A schedule is independent of quiet hours and timed mute; a manual flip stands until the next scheduled transition; a transition missed while the process was down is applied on restart only when it is newer than the switch's last change, so a pre-restart manual flip is never undone. Scenes （离家/在家/夜间/custom) apply a named set of switch states in one tap from the console, over MQTT (`<prefix>/scene/<slug>/set`, payload `ON`) or from HomeKit, where each scene is its own switch accessory (hideable, aid kept). Scene state is reflective — ON exactly when every member matches — on the retained MQTT state topic, in the Home app and in the console, so flipping a member by hand turns the scene off and the HomeKit scene switch works as an automation trigger; turning a scene OFF is a no-op that re-pushes the reflective state. Member flips record source 场景. Schedules and scenes persist in `switches.json` as optional fields (old files load unchanged, no migration); scene aids draw from the custom pool and are never reused

### 平台 Platform
 - Boot-crash fix before re-cut: the schedule endpoint is `PUT /api/v1/controls/schedule/<slug>` (literal-first). The originally merged `PUT /api/v1/controls/<slug>/schedule` conflicted in net/http ServeMux with `PUT /api/v1/controls/scenes/<slug>` and panicked at startup; plain-handler routes also gained explicit methods. A regression test now registers the full production route table on a real ServeMux in CI.
 - State backups + optional console password (v0.2.0 WS-D): a new 备份与安全 console page (settings directory + sidebar) lists timestamped state snapshots under `<data-dir>/backups`, taken automatically on every config save and (debounced, rate-limited) after switch-store changes, newest 20 kept. An archive holds `config.yml`, `switches.json` (switches/scenes/sensors/schedules), `mute.json`, `stats.json` and `templates/*.template` with a checksum manifest — never the HomeKit pairing, notification history or the console password, so a restore cannot unpair the home or change the password. Restore (stored backup or imported file) validates the archive and the restored config before touching disk, snapshots the current state first (`pre-restore`), applies via staged renames with rollback on failure, then reloads config/switches/mutes/stats and resyncs HomeKit; backups can be downloaded and deleted. Archives carry the same plaintext secrets as `config.yml` and are written `0600`. API: `GET/POST /api/v1/backups`, `POST /api/v1/backups/{name}/restore`, `DELETE /api/v1/backups/{name}`, `GET /api/v1/backups/download?name=`, `POST /api/v1/backups/import`. Optional console password, off by default and never forced: setting one (console card, min 8 chars) gates the console and `/api/v1/*` behind a session (HttpOnly cookie, or the login token as a Bearer header for API clients); `healthz`/`readyz` and the login flow stay open, unauthenticated API calls get a 401 JSON, and the console shows a login screen. The password is stored only as a PBKDF2-HMAC-SHA256 hash in `auth.json` next to the config file (not in `config.yml`, not in backups); changing or disabling it requires the current password and revokes existing sessions; repeated login failures lock that address out for 5 minutes. It is defence in depth for a trusted LAN or a reverse proxy — still do not expose the port to the internet
 - Engineering debt (v0.2.0 WS-D): a PR-triggered CI workflow (`.github/workflows/ci.yml`) now runs gofmt, `go build`/`go vet`/`go test` with the `goolm` tag on every pull request, ready to become a required status check. The huma zero-value default trap is closed for the remaining fields whose zero is a legitimate setting: GenAI `enabled` / `update_notif` (explicit `false`) and `summary_idle_time` (`0` = disable), plus the whole threat-priority mapping (gotify/pushover priority `0`, `telegram_silent_normal: false`) are pointer fields now, so an explicit zero in a config PUT or YAML file survives instead of being silently replaced by the `default:` tag; absent keys still take the documented defaults, and a partial threat-priority mapping now defaults its missing fields instead of failing validation. The first-run wizard's SMTP step gains the recipient field the backend requires (plus an optional sender), so wizard-saved SMTP profiles validate; the MQTT demo card no longer describes itself by analogy to Home Assistant

## [v0.1.9](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.9) - Dec 11 2026
 - Every switch can now be hidden from HomeKit: each row on the controls page (global, per-camera, custom) gains a "在 HomeKit 中隐藏" / "在 HomeKit 中显示" button. A hidden switch has no HomeKit accessory — hiding removes it from the Home app live, the row shows a muted "HomeKit 中已隐藏" badge (`hk_sync` reads `hidden`), and the console and MQTT keep controlling it (retained state stays published, `set` still works, dashboard widget unchanged). The aid is kept while hidden, so showing the switch again re-adds the accessory with the same HAP identity and the Home app tile, room and automations survive (same-aid re-add verified against a live HAP server in tests). New endpoint `POST /api/v1/controls/<slug>/homekit-hidden {hidden}`; switch rows carry `homekit_hidden`; `switches.json` gains an optional field (old files read as visible, no migration). A state flip or a resync never resurrects a hidden switch, and hiding while the bridge is stopped excludes it from the next start
 - v0.1.7 review nits (N1–N8) cleaned up: the 设置 sidebar row now derives from the same `NAV_ITEMS` entry as every other row instead of a hand-written copy; the sidebar collapse button reports `aria-expanded`; the YAML save preview shows the full text (scrollable) instead of truncating at 3000 chars while claiming to be exact; the history mute dialog stays open until the mute POST lands (failure keeps the dialog for retry) and its duration select id now says minutes, matching its values; template saves go through the same preview modal as config/YAML saves, guard "保存并离开" included; the save preview can no longer stack under the route guard (z-order plus sequencing); dark maofan `.pill.bad` keeps `#ff858b` over the plan table's `#ff777d` deliberately, as the higher-contrast value; light-maofan accent fills darken from `#18a3ba` to `#117a8c`, so white 12px text on theme/language/density active pills goes from 3.01:1 to 5.02:1. Also fixed: the `common.unsavedDot` i18n value embedded a stray `</button>` in the dirty-dot markup
 - First-run wizard fixes: step 3 no longer forces every profile field non-empty — only the fields the backend actually requires block saving (Bark's sound/badge/icon/url/group/level, webhook method, mattermost channel and the SMTP port may stay empty; Apprise keeps its token-xor-urls rule, tags required with a token). If `GET /config` fails, the console now degrades visibly instead of dying silently: save/Ctrl+S report that the config is not loaded, and the wizard shows the load error with a retry button instead of a stuck blank page

## [v0.1.8](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.8) - Dec 11 2026
 - Camera switches can now be deleted: `DeleteSwitch` used to reject every non-`custom` type and the console never drew a delete button on camera rows, so a stale camera stayed in `switches.json` forever — and the HomeKit bridge rebuilds its accessories from the store on every start, so the tile came back on every restart. Deleting a camera clears its retained MQTT state and removes the HomeKit accessory live (the global switch stays undeletable, rename stays custom-only). A new reconciler (30s after startup, then every 15 minutes) re-reads Frigate `/api/config` and prunes cameras Frigate no longer reports; fetch failure, parse failure or an empty camera list never prunes. A camera Frigate still reports comes back on its next event (fresh aid, never reused)
 - v0.1.7 review fixes (S1–S9): small-text accents in light maofan now use the deeper teal `#117a8c` instead of the 2.7:1 `#18a3ba` (the `--fn-info` token was defined but never used); the maofan directory-chip override no longer swallows the hover border and search highlight; the theme popover item reads "猫饭（跟随系统）" / "Maofan (follows system)"; the collapsed rail expands only after the route guard commits the navigation, so refusing ("stay") no longer persists an expansion; the content column animates with the rail (`margin-left` .18s); the 30s dashboard tick is now a real light poll (only `/api/v1/status`, health strip in place — no version, history, provider rail, healthz/readyz or mutes, and a failed tick changes only the 更新于 line); YAML edits enter dirty tracking, the route guard and `beforeunload`, and the YAML card is cleared whenever it holds no unsaved edits so it can never show pre-save text; the topbar test poll is cancellable (a navigation or a newer test makes it stale, no late toast on the wrong page; a transient status failure retries instead of aborting); "查看全部" carries the dashboard search to the history page. Also fixed while implementing S7: guard "保存并离开" saved but never navigated, because `confirmSave` cleared `afterSaveNav` before the PUT — the pending navigation is now captured first. The light-maofan ok text darkens to `#146c38` (5.9:1 on the pill background; the plan's "≈4.6:1" for `#1d8f4c` does not reproduce — it is 3.75:1)

## [v0.1.7](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.7) - Dec 10 2026
 - New fifth theme "猫饭" (Maofan), now the default for new visitors: teal accent, charcoal primary buttons and charcoal sidebar active item, light-background status pills; light + dark in a single entry that follows the system. The four existing themes stay switchable, and the theme popover gains a "猫饭（跟随系统）" item
 - Navigation is unified on both ends: the sidebar and the mobile bottom bar render from one navigation tree (总览 / 通知记录 / 通知渠道 / 设置). The sidebar gains 通知记录 and drops the 消息模板 top row — templates are now reached from the settings directory card (or `#/templates`) only. The sidebar collapses to a 68px icon rail (bottom button, persisted, restored before first paint); clicking the 设置 branch while collapsed expands it first
 - Save convergence: the header save button is greyed out while clean (Ctrl+S still reports "nothing to save"); YAML edits go through the same save preview as the form (the modal shows the exact text to be saved); the templates save button follows the same dirty language. Leaving a dirty config/templates page opens a three-choice guard (save & leave / discard & leave / stay), and the floating-bar discard asks for confirmation; the "放弃修改，重新读取" menu item is gone
 - The topbar test notification is now polling-verified like the channel-card tests (delivered / failed / no delivery) instead of toasting "sent" as soon as the POST lands; on mobile the topbar pill keeps its two-character state （开启 / 已停） instead of hiding the text and leaving only a dot
 - Config section pill strip now shows on desktop too (sticky, same strip as mobile); presets move into the 通知渠道 section (directory leaf and deep link follow) and quick-add buttons name the channel （添加 Telegram …); density is global — the dashboard mirror and the history page share the toggle, and the dashboard result filter is gone (search only); muting from history is an in-place dialog instead of a jump to the dashboard, and quiet hours are renamed 静默时段（按时间）; the controls page pairs MQTT | HomeKit and 新建开关 | 演示
 - The sidebar status block is a plain display (no longer a button to the dashboard); the sidebar-bottom language switch and setup link are gone (language lives in the theme popover, the guide on the settings directory card); the field-path toggle moves into "更多操作", whose YAML / backup / import items each carry a one-line description; the hint bar slims to one line and the Ctrl+S / Esc note moves into the save preview modal; restore-default asks first and names the template （恢复默认（纯文本）). The dashboard polls lightly every 30 seconds (switch sync stays 5s, failures only rewrite the 更新于 line, paused while hidden, catch-up on return after >15s)

## [v0.1.6](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.6) - Dec 10 2026
 - The settings sidebar now lists the sections without a top-level row: under 设置, eight sub-items (应用 / Frigate 连接 / 路由规则 / 通用提醒 / GenAI / 威胁优先级 / 静默与过滤 / 控制开关) in directory order, text-only, no icons. The list auto-expands on any settings-related page and collapses on 总览 / 通知记录; the chevron toggles it by hand and the manual state lasts until the page is left (never persisted). The active sub-item gets the blue bar + light-blue background; on 通知渠道 / 消息模板 / 首次引导 the top row is active and the list stays expanded with nothing highlighted
 - Settings directory cards now carry leaf chips: every sub-setting gets a chip that deep-links straight to it (two-segment hash, e.g. `#/config/genai/schedules`), with a blue landing highlight and the full-path breadcrumb ("设置 / GenAI / 定时总结"). At most 4 chips show per card, the rest hide behind a `+N` chip that expands in place; chip numbers appear only where the data already exists (configured channels, rule counts, enabled schedules). Directory search now also matches sub-settings and highlights the matching chips
 - Mobile is unchanged: the 4-key bottom bar, the section pill strip and leaf navigation via directory chips are exactly as before; the 37 leaf sub-settings do not go in the sidebar (two levels max)

## [v0.1.5](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.5) - Dec 10 2026
- Split notification switches into instant / scheduled: custom switches gain two new target kinds, `instant` and `scheduled`. An `instant` switch gates the `sendAlert` funnel (event alerts, audio-only reviews, GenAI caption updates and threat escalations); a `scheduled` switch gates the `dispatchSummary` funnel (clock schedules and idle activity summaries alike). The two gates are independent, and when several switches of one kind exist all of them must be ON (AND). With no switch of a kind, that funnel is unchanged. Test notifications still bypass both gates, exactly as they bypass all gates
- A custom switch bound to `all` gates nothing — it is a standalone control bit for MQTT / HomeKit automations. The console label said "全部通知" (all notifications), which read as if it controlled everything; it now reads "不控制通知（独立开关）" / "Does not control notifications (standalone)". The kind value `all` is unchanged. Existing `instant_notify` / `scheduled_notify` switches (target `all`) must be deleted and re-created with the new target kinds to actually gate notifications — same slug keeps the MQTT topics unchanged, HomeKit accessories get new aids (re-room / rebuild automations in the Home app, no re-pairing)
- The new-switch form's 控制对象 dropdown gains 即时通知 / 定时通知; the switch list and dashboard widget show the kind ("即时通知" / "定时通知") instead of mislabeling the row as "全部通知"; the target id field hides for the kinds that take no id
- Dropped alerts are recorded in history as "即时通知已关闭" / "定时通知已关闭", and a gate drop consumes no cooldown

## [v0.1.4](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.4) - Dec 10 2026
 - Custom switches now sync to HomeKit instantly: creating, deleting or renaming a switch adds, removes or renames its accessory live, without restarting the HAP server and without touching pairing (v0.1.3 restarted the bridge on every create/delete and never applied a rename — iOS kept showing the old name)
 - The HAP library is now the `izerok/hap` fork (upstream `brutella/hap` v0.0.35 + public `AddAccessory` / `RemoveAccessory` / `UpdateAccessoryName` / `RefreshConfig` / `Version` / `BridgedAccessories`; the fork also fixes the upstream iid allocator so the upstream `TestConfigHash` failure is gone). `Restart()` remains as the manual fallback, and the console gains "重新同步 HomeKit" (reconcile the bridge with the switch store) and "重启 HomeKit 服务" buttons
 - Per-switch HomeKit sync status in the console: each row shows 已同步 / 正在同步 / 等待同步 / 同步失败（带重试）; the pairing card shows the bridge-level sync state and any sync error; the dashboard widget warns when a switch failed to sync. Sync state is in-memory only (not persisted in `switches.json`) and the `GET /api/v1/controls` rows carry `hk_sync` / `hk_sync_error` / `hk_synced_at`; the bridge status gains `sync_state` / `sync_error` / `restart_state`
 - New endpoints: `POST /api/v1/controls/homekit/resync` (reconcile the running bridge with the switch store) and `POST /api/v1/controls/homekit/restart` (manual bridge restart)

## [v0.1.3](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.3) - Dec 09 2026
 - Add notification control switches: a built-in global switch, one switch per camera (created on first sight), and user-defined named switches bound to a camera, all cameras or one channel profile (`telegram#0`); the switch store is the single source of truth, persisted in `switches.json` next to the config file, so a restart restores the last state (previously the global switch reset to ON)
 - Publish switch state to MQTT under `frigate-notify-plus/switch/<slug>/state` (retained, QoS 1) and accept `.../set` commands (never retained, absolute `ON`/`OFF` only), plus a retained `frigate-notify-plus/available` birth/last-will; the existing Frigate MQTT connection is reused, states are republished and subscriptions renewed on every reconnect, and graceful shutdown sends retained `offline`
 - Embed a native HomeKit (HAP) bridge (`brutella/hap` v0.0.35): one bridge ("Frigate Notify") plus one Switch accessory per control switch on :51826, pairing store under `<data-dir>/homekit`, QR code + setup code in the console; PIN/SetupId are randomly generated on first run and persisted, never a default; adding or removing a switch restarts only the HAP server (pairing unaffected)
 - New console page `#/config/controls` (also a settings-directory card, 11 cards) with the MQTT status bar, the HomeKit pairing card, the switch list, a new-switch form and an MQTT demo that really publishes a `set` through the broker and waits for the state echo; the dashboard gains a switch widget in the right rail; dashboard and controls pages poll every 5 seconds
 - Close the four global-switch bypasses: audio-only reviews, GenAI updates and GenAI summaries now respect the global switch (test notifications intentionally still bypass it); a switch-off drop is recorded in history as "全局通知已关闭" / "相机通知已关闭"
 - Fix the dashboard MQTT tile reporting "disconnected" while connected: the backend status is `ok`, the console compared against `connected`
 - The `notif_state` API is now the global switch's alias: it reads and flips the persisted switch, so the change survives restarts and fans out to MQTT and HomeKit

## [v0.1.2](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.2) - Nov 26 2026
 - Add outbound proxy support for notification delivery: a global `alerts.general.proxy` (`url` + `no_proxy`) applies to every notification channel and the monitor check-in, and each provider profile accepts its own `proxy` override — empty follows the global proxy, `direct` forces a direct connection, or a proxy URL of its own (`http://`, `https://`, `socks5://` or `socks5h://`, optionally with credentials)
 - The Frigate server itself is never proxied: its host is always on the bypass list, the `no_proxy` list also covers SMTP deliveries, and Frigate-bound requests keep following the Frigate HTTP contract
 - No silent fallback: when the proxy is unreachable the delivery fails and the error names the proxy; proxy credentials are masked in logs, validation errors and the Web UI save-diff preview

## [v0.1.1](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.1) - Nov 26 2026
 - Add a chat digest for scheduled GenAI summaries: Frigate's chat endpoint composes the window's events into one chronological digest, each schedule can carry a custom prompt, and a fallback ladder (chat -> summarize when the window has concerns -> per-event list -> "no activity" line) makes sure a digest is always delivered
 - Fix chat requests bypassing the shared Frigate HTTP contract: they now go through `util.HTTPPostFrigate` with the login session and `ignoressl` support, so digests work when Frigate authentication is enabled or Frigate serves a self-signed HTTPS certificate
 - Fix a slow summary run swallowing a neighbouring schedule for the whole day: due schedules are now marked fired at dispatch and each runs in its own goroutine
 - Fix Frigate's canned "maximum tool call iterations" reply being delivered as the digest: a chat response with `finish_reason=length` is now treated as a failure and falls back
 - Fix a race in the notification status counters when sends run concurrently (counters now guarded by a mutex)

## [v0.1.0](https://github.com/izerok/frigate-notify-plus/releases/tag/v0.1.0) - Nov 25 2026
 - First release on this fork's own version line: Frigate Notify Plus no longer follows upstream frigate-notify versioning — the `v0.5.4-webui.*` prerelease series ends at `v0.5.4-webui.15`, and the app now reports itself as `v0.1.0`
 - Redesign the Web UI console: sidebar shell with a resident status summary, hash-based deep links (`#/status`, `#/config/<section>`, ...), a status dashboard, a floating save dock with change count and save-diff preview, and a tabbed template editor
 - New default Web UI palette: a brighter blue design system replaces the previous light theme; dark, eye-care green and Argon themes remain available
 - Web UI is now bilingual: a 中文 / English switcher in the sidebar switches all UI text in place (choice stored in the browser, Chinese by default)
 - Fix the status page notification tile briefly reporting "on" before the real notification state has loaded; it now shows a loading state until the state is known
 - Fix the GenAI and threat-priority config cards' "modified" badges lighting up for the wrong section, and scope those cards' restore-defaults buttons to their own settings
 - Slim down the bilingual README (347 -> 90 lines) and add Web UI screenshots
 - Rename the project to Frigate Notify Plus (`github.com/izerok/frigate-notify-plus`, binary/image `frigate-notify-plus`); Web UI console, GenAI notifications, per-camera cooldown, routing rules, threat priorities, per-camera mute, Bark channel, GenAI escalation, hourly notification cap, and scheduled GenAI summaries are fork features — see the [README](https://github.com/izerok/frigate-notify-plus/blob/main/README.md)
 - Add ability to send the snapshot first, then replace it in-place with the event video clip via [Telegram](config/file.md#telegram) (`send_clip_after_snapshot`), with a configurable `clip_max_size` upload limit
 - Add option to re-encode [Telegram](config/file.md#telegram) clips to a smaller video with ffmpeg before upload (`clip_transcode`), optionally on a GPU via VAAPI. The Docker image is now based on Alpine & includes ffmpeg
 - Frigate 0.18 support: threat level now renders as "Normal", "Suspicious" or "Critical" to match Frigate's 0-2 scale (was "Minor"/"Moderate"/"High")
 - Add `.Extra.GenAIObservations` template variable (Frigate 0.18+) and append it as a timeline to Telegram GenAI updates; also included in the default webhook payload
 - Include Frigate's error message when a GenAI activity summary request is rejected
 - Fix GenAI activity summaries being sent with Frigate's "No activity/concerns were found" placeholder text; a summary is now only requested when a review in the period was flagged by GenAI
 - Fix GenAI update notifications being sent for reviews whose initial alert was dropped (e.g. detection-only reviews with `notify_detections` off, or filtered zones/labels/cameras)
 - Fix duplicate Telegram alerts, and GenAI captions being undone by the clip swap, when a GenAI update arrived while the initial alert was still being sent; the update now waits for that alert to finish and then edits it
 - In `reviews` mode, a tracked object now alerts only once per zone even when it appears in several Frigate reviews, until it has gone 1 hour without alerting on a new zone (previously each new review could alert again)
 - In `reviews` mode, an object that already alerted (on its zone, or at all with `notify_once`) no longer stops a new object in the same review from alerting; the alert is sent for the new objects
 - In `reviews` mode, an object dropped by a filter (e.g. quiet hours or `min_score`) can still alert once it passes; previously its zone already counted as notified
