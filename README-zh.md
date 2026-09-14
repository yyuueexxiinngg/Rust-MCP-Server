# Rust MCP 服务器

<p align="center">
  <img src="https://img.shields.io/badge/Rust-1.75%2B-orange?logo=rust" alt="Rust 版本">
  <img src="https://img.shields.io/badge/MCP-Protocol-blue" alt="MCP 协议">
  <img src="https://img.shields.io/badge/License-GPL%20v3.0-blue" alt="许可证">
  <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-lightgrey" alt="平台">
</p>

<p align="center">
  <b>高性能模型上下文协议 (MCP) 服务器，带 WebUI 控制面板</b>
</p>

<p align="center">
  <a href="README.md">English</a> | 
  <a href="#功能特性">功能特性</a> | 
  <a href="#快速开始">快速开始</a> | 
  <a href="#文档">文档</a> | 
  <a href="#安全特性">安全特性</a>
</p>

---

## 项目简介

Rust MCP Server 是一个使用 Rust 构建的高性能 [模型上下文协议 (MCP)](https://modelcontextprotocol.io/) 服务器实现。它为 AI 助手提供了一套全面的工具集，用于与文件系统交互、执行命令、发起 HTTP 请求等操作——所有功能都通过现代化的 WebUI 控制面板进行管理。

### 演示截图

<p align="center">
  <i>WebUI 控制面板 - 管理工具、查看统计信息、实时监控状态</i>
</p>

## 功能特性

### 核心功能
- **20 个内置工具**: 文件操作、由独立 `Office` 工具提供的办公文档支持（27 个 operation，覆盖 .docx/.pptx/.xlsx/.pdf/.ipynb，含 PDF 页面操作、加密 PDF 读写与 markdown→PDF 创建）、内嵌 PDFium 载荷（chromium/7881）的 PDF 页面转图片渲染（pdfium → pdftoppm → 内嵌图片三级回落）、HTTP 请求、由内置 libgit2 引擎驱动的完整 Git 操作（读/写/网络，无需系统 git）、Python 代码执行（嵌入式 RustPython；48 个冻结的第三方纯 Python 发行包）、归档、差异比较、便签存储、任务管理、网页搜索、笔记本编辑、命令监控等
- **工具预设**: 6 种内置预设（minimal、coding、data_analysis、system_admin、research、full_power），一键切换工具配置
- **系统提示**: 通过 `--system-prompt` 或 WebUI 自定义追加到 MCP `initialize` 响应的 instructions
- **WebUI 控制面板**: Cyberpunk AI Command Center 主题，玻璃态 HUD、动态背景、终端日志流、3D 卡片悬浮效果
- **实时更新**: 基于 SSE 的实时状态更新
- **系统指标监控**: 实时 CPU、内存、负载监控（HUD + `/api/system-metrics` 端点）
- **Streamable HTTP 传输**: 唯一的传输方式；stateless + JSON 响应；旧版 SSE 传输已于 0.5.0 移除
- **并发控制**: 可配置的最大并发工具调用数
- **国际化支持**: 支持英文和中文

### 安全特性
- **工作目录限制**: 写入/编辑/删除类工具严格限制在配置的工作目录内；读取工具可访问任意路径（有意设计，便于系统级代码分析）
- **危险命令黑名单**: 20 个可配置的危险命令模式
- **脚本执行启发检测**: 识别脚本文件包装与规避形态
- **两步确认**: 危险命令与脚本类命令需要用户确认
- **审计日志**: 所有命令执行都被记录
- **注入模式检测已移除**: shell 运算符（`;`、`|`、`&`、命令替换、重定向）不再触发确认——用户批准的取舍

### 可用工具

#### 文件操作（安全 / 默认启用）
以下读操作工具**不受工作目录限制**，可访问任意路径：

| 工具 | 描述 | 危险 |
|------|------|------|
| `Glob` | 列出目录内容，支持增强过滤（最大深度 10）。多模式 glob/regex 匹配、排除模式、文件类型/大小/时间过滤，以及 `offset` 分页（页脚 `[Next page: offset=N]` + 漂移提示）。 | 否 |
| `Read` | 读取文本文件或图片。模式：`auto`/`text`/`media`。文本模式支持 UTF-8/UTF-16（BOM 嗅探 + 无 BOM 启发式）并输出编码行，支持 `column_offset` 长行续读、状态行恒输出，`max_chars` 上限 500000。媒体模式返回 Base64 图片供视觉模型（如 llama.cpp）使用：BMP/TIFF/ICO 可解码时自动转 PNG（SVG/AVIF/HEIC 返回转换指引），单图超过 8 MB 拒绝并给出指引，meta 含 `delivered_format`/`converted_from`/`hint`。办公文档（DOCX/PPTX/XLSX/PDF/IPYNB）由 `Office` 工具处理。 | 否 |
| `Grep` | 在文件中搜索模式，支持增强过滤。正则、整词、多行、办公文档搜索；`glob`（`file_pattern` 为弃用别名）/`include`/`exclude` 过滤，`offset` 分页与 `output_mode="count"` 逐文件计数。 | 否 |

#### 文件操作（危险 / 默认禁用）
以下写操作工具**受工作目录限制**：

| 工具 | 描述 | 安全检查 |
|------|------|----------|
| `Edit` | 单批次多模式文本编辑：string_replace、line_replace、insert、delete、patch（行号 1-based）。办公文档（DOCX/PPTX/XLSX/PDF）的编辑由 `Office` 工具处理，Edit 遇到办公扩展名会返回迁移指引。 | 工作目录检查 |
| `Write` | 经 `files` 写入文本文件（mode: new/overwrite/append）。仅纯文本：向办公扩展名写文本会被拒绝并返回指向 `Office` 工具的迁移指引。 | 工作目录检查 |
| `FileOps` | 复制、移动、删除或重命名文件和目录。dry_run 预览、conflict_resolution。 | 工作目录检查 |

#### 系统与网络工具
| 工具 | 描述 | 默认状态 |
|------|------|----------|
| `Bash` | 执行 shell 命令，支持 working_dir、stdin、env、`async_mode`、`description` 与 `disable_timeout`。同步超时会转换为由 Monitor 跟踪的后台命令，而不是杀掉进程。 | 禁用 |
| `SystemInfo` | 获取系统信息，支持 sections 参数（含进程列表）。 | 禁用 |
| `Git` | 运行 git 命令（status、diff、log、show、branch、tag、blame、init、add、commit、config、checkout、merge、reset、stash、remote、clone、fetch、pull、push），由内置 libgit2 引擎驱动——无需安装系统 git（`engine=auto|libgit2|system`）。读操作默认启用；写与网络操作需显式开启（`--git-allow-write` / `--git-allow-network`；远端仅 https 或本地路径，过 SSRF 校验，可选 `git_allowed_hosts` 白名单）。 | 启用（读） |
| `ExecutePython` | 在嵌入式 RustPython 解释器中执行 Python 代码或 `.py` 脚本（无 CPython 依赖）：`code`/`script_path` 二选一、`args`/`stdin`/`timeout`（秒）/`working_dir`/`env`/`max_output_chars`，真实 `sys.argv`/`__main__`/`exit_code` 语义，48 个冻结的第三方纯 Python 发行包，文件系统访问开关控制 sandbox 模式。 | 启用 |

#### 实用工具
| 工具 | 描述 |
|------|------|
| `Archive` | 创建、解压、列出或追加归档：ZIP（deflate/zstd/bzip2 + AES-256）、tar 家族（tar/tar.gz/tgz/tar.zst/tar.xz/tar.bz2）、单文件流（gz/xz/bz2/zst）、7z（LZMA2 创建 + AES-256，不支持追加）；非 UTF-8 ZIP 名按「UTF-8 → GBK → CP437」解码 |
| `Diff` | 比较文本、文件或目录差异，支持 ignore_blank_lines 和多种输出格式 |
| `NoteStorage` | AI 短期内存便签本，支持 export/import（30 分钟无操作自动清空） |

#### 任务、网络与交互工具
| 工具 | 描述 | 默认状态 |
|------|------|----------|
| `Task` | 统一任务管理（通过 operation 参数支持 create/list/get/update/delete） | 禁用 |
| `WebSearch` | 经可配置的后端搜索网页——`duckduckgo`（默认；region/language 过滤仅对该后端生效）或 `moonshot`（远端 API，任何失败自动回退 DuckDuckGo）；结果为短摘要并附引用提醒，响应标明实际服务的后端，错误按 timeout/network/authentication/other 分类 | 启用 |
| `WebFetch` | 抓取公开 http/https URL，支持 extract_mode（text/html/markdown）；`text/plain`/`text/markdown` 原样返回，其余页面返回正文抽取结果（无正文或超过 8 MB 时回退整页纯文本）；重定向（301/302/303/307/308）最多跟随 5 跳，每跳重新校验并重新固定解析地址（私有/回环/非 http(s) 地址仍拒绝） | 启用 |
| `AskUser` | 向用户提问或请求确认，支持 timeout 和 default_value；依赖客户端 MCP elicitation 能力 | 禁用 |

#### 办公文档与监控工具
| 工具 | 描述 | 默认状态 |
|------|------|----------|
| `Office` | 创建、读取和编辑 Office 文档（DOCX/PPTX/XLSX/PDF/IPYNB），共 **27 个 operation**；按族作用域的 `read_mode`（outline、comments、info、layouts、paragraph、search）、DOCX 结构化内容与深度格式化（段落索引锚定、表格选项、合并单元格寻址）、PPTX 元素与包级页面编辑（增页/重排/备注/删除、占位符填充、插入时图片变换、`set_chart_data`），以及 PDF 支持（加密输入、页面操作、Info 元数据、带 CJK 字体子集的文本插入、markdown→PDF 创建）；读取路径不受限，创建/编辑路径受限，创建拒绝覆盖既有文件，参数按 operation 作用域 | 禁用 |
| `NotebookEdit` | 读取、写入和编辑 Jupyter .ipynb 笔记本文件 | 启用 |
| `Monitor` | 监控长时间运行的 Bash 命令（stream、wait、signal） | 启用 |

## 快速开始

### 安装

#### 选项 1: 下载预编译二进制文件
从 [GitHub Releases](https://github.com/yuunnn-w/Rust-MCP-Server/releases) 下载最新版本。

#### 选项 2: 从源码构建

```bash
# 克隆仓库
git clone https://github.com/yuunnn-w/Rust-MCP-Server.git
cd Rust-MCP-Server

# 使用提供的脚本构建
# Linux/macOS:
./scripts/build-unix.sh

# Windows:
.\scripts\build-windows.bat

# 或使用 cargo 手动构建
cargo build --release
```

> **注意**：PDF 页面渲染为 **Windows x64/x86** 构建内嵌 PDFium 载荷（`assets/pdfium/{x64,x86}/pdfium.dll.zst`，chromium/7881）。其它目标（含 ARM64、Apple Silicon 与 ARM64 Linux）以空载荷构建，运行期回落到 pdftoppm／内嵌图片提取。

### 资源依赖

项目包含一些预打包的静态资源，`build.rs` 会在构建时自动下载缺失的文件。以下是完整参考。

#### 预打包资源（已提交到 Git）

| 路径 | 用途 | 来源 |
|------|------|------|
| `assets/vc-ltl/x64/*.lib` | VC-LTL5 CRT 替换（Win7 x64） | [VC-LTL5 v5.3.1](https://github.com/Chuyu-Team/VC-LTL5/releases) |
| `assets/vc-ltl/x86/*.lib` | VC-LTL5 CRT 替换（Win7 x86） | 同上 |
| `assets/yy-thunks/YY_Thunks_for_Win7.obj` | Win8+ API 桩代码（Win7 x64） | [YY-Thunks v1.2.2](https://github.com/Chuyu-Team/YY-Thunks/releases) |
| `assets/yy-thunks/YY_Thunks_for_Win7_x86.obj` | Win8+ API 桩代码（Win7 x86） | 同上 |
| `assets/icon.ico`, `assets/icon.png` | 应用图标 | — |
| `assets/pdfium/x64/pdfium.dll.zst`、`assets/pdfium/x86/pdfium.dll.zst` | 内嵌进二进制的 PDFium 载荷（PE 子系统已改写为 6.1，SHA256 定值；供 PDF 页面渲染） | [pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases) `chromium/7881` |

#### 构建期 PDFium 管线（build.rs）

| 步骤 | 行为 |
|------|------|
| 1. 还原 | 工作 DLL 缺失时，从已入库的 `.zst` 解出 `assets/pdfium/{arch}/pdfium.dll`（可离线构建） |
| 2. 下载（兜底） | 仅当 DLL 与 `.zst` 都不存在时：拉取固定归档（3 次重试 + SHA256 校验） |
| 3. 改写 | 把 PE 子系统版本改写为 6.1（幂等），并写盘复读确认改写生效 |
| 4. 校验 | 改写后的 DLL 与硬编码 SHA256 哨兵比对，不符即中止构建 |
| 5. 嵌入 | `.zst` 内容与哨兵不符时强制重压，解压回读断言通过后生成运行期装载器消费的 `OUT_DIR` 常量 |

- 下载归档只是构建缓存而非源文件：入 git 的只有 `.dll.zst` 载荷，工作用 `.dll` 被忽略。
- 缺资产会以可执行信息（精确路径、上游 URL、期望哈希）使构建失败；设置 `RUST_MCP_PDFIUM_OPTIONAL=1` 可有意不嵌载荷构建（运行期随即降级到回落链）。
- 运行期载荷会解到每个用户的临时缓存目录，**每次**装入（含缓存命中）都重新校验全路径哈希，不符即拒绝。

> **注意**：兜底下载失败（如无网络、GitHub 限速）时，`build.rs` 会打印同样的可执行说明；你也可以手动把 DLL 或其 `.tgz` 压缩包放到 `assets/pdfium/{arch}/`。

#### Windows 7 兼容性资源（仅 Win7 Target 需要）

仅在 `--target x86_64-win7-windows-msvc` 构建时需要：

| 路径 | 下载 |
|------|------|
| `assets/vc-ltl/{x64,x86}/*.lib` | [VC-LTL5 Binary v5.3.1](https://github.com/Chuyu-Team/VC-LTL5/releases/download/v5.3.1/VC-LTL-Binary.7z) — 解压 `TargetPlatform/6.0.6000.0/lib/{x64,Win32}/` |
| `assets/yy-thunks/YY_Thunks_for_Win7.obj` | [YY-Thunks-Objs.zip v1.2.2](https://github.com/Chuyu-Team/YY-Thunks/releases/download/v1.2.2/YY-Thunks-Objs.zip) — 解压 `objs/x64/YY_Thunks_for_Win7.obj` |
| `assets/yy-thunks/YY_Thunks_for_Win7_x86.obj` | 同上 — 解压 `objs/x86/YY_Thunks_for_Win7.obj` |

#### Windows 7 兼容性编译

本服务器通过两层嵌入式兼容层在 Windows 7 上**原生运行**：

- **VC-LTL5 v5.3.1**（`assets/vc-ltl/`）— 将 UCRT/VCRUNTIME CRT 替换为 `msvcrt.dll`，消除 Win7 上不存在的 `api-ms-win-crt-*` 和 `VCRUNTIME140.dll` 导入
- **YY-Thunks v1.2.2**（`assets/yy-thunks/`）— 为 Windows 8+ API 提供运行时桩代码，回退到旧版等效实现

```bash
rustup update nightly
cargo +nightly build -Z build-std=std,panic_abort --target x86_64-win7-windows-msvc --release
```

> **注意**：在 Windows 7 上，`system_info` 工具会自动返回有限的信息（CPU、内存和操作系统基本信息），并跳过磁盘、网络和硬件温度枚举，以避免 `sysinfo` crate 的兼容性问题。

### 使用方法

```bash
# 使用默认设置启动（HTTP 传输 + WebUI）
./rust-mcp-server

# 使用自定义 WebUI 端口启动
./rust-mcp-server --webui-port 8080

# 启用危险命令（按 ID）
./rust-mcp-server --allow-dangerous-commands 1,2

# 查看所有选项
./rust-mcp-server --help
```

### 访问 WebUI

启动后，打开浏览器访问：
```
http://127.0.0.1:2233
```

> **浏览器要求：** WebUI 需要支持 ES2020 的现代浏览器（Chrome 79+ / Edge 79+）。Windows 7 上请使用新版 Chromium 系浏览器；低版本浏览器（如 IE11）打开时仅显示升级提示。

## 配置

### 命令行选项

| 选项 | 环境变量 | 默认值 | 描述 |
|------|----------|--------|------|
| `--webui-host` | `MCP_WEBUI_HOST` | `127.0.0.1` | WebUI 监听地址 |
| `--webui-port` | `MCP_WEBUI_PORT` | `2233` | WebUI 监听端口 |
| `--mcp-host` | `MCP_HOST` | `127.0.0.1` | MCP 服务地址 |
| `--mcp-port` | `MCP_PORT` | `3344` | MCP 服务端口 |
| `--max-concurrency` | `MCP_MAX_CONCURRENCY` | `10` | 最大并发调用数 |
| `--working-dir` | `MCP_WORKING_DIR` | `.` | 文件操作工作目录 |
| `--preset` | `MCP_PRESET` | `minimal` | 启动工具预设: minimal/coding/data_analysis/system_admin/research/full_power/none |
| `--system-prompt` | `MCP_SYSTEM_PROMPT` | - | 自定义系统提示，追加到 MCP instructions |
| `--disable-tools` | `MCP_DISABLE_TOOLS` | 见下文 | 在预设基础上额外禁用的工具 |
| `--allow-dangerous-commands` | `MCP_ALLOW_DANGEROUS_COMMANDS` | - | 允许的危险命令 ID |
| `--log-level` | `MCP_LOG_LEVEL` | `info` | 日志级别 |
| `--disable-webui` | - | - | 禁用 WebUI 面板 |
| `--allowed-hosts` | `MCP_ALLOWED_HOSTS` | - | 自定义允许的 Host 头（逗号分隔） |
| `--disable-allowed-hosts` | `MCP_DISABLE_ALLOWED_HOSTS` | - | 禁用 DNS 重绑定保护（不推荐公网使用） |
| `--webui-token` | `MCP_WEBUI_TOKEN` | - | 用于保护 mutating WebUI 端点的 Bearer Token |
| `--custom-shell-enabled` | `MCP_CUSTOM_SHELL_ENABLED` | - | 允许 `Bash` 工具使用自定义 `shell_path` / `shell_arg` |
| `--web-search-provider` | `MCP_WEB_SEARCH_PROVIDER` | `duckduckgo` | Web 搜索后端：`duckduckgo`（默认，无需 Key）或 `moonshot`（远端 API，失败自动回落到 DuckDuckGo） |
| `--moonshot-search-url` | `MCP_MOONSHOT_SEARCH_URL` | - | Moonshot 兼容搜索端点的完整 URL（POST `{"text_query": ...}` + Bearer 认证） |
| `--moonshot-api-key` | `MCP_MOONSHOT_API_KEY` | - | Moonshot API Key（敏感：不写入 `config.json`、不记录日志、不回显） |

**配置持久化：**
服务器从多个来源加载配置，优先级如下（从高到低）：

1. **CLI 参数** — 显式传入的 flags 始终具有最高优先级
2. **`config.json`**（可执行文件目录下）— 若存在则加载，但仅当文件中显式存在某字段时才覆盖低优先级来源
3. **环境变量** — 当 CLI 和 config.json 均未提供该字段时使用
4. **内置默认值** — 最低优先级

通过 WebUI 或 API 进行的运行时更改会立即持久化到 `config.json`。

**工具预设：**
服务器默认以 `minimal` 预设启动。使用 `--preset <name>` 选择其他预设，或 `--preset none` 跳过自动应用。
- **minimal**（7 个工具）：安全只读工具 + 沙箱 Python
- **coding**（18 个工具）：开发相关，包含文件编辑、任务管理和命令执行
- **data_analysis**（14 个工具）：数据分析，包含 Python、差异比较、归档和网络工具
- **system_admin**（17 个工具）：系统管理，包含系统信息、进程、命令和文件操作
- **research**（9 个工具）：研究与文档处理，包含网页搜索、网页抓取和文件读取
- **full_power**（20 个工具）：启用全部工具

### 危险命令 ID

以下命令默认被阻止，需要显式授权：

| ID | Linux 命令 | Windows 命令 |
|----|-----------|-------------|
| 1 | `rm` (删除) | - |
| 2 | `del` (删除) | - |
| 3 | `format` | `format` |
| 4 | `mkfs` | - |
| 5 | `dd` | - |
| 6 | Fork 炸弹 (`:(){:|:&};:`) | - |
| 7 | `eval` | - |
| 8 | `exec` | - |
| 9 | `system` | - |
| 10 | `shred` | - |
| 11 | - | `rd /s` (删除树) |
| 12 | - | `format` (Windows) |
| 13 | - | `diskpart` |
| 14 | - | `reg` (注册表) |
| 15 | - | `net` (网络) |
| 16 | - | `sc` (服务) |
| 17 | - | `schtasks` |
| 18 | - | `powercfg` |
| 19 | - | `bcdedit` |
| 20 | - | `wevtutil` |

启用方式：`--allow-dangerous-commands 1,3,5`

## 安全特性

### 命令执行安全

`Bash` 工具实现了多层安全防护：

1. **工作目录限制**: 命令只能在配置的工作目录内操作
2. **危险命令黑名单**: 阻止已知的危险命令（见上表）
3. **脚本执行启发链**: 识别解释器/脚本文件包装（如 `sh evil.sh`、`cmd /C evil.bat`、`source file`、`. file`、反引号开头命令）与规避形态（裸 TAB、宽 Unicode 空白、`$IFS`）
4. **两步确认**: 命中黑名单或启发链的命令需要用户通过重复调用确认
5. **审计日志**: 所有命令都记录时间戳和结果

命令注入模式检测（shell 元字符如 `;`、`|`、`&`、反引号、`$`）已**按设计移除**——含这些运算符的命令通常直接执行、不触发确认。另外，黑名单大多按命令**起始前缀**锚定匹配（少数纯子串模式如 fork 炸弹不受起始位置限制），**非首位**的危险原语（如 `echo ok; rm -rf /`）不会被黑名单拦截；缓解恒存：每条命令均经 [AUDIT] 审计日志留痕、Bash 默认为禁用、WebUI 可随时启停工具。

### WebUI 认证

配置 `--webui-token` 后，**大多数** WebUI 端点需要 `Authorization: Bearer <token>` 请求头（Bearer 前缀大小写不敏感）。以下端点无需认证即可访问：
- `GET /api/tools` — 列出所有工具
- `GET /api/status` — 工具状态别名（已废弃，请使用 `/api/v1/tools`）
- `GET /api/tool-presets` — 列出预设
- `GET /api/python-fs-access` — 查看 Python 文件系统访问状态
- `GET /api/v1/events` — SSE 实时流

其余端点（包括大多数 `GET` 端点，如 `/api/config`、`/api/system-metrics`、`/api/tool/{name}/stats`、`/api/version`，以及所有 mutating 端点）均需要有效的 Bearer Token。

### 文件操作安全

读取工具（`Glob`、`Read`、`Grep`、`Office read`）以及 `Git` 的读操作可以访问工作目录之外的文件路径，这是有意设计，便于系统级代码分析。`Git` 的写/网络操作限制在工作目录内且默认关闭；写入/编辑/删除类工具仍严格限制在工作目录内。

写操作类工具（`Write`、`Edit`、`FileOps`、`Git` 写/网络）以及 `Bash`、`ExecutePython` 被限制在配置的工作目录内：
- 路径遍历攻击（`../etc/passwd`）被阻止
- 符号链接逃逸被阻止
- 工作目录外的绝对路径被拒绝

### 安全流程示例

```
用户: Bash("rm -rf /")
服务器: "安全警告：检测到危险命令 'rm (删除文件)'。
        此命令可能对系统或数据造成损害。
        请向用户确认是否执行此命令。
        如果用户同意，请再次调用 Bash 工具。"

用户: Bash("rm -rf /")  [5分钟内第二次调用]
服务器: [命令在确认后执行]
```

## 文档

- [API 文档](docs/api-zh.md) - REST API 参考
- [架构说明](docs/architecture-zh.md) - 系统架构和设计
- [用户指南](docs/user-guide-zh.md) - 详细用户指南
- [安全指南](docs/security-zh.md) - 安全特性和最佳实践
- [Windows 7 兼容性指南](docs/Rust-Win7-Compatibility-Guide-zh.md) - 原生 Windows 7 二进制构建（VC-LTL5 + YY-Thunks），原理优先
- [贡献指南](CONTRIBUTING-zh.md) - 贡献指南

## 开发

### 项目结构

```
Rust-MCP-Server/
├── src/
│   ├── main.rs              # 入口点
│   ├── config.rs            # 配置管理
│   ├── mcp/
│   │   ├── handler.rs       # MCP 协议处理器
│   │   ├── state.rs         # 共享服务器状态
│   │   └── tools/           # 工具实现
│   ├── utils/               # 工具函数（文件、图像、系统指标、办公文档转换）
│   │   ├── office_converter.rs  # 办公文档转换（docx-rs、lopdf、calamine、LibreOffice）
│   │   ├── office_utils.rs      # 办公文档工具函数
│   └── web/                 # WebUI 和 HTTP API
├── scripts/                 # 构建脚本
├── docs/                    # 文档
├── README.md               # 英文 README
├── README-zh.md            # 中文 README
└── LICENSE                 # GPL v3.0 许可证
```

### 使用 llama.cpp 测试

你可以使用 [llama.cpp](https://github.com/ggerganov/llama.cpp) 的 `llama-server` 来测试 MCP 服务器，它支持通过 WebUI 配置 MCP。

```bash
# 1. 启动 MCP 服务器
./rust-mcp-server --mcp-port 8080

# 2. 启动 llama-server
llama-server -m your-model.gguf

# 3. 打开 llama.cpp WebUI，进入设置页面配置 MCP 服务器地址
#    （例如：http://localhost:8080）

# 4. 启用 MCP 工具并开始对话
```

> **注意：** llama.cpp 通过 `--webui-mcp-proxy` 参数提供实验性的 MCP CORS 代理支持。详情请参阅 llama.cpp 文档了解安全注意事项。

### 构建文档

```bash
cargo doc --no-deps --open
```

## 更新日志

查看 [CHANGELOG-zh.md](CHANGELOG-zh.md) 了解版本历史和变更。

## 贡献

欢迎贡献！提交 PR 前请阅读我们的[贡献指南](CONTRIBUTING.md)。

## 许可证

本项目采用 GPL v3.0 许可证 - 详情请见 [LICENSE](LICENSE) 文件。

## 致谢

- [Model Context Protocol](https://modelcontextprotocol.io/) - 协议规范
- [rmcp](https://github.com/modelcontextprotocol/rust-sdk) - 官方 Rust MCP SDK
- [Axum](https://github.com/tokio-rs/axum) - Rust Web 框架
- [Tokio](https://tokio.rs/) - Rust 异步运行时

## 支持

- GitHub Issues: [报告问题或请求功能](https://github.com/yuunnn-w/Rust-MCP-Server/issues)
- GitHub Discussions: [提问或分享想法](https://github.com/yuunnn-w/Rust-MCP-Server/discussions)

---

<p align="center">
  使用 Rust 构建 <br>
  <a href="https://github.com/yuunnn-w">@yuunnn-w</a>
</p>
