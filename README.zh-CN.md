<p align="center">
  <img src="./release/linux/crisp.svg" alt="Crisp" width="128" />
</p>

<h1 align="center">Crisp</h1>

<p align="center">
  更轻、更快、更顺手的原生截屏与剪贴板管理器。
</p>

<p align="center">
  <a href="./README.md">English</a> | 简体中文
</p>

<p align="center">
  <a href="https://kiritoxdone.github.io/crisp/"><img alt="Website" src="https://img.shields.io/badge/Website-Crisp-black" /></a>
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue" /></a>
  <a href="https://github.com/DEEIX-AI/cpui"><img alt="Built with CPUI" src="https://img.shields.io/badge/Built%20with-CPUI-6e40c9" /></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-b7410e" />
  <img alt="Platforms" src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Linux%20%7C%20Windows-555" />
</p>

## 概述

Crisp 是以 Rust 和纯 CPU 即时渲染界面库 [CPUI](https://github.com/DEEIX-AI/cpui) 构建的跨平台原生截屏与剪贴板管理器——零 GPU 上下文、零 WebView。

**Crisp** 对应 **C**PUI · **R**ust · **I**nstant · **S**nip & **P**aste。

单一裁剪可执行文件（`≤ 8 MiB`）集齐常驻代理、按需启停的交互界面、命令行、MCP 适配器与短期工作进程。截图或窗口关闭后，界面进程在短暂温驻留后自动退出，把内存真实归还操作系统。

| 指标 | 结果 |
| --- | ---: |
| 去除调试符号的 macOS 可执行文件（默认功能） | 6.22 MiB |
| 冷空闲，仅代理（物理足迹 / RSS） | 2.25 / 9.67 MiB |
| 温空闲，代理和界面（物理足迹 / RSS） | 4.53 / 19.09 MiB |
| 连续截屏 100 次并冷却 60 秒后（物理足迹 / RSS） | 2.33 / 8.13 MiB（物理足迹增加 0.08 MiB） |
| 5120 × 2880 画面共享内存交接（P95） | 3.70 ms |
| 120 Hz 选区拖动重绘（CPU 帧耗时 P95） | 0.87 ms（0 帧超时） |
| 10 万条记录中最慢一组检索的 P95（热连接 / 重新打开数据库） | 14.16 / 10.66 ms |

在 Apple M5 Pro（15 核，24 GiB，macOS 27.3 arm64）上使用默认功能的 release 构建和合成 5K 画面测得。内存统计覆盖关闭托盘时的全部进程，检索包括前 50 条预览、OCR 命中和记录总数。详见[基准测试与 Linux ARM64 虚拟机结果](docs/BENCHMARKS.md)和[架构说明](docs/ARCHITECTURE.md)。

## 功能

查看[三平台逐项可用性](docs/FEATURES.zh-CN.md)，了解 macOS、Windows、Linux X11 和 Wayland 的实际入口、权限、可选组件及限制。

| 方面 | 能力 |
| --- | --- |
| 截屏 | 选区、窗口范围、主屏、各屏独立截取和延时截图。通过只读共享内存移交 sRGB 画面。使用 ScreenCaptureKit、Windows GDI、X11 MIT-SHM 或兼容的 Wayland 抓屏协议。可用 `recall` 重开最近 256 次截图 |
| 标注 | 非破坏性矢量图层（箭头、形状、画笔、荧光笔、中文输入法文字、步骤编号、模糊/马赛克、裁剪、背景美化、水印），支持 `Shift` 1:1 / 15° 吸附与 `HEX` / `RGB` / `HSL` / `OKLCH` 取色 |
| 安全脱敏 | 本地 PII 敏感信息识别与不可逆**安全脱敏**，导出时压平遮盖区域像素、擦除原始 OCR 文本并重绘缩略图 |
| 置顶贴图 | 静息零顶栏、悬停淡入胶囊的无边框图片/文字/临时文件贴图，支持缩放、透明度、鼠标穿透、`Alt` 像素吸管、拖出与命名工作区 |
| 剪贴板 | Ditto 级多原生格式留存（SQLite WAL + BLAKE3，支持 macOS、Windows、Wayland `data-control` 与 X11），混合中英 + OCR 检索、`Cmd/Ctrl+1..9` 快速复制、文件夹、标签、快捷片段、粘贴队列与本地规则 |
| 智能粘贴 | 基于剪贴板所有权令牌的终端路径投影，零全局键盘监听：终端自动附带 24 小时私有临时 PNG 路径，微信/飞书/浏览器等窗口严格仅贴图片 |
| 隐私与加密 | 独立遵守本地历史排除、云端/同步排除与密码管理器隐私标记，可选 `--vault` 落盘加密（`ChaCha20-Poly1305`） |
| 识图与翻译 | 三平台内置离线二维码识别。优先使用系统 OCR。Linux 或 Windows 缺少识别引擎时，首次识别会询问是否安装 PP-OCRv5，装好后继续本次操作。首次翻译推荐 B 站免费翻译，确认后仅发送待译文字，截图留在本机。也可选「始终离线」。缺少本地语言包时，按需安装 [Bergamot 翻译模型](tools/vision-pack/README.md)（英译中约 35.0 MiB，中译英约 47.6 MiB）。取消后仍保持离线。可在「设置 → 识别与翻译」管理模型和服务。支持表格转 Markdown、文字公式转 LaTeX/SVG。 |
| 开机自启 | 在常规设置中开启，登录后在后台启动。默认关闭，支持 macOS、Windows、Linux。 |
| 录屏与工坊 | 磁盘分条双向滚动长图（`≤ 128 MiB` 内存）、带实时画笔与 LZ4 无损裁剪的区域录屏（GIF / APNG / WebP / 可选 MP4 和系统音频）、顶部暂存架缩略图、拼图、切图、多页 PDF 与批量 PNG 导出 |
| 界面 | Winc 风格剪贴板与设置、可自定义的截图工具栏和分组快捷键，内置四套主题（**夜航**、**日光**、**宣纸**、**远山**）与中英文界面 |
| MCP 与同步 | 基于 stdio 的权限隔离 MCP 服务（`capture`、`history`、`ocr` 按会话显式授权）与按需启用的局域网优先加密同步（自动切换 Tailscale） |

**剪贴板历史**打开后就是一列自动更新的记录，可以直接输入关键词搜索。单击选中，双击复制完整原文并保留窗口。按 **Enter** 复制，写入成功后关窗。到目标应用后自行粘贴。

右键点击记录可查看更多操作。列表获得焦点后，按**空格键**预览，按 **Esc** 返回。窗口够宽时可并排浏览列表与预览。手动处理文本会保留原文，即使预览被截短也会复制完整结果。

左侧六个图标可直接切换全部、图片、文本、收藏、快捷片段和粘贴队列。点搜索框左边的按钮展开侧栏，查看名称、数量、文件夹和标签。按 `Cmd+,` 或 `Ctrl+,` 打开设置，在「剪贴板」中切换「记录剪贴板内容」。

在剪贴板窗口按 `Cmd+L` 或 `Ctrl+L` 打开启动器，再点四个快捷入口下方的时钟图标，查看本机历史中最近的 6 张截图。点缩略图继续编辑，按 Esc 逐级返回启动器和剪贴板。

**截图工具栏**默认显示 8 个标注工具和 6 个操作。可在设置中排序，也可逐项选择外放、放入「⋯」或隐藏。隐藏的功能仍可绑定快捷键。在 macOS 上按 **Cmd+S**，在 Windows 和 Linux 上按 **Ctrl+S**，即可打开「保存 PNG」系统对话框。取消或选到同名文件时会保留选区和标注。

下载并打开[桌面交互设计稿](docs/design/crisp.html)，可用示例数据试用单行列表、分栏预览和设置。操作说明见[设计稿指南](docs/design/README.md)。

## 平台

| 平台 | 要求 | 安装包 |
| --- | --- | --- |
| macOS | macOS 14 及以上，Apple 芯片 | 磁盘映像（`.dmg`）、便携 `.tar.gz`、Homebrew |
| Linux | x86_64 或 ARM64，glibc 2.35 及以上（Ubuntu 22.04 LTS 及以上），X11 或 Wayland | `.deb`、`.rpm`、AppImage、`.tar.gz` |
| Windows | Windows 10 / 11，x86_64 或 ARM64 | 安装程序（`.exe`）、便携 ZIP、winget、Scoop |

安装包与校验和见 [GitHub Releases](https://github.com/KiritoXDone/crisp/releases)，也可访问[官网](https://kiritoxdone.github.io/crisp/)或查看 [CHANGELOG.md](CHANGELOG.md)。各平台打包说明见 [`release/macos`](release/macos/README.md)、[`release/linux`](release/linux/README.md) 与 [`release/windows`](release/windows/README.md)。

在 macOS 上首次双击 `Crisp.app`，可按引导检查权限，选择是否开启截图、剪贴板监听和全局快捷键。完成或跳过引导后进入剪贴板。以后打开 Crisp 会直接显示剪贴板，按 **Cmd+L** 打开启动器，点时钟图标可查看并重新编辑最近的截图。启用后，默认用 **Cmd+Option+A** 选区截屏、**Cmd+Option+S** 单屏截屏、**Cmd+Option+V** 查看剪贴板历史。

Linux 的 AppImage 内置 SQLite 和 X11 键盘库，从桌面启动会直接打开 Crisp 窗口。如需仅在后台运行，可添加 `agent` 参数。

## 命令行

```sh
crisp ui                                  # 打开应用，必要时启动代理
crisp agent                               # 启动无头常驻代理（加 --tray 启用菜单栏图标）
crisp capture --live                      # 交互式选区截屏（--mode monitor|all|delay-ms N）
crisp recall                              # 重开最近一次截屏继续编辑（recall 1 为上一次）
crisp history                             # 打开剪贴板历史
crisp clip search 截图 --limit 10          # 混合中英 + OCR 历史搜索
crisp clip paste 42                       # 恢复原生格式到剪贴板（--plain 仅纯文本）
crisp pin input.png                       # 打开置顶贴图（--text "..." 或 --file report.pdf）
crisp qr input.png                        # 独立识别二维码，无需 OCR
crisp models status                       # 查看可选模型状态，不触发下载
crisp autostart status                    # 查看当前用户的登录自启状态
crisp ocr input.png                       # 离线 OCR、条码、PII 与表格提取（JSON）
crisp translate --live                    # 框选屏幕文本实时翻译（保留代码与路径）
crisp status                              # 查看常驻代理/UI 状态、租约与最近交接耗时
crisp shutdown                            # 优雅关闭代理及全部子进程
```

无参数运行 `crisp` 会启动代理或激活已有实例。数据隔离、`--vault` 加密库、剪贴板规则、暂存架/拼图/PDF、MCP、离线翻译包、长图/录屏与加密同步的完整用法见 [命令行参考文档](docs/CLI.md)。

## 从源代码构建

需要 Rust 1.89 或更新版本（`edition = "2024"`）；macOS 默认启用 `vision` 构建还需 Swift 与 macOS 26+ SDK。

```sh
cargo build --release
./target/release/crisp agent
```

默认启用 `vision` 与 `media`。添加 `--features sync` 启用加密同步，使用 `--no-default-features` 构建最小核心。

在「设置 → 截图与标注 → 自动吸附」中选择「智能」（默认）、「仅窗口」或「关闭」。智能模式直接从截图识别卡片和面板边界，系统提供窗口和控件位置时也会使用。按 `Tab` 向外切换层级，`Shift+Tab` 向内切换，单击确认。`U` 只切换本次截图的吸附状态。随时可以直接拖动框选。

macOS 截图需要屏幕录制权限。辅助功能只用于增强其他应用的控件识别，可在「设置 → 权限与诊断」中按需授权。部分 Wayland 桌面不提供窗口位置，此时「仅窗口」模式仍可手动框选。长截图由你滚动页面，Crisp 按实际移动的距离拼接。

录屏默认静音。选中可用的 MP4 格式后，可点扬声器图标录制系统声音。Crisp 不申请麦克风权限。macOS 安装包已启用 `hardware-mp4`，Windows 可在编译时开启同一选项。Linux 可通过 `linux-ffmpeg` 启用外部 H.264 软件编码。Windows 和 Linux 标准安装包提供 GIF、WebP 和 APNG。详见[录屏环境要求](docs/CLI.md#scrolling-capture-live-recording--animation--video-exports)与[桌面回归测试](tools/desktop/README.md)。

## 开发

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
node --test tools/vscode/extension.test.js
python3 -B -u tools/benchmarks/suite.py
```

Crisp 由原生常驻 `agent`、按需启停的纯 CPU `ui` 进程（`CPUI` + `winit`）以及短期 `vision` / `media` / `sync` 工作进程协同工作，可回推上游的渲染补丁位于 [`patches/`](patches/README.md)。

代码按 crate 分层：

| crate | 职责 |
| --- | --- |
| `crisp-core` | ID、格式、几何、隐私策略、生命周期配置与平台 `Availability` |
| `crisp-ipc` | 版本化 `postcard` 帧协议、私有 Socket / Named Pipe 与只读共享内存租约 |
| `crisp-platform` | 跨平台 OS 抽象及 macOS / Windows / X11 / Wayland 原生后端 |
| `crisp-history` | SQLite WAL、BLAKE3 内容寻址存储、混合中英 FTS5 检索、保留策略与 `ChaCha20-Poly1305` 加密库 |
| `crisp-clipboard` | 多格式剪贴板引擎、所有权令牌、隐私规则与终端智能路径投影 |
| `crisp-capture` | 截屏会话、窗口候选排序与磁盘分条滚动长图拼接 |
| `crisp-document` | 非破坏性 `AnnotationDocument`、`256×256` BGRA 瓦片 LRU 与安全脱敏导出 |
| `crisp-ui` | 纯 CPU 渲染 CPUI 宿主、截屏浮层、贴图、剪贴板历史、暂存架、拼图与设置 |
| `crisp-vision` | 原生 OCR、二维码/条码、PII 识别、表格转 Markdown、LaTeX 公式与翻译适配 |
| `crisp-media` | 实时录屏、实时画笔、LZ4 磁盘缓冲与无损裁剪、GIF/APNG/WebP 与可选 MP4 和系统音频 |
| `crisp-sync` | 可选配对设备加密局域网 / Tailscale 剪贴板同步（`--features sync`） |
| `crisp` | 单一多角色可执行文件入口（分发 `agent` / `ui` / `worker` / CLI / MCP） |

## 相关链接

- [官网](https://kiritoxdone.github.io/crisp/)
- [命令行参考](docs/CLI.md)
- [架构设计规范](docs/ARCHITECTURE.md)
- [发布级性能基准](docs/BENCHMARKS.md)
- [CPUI](https://github.com/DEEIX-AI/cpui)
- [Winc](https://github.com/DEEIX-AI/Winc)
- [Rust](https://www.rust-lang.org)

## 许可证

Crisp 以 [GNU General Public License v3.0 or later](LICENSE)（`GPL-3.0-or-later`）授权。
