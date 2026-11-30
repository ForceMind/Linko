# Validation record

## 官网 0.1.15 与免登录安装版 2026.11.30-1712（2026-11-30）

- 用户授权公开发布 Windows x64 安装程序和 macOS Apple 芯片 DMG，并更新既有 Cloudflare Pages。公开 [Release v2026.11.30-1712](https://github.com/ForceMind/Linko/releases/tag/v2026.11.30-1712) 为开发预览，标签指向 PR180 `47e6b410f56b5628358fc505535e8044bcf25b0d`。复用 [应用 Actions 46388409753](https://github.com/ForceMind/Linko/actions/runs/46388409753) 的原始安装文件和独立 SHA-256，其中 macOS Caps Lock 回归、Windows 安装覆盖与卸载保留配置、DMG 只读挂载及复制后 ad-hoc 签名完整性均已通过。
- Windows 安装程序为 35,613,026 字节，SHA-256 `4b3c2657034af8fa9e007a99f94a3e7348a9d1323bbf992d3d597441a0196b14`。macOS DMG 为 50,053,194 字节，SHA-256 `41d8679afc600b6f5f6734fb76eed7b66f4513fc6229ba5d68f06c4cb5ae54f7`。原件、GitHub 上传摘要、官网清单、公开校验文件和匿名分段下载的整文件摘要一致。官网上线后从两条静态入口回读，匿名 HEAD 均为 200，长度准确。
- [官网 PR402](https://github.com/ForceMind/Linko/pull/402) 提交 `b3b22ccba32f6807f5a14841533f14e609892783`。客户端校验限定同一版本、平台和安装格式，官网静态检查覆盖错版本、平台对调、ZIP 和 Actions 链接，站点源码 Rust CI 与配对上游检查也通过。部署复用 [官网 Actions 46398923782](https://github.com/ForceMind/Linko/actions/runs/46398923782) 产物 `15368567331`，产物 ZIP SHA-256 `fe28de1884b52b04205090ddb4b07bac9308568be6acff9f74b2954258b7868b`，网站构建提交 `d5cf77df3c4eeef77a4e7078df321eb70226404b`。
- Cloudflare `linko/main` 当前生产部署 `4fcb386d-9720-4a23-9eab-ad540dda565b` 状态 success。正式 Pages 域的 11 项在线资源 SHA-256 和安全头通过，两个正式域名与独立部署均指向相同的 `.exe` 和 `.dmg`。Windows 发布者签名、macOS Developer ID 公证及实际双机 C06 留待各自验收。[正式 Pages 域](https://linko-63e.pages.dev/#preview) · [自定义域](https://linko.xincreates.com/#preview) · [独立部署](https://4fcb386d.linko-63e.pages.dev/)

## Windows 安装程序与 macOS DMG（2026-11-30）

- PR180 提交 `e8f0c6bcbbb09652c98162197c84c004c5eba531` 的 Actions 候选为 `2026.11.30-1702`。两种安装容器都以同一提交已验证的便携 ZIP 为输入。三端 Rust CI、便携包升级回滚、严格依赖审计、配对上游与 GUI 资源检查通过。[Rust CI](https://github.com/ForceMind/Linko/actions/runs/46386865452)
- Windows x64 使用托管机自带 Inno Setup 6.7.1，安装到当前用户的 `%LOCALAPPDATA%\Programs\Linko`。从已验证的 `2026.11.30-1225` 构建同 AppId 的测试基线，演练安装、覆盖升级到 `2026.11.30-1702`、卸载，核对载荷哈希、卸载登记和 worker 启动。卸载后用户配置、证书和身份测标以及安装目录内用户自建文件保留。Windows 发布者代码签名待做。[验证日志](https://github.com/ForceMind/Linko/actions/runs/46386865452/job/141750375742) · [安装程序产物](https://github.com/ForceMind/Linko/actions/runs/46386865452/artifacts/15363720120)
- macOS Apple 芯片用 `hdiutil` 生成只读 DMG，含原 `Linko.app`、Applications 链接、构建来源与许可文件。CI 已校验映像、挂载、核对文件及原 ad-hoc 签名，并复制到临时 Applications 目录验证完整性和 worker 启动。Developer ID 签名、公证与真实双机仍待验收。[验证日志](https://github.com/ForceMind/Linko/actions/runs/46386865452/job/141750375892) · [DMG 产物](https://github.com/ForceMind/Linko/actions/runs/46386865452/artifacts/15361997843)

Actions 下载外层 ZIP 内含相应安装文件和独立 SHA-256。当前交付为 Actions 验收，公开下载与官网部署按各自授权推进。

## 官网 0.1.14 与公开双机验收包 2026.11.30-1225（2026-11-29）

- 用户授权发布 Windows/macOS 开发预览并更新现有 Cloudflare Pages 正式站点。公开 [Release v2026.11.30-1225](https://github.com/ForceMind/Linko/releases/tag/v2026.11.30-1225) 的标签指向 `b41a81b61df9d804202591b93787eae1a8da068e`。两端复用 [应用 Actions 46353162134](https://github.com/ForceMind/Linko/actions/runs/46353162134) 原 ZIP 和校验文件，包内 checkout 为 `e5164577a92927c8686c7e98a0e3d4e2ce10b8c9`，源码树 `dca9382ed8f1298357bba2c00b6b2b2c0df90eae` 与候选一致。
- Windows ZIP 为 47,807,533 字节，SHA-256 `745c91c23ffb6c2b805fceee7ad0c97d56771543c55f63aaa5c1649a34239dcb`。macOS ZIP 为 47,270,623 字节，SHA-256 `d0d2773f0b83bbaf1e873aa01ca3fa0c072c6844e6c3d45f2836e81d5caefa82`。GitHub 上传摘要、随包校验和匿名完整下载的摘要一致。匿名完整下载在超时后用 HTTP 206 续传完成，生产上线后两条 ZIP 链接以及两份校验文件均匿名返回 200，长度和摘要匹配。
- 官网 [PR402](https://github.com/ForceMind/Linko/pull/402) 提交 `633d9c2dc34d587d09e0df20d14715d02bbf9e90`。网站静态检查、Rust CI 和配对上游检查都通过。部署使用 [官网 Actions 46373077273](https://github.com/ForceMind/Linko/actions/runs/46373077273) 的原始产物 `15355446713`，外层 SHA-256 `c498b1601699f5362dd1d2c8450bade76625c4409f4bc012f5b147c01c3249bf`，包内网站构建提交为 `ccab67e0b16152ac3f3e0b721d3ab507ad2d6955`。
- Wrangler 本机连接失败后通过已有 Cloudflare 会话和官方 Pages API 上传相同静态产物。Cloudflare `linko/main` 生产部署 `8b0fac71-b26e-4c3b-8100-78c83d974e19` 状态 success，上一部署为 `dd648088-a050-4b1b-8271-140634ab3d0d`。[Pages 正式域](https://linko-63e.pages.dev/) 的 11 项在线文件 SHA-256、MIME、CSP、`nosniff` 与中文 404 通过。正式域、自定义域及独立部署都回读到 0.1.14、同版下载清单与两个静态下载入口。自定义域的显式 404 含 Cloudflare Insights 脚本，字节与 Pages 原件有差异，缺页仍返回中文 404。双机输入随 C06 验收。[自定义域](https://linko.xincreates.com/) · [独立部署](https://8b0fac71.linko-63e.pages.dev/)

## 分段布局的外侧越界坐标（2026-11-29）

- 已在 PR180 的 `ce17f1f` 复现。正常屏内边缘样本可选中第二分段，移到显示器外侧后，`Routes::select_at` 在分段匹配前返回空。相同回归在 Windows、macOS、Ubuntu 都报告 `exposed routed edge lost its first overshoot sample`。[复现 CI](https://github.com/ForceMind/Linko/actions/runs/46351915431)
- `73cf61c` 让自动分段选路从全布局选择唯一最近的屏幕，并且只接受沿单个已暴露边缘越界的点。保留切向位置、分段映射和配对证书绑定。共享边、位于其他屏内、没有对应分段、等距及双轴角落越界仍拒绝。屏内选路、显式 CLI 探测和回程后须进入屏内才可重新触发的条件沿用。同步补了 Windows 首包测试的两轮会话分隔，等待前一轮释放后的可靠流确认。
- 最终提交 `b41a81b` 将锁文件的 `curve25519-dalek` 更新到官方修复版 5.1.0。严格依赖审计、锁定工作区测试和配对上游检查在 Actions 通过。[最终 CI](https://github.com/ForceMind/Linko/actions/runs/46353162134) · [RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620.html)
- macOS 首轮的 GUI 压力检查曾在文件续传用例等接收端监听时失败。同一提交复跑该作业后通过。候选 `2026.11.30-1225` 的三端包均从 `2026.11.29-2014` 成功升级启动，拒绝篡改回滚并恢复旧包。物理分段触边与真实双向输入随 C06 验收。[Windows](https://github.com/ForceMind/Linko/actions/runs/46353162134/artifacts/15347796320) · [macOS](https://github.com/ForceMind/Linko/actions/runs/46353162134/artifacts/15348667302) · [Linux](https://github.com/ForceMind/Linko/actions/runs/46353162134/artifacts/15348260935)

## 官网 0.1.13 与含 Oink 参考 UI 交互的公开验收包 2026.11.29-2014（2026-11-29）

- 将桌面视觉改版 [PR #317](https://github.com/ForceMind/Linko/pull/317)–[PR #320](https://github.com/ForceMind/Linko/pull/320)（`desktop-gesture-settings`，`408549a`）零冲突合入 [PR #180](https://github.com/ForceMind/Linko/pull/180)（`07c9b4a`），并按本地参考 [Oink `3ca82127`](https://github.com/oinkvm/oink/tree/3ca82127e61f9d7106a70574a82cc63566d7a572) 在现有 `eframe` 内补齐 Oink 风格交互（`513e9f7`、`aa5ebb1`、`dca92bf`、`b899130`、`6c736db`）：展开侧栏设备内联能力胶囊（键鼠/权限/接收，均走既有显式同意与权限门控）、设置页侧栏子目录、画布工具栏布局撤销/重做与 `Ctrl/Cmd+Z` / `Ctrl+Y` / 方向键排屏（保留全部锁定门控），以及画布屏幕与侧栏设备行共享的右键上下文菜单。
- 新增并通过 GUI 单元测试：`workspace_ui::tests::keyboard_arrows_and_undo_redo_follow_layout_locks`、`workspace_ui::tests::context_menu_opens_on_right_click_and_closes_on_escape_without_grants`、`shell_ui::tests::expanded_sidebar_capabilities_and_settings_subnav_stay_safe`。
- 精确提交 `6c736db2bb0df073a2294c87bb640d7cbe9bcab0` 全部 **11/11 项 Checks** 通过：[Rust CI `46261201073`](https://github.com/ForceMind/Linko/actions/runs/46261201073)（含三端 fmt、严格 Clippy、locked tests、Linux Xvfb 界面冒烟与截图 `15310272142`、依赖审计、最低 Rust 1.95 与三端 `2026.11.29-2014` 升级篡改回滚）、[GUI 资源检查 `46261201119`](https://github.com/ForceMind/Linko/actions/runs/46261201119) 及 [配对上游检查 `46261201040`](https://github.com/ForceMind/Linko/actions/runs/46261201040)。[Windows](https://github.com/ForceMind/Linko/actions/runs/46261201073/artifacts/15310546874) · [macOS](https://github.com/ForceMind/Linko/actions/runs/46261201073/artifacts/15310563122) · [Linux](https://github.com/ForceMind/Linko/actions/runs/46261201073/artifacts/15310496692)
- [Release v2026.11.29-2014](https://github.com/ForceMind/Linko/releases/tag/v2026.11.29-2014) 已公开且标记 prerelease（非 latest），复用 Actions `46261201073` 原始 Windows amd64、macOS arm64 ZIP（无二次打包）。两包 `review_commit` 为 `6c736db2bb0df073a2294c87bb640d7cbe9bcab0`，`checkout_commit` 为 `bba176942a93e8e0749bc03a2e043c2b6da025cc`，`checkout_tree` 为 `54079e1db2bb445725dc3fd69726d4d15b8a130c`。Windows ZIP 为 `47,802,961` 字节（SHA-256 `8bf1a8c4224b5a731420bdf5d6502e891a6d1f4ee4843427df03d0442373f472`）；macOS ZIP 为 `47,267,706` 字节（SHA-256 `b41edb3675585774f72334c34027c7b5fd82ef94e6adb159fbf5cbda365735a5`）。原随包 `.sha256`、本地校验、GitHub 服务端 digest 与 GitHub/`gh-proxy.org` 匿名 HTTP HEAD 均精确匹配。
- [PR #402](https://github.com/ForceMind/Linko/pull/402) 更新至 `3d5269c0a3d4932101fa49fbdab277482af9adbb`（官网 `0.1.13`）；[官网检查 `46263168108`](https://github.com/ForceMind/Linko/actions/runs/46263168108)（产物 `15311047043`，外层 SHA-256 `73ba0e0cdc5e3aca9d89e9e94a3bd4ff7d9e1199482cc07c38ad2ad68f99318e`，`asset-manifest` PR 构建提交 `f9e8a083bdb795e7d4dded7ca8622354a89a4fea`）与 [配对上游检查 `46263168104`](https://github.com/ForceMind/Linko/actions/runs/46263168104) 已通过。Cloudflare Pages `linko` 生产部署 `dd648088-a050-4b1b-8271-140634ab3d0d`（[正式站点](https://linko-63e.pages.dev/) 与 [独立部署](https://dd648088.linko-63e.pages.dev/)）全部 11 项线上文件 SHA-256、MIME、CSP、`nosniff` 与中文 404 核对通过。浏览器交互与 Windows/macOS 双机真机外观及输入验收（#3/C06）仍待用户验证；应用源码 `main` 未合并。

## 官网 0.1.12 与含两端诊断互看的公开验收包 2026.11.28-0023（2026-11-27）

- 将 [PR #312](https://github.com/ForceMind/Linko/pull/312)（`diag-held-and-peer-sync`，`e41e381`：ADR-0019 独立低优先级 QUIC 诊断流互看、「复制两端摘要」、本机说明行与只读 `KVM-HELD/1` 按住状态诊断）合入 [PR #180](https://github.com/ForceMind/Linko/pull/180)（合并提交 `6f003fb58f9426b1515fe58bb74290f21ea95c26`）。[Rust CI `46033236090`](https://github.com/ForceMind/Linko/actions/runs/46033236090)、[GUI 资源检查 `46033236124`](https://github.com/ForceMind/Linko/actions/runs/46033236124) 与 [配对上游检查 `46033236094`](https://github.com/ForceMind/Linko/actions/runs/46033236094) 全部 11/11 项通过，三端 `2026.11.28-0023` 升级与篡改回滚通过。[Windows](https://github.com/ForceMind/Linko/actions/runs/46033236090/artifacts/15217535022) · [macOS](https://github.com/ForceMind/Linko/actions/runs/46033236090/artifacts/15216442124) · [Linux](https://github.com/ForceMind/Linko/actions/runs/46033236090/artifacts/15216431127)
- [Release v2026.11.28-0023](https://github.com/ForceMind/Linko/releases/tag/v2026.11.28-0023) 已公开且标记 prerelease（非 latest），复用 Actions `46033236090` 原始 Windows amd64、macOS arm64 ZIP（无二次打包）。两包 `review_commit` 为 `6f003fb58f9426b1515fe58bb74290f21ea95c26`，`checkout_commit` 为 `df208e22d1dc02dc955d977373945f2f09dfce23`，`checkout_tree` 为 `4d161723a7e0a1c6c538c8018b3c0f3244cee678`。
- Windows ZIP 为 `44,008,672` 字节，SHA-256 `6cd4f3e276bb6df14a488223e05631089a1167e00f2e6e4a87ea268221246d20`；macOS ZIP 为 `43,483,501` 字节，SHA-256 `64efc146d14fa576c639bcbd90b9ece99cac5af25ddba7d2acf1fbd1ad1b22a8`。原随包 `.sha256`、本地校验、GitHub 服务端 digest 与匿名 HTTP HEAD（GitHub 原链与 `gh-proxy.org` 加速链）均精确匹配。
- [PR #402](https://github.com/ForceMind/Linko/pull/402) 更新至 `3e9a20dad88131d964ecb4017d94dbead268dc2e`（官网 `0.1.12`）。[官网检查 `46038012979`](https://github.com/ForceMind/Linko/actions/runs/46038012979)（产物 `15218037713`，外层 SHA-256 `37eae1249a37873a14a781b7aa443566ffb3de81edbfe4afadcec1c2b52184d9`，`asset-manifest` PR 构建提交 `331de21814e339e291f7191157282214ec56e064`）与 [配对上游检查 `46038012776`](https://github.com/ForceMind/Linko/actions/runs/46038012776) 已通过。
- 部署上述 Actions 静态包至 Cloudflare Pages `linko`（`main` 分支），生产部署 `2831d6cc-b9a2-41ca-92e1-65870936913a`。[正式站点](https://linko-63e.pages.dev/) 与 [独立部署](https://2831d6cc.linko-63e.pages.dev/) 全部 11 项线上文件 SHA-256、MIME、CSP、`nosniff` 与中文 404 核对通过。浏览器交互未验证，应用源码 `main` 未合并，真实双机验收（#3/C06）与两台真机上的两端诊断互看/复制待用户验证。

## 官网 0.1.11 与公开验收包 2026.11.27-1449（2026-11-27）

- 用户要求同步仓库、文档与官网以便两端下载验收。[Release v2026.11.27-1449](https://github.com/ForceMind/Linko/releases/tag/v2026.11.27-1449) 已公开且标记 prerelease（非 latest）。复用 Actions `45954302383` 原始 Windows amd64、macOS arm64 ZIP，未重新构建或打包。两包的 `review_commit` 均为 `b94b4d4b664075cb7bb123d63c8d223a841500c2`，`checkout_commit` 均为 `561ba03491ba338d2bb9b5dd0656858cf3e97bbb`，`checkout_tree` 均为 `3e3c12b1fd4e5e3364868f146b521ef541fbcb95`。
- Windows ZIP 为 `43,947,725` 字节，SHA-256 `31e49682ebb109bc4132478d4eaa4fc5a8888ed8e255379e0a3721c3f6235191`。macOS ZIP 为 `43,425,391` 字节，SHA-256 `8f413e794bbb1d4b8319ee7f126d708e823aefecdfc9726d96aa188789c198e5`。原随包 `.sha256`、本地校验与 GitHub 上传后服务端 digest 一致。匿名 HTTP HEAD 跟随跳转后，两端 ZIP 与 `.sha256` 均返回 `200 OK` 且 `Content-Length` 匹配。
- [PR #402](https://github.com/ForceMind/Linko/pull/402) 更新至提交 `a6b37721986a67fa7f0097e7a088b86e4d2cc82b`（官网 `0.1.11`），同步 `2026.11.27-1449` 版本、GitHub 与 `gh-proxy.org` 链接、摘要、Actions 链接与 FAQ。[官网检查](https://github.com/ForceMind/Linko/actions/runs/45977239628) 与 [配对上游检查](https://github.com/ForceMind/Linko/actions/runs/45977239625) 已通过（[Rust CI](https://github.com/ForceMind/Linko/actions/runs/45977239742) 同提交触发）。
- 部署复用上述官网检查生成的原始静态产物 `linko-official-site`（Artifact `15187881506`，外层 SHA-256 `af549faf63fdc53379de1a6ffb733567c85bccd2c7072a39ec0322b70c3b8b32`），`asset-manifest.json` 记录实际 PR 构建提交 `322db36067df686483b8ffe75aa6e7d9b28daf4a`。通过既有本机 `wrangler` OAuth 会话部署至 Cloudflare Pages 项目 `linko`（`main` 分支），生产部署 `a58d85ed-cb9e-47bd-9767-c17e34d79291`。[正式站点](https://linko-63e.pages.dev/) 与 [独立部署](https://a58d85ed.linko-63e.pages.dev/) 全部 11 项线上文件 SHA-256、MIME、CSP、`nosniff` 与中文 404 均与 Actions 产物一致。浏览器交互未验证，应用源码 `main` 未合并，真实双机验收（#3/C06）待用户完成。

## 外侧越界触边修复、原生鼠标回调与托管 macOS 首包验证（2026-11-27）

- [PR180 `510ef8f`](https://github.com/ForceMind/Linko/commit/510ef8f063733f03e284e439cc01e07028cfaa48) 与格式对齐提交 [`b94b4d4`](https://github.com/ForceMind/Linko/commit/b94b4d4b664075cb7bb123d63c8d223a841500c2) 修复 `session.rs` 的 `primary_edge_entry` 无条件丢弃主屏矩形外越界坐标的缺陷（如 Windows `WH_MOUSE_LL` 外推屏幕边界时返回的未裁剪 `MSLLHOOKSTRUCT.pt`）。仅在已知多屏布局时允许更靠近主屏的外侧越界点经裁剪后检查暴露主屏边，保持 `layout == None` 拒收、副屏隔离、不误重置 `EdgeGate` 与共享边拦截。
- 新增回调级单元测试（不经过 OS 硬件投递）：Windows `mouse_hook_routes_local_edge_committed_motion_injected_echo_and_release`、macOS `modifier_release_allows_committed_source_motion_into_the_capture_queue` 扩展与 `unclipped_outer_edge_overshoot_crosses_exposed_primary_without_misrouting_secondary`，覆盖本机触边、越界坐标、注入来源/`TAG` 过滤、提交后 `Remote` 位移与释放恢复。
- 在 `first_motion_tests.rs` 新增托管 macOS 只读权限预检（`accessibility=granted input_monitoring=granted input_desktop=not_required secure_input=inactive layout=true native_ready=true`）以及双轮精确边 + 外侧越界边首包验证。托管 Windows（[Job `140357110975`](https://github.com/ForceMind/Linko/actions/runs/45954302383/job/140357110975)）与托管 macOS（[Job `140357111055`](https://github.com/ForceMind/Linko/actions/runs/45954302383/job/140357111055)，`native=true`）双连接角色均通过：`outbound=true` 两轮均记录 `edge_hit=2 acq_tx=2 grant=2 commit=2 deq=2 tx=2 peer_rel=2`（Windows `filtered=4`，macOS `filtered=2`）；`outbound=false` 均记录 `acq_rx=1 rx=1 apply=1 sdk=2 sdk_fail=0 filtered=2` 且无 `first_rx_to`；Windows 64 轮压测通过。源端位置/位移仍由会话测试提交，未覆盖真实物理鼠标进入钩子/Event Tap。
- [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45954302383)、[GUI 资源检查](https://github.com/ForceMind/Linko/actions/runs/45954303642) 与 [配对上游检查](https://github.com/ForceMind/Linko/actions/runs/45954302192) 全部 11/11 项通过，三端 `2026.11.27-1449` 升级启动与篡改回滚通过。[Windows](https://github.com/ForceMind/Linko/actions/runs/45954302383/artifacts/15179305358) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45954302383/artifacts/15178428139) · [Linux](https://github.com/ForceMind/Linko/actions/runs/45954302383/artifacts/15178173522)
- 源码排查待真机确认项：macOS Caps Lock（`kVK_CapsLock = 57`）在开启锁存态时 `CGEventSourceKeyState(0, 57)` 是否导致按键门控阻塞；独立分段路由 `session/routed_source.rs` 仍要求坐标在显示矩形内。[#3/C06](https://github.com/ForceMind/Linko/issues/3) 与 #10 历史根因仍保持未关闭/未确认。

## Windows 发送端捕获提交与首个移动（2026-11-26）

- [PR180 `28d2ffa`](https://github.com/ForceMind/Linko/commit/28d2ffafb78cf273d0a6b33921b977f2db73755b) 在 Windows 托管桌面运行标准双机会话的真实捕获生命周期。测试从会话消费端提交模拟边缘位置和移动，保留正式捕获门控、授权处理、QUIC 与释放。两个连接角色均验证授权前保持本地，授权后提交原生捕获，测试对端收到对应租约与方向的首个数据报，释放后还原本地捕获。[Windows 日志](https://github.com/ForceMind/Linko/actions/runs/45881596535/job/140122015826)
- 两轮均记录 `edge_hit=1 acq_tx=1 grant=1 commit=1 tx=1 peer_rel=1`，没有请求超时或取消。未复现上述会话处理路径的发送故障。Windows 物理事件进入钩子、macOS 原生捕获、独立分段布局路由及实际双机链路仍需覆盖。[#3/C06](https://github.com/ForceMind/Linko/issues/3)
- [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45881596535)、[GUI 资源检查](https://github.com/ForceMind/Linko/actions/runs/45881596529)及[配对上游检查](https://github.com/ForceMind/Linko/actions/runs/45881596620)通过。三端 `2026.11.27-0310` 均成功从 `2026.11.27-0219` 升级启动、拒绝篡改回滚并恢复旧包。[Windows](https://github.com/ForceMind/Linko/actions/runs/45881596535/artifacts/15148790970) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45881596535/artifacts/15148106588) · [Linux](https://github.com/ForceMind/Linko/actions/runs/45881596535/artifacts/15148935649)

## 双连接角色的首次移动（2026-11-26）

- [PR180 `5a79351`](https://github.com/ForceMind/Linko/commit/5a79351e0618c99a707f5674e2d300d48111339c) 的三端工作区测试中，使用固定证书的本机 QUIC 连接，让发起方和监听方分别发送控制请求。测试等到接收端回应就绪，再发送 `Acquire`，收到匹配的 `Granted` 后才发送首个移动数据报，最后检查 `Release` 处理和退出。发送端使用协议测试端，接收端运行正式会话代码。[Rust CI](https://github.com/ForceMind/Linko/actions/runs/45874950570)
- Windows 托管输入桌面两轮都读回了预期系统光标位置。接收端两轮各有 `acq_rx=1 rx=1 apply=1 sdk=2 sdk_fail=0 moved=1`，两个 SDK 提交分别对应入口定位和首个移动。日志未记录 `first_rx_to`，既有原生接收压力检查也通过。macOS 与 Ubuntu 验证到接收处理。Ubuntu 的独立 X11 来源测试验证等待授权后才发出首个移动数据报。[Windows 日志](https://github.com/ForceMind/Linko/actions/runs/45874950570/job/140099564140) · [Ubuntu 日志](https://github.com/ForceMind/Linko/actions/runs/45874950570/job/140099564338)
- 本轮未复现首个移动失败或 Windows 原生接收超时。真实 Mac 和 Windows 双向触边、发送端捕获提交、macOS 原生注入属于用户的统一双机验收。[#3/C06](https://github.com/ForceMind/Linko/issues/3)
- 候选 `2026.11.27-0219` 的三端包通过来源、架构和校验检查。升级演练从 `2026.11.27-0118` 启动新版工作进程，拒绝篡改回滚后成功恢复旧包。[Windows](https://github.com/ForceMind/Linko/actions/runs/45874950570/artifacts/15144923624) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45874950570/artifacts/15145840216) · [Linux](https://github.com/ForceMind/Linko/actions/runs/45874950570/artifacts/15144149388)

## 跨屏回程修复（2026-11-26）

- 从代码确认，旧版在接收边缘内侧入场，随后轻微反向移动就可能满足自动回程条件。参考固定提交的 Oink 边缘阻力，[PR #180](https://github.com/ForceMind/Linko/pull/180) `983c169` 在原生出站会话内累计越过接收边缘的位移。达到 8 个来源坐标单位才自动回程，向屏幕内移动抵消累计值。保留持键、持按钮和紧急恢复路径。参考依据见 PR180 的 `docs/REFERENCE_RESEARCH.md`。
- 已验证 [Rust CI 45866678224](https://github.com/ForceMind/Linko/actions/runs/45866678224) 的三端 fmt、严格 Clippy、锁定测试和打包校验。四边轻微反向移动、异向边缘、持键或持按钮回程保护均有通过日志，Windows 托管输入桌面的原生接收检查通过。[GUI 资源检查](https://github.com/ForceMind/Linko/actions/runs/45866678353)及[配对上游检查](https://github.com/ForceMind/Linko/actions/runs/45866678254)通过。
- 候选 `2026.11.27-0118` 已生成 [Windows x64](https://github.com/ForceMind/Linko/actions/runs/45866678224/artifacts/15141143355)、[macOS Apple 芯片](https://github.com/ForceMind/Linko/actions/runs/45866678224/artifacts/15141039161) 和 [Linux x86_64](https://github.com/ForceMind/Linko/actions/runs/45866678224/artifacts/15141168613) 三端包。三端均从 `2026.11.20-1322` 成功升级并启动新版工作进程，拒绝篡改回滚后成功恢复原包。
- 上述结果覆盖取权后瞬时回程。用户此前报告的双向故障是否达到取权阶段仍待确定，[#3/C06](https://github.com/ForceMind/Linko/issues/3) 仍待统一双机验收。

## 双机验收反馈（2026-11-25）

用户从官网安装两端验收候选后报告鼠标跨屏失败，进一步确认 Mac → Windows 和 Windows → Mac 两个方向均失败。此为用户真机反馈，当前未取得失败会话的状态原文和 KVM-DIAG/5，根因未定位。既有 CI 通过结论保留在其覆盖范围内，C06 尚未通过。

排查首先核对原生键鼠会话是否开启及接收链路状态。工具当前可访问的 Windows 环境没有发现 Linko/PeerGlide 进程或标准应用数据目录，无法直接取得该次会话诊断；这项观察不能代表用户两端故障时的状态。已向用户先请求 Windows 端诊断摘要及当前连接状态或报错。若未使用「开启并诊断」，界面可能没有摘要复制按钮，应先取现有状态，避免凭缺失摘要推断原因。

候选 `3790a804` 源码显示，连接检查和键鼠开启分别启动通信与原生会话。通信会话中可选择「确认并开启键鼠」，工作进程按顺序退出并切换。「开启并诊断」只在没有会话进程时可选。Windows 总览的状态原文可先区分「键鼠未开启」、启动等待和「本机控制（进程报告）」。已有诊断摘要位于「设置 → 诊断与资料 → 高级诊断」。这些是源码核对结果，现场会话状态待确认。

## 官网 0.1.10 与公开验收包（2026-11-25）

- 用户授权公开开发预览并部署现有 Cloudflare Pages 正式站点。[Release v2026.11.20-1322](https://github.com/ForceMind/Linko/releases/tag/v2026.11.20-1322) 已公开且标记 prerelease。复用 Actions `44680582417` 原始 Windows amd64、macOS arm64 ZIP，未重新构建或打包。两包的 review_commit 均为 `3790a80483dd5c739474e8f7ff0589c708d847a4`，checkout_commit 均为 `877c7ee409771354ba12725559e3102eea3dc2db`，源码树与候选一致。
- Windows ZIP 为 43,947,293 字节，SHA-256 `56b75ebaef3083554df37e04b50020998f80b8fd0ecb2da857ba0fda674b02ed`。macOS ZIP 为 43,425,491 字节，SHA-256 `85933d5ad3ddbe2cc35ecfbbf9d5fbc12975b5d1497a8cf5781e77e1da9d4948`。原随包校验文件、本地原 ZIP 与 GitHub 上传后 digest 一致。匿名 HEAD 跟随跳转后，两端下载端点均成功并返回匹配 Content-Length。未重复完整下载公开端点的 ZIP。
- [PR #402](https://github.com/ForceMind/Linko/pull/402) 最终提交 `2ae52137f36f5126ac2a6dd56eed224ee1d3602d`。官网 0.1.10 同步日期版本、公开链接、摘要及 FAQ。复用既有 rustix 1.1.6 锁文件修复后，[官网检查](https://github.com/ForceMind/Linko/actions/runs/45752371418)、[完整 Rust CI](https://github.com/ForceMind/Linko/actions/runs/45752371345) 和 [配对上游检查](https://github.com/ForceMind/Linko/actions/runs/45752371315) 全部通过，审计继续拒绝全部告警。
- 部署使用上述官网检查生成的原始静态产物，外层 artifact SHA-256 `650b60ff09dea2cb0c8a25017c555ffbb92dba759431e9be8a13f46bf6cbe58c`。asset-manifest 记录实际 PR 构建提交 `d7d1f9d97f13d26b2db7c690318d4b77e75e10ed`。Cloudflare `linko` 正式部署 `b99ab8c2-eead-4bed-98e0-fc022e032171` 状态 success。[正式站点](https://linko-63e.pages.dev/) 与 [独立部署](https://b99ab8c2.linko-63e.pages.dev/) 的首页、main.js、release.json SHA-256 和构建清单逐项匹配 Actions 产物，安全响应头通过。浏览器未验证。
- 本机原 Wrangler 依赖为 macOS 版本，改用已有 OAuth 会话及 Cloudflare 官方 API 上传同一静态产物。没有安装软件。发布和部署保留独立授权边界，main 未合并。双机物理验收仍待用户完成，远程窗口实验尚未进入公开验收包。

2026-10-22, isolated cloud Linux development environment. No user Mac/PC changes.

| Check | Result |
|---|---|
| cargo test --workspace | Initial 8 tests passed; expanded session/GUI/security suite recorded in CI: framing, lease authorization/conflict/replay/expiry, pressed release, edge gate, authenticated QUIC/datagrams and untrusted-client rejection |
| cargo fmt --all; cargo clippy --workspace --all-targets -- -D warnings | Passed |
| platform clippy/check, x86_64-pc-windows-gnu | Passed (cross compile; no desktop run) |
| platform clippy/check, aarch64-apple-darwin | Passed (cross compile; no desktop run) |
| Initial native Windows/macOS/Linux GitHub CI | Passed: run 39729892588, commit 0fa2316; fmt, clippy, tests, release/link and artifacts on all three OSes |
| Real Windows ↔ macOS with Bluetooth/USB | Not run: no physical desktop sessions available |

Pending physical checks: all four edges and return; held keys/buttons; Ctrl/Alt/
Command mappings; simultaneous local input; IME layouts; 100–200% Windows scaling
and macOS Retina; permission denial; Secure Input; elevated windows; fullscreen;
packet loss/jitter; process/network failure while dragging or holding modifiers;
sleep/wake. Full topology, numpad/media/OEM key coverage, native drag, clipboard,
files, full GUI/tray, discovery, auto-reconnect, signing and installers remain incomplete.

Cross compilation proves source typechecking only. Native CI proves compilation,
linking and noninteractive tests only. Neither proves physical desktop behavior.

Second implementation adds GUI headless page rendering in both themes, enrollment
confirmation/pinning tests, stream-size and wrong-server rejection, graceful
GUI worker stop and native modifier/hotkey mapping tests. Two real CLI processes
passed authentication/probe/clean-exit smoke locally. Current cloud container
blocks display sockets, so native GUI-window smoke and screenshots run only on
the isolated Linux CI runner. Windows/macOS desktop interaction remains untested.

License metadata is screened with allowed SPDX alternatives (including MIT
instead of optional LGPL choices). Bundles collect upstream notices and include
published-source fallbacks for archives lacking separate license files. This is
not a completed legal audit; inspect those notices before a stable release.

Expanded CI caught a Linux GUI runtime dependency missing from the runner
(`libxkbcommon-x11`). The workflow now installs the documented X11/EGL/Mesa
runtime libraries before launching its virtual display. The correction is being
verified on the final PR head; the failed checkpoint is not counted as passing.
Protocol v2 adds reliable cursor anchors for discrete input and first-motion
edge return, with dedicated loss/replay and real-session return tests.


## Recovery hardening follow-up

Pending-release fault tests cover transient injector failure, permanent failure
with a bounded three-attempt flush, retention for final cleanup, and continued
release of other inputs when one release fails. Session recovery now propagates
cleanup failure and stops the session; Drop performs another bounded cleanup
attempt and reports incomplete cleanup without logging key contents.

Windows wheel deltas now retain sub-detent remainder independently on each axis.
A regression test covers accumulation, direction reversal and multi-detent input.
These tests do not prove OS acceptance: persistent OS rejection or process death
can still prevent synthetic release. Physical acceptance remains issue #3.


## Ordered return regression (protocol v3)

A live QUIC regression sends an edge datagram before deliberately delayed reliable
button input. The v2 implementation fails: it immediately sends Release instead
of retaining the lease. In v3, the edge datagram does not revoke the lease; delayed
input and heartbeat remain valid, and a subsequent reliable Release allows a new
lease. Source boundary tests cover all four edges and immediate reverse motion.

Local workspace tests (22 Linux tests), strict clippy and fmt passed. Real OS
input acceptance remains pending. Updating one peer alone is unsupported; v3 ALPN
intentionally rejects v2. Safety timeout and local preemption are still allowed
to interrupt input without draining it.


## C01: fixture isolation investigation (2026-11-02)

Historical main run 41226383167 failed only the macOS GUI render test with an
uncontextualized os error 2. Runs 41321441089 and 41321555098 passed without a
runtime fix; neither proves the race cause. PR #14's initial run 41324173162
failed rustfmt on all platforms, before any test executed.

Follow-up reserves each fixture with exclusive create_dir, adds per-process
sequence names, RAII fallback cleanup, explicit contextual cleanup errors and a
32-thread fixture ownership/cleanup regression. macOS CI executes the render
test alone, then all GUI tests 20 times with eight test threads, recording OS and
compiler. No test is skipped and failed tests are not retried to mask a failure.
Only fixture-name reservation retries AlreadyExists, never test execution.

The historical timestamp collision remains a hypothesis: the original log did
not identify the failed I/O operation or preserve allocated paths. A green final
matrix and stress run demonstrate the new fixture behavior, not proof of the
original failure's root cause. Issue #10 remains open pending that evidence.
Physical Windows/macOS input acceptance #3 is unaffected.


C01 fixture candidate `3260af9b26cea2c0696c6341ef5c4050cdf84f02` passed complete
Windows/macOS/Linux CI run 41324690497, including the isolated macOS test and all
20 parallel iterations; merged via #14. Historical root cause remains open #10.
C02 first slice `bbb34d8acf85fc07e4475db8a1967114ab6de745` passed native matrix
41324857672 and merged via #15. See INPUT_COMPATIBILITY.md for remaining C02 gaps.

## C03: cooperative capture ownership

CaptureSession now has explicit shutdown; source suppression is disabled before
bounded join. A process-wide reservation survives timed-out owners until the
native thread really exits, preventing overlapping hooks. Windows message waits
and macOS run-loop slices bound idle shutdown checks to 50ms; cleanup unhooks or
disables/releases the native tap before reporting completion.

Local workspace tests, strict clippy, Windows/macOS target clippy including tests,
Debug build and two-process QUIC/graceful-stop smoke passed. Lifecycle tests use
fake loops: repeated joins, partial initialization exit, bounded timeout/recovery;
native platforms additionally test exclusive reservations. Real native thread and
handle counts/repeated permission-granted capture remain unverified. C03 remains
implemented-unverified for those gates. See CAPTURE_LIFECYCLE.md. C04 structured
worker events and C05 final-pointer/recovery regression expansion remain pending.


## Subsequent C03/C04 validation and C05 boundary regressions

C03 candidate `fd1948eb1c8c9cc2736b9f1c87108269e13f7fd4` passed full native
matrix 41325579471 and merged via #16. C04 candidate
`193c067aef49ef7f36dc4376771b99993784f4dd` passed native matrix 41325829626 and
merged via #17. Earlier statements that C04 was pending describe the C03
checkpoint, not current implementation. The integrated main dbef1d3eecb9d4a1cd21771650cdf8172766f956
passed local 29-test workspace/clippy and managed two-process smoke.

C05 now adds exact-deadline tests: heartbeat and cursor anchors cannot revive an
expired lease, pressed modifiers/buttons still produce balanced cleanup, repeated
cleanup is empty, and delayed old-lease reliable/datagram events cannot contaminate
a new lease. Final-pointer delivery and full fault/session regression expansion
remain pending; these tests do not claim those capabilities or physical acceptance.


C03 bounded-join follow-up: a completion notification can precede blocked TLS
cleanup. The new regression failed before the fix (shutdown returned success
only after rescue released the destructor despite a zero budget). The first is_finished-based fix also failed all three platforms in run
41327242373; it was not merged. A dedicated reaper now owns join and the capture
reservation through all thread-local destruction. The caller waits only on a
bounded acknowledgement, so timeout never enters join on the caller thread. This does not establish real OS handle-count acceptance.


## C02 physical scan / keypad slice

Adds physical Windows scan capture/injection with E0 flags, distinct keypad Enter
and navigation keys, startup VK sample replacement, and macOS keypad/ISO mappings.
Local workspace tests/strict clippy plus native-target platform clippy passed.
Native CI and Apple SDK constant verification are required on the final candidate.
Real keypad, NumLock/layout/IME and mixed-keyboard behavior remain #3 acceptance;
C02 is still implementing, with media/full OEM/capability work pending.


## C05 terminal cursor / protocol v4

Protocol v4 carries a final cursor in normal reliable Release. Tests cover total
motion loss, invalid/foreign/expired anchors, pointer failure with balanced key
cleanup, retained injector failures, late/duplicate leases, wire roundtrip, real
session release and v3 ALPN rejection. Safety interruption does not require an
anchor. Local workspace tests (39 Linux), strict clippy, Debug build and managed
smoke passed; native matrix and physical dragging/DPI/fault acceptance remain
separate. See ADR-0003 for the mandatory two-peer upgrade and unchanged trust.
C02 physical-key candidate 84d06d2b05a19ccba2171881c4108700da435a1a passed all three
platforms plus active Apple SDK constants in run 41329928375, merged via #19.


## P01 input capability slice (protocol v5)

Local workspace/strict clippy, Windows/macOS platform cross-clippy, Debug build
and managed two-process smoke passed. Tests cover bounded metadata/reserved bits,
required Hello metadata, real-session unsupported input rejection and diagnostic
endpoint denial despite allow-control. Native hook tests cover local delivery of
unsupported presses, button/wheel fail-open and unavailable-target hotkeys. Native
CI and real OS/input/permission acceptance are separate. Full OEM/media, clipboard/
file/action capabilities, pairing/discovery and reconnect are not completed here.


P01 final candidate dfe53ce01f44c1e259318ea62cefb04d21c8c008 passed complete
Windows/macOS/Linux CI run 41391030792 and merged via #21. This validates compiled
metadata/callback policy, not real hardware or OS permission availability.

## P04 fixed-address trusted reconnect

Local tests cover capped backoff, non-retryable security/native failures, pin
replacement/deletion, held-switch-repeat rejection and old-config default-off.
Real loopback processes authenticate, lose the server, reconnect to the same
identity, reject a different valid replacement identity despite a modified pin
file, and stop during backoff. GUI tests keep a real helper child alive while
logs fill their queue and latest state overrides stale authentication. Probe
success survives state coalescing. Native CI, real desktop input/network/suspend
acceptance and resource/latency measurements are separate gates. No old lease or
suppression state is resumed; no new pairing/discovery mechanism is claimed.


P04 final candidate `3c5b82f8ead0a27b65cd5d5dc9b050ae466ba7e1` passed the complete
Windows/macOS/Linux matrix in [run 41393650378](https://github.com/ForceMind/PeerGlide/actions/runs/41393650378),
including reconnect/pin-replacement/stop smoke and platform package construction.
Squash merge `f5c8505fe8f161a946e12f684e593037df525f3e` has the identical tested tree.
This does not validate native physical input, interface changes or suspend.

## G01 pure semantic action model

`peerglide-actions` has closed schema-1 IDs, independent default-empty capabilities,
explicit local consent, destructive confirmation, conservative replay metadata and
frozen local context/deadline preflight. Tests reject changed target/device/focus/
configuration/trigger, exact expiry, revoked consent/support, remote targets and
unknown action/fields/schema. No binary integrates it; no OS action, gesture hook,
remote action execution or configuration migration is implemented. See ACTIONS.md.
Native CI for this new crate is a separate gate; pure tests do not establish native
window/focus/permission correctness. G01 remains implementing; G02 remains planned.

G01 local fail-fast checks passed: fmt, 56 Linux workspace tests, strict workspace
Clippy, Debug build, managed two-process smoke and reconnect/pin-swap/backoff-stop
smoke. No new external dependency was added; Cargo.lock registers the new workspace
crate using existing Serde dependencies.


## G02 bounded pure recognition (2026-11-03)

G01 final candidate `23fee47002e59890e489730bf3eaa74b367325d3` passed three-platform
run 41394743671, merged as `99245e3adf4830535b0852dd64d1352b599ea383` with identical
tree; main run 41395302222 also passed. Native action execution remains absent.

G02 adds direction/order-preserving arc-length matching, distinct-ID ambiguity
rejection, finite configuration/coordinates, duration/length/sample/template bounds
and a consuming collector that poisons cancelled/invalid/overflowed candidates.
Its 9 regression tests plus the previous workspace tests passed locally (65 total),
with fmt, strict Clippy, Debug build and real managed/reconnect/pin-swap/stop process
smokes. A literal fixture has 8 synthetic positives and 8 negatives; fixed seed
0x504720261103 adds 512 positives (512 correct, 0 wrong/rejected) and 512 selected
negatives (0 matches). These are synthetic regression results, not human accuracy,
physical mouse-rate/DPI acceptance or dangerous-action misexecution measurements.
The straight-drag test deliberately matches: input intent needs G03 arbitration.

Complete native CI on the final G02 candidate is a separate gate. No binary uses
this recognizer, no input hook or action execution is added, network stays v5.
The planned 800 human positive / 2,000 human negative recordings and real Win/Mac
C06 acceptance remain pending. See GESTURES.md for scope, limits and reproduction.


G02 final candidate `36ee7e8dcf8c02b4c07c3d14133a198406e4b82e` passed complete
Windows/macOS/Linux CI [41578198350](https://github.com/ForceMind/PeerGlide/actions/runs/41578198350),
including explicit synthetic metrics, macOS GUI stress, process smokes and packages.
Squash merge `e3656fe7d01cd5e815fb518d9139577b7be9ab6f` has the identical tested tree.
This does not change any human/physical acceptance gate.

## P01 bounded identity material and exact enrollment intent (2026-11-03)

A new mismatched-key load regression failed on the existing implementation:
Identity::load accepted a generated certificate paired with another generated
identity's private key. It now passes with required positive rustls/ring SPKI
consistency at load, before GUI identity display or endpoint construction.
A second GUI regression failed before the confirmation fix: replacing valid
certificate A with valid B at the same path after checkbox consent enrolled B.
Confirmation now freezes A's fingerprint and enrollment independently re-reads
bounded bytes, rejecting B until explicitly confirmed. Failed/oversized imports
preserve the existing enrolled bytes/fingerprint; normal explicit reenrollment
still works. Consent is process-local, not persisted or restored from config, and revocation
invalidates any pending confirmation before filesystem changes.

Local fail-fast fmt, 70 Linux workspace tests, strict Clippy, Debug build and
managed/reconnect/pin-swap/backoff-stop process smokes passed. Additional tests
cover malformed/empty/oversized certificate/private key, directories, byte-limit
boundary, legitimate identity roundtrip, non-overwrite and Unix private key mode.
Complete native CI on the final P01 candidate remains a separate gate.
Network stays v5; neither parsing nor matching keys grants control permissions.
OS keystore/ACL, atomic identity-file transaction and malicious-local-filesystem
hardening are still pending; see SECURITY.md. No hardware acceptance is claimed.


P01 final candidate `c5b0fad08aa29fd00aa5ed72504544acf73dbaf0` passed complete
Windows/macOS/Linux CI [41579175459](https://github.com/ForceMind/PeerGlide/actions/runs/41579175459).
Squash merge `302cecee256696620844a2011d7ba21d7cb7695e` has the identical tested tree.
This includes revoke invalidation of pending confirmation; OS keystore/ACL and
physical acceptance remain separate.

## G04 independent offline canvas lab (2026-11-03)

The GUI now uses G02 inside its own explicit drawing canvas, with no pairing,
identity, network or OS input-permission prerequisite. Right-button drawing
recognizes/rejects; expected labels never bias recognition. Only Save creates a
new labelled JSON file; cancelled/incomplete prefixes and repeated saves reject.
No sample is automatically uploaded or written. Existing device sessions disable
recording; focus/page/geometry/compound-input loss and no-motion timeout cancel.
This adds no global hook, ordinary-right-click replay or OS action execution.

Five new tests cover frame-delivered egui pointer events, recognition, focus/idle
expiry/worker cancellation, geometry/late release, label independence and explicit
nonduplicate exports. All pages render in both themes including Gesture lab.
Local fail-fast fmt, 75 Linux workspace tests, strict Clippy, Debug build and
managed/reconnect/pin-swap/stop smokes passed. Python GUI smoke syntax checks passed.
Native matrix and Linux Xvfb launch/screenshot evidence for Home and --gesture-lab
remain a separate gate. Windows/macOS real desktop drawing is not verified here.

These GUI samples identify their source as egui_canvas with logical coordinates
and frame-clock elapsed time; they do not prove hardware polling/DPI acceptance.
No human corpus was collected, and 800/2000 human and C06 gates remain pending.
G04 overall is implementing: global offline worker, broker, overlays, app rules
and config migration are not delivered. See GESTURE_LAB.md for user workflow.


## Cloud foundation continuation (2026-11-03)

Local fmt/strict Clippy, 90 workspace tests, Debug build and process smokes pass.
G03 ownership is a worker/reference model; native callback integration is absent.
Rules have exact-ID specificity/exclusions and compile-time conflict rejection.
GUI rule editing/preview, versioned configuration, byte-exact backups, reset,
cooperating-writer hash checks/OS locks and a single-GUI guard are implemented.
Changing the peer clears the old input grant. See CLOUD_FOUNDATION.md for bounds.

A parallel test exposed inherited/duplicated file descriptors retaining a lock
after the original File dropped. Explicit unlock in RAII guard fixes it; the
regression retains a cloned descriptor while reacquiring, without retries. The
previous persistence-failure test now injects an invalid settings.json directory
instead of obsolete fixed settings.tmp; the failure/denial contract is preserved.
Native CI/real UI/focus and hardware remain separate gates; no root-cause claim #10.


Cloud foundation candidate 6ebeda55b22a3edba159c8f88f34f09784134fa8 passed complete
Windows/macOS/Linux CI run 41587053713, merged as d8b6c54239da741e64a706fa087fa0f9a0fa7509
with the identical tested tree. Original #10 root cause and physical #3 remain open.

## Action results, corpus evaluation and local preflight

Local fail-fast checks pass through tools/local_preflight.py: fmt, strict Clippy,
96 workspace tests, Debug build, managed probe and reconnect/pin-swap/stop smokes.
The local report explicitly leaves native desktop/GUI/Bluetooth/USB/DPI not_run;
no raw input collection, installation, OS permission change or upload is performed.
Action result tests cover unknown outcome/no replay, duplicate-ID conflicts,
remote/stale/expired/destructive denial, 128-entry bounds and excessive lifetimes.
Corpus tests keep independent labels and fail on bad input; the GUI CI smoke now
evaluates an explicitly saved canvas sample rather than only reading JSON.
Final native CI/GUI smoke for this candidate is a separate gate. No real OS action
backend, human corpus or full-product acceptance is claimed. See LOCAL_CODEX_HANDOFF.zh-CN.md
for current verified work, native wiring, and genuinely unimplemented later software.


Action/evaluator/preflight candidate d3875b8b8dfa473031bc396960fa868145eab32b passed
complete three-platform CI run 41589355999, merged as
7d79094cb9808b6fb9d434900bb656bec77b7800 with identical tested tree. Linux GUI smoke
actually exported its canvas sample and the offline evaluator reported the expected
negative-labelled false match. No human or native acceptance was inferred.

## P02 opt-in untrusted discovery

Local preflight (100 tests), strict Clippy, Debug build and real process smokes
passed. Allowed-expression/notice screening passes for 354 locked dependencies.
New source includes bounded IPv4 LAN hints, explicit public listener advertisement,
async error/stop handling and GUI address-only selection without authority change.
No-interface daemon lifecycle is tested without publication/query. macOS package
contains Bonjour/local-network purpose keys; actual OS prompts are unverified.
Cross-host multicast/NIC/firewall/sleep and daemon-cache flood acceptance remain
pending. Final native matrix is a separate gate; see DISCOVERY.md.

## Maintained font stack and advisory/notice regression

The eframe/egui 0.37 migration keeps the framework/rendering strategy and raises
GUI Rust minimum to 1.95. App logic continues worker/discovery polling independently
of visible UI. Headless tests explicitly consume unused texture deltas while keeping
rendered-shape and interaction assertions; actual Linux GUI/export smoke stays on.

A fixture reproduces omitted OFL/UFL/Hack/icons font notices when another license
filename was present. Collector now includes bundled fonts/*.txt; two Python tests
cover complete notices and SPDX AND/OR requirements. Native CI includes them.
A separate pinned cargo-audit job denies advisory warnings and uploads JSON. Final
candidate checks are recorded on its PR; an old local run is not a merge gate.
No native hardware, human corpus, #10 root-cause or full release acceptance claimed.

Restored upgrade worktree preflight `preflight-20261103T071701648399Z-3` passed
fmt, strict Clippy, all 100 Rust tests, Debug build and both process smokes. Python
notice tests: 2 passed. Resolved license screening: 355 package expressions; actual
0.37 font notices include OFL/UFL/Hack/icons. Local cargo-audit found 0 known
vulnerabilities and 0 warnings with advisory DB commit
`263a4d951a0867d4bddc29dddd6d59427c78f9a7` (updated 2026-11-02). Full final
cross-platform candidate validation and Linux rendering/export remain PR gates.

## D03 isolated storage foundation

`peerglide-transfer` implements bounded chunk manifests, source rechecks, disk-backed
out-of-order receiving, exact peer/transfer/manifest resume binding, rehash-on-resume,
non-overwriting full-hash commit and a crash terminal marker. Twelve local tests
pass (eleven portable + one Unix symlink test); no QUIC/GUI/drag/drop path exists.
These are actual temporary-file tests, not real hardware or network acceptance.
The marker prevents resume mutating a previously hard-linked/moved final inode.
Full workspace/candidate CI are separate gates; see TRANSFER_STORAGE.md for missing
quotas/grants/disk-failure/native filesystem acceptance and partial cleanup limits.


Font/audit final candidate 26377bce12a81d9ae4f846877092a717e4905448 passed all four
CI jobs in run 41595532009, merged as 759e61a1b9296c1f6c0b1bf50b529e2e6167947c
with identical tested tree. GUI screenshot artifact 13212840762 was inspected;
Home and saved rightward canvas render correctly, export/evaluator smoke passed.
Audit artifact 13212780715 reports 0 vulnerabilities/0 warnings with DB commit
263a4d951a0867d4bddc29dddd6d59427c78f9a7. This supersedes the pending-candidate
font checkpoint above; no hardware or historical #10 conclusion follows.

D03 local full preflight `preflight-20261103T072707329898Z-6` passed fmt, strict
Clippy, 112 Rust tests, Debug build and real process probe/reconnect smokes.
Windows excludes the Unix-only symlink test; final native candidate matrix is
still required before merge. No native input/file RPC has been added.

D03 initial candidate 2c05895c85e30c8e850d86c79148b7bc87eb6b9b failed Windows
strict Clippy in run 41596675300: the directory builder was mutable only under
cfg(unix). Replaced it with a cfg-specific builder expression; warnings remain
denied, no test disabled. Added a real Rust 1.95.0 all-target workspace check to CI
rather than inferring minimum-toolchain compatibility from metadata or stable.
Final replacement candidate must pass the complete matrix.

Local Rust 1.95.0 workspace/all-target locked check passed after the Windows cfg
fix. The local preflight now includes the Python notice regressions and license
screen; optional --audit requires an already installed cargo-audit and never installs
one. Its final candidate full checks remain separate from physical acceptance.

Final handoff hygiene: ignore generated Python bytecode, disable it for local
notice checks, and describe Cargo build/cache writes accurately in preflight help.
ROADMAP now reflects #27–#30 and the isolated D03 foundation, preserving all
physical gates and genuinely unimplemented product features.

## D01–D03 offline collaboration increment (2026-11-04, #32)

Adds independent session-bound per-direction data consent; bounded UTF-8 text
backend coordination; real-file admission/cancellation/history and late commit
permission checks; and an isolated bounded data framing codec. Seventeen new
regression tests cover pure policy/backend failures and real temporary-file
pipelines. The new codec is not negotiated or activated on input ALPN v5.

Development uses GitHub APIs/hosted CI only after identifying that the available
terminal belongs to the user Mac. No local build, installation, capture or OS
clipboard access was performed. Early candidate CI failed formatting; runner
diffs were applied. Final full matrix is pending at this checkpoint and must be
recorded from the exact candidate before calling this increment validated.

Automatic Codex code review could not run: repository review usage limit reached.
No credits/purchases/review-gate bypass were requested. CI does not replace that
review. Independent security review, native OS backends/network integration,
persistent/global disk accounting and real Win/Mac acceptance remain open.

## RW03 本机预览与 RW04 媒体实验（2026-11-23）

以下证据对应各行的草稿候选提交。不同分支的实验结果不能合并当作一个发布版本的验证。

| 范围 | 精确提交与证据 | 已验证 |
| --- | --- | --- |
| RW03 本机单窗口只读预览 | `b846ed0874d288e34aaf6c17d6fb3549e934f066` · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45103803193) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45103803166) | 两端原生构建通过。Windows 100 次启停无进程句柄或 GDI 对象增长，另通过 40 次采集、缩放、源关闭及清屏。macOS 在已有录屏许可的 runner 上通过实际窗口的采集、缩放、停止、重新选源和关闭。 |
| RW04 Windows 系统 H.264 | `d364905ae1a258eb004954b63ce43a758aafdc3c` · [首轮](https://github.com/ForceMind/Linko/actions/runs/45102064419/job/137454936884) · [复跑](https://github.com/ForceMind/Linko/actions/runs/45102064419/job/137457855673) | 独立测试进程从 WGC 采集开始到 Media Foundation 停止保持 COM 生命周期。两台 runner 共通过 60 次实采窗口关闭和编解码，每次 24 帧且验证两种颜色。最大积压一帧。历史异常的执行地址未能识别具体模块。 |
| RW04 macOS 原生回环 | `8701cdaf8e548c8abc1d64e549aa66e8403bb0d5` · [原生作业和测量产物](https://github.com/ForceMind/Linko/actions/runs/45087485463/artifacts/14781172077) | ScreenCaptureKit 捕获测试窗口，经本机 WebRTC UDP/DTLS H.264 回环在 AppKit 显示。覆盖颜色、缩放、撤权后拒绝旧帧、重开和关闭。100 次启停中，部分完整回环配置的 IOAccelerator 驻留页仍有增长。 |
| RW04 进程替换与协调器 | `0cee2ee57d6462ccbf84e982adfbcdc30a409ee5` · [macOS 实际编码进程](https://github.com/ForceMind/Linko/actions/runs/45098986436/job/137445189037)<br>`b846ed0874d288e34aaf6c17d6fb3549e934f066` · [三端工作空间回归](https://github.com/ForceMind/Linko/actions/runs/45103803193) | macOS 子进程被终止后，新进程从零驻留映射开始并解码新素材。Windows、macOS、Linux 另用本机测试子进程验证协调器清空同一连接的两个视图、拒绝迟到的展示回执，并保留其他连接及原有释放和窗口恢复义务。协调器场景使用测试授权和像素。 |
| RW04 macOS 本机媒体进程控制 | `090965ac1b805f0d4ba78f8e30c26727db393114` · [VideoToolbox 作业](https://github.com/ForceMind/Linko/actions/runs/45104951436/job/137463976144) | 实际硬件编解码子进程通过继承管道校验控制版本、消息类型和会话代次。正常停止在释放会话后回执。错误版本、截断、命令乱序、零代次及跨会话停止均被拒绝，强制退出后的新进程能重新解码。 |
| RW04 双端实采和绘制确认 | `79361b0502cd8d49f8c6cdfeca6d3e9932f8500c` · [Windows 原生作业](https://github.com/ForceMind/Linko/actions/runs/45121283750/job/137515393765) · [macOS 原生作业](https://github.com/ForceMind/Linko/actions/runs/45121283750/job/137515394056) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45121283669) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45121283651) | 两端实际采集并编解码测试窗口缩放前、后的两帧。协调器取出第一帧，原生窗口绘制后回采核对九点才确认展示。进程强制退出后清空同一连接的两个视图、拒绝旧回执和迟到帧，保留另一连接和恢复义务。测试只显示一帧，协调器使用逻辑时钟。 |

RW03 构建 `2026.11.23-1104` 的 Actions 产物为 [Windows 预览](https://github.com/ForceMind/Linko/actions/runs/45103803193/artifacts/14786178954) 和 [macOS 预览](https://github.com/ForceMind/Linko/actions/runs/45103803193/artifacts/14785619836)。它们是本机只读预览。应用的连接、键鼠和共享功能随各自候选另行验证。

正式 RW04 仍需要 Windows 固定 WebRTC 工具链的 SDK `10.0.28000.0` 与通过评审的独立媒体协议。托管 Windows SDK 预检仍有缺项，局域网观看、正式媒体与用户授权接线、八小时连续资源验证仍待完成。[Windows 预检](https://github.com/ForceMind/Linko/actions/runs/45087485463/job/137409299532) · [媒体 ADR #333](https://github.com/ForceMind/Linko/pull/333)

本节编译、测试及原生试验均在 GitHub Actions 运行。Windows/macOS 用户机器的系统权限、真实双机行为及 [#3/C06](https://github.com/ForceMind/Linko/issues/3) 仍待验收。

## RW06 工作区资源调度（2026-11-23）

- [PR #372](https://github.com/ForceMind/Linko/pull/372)，`45e6ffe2baac71f465b7253fa7d3a3c2f8173485`。四面板回归覆盖观看焦点、离屏、授权到期、尺寸更新、关闭和解码槽竞争。原输入票据仍只对原目标有效。[三端 Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45123200722) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45123200689) · [双端原生回归](https://github.com/ForceMind/Linko/actions/runs/45123200688)
- [PR #373](https://github.com/ForceMind/Linko/pull/373)，`8330e5431475f051f34627234e11eaa3a47f4a89`。单槽预算拒绝在旧工作进程确认退出前启动替换。Windows 与 macOS 的实际编解码进程回收后，新进程取得槽位并正常停止。离线回归验证同一来源旧票据及另一预算池的票据无法释放现有槽位。[Windows](https://github.com/ForceMind/Linko/actions/runs/45125279984/job/137528082503) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45125279984/job/137528082825) · [三端 Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45125279941) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45125280004)

- [PR #374](https://github.com/ForceMind/Linko/pull/374)，`f176c05645c409d5a0b15ac46480dd65ba53eaeb`。现有 eframe 工程的离线示例通过三端焦点、离屏、暂停和恢复回归。逐张核对 916×584 和 640×300 的 Linux 原生窗口截图。紧凑窗口按 4 后完整显示底部两张卡片，第四面板获得全画质分配。[截图](https://github.com/ForceMind/Linko/actions/runs/45128907777/artifacts/14797650518) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45128907777) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45128907770)

- [PR #375](https://github.com/ForceMind/Linko/pull/375)，`5103f591c57d1ea00e694dc04c2df80742271182`。Windows 和 macOS 采集自建测试窗口并实际编码、解码。第一帧进入 eframe 面板，回读九点后确认展示。原生子进程退出后释放纹理并核对同一区域清屏。Windows 托管机的作业使用日志确认的 Direct3D 12 CPU 适配器。[Windows](https://github.com/ForceMind/Linko/actions/runs/45133563888/job/137558485891) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45133563888/job/137558485759) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45133563889) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45133563885)

- [PR #376](https://github.com/ForceMind/Linko/pull/376)，`1adf55e842a3daf0743039fd30c08bab5f4519a4`。Windows 和 macOS 在同一次 eframe 回读中确认两个原生窗口分别显示各自的一帧。第一路退出后仅第一处清空，第二路退出后两处均已清空。macOS 依次回收采集进程，两个解码进程同时存活。首次运行的合成编解码步骤出现 `UnexpectedEof`，同一提交重跑通过。[Windows](https://github.com/ForceMind/Linko/actions/runs/45142539207/job/137595325702) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45142539207/job/137595325721) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45142539318) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45142539201)

- [PR #377](https://github.com/ForceMind/Linko/pull/377)，`d366848ba596aebb4fda6f95968c59162d08441e`。macOS 在同一 AppKit 进程启动两个独立的 ScreenCaptureKit 窗口流，2.608 秒内核对四组不同画面。关闭第一路并清空其缓存后，第二路仍产生一帧新画面。关闭第二路后，两路均已释放。[macOS 双路采集](https://github.com/ForceMind/Linko/actions/runs/45147401168/job/137599990243)

- [PR #378](https://github.com/ForceMind/Linko/pull/378)，`bc06123d8ecf4849df425efac7e996ed7aa954cc`。Windows 的两条 WGC 流和 macOS 的两条 ScreenCaptureKit 流各核对四组不同画面，跨度分别为 2.520 秒和 2.521 秒。两端均在关闭第一路后核对第二路新画面，随后关闭第二路并确认释放。Windows 首轮既有单窗口冒烟在缩放后以 `0xC0000005` 退出，同一提交重跑通过，原因待确认。[Windows](https://github.com/ForceMind/Linko/actions/runs/45148272846/job/137603706867) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45148272846/job/137603792605) · [Windows 首轮](https://github.com/ForceMind/Linko/actions/runs/45148272846/job/137602879465)

- [PR #379](https://github.com/ForceMind/Linko/pull/379)，`8437c6b1c7cb966f2007576a9e68414221c42ea5`。两个 macOS 自建窗口的实采画面分别进入持续运行的 VideoToolbox 硬件编解码会话。每路最多一帧在途，按实解码时间戳、亮度、色度核对四组 128×96 画面，跨度 2.857 秒。第一路采集与编解码释放后，第二路通过第五帧核对，随后释放。[macOS 原生链路](https://github.com/ForceMind/Linko/actions/runs/45149653670/job/137607545071)

- [PR #380](https://github.com/ForceMind/Linko/pull/380)，`c75b5f61326bb46007573e98bd911883098852ec`。两个 Windows 自建窗口分别将 WGC 实采帧交给持续运行的 Media Foundation 系统软件 H.264 编解码会话。2.564 秒内各核对四帧的时间戳、亮度和色度，全部在排空前解码。第一路采集与编解码释放后，第二路成功解出第五帧，随后释放。[Windows 原生链路](https://github.com/ForceMind/Linko/actions/runs/45152753692/job/137617983828)

- [PR #381](https://github.com/ForceMind/Linko/pull/381)，`4b2938a3f66cefff3b9ba282037d8f991da27770`。macOS 两路 ScreenCaptureKit 实采画面由持续运行的 VideoToolbox 硬件编解码会话处理，经本机管道逐帧更新 eframe 纹理。在 2.976 秒内回读四组画面，每处九点均匹配后才发回来源和序号对应的展示回执。第一路释放后，回读第一处清空、第二处仍显示新第五帧。最后两处清空且原生子进程正常退出。[macOS 绘制](https://github.com/ForceMind/Linko/actions/runs/45154675015/job/137629943999)

- [PR #382](https://github.com/ForceMind/Linko/pull/382)，`c16987c3b054c074edfa06edf91da9586e0b647a`。两个 Windows WGC 实采来源经 Media Foundation 系统软件 H.264 和本机有界管道进入 eframe，使用 Direct3D 12 CPU 适配器。四组双面板回读跨度 3.786 秒，同一提交的 macOS 对照为 2.998 秒。两端均在第一路释放后回读空面板与第二路第五帧，随后核对两处清空及原生进程正常退出。[Windows 绘制](https://github.com/ForceMind/Linko/actions/runs/45157971244/job/137641155337) · [macOS 绘制](https://github.com/ForceMind/Linko/actions/runs/45157971244/job/137641155368)

- [PR #383](https://github.com/ForceMind/Linko/pull/383)，`f1202ad3b5904eb6ca9aa4a07936970108f0d642`。约每 200 ms 采样两端的查看器和原生采集编解码进程。四组双路回读保持各路原有纹理 ID，确认活动视频纹理按 2、1、0 个回收，像素数据字节分别为 98,304、49,152、0。[Windows 测量](https://github.com/ForceMind/Linko/actions/runs/45160974105/job/137652425714) · [macOS 测量](https://github.com/ForceMind/Linko/actions/runs/45160974105/job/137652425717) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45160974056)

| 托管环境 | 查看器首个样本 / 采样峰值（字节） · 次数 / 跨度 | 原生进程首个样本 / 采样峰值（字节） · 次数 / 跨度 |
| --- | --- | --- |
| Windows Direct3D 12 CPU 适配器，系统工作集 | 4968448 / 241106944 · 33 次 / 7031 ms | 1794048 / 181534720 · 28 次 / 5953 ms |
| macOS，系统 RSS | 7602176 / 119259136 · 27 次 / 6187 ms | 9093120 / 84246528 · 23 次 / 5345 ms |

本批验证覆盖两端本机双路采集、编解码、实际绘制、工作集或 RSS 短时采样和应用视频纹理释放。首个样本来自进程启动窗口。后续验收包含长时间驻留、硬件 GPU 实测和跨设备观看。

- [PR #384](https://github.com/ForceMind/Linko/pull/384)，`4962f946caa4e2d335271dc79969fcf7d986987a`。离线工作区使用 `--layout-dir <目录>` 启用四个示例面板的重排与显式保存。三端测试核对重开后顺序和焦点恢复、暂停的观看授权保持原样、无效文件及并发修改保留。Linux Xvfb 实际保存顺序 1、3、2、4 并重开应用，截图核对 3 号面板仍在右上且选中。文件保存模式版本、示例面板顺序和焦点偏好。[Linux 作业](https://github.com/ForceMind/Linko/actions/runs/45166056950/job/137663167173) · [原生截图](https://github.com/ForceMind/Linko/actions/runs/45166056950/artifacts/14814399680) · [三端 Rust CI](https://github.com/ForceMind/Linko/actions/runs/45166056950)

- [PR #385](https://github.com/ForceMind/Linko/pull/385)，`fef016bcc6eda6afa72529dff88c043aa1d3db2f`。两路原生来源在第二组展示确认后停发。查看器按各帧原始到达时间释放过期纹理，Windows 两路活动纹理分别在 2140、2139 ms 移除，macOS 分别在 2048、2046 ms 移除。两端均在九点回读确认两处清空后恢复发送，随后回读第三组实采画面。逐路结束、新第五帧、最终清屏和子进程退出的回归通过。[Windows 原生作业](https://github.com/ForceMind/Linko/actions/runs/45169194529/job/137679728131) · [macOS 原生作业](https://github.com/ForceMind/Linko/actions/runs/45169194529/job/137679728078) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45169194526) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45169194568)

- [PR #386](https://github.com/ForceMind/Linko/pull/386)，`8f724f801d85e6917837071b5c1585c3a2f42a21`。Windows WGC 和 macOS ScreenCaptureKit 在本机测试视口间完成 A→B→A。旧来源离屏时释放已排队画面和待确认展示，收到对应停机回执且进程正常退出后才释放解码槽。切回 A 时拒绝旧帧，原观看授权期限不变。三端测试另核对输入释放义务、旧内容确认和新画面。[Windows 原生作业](https://github.com/ForceMind/Linko/actions/runs/45173383420/job/137688312246) · [macOS 原生作业](https://github.com/ForceMind/Linko/actions/runs/45173383420/job/137688312727) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45173383531) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45173383383)

- [PR #387](https://github.com/ForceMind/Linko/pull/387)，`2b1cd3b3911fa918363430025af39f200640cffb`。640×300 的 eframe 工作区按实际滚动视口在上下两块面板之间切换。Windows 和 macOS 均通过 A→B→A 实采像素回读、对应进程正常退出后释放解码槽、重新进入使用新媒体代次和最终清屏。启动中发出停止的场景也在两端验证了原生进程能在交付帧前退出。验证环境为单机实验室。[Windows 窗口回读](https://github.com/ForceMind/Linko/actions/runs/45178146633/job/137713395581) · [macOS 窗口回读](https://github.com/ForceMind/Linko/actions/runs/45178146633/job/137713395549) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45178146613) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45178146617)

- [PR #388](https://github.com/ForceMind/Linko/pull/388)，`b7769ada75a97cf1fa7df5a5f7fac6b2855a8b13`。640×300 工作区从面板 1 按 4 滚到面板 4，焦点随目标移动。Linux、Windows 和 macOS 验证 Tab→Enter 只暂停第 4 面板，保持其他面板的观看状态且无输入激活。双端原生显示与滚动回归通过。[三端 Rust CI](https://github.com/ForceMind/Linko/actions/runs/45181401038) · [双端原生回归](https://github.com/ForceMind/Linko/actions/runs/45181401040)

## RW02 来源控制租约（2026-11-23）

- [PR #389](https://github.com/ForceMind/Linko/pull/389)，`a541159e8890c3ef6444843ccac66bec21f4cbe4`。Linux、Windows 和 macOS 的离线场景用两个独立 Coordinator 观看同一来源。来源只授予一个整机控制租约。争用和旧输入不能影响有效持有者。撤销、断开、精确到期、原生权限丢失和时钟倒退触发释放屏障。完成本地模拟清理后，下一位仍需独立授权。旧连接和其他实例的释放回执均被拒绝。实际注入与按键释放留待原生 owner 接线及双机验收。[三端 Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45183081896) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45183081794)

## A17 同一来源的本机只读镜像（2026-11-23）

- [PR #390](https://github.com/ForceMind/Linko/pull/390)，`ff55c2ac6f0076e68168447a008e4797340273d6`。主面板和镜像共用授权、帧邮箱和一份解码分配。三端模型回归覆盖主面板或镜像单独可见、两处可见、两处离屏、撤权和重授、跨实例句柄、镜像移动和拆除。镜像单独的展示回执不续期主面板输入。[三端 Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45185814449)

- [PR #391](https://github.com/ForceMind/Linko/pull/391)，`b715dea469dff39d8dc6731fd3d21f4049dd3ae7`。Windows WGC/Media Foundation 和 macOS ScreenCaptureKit/VideoToolbox 各用一个原生来源进程、一个解码分配和一份纹理。每次先完成九点像素回读、再让来源采下一组颜色。前后顺序是双区域显示、拆镜像后主区域更新且镜像为空、重挂后双区域显示第三组新帧。撤销本机观看后立即释放共享纹理，确认两处清屏、采集与编解码停止及进程正常退出。较早提交的 Windows 既有双路试验出现一次 `0x8000FFFF`，当前提交通过，根因待确认。[Windows 回读](https://github.com/ForceMind/Linko/actions/runs/45187152305/job/137742215572) · [macOS 回读](https://github.com/ForceMind/Linko/actions/runs/45187152305/job/137742215546) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45187152300) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45187152550) · [较早 Windows 作业](https://github.com/ForceMind/Linko/actions/runs/45186942899/job/137741406629)

## RW09 来源窗口恢复账本（2026-11-23）

- [PR #392](https://github.com/ForceMind/Linko/pull/392)，`12854b0a86eb68a05b482bf63b39f72c42acdd37`。三端 Actions 强制终止持有持久账本的工作进程。分别核对提交前、提交后尚未停放、模拟停放后、模拟恢复后未清账。独立模拟窗口拥有者保留事务结果，证实重启后只清账，不重复恢复或覆盖随后的位置变更。并发持有、恢复失败、错窗口、旧回执以及损坏和未来版本均保留当前记录。证据覆盖工作进程崩溃，断电耐久性待验证。[三端 Rust CI](https://github.com/ForceMind/Linko/actions/runs/45191977346)

- [PR #393](https://github.com/ForceMind/Linko/pull/393)，`724fd051e73d966ebe14438594443fd1a628a44d`。独立 Windows 进程拥有自己的 Win32 测试窗口。账本工作进程强杀后，原窗口和所属进程均保留。恢复的可见性、位置和尺寸由 Win32 回读确认；恢复后未清账时再次强杀，重开只清账，原生恢复计数为 1。另强杀窗口所属进程，重建的新窗口保持原样，旧账本正本保留。[Windows 原生恢复作业](https://github.com/ForceMind/Linko/actions/runs/45194064632/job/137759699948) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45194063110)

- [PR #394](https://github.com/ForceMind/Linko/pull/394)，`60c794959298b50c4dcf40e00499a0b5a22675c0`。macOS AppKit 和 Windows Win32 在同一提交下通过自有原生窗口恢复。两端都在账本进程强杀后回读同一窗口的可见性与原始矩形，在恢复后未清账时再次强杀并核对恢复仅执行一次。两个窗口所属进程退出场景保留旧正本、跳过替换窗口。验证范围为托管环境自有测试窗口。[macOS 原生恢复作业](https://github.com/ForceMind/Linko/actions/runs/45196085202/job/137766780515) · [Windows 原生恢复作业](https://github.com/ForceMind/Linko/actions/runs/45196085202/job/137766780712) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45196085444)

- [PR #396](https://github.com/ForceMind/Linko/pull/396)，`35481172f38eb3f63339f9a51dcd022357f0b5a7`。Win32 与 AppKit 两端在账本已提交、停放命令尚未到达窗口所属进程时强杀账本进程。原窗口所属进程封存同一未执行事务，拒绝迟到的停放和跳号恢复。清账前再次强杀可重放同一回执，窗口可见性、矩形和实际恢复次数均保持原样。后续事务仍能执行原生恢复。干净账本可为新窗口所属进程提供递增基线，旧记录未清时拒绝替换窗口。验证范围为自有原生测试窗口。[Windows 原生恢复](https://github.com/ForceMind/Linko/actions/runs/45199983327/job/137780571174) · [macOS 原生恢复](https://github.com/ForceMind/Linko/actions/runs/45199983327/job/137780571075) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45199983357)

## RW04 Windows 双路 H.264 诊断（2026-11-23）

- [PR #395](https://github.com/ForceMind/Linko/pull/395)，`6a36d4c76a1cb9af859f4eac7c135e31489d20ae`。历史日志的 `0x8000FFFF` 来自实时测试的帧计数断言。新诊断在断言失败时记录具体来源及已提交、已编码、已解码数量。两次 Windows Actions 作业各启动八组新进程。16 组均通过画面、关闭、进程回收与内存采样，均未触发帧数诊断。历史根因待确认。[原始失败](https://github.com/ForceMind/Linko/actions/runs/45186942899/job/137741406629) · [首轮](https://github.com/ForceMind/Linko/actions/runs/45198791836/job/137783247268) · [独立复跑](https://github.com/ForceMind/Linko/actions/runs/45198791836/job/137787121310) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45198791938)

## RW04 认证信令回环（2026-11-23）

- [PR #401](https://github.com/ForceMind/Linko/pull/401)，`1f5d9e72b93d7da9a964012fabda00c768a1f344`，构建 `2026.11.24-1625`（北京时间）。Windows 系统 H.264 工厂经 PeerConnection 本机 ICE/DTLS 回环完成两次独立连接。每轮远端取得至少三帧符合尺寸和亮度的合成画面，共 6 帧编码、6 帧解码、2 个编码器和 2 个解码器释放。校验 constrained-baseline level 1.3 和 packetization-mode=1，旧连接关闭、重连新 ICE 凭据、篡改 SDP 拒绝均通过。独立 RTP 试验继续通过 12 帧及 34 个 FU-A 分片。macOS 原生 H.264 画面、缩放、关闭清屏和启停回归通过，三端 Rust CI 与 Workspace Lab 全绿。本轮亮度在每条连接内固定，Windows 同会话画面变化、动态码率、窗口实采接线和双机观看留待后续验证。[Windows](https://github.com/ForceMind/Linko/actions/runs/45356056218/job/138314033478) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45356056218/job/138314034088) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45356056305) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45356056227)

- [PR #400](https://github.com/ForceMind/Linko/pull/400)，`4e8e5054583b41179cccef85d8475353622d44de`，构建 `2026.11.24-1512`（北京时间）。Windows 系统 Media Foundation H.264 编码经固定 WebRTC RTP 分包、解包和参数集跟踪器进入独立解码器。接收端从收到的访问单元取得 SPS/PPS。实测 12 帧编码、12 帧解码、48 个 RTP 包和 34 个 FU-A 分片。首帧 SPS/PPS/IDR、后续非 IDR 帧、尺寸、变化亮度和条纹、RTP 时间戳与序号回绕均通过。SPS 报告 profile_idc=66、constraints=192、level_idc=13。Windows VP8 回环与 macOS H.264 原生回归通过，三端 Rust CI 和 Workspace Lab 全绿。Windows H.264 接入 PeerConnection、真实双机观看待做。[Windows 日志](https://github.com/ForceMind/Linko/actions/runs/45346183965/job/138281692573) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45346183965/job/138281692207) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45346183974) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45346183956)

- [PR #399](https://github.com/ForceMind/Linko/pull/399)，`9ead297c1870f2da14dd58f84d7d41c9e30bb369`，构建 `2026.11.24-1053`（北京时间）。Windows 在 `127.0.0.1` 用仅提供 VP8 的工厂建立 UDP/DTLS 回环，两次连接均解出尺寸和亮度匹配的合成帧。关闭后停止收帧，重连时 ICE 凭据更新。Windows 和 macOS 均在应用 offer/answer 之前拒绝替换指纹、ICE 凭据或方向、增加媒体段及空描述。macOS 的 ScreenCaptureKit、VideoToolbox H.264 加密回环与 AppKit 显示、缩放及关闭清屏均通过。三端 Rust CI 与 Workspace Lab 通过。Windows H.264 的 WebRTC 接线和真实双机观看待验证。[Windows](https://github.com/ForceMind/Linko/actions/runs/45315589592/job/138181546929) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45315589592/job/138181547293) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45315589551) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45315589570)

- [PR #398](https://github.com/ForceMind/Linko/pull/398)，`0ec41060680b02219f4e816c254fe1c243efff52`，构建版本 `2026.11.24-0046`（北京时间）。用户授权后，Windows 临时 runner 安装与固定 Chromium 构建匹配的微软 SDK `10.0.28000.2270`，验签通过，安装返回 0，并核对 `10.0.28000.0` 下的头文件、链接库与资源编译器。Windows 编译并运行实际的 WebRTC VideoFrame 探针，确认 I420 尺寸及两个发生回绕的 RTP 值。macOS 的 offer 和 answer 均拒绝替换指纹、ICE 凭据或方向，以及额外媒体和空描述。正常回环通过加密 H.264 出帧、重连、窗口缩放、关闭、撤权重开和 100 次原生启停。三端 Rust CI 通过，Workspace Lab 同一提交重跑通过。正式 QUIC 信令接线和双机媒体验收待做。[Windows 作业](https://github.com/ForceMind/Linko/actions/runs/45220356795/job/137852604582) · [macOS 作业](https://github.com/ForceMind/Linko/actions/runs/45220356795/job/137852605213) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45220356825) · [Workspace Lab](https://github.com/ForceMind/Linko/actions/runs/45220356865)

- [PR #397](https://github.com/ForceMind/Linko/pull/397)，`ac5de0b45177e2b4188c16c929b75470efa7877b`。Windows、macOS 和 Linux 使用真实的双向证书认证 QUIC 回环，分别验证已授权的观看描述交换、描述截断、媒体参数替换、撤权、同一对证书重连后重放旧描述，以及未配对证书和错误 ALPN。重连后的新描述可正常接收，观看授权不授予输入。三端均运行了新增的两条回归。验证范围为测试专用 ALPN 和模拟媒体描述，正式 WebRTC 协商及真实双机验收待做。[Windows](https://github.com/ForceMind/Linko/actions/runs/45205847630/job/137801250723) · [macOS](https://github.com/ForceMind/Linko/actions/runs/45205847630/job/137801250674) · [Linux](https://github.com/ForceMind/Linko/actions/runs/45205847630/job/137801250769) · [Rust CI](https://github.com/ForceMind/Linko/actions/runs/45205847630)
