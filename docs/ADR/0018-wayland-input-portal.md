# ADR-0018 Wayland 键鼠会话

状态为设计草稿。Wayland 键鼠收发已有候选实现，需在真实合成器验证。
接收端的物理输入自动接管待开发。Xorg 候选仅在本机 X11 会话开启。

## 发送侧

使用 XDG Desktop Portal 的 `InputCapture` 和 EIS。先确认本机已授权该次
输入会话，由合成器激活指针屏障。收到 `Activated` 后，Linko 还需完成既有
v5 输入租约的对端授权与本机提交检查。合成器的激活 ID 和 Linko 的连接、
租约及布局代次分别管理。回调只写有界状态，编码和发送由原工作器处理。

屏幕变化时以最新 `zone_set` 重建暴露边缘。收到撤销、`Deactivated`、
`Disabled`、关闭或失去 EIS 时立即停止转发，释放本机捕获。迟到的释放或激活
仅针对对应 ID，恢复先完成再允许下一次输入。默认不复用恢复令牌。

当前发送候选将每次命令绑定到一次本机授权与一个远程租约。合成器区域变化时结束
该命令，下一次显式启动从新的 `zone_set` 建立屏障。当前只发送与门户激活编号一致的
完整 EIS 帧，建立远程租约前收到离散输入会释放本机捕获。
触边后复核配对文件时继续监听门户。当前激活被撤销、会话关闭或布局失效时直接进入
恢复，不等待文件读取完成，也不发送取权请求。旧激活的释放不影响本次复核。

启用滚动且两端协商通过时，虚拟 EIS 设备的连续滚动按每 15 个逻辑像素一格
映射到 v5 双轴滚轮。这是候选换算值，待真机确认。每台设备分别保留两轴余量，
停止或取消清除对应轴，激活变化清空余量。同帧有离散滚轮时优先采用离散值。
毫米单位的连续滚动暂不换算。此处不增加协议字段或手势权限。

## 接收侧

使用 `RemoteDesktop` 仅申请所选键盘或指针，由操作系统确认并返回实际获准
的设备。设备已同意仍需 Linko 验证固定证书及本次输入租约。首选
`ConnectToEIS`，用合成器返回的区域处理绝对位置，保留当前注入账本和
停止后释放。屏幕图像、剪贴板、触摸屏及脚本权限各自独立，本候选只申请键鼠。

接收候选通过系统 liboeffis 请求 RemoteDesktop 指针和显式开启的键盘设备，使用 libei EIS
往返确认接收和清理。按钮和滚轮分别受 CLI 同意和合成器设备能力约束。保持一条
固定证书连接及一个 v5 租约。没有绝对指针区域、区域歧义、设备变化或系统撤权会结束
接收。正常结束时释放已提交的按钮和按键、停止滚轮和设备模拟，往返确认后发恢复回执。

若当前桌面缺少所需接口、区域数据或可证明的物理接管语义，保留该部分能力关闭。
同一桌面只运行一个输入所有者；Wayland 路径不通过 XWayland 重新打开捕获，
也不要求 root 或直接设备权限。软件依赖按锁文件和审计门槛单独核对。

### 物理接管信号

RemoteDesktop 的 EIS sender 提供注入和设备状态。通用空闲通知也没有向客户端报告
输入来源。KWin 的 `get_input_idle_notification` 选择忽略 idle inhibitor 的检测器，
其用户活动监听会收到 EIS 注入的按键。把 `resumed` 直接当成物理输入可能在本轮注入时
自行退役。接管候选需要合成器提供可区分来源的信号，再验证自有注入不触发、物理键鼠
能退役、断开信号监听时清理及旧代次不影响新租约。

## 验证顺序

先检查门户版本、许可拒绝、取消、父窗口及会话结束。测试不同合成器的 EIS
设备、区域变更、断线、会话关闭和已提交键／按钮释放。使用相同 Windows/macOS
候选测试 v5 配对和回落；实际 Linux 主动发送、接收及多屏接管以物理测试记录。

- [XDG InputCapture](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html)
- [XDG RemoteDesktop](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html)
- [XDG 窗口标识](https://flatpak.github.io/xdg-desktop-portal/docs/window-identifiers.html)
- [KWin 空闲通知](https://github.com/KDE/kwin/blob/ad9ba77376a0d81b0813a28bbeb9003040ef92b2/src/wayland/idlenotify_v1.cpp)
- [KWin 输入活动监听](https://github.com/KDE/kwin/blob/ad9ba77376a0d81b0813a28bbeb9003040ef92b2/src/input.cpp)
- [KWin EIS 输入分派](https://github.com/KDE/kwin/blob/ad9ba77376a0d81b0813a28bbeb9003040ef92b2/src/plugins/eis/eiscontext.cpp)
