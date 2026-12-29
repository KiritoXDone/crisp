<p align="center">
  <img src="./release/linux/crisp.svg" alt="Crisp" width="128" />
</p>

<h1 align="center">Crisp</h1>

<p align="center">
  <strong>C</strong>PUI · <strong>R</strong>ust · <strong>I</strong>nstant · <strong>S</strong>nip &amp; <strong>P</strong>aste
</p>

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

Crisp 是使用 Rust 与纯 CPU 即时渲染界面库 [CPUI](https://github.com/DEEIX-AI/cpui) 构建的跨平台原生截屏与剪贴板管理器——零 GPU 上下文、零 WebView。单一裁剪可执行文件（`≤ 8 MiB`）集成了常驻代理（`agent`）、按需启停的交互界面（`ui`）、命令行客户端、权限隔离的 MCP 适配器与短期工作进程（`worker`）。截图或窗口关闭后，界面进程在短暂温驻留后自动退出，将内存真实归还操作系统，杜绝后台常驻内存持续膨胀。

**Crisp** 的五个字母代表：

- **C — CPUI**：基于纯 CPU 即时渲染 UI 框架 CPUI，零 GPU 上下文、零 WebView 负担。
- **R — Rust**：原生 Rust 多角色进程架构（`agent` / `ui` / `worker`），单文件 `≤ 8 MiB`、全进程树真实内存回收。
- **I — Instant**：只读共享内存零拷贝交接、5K 120 Hz 局部脏区重绘，截屏与中英检索毫秒级直出。
- **S — Snip**：5K 选区 / 窗口 / 多屏截屏、双向滚动长图、录屏、无损矢量标注、离线 OCR 与不可逆隐私脱敏。
- **P — Paste**：全格式剪贴板历史、混合中英检索、基于所有权的终端智能路径粘贴与悬停显隐置顶贴图。

### 发布构建

[CI 运行 52474789247](https://github.com/KiritoXDone/crisp/actions/runs/52474789247) 在提交 `514823a` 上测量了发布构建中裁剪后的可执行文件。三个平台均内置 `--features sync` 且符合 **8 MiB** 的体积上限。同步默认关闭，需手动启用。

| 平台与打包指南 | 发布归档 | 可执行文件体积 |
| --- | --- | ---: |
| [macOS arm64](release/macos/README.md) | `Crisp-macos-arm64.tar.gz` | 5.85 MiB（临时签名后 5.87 MiB） |
| [Windows x86_64](release/windows/README.md) | `crisp-windows-x86_64.zip` | 7.05 MiB |
| [Windows arm64](release/windows/README.md) | `crisp-windows-arm64.zip` | ≤ 8 MiB（CI 门禁校验） |
| [Linux x86_64](release/linux/README.md) | `crisp-linux-x86_64.tar.gz` | 7.82 MiB |
| [Linux aarch64](release/linux/README.md) | `crisp-linux-aarch64.tar.gz` | ≤ 8 MiB（CI 门禁校验） |

### macOS 基准测试

以下合成基准在 Apple M5 Pro（Mac17,9，24 GiB，macOS 27.3）上单独测得。测试使用默认启用 `vision` 和 `media` 的发布构建，启用完整 LTO、体积优化和符号裁剪。空闲内存统计覆盖整个存活进程树。

| 指标 | 实测结果 | 预算门禁 |
| --- | ---: | ---: |
| 冷空闲内存（仅 `agent`，`phys_footprint` / RSS） | 2.25 MiB / 9.53 MiB | ≤ 12 MiB |
| 温空闲内存（`agent + ui`，25 s TTL，`phys_footprint` / RSS） | 4.58 MiB / 19.02 MiB | ≤ 28 MiB |
| 连续 100 次截屏并冷却 60 s 后（`phys_footprint` / RSS） | 2.36 MiB / 9.91 MiB（占用增长 0.11 MiB） | ≤ 16 MiB（增长 ≤ 4 MiB） |
| 5K（`5120 × 2880`）共享内存交接耗时（P95） | 3.16 ms | ≤ 8 ms |
| 5K 离屏拖动选区（60 / 120 Hz，CPU 帧耗时 P95） | 0.75 ms（0 帧超时，全量重绘 0/120） | ≤ 12 / 6 ms |
| 10 万条混合中英 + OCR 检索（最慢热 / 冷查询 P95） | 7.67 ms / 7.64 ms | ≤ 25 ms |
| `5120 × 28000` 滚动长图拼接峰值（独立进程 `phys_footprint` / RSS） | 58.17 MiB / 58.72 MiB（0 像素误差） | ≤ 128 MiB |

[基准报告](docs/BENCHMARKS.md) 另收录了 Linux ARM64 虚拟机的测试结果。Windows 和 Linux x86_64 均已通过 CI 构建和测试，两个平台的真实桌面冒烟测试仍在进行。进程模型、隐私约束与发布预算见[架构指南](docs/ARCHITECTURE.md)。

## 功能

**[v0.1.0 体验亮点](CHANGELOG.md#interface-and-desktop-polish)**

- **Winc 悬浮双栏剪贴板历史**将视觉优先列表（`46×34` 真实缩略图/色块、按日分组、`分组 ⌄` 浮层）与内容优先预览区并排呈现，彻底取消右侧三级 Tab；行内文本处理严格手动触发、绝不改动原记录。
- **顶部暂存架**展示真实图片缩略图（含非 Vault 模式下的 Windows/Linux `CF_DIB`/`DIBV5`/`BMP` 剪贴板图片），支持直接拖出与拼图。
- **精简截屏胶囊工具栏**默认仅展示 8 个高频核心工具 + 6 个核心动作（共 14 键、与 `⋯` 菜单零重复），可在设置页自由开关全部 13 种标注工具与 6 项扩展动作。

| 方面 | 能力 |
| --- | --- |
| 截屏 | 选区、窗口、单屏、全屏与延时截屏，通过只读共享内存移交像素（macOS `ScreenCaptureKit`、Linux X11 MIT-SHM / wlroots layer-shell、Windows Win32/DXGI）；支持 `recall` 直接重开最近 256 次截屏继续编辑，无需重新抓屏 |
| 标注与脱敏 | 非破坏性矢量图层（箭头、形状、自由画笔、荧光笔、支持中文输入法的文字、步骤编号、模糊/马赛克、裁剪、背景美化、水印），支持 `Shift` 1:1 等比 / 15° 角度吸附、选区双击直出、四格式取色（`HEX` / `RGB` / `HSL` / `OKLCH`）、全屏白板（`draw`），以及带本地 PII 自动识别的不可逆**安全脱敏**（导出时压平像素、擦除原始 OCR 文本并重绘缩略图） |
| 置顶贴图 | 静息零顶栏、悬停淡入胶囊控制的无边框图片/文字/临时文件贴图，支持滚轮与快捷键缩放/透明度（`+`/`-`/`0`、`[`/`]`、`Cmd/Ctrl+S`、`Esc`）、按住 `Alt` 像素吸管取色、鼠标穿透、文件拖出及命名贴图工作区（`save` / `restore`） |
| 剪贴板与历史 | Ditto 级多原生格式留存（SQLite WAL + BLAKE3 内容寻址，原生支持 macOS `NSPasteboard`、Windows Win32、Linux 原生 Wayland `ext-data-control`/`zwlr-data-control` 与 X11 `XFixes`）；混合中英单/双字 + 分词 FTS5 与 OCR 词框检索；`Cmd/Ctrl+1..9` 编号直贴、多级文件夹、标签、快捷片段、顺序粘贴队列、格式检查器、来源时间线、11 种文本转换与本地自动化规则 |
| 终端智能粘贴 | 基于剪贴板所有权令牌的前台安全投影，零全局键盘监听：识别到终端（Ghostty / iTerm2 / Terminal / Windows Terminal / Alacritty / Kitty / WezTerm / Claude Code / Codex 等）时附带 24 小时私有临时 PNG 路径，微信/飞书/Slack/浏览器等聊天与未知窗口严格仅投影图片；配套轻量 [VS Code / Cursor 扩展](tools/vscode) |
| 隐私与加密库 | 独立遵守本地历史排除、云端/同步排除、隐私/瞬态标记（macOS `org.nspasteboard.*`、Windows 排除格式、Linux `x-kde-passwordManagerHint`）与密码管理器黑名单；可选 `--vault` 模式使用 `ChaCha20-Poly1305` 加密存储数据库快照与数据块 |
| 识图与翻译 | 离线视觉工作进程支持原生 OCR 词框识别（macOS Apple Vision、Windows 原生 `Windows.Media.Ocr`、Linux/Windows 可选 `BLAKE3` 校验外置 OCR/条码扩展包）、二维码/条码识别、PII 敏感信息检测、表格转 Markdown、LaTeX/SVG 数学公式渲染，以及保留代码结构的划屏/文本翻译（默认离线：Apple Translation、可选 Bergamot 离线包、内置词汇表；按需启用 Ollama / OpenAI 兼容接口 / DeepL） |
| 长图、录屏与工坊 | 磁盘分条双向滚动长图拼接（`≤ 128 MiB` 内存）、带实时画笔与 LZ4 无损时间轴裁剪的区域录屏（导出 GIF / APNG / WebP，macOS 可选硬件 H.264/HEVC MP4）、顶部暂存架、拼图工坊（横向/纵向/网格/Bento）、图片切分、多页 PDF 与批量 PNG 导出 |
| 界面与主题 | 纯 CPU 渲染的 Winc 风格界面与 `cpui-icons` 矢量图标，内置四套主题（**夜航 Night Flight**、**日光 Daylight**、**宣纸 Rice Paper**、**远山 Distant Hills** 及跟随系统），完整支持简体中文与英文界面及自定义工具栏 |
| MCP 与同步 | 基于 stdio 的权限隔离 MCP 服务（默认仅开放 `crisp_status`，`capture` / `history` / `ocr` 需按会话显式授权）与按需启用的加密剪贴板同步，优先局域网直连，连接失败时切换至 Tailscale |

## 平台支持

| 平台 | 运行与构建环境 | 安装包与打包方式 |
| --- | --- | --- |
| macOS | macOS 14+ 运行时（源码默认构建需 macOS 26+ SDK 与 Swift），Apple Silicon | 拖入 Applications 的 `.dmg` 安装镜像（`release/macos/build_dmg.sh`）、临时签名的 `Crisp.app`（`release/macos/build_app.sh`）、便携 `.tar.gz`、Homebrew Cask |
| Linux | x86_64 或 ARM64，glibc（Ubuntu 24.04+），X11 或 Wayland | Debian/Ubuntu `.deb`（`release/linux/build_deb.sh`）、Fedora/RHEL/openSUSE `.rpm`（`release/linux/build_rpm.sh`）、免安装 `.AppImage`（`release/linux/build_appimage.sh`）、便携 `.tar.gz` |
| Windows | Windows 10/11 x86_64 或 ARM64，MSVC 工具链与 Windows SDK | 无 UAC 单用户 Inno Setup 安装器（`Crisp-Setup-{x86_64,arm64}.exe`，`release/windows/build_installer.ps1`）、便携 `.zip`（`release/windows/build_zip.ps1`）、Scoop 与 winget 清单 |

各版变更见[更新日志](CHANGELOG.md)，已发布的原生安装包、便携压缩包与 `SHA256SUMS.txt` 见 [GitHub Releases](https://github.com/KiritoXDone/crisp/releases)。

### macOS 应用与菜单栏托盘

在 Finder 中双击 `Crisp.app` 即可启动带菜单栏图标与全局快捷键的常驻代理；再次打开应用会唤起剪贴板历史窗口。从终端构建并启动签名应用（默认使用临时签名）：

```sh
release/macos/build_app.sh
codesign --verify --deep --strict target/release/Crisp.app
open target/release/Crisp.app
```

从命令行直接运行 `crisp agent` 或未打包的 `crisp` 会以无头模式启动；传入 `crisp agent --tray` 可启用菜单栏托盘。已运行的无头代理可打开历史窗口但仍保持无头状态，切换模式请先运行 `crisp shutdown` 再打开 `Crisp.app`。设置 `CRISP_RUNTIME_DIR` 时即使在应用包内也不会自动启动托盘。

菜单栏默认注册全局快捷键：**Cmd+Option+A**（选区截屏）、**Cmd+Option+S**（主屏截屏）与 **Cmd+Option+V**（剪贴板历史）。实时截屏需授予「屏幕录制」权限，可通过菜单栏 **Settings & Permissions... → Open Privacy Settings** 或启动器中的 **Grant Screen Recording...** 一键跳转，返回后 Crisp 会自动复检权限。

## 命令行

在一个终端启动常驻代理（或直接打开 `Crisp.app`），随后在共享相同 `PATH` 与运行目录的终端中调用客户端命令：

```sh
crisp agent                               # 启动无头常驻代理（UI 温驻留默认 25 秒）
crisp ui                                  # 打开独立 CPUI 启动中心
crisp capture --live                      # 交互式选区截屏（或 --mode monitor|all|delay-ms N）
crisp recall                              # 重新打开最近一次截屏编辑（recall 1 为上一次）
crisp history                             # 打开剪贴板历史工作台
crisp clip search 截图 --limit 10          # 混合中英 + OCR 历史搜索
crisp clip paste 42                       # 恢复原生格式到剪贴板（加 --plain 仅还原纯文本）
crisp pin input.png                       # 打开置顶贴图（或 --text "..." / --file report.pdf）
crisp ocr input.png                       # 离线 OCR、条码、敏感字段与表格提取（输出 JSON）
crisp translate --live                    # 框选屏幕文本实时翻译（保留代码与路径）
crisp prefs --theme dark --cards          # 配置外观偏好（system|light|dark、--cards|--list、--hide-tool）
crisp status                              # 查看 agent/UI 进程号、租约计数与最近一次交接耗时
crisp shutdown                            # 优雅关闭代理及全部子进程
```

无参数运行 `crisp` 会启动代理或激活已有实例。可用 `crisp ping` 检测连通性，`crisp pressure` 触发内存压力回收演练，并通过 `crisp agent --warm-idle-ms 350` 或 `CRISP_WARM_IDLE_MS` 调整温驻留时长。

<details>
<summary>数据目录、隔离实例与加密历史库（--vault）</summary>

- **数据目录**：默认位于 macOS `~/Library/Application Support/Crisp`、Windows `%LOCALAPPDATA%\Crisp`、Linux `$XDG_DATA_HOME/crisp` 或 `~/.local/share/crisp`，可通过 `--data-dir PATH` 或 `CRISP_DATA_DIR` 覆盖（命令行参数优先）。
- **关闭剪贴板监听**：使用 `crisp agent --no-clipboard` 或 `CRISP_NO_CLIPBOARD=1`。
- **独立隔离运行目录**：设置 `CRISP_RUNTIME_DIR` 创建私有通信端点（Unix 下请使用较短、当前用户所有且权限为 `0700` 的目录；Windows 下用于命名当前用户独占的 Named Pipe）。未单独指定数据目录时默认存于 `$CRISP_RUNTIME_DIR/data`，且隔离实例默认关闭系统剪贴板访问。macOS 还可通过 `CRISP_PASTEBOARD_NAME` 指定私有命名剪贴板。
- **加密历史库（`--vault`）**：启动代理时传入 `--vault`，并二选一设置 `CRISP_VAULT_PASSPHRASE_FILE` 或 `CRISP_VAULT_PASSPHRASE`（非空 UTF-8 口令，自动去除末尾换行）：

```sh
CRISP_VAULT_PASSPHRASE_FILE="$HOME/.config/crisp/vault-key" crisp agent --vault
```

Vault 模式会在独立的 `vault` 目录中加密存储数据库快照与数据块，不提供自动迁移或口令找回，且不生成落盘历史缩略图。手动保存的图片、临时粘贴路径、外观偏好、同步身份与已配对设备保存在 vault 之外。

</details>

<details>
<summary>截屏、回溯、贴图、白板与外观偏好</summary>

```sh
crisp capture --live
crisp capture --live --mode monitor
crisp capture --live --mode all
crisp capture --live --mode delay-ms 1500
crisp capture --file input.png --action save   # copy | path | save | pin | ocr
crisp recall                                   # 偏移量 0..255
crisp recall 1
crisp ocr input.png
crisp pin input.png
crisp pin --file report.pdf
crisp pin --text "Remember this"
crisp pin --close 42
crisp pin workspace save desk
crisp pin workspace list
crisp pin workspace restore desk
crisp draw
crisp draw close
crisp settings
crisp prefs
crisp prefs --theme dark --cards --hide-tool pen --hide-tool blur
crisp prefs --theme system --list
```

- `capture --file` 不读取屏幕，直接将已有 PNG 送入同一套导出协议（`copy` / `path` / `save` / `pin` / `ocr`）；无参数 `crisp capture` 会运行针对无头 `ui --managed` 的 `5120 × 2880` BGRA8 合成传输探针。
- `recall [OFFSET]` 重新打开历史中的 PNG 截屏（`0..255`），自动跳过已过期条目、普通剪贴图片与独立贴图，且不改写历史记录。
- 存在打开的置顶贴图时 UI 进程保持存活；文件卡片（`pin --file`）不入历史与工作区，关闭时不会影响源文件。
- 外观配置持久化在 `ui_prefs.json` 中，读写偏好不会拉起 UI 或打开 SQLite；通过 `crisp settings` 可在四套主题（**夜航 / 日光 / 宣纸 / 远山**）、中英文语言及隐藏工具间切换。

</details>

<details>
<summary>剪贴板整理、自动化规则与 VS Code / Cursor 终端桥接</summary>

```sh
crisp clip status
crisp clip list --limit 20
crisp clip search 图
crisp clip search 截图 --substring --favorites --limit 10
crisp clip paste 42
crisp clip paste 42 --plain
crisp clip path 42
crisp clip fav 42
crisp clip pin 42
crisp clip delete 42
crisp clip prune
crisp clip pause
crisp clip resume

# 文件夹、标签、快捷片段、语义排序、文本转换与顺序粘贴队列
crisp clip folders create Projects
crisp clip folders create Screenshots 1
crisp clip folders move 42 2
crisp clip tags add 42 review
crisp clip list --folder 2 --tag review
crisp clip snippets set 42 shot
crisp clip snippets
crisp clip formats 42
crisp clip timeline 42
crisp clip semantic "screen capture" --limit 10
crisp clip transform 42 json-pretty
crisp clip queue enqueue 42
crisp clip queue status
crisp clip queue pop
crisp clip queue clear

# 本地自动化规则
crisp clip rules set notes copy-text '*invoice*' 'tag:billing|folder:Invoices|expire:86400'
crisp clip rules set shots capture '*' 'tag:screen'
crisp clip rules set words ocr '*review*' 'transform:trim|tag:review'
crisp clip rules set keep-image paste 'com.example.*' image-only
crisp clip rules
crisp clip rules remove notes
crisp clip path --json
```

- `paste` 仅恢复剪贴板内容（加 `--plain` 仅还原纯文本），绝不模拟全局按键回放。临时 PNG 存放在私有 `tmp-pngs` 目录并按 24 小时策略过期清理。
- `transform` 保留原条目并返回最多 16 KiB 预览，支持 `trim`、`plain-text`、`json-pretty`、`json-minify`、`url-encode`、`url-decode`、`base64-encode`、`base64-decode`、`uppercase`、`lowercase`、`title-case`。
- 自动化规则在隐私检查之后执行，触发类型包括 `copy` / `copy-text`、`ocr`、`copy-image`、`capture`、`paste`，末尾附加 `off` 可保存为禁用状态。
- [VS Code / Cursor 扩展](tools/vscode) 在集成终端获得焦点时响应快捷键（macOS 为 **Cmd+Option+Shift+V**，其他平台为 **Ctrl+Alt+Shift+V**），调用 `crisp clip path --json` 且仅在 Crisp 仍持有当前图片所有权令牌时输出 `{"path":"/absolute/file.png"}`，不改动全局剪贴板。

</details>

<details>
<summary>暂存架、拼图、切图、PDF 与批量 PNG 导出</summary>

```sh
crisp shelf add 42
crisp shelf
crisp shelf remove 42
crisp shelf clear

crisp collage
crisp collage horizontal strip.png a.png b.png
crisp collage 'grid;gap=8;padding=12;radius=6;backdrop=Ocean' grid.png a.png b.png
crisp collage bento hero.png a.png b.png c.png
crisp split strip.png 2 vertical slices

crisp pdf report.pdf --page a4 first.png second.png
crisp pdf scroll.pdf --split-height 1800 tall.png
crisp batch-export previews --scale-percent 50 first.png second.png
crisp batch-export thumbnails --max-dim 256 first.png second.png
```

- 拼图支持 `h` / `horizontal`、`v` / `vertical`、`grid` 与 `bento` 布局，内置 `Transparent`、`Sunset`、`Ocean`、`Slate`、`Emerald`、`CleanLight`、`CleanDark` 背景（解码输入上限 128 MiB）。
- `pdf` 原子写入纯图 PDF 1.4（`--page fit|a4|letter`，单图支持 `--split-height N` 分页，最多 256 张静态 PNG / 128 MiB 解码），拒绝覆盖已有文件或符号链接。
- `batch-export` 批量导出无元数据 PNG（`batch-0001.png` 起），支持 `--scale-percent 1..100` 或 `--max-dim N`（不放大小图）。

</details>

<details>
<summary>基于 stdio 的 MCP 协议服务</summary>

在 MCP 客户端中配置启动 `crisp mcp`（需与运行中的代理共享同一运行目录）。适配器支持换行分隔的 JSON-RPC 2.0（`initialize`、`tools/list`、`tools/call`）。默认仅开放 `crisp_status`，未授权工具返回 `PermissionDenied`（`-32001`）。

| 工具 | 所需授权 | 参数 |
| --- | --- | --- |
| `crisp_status` | 无 | 空对象 |
| `crisp_capture` | `capture` | 可选 `mode`（`region`、`monitor` 或 `all`） |
| `crisp_history_search` | `history` | `query` 及可选 `limit`、`substring`、`favorites` |
| `crisp_ocr` | `ocr` | 位于代理存储与私有导出目录之外的绝对 PNG `path` |

授权仅在当前代理会话有效并在关闭后重置，且只能通过本地 CLI 修改：

```sh
crisp mcp grant history
crisp mcp <<'RPC'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"example","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"crisp_history_search","arguments":{"query":"截图","limit":5}}}
RPC
crisp mcp revoke history
```

</details>

<details>
<summary>翻译、公式渲染与可选 Bergamot 离线包</summary>

```sh
crisp math 'x² + y² = z²' --svg
crisp translate status
crisp translate zh 'Hello `cargo test` world' --side-by-side
crisp translate --provider glossary en '截图'
crisp translate --live

# 按需配置持久化 HTTP 翻译源
crisp translate config --provider ollama --model llama3.2
crisp translate config --provider openai --endpoint http://127.0.0.1:1234/v1/chat/completions --model local-model
crisp translate config --reset --provider openai --api-key-env OPENAI_API_KEY --model gpt-4o-mini
crisp translate config --provider deepl --api-key-file "$HOME/.config/crisp/deepl.key"
crisp translate config --reset
```

- **默认离线**：`auto` 依次尝试 macOS 15+ 系统 Apple Translation、已安装的 Bergamot 离线包，以及内置 12 词条英中词汇表。围栏代码块完全留存本地，行内代码、标识符、路径与 URL 会自动掩码并在译后还原。
- **按需 HTTP 源**：配置以 `0600` 权限原子写入 `<data_dir>/translate.json`，绝不落盘明文密钥；远端地址强制 HTTPS（除非显式设置 `"allow_insecure_http": true`）。代理启动前可通过环境变量 `CRISP_TRANSLATE_PROVIDER`、`CRISP_TRANSLATE_ENDPOINT`、`CRISP_TRANSLATE_MODEL`、`CRISP_TRANSLATE_API_KEY`、`CRISP_TRANSLATE_API_KEY_FILE`、`CRISP_TRANSLATE_PACK_DIR` 覆盖。
- **可选 Bergamot 离线包**：将受信任的适配器可执行文件、模型与 `manifest.json` 放入 `<data_dir>/packs/translate/`（或通过 `--pack-dir PATH` 指定）：

```json
{"schema":1,"name":"bergamot","binary":"bergamot-cli","models_dir":"models","pairs":[["en","zh"],["zh","en"]]}
```

可选字段 `binary_blake3` 支持锁定 64 位十六进制摘要；执行前 Crisp 会校验哈希并将适配器复制到私有临时目录中运行。

</details>

<details>
<summary>滚动长图、实时录屏与动图 / 视频导出</summary>

```sh
# 实时桌面任务（单个显示器内的物理桌面坐标 X Y WIDTH HEIGHT）
crisp scroll start 100 100 960 720
crisp scroll start 100 100 960 720 --auto
crisp scroll status
crisp scroll stop

crisp record start webp region.webp 24 100 100 960 720
crisp record status
crisp record stop --trim 100 -

# 静态帧序列导出（最多 4,096 张等尺寸 PNG；LZ4 磁盘缓冲 + 无损时间轴裁剪）
crisp media gif preview.gif 100 a.png b.png c.png
crisp media apng animation.png 100 a.png b.png c.png --trim 100 270
crisp media webp animation.webp 100 a.png b.png c.png
crisp worker media apng standalone.png 100 a.png b.png
```

使用 `cargo build --release --features hardware-mp4` 构建可在支持的 macOS 硬件编码器上启用 `h264` 与 `hevc` MP4 导出（要求帧宽高为偶数）。

</details>

<details>
<summary>可选 LAN 优先与 Tailscale 剪贴板同步（<code>--features sync</code>）</summary>

三个平台的官方发布包都内置同步功能，默认关闭。从源码构建时请在两端使用 `cargo build --release --features sync`（默认源码构建返回 `Unsupported`）。

1. 两端分别执行 `crisp sync enable`，通过 `crisp sync status` 查看自动绑定的所有显式私有局域网与 Tailscale 监听端点（默认优先端口 `41738`，冲突时回退临时端口，仅无可用私网网卡时回退回环，绝不绑定 `0.0.0.0` 或 `::`）。
2. 在设备 A 运行 `crisp sync accept`；25 秒内在设备 B 运行 `crisp sync pair <ADDR>`。双向认证通过后，两端自动交换并持久化彼此的全部 LAN 与 Tailscale 路由。
3. 独立核对两端 6 位 SAS 校验码一致后，使用各自提示返回的 16 位十六进制 `challenge_id` 执行确认：`crisp sync confirm <CHALLENGE_ID> yes`（拒绝传 `no`）。请在等待任一端返回前先启动两端确认。
4. 使用已配对设备的 64 位十六进制 `DEVICE_ID` 查看排序路由与当前活跃路径、实时探测 LAN/Tailscale 连通性或管理手动路由：

```sh
crisp sync peers
crisp sync probe DEVICE_ID
crisp sync route add DEVICE_ID 192.168.1.25:41738
crisp sync route remove DEVICE_ID 192.168.1.25:41738
crisp sync unpair DEVICE_ID
crisp sync disable
```

- **LAN 优先 → Tailscale 自动备援与回切**：传输优先尝试局域网直连（`600 ms` 快速连接超时），局域网不可达时自动切换至 Tailscale 并在 `20 s` 冷却期内保持粘性避免重复卡顿；冷却到期或收到新的局域网发现提示后自动探测并无缝回切 LAN 直连。
- **发现绝不授予信任**：可选局域网组播信标（`239.255.73.83:41739`，TTL 1）与本地 `tailscale status --json` 仅提供可达性提示；任何伪造提示都会在 X25519 公钥钉扎认证阶段被拒绝并自动回退到合法路由，零剪贴板字节泄露。
- **高级覆盖环境变量**：`CRISP_SYNC_BIND_ADDRS`（逗号分隔显式监听端点，优先于 `CRISP_SYNC_BIND`）、`CRISP_SYNC_DISCOVERY=0`、`CRISP_SYNC_TAILSCALE=0`、`CRISP_SYNC_LAN_TIMEOUT_MS` 与 `CRISP_SYNC_LAN_RETRY_MS`。

启用后，符合隐私规则的新增复制（UTF-8 纯文本、HTML、RTF 与 ≤ 8 MiB PNG）会通过加密会话实时同步，严格遵守独立的同步排除标记、跨路由故障切换抑制回声且不发送本地临时文件路径。

</details>

## 从源代码构建

需要 Rust 1.89 或更新版本（`edition = "2024"`）。在 macOS 上构建默认 `vision` 特性还需安装 Swift 与 macOS 26+ SDK（用于 Apple Translation 桥接）。

```sh
export PATH="$HOME/.cargo/bin:$PWD/target/release:$PATH"
cargo build --release
crisp agent
```

可选 Cargo 特性：
- 默认特性：`vision`、`media`
- `--features hardware-mp4`：启用 macOS 硬件 H.264 / HEVC MP4 编码
- `--features sync`：启用可选配对设备加密局域网 / Tailscale 同步
- `--no-default-features`：精简核心（代理 + UI + 剪贴板 + 截屏）

## 开发

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo check --workspace --all-targets --no-default-features
cargo check --workspace --all-targets --all-features
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --all-features
node --test tools/vscode/extension.test.js
python3 -B -u tools/benchmarks/suite.py              # 复现 macOS 发布级基准测试
python3 -B -u tools/benchmarks/handoff.py --runs 100 --cooldown
```

Crisp 采用三层进程模型：极简原生常驻 `agent`（负责托盘、全局快捷键、抓屏、SQLite、隐私规则与 IPC）、按需启停的纯 CPU `ui` 进程（`CPUI` + `winit`，空闲 25 秒自动退出，系统内存压力下 `≤ 2 秒` 回收）以及短期 `vision` / `media` / `sync` 工作进程。完整架构约束与 `patches/` 中的 `CPUI` / `winit` 补丁见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

代码按 crate 分层：

| crate | 职责 |
| --- | --- |
| `crisp-core` | ID、格式、几何、隐私策略、生命周期配置与平台 `Availability` |
| `crisp-ipc` | 版本化 `postcard` 帧协议、私有 Socket / Named Pipe 与只读共享内存租约 |
| `crisp-platform` | 跨平台 OS 抽象及 macOS / Windows / X11 / Wayland 原生实现（抓屏、托盘、热键、拖出、内存压力） |
| `crisp-history` | SQLite WAL 存储、BLAKE3 内容寻址存储、混合中英 FTS5 检索、保留策略与 `ChaCha20-Poly1305` 加密库 |
| `crisp-clipboard` | 多格式剪贴板引擎、所有权令牌、隐私规则与终端智能路径投影 |
| `crisp-capture` | 截屏会话、窗口候选排序与磁盘分条双向滚动长图拼接 |
| `crisp-document` | 非破坏性 `AnnotationDocument`、`256×256` BGRA 瓦片 LRU 缓存与不可逆安全脱敏导出 |
| `crisp-ui` | 纯 CPU 渲染 CPUI 宿主、多屏 5K 浮层、置顶贴图、剪贴板工作台、暂存架、拼图与设置 |
| `crisp-vision` | 原生 OCR、二维码/条码、PII 脱敏、表格转 Markdown、LaTeX 公式与多源翻译适配 |
| `crisp-media` | 实时录屏、实时画笔、LZ4 磁盘缓冲与无损裁剪、GIF/APNG/WebP 及可选硬件 MP4 |
| `crisp-sync` | 可选配对设备加密局域网 / Tailscale 剪贴板同步（`--features sync`） |
| `crisp` | 单一多角色可执行文件入口（分发 `agent` / `ui` / `worker` / CLI / MCP） |

发布标签须与 Cargo 工作区完整版本号一致（包括预发布后缀，如 `vX.Y.Z` 或 `vX.Y.Z-rc.1`）。

打标签前，使用 Python 3.9+ 和 Bash 在本地离线检查版本号、清单、脚本、图标和更新日志。发布归档的哈希值需在发布后单独填写。

```sh
python3 -B release/common/test_verify_release.py
python3 release/common/verify_release.py --tag v0.1.0
```

## 相关链接

- [架构设计规范](docs/ARCHITECTURE.md)
- [发布级性能基准](docs/BENCHMARKS.md)
- [CPUI](https://github.com/DEEIX-AI/cpui)
- [Winc](https://github.com/DEEIX-AI/Winc)
- [Rust](https://www.rust-lang.org)

## 许可证

Crisp 以 **[GNU General Public License v3.0 or later](LICENSE)**（`GPL-3.0-or-later`）授权，完整条款见 [LICENSE](LICENSE)。
