[English](README.md) | 简体中文

# Frigate Notify Plus

<p align="center"><img src="docs/img/logo.png" width="120" alt="Frigate Notify Plus logo"></p>

[![GitHub Repo stars](https://img.shields.io/github/stars/izerok/frigate-notify-plus)](https://github.com/izerok/frigate-notify-plus) [![Latest tag](https://img.shields.io/github/v/tag/izerok/frigate-notify-plus)](https://github.com/izerok/frigate-notify-plus/releases) [![License: MIT](https://img.shields.io/github/license/izerok/frigate-notify-plus)](LICENSE) [![Go version](https://img.shields.io/github/go-mod/go-version/izerok/frigate-notify-plus)](go.mod)

**Frigate 检测到了，通知应该说清发生了什么。** Frigate Notify Plus 是 [Frigate](https://github.com/blakeblackshear/frigate)（0.18.x）的通知边车：把 GenAI 事件描述带进每条通知，发到你已经在用的 12 个渠道；开关、场景、移动传感器进 HomeKit 和 MQTT；全部在网页控制台里配置，不用手写 YAML，不需要 Home Assistant。

![控制台总览（Carbon 浅色）](docs/screenshots/zh/dashboard.png)

**看 82 秒介绍视频**——首次引导、通知渠道、开关与场景、投递账本排障、搜索：

[![观看 Frigate Notify Plus 介绍视频](docs/img/video-cover-zh.png)](https://github.com/izerok/frigate-notify-plus/releases/download/v0.10.0/frigate-notify-plus-zh.mp4)

## 它解决什么问题

| 问题 | 解法 |
| --- | --- |
| 明明投递在失败却报「系统正常」、二进制自报错版本、非向导新装刷屏、测试能假成功 | v0.15.0 诚实轮：今日失败计入「要你处理」，总览所有数字同一时间窗、同一事实只讲一遍；版本号单一事实源（发版 tag 注入+CI 门禁），修 v0.14.0 自报 v0.13.0；快速添加/预设/YAML 导入的首个渠道同样拿到向导防刷屏起步值（冷却 60 秒、每小时上限 30、断连告警开、GenAI 空闲摘要关，存量零迁移）；测试按 test_id 报本次逐渠道结果（部分失败点名渠道、Frigate 不可达显式报错）；诊断包带渠道状态/最后错误/最近失败账本，错误面一键直达；能力矩阵锚点 chip+搜索（能力/快照/原地更新）+向导能力行三路可达；移动策略首屏先见真实设置，问通知筛选折叠。零新配置键 |
| 总览答不了「现在到底行不行」、不知道它吵了你多少次、渠道差异靠试错、测试失败只有原始报错 | v0.14.0 社区学习落地轮：总览首屏四问条（连接/现在/最近投递/要你处理，每格直达修复面）+ 近 24 小时打扰卡（真实账本：已发送/被拦下/失败+最吵相机，一键看它的通知或调冷却）；渠道页 12 渠道能力矩阵（快照图/按钮/静默优先级/原地更新，降级明说）+ 同屏信任说明（密钥只存本地、打码、日志脱敏、无遥测）；所有测试失败走「发生了什么/什么还安全/下一步点哪」三段式+去修改直达；暂停时账本空状态明说未发送是预期。零新配置键 |
| 通知只有「有人」和截图 | GenAI 标题/摘要/威胁等级进通知，Telegram 同消息演进图→文→片段 |
| 同一事件发两条 | 「GenAI 生成后发送」：扣住等 GenAI，只发一条，超时兜底不丢通知 |
| 刷屏没处静默 | Telegram 内联按钮：静默 1 小时 / 到明早 / 全部静默，可恢复 |
| Bark 没图、还要公网地址 | Bark 带快照：有 public_url 走公开地址，没有用 Frigate 内网地址拼图 |
| 开关挤满 HomeKit | 每开关可单独隐藏/显示，保留同一配件，MQTT 与控制台照常控制 |
| 相机死了没人报 | 断连告警：Frigate/MQTT/相机三源，防抖 + 恢复报 |
| 配置改坏回不去 | 自动备份保留 20 份，一键恢复，失败回滚 |
| 离家逐个翻开关 | 场景一键切换 + 开关定时计划，场景可作 HomeKit 自动化触发器 |
| 发没发出去没数 | 投递状态、账本筛选导出、每日/每周定时总结（统计版） |
| 「为什么没通知我」无从查 | 投递账本：每次被拦下（静默时段、区域/标签/分数、冷却、静默、开关关闭、无可用渠道）都记原因与判定过程，账本行内一键直达对应设置修复；单渠道失败按渠道可见，不再假装全发成功 |
| 按钮只有 Telegram 有 | 确认/静默一套动作模型覆盖 Telegram、ntfy、Gotify——如实说清：ntfy/Gotify 点按是手机直连控制台，须同局域网、开 VPN 或有公网 HTTPS 反代；Gotify 按钮只在网页版 ≥3.2.0 显示，安卓 App 不显示 |
| Bark 的 GenAI 更新又堆一条 | Bark 默认原地更新（稳定 id；需 Bark App ≥1.5.2、bark-server ≥2.2.5），别处确认后 Bark 副本同步变已确认 |
| 路由说不出「低威胁只发安静渠道」 | 威胁区间（`min_threat`/`max_threat`，威胁未知不命中带上限的规则）、规则启停、严格 `no_match: none`、Frigate 语义触发器按名/分数路由 |
| 恢复备份像开盲盒 | 先预演再恢复（完整性、离线配置校验、差异与拦截项，不触碰现状态）；另有脱敏导出供分享排查，脱敏包不能恢复 |
| 不知道有新版本 | 控制台更新横幅（每 6 小时查一次 GitHub 发布、永不自动更新、可关）+ 可选 Prometheus `/metrics`（默认关） |
| 每日总结只会复述事件 | 定时总结：定时 GenAI 总结合并投递账本叙事（发了几条、被拦下几条及主因、确认数、渠道失败），回退链 chat → summarize → 统计 → 事件列表且标注来源，发送前可预览 |
| 相机太吵、调参没依据 | 通知可标「有用 / 误报」（Telegram/ntfy/Gotify 按钮或控制台），出带标记覆盖率的噪音报告与确定性规则建议——**永不静默自动调参**，逐条人工批准，带备份与回滚 |
| 「昨晚为什么这么多通知」 | 问通知：结构化账本查询给事实卡与依据条目，可选手动触发 GenAI 回答（只依据这些条目、明确标注来源） |
| 设置散在三套地图、规则分五页 | v0.5.0 控制台 IA：四组导航（监控 / 控制 / 配置 / 系统），总览一屏、「需要处理」置顶，通知策略把路由/通用/GenAI/威胁/静默合并为四页签统一保存，开关与场景只做日常操作面、一次性配对/MQTT 说明收进备份与安全——旧书签经路由别名继续可用，后端与配置格式零变化 |
| 点了不知道发生没 | v0.6.0 好用打磨：toast 队列带撤销、核心控制乐观翻转失败回滚、人话错误+后端挂了有陈旧横幅、Ctrl/Cmd+K 全局搜索键盘全通、死点击接账本筛选、移动触控 ≥44px、紧凑密度真紧凑，夜巡浅色侧栏终于跟整壳一起变浅 |
| 控制台里没日志没诊断、恢复备份藏在「预演」后面、升级横幅不给步骤、冷却一词四名只有秒、移动菜单溢出屏外、Alt+Z 撤错条 | v0.13.0 运维与交互轮：「日志与诊断」卡（脱敏日志尾+一键下载诊断包报 bug 用），运维搜索直达（日志/诊断/迁移/换手机/导出/MQTT 设置都落对卡）；备份行改「预演并恢复」、内容列说人话、下载常显、提醒备份与数据同盘；升级横幅给三步+升级前先备份钮，版本卡显最新版/上次检查/立即检查、查失败与已最新分得清；冷却所有标签都带「冷却」字样，分钟预设（1/5/10/30）免心算秒数；向导第 1 步预告第 3 步要准备什么、第 2 步明说 GenAI 需 Frigate 先配 descriptions；移动「更多操作」菜单钳回屏内，行菜单互斥+Esc/点空白关，toast 队列可见且 Alt+Z 撤最新一条，弹窗锁背景滚动、点 backdrop 关闭、移动端底 sheet 且取消在拇指最近处；零新配置键 |
| 按向导默认走 MQTT 却永远连不上、手机上打开是空总览、断连只说未连接不说影响、总览数字没时间窗 | v0.12.0 首次与异常轮：向导保存的 MQTT 地址拆成主机+端口（非 1883 端口可填、向导可填可选账号密码），存量写坏的 host:port 配置加载/保存时自动归一化纠正；移动端每路由只显一页，新装手机直达向导首屏；断连的「需要处理」说清影响（新事件不触发/改走 WebAPI 轮询/GenAI 暂停）、上次事件与已断时长，顶栏变「连接异常」；总览数字都标时间窗（今日/当前/本次运行）；品牌名与英文副标不再截断；标记误报与切场景可撤销，加渠道入口提到渠道页顶部，账本超长标题两行截断，会话过期弹窗明说编辑已保留，设密码加确认框与显示切换；零新配置键 |
| 保存报成功却没落盘、渠道失败一次永远异常、报错只说失败不说下一步、中英界面切换后残留另一种语言、带着问题搜不到 | v0.11.0 可信与好用轮：保存同步落盘后才报成功（写盘失败明说没生效、修改还留在这页、可重试），两处同时编辑保存冲突走三选一（继续编辑/覆盖/查看最新）不再静默覆盖；渠道按最近一次成败判健康，成功后自动恢复并留一行「上次失败…其后已恢复」；所有错误统一给分类人话+下一步+数据去向（密钥被拒/目标不存在/限流/对方服务错误/连不上），测试失败一键去改对应字段，校验报错不再带内部路径；中英切换整页重渲染零残留，通知语言可单独设中文/英文（默认中文，与控制台界面语言分开）；搜索懂症状（没收到/为什么没发→被拦下的账本，刷屏→冷却，晚上别发→静默时段）；向导第 4 步测试成功有持久完成态，第一条真实通知有等待卡；账本被拦下/失败行一键去修；移动端快捷控制前置首屏、问通知预设问题一键查、不再自动弹键盘；存量配置零迁移 |
| 新用户第一屏不知道这是什么、高级功能找不到、同概念多个名字 | v0.10.0 学习成本轮二：向导首屏一句话产品定义、未配置状态丸改「待完成首次引导」且侧栏副标降噪、新装防刷屏（向导写入冷却 60 秒或完成页选及时/安静，存量配置零迁移）、完成页无密码安全卡+设密码直达、渠道配置与 Frigate 配置档分名、12 渠道选择提示、定时总结/问通知/配置档入口播种+向导后一次性提示、策略页常用项（冷却/每小时上限/静默时段/定时总结）首屏目录、总览四数卡人话副标、备份与安全页内目录+密码卡第二位、术语定版（静默/静默时段、账本、定时总结、被拦下）与文档同步 |
| 首次使用失败没提示、搜索只懂产品用词、控制台又重又慢 | v0.9.0 学习成本轮：向导测试失败可见（带渠道报错+回去修改改同一渠道、不再重复建）、MQTT 按 Frigate 地址预填、搜索懂拼音/错字/短语/口语（387 条电池 30%→100%）、空状态下一步做成按钮、触控目标全 ≥44px、14 组主题×深浅对比度修复、模板预览如实标注只含正文并给长度上限、页面懒初始化+列表分块渲染+控制台 gzip/ETag、导航变真链接、Alt+M 静默、保存冲突可重载/覆盖且不丢修改 |
| 加载跳版、点了没反馈、保存多一步 | v0.8.0 交互打磨：骨架屏按内容定高（CLS 全面 <0.1）、下拉刷新文案与阈值对齐且等数据真到才报已更新、键盘焦点全程不丢（Alt+Z 撤销）、未保存渠道测试不再假成功、保存 diff 人话化且单字段免确认带撤销、移动静默进首屏、搜索排序去噪 |
| 控制台像一堵说明墙 | v0.7.0 彻底优化：7 级字号令牌、说明收进「?」折叠（策略页 4000px→约 1900px）、需要处理直达修复、渠道测试常驻卡头、搜索别名、移动开关标签不再被压、平板图标栏、下拉刷新、12px 字号地板 |
| Frigate 配置档没 HA 没法定时 | 控制台配置档卡（Frigate 官方叫 Profile；当前状态、经 MQTT 切换/停用、无需 Frigate 管理员会话），场景可绑定配置档、场景定时即配置档定时；状态分类与音频（烟雾报警、玻璃破碎…）规则作信号通知，人脸/车牌/对象分类回写账本条目 |

## 安装

需要局域网内可达的 Frigate 0.18.x 和 Docker。GenAI 功能需要 Frigate 配好带 `descriptions` 角色的 [GenAI provider](https://docs.frigate.video/configuration/genai/)。GHCR 与 Docker Hub 双镜像，内容一致（amd64 + arm64）：

```bash
docker run -d --name frigate-notify-plus --network host \
  -v /srv/frigate-notify-plus:/data \
  -e TZ=Asia/Shanghai \
  ghcr.io/izerok/frigate-notify-plus:v0.15.0
# Docker Hub: zerozzcc/frigate-notify-plus:v0.15.0
```

打开 `http://<主机>:8000` 跟首次引导走四步（连 Frigate、选事件来源、配第一个渠道、发测试；完成页可选提醒节奏并提示设控制台密码）。全部状态在挂载的 `/data` 里，升级换镜像 tag 即可。Compose 与离线 tar 包见[安装文档](docs/install.md)。

> [!WARNING]
> 控制台默认无密码、仅限局域网（可选密码可开启）。不要把 8000 端口暴露到公网。

## 控制台地图（v0.15.0）

- **监控** — 总览（四数条、需要处理、最近通知、快捷控制）· 投递账本 · 反馈与噪音
- **控制** — 开关与场景（场景、开关列表、定时静默、移动传感器）
- **配置** — 通知渠道 · 通知策略（发送规则 / GenAI / 威胁优先级 / 静默与过滤，四页签统一保存）· Frigate 连接（含配置档卡）· 消息模板
- **系统** — 备份与安全（备份、密码、版本与更新检查、日志与诊断、HomeKit 配对、MQTT 主题说明与 MQTT 演示）· 应用与外观

旧设置目录页取消，状态摘要迁到导航副标，设置搜索改为全局；全部旧 hash 路由（`#/config/general`、`#/config/controls/homekit` 等）别名重定向到新家。移动底栏：总览 / 账本 / 反馈 / 开关与场景 / 配置。

## 截图

![通知策略四页签统一保存（Carbon 浅色）](docs/screenshots/zh/policy.png)

![开关与场景操作面（Carbon 浅色）](docs/screenshots/zh/controls.png)

![移动端总览（Carbon 浅色）](docs/screenshots/zh/mobile.png)

七套主题 × 手动深色/浅色（上图 Carbon 浅色）。更多截图在 [docs/screenshots/zh/](docs/screenshots/zh/)。

## 文档

完整文档站：**https://izerok.github.io/frigate-notify-plus/**（[中文文档](https://izerok.github.io/frigate-notify-plus/docs/zh/)）

- [配置参考](docs/config/file.md) · [开关与 HomeKit](docs/config/controls.md) · [消息模板](docs/config/templates.md)
- [REST API](docs/api.md)（交互式文档在 `:8000/docs`）
- [更新日志](docs/changelog.md) · [Release 说明](https://github.com/izerok/frigate-notify-plus/releases)

报 bug 请开 [issue](https://github.com/izerok/frigate-notify-plus/issues)，附「备份与安全 → 日志与诊断」下载的诊断包（版本、健康状态、脱敏配置与最近日志，密钥已打码）。从源码构建需要 Go 1.25+ 与 `goolm` 标签（`go build -tags goolm .`）。

## 来源

本项目源自 Matt Schmitz 的 [0x2142/frigate-notify](https://github.com/0x2142/frigate-notify)（MIT），现为独立维护的版本线：GenAI 通知、Web 控制台、HomeKit/MQTT 开关与本文所述功能均在此线开发。GenAI 与 Telegram 片段的早期工作参考了 nikosch86 与 t1m0thyj 的公开分支思路并重新实现。

## 许可证

MIT —— 见 [LICENSE](LICENSE)。Copyright (c) 2023-2026 Matt Schmitz。
