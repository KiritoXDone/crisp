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
| 裁剪发布体（macOS / Windows / Linux，内置 `sync`） | 5.85 / 7.05 / 7.82 MiB |
| 冷空闲内存（`agent`，整棵进程树） | 2.25 MiB |
| 温空闲内存（`agent + ui`，25 s TTL） | 4.58 MiB |
| 连续 100 次截屏并冷却 60 s 后 | 2.36 MiB（+0.11 MiB） |
| 全屏（`5120 × 2880`）只读共享内存交接（P95） | 3.16 ms |
| 120 Hz 选区拖动重绘（CPU 帧耗时 P95） | 0.75 ms（0 帧超时） |
| 10 万条混合中英 + OCR 检索（P95） | 7.67 ms |

在 macOS（Apple M5 Pro）上测得；Linux ARM64 虚拟机数据与完整复现方法见 [docs/BENCHMARKS.md](docs/BENCHMARKS.md)，架构约束见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 功能

| 方面 | 能力 |
| --- | --- |
| 截屏 | 选区、窗口、单屏、全屏与延时截屏，通过只读共享内存零拷贝移交画面（`ScreenCaptureKit`、X11 MIT-SHM / wlroots layer-shell、Win32/DXGI）；支持 `recall` 直接重开最近 256 次截屏 |
| 标注 | 非破坏性矢量图层（箭头、形状、画笔、荧光笔、中文输入法文字、步骤编号、模糊/马赛克、裁剪、背景美化、水印），支持 `Shift` 1:1 / 15° 吸附与 `HEX` / `RGB` / `HSL` / `OKLCH` 取色 |
| 安全脱敏 | 本地 PII 敏感信息识别与不可逆**安全脱敏**，导出时压平遮盖区域像素、擦除原始 OCR 文本并重绘缩略图 |
| 置顶贴图 | 静息零顶栏、悬停淡入胶囊的无边框图片/文字/临时文件贴图，支持缩放、透明度、鼠标穿透、`Alt` 像素吸管、拖出与命名工作区 |
| 剪贴板 | Ditto 级多原生格式留存（SQLite WAL + BLAKE3，支持 macOS、Windows、Wayland `data-control` 与 X11），混合中英 + OCR 检索、`Cmd/Ctrl+1..9` 直贴、文件夹、标签、快捷片段、粘贴队列与本地规则 |
| 智能粘贴 | 基于剪贴板所有权令牌的终端路径投影，零全局键盘监听：终端自动附带 24 小时私有临时 PNG 路径，微信/飞书/浏览器等窗口严格仅贴图片 |
| 隐私与加密 | 独立遵守本地历史排除、云端/同步排除与密码管理器隐私标记，可选 `--vault` 落盘加密（`ChaCha20-Poly1305`） |
| 识图与翻译 | 离线原生 OCR 词框、二维码/条码、表格转 Markdown、LaTeX/SVG 公式，以及保留代码与路径的划屏/文本翻译（默认离线：Apple Translation / Bergamot / 词表，按需配置 HTTP 源） |
| 录屏与工坊 | 磁盘分条双向滚动长图（`≤ 128 MiB` 内存）、带实时画笔与 LZ4 无损裁剪的区域录屏（GIF / APNG / WebP / 可选硬件 MP4）、顶部暂存架缩略图、拼图、切图、多页 PDF 与批量 PNG 导出 |
| 界面 | Winc 风格悬浮双栏剪贴板、默认精简的截屏胶囊与设置开关，内置四套主题（**夜航**、**日光**、**宣纸**、**远山**）与中英文界面 |
| MCP 与同步 | 基于 stdio 的权限隔离 MCP 服务（`capture`、`history`、`ocr` 按会话显式授权）与按需启用的局域网优先加密同步（自动切换 Tailscale） |

**剪贴板历史**采用 Winc 悬浮双栏布局：左侧为视觉优先列表（`46×34` 真实缩略图与色块、按日分组，文件夹/标签/片段/队列统一收入 `分组 ⌄` 浮层），右侧直接呈现内容本身，行内文本处理严格由用户手动触发、不改动原记录。

**截屏工具栏**默认只展示 8 个高频标注工具与 6 个核心动作，与 `⋯` 菜单零重复；全部 13 种标注工具和扩展动作均可在设置页按需开关。

## 平台

| 平台 | 要求 | 安装包 |
| --- | --- | --- |
| macOS | macOS 14 及以上，Apple 芯片 | 磁盘映像（`.dmg`）、便携 `.tar.gz`、Homebrew |
| Linux | x86_64 或 ARM64，glibc 2.35 及以上（Ubuntu 22.04 LTS 及以上），X11 或 Wayland | `.deb`、`.rpm`、AppImage、`.tar.gz` |
| Windows | Windows 10 / 11，x86_64 或 ARM64 | 安装程序（`.exe`）、便携 ZIP、winget、Scoop |

安装包与校验和见 [GitHub Releases](https://github.com/KiritoXDone/crisp/releases)，也可访问[官网](https://kiritoxdone.github.io/crisp/)或查看 [CHANGELOG.md](CHANGELOG.md)。各平台打包说明见 [`release/macos`](release/macos/README.md)、[`release/linux`](release/linux/README.md) 与 [`release/windows`](release/windows/README.md)。

在 macOS 上双击 `Crisp.app` 即可在菜单栏启动常驻代理并注册全局快捷键（**Cmd+Option+A** 选区截屏、**Cmd+Option+S** 单屏截屏、**Cmd+Option+V** 剪贴板历史）；再次打开应用会唤起剪贴板历史。

Linux 的 AppImage 内置 `libsqlite3.so.0`，从桌面启动会直接打开 Crisp 窗口。使用截屏和剪贴板历史前，请先用 `agent` 参数运行 AppImage，启动常驻代理。

## 命令行

```sh
crisp agent                               # 启动无头常驻代理（加 --tray 启用菜单栏图标）
crisp capture --live                      # 交互式选区截屏（--mode monitor|all|delay-ms N）
crisp recall                              # 重开最近一次截屏继续编辑（recall 1 为上一次）
crisp history                             # 打开剪贴板历史
crisp clip search 截图 --limit 10          # 混合中英 + OCR 历史搜索
crisp clip paste 42                       # 恢复原生格式到剪贴板（--plain 仅纯文本）
crisp pin input.png                       # 打开置顶贴图（--text "..." 或 --file report.pdf）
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

默认启用 `vision` 与 `media` 特性；传入 `--features sync` 启用加密局域网 / Tailscale 同步，`--features hardware-mp4` 启用 macOS 硬件 H.264/HEVC MP4 编码，`--no-default-features` 构建最小核心。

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
| `crisp-ui` | 纯 CPU 渲染 CPUI 宿主、截屏浮层、贴图、双栏剪贴板、暂存架、拼图与设置 |
| `crisp-vision` | 原生 OCR、二维码/条码、PII 识别、表格转 Markdown、LaTeX 公式与翻译适配 |
| `crisp-media` | 实时录屏、实时画笔、LZ4 磁盘缓冲与无损裁剪、GIF/APNG/WebP 与可选硬件 MP4 |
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
