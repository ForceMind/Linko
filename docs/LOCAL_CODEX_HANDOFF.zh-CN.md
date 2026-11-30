# 屏跃：本机 Codex 接手开发

## 当前官网下载（2026-11-30）

官网 0.1.15 公开提供 `2026.11.30-1712` 的 Windows x64 `.exe` 安装程序和 macOS Apple 芯片 `.dmg`。应用提交 `47e6b41`，两个安装文件复用 [Actions 46388409753](https://github.com/ForceMind/Linko/actions/runs/46388409753) 原件，匿名完整下载、长度和 SHA-256 已核对。官网源码 PR402 为 `b3b22cc`，Actions 实际网站构建为 `d5cf77df`，Cloudflare 生产部署为 `4fcb386d`。双机使用同版「开启并诊断」。跨屏受阻时，在任意一端复制两端摘要。完整证据见 `VALIDATION.md`。[官网下载](https://linko-63e.pages.dev/#preview) · [公开开发预览](https://github.com/ForceMind/Linko/releases/tag/v2026.11.30-1712)

## 安装格式验收候选（2026-11-30）

PR180 `e8f0c6b` 的 `2026.11.30-1702` 已生成 Windows x64 安装程序和 macOS Apple 芯片 DMG。验证范围为 Windows 当前用户安装、从 `2026.11.30-1225` 覆盖升级、卸载并保留用户数据。macOS 验证只读挂载、目标文件及复制后同一 ad-hoc 签名。安装格式输入是同提交的已校验 ZIP。下一次公开发布需分别核对签名信任状态与下载授权，双机功能验收仍由用户执行。实现入口为 `tools/package_installers.py` 和 `tools/linko-windows.iss`。[Actions](https://github.com/ForceMind/Linko/actions/runs/46386865452)

## 当前公开双机验收包（2026-11-29）

Cloudflare Pages 官网 0.1.14 的公开下载为 Windows x64 与 macOS Apple 芯片同版 `2026.11.30-1225`。PR180 应用提交为 `b41a81b`，包含分段布局越界修复及通过严格审计的依赖锁。原始 ZIP 来自 [Actions 46353162134](https://github.com/ForceMind/Linko/actions/runs/46353162134)，已核对 GitHub 上传摘要、匿名完整下载和上线后的免登录链接。官网源码 PR402 为 `633d9c2`，实际 Actions 构建为 `ccab67e0`，Cloudflare 正式部署为 `8b0fac71`。继续保留应用提交与网站构建提交区分。双机使用同版「开启并诊断」，现场受阻时从任意一端复制两端摘要。详细证据见 `VALIDATION.md`。[官网](https://linko-63e.pages.dev/#preview) · [公开开发预览](https://github.com/ForceMind/Linko/releases/tag/v2026.11.30-1225)

## 分段布局越界修复（2026-11-29）

PR180 在三端 Actions 复现了分段选路问题。自动分段路由现会把越界样本归到本机唯一最近屏幕的暴露边缘，并保留分段映射、配对证书、共享边拦截及屏内重新触发条件。最终提交 `b41a81b` 的候选版本为 `2026.11.30-1225`。三端构建、锁定测试、严格审计和升级回滚均通过。原生鼠标的真机双向跨屏与实际分段布局随 [#3/C06](https://github.com/ForceMind/Linko/issues/3) 验收。[验证记录](https://github.com/ForceMind/Linko/actions/runs/46353162134)

## 当前优先故障与公开候选（2026-11-29）

PR #180（`6c736db2bb0df073a2294c87bb640d7cbe9bcab0`）现已集成：桌面改版 PR #317–#320（`07c9b4a`）+ Oink 参考 UI 交互（`513e9f7`–`6c736db`：侧栏内联能力胶囊与设置子目录、画布撤销/重做与方向键排屏、屏幕/设备右键上下文菜单，全部保留显式同意、权限、布局锁与紧急恢复门控）、PR #312 两端独立诊断流互看与一键「复制两端摘要」及 `KVM-HELD/1` 按住状态、外侧未裁剪越界触边修复与回程边缘 8 单位阻力。[Actions 46261201073](https://github.com/ForceMind/Linko/actions/runs/46261201073) 三端包、Linux Xvfb 界面冒烟、升级回滚、GUI 内存诊断与配对上游检查 11/11 全部通过。

官网 [linko-63e.pages.dev](https://linko-63e.pages.dev/#preview) 已上线 **0.1.13**（Cloudflare 生产部署 `dd648088`，源码 PR402 `3d5269c`，Actions 产物 `15311047043`），公开下载已切换为同版 Windows x64 / macOS Apple 芯片验收候选 **`2026.11.29-2014`**（[Release v2026.11.29-2014](https://github.com/ForceMind/Linko/releases/tag/v2026.11.29-2014)，复用 Actions `46261201073` 原 ZIP，无二次打包）。线上 11 项文件哈希、安全头及 GitHub / `gh-proxy.org` 匿名下载均已核对；应用源码 `main` 未合并。

C06 尚未通过，此前 `2026.11.20-1322` 现场卡点与 #10 历史根因仍未知。双机统一验收请两端使用同版 `2026.11.29-2014` 且均选「开启并诊断」；如遇跨屏受阻，在**任意一端**右键本机屏幕/设备 →「诊断与资料」或进入「设置 → 诊断与资料 → 高级诊断」一键点击**「复制两端摘要」**即可带出双方 `KVM-DIAG/5`、本机说明行与 `KVM-HELD/1`。详见 `VALIDATION.md`。

## 早期公开候选记录（2026-11-27 晚）

PR #312（`diag-held-and-peer-sync`，`e41e381`）已合入 PR #180（合并提交 `6f003fb58f9426b1515fe58bb74290f21ea95c26`），带来独立低优先级 QUIC 诊断流互看（ADR-0019）、任意一端一键「复制两端摘要」、本机说明行与 `KVM-HELD/1` 按住状态诊断，同时保留 `b94b4d4` 的外侧越界触边修复、原生鼠标回调回归及托管 Windows/macOS 双角色首包回归。[Actions 46033236090](https://github.com/ForceMind/Linko/actions/runs/46033236090) 三端包、升级回滚、GUI 内存诊断与配对上游检查 11/11 全部通过。

官网 [linko-63e.pages.dev](https://linko-63e.pages.dev/#preview) 已上线 **0.1.12**（Cloudflare 生产部署 `2831d6cc`，源码 PR402 `3e9a20d`，Actions 产物 `15218037713`），公开下载已切换为同版 Windows x64 / macOS Apple 芯片验收候选 **`2026.11.28-0023`**（[Release v2026.11.28-0023](https://github.com/ForceMind/Linko/releases/tag/v2026.11.28-0023)，复用 Actions `46033236090` 原 ZIP，无二次打包）。线上 11 项文件哈希、安全头及 GitHub / `gh-proxy.org` 匿名下载均已核对；应用源码 `main` 未合并。

C06 尚未通过，此前 `2026.11.20-1322` 现场卡点与 #10 历史根因仍未知。双机统一验收请两端使用同版 `2026.11.28-0023` 且均选「开启并诊断」；如遇跨屏受阻，只需在**任意一端**打开「设置 → 诊断与资料 → 高级诊断」点击**「复制两端摘要」**即可带出双方 `KVM-DIAG/5`、本机说明行与 `KVM-HELD/1`（同时可顺带确认 macOS Caps Lock 开启态与独立分段布局 `routed_source.rs`）。详见 `VALIDATION.md`。

## 早期公开候选记录（2026-11-27）

PR180 `b94b4d4`（含 `510ef8f`）修复了 `session.rs` `primary_edge_entry` 丢弃主屏外侧未裁剪越界坐标（如 Windows `WH_MOUSE_LL` 外推屏幕边界时返回的越界点）的问题，补齐 Windows `mouse_hook` 与 macOS `callback` 鼠标回调单元测试，并在托管 Windows 与 macOS（只读权限预检通过，`native=true`）双连接角色跑通精确触边 + 越界触边两轮首包与恢复回归。[Actions 45954302383](https://github.com/ForceMind/Linko/actions/runs/45954302383) 三端包、升级回滚、GUI 内存诊断与配对上游检查 11/11 通过。

官网 [linko-63e.pages.dev](https://linko-63e.pages.dev/#preview) 已上线 **0.1.11**（Cloudflare 生产部署 `a58d85ed`，源码 PR402 `a6b3772`，Actions 产物 `15187881506`），公开下载已切换为同版 Windows x64 / macOS Apple 芯片验收候选 **`2026.11.27-1449`**（[Release v2026.11.27-1449](https://github.com/ForceMind/Linko/releases/tag/v2026.11.27-1449)，复用 Actions `45954302383` 原 ZIP，无二次打包）。线上 11 项文件哈希、安全头与匿名下载均已核对；应用源码 `main` 未合并。

C06 尚未通过，此前 `2026.11.20-1322` 现场卡点与 #10 历史根因仍未知。双机统一验收请使用两端同版 `2026.11.27-1449` 并开启「开启并诊断」；若遇到跨屏受阻，保留连接状态与两端 `KVM-DIAG/5`（重点核对发送端 `edge_hit/blk_gate/acq_tx/grant/commit/deq/tx` 与接收端 `acq_rx/rx/apply/sdk_fail/first_rx_to`），并顺带核对 macOS Caps Lock 开启态与独立分段布局（`routed_source.rs`）。详见 `VALIDATION.md`。

## 历史排查记录（2026-11-26）

用户安装官网 `2026.11.20-1322` 后确认两个方向均无法跨屏。按固定提交的 Oink 机制修复了一处刚取权就意外回程的问题，[PR180](https://github.com/ForceMind/Linko/pull/180) 最新修复为 `983c169`，候选 `2026.11.27-0118` 的三端包、回归测试和升级回滚均有 [Actions 证据](https://github.com/ForceMind/Linko/actions/runs/45866678224)，详情见 `VALIDATION.md`。公开官网当前仍下载 `2026.11.20-1322`。

C06 尚未通过，原失败会话是否已取权仍未知。若统一双机验收仍遇到跨屏故障，用当次连接状态和两端 KVM-DIAG/5 按顺序定位原生开启、触边、取权、回程和接收注入。诊断摘要按钮只在已有摘要时显示。继续复用原单一捕获和恢复生命周期，编译测试只在 Actions。

PR180 `5a79351` 增加交换连接角色的首个移动测试。两种角色都通过取权并发送首个移动，Windows 托管桌面读回预期光标位置且无 `first_rx_to`，macOS 与 Ubuntu 验证到会话接收处理。发送端使用协议测试端，真实触边和 macOS 注入随 C06 验收。遇到故障先对照发送端 `acq_tx/grant/commit/tx` 和接收端 `acq_rx/rx/apply/sdk_fail/first_rx_to`，从第一个断点继续。详见 `VALIDATION.md`。[Actions](https://github.com/ForceMind/Linko/actions/runs/45874950570)

PR180 `28d2ffa` 补上 Windows 托管桌面标准会话的发送端测试。两种连接角色均从模拟边缘位置经过真捕获提交和 QUIC 发送，首包及本地恢复通过。候选 `2026.11.27-0310` 三端升级回滚通过。后续 C06 使用同一候选核对真实触边以及两端首个阶段计数，分段布局和 macOS 原生路径仍待现场验证。[Actions](https://github.com/ForceMind/Linko/actions/runs/45881596535)

## 当前官网发布接手（2026-11-25）

官网 [linko-63e.pages.dev](https://linko-63e.pages.dev/#preview) 已上线 0.1.10，公开下载为 Windows x64/macOS Apple 芯片同版 `2026.11.20-1322`。[开发预览](https://github.com/ForceMind/Linko/releases/tag/v2026.11.20-1322) 已发布，用户可免登录下载四项核心功能验收包。原 ZIP 来自 PR180 `3790a804` 的 Actions，两端包内版本、构建来源、原随包摘要及 GitHub 服务端摘要已核对。完整证据见 VALIDATION.md 的「官网 0.1.10 与公开验收包」。

官网源码在 PR402 `2ae5213`，准确提交的官网检查、三端 Rust CI 与依赖审计、配对上游检查通过。部署使用 Actions 产物，实际网站构建提交为 `d7d1f9d`，Cloudflare 正式部署 `b99ab8c2`。正式域名与独立部署域名的本次修改文件和构建清单均通过 HTTP 摘要核对，两端匿名下载端点可用。浏览器未验证，双机验收待用户统一完成。

项目记忆保留本次单目标 Cloudflare Pages 授权，现有项目为 linko，正式分支标识为 main。应用源码主分支未合并。所有编译和测试继续在 Actions，本机不安装软件。Mac 来源的 Wrangler node_modules 无法在本机直接运行，本次使用已有会话和官方 API。后续更新下载时应同步 release.json、无 JS 下载链接、版本校验规则和原 ZIP 摘要。官网 sourceCommit 与 App sourceCommit 分别记录，禁止混用。远程窗口支线从 PR401 继续；它的实验结果不代表已进入本公开验收包。

这是既有 Rust 工程的延续，不是重建项目。仓库 ForceMind/PeerGlide，main，MIT。
先重新读取 GitHub 当前 main/PR/Issues/CI，不把本文件中的历史 SHA 当作最新状态。
PR #27 的云端基础候选 6ebeda55b22a3edba159c8f88f34f09784134fa8 已通过三平台
run 41587053713，合并为 d8b6c54239da741e64a706fa087fa0f9a0fa7509，源码树相同。
后续执行器/评估器/预检交付的最终证据见对应 PR 和 VALIDATION.md。

## 1. 先运行安全预检

在仓库根目录，使用已有 stable Rust（GUI 最低 1.95）和 Python 3：

```sh
git status --short
python tools/local_preflight.py
```

只收集环境版本而不构建时用 `--inventory-only`。报告和日志位于新的
`target/local-validation/preflight-…/`，脚本不安装工具、不修改系统权限、
不捕获原生输入、不上传报告或清理既有文件。它运行格式化、严格 Clippy、
测试、字体 notice 回归/许可筛查、Debug 构建和无原生注入的真实进程通信/重连测试。
如已安装 cargo-audit，可加 `--audit` 要求严格依赖审计；缺少该工具则失败，不自动安装。失败即停止后续检查。
`preflight_passed` 仅指代码/进程预检，报告中的原生桌面、蓝牙/USB/DPI/权限
验收仍是 `not_run`。工具缺失时先说明所需安装，不擅自改动机器环境。

## 2. 已有代码，优先复用

| 边界 | 代码 / 已验证范围 | 不代表什么 |
| --- | --- | --- |
| KVM | platform 捕获/注入源码、desktop session、core 租约/恢复、protocol v5；三平台 CI | 未证明真实 Win/Mac 跨屏可用 |
| 连接 | QUIC/TLS 双证书固定身份、能力协商、默认关闭的可信重连、结构化 worker 状态 | 有默认关闭的未认证 IPv4 发现提示；无短码配对/多节点产品闭环 |
| 手势 | gestures 8 种轨迹、拒识/分差、有界收集、合成回归 | 未完成真人数据和原生右键兼容 |
| G03 | core::gesture_broker 的按键归属/取消/目标/时间/边缘模型，1024 次模式转换回归 | 不是可直接放进原生钩子的低延迟实现 |
| 动作 | actions schema/风险/能力/上下文预检、local execution 协调器 | 没有 OS Backend，没有远程动作 RPC |
| GUI | 离线画布、主动标注导出、应用规则编辑与无执行预览 | 不是全局手势/应用覆盖层 |
| 配置 | 64 KiB、版本封装、旧配置备份迁移、原子替换、过期快照拒绝、OS 锁、显式恢复 | 不是私钥库/身份多文件事务或对抗恶意本机进程 |

`CLOUD_FOUNDATION.md`、`ACTIONS.md`、`GESTURES.md`、`GESTURE_LAB.md` 和
ADR-0002 至 0005 描述具体契约。不要为模拟竞品替换 eframe/QUIC 或另建全局钩子。

## 3. 第一项本机工作：C06 真实双机输入

先完成既有 KVM，随后才启用 G1 全局拦截。两端同时更新 v5；监听/连接角色不
代表永久主从。每台生成独立身份，只交换公钥证书并在独立渠道核对指纹，
不得共享 node.key.der。先跑无原生输入的 probe，再按明确授权启用 native/control。

记录真实 OS/build、硬件、显示器分辨率/缩放、蓝牙或 USB、权限、提交及结果。
macOS 对实际运行 app/terminal 授予所需 Accessibility/Input Monitoring；由用户
明确授权操作，不要求关闭系统整体安全防护。Windows 不绕过 UAC/安全桌面，
macOS 不绕过 Secure Input。缺少第二台电脑或权限时，逐项记未运行，不能用
SendInput、egui 或网络模拟替代物理键鼠验收。

覆盖四边进出、键盘跟随、修饰键/扩展键/IME、滚轮、不同 DPI、普通/全屏窗口、
权限拒绝及撤销、紧急恢复、接收端物理接管、断网/进程退出/睡眠唤醒。
沿 PRODUCT_EVOLUTION 第7节目标记录 500 次切换、8小时基础会话，以及关键故障
各100轮。不要采集真实键内容或把用户桌面截图自动推到公开仓库。
闭环前 #3 保持开放。#10 需独立定位历史失败，近期 CI 成功不能证明其根因。

## 4. G03 接线：单一捕获/仲裁路径

1. 保留 platform 原有生命周期、注入标记、逃生键、watchdog、线程回收与 reservation。
2. 原生回调只做来源/优先级/按键账本和有界队列决定。G03 reference model 有分配和
   识别，不能把 `handle` 整体直接塞进钩子；以测试契约实现同步短路径和后台识别。
3. emergency/撤权/物理接管优先；RemoteInjected/ActionInjected/RecoveryInjected
   不识别、不重新转发。短右键恢复完整一次点击对，目标已变则取消；长失败轨迹不
   回放为拖动。已放行 down 的 up 继续放行；抑制 down 的最终 up 保留归属。
4. 准备真实本机上下文：设备、窗口/目标不透明 token、焦点、配置、触发代次，使用
   单调时钟并限制寿命。生产 token 必须每个工作进程重新生成，不能复制测试常量。
   PID/时间戳不是认证。重启/切换/失焦/撤权使旧目标失效，不跟随新焦点。
5. Pending/Tracking 阻止边缘切换；结束/取消后先进入屏幕内部才重新武装。验证
   普通右键、CAD/游戏拖动排除、组合键、队列满、事件丢失、退出和丢权限。
6. 消费票据和 actions 预检使用同一个本机单调时钟基准，保留原始截止时间；不能
   在排队或执行时重置有效期。OS 句柄留在本机，只通过 token 查询。

## 5. G01/G04 原生动作和单机体验

实现 actions::execution::Backend 的 Windows/macOS 适配，真实能力默认空，
确认支持才声明；在提交前再次核验 OS 焦点/目标/权限。区分 Ctrl/Command、
CloseTab/CloseWindow/QuitApplication、MaximizeWindow/ToggleFullscreen。
先完成低风险动作；破坏性动作需要明确确认。动作注入要独立记账，失败释放自己
拥有的合成键，不能释放用户物理按键或重新识别为手势。

协调器只返回 Submitted / 明确失败 / UnknownOutcome 等，不把 OS 提交描述成应用
执行完成。相同 ID/请求返回既有结果，不自动重放；冲突 ID 拒绝。保留上限128和
5秒期限。跨进程重启或远端会话不能依靠这个本地缓存承诺“恰好一次”。

接通不依赖身份/配对/网络的本地 worker，提供独立、默认关闭的 G1 同意。
规则文件/输入授权/预览开关都不能代替此同意。原生 app ID 来源做平台规范化，
精确匹配，排除优先；不要猜测窗口标题。GUI 仍需原生应用选择、权限诊断、
不抢焦点覆盖层、托盘/菜单栏及启动同意。不要把目前 preview 当作已执行动作。

## 6. 采集、评估与数据隐私

打开 GUI Gesture lab；保存只在用户主动点击时写入 canvas-local JSON，不自动上传。
预期标签必须由标注者独立给出，不能改成识别器预测以美化结果。评估命令：

```sh
cargo run -p peerglide-gestures --example evaluate --locked -- SAMPLE_FOLDER
```

工具输出混淆矩阵、正确/错误/拒识、负样本误匹配和比率，坏文件使评估失败；
不打印样本内容/路径。窗口内 egui 帧事件不是原生 125/500/1000Hz 证据，文件数量
本身也不能证明5名独立测试者。沿路线图建立经同意的800正样本/2000负样本，
>=95% / <=0.5% 目标不降低，破坏性动作的0误执行需另做真实执行验收。

## 7. 尚未实现的后续软件：不是“已完成、只缺真机测试”

| 后续范围 | 真实状态 / 依赖 |
| --- | --- |
| mDNS、短码配对、多设备闭环 | 已有默认关闭的 IPv4 mDNS 地址提示和显式广播；跨主机/网卡/权限未验收，短码与多节点闭环仍未实现，详见 DISCOVERY.md |
| 剪贴板文本/图片和文件传输 | M4 产品未实现；已有 peerglide-transfer 离线存储基础（分块/完整性/重扫续传/非覆盖提交），但无网络、独立授权或 GUI 接线；剪贴板、流隔离、配额和历史仍需研发 |
| 远端语义动作 | G2 尚未实现；本地 Coordinator 不是远端协议，需独立权限、目标 token、顺序屏障和会话去重 |
| 多显示器、Linux输入、签名安装 | 仍是后续任务；Linux目前为 GUI/通信诊断，签名/公证需凭据与发布授权 |
| OS 私钥库/ACL、身份文件事务 | 未完成；不要把 GUI 配置存储当成密钥存储或原子身份迁移 |

上表包含可以在云端继续编码的软件，不应伪称都被硬件阻塞；它们按原路线依赖
暂缓。本次交接提供当前 M1–M3/G1 可独立验证的基础与本机接线入口，不宣称整个
产品或全部未来非硬件功能已完成。完成 C06 后，继续维护原有 Issues #4–#7、#11、#12。

## 8. 可直接交给本机 Codex 的指令

> 继续 ForceMind/PeerGlide，先读取 AGENTS.md、本交接文档、最新 main/PR/CI 和
> docs/VALIDATION.md。保留现有实现及 MIT。先运行 tools/local_preflight.py，修复
> 实际失败，再完成 Windows/macOS C06 双机验收；记录未运行项，不伪造通过。
> 在同一个原生捕获生命周期内实现 G03 同步归属/有界队列，提供真实焦点上下文，
> 接通 G01 Backend 和默认关闭的单机 G1 worker/GUI；复用现有 rules、execution、
> store、gesture_broker 和 corpus evaluator。不要复制测试常量为生产 token，
> 不把后台模型/识别/分配放进钩子，不新增竞争钩子。权限或工具安装需说明并获
> 授权，不关闭系统安全。按现有依赖继续第7节未开发的软件任务，分 PR，运行
> fmt/Clippy/测试/构建与对应平台CI，保护真实键内容/剪贴板/私钥。不要把提交、
> 模拟测试、截图或无错误构建当成实机验收，不部署服务或更改仓库可见性。

## 9. 字体依赖与审计约束

GUI 已迁移到 eframe/egui 0.37，最低 Rust 1.95；核心协议仍为 v5。
CI 的 cargo-audit 0.22.2 拒绝漏洞和 advisory warning；不要加通用忽略项。
字体授权文件纳入包内 notices，Python 回归必须随构建运行。
参见 ADR-0006；RustSec 的“停止维护”提示不是已发现可利用漏洞的证明。

离线文件存储契约及剩余安全边界见 TRANSFER_STORAGE.md；不要把 PeerBinding 或测试 fixture 当成认证/授权，不把该 crate 描述成跨机发送或原生拖拽。

## 10. 2026-11-04 数据协作增量（PR #32）

新增可独立验证的 peerglide-transfer::{data_policy,clipboard,manager,codec}。
文本引擎有 UTF-8/大小/敏感分类/回环/版本冲突/重放限制；文件管理已接原有
Receiver，支持独立接收授权、显式接单/续传、并发/累计接收预算、取消保留和提交
前再次验权；数据编解码器在分配前检查长度。集成测试真实走解码到磁盘提交。

这些代码尚未接生产网络或系统剪贴板，不能称作跨设备复制/发送已可用。
Manager 预算仅覆盖该对象生命周期；重连/重启前需盘点已有残留数据，不能靠
新建对象重置配额。见 CLIPBOARD_ENGINE.md、TRANSFER_MANAGER.md、DATA_FRAMING.md。

下一批可继续编码的工作仍包括：独立认证数据流与响应/调度、持久化磁盘配额和
历史、授权界面、短码配对、多设备闭环。这些不是“被真机阻塞”的工作。
本机专属工作仍以 C06、唯一原生捕获路径、焦点/app-ID、系统动作和权限为先。
当前会话只有用户 Mac 终端和 GitHub 连接，没有独立云开发执行器；本增量通过
GitHub 分支与 CI 验证，不在用户 Mac 安装工具或启用输入/剪贴板。
最终候选 CI 与审查限制记录在 PR/VALIDATION，未跑项仍保持未验收。
