# ADR-0016 麦克风的独立音频会话

状态为传输候选。麦克风发送和播放需两端各自显式同意，并分别核对精确证书。
系统音频、键鼠和其他数据的许可不能用于麦克风。

麦克风使用独立的 `peerglide-microphone/1` ALPN 和方向握手，沿用有界 PCM 帧、
丢包静音、停止和过期边界。系统音频保留既有 `peerglide-audio/1`。麦克风播放先限
一台来源，系统音频聚合的来源表不包含麦克风。两者都不记录音频内容。

本机发送方在对方认证且当次会话成立后才请求操作系统录音权限并打开设备。收到停止、
断线、过期、设备丢失或撤权时停止采集和播放。旧连接和缓冲不得恢复录音。Windows 与
macOS 采用普通用户公开录音接口。虚拟设备、原生插件和系统安装另行评审和授权。

传输测试用内存合成帧核对协议隔离、精确证书和方向。实际麦克风权限、系统提示、
断线恢复、音质与同源双端包由集中验收记录。

## 虚拟设备的系统边界

`labs/virtual-microphone` 仅在临时 runner 构建独立原型。Windows 用固定版本的
微软签名 WDK 编译 AVStream 采集端，禁止加载。Mac 在测试进程直接调用 HAL 插件，
核对输入流、格式、静音和停止。不注册设备，不上传驱动。无来源时只读出静音。

独立用户态宿主通过继承管道接收桌面工作器的音频。构建时固定宿主摘要，未配置
摘要的常规包不能启动宿主。每次同意后新建进程，先交换 PGM1、非零本机授权代次
和就绪回执 R。每帧携带相同代次和一个 PGA1 固定长度帧，序号从 1 递增，整数用
小端序。读取后仅回传序号。最多一帧在途、一帧排队，排队超过 25 毫秒丢弃，
500 毫秒未获回执终止。管道处理在回调外。停止时销毁进程，不复用旧管道。

独立候选通过 Windows AVStream filter 的私有 SET 或 Mac HAL 的设备属性写入。
写入仅接受固定大小的本机记录。每次安装需要独立随机 32 字节凭据，仅允许端点与
授权写入账户读取。Windows 使用受限 HKLM 软件项，Mac 使用插件内 root 所有的
私有资源与指定读取 ACL。缺失或全零时拒绝写入。代码不生成、不部署凭据。
凭据限定本机账户边界，不能防范同一授权账户内的恶意进程。安装与签名仍待另行批准。
独占写入绑定 filter 实例或 HAL 报告的非零调用进程，以及一次授权代次和连续序号。
队列上限四帧，25 毫秒过期，500 毫秒无写入释放占用。零序号关闭并清空。
Actions 分开编译真实写入宿主与合成数据宿主，后者在 macOS 调用 HAL 属性与
读取方法，在 Windows 调用与 AVStream 共用的队列。不安装或加载系统驱动。
用户态验证不能替代安装后系统客户端的录音验收。

虚拟麦克风原型研发已获批准，安装、签名和发布仍需单独授权。平台层
`virtual_microphone` 按授权会话分配独立的单写单读缓冲。沿用 48 kHz 双声道
16 位 PCM，每次写入 240 对采样，容量 1024 对。空间不足丢弃整帧，读取不足补静音。
停止或释放任一端使该缓冲永久失效。Actions 使用合成帧验证并发、分段读取、重连和
设备移除。桌面端的 `virtual_microphone` 工作器接收独立授权的麦克风播放会话和新的
队列写端，拒绝系统音频及发送方向，复用现有播放节拍和丢包处理。停止、断线或取消任务
时销毁会话与写端。此进程内缓冲尚未接入系统驱动，应用暂时不能选择虚拟设备。

macOS 的候选方案是独立 Core Audio Audio Server Plug-in。Apple 的公开接口可发布虚拟
设备，驱动包安装路径为 `/Library/Audio/Plug-Ins/HAL`。Windows 的候选方案是独立
WDM 虚拟音频端点，构建需要 WDK，目标设备需要受信任的驱动签名和安装同意。

虚拟麦克风使用独立输出选择和本机同意。设备仅从本机已授权的音频工作器读取有界
PCM 队列。实时回调只复制已就绪的帧或填静音。停止、撤权、断线及工作器退出时清空
当前会话队列，重新连接必须取得新的会话许可。验证覆盖并发读写、旧代次丢弃、缓冲
上限、静音和设备移除。系统验收另行核对签名、安装路径、实际音频客户端和卸载恢复。

- [Apple Audio Server Driver Plug-in](https://developer.apple.com/documentation/CoreAudio/creating-an-audio-server-driver-plug-in)
- [Microsoft SysVAD 接口与部署要求](https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/sysvad-virtual-audio-device-driver-sample/)
- [Microsoft 虚拟驱动签名要求](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/kernel-mode-code-signing-requirements--windows-vista-and-later-)
