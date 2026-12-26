# AIXKOM 电商工具箱

Windows x64 桌面应用，使用 Rust、Tauri 和 React。此版本提供源码、依赖锁文件、构建脚本与离线测试，下载的源码压缩包需要在本机编译。

## v20261226.001605 · 脱敏源码

- 抖音发布工作台支持按账号管理店铺、挂车规则和排期，提供登录状态检查、素材预览、跨天续交与结果核对。
- 新增通知中心、发布历史与微信通知。请使用自己的独立浏览器配置，首次使用时自行设置粉丝档位、额度、账号授权与模型服务。
- 这份快照不附带个人数据或可执行安装包。请先在隔离环境中验证，避免使用真实账号测试发布。

## 主要功能

- 直播监控与录制。按可用清晰度选流，在相同分辨率下优先高帧率，实际画质取决于直播源。
- 录像剪辑。导入本地录像，转写字幕，按规则或 AI 筛选讲解，再按录像和商品整理导出的片段。
- 商品工具。处理图片、水印、调色和商品信息。

## Windows 开发环境

准备 Git、Python 3.12、Node.js 22 与 npm、Visual Studio 2022 C++ 编译工具和 Windows SDK、CMake、Ninja、WebView2 及 rustup。Rust 版本和编译目标由 `rust-toolchain.toml` 指定。建议使用较短的本地目录。

在 PowerShell 中克隆并检查下载内容。下载 ZIP 的用户可解压后在源码根目录从第三条命令开始。

```powershell
git -c core.autocrlf=false clone https://github.com/x2004chh/AIXKOM-Toolbox-Public.git
Set-Location AIXKOM-Toolbox-Public
python -B tools/verify_r2.py
cargo metadata --locked --no-deps --format-version 1
```

在 x64 Native Tools 环境下准备依赖并构建开发版。首次下载依赖需要联网。前端构建会更新 `source/ui_dist`，请在构建前运行上面的快照检查。

```powershell
cargo fetch --locked
cargo build --locked -p aixkom-record-policy --target-dir target
python -B tools/douyin_quality/test_highest.py --standalone target/x86_64-pc-windows-msvc/debug/aixkom_record_policy.dll
npm --prefix ui ci
npm --prefix ui run build
cargo build --locked -p aixkom-toolbox-rustdev
```

## 可选组件与数据

- 多媒体处理需要 FFmpeg 和 FFprobe。离线转写另需语音识别工作进程和兼容的 Whisper 模型。打包工具使用 `packaging/rust/release-pins.json` 核对组件，文件中只记录参考版本与摘要。开发版构建不包含完整发行环境。
- 直播录制辅助程序需要另行准备兼容的 LiveClip Studio 录制组件及其 Python 环境。调色功能需要 LightCraft。可选的 .NET 引擎使用 .NET 10 SDK。AI 选段需要用户自行配置模型服务。
- 未附带登录状态、账号列表、密钥、录像、字幕、个人规则包或本机配置。示例规则位于 `src-tauri/src/liveclip_host/menswear-v3.json`。只处理有权使用的素材，避免提交凭据和个人工作区。
- 第三方组件的版权及许可见 `THIRD_PARTY_NOTICES.txt`、`packaging/rust/THIRD_PARTY_NOTICES.txt` 和 `licenses/`。本次发布不另行授予品牌、商标或项目代码许可。
