# 更新日志

本文件记录项目的所有重要更新。

格式基于 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.0.0/)，
本项目遵循 [语义化版本控制](https://semver.org/lang/zh-CN/)。

## [0.6.0] - 2026-09-13

> 以下每一条都对应已实施代码的终态。

### 破坏性变更
- **`FileStat` 工具删除（工具面 21 → 20）**：能力全部迁移到既有工具——存在性检查交给 `Glob`/`Read`，文件元数据交给 `Read`（状态行）/`Bash`，办公文档 `document_stats` 交给 `Office read_mode="info"`。迁移对照表见 `docs/user-guide-zh.md`。
- **`ExecutePython` 超时改名与单位统一**：`timeout_ms`（毫秒，默认 5000）改为 `timeout`（**秒**，默认 30，收敛到 1–300）。`timeout_ms` 作为弃用别名保留一版；两者同时给出时 `timeout` 优先。
- **Bash 同步超时不再杀进程**：同步命令触发 `timeout` 后会被转换为由 `Monitor` 跟踪的后台命令（超时前输出保留，`Monitor wait` 报告真实退出码）。`async_mode` 仍保持超时即终止的语义；新增 `disable_timeout=true`（仅 async）完全不施加超时。
- **`Office` PPTX + `image_width` 现在报错**（D-14②）：该参数在 PPTX 上此前被静默忽略，现在返回 `'image_width' is only supported for file_type="docx"; use 'placement' for PPTX.`——该守门覆盖**复杂编辑族**（`insert`/`replace`/`delete`/`format`/`insert_table`/`insert_image`）；PPTX 的 `replace_text`/`add_slide`/`move_slide`/`delete_slide`/`set_notes` 路径仍忽略该参数（已文档化边界）。
- **`Office` pie/doughnut/bubble 拒绝多系列**（D-15①）：生成器此前只写第一个系列并静默丢弃其余数据；现在多系列输入被明确拒绝，并指引改用 bar/line 或拆分图表。
- **`Office` 参数按 operation 作用域**：传给不消费该参数的 operation 现在显式报错而非静默忽略——`read`/`create` 收到 `chart_data`、PPTX 插入路径收到 `image_options`、`paragraph_index`/`find_text`/`occurrence`/`match_case`/`whole_word` 出现在各自 read 模式之外，以及 `insert` 在无 `location="placeholder"` 时收到 `element_type`。
- **`Office` read_mode 作用域强制**：`read_mode` 取值按族作用域（docx：text/with_images/images/outline/comments/info/paragraph/search；pptx：text/images/outline/info/layouts/search；xlsx/ipynb：text/info；pdf：text/images/info）；跨族取值现在返回 `Invalid read_mode …`，不再降级处理。

### 新增功能
- **PDF 数据面**：`read_mode="info"`（`format: "pdf_info"`）返回页数、PDF 版本、加密状态、8 个标准 Info 字段与最多 50 个自定义键（值 512 字符截断、溢出记 `custom_skipped`）；`password` 参数与五态加密报错（需口令／口令错误／不支持的 security handler／不支持的版本／加密字典畸形），口令绝不回显；`set_properties` 新增 PDF 分支（title/author/subject/keywords/creator/producer/creation_date/modification_date，日期接受 ISO-8601 或 PDF `D:…`）；新增四个页面操作——`pdf_rotate_page`、`pdf_insert_page`、`pdf_move_page`、`pdf_extract_pages`（单文件 `output_path` 或按页拆分 `output_dir`，绝不覆盖）——以及 `pdf_delete_page` 的多页形态（`page_indices`）。
- **PDF 渲染引擎（PDFium）**：载荷以 `assets/pdfium/{x64,x86}/pdfium.dll.zst`（chromium/7881）内嵌进二进制；构建期把 PE 子系统版本改写为 6.1 并在嵌入前校验硬编码的改写后 SHA256 哨兵；`utils/pdfium.rs` 每次装入按全路径哈希复验（拒绝篡改与重解析点、按架构清扫缓存、一次性全局装载）。页面渲染回落 pdfium → pdftoppm（Poppler）→ 内嵌图片提取，图片 meta 记录 `method`/`fallback_reasons`/`image_dpi`。新增逃生舱 `--pdf-render-engine auto|pdfium|legacy`（另有 `MCP_PDF_RENDER_ENGINE` / `config.json`；不提供 WebUI 字段，与 `git_*`/`web_search_*` 先例一致）。
- **PDF 文本面**：`pdf_insert_text` 接受 `position_x`/`position_y`（默认 72/700）、`font_size`（默认 12）、`color`（`"RRGGBB"`）与 `font_file`（限制在工作目录内、仅 TrueType/glyf、≤64 MiB）；非拉丁文本自动嵌入 CJK 字体**子集**（Type0/CIDFontType2/FontFile2/FontDescriptor/ToUnicode/W 全套对象图，Identity-H CID），多行按 1.2× 行距排版，缺字时响亮报错而不是写 `.notdef`。`pdf_replace_text` 增加 round-trip 预检，对不可编码字符串拒绝执行（列出违规字符，文件逐字节不变）。
- **PDF 创建零外部程序**：markdown→PDF 改为纯 Rust（pdfrs，Medium 压缩 + 子集字体）——LibreOffice 路径与安装提示全部删除。启动期一次性设置 `PDFRS_UNICODE_FONT_PATH` 供 CJK 字体探测，也支持显式字体文件；markdown 图片目标经工作目录校验并设 8 MiB 图片门。
- **Office 图表保真（F-O1）**：每个图表嵌入的工作簿改为按真实数据重建（不再写 ppt-rs 的静态参照件）；类别族 15 类型的系列引用按列重写、`c:pt@idx` 重新编号并为 21 类型补齐 `c:ptCount`；散点分离 y 列与名称列且保持 `c:xVal` 为数值索引；pie/doughnut/bubble 的引用逐字保留。新增图表参数：`legend`（right/left/top/bottom/none）、`data_labels`、`axis_titles{x,y}`、`series[].color`。
- **Office `set_chart_data`**：以 `slide_index` + `shape_index` 寻址既有 PPTX 图表并替换其数据（`chart_data{categories, series[{name, values, color?}]}`）——要求图表类型与系列数/点数一致，pie/doughnut/bubble 强制单系列，并对"族规则不改写"的引用做重建工作簿布局前置校验；全部校验先于首次写入（被拒绝的调用不改动文件）。系列名替换该系列的标题/图例文本与工作簿表头，可选颜色写系列填充。
- **Office 新增读取模式**：`comments`（DOCX 批注条目：作者/日期/锚定段落/范围文本，无批注返回 `count: 0`，锚点退化时附 `note`）、`info`（docx/pptx/xlsx/ipynb：文档属性 + `stats{document_type, pages, words, characters, images, sheets}`，不适用字段为 `null`）、`layouts`（PPTX 母版/布局/占位符清单 + `add_slide.layout` 可用名称集合）、`paragraph`（按 `paragraph_index` 读单个 DOCX 段落）、`search`（DOCX/PPTX 按 `find_text` + `occurrence`/`match_case`/`whole_word` 查找，输出 `position` 与 ±40 字符 `context`；超过 200 条命中截断并附说明）。
- **Office DOCX/PPTX 编辑深度**：insert/replace/delete/format 的 `paragraph_index` 锚定（与 `read_mode=outline` 的 `[pN]` 同序，与 `find_text` 互斥）；DOCX 表格选项（带区底纹、布局、表宽、四边距、按行列的单元格格式，含合并单元格栅格寻址）；PPTX `insert_image`/`insert_table` 的 `placement{left,top,width,height}` 几何（显式给出列宽时 `ext@cx` = Σ 列宽）；PPTX 表格格式与单元格寻址；`TargetRef.row_index`/`col_index`。
- **Office 插入时图片变换**：DOCX `insert_image` 的 `image_options{rotation, crop, grayscale}`——内存中 crop → rotate → grayscale 后重编码为 PNG，EMU 几何按变换后像素尺寸计算，源文件从不修改。
- **Office PPTX 占位符填充**：`insert` + `location="placeholder"` 用 `element_type`（类型名、`idx=<n>` 或裸序号）填充既有 `p:ph`，保留模板 run 属性；选择器无法命中时列出可用占位符。
- **Read UTF-16 与长行处理**：BOM 嗅探（UTF-8/UTF-16 LE/BE）与无 BOM 的 UTF-16 启发式，附 `[Encoding: …]` 行与有损转码警告；非 UTF-8 输入返回 iconv 指引而非乱码。新增 `column_offset` 续读页脚标记为被切断的行；文本模式状态行恒输出；单行超预算给出 `[Continue line N with column_offset=C]` 而不是回指同一行。
- **Read `max_chars` 上限 500000**：超出上限的请求会收敛并在状态行说明。
- **Glob `offset` 分页**：排序后 `skip(offset).take(max_entries)`，页脚输出 `[Next page: offset=N]`，目录变化时附漂移提示，JSON 形态含 `offset`/`next_offset`。
- **Grep `glob` 与 `output_mode="count"`**：`glob` 取代 `file_pattern`（后者保留为弃用别名；两者同时给出且不同则报错），count 模式输出逐文件匹配计数与当前页口径的 `[Total: …]` 行。
- **Bash 后台标签与免超时模式**：`description` 为后台任务打标签（异步启动响应与每次 Monitor 响应头部回显），`disable_timeout`（仅 async）不施加进程超时且免于空闲清理。
- **ExecutePython 参数面与运行时语义**：`code` 与 `script_path`（`.py`、≤1 MiB、canonicalize、编码链 BOM → PEP 263 → 严格 UTF-8 → GB18030）二选一，另有 `args`、`stdin`、`timeout`、`working_dir`、`env`、`max_output_chars`；`sys.argv`、`sys.stdin`、`__name__ == "__main__"`、`sys.modules["__main__"]`、`sys.path[0]`、`__file__` 与 `SystemExit` → `exit_code` 均按真实脚本语义工作（返回 `mode`/`result`/`stdout`/`stderr`/`exit_code`/`execution_time_ms`）。
- **ExecutePython 48 个冻结的第三方纯 Python 发行包**：经 `py_freeze!` 在编译期冻结（无需 pip、无需联网、无需 CPython），非 `.py` 数据文件走内嵌数据通道（二进制内表；certifi CA 包物化到进程私有临时路径，仅 Rust 侧 TLS 读取），并配套兼容 shim 套件（C1/C2/C3/C4/C5/C7/C9/C10——C8 未实现；`MCP_PYTHON_NO_SHIM=1` 只关兼容层、不放宽拦截面）保证标准库可用。**有意未 vendor**：`click`/`typer`——RustPython VM 在 Windows 上无法导入 `click`（`ctypes.pythonapi`/`_sys.dllhandle` 不可用），且保留它会连带让 `httpx` 在 fs 模式失败。
- **MCP 端点 CORS 支持本地浏览器页面**：MCP 的 CORS 放行名单现在包含字面量 `null` 来源（浏览器对**不透明来源**——`file://` 页面、沙箱 iframe、`data:` 等——发送的来源），预检响应改为**显式列出**允许的请求头（`accept`、`authorization`、`content-type`、`mcp-protocol-version`、`mcp-session-id`）而非 `*`——通配 `*` 从不覆盖 `Authorization`，带 Bearer 令牌的页面此前无法通过预检。新增 `--allowed-origins`（`MCP_ALLOWED_ORIGINS` / `config.json "allowed_origins"`，无 WebUI 字段，沿用 `git_*` 先例）可追加**回环**来源（`http(s)://localhost|127.0.0.1|[::1]`，端口任意），使任意本地端口上的页面都能调用该端点；非回环项忽略并告警，且永不输出 `*`。
- **Archive 新增 `max_compression_ratio` 逃生舱**：zip 压缩比门（默认 100×）可按调用覆盖（`0` = 不限比值），使合法的高压缩比归档可解压；单条大小与总量两道门保持生效，参数仅 extract 作用域。

### 变更
- **`read`（文本）输出契约**：状态行恒输出、单行超预算改为指向续读列、`max_chars` 上限 500000——解析旧页脚的脚本需重新适配。
- **Bash 超时语义**（见破坏性变更）：由"超时即杀"改为"转换为后台命令"，超时提示文案随之移除。
- **ExecutePython 沙箱收紧**：sandbox 模式下元数据谓词 `os.path.{exists,isfile,isdir,lexists,islink,isjunction}` 与 `pathlib.Path.{exists,is_dir,is_file}` 返回 `False`（此前绕过包装层与沙箱、可探测任意路径）；开启文件系统访问后它们以解释器工作目录为基准，越界返回 `False`，与 `open` 边界一致。`os.environ` 为单次调用覆盖层（Windows 下大小写不敏感），绝不触碰服务器进程；`os.chdir` 受解释器工作目录约束。预存在且未变：文件系统访问模式下 `os.open`/`pathlib.Path.open` 仍未包装（已文档化边界），两种模式下网络访问均不受限。
- **ExecutePython 库可用性**：`anyio`、`aiofiles`、`loguru`、`dotenv` 仅在开启文件系统访问时可用（sandbox 无法满足其子进程/文件系统需求）；其余 **44 个发行包**两模式均可用（E2E 矩阵为 43 个条目——`bs4`+`soupsieve` 合并计一条）。`humanize` 回落英文（locale 数据不冻结），`pytz` 未纳入。
- **Office 守门收紧**：见破坏性变更各条；此外 PPTX 上 `image_options` 维持指向 `placement` 的显式报错，`set_cell` 与 `format` 的单元格寻址分别按"原始 cell 序"与"栅格列 + 合并区域解析"两种口径。
- **`Office` operation 数 22 → 27、顶层参数 43 → 58**（终值以代码实测），描述链（TOOLS / handler / WebUI usage / `script.js` i18n）对全部 20 个工具统一为同一份终态文案。
- **工具面为 20**，预设随之更新：minimal 7、coding 18、data_analysis 14、system_admin 17、research 9、full_power 20。
- **Git 引擎说明**：两引擎与用户自己的 `git` 读取同一条配置链（系统级 + 用户级 + 仓库级 gitconfig，含 `core.autocrlf`）——不再注入进程级 `GIT_CONFIG_NOSYSTEM`，也不再为 system 引擎子进程置空 `GIT_CONFIG_GLOBAL/SYSTEM`；CRLF 工作树的 `diff` 插入/删除计数因此与本机 `git diff` 相同。
- **Windows 7 工具链升版**：YY-Thunks v1.2.1 → **v1.2.2**（纯增量：Cred*/NCrypt*/… 等桩函数）；VC-LTL5 v5.3.1 复核通过（源码快照指纹 + 入库 lib 字节比对 + 官方 `VC-LTL-Binary.7z` 包）；发布件重建并以 `YY.Depends.Analyzer.exe /Target:6.1.7600`（零条目）与 `objdump`（无 `api-ms-win-crt-*` / `VCRUNTIME140*`；子系统版本 6.0）复验。

### 修复
- **`pdf_insert_text` 写错对象**：此前把页码当对象 ID 传给 `add_page_contents`，文本落到无关对象（通常是 `/Pages` 节点）导致回读不到；现在解析正确的页对象 ID，并以序列化回读自检写入结果。
- **PDF 字体登记破坏间接资源**：页面 `/Resources`（或其 `/Font`）为间接引用时，整体替换会让该页既有字体/图片失联；改为两阶段（只读探测 → 就地写入）+ 解引用 + 合并，并在页面缺省时物化继承值，任何情况下不再整体替换字典。
- **PPTX 图表缺陷（X-1/X-2/X-9）**：嵌入工作簿恒为静态参照件（5,346 B 样例数据）、类别族系列公式行范围错位（两点数据写成 `$B$2:$B$4`）、`c:pt idx` 恒为 `0` 且缺 `c:ptCount`——21 类型现在都带真实工作簿、逐列引用、重编号点序号与 `ptCount`。
- **`set_chart_data` 正确性**：pie/doughnut/bubble 单系列闸（工作簿写出器只写首个系列）、优先读 `c:ptCount@val` 而非数 `c:pt`（接受 OOXML 稀疏缓存）、既有引用与重建工作簿布局的一致性前置校验，以及填充空占位符段落时的 CT_TextParagraph 顺序（`a:pPr → a:r → a:endParaRPr`）。
- **Poppler 回退路径此前恒失败**：`-r {dpi}` 被当作单个 argv 传入，输出文件匹配又假设四位补零——两者均已修复，并补真跑回归用例（150 dpi 下 417×208）。
- **Monitor 命令 id 撞车**：`register` 可能在同一毫秒内覆盖既有 id；现在返回实际存储的 id（`-1`/`-2`/… 后缀）。
- **Read `offset_chars` 续读列硬编码 2000**，且 banner 措辞易被读成 `offset_chars` 与 `column_offset` 可同用；现已改为精确值并绑定所属行。
- **工作簿字节相等断言受挂钟影响而 flaky**（`rust_xlsxwriter` 把 `utc_now()` 写入 `docProps/core.xml`）；测试改为掩掉时间戳但仍拒绝真实差异。
- **Python CA 物化信任既有文件**：缓存的 CA 包现在会读回并校验哈希（不符即告警、删除、重写）；`os.environ.update`/`|=`/kwargs 也统一走大小写不敏感归一化。
- **PDF 创建不再依赖 LibreOffice**：外部转换器路径（及其安装提示）已删除；缺 CJK 字体或缺字时响亮报错并给出可执行指引，而不是产出损坏文档。
- **实机全量测试修复批（2026-09-13）——Office XLSX / PDF**：`pdf_insert_image` 现在接受整数/实数/间接 `/MediaBox`（此前 `as_f32` 只认 Real，导致所有普通 PDF 插入图片都失败于 `object has wrong type; expected type Real but found type Integer`）；`pdf_move_page` 的参数门不再互斥（`page_index` + `to_index` 单页、`page_indices` + `to_index` 整块，非法组合给可读错误）；`pdf_merge` 改为「`path` 为基准文档、`merge_paths` 依序追加其后」（此前会静默丢弃 `path` 自身全部页），缺基准文件时响亮报错；`pdf_delete_page` 拒绝删除最后一页（不再产出 0 页 PDF）；`pdf_replace_text` 在页面字体无法编码替换文本时用补充字体改写（拉丁走 base-14 Helvetica、非拉丁嵌入系统 CJK 子集），两者都不可行才中止且文件零改动；`read_mode=text` 的 `page_index` 生效（只读该页，越界报错）；xlsx 面不再谎称支持 `format`/`insert` 等（错误点名 xlsx 支持面并指向 `set_cell`）；xlsx 创建的同名工作表在写盘前校验、写入改为临时文件 + 原子改名（被拒的创建零残留、路径可复用）；xlsx 创建同时给 `sheets` 与 `csv` 改为显式报错；read 类非文件路径错误归一为结构化 `success:false`。
- **实机全量测试修复批（2026-09-13）——Office DOCX / PPTX**：DOCX `insert location="replace"` 真正替换锚点元素（此前载荷被丢弃、内容落到文末且仍报 `success:true`），锚点不存在时报错且文件零改动；`replace` 的 `find_text` 路径不再丢弃 markdown/blocks 载荷；`delete` 的 `element_type=paragraph|heading|image|any` 现在真删顶层元素（此前只清空文本），`heading` 误命中非标题段时响亮报错；`add_slide` 的 `title`/`content` 生效并写入布局占位符（此前静默丢弃），与 `source_slide_index` 同给报错；**行为变更**：PPTX `delete` 传 `element_type`/`table_index` 时只删该形状，**不再删掉整页**（删页请用 `delete_slide`）；markdown 的 `![alt](path)` 真正嵌入图片部件（此前替换成字面 `[Image: …]` 文本且无告警），失败图片按警告上报；含域代码（`{page}` 页脚、`toc`）的文档不再自锁（写入路径归一化 `<w:instrText>`，此前该文档之后任何编辑都被拒绝）；生成包不再写孤儿 `comments.xml` 与空 `word/media/` 目录项；**行为变更**：`replace_text` 的 `occurrence` 生效——缺省 `1` = 只替换首个匹配，`0` = 全部（此前无论取值都替换全部）；`format document` 的 `orientation=landscape` 真正交换页面轴（此前只写 `w:orient` 标记）；DOCX `read_mode=text` 按 `w:numFmt` 区分无序/有序列表（此前无序列表全部渲染成 `1.`）、并从 `document.xml.rels` 还原超链接 URL；markdown 建表补 `w:tblGrid` 列定义（此前 `python-docx` 把 3 列表读成 3×0）；markdown 的 `[text](url)` 写出真实 `w:hyperlink` 与外链关系，`>` 引用与 `blocks.quote` 统一为 `Quote` 样式；**行为变更**：`read_mode=info` 的 DOCX `words` 改为按文本内容统计（`docProps/app.xml` 属可选部件、生成器不写 `Words`，此前恒为 `null`；`pages` 仍为 `null`）；PPTX `stats.images` 只数 `ppt/media/` 条目（此前把 `ppt/slides/_rels/*` 也算作图片，单图 deck 报 11）；outline 对图片段与分页符段标注 `(image)`/`(page break)`（此前一律 `(empty)`）；PPTX 单元格格式给 `header_fill` 显式报错而非静默忽略；`read`/`info` 的文件不存在改走结构化 `success:false`。
- **访问面复核**：`Office` 的 `template_path`/`image_path`/`merge_paths`/`image_options` 文件目标、PDF `font_file` 与 markdown 图片目标均限制在工作目录内并设尺寸门（字体 64 MiB、图片 8 MiB、PDF ZIP 内容 500 MB）。- **环境变量不再被自动回写的 `null` 配置键遮蔽**：合并 CLI/文件/环境变量时，序列化为 `null` 的配置键现在视为**未设置**，`MCP_ALLOWED_ORIGINS` 等可选设置的环境变量在存储值仍为 `null` 期间正常生效。
- **实机全量测试修复批（2026-09-13）——Glob**：singular `pattern` 与 `exclude_patterns` 同时给出时不再丢弃 include 过滤（此前只要 exclude 非空，include 条件整体失效）；`use_regex=true` 对 singular 写法同样生效；`sort_by=size`/`modified` 的升降序与 `sort_order` 对齐；tree 模式 `[Summary]` 每个匹配条目只计一次（且不把被查询的根目录计入）；`modified_after`/`modified_before` 接受 `YYYY-MM-DD HH:MM:SS`，无法解析时明确报错而不再静默忽略过滤；前导 `**/` 视为 no-op（`**/*.txt` ≡ `*.txt`）。
- **实机全量测试修复批（2026-09-13）——Grep**：`multiline=true` 真正支持跨行匹配（整文匹配，命中记在起始行）；被 `max_file_size` 跳过的文件在 footer 中可见；`output_mode=brief` 输出描述承诺的行号；分页改为「多看一条」前瞻，末页不再提示并不存在的下一页（`Found at least N … showing M`；遍历完成时 `total` 为精确值）。
- **实机全量测试修复批（2026-09-13）——Read**：无 BOM UTF-16 启发式扩展到 **ASCII 为主、混排 CJK** 的样本（主导奇偶侧至少占半数码元、少数侧不超过其 ¼；纯 CJK 与 CJK 主序文件达不到该门槛，仍落在 UTF-8 桶、继续按 UTF-8 拒读并给 iconv 指引），同时保留二进制负例门；行内孤立 CR 显示为 `\r` 转义，不再泄漏裸 0x0D；`paths` 批量模式不再要求 `path`；编码错误文案删除无效的 `use mode="text"` 建议。
- **实机全量测试修复批（2026-09-13）——Diff**：`ignore_whitespace` 归一化全部空白（行首/行尾/行内）；summary 计数改为互斥口径（Added/Removed 只计纯增/纯删，Modified 计成对修改，三者和 == Total changes）。
- **实机全量测试修复批（2026-09-13）——Archive / 网络工具**：`Archive extract` 的 zip bomb 三门改为**预检前置**，被拒归档在目标目录零残留；单流归档 `list` 与 `extract` 产物命名统一（均去压缩后缀）；WebFetch `extract_mode=markdown` 保留 `<a href>` 链接目标（闭合标签名此前解析为空导致 `](url)` 丢失）；`WebSearch.num_results` 由 schema 固定 1–20，越界显式报错而非静默钳制。
- **实机全量测试修复（2026-09-13）——Bash / Monitor / SystemInfo / ExecutePython**：危险命令黑名单由 20 扩到 **22** 条（新增 PowerShell `Remove-Item` 带 `-Recurse`/`-Force` 组合、`Format-Volume`/`Clear-Disk`/`Initialize-Disk`/`diskpart`），保持「可配置 + 两步确认」语义且不误伤 `Get-ChildItem -Recurse` / `Remove-Item file.txt`；非法 `shell` 名不再静默回退默认 shell（显式报错并列出本平台合法取值）；缺装 shell 的 spawn 错误点名可执行文件与 PATH 提示；`async_mode` 的 `timeout` 明确为**看门狗**（杀进程树但保留超时前输出，终态 `timed out (killed by the timeout watchdog)`，超时原因进入 Monitor 历史）；Monitor `stream` 对已结束命令**立即**返回终态与缓冲输出；`SystemInfo` 未知 `sections` 名显式报错（core 块恒返回已文档化）；`ExecutePython` 的 `requests` 开箱可用（解释器自有 CA 物化路径获得**只读**资产豁免，写仍限工作目录）。

- **实机全量测试修复批（2026-09-14）——Office DOCX/PPTX + PDF**：全部 DOCX 产物都带一条悬空内部关系（`rId5 → commentsExtended.xml` 逃过了 D07 的部件剥离），包因此不是自洽 OPC，**没有任何**产物能被 python-docx 打开；写出口现在剔除「目标部件不存在」的全部关系（部件 ⇔ 关系 ⇔ `[Content_Types].xml` 保持一致），并以**产出的包**（而非打包前的批注登记表）判断文档是否真带批注，使批注部件「有则保留、无则清除」；**行为变更**：`create`/`add_slide` 传入所选布局渲染不了的 `title`/`content`（`blank` 两者都不渲染，`titleOnly`/`sectionHeader`/`centeredTitle` 不渲染要点）现在**响亮报错并点名布局**且零写入，不再 `success:true` 静默丢弃；PPTX `shape_index` 描述不再声称可替代 `replace` 的 `find_text`（它只收窄搜索范围，`replace` 仍需 `find_text`；重写整形状文本用 `replace_text`）；原子写失败的错误点名目标路径与可能原因（"文件可能正被其它程序打开或只读"），不再是裸 `拒绝访问。 (os error 5)`；`Office` read 面的全部参数守卫（`file_type`/`read_mode`、各 read_mode 的锚点参数、PDF 编辑专用参数）统一走结构化 `success:false` 载荷，不再返回按 `isError` 判定的裸文本。
- **实机全量测试修复批（2026-09-14）——`pdf_replace_text` 补充字体**：页面**任一** run 使用补充字体时，回退路径都会以「the supplementary font is already the font of the matched run」整体中止（即使该 run 不含命中串）；该守卫现在只对**命中**的 run 生效。

- **实机全量测试修复批（2026-09-14）——Bash / Git / 工具 schema（RUN-10A）**：**危险命令检测感知生效 shell**——调用方给 `shell="powershell"`/`"pwsh"`（或 `shell_path` 指向 PowerShell、`shell_arg=-Command`）时，裸 cmdlet（`Remove-Item -Recurse -Force <dir>`、`Format-Volume`、`Clear-Disk`、`diskpart`）与包裹形式（`powershell -Command "…"`）同样命中 21/22 号模式并走两步确认（此前裸 cmdlet 会被直接执行，属安全门控绕过）；cmd/sh 下的同一文本行为不变，`Get-ChildItem -Recurse`/`Remove-Item file.txt` 不误伤；**>≈64 KB 输出的同步命令不再误报超时**——stdout/stderr 与子进程退出并行读取（此前先 `wait()` 后 `read_to_end`，写端被管道缓冲阻塞，0.2 s 的命令白等 30 s 后转后台），超时转换路径把已读字节随管道一并交给监控，预超时输出不丢不重；**Git 两引擎口径一致**——内置引擎不再注入进程级 `GIT_CONFIG_NOSYSTEM=1`，system 引擎不再为子进程置空 `GIT_CONFIG_GLOBAL/SYSTEM`：两引擎与用户 `git` 使用同一配置链（`core.autocrlf` 归一化一致，CRLF 工作树 diff 计数与本机 `git diff` 相同；修复前 26778/16989 原始口径 vs 10809/1020 归一化口径），system 引擎 `status format=porcelain` 在清洁仓库补 `## clean`；**工具 schema 去掉非标准 `format` 注解**——`tools/list` 单点后处理递归剥离 schemars 为 Rust 整数/浮点基元生成的 `format`（`uint`/`double`/`int32`…），消除客户端校验器的 `unknown format … ignored` 告警，类型/边界/描述原样保留、20 个工具数不变；**文档同步**——`remote` 门禁表述统一（list 属读、add 属网络：api×2 与 AGENTS 对齐 user-guide）、Git 配置视图与行尾口径（security×2 / user-guide×2 / architecture×2 / AGENTS）、Monitor 运行态 `stream` 跟随语义与完成态 300 s 保留期（user-guide×2）。

- **实机全量测试修复批（2026-09-14）——Office DOCX/PPTX + XLSX（RUN-10B）**：产出的 DOCX 现在带 OPC 读者解析样式所依赖的默认标记（`Normal` 标 `w:default="1"`，并补 character/table/numbering 三类默认样式；此前 python-docx 的 `paragraph.style` 返回 `None`、`.style.name` 抛 `AttributeError`，归档产物 **93/93** 命中，属写入路径的长期缺陷）；markdown 列表改为真正的 Word 列表（`w:numPr` + `w:ilvl`，每个有序列表独立编号实例、计数从 1 重启），不再是字面 `• `/`1. ` 文本，且嵌套层级保留（解析器此前量的是 trim 后行的缩进，三级都落在 `left=720`）；由 `chart` 元素生成的图表部件补写每系列类别缓存 `c:ser/c:cat`（生成器只把类别写进类目轴与内嵌 workbook，自产图表缺了 PowerPoint 自产图表必有的缓存），`set_chart_data` 因而可同步改写；XLSX `read_mode=text` 的表格把单元格 `|` 转义为 `\|`、换行转 `<br>`，并补 GFM 分隔行（未转义的竖线让面向 agent 的文本列错位、换行把一行断开）；XLSX 公式护栏不再承诺「显式确认」——`OfficeParams` 并无该参数，文案改为说明重建会丢公式、该操作不支持；schema 描述把 `properties.comments`/`category` 标注为 docx/pptx-only（与 PDF-only 字段同口径）；`read_mode=images` 写明多页 PDF 逐页**全**渲染（拒绝 `page_index`，图像 token 随页数增长）；`Archive` 描述写明 append 面（zip 与 tar 家族；单文件流拒绝追加）。

## [0.5.0] - 2026-09-10

### 破坏性变更
- **新增 `Office` 工具**：所有办公文档操作收拢进独立的 `Office` 工具，共 17 个 operation——`read`、`create`、`create_from_template`、`replace_text`、`insert`、`replace`、`delete`、`format`、`insert_table`、`insert_image`、`delete_slide`、`set_cell`、`pdf_delete_page`、`pdf_insert_image`、`pdf_insert_text`、`pdf_replace_text`、`pdf_merge`。
- **Read/Edit/Write 的 office 模式与参数移除**：Read 的 `doc_text`/`doc_with_images`/`doc_images`/`ppt_text`/`ppt_images`/`pdf_text`/`pdf_images` 模式与 `sheet_name`/`image_dpi`/`image_format` 参数，Edit 的 `office_*`/`pdf_*` 模式与办公字段（`file_type`、`markdown`、`find_text`、`location`、`element_type`、`format_type`、`image_path`、`slide_index`、`page_index`、`merge_paths`），Write 的办公创建参数（`file_type`、`docx_paragraphs`、`xlsx_sheets`、`pptx_slides`、`ipynb_cells`、`office_markdown`、`office_csv`）全部移除。旧调用返回迁移指引（如 `call Office with operation="read"`）。Read 现仅文本/媒体，Edit 保留 5 个文本模式，Write 仅文本。
- **`Clipboard` 工具删除**：剪贴板工具及其 `arboard` 依赖已删除。
- **`--mcp-transport sse` 移除**：MCP 传输现仅支持 streamable HTTP。原 `sse` 模式为 stateful + SSE 流，已不复存在——`--mcp-transport` 仅接受 `http`，`config.json` 含 `"mcp_transport": "sse"` 启动即失败，`PUT /api/v1/config` 返回 400，WebUI 配置下拉仅剩 `http`。streamable HTTP 为 stateless + JSON 响应（协议内建 SSE 回退仅用于早发通知）。

### 新增功能
- **Read 文本输出形态**：新增 `output_format` 参数（`"text"` 默认，`"json"` 旧版兼容回退）。文本形态渲染纯文本内容，带 `[File info: total_lines=..., lines_displayed=..., hint: start_line=... end_line=...]` 页脚并报告被截断行；批量读取以 `=== <path> ===` 分隔；错误渲染为单行 `Error: <msg>`。
- **Read 尾部读取**：`start_line` 接受负值从文件末尾倒数（如 `-100` 读最后 100 行，绝对值上限 500）；负值不能与 `end_line`/`offset_chars` 组合。
- **Grep offset 分页**：新增 `offset` 参数与分页提示（`More matches available: use offset=N (total ≥ M)` 与 `[Truncated: results limited to the first N matches]`）；数量经 `Found N matches across M files` 汇总行报告。
- **Grep 文本输出形态**：`output_format` `"text"`（默认，纯文本 + `=== file ===` 头 + 匹配行或 `file: [行号列表]`）；`"json"` 为旧版兼容回退。
- **Glob 文本输出形态**：`output_format` `"text"`（默认）渲染每行一路径的扁平列表（目录以 `/` 结尾）或两空格缩进树形，均以 `[Summary: N files, M dirs, truncated: bool]` 页脚结尾；统计字段经 `output_format="json"` 获取。
- **Bash 长输出落盘快照**：输出超过 `max_output_chars` 时，完整输出保存到临时快照文件，响应包含 `[Full output saved]` 块（`output_path`/`output_size_bytes`/`next_step` 提示；30 分钟 TTL + 启动孤儿清扫）。
- **Bash 异步启动消息**：异步命令报告真实子进程 `pid` 与 `next_step` 提示（仅需要时轮询 Monitor 工具）。
- **Bash 超时提示**：超时错误追加 `Tip:` 指引 `async_mode=true` + Monitor 工具。
- **Monitor 尾部预览**：wait 结果追加 `[output tail, last N lines]`（≤50 行）；stream 模式在缓冲超过 `max_lines` 时显示截断横幅。
- **Monitor 哨兵退出码**：`-9`/`-15`/`-2` 在 wait 输出中翻译为可读描述。
- **WebSearch 引用提醒**：输出携带顶层 `note` 字段——空结果为 "No search results found."，否则为引用提醒。
- **WebFetch 正文说明**：text/markdown/html 输出前置说明提取模式与引用提醒的 note。
- **Edit 错误消息增强**：old/new 相同早退、not-found 提示（含行尾差异提示）、occurrence 超限提示。
- **`Office` operation 扩至 22 项（发布后补记）**：0.5.0 发布的 17 项之外新增——`add_slide`、`move_slide`、`set_notes`、`set_properties`、`merge_documents`；同时 DOCX 获得结构化内容/格式化模型、PPTX 获得元素级建页与包级页面编辑，`read_mode=outline` 提供结构清单。
- **`Office` DOCX 结构化内容（`blocks`）（发布后补记）**：`create`/`create_from_template`/`insert`/`replace` 接受结构化块模型——paragraph、heading（1~9 级）、list（真编号）、table、image、page_break、toc、hyperlink、quote、code——不再只依赖 markdown；`blocks` 与 `markdown` 互斥（同给报错）。生成文档注册 Heading1..9/Title/Subtitle/Quote/CodeBlock/Hyperlink 样式基线。
- **`Office` DOCX 格式化、表格、图片与文档级元素（发布后补记）**：`format_options` 提供四类结构化格式——text（字体/字号/颜色/高亮/下划线/粗斜/删除线/上下标；字符区间按 run 切分，不触碰超链接与图片）、paragraph（对齐/缩进/行距/段前段后）、table（合并/底纹/边框/列宽/内边距/对齐）、document（纸张/方向/页边距、含 `{page}`/`{numpages}` 域的页眉页脚、起始页码）；`insert_table` 新增 `table_options`，`insert_image` 新增 `image_options`（单边保持比例），`replace`/`delete` 新增 `location="block_below"` / `"block_between"`（配 `end_text`）整块重写。
- **`Office` PPTX 元素级建页（发布后补记）**：`slides[].elements`（及 `add_slide` 的 `elements` 参数）可生成定位文本框（字体/对齐/项目符号）、表格、图表（21 类型）、图片、形状、连接线、纯色/渐变背景与演讲者备注；`title`/`content` 与 `elements` 可并用，`elements` 追加在上。
- **`Office` PPTX 包级页面编辑（发布后补记）**：新增 `add_slide`（追加/插入生成页，或复制既有页——图片与图表部件随页搬运）、`move_slide`（页序重排）、`set_notes`（写/清演讲者备注）；均为增量改写，未涉及部件逐字节不变。
- **`Office` `read_mode=outline`（发布后补记）**：DOCX 输出标题树与段落/表格索引（`[pN]`/`[tN]`，可直接用于编辑选择器）、段落清单、表清单、图片计数与目录域探测；PPTX 逐页输出布局、形状清单（`shape[N]`，与 `shape_index` 同一寻址顺序）、表格与备注；清单按 200 条截断并附提示。
- **`Office` DOCX 合并与文档属性（发布后补记）**：`merge_documents` 把一至多个 DOCX 源追加到既有目标（缺省每个源前插分页；样式以首份为准；图片重编号；源编号重基；外部超链接重编号；含字段域的源被拒绝）；`set_properties` 以 zip 级单部件改写写入 DOCX/PPTX 核心属性（`title`/`author`/`subject`/`keywords`/`comments`/`category`），其余部件逐字节保留。
- **`Office` PPTX 寻址与编辑深化（发布后补记）**：`shape_index` 按 `p:spTree` 顺序寻址形状（与 `read_mode=outline` 同序），用于 `format`/`delete`/`replace`；PPTX `format_options` 写入白名单 `rPr`/`pPr` 属性并支持纯色/渐变背景（6 个内置方案）；`format_type="hyperlink"` 设置/删除/列出本页超链接；`add_slide` 的 `layout` 同时支持 crate 预设名与目标 deck 自带布局名（未知名会列出可用布局）。
- **`Git` 内置引擎——无需安装系统 git（发布后补记）**：`Git` 工具现在随二进制携带 vendored libgit2 引擎（`git2` 0.21），在未安装 git 的机器上全部 action 可用。`engine` 决定读类路径：`auto`（默认）在装有系统 git 时走系统 git、否则回落内置引擎——CLI 路径未实现的读操作（`tag`、`blame`、`remote`）一律走内置引擎；`libgit2` 强制内置引擎、`system` 强制 git CLI（其不能执行的 action 返回明确指引，不再是「Invalid git action」）。写与网络 action 一律走内置引擎；CLI 透传参数 `options` 需要 `engine="system"`。
- **`Git` 写操作（发布后补记）**：新增 `init`、`add`（`paths`/`all`）、`commit`（`message`、`all`、`author_name`/`author_email`；处于合并态时以双亲提交完成合并）、`branch` 与 `tag` 的建立/删除（`name`/`create`/`delete`/`force`/`start_point`）、`config`（仓库级 `user.name`/`user.email` 读写，`core.autocrlf` 可读）、`checkout`（`target`/`create`/`start_point`/`force`）、`merge`（`rev`、`sub_action` start|continue|abort、`no_ff`；冲突保留 MERGE_HEAD，由 `commit` 或 `merge continue` 收尾）、`reset`（`mode` soft|mixed|hard）与 `stash`（list/push/pop/apply/show/drop；`pop` 冲突不丢弃条目）。写操作**默认关闭**，按部署经 `--git-allow-write` / `MCP_GIT_ALLOW_WRITE` / `"git_allow_write": true` 显式开启；写路径必须落在工作目录内。
- **`Git` 网络操作（发布后补记）**：新增 `clone`、`fetch`、`pull`、`push` 与 `remote`（list/add），远端仅限 `https://` 或本地路径（`http://`、`ssh://`、`git://` 一律拒绝并给出说明）。网络操作**默认关闭**（`--git-allow-network` / `MCP_GIT_ALLOW_NETWORK` / `"git_allow_network": true`）。clone 的源可为任意本地路径；`fetch`/`pull`/`push` 的本地对端与 clone 目标必须落在工作目录内。每个 https URL 先过与 Web 工具同一套 SSRF 校验，配置 `git_allowed_hosts` 时还须命中该主机白名单（校验顺序：scheme → SSRF → 白名单）。`auth {username, password}` 凭据绝不回显，URL userinfo 在结果与错误中脱敏。

### 变更
- **工具数保持 21**：基线 21 − Clipboard + Office。
- **`Office` 默认禁用**：加入 `--disable-tools` 默认列表；coding/data_analysis/system_admin/full_power 预设会启用它。
- **`AskUser` 默认禁用**：加入 `--disable-tools` 默认列表并从 `minimal` 预设移除；依赖客户端 MCP elicitation 能力（`elicitation.form`），未声明该能力的客户端立即失败并给出专用文案。
- **Bash 异步长输出落盘**：异步命令输出超过 `max_output_chars` 时，完整输出保存到系统临时目录（`temp_dir()/rust-mcp-server-output/`），Monitor `wait`/`stream` 响应追加 `[Full output saved]` 块（`output_path`、`output_size_bytes`、Read 分页 `next_step` 提示、`cleanup:` 阅读后删除提醒；30 分钟 TTL）。
- **Web 双工具**：WebFetch/WebSearch 改用浏览器 User-Agent（替换原 bot UA）；WebFetch 在 `extract_mode="text"` 下对 `text/plain` 与 `text/markdown` 原样返回；WebSearch 错误按四个前缀分类——`Search timed out:`、`Search failed (network):`、`Search failed (authentication):`、`Search failed:`——并保留原始信息。
- **Archive 多格式**：新增 tar/tar.gz/tgz/tar.zst/tar.xz/tar.bz2 与单文件流 gz/xz/bz2/zst，以及 7z（创建仅 LZMA2 + 可选 AES-256；头加密为尽力而为；不支持追加）。ZIP 读取面支持 bzip2/lzma/ppmd/deflate64，创建面支持 deflate/zstd/bzip2/none；非 UTF-8 ZIP 条目名按「UTF-8 → GBK → CP437」解码。新增参数：`format`、`max_uncompressed`、`max_entries`、`compression_method`、`include`、`overwrite`、`list_limit`（默认 1000）、`exclude`、`timeout_secs`（默认 600，0 = 不限）。解压保留 ZIP 炸弹防护（总 1 GB / 单条 100 MB / 10,000 条目 / 100× 压缩比——压缩比门仅适用于 ZIP）。
- **Read 媒体交付**：`mode="media"` 将 BMP/TIFF/ICO 在可解码时归一为 PNG（PNG/JPEG/GIF/WebP 原样返回），单图超过 8 MB 前置拒绝并给出可操作指引，meta 新增 `delivered_format`/`converted_from`/`hint`；SVG/AVIF/HEIC 返回转换指引而非图片块。
- **MCP SDK 升级至 rmcp 3.2.0**（自 1.8）：对齐 MCP 2026-07-28（旧客户端仍会协商降级），stateless HTTP 传输 + JSON 响应，`resultType`/MRTR（多轮工具请求）透传。服务器不再 pin 协议版本 `2024-11-05`，改由 SDK 协商。内部 `rmcp::model::Content` 类型迁移为 `ContentBlock`；工具 schema 与输出不变。
- **MCP 请求体上限**：单个 MCP 请求上限 256 MiB（rmcp 默认为 4 MiB），可容纳两个 100 MiB 的 `Write` 负载加 JSON 开销；更大的批量需拆分为多个请求。
- **`WebFetch` 重定向安全跟随（逐跳重校验）**：301/302/303/307/308 现在手动跟随，最多 5 跳（此前以 3xx 状态直接失败；整个跟随循环受 120 秒总时限约束）。每一跳都按同一套公网地址规则重新校验（scheme 白名单、回环/私有 IP 拒绝），并按该跳解析出的地址重新固定解析地址后才发出请求——因此重定向可把 `https` 降级为 `http`，但绝不会跳到私有、回环或非 http(s) 地址；3xx 的 `Location` 头缺失时不跟随、仍按非 2xx 状态失败；`Location` 无法解析时返回解析错误。跟随链终点与请求地址不同时，响应新增 `final_url` 字段。
- **`WebFetch` 的 `extract_mode="text"` 改为返回正文**：除 `text/plain`/`text/markdown` 外的页面不再整页剥离标签转纯文本，而是抽取正文（readability 抽取，剔除导航/侧栏/页脚）；响应体超过 8 MB 时跳过抽取，抽取不到正文时回退到原先的整页标签剥离，抽取结果为空时提示页面可能需要 JavaScript 渲染。
- **`WebSearch` 后端可配置**：`--web-search-provider`（env `MCP_WEB_SEARCH_PROVIDER`）选择 `duckduckgo`（默认）或 `moonshot`（远端 API，无默认端点），后者用 `--moonshot-search-url` / `MCP_MOONSHOT_SEARCH_URL` 与 `--moonshot-api-key` / `MCP_MOONSHOT_API_KEY` 配置。moonshot 任何失败只记一条 warn 日志（仅含 provider、错误分类与 HTTP 状态码），随后回退 DuckDuckGo；响应新增 `provider` 字段标明实际服务的后端，结果可含 `date`/`site_name`。key 不落盘 `config.json`、不进日志、不经 WebUI 回显——建议优先用环境变量（CLI 参数会出现在进程列表中），且不要在端点 URL 的 query 中夹带凭据（该 URL 会落盘）。
- **`WebSearch` 的 `region`/`language` 仅对 DuckDuckGo 生效**：两个过滤参数只传给 DuckDuckGo 后端，moonshot 后端无对应参数。
- **第三方声明更新**：`THIRD_PARTY_NOTICES.md` 记录重定向跟随的算法结构来源（Kimi Code），并新增 Rust 依赖一节（`dom_smoothie` 0.18.1，MIT），含其传递依赖中的 MPL-2.0 组件与 GPL-3.0 兼容说明。
- **相对路径在两侧统一以 `working_dir` 为基准解析**：相对输入此前在「进程当前目录（CWD）下可解析」时按 CWD 解析（既有路径快速路径）、否则按 `working_dir` 解析；写面（`ensure_path_within_working_dir`）与读面（`resolve_path`/`resolve_read_path`）现在统一将相对输入锚定到 canonical `working_dir`——进程工作目录不再参与路径语义。CWD 与 `working_dir` 不同时的可见变化：工作目录内合法相对写入不再被误拒；结果不再依赖启动目录（`out/..`、junction 尾随 `..` 折回 `working_dir` 本身）；相对写入不再落到 CWD 下同名文件（目标漂移修复）；相对读取改读 `working_dir` 侧（仅 CWD 下存在的相对路径现在报 `File '<path>' does not exist`；`working_dir` 无法 canonicalize 时相对读取改为快速失败并报 `Invalid working directory`，绝对输入不受影响）。收紧：经 CWD 折返的 `..` 输入现在按「工作目录外」拒绝（如 `../<工作目录内既存文件>`、从工作目录内子目录执行裸 `..`）。工作目录侧既存的 NTFS ADS 目标（`file.txt:stream`）现在可达，与 CWD == `working_dir` 既有行为一致（落点仍在 `working_dir` 内）。
- **Read 索引语义重写**：`start_line`/`end_line` 改为 1-based 含端（默认 1/500）；`start_line: 0` 现为显式报错；`highlight_line` 1-based 且等于显示行号；`line_numbers` 默认翻转为 `true`（传 `false` 回退旧行为）。旧 `(0, 500)` 行集与新默认 `(1, 500)` 等价。
- **Edit CRLF 行尾往返**：纯 CRLF 文件的 `string_replace` 现在按 LF 视图匹配（与 Read 显示视图一致），写回时物化 CRLF；混合行尾逐字节原样保留。
- **Grep 大小写敏感默认翻转**：`case_sensitive` 默认改为 `true`（传 `false` 则大小写不敏感）。
- **工具描述契约化重写**：Glob/Read/Grep/Edit/Write/Bash 工具描述与真实行为对齐（1-based 语义、分页、输出形态、异步指引、模式决策树）。
- **文档同步**：README/README-zh、user-guide（中英）与 api（中英）按代码实态更新——Read 索引语义、Grep 分页/默认值、Glob 文本形态、Bash 命令审查模型。
- **Clippy 存量清理**：15 个文件 38 处 clippy 1.98 存量违规机械修复（零行为变更）。
- **排序/日志级别改为自绘下拉（发布后补记）**：两个下拉由内置 `NeonSelect` 组件自绘（原生 `<select>` 保留为隐藏的值源），弹层跟随页面主题，不再是系统原生菜单。
- **工作目录显示去除 `\\?\` 前缀（发布后补记）**：WebUI 配置弹窗仅在显示层剥离 Win32 扩展长度路径前缀——存储值与 API 载荷不变，因此不改字段直接保存仍不产生 `changes`、不要求重启。
- **「浏览」按钮改为粘贴路径提示（发布后补记）**：浏览器无法从目录选择器返回绝对路径，故删除该按钮；工作目录字段改为提示粘贴完整绝对路径。
- **`FileOps` rename 相对路径目标解析修复（发布后补记）**：裸名目标现在按源文件所在目录拼接（与 `copy`/`move` 一致），含分隔符或绝对路径的目标走共享解析器，目标缺失的错误归因也修正到正确一侧（`Target directory` 与 `Source file` 区分）。
- **`FileOps` rename 对已存在目标默认不再覆盖（发布后补记）**：rename 现默认 `conflict_resolution="skip"`，报错文案与 `copy`/`move` 一致；传 `overwrite=true` 才替换目标。
- **`ExecutePython` 沙箱在 `\\?\` 持久化工作目录下修复（发布后补记）**：Rust 侧与内嵌 Python 侧在边界比较前统一剥离扩展长度前缀（工作目录外的路径仍全部拒绝）。
- **WebUI 工具搜索支持中文与模糊匹配（发布后补记）**：工具筛选现支持中文检索（描述内容可检索）与模糊匹配——多关键词按 AND 组合、关键词可按子序列命中工具名；无匹配时显示提示占位而非空白页。
- **Bash `cwd` 相对路径基准（发布后补记）**：`cwd` / `working_dir` 的相对输入现与其余工具一致，以服务器工作目录（`working_dir`）为解析基准（此前相对路径实际以服务进程 CWD 参与越界比较，工作目录内的相对子目录几乎必然被误报越界）；解析结果同时作为子进程的当前目录。工作目录内不存在或非目录的 `cwd` 分别返回 `does not exist` / `is not a directory`（工作目录外的路径仍返回原越界文案）；越界拒绝机制本身不变。

### 行为收紧
- **`Write` 拒向 office 扩展名写文本**：向 `.docx`/`.pptx`/`.xlsx`/`.pdf`/`.ipynb` 写文本（或传入已移除的办公参数）现在返回指向 Office 工具的迁移指引，不再把文本写进 Office 文件。注意：这也包括向 `.ipynb` 写纯 JSON 文本。
- **`Office` 创建拒绝覆盖**：目标文件已存在时 `operation="create"` 与 `create_from_template` 直接失败（与 `Write` 的 `new` 模式一致）。
- **不推送 `tools/list_changed`**：服务器不再声明 `tools.listChanged` 能力，也不推送 `notifications/tools/list_changed`（stateless 传输会丢弃通知；1.8 版本同样未送达）。客户端应按需重新列出工具。
- **Archive 解压对截断/损坏归档明确报错**：截断或损坏的归档现在返回明确错误，不再静默写出部分输出文件。
- **Archive 解压写入全格式原子化**：条目先写入目标目录内的临时文件、成功后原子改名——解压失败或归档损坏绝不会截断或覆盖既有目标文件，也不残留临时文件。
- **Archive `append` 拒绝错误密码**：向已加密 ZIP 追加时，用提供的密码校验既有条目——密码错误直接报明确错误，不再产生「各条目使用不同密码」的归档。

### 移除
- **MCP 传输模式配置项移除（发布后补记）**：`--mcp-transport` 参数与 `MCP_TRANSPORT` 环境变量、`config.json` 字段、`GET`/`PUT /api/v1/config` 的 `mcp_transport` 字段以及 WebUI 配置表单行全部删除——传输现仅 streamable HTTP。旧版本遗留 `"mcp_transport"` 键的 `config.json` 可正常加载（未知键被忽略），下次启动重写该文件时该键消失；`PUT /api/v1/config` 携带该键返回 200 且 `changes` 为空。此项取代本节上文「`--mcp-transport` 仅接受 `http`」的当时口径。

### 修复
- **Bash 长输出流式落盘、内存有界**：异步命令输出超过内存上限后边执行边写入临时文件（每流内存保留 64 KiB），结束后由原子改名组装为快照。
- **Bash 遇非法 UTF-8 不再静默停收**：非法字节序列（如中文 Windows 下的 CP936 输出）按 U+FFFD 解码，其余输出全部保留；此前在首个坏字节处静默停止收集。
- **父目录待创建的合法写路径不再误拒**：`Write`/`Edit`/`FileOps`/`Archive`/`Office` 等写类路径现在接受工作目录内、父目录尚不存在的目标（写入时创建父目录）；此前这类路径可能被误判为「outside working directory」。
- **启动不再被输出快照孤儿清扫阻塞**：清扫在后台执行，陈旧快照文件不再延迟服务器启动。
- **WebUI `PUT /api/v1/config` 幂等（重启相关字段）**：提交任一重启相关字段（`mcp_transport`、`mcp_host`、`mcp_port`、`webui_host`、`webui_port`、`log_level`、`working_dir`）与当前值相同时，不会出现在 `changes` 中，也不置位 `restart_required`；`max_concurrency` 与 `system_prompt` 不置位 `restart_required`（同值提交时仍会出现在 `changes` 中）。
- **WebUI 日志流接入服务端日志事件并默认收起（发布后补记）**：配置面板的日志流经 SSE 接入服务端日志事件（本 crate、INFO 及以上、单条按字符截断至 512），面板默认收起。
- **工具弹窗在中文界面显示中文说明（发布后补记）**：工具信息/使用说明弹窗不再被接口英文描述覆盖；字典缺失时仍回落到接口文本。
- **`Edit` 单次调用内按输入顺序执行（发布后补记）**：单次调用中的多个操作此前并发执行、各自基于调用前快照，导致同一文件上的多个操作静默丢失更新（每个操作却都报成功）；现严格按输入顺序执行，后操作基于前序操作结果（preview 与行号语义为累计视图）。跨文件的结果顺序不变。
- **`Write` 同目标文件的条目串行写入（发布后补记）**：单次调用中的多个条目此前并发写入，`append` 可能被并发的 `overwrite` 截断吞掉（两者仍都报成功）；现按解析后的目标路径分组、组内按输入顺序串行，不同文件仍并发，结果数组保持输入序。
- **Bash 对 cmd 族原样传递命令串（发布后补记）**：Windows 上命令串此前先按 CRT 规则转义再交给 `cmd /C`，带引号的参数被双重转义（`echo "hello world"` 返回 `\"hello world\"`）；cmd 族现按原样接收命令串，引号逐字节保真，`powershell`/`pwsh` 维持原有转义。
- **Bash 控制台输出按正确编码解码（发布后补记）**：中文 Windows 下 `cmd` 与子进程的 GBK（CP936）输出此前被解码为 U+FFFD 替换字符；现按「严格 UTF-8 → GBK → 替换字符兜底」解码（同步输出与异步快照/流式捕获路径一致）。此项取代上文「CP936 输出按 U+FFFD 解码」的旧口径；无法解码的字节仍回退 U+FFFD、收集不中断。
- **Bash 确认提示改用对外工具名（发布后补记）**：黑名单与脚本执行的确认文案现为 `Bash`，不再是内部名 `execute_command`。
- **`Diff` 的 `git_diff_file` 在服务器工作目录不是 git 仓库时可用（发布后补记）**：仓库发现改从目标文件的父目录出发（不再以服务器工作目录为 cwd），相对路径改用 canonical 前缀剥离（消除 `\\?\` 前缀、大小写与斜杠形态差异导致的误判）；工作目录位于仓库外、目标文件位于其子目录仓库内的部署形态现可正常对比工作区与 HEAD；未跟踪文件仍返回明确错误。
- **`Read` 对未识别扩展名先做内容嗅探（发布后补记）**：扩展名未识别（无扩展名、`.dat` 等）的文本文件此前在 auto 模式下被误判为 binary 而拒绝；现对首 8 KiB 做嗅探（NUL 字节、严格 UTF-8、控制字符比例），判定为文本即正常读取，binary 报错文案同时指引 `mode="text"` 与 `mode="media"`。`mode="text"` 强制路径行为不变。
- **`FileStat` 对嗅探为文本的文件报告 `is_text: true`（发布后补记）**：未识别扩展名同样接入 8 KiB 内容嗅探，无扩展名或 `.dat` 的文本文件现返回 `is_text: true` 与对应计数（二进制内容仍为非文本）。
- **Office pptx 读取不再重复列举形状文本（发布后补记）**：上游 `ppt-rs` 的 `all_text()` 会把标题/正文形状同时计入 `title`/`body_text` 与 `shapes`，导致 `Office` 读取中每段形状文本出现两遍；现按形状遍历一次收集文本，`ppt_text` 与 `ppt_images` 两条读取通道中每段文本恰出现一次；表格渲染不变。
- **`Monitor` 的 `signal` 在 Windows 上真正终止进程树（发布后补记）**：`terminate`/`interrupt` 此前用不带 `/F` 的 `taskkill /T`，对控制台进程无效——调用报成功但进程树仍存活；现三值统一以 `taskkill /T /F` 强制终止整个进程树，`taskkill` 失败、未记录 PID 或信号名非法时返回错误（不再伪造完成状态与成功文案），失败摘要按控制台代码页解码（不再乱码）；成功文案改为「已发送信号、用 wait 确认最终状态」，`wait` 的哨兵与文案不变。
- **ZIP 条目使用源文件修改时间（发布后补记）**：`Archive` create/append 现在为每个条目（文件、目录条目、追加条目）写入源文件本地时区的 mtime；此前所有条目显示的是打包时刻的 UTC 值并标注 `(local time)`（整体偏移一个时区、且全部相同）。源 mtime 缺失或超出 1980–2107 时沿用默认时戳（旧行为）。
- **`NotebookEdit` 归一化 cell 源行（发布后补记）**：`write` 现在与 `add_cell`/`edit_cell` 一致地为每行补行尾 `\n`，同一 cell 无论由哪个操作创建，渲染结果一致。
- **`WebSearch` 不再把后端失败呈现为空结果（发布后补记）**：DuckDuckGo 响应解析不出结果、且页面既无 `result__a` 标记也无 "no results" 字样时，`note` 现在追加警告（可能为反爬挑战页或网络问题；零结果未经后端确认）；配置后端失败且 DDG 回退也为空时，警告包含主失败类别。
- **`ppt_images` native 提取不再输出幻影空页（发布后补记）**：OOXML 关系判据曾把 `slideMaster`/`slideLayout`/`slideUpdateInfo` 等以 `slide` 开头的同族关系类型当作幻灯片，导致每个 PPTX 多出一条空 `## Slide N+1` 且 `slide_count` 多 1；现在关系类型精确匹配、且仅 `slide<N>.xml` 目标计入。
- **`Monitor` 对已完成命令的 `signal` 直接报告最终状态（发布后补记）**：发送前先读命令已记录的 exit code，已完成命令返回「already completed with <状态>; no signal was sent」，不再对过期 PID 调用 taskkill 报错（同时消除 PID 复用误杀无关进程的极小风险）。
- **DOCX 编辑保留既有图片字节（发布后补记）**：全部 docx 编辑路径（`replace_text`、`format`、`insert`、`replace`、`delete`、`insert_table`、`set_cell`、`insert_image`、块替换、`merge_documents`、`create_from_template`）此前会把文档既有 `word/media/*` 写成 0 字节——并把多张不同图片去重成一个空部件——因为 `docx-rs` 的读模型不把媒体字节放回图片节点；现在全部 docx 编辑统一经同一写包步骤，在打包前按读模型回贴原字节（覆盖正文、页眉与页脚）。两项边界如实声明：① 不同部件（如页眉与正文）在同一关系 id 下引用不同图片时，该歧义 id 保持原（空）部件；② 脚注/批注/文本框内的图片仍在上游收集器覆盖面之外。
- **DOCX 标题成为真实标题样式（发布后补记）**：生成文档只引用 `Heading1..9` 样式名却未注册样式定义，标题实为加粗正文——Word 导航窗格与目录不可见，读回即丢标题；现注册样式基线（Heading1..9/Title/Subtitle/Quote/CodeBlock/Hyperlink，显式字体/颜色），标题可回读为 `#` 标题，`format_type=heading1..6` 一并生效。
- **PPTX `replace_text` 保真化并让 `slide_index` 生效（发布后补记）**：替换此前经 `import_pptx` → `save` 整包重建——哪怕只改一个词也会丢失图片/图表/备注并重置每页布局；现在就地改写幻灯片 XML、保留包内其余内容，并让 `slide_index` 生效（缺省 = 全部页，与既有替换范围一致），`preview` 逐页报告替换数。
- **PPTX 页删除改为定点寻址 + 写前断言（发布后补记）**：`delete_slide` 此前按「页部件号 = 页索引 + 1」假设重建相关登记，可能删错关系、把 `presentation.xml` 改坏或留下悬空引用——且仍报成功。现经 `p:sldIdLst` + rels 定点解析该页，就地删除部件/rels/Override/`p:sldId` 条目与（未被共享的）notes 且不重编号其余页，并在写前做包级一致性断言（不一致即报错、零写入）。
- **PPTX 图片关系与页复制（发布后补记）**：`insert_image` 此前写出的 `../../media/...` 关系目标解析到了包外；现为 `../media/...`，且保存前校验该页全部引用可解析。`add_slide` 用 `source_slide_index` 复制页时也会保留 `TargetMode="External"` 关系（外链超链接/图片），不再把它们变成缺失部件。
- **`Office` `create` 写入真实文档属性（发布后补记）**：生成的 DOCX/PPTX 此前带 `unknown`/`pptx-rs` 之类 creator 与占位或失真时间戳（docx：1970-01-01；pptx：相差 17 天的日期）；现 `created`/`modified` 取生成时刻，creator 取 `properties.author` 或环境用户名，绝不写库实现名。
- **`Diff` `git_diff_file` 改由内置引擎执行（发布后补记）**：该模式不再调用 `git rev-parse --show-toplevel` / `git show HEAD:<path>` 子进程；改为从目标文件所在目录向上发现仓库，并用内置 libgit2 引擎读取 HEAD blob，因此在未安装系统 git 的机器上同样可用（在既有「不依赖工作目录」的发现改造之上）；未跟踪文件的报错文案保持不变。
- **`Git` 匿名 `fetch`/`pull` 可用（发布后补记）**：把 URL 或本地路径作为 `remote` 传入时恒失败并报 `'+refs/heads/*' is not a valid refspec`——libgit2 1.9.7 拒绝「通配且无目标」的 fetch refspec。匿名 fetch 现发 `+HEAD`（即 `git fetch <url>` 形态，写入 FETCH_HEAD），fetch 报告与 pull 目标改为文本解析 FETCH_HEAD，该形态写出的空 ref 名不再触发 panic。
- **`Git` 绝不回显凭据（发布后补记）**：URL userinfo（`https://user:token@host/repo.git`）此前被原样插值进匿名 fetch/pull 输出，且可能被写入自动生成的合并提交消息；现在所有展示路径都脱敏 userinfo（`scheme://[REDACTED]@host`），本地路径与远程名保持可读，`auth.password` 绝不出现于结果、错误与日志。

### 安全
- **`disable_allowed_hosts` 语义修复（fail-closed → fail-open）**：`disable_allowed_hosts = true` 时此前所有请求都会被拒绝（字面量 `["*"]` 被当作 authority 解析，匹配不到任何值）。该选项现在按本意生效，接受任意 `Host` 头。默认路径不变：仍校验允许主机并拒绝伪造的 `Host` 头。
- **Bash 命令审查模型调整**：命令注入模式检测链已移除——shell 运算符（`;`、`|`、`&`、反引号、命令替换）与重定向不再触发确认，含这些符号的命令普遍直接执行。保留不变：危险命令黑名单（20 模式，起始前缀锚定 + 少数纯子串模式）、脚本执行启发链、两步确认、白名单、env 黑名单与 [AUDIT] 审计日志。已知边界如实声明：非首位的危险原语（如 `echo ok; rm -rf /`）不被黑名单拦截；缓解恒存（审计日志、Bash 默认禁用、WebUI 工具启停）。

## [0.4.0] - 2026-05-11

### 新增功能
- **旧版 Office 格式支持**：Read/Edit 工具现在通过 LibreOffice 自动转换支持旧版 .doc、.ppt 和 .xls 格式（.xls 通过 calamine 原生支持）
- **DOCX 阅读模式**：三种模式 — `doc_text`（Markdown 输出，含标题/表格/格式）、`doc_with_images`（Markdown + 内嵌图片）、`doc_images`（仅提取图片）
- **PPTX 幻灯片转图片模式**：`ppt_images` 模式通过 LibreOffice 将幻灯片渲染为 PNG/JPG，以 Base64 编码的 MCP ImageContent 返回，供视觉模型使用
- **PPTX 原生图片提取（v0.4.0 更新）**：`ppt_images` 模式在 LibreOffice 不可用时，自动回退到纯 Rust 原生提取方案。通过 ZIP 解析从每张幻灯片中提取嵌入图片，并与幻灯片文本一起展示——每页先展示所有提取的图片，再展示文本内容。无需任何外部依赖。
- **FileStat 办公文件统计**：`FileStat` 完整模式现在对办公文件（DOCX/PPTX/PDF/XLSX）返回 `document_stats` 信息，包括 `document_type`、`page_count`/`slide_count`/`sheet_count`、嵌入 `image_count` 和 `text_char_count`。帮助语言模型智能选择文本模式或图片模式。
- **PDF 页面转图片模式**：`pdf_images` 模式通过 **pdfium-render v0.9.1**（Chromium PDF 引擎）将每页 PDF 渲染为 PNG/JPG。PDFium 二进制文件通过 `include_bytes!` + zstd 压缩直接嵌入可执行文件，运行时首次使用自动解压至临时目录加载。`build.rs` 在构建时若 `assets/` 下缺失则自动从 GitHub 下载。零运行时外部依赖
- **复杂 DOCX 编辑**：新增 `office_insert`、`office_replace`、`office_delete`、`office_insert_image`、`office_format`、`office_insert_table` 模式，通过 Markdown 进行结构化文档操作
- **PDF 编辑（基于 lopdf）**：新增 `pdf_delete_page`、`pdf_insert_image`、`pdf_insert_text`、`pdf_replace_text` 模式，使用纯 Rust lopdf 库
- **基于 Markdown 的 DOCX/PDF 创建**：Write 工具支持 `office_markdown` 参数以创建带标题/表格/格式的 DOCX；通过 LibreOffice 创建 PDF
- **基于 CSV 的 XLSX 创建**：Write 工具支持 `office_csv` 参数以创建多工作表电子表格
- **新增依赖**：`docx-rs` v0.4、`lopdf` v0.39、`pdfium-render` v0.9.1、`zstd` v0.13、`flate2` v1.0
- **LibreOffice 可用性检测**：服务器在启动时检测 LibreOffice 并报告可用性
- **Archive 工具 AES-256 密码加密**：新增 `password` 参数，支持创建和提取受密码保护的 ZIP 归档
- **Grep 工具精简输出模式**：新增 `output_format: "brief"` 仅返回文件路径和行号
- **Windows 7 原生兼容性（自包含）**：移除 `oldwin` crate，改为在 `build.rs` 中直接集成 **VC-LTL5 v5.3.1**（`assets/vc-ltl/`，CRT 替换）和 **YY-Thunks v1.2.1**（`assets/yy-thunks/`，Win8+ API 桩代码）。两者均嵌入仓库。经 `YY.Depends.Analyzer.exe` 以 `6.1.7600` 目标验证 — 零缺失 API 条目。
- **Windows 版本感知 `system_info`**：运行时通过 `RtlGetVersion` 检测系统版本，在低于 Windows 10 的系统上自动跳过磁盘、网络和温度信息收集
- **Windows 可执行程序图标**：为 Windows 可执行文件添加圆角透明图标
- **自定义系统提示词**：新增 `--system-prompt` CLI 参数和 `MCP_SYSTEM_PROMPT` 环境变量，可通过 WebUI 更新
- **自定义 Shell 路径**：`Bash` 工具新增 `shell_path` 和 `shell_arg` 参数
- **双语 CLI 帮助**：`--help` 输出同时显示中英文说明
- **静态资源缓存**：添加缓存头和 ETag 支持
- **前端 UX 改进**：添加筛选控件、模态框 ESC 关闭和加载状态
- **PDFium 资源目录重构**：移至 `assets/pdfium/`，自动下载支持 curl→PowerShell→wget 回退链，新增 **macOS** `libpdfium.dylib` 支持
- **包描述精简**：缩短为 "Rust Model Context Protocol (MCP) Server"
- **PDF 合并**：Edit 工具新增 `pdf_merge` 模式，支持合并多个 PDF 文件
- **PDF 图片插入**：新增基于 lopdf XObject 的 `pdf_insert_image` 模式，将图片嵌入 PDF 页面
- **PPTX 复杂编辑**：`office_insert`、`office_replace`、`office_delete`、`office_format`、`office_insert_table`、`office_insert_image` 模式现在支持 PPTX 文件，通过 ZIP + XML 操作实现
- **WebUI Bearer Token 认证**：新增 `--webui-token` / `MCP_WEBUI_TOKEN` CLI 参数。设置后，所有 mutating WebUI 端点（`POST`、`PUT`、`DELETE`）需要 `Authorization: Bearer <token>` 请求头
- **SystemInfo TTL 缓存**：为相同参数的 `SystemInfo` 调用添加 5 秒 TTL 缓存，减少快速连续调用的资源消耗

### 变更
- **Markdown 转 DOCX 全面重写**：`office_markdown` 参数现在支持完整的行内格式 — 加粗（`**文本**`/`__文本__`）、斜体（`*文本*`/`_文本_`）、粗斜体（`***文本***`/`___文本___`）、删除线（`~~文本~~`）、行内代码（`` `代码` ``）、链接 `[文本](url)` 和转义字符（`\*`）。新增块级支持：围栏代码块（```）、有序/无序/任务列表（含缩进）、引用块（`>`）、水平分隔线（`---`）、Markdown 表格转为真实 DOCX 表格，以及块级 LaTeX 公式（`$$...$$`）渲染为等宽斜体段落。LaTeX 公式无法渲染为原生数学公式（docx-rs 的限制）。handler.rs、mod.rs 和 schema 中的工具描述均已更新格式支持文档。
- **Edit 工具 Markdown 解析器统一**：`office_insert` 和 `office_insert_table` 模式现在使用相同的完整 Markdown 解析器，替代了之前仅支持 H1/H2 + 纯文本的实现。通过 write.rs 中的 `pub(crate) markdown_to_docx_children_full()` 和 `pub(crate) markdown_table_to_docx_full()` 共享。
- **DOCX 库迁移**：将 `docx-rust` 替换为 `docx-rs`，以获得更优的图片提取、样式解析和格式支持
- **Read 工具重新设计**：模式系统重组 — `auto`/`text`/`media` 用于通用文件，`doc_text`/`doc_with_images`/`doc_images` 用于 DOC/DOCX，`ppt_text`/`ppt_images` 用于 PPT/PPTX，`pdf_text`/`pdf_images` 用于 PDF
- **Read 工具扩展**：新增 `image_dpi` 和 `image_format` 参数用于幻灯片/页面渲染控制
- **Edit 工具扩展**：Office 格式检测现在包含 .doc/.ppt/.xls；新增复杂编辑参数（`markdown`、`find_text`、`location`、`element_type`、`format_type`、`image_path`、`slide_index`、`page_index`）
- **Write 工具扩展**：新增 `office_markdown` 和 `office_csv` 参数；支持 PDF file_type
- **工具描述更新**：mod.rs、handler.rs 和 WebUI 中的 Read/Edit/Write 描述反映了所有新功能
- **Read 工具图片模式**：`media`、`pdf_images`、`ppt_images`、`doc_images` 模式现在通过 MCP `ImageContent` 返回 Base64 编码的图片内容，供视觉模型（如 llama.cpp）直接使用，替代了之前的文件路径元数据
- **Read 工具 doc_with_images 模式**：图片现在内嵌在文档文本的原始位置（通过替换 `{{IMAGE:N}}` 标记实现），而非追加到末尾
- **Read 工具 line_numbers 参数**：默认值从 `true` 改为 `false`
- **所有工具参数描述**：现在使用 `#[schemars(description)]` 为所有参数字段提供完整的 JSON Schema 覆盖
- **Read 工具 ppt_images 模式**：不再强制要求 LibreOffice。当 LibreOffice 不可用时，自动回退到纯 Rust 原生提取（PPTX ZIP 嵌入图片 + ppt-rs 文本提取）。每页幻灯片先展示图片，再展示文字。
- **Read 和 FileStat 工具描述**：更新了详细的模式选择指导、使用策略和办公文件元数据文档。
- **FileStat 办公文件支持**：现在对 DOCX/PPTX/PDF/XLSX 文件提取并返回 `document_stats`（document_type、page/slide/sheet 数量、图片数量、文本字符数）。
- **工具预设重构**：重新设计了 6 个预设，每个预设现在同时控制 `execute_python` 的文件系统访问状态。服务器启动时默认自动应用 `minimal` 预设。
- **状态优化**：使用原子类型减少锁竞争
- **前端性能改进**：搜索防抖和 Canvas 渲染优化
- **构建系统**：移除 `oldwin`/`oldwin-targets` 依赖，`build.rs` 直接链接 VC-LTL5 `.lib` 文件和 YY-Thunks `.obj` 文件，使用 `/NODEFAULTLIB` 精确控制链接顺序
- **内存克隆减少**：在 `office_converter.rs` 和 `read.rs` 中将多处 `Cursor::new(data.to_vec())` 改为 `Cursor::new(data)`，减少不必要的内存分配
- **WebUI 配置持久化**：`enable_tool`、`batch_enable_tools` 和 `apply_tool_preset` 端点现在将运行时状态同步到 `AppConfig` 并立即持久化到 `config.json`
- **CORS 限制**：CORS 来源限制为 `localhost`、`127.0.0.1` 和 `::1`，移除 `AllowOrigin::any()` 回退

### 修复
- **PPTX 文本提取失败**：修复了使用非标准占位符类型的文件幻灯片文本为空的问题。改用底层 `PresentationReader` API，可提取所有形状文本（不限于标准占位符分类）
- **旧版格式不兼容**：.doc、.ppt 文件现在可通过 LibreOffice 转换读取；.xls 文件通过 calamine 原生支持
- **DOCX 图片提取**：嵌入 DOCX 文件的图片现在可提取到临时文件，返回尺寸/格式元数据
- **PDF 文本提取乱码修复**：从 `pdf` crate 原始字节解码切换为 `lopdf::Document::extract_text()`，正确处理字体编码、ToUnicode CMap 和 CJK 文本
- **lopdf 良性警告抑制**：将 `lopdf` 日志过滤级别设为 `error`，抑制良性的 Type3 字体编码警告，避免日志输出杂乱
- 修复 broadcast 接收器在延迟时崩溃导致工具列表变更通知丢失的问题
- 修复 edit 工具行替换/插入/删除模式下换行符（\r\n）损坏的问题
- 修复 rename 自动重命名冲突解决中的死代码
- 修复 archive.rs `add_dir_to_zip` 和 read.rs `offset_chars` 中的潜在 OOM 问题
- 修复 enhanced_glob 字符类解析中错误转义 `[]` 的问题
- 修复 system_metrics 中 `process_count` 始终为 0 的问题
- 修复 `data_analysis` 预设中缺少 Diff 和 Archive 工具的问题
- 修复 web 处理器中错误响应使用 `String` 而非 `ApiError` 的问题
- 修复 WebUI 配置渲染中的 XSS 漏洞
- 修复多处可能引起 panic 的 `unwrap()` 调用
- 修复 bash 同步模式超时处理中的竞态条件
- 修复 office_utils 中临时文件的符号链接攻击向量
- 修复 web_fetch 中未检查 HTTP 状态码的问题
- 修复 web_fetch 和 web_search 中每次调用都重新编译正则表达式的问题
- 修复 SSE 序列化失败时静默错误的问题
- **WebUI 预设国际化**：预设按钮现在正确显示中文名称
- **WebUI 毛玻璃闪烁**：修复鼠标移动到模态框上方时 backdrop-filter 动画冲突
- **便签搜索**：修复便签搜索未包含标签和分类
- **ZIP 路径遍历**：修复归档解压中的安全漏洞
- **便签内容 UTF-8 截断**：修复在非 UTF-8 边界处截断时的 panic
- **Git diff 路径**：修复子目录中的路径问题
- **Python 线程泄漏**：修复代码执行期间的泄漏
- **异步运行时阻塞**：修复 `image_read`、`file_search` 和 `diff` 中的同步 I/O 阻塞
- **Handler 任务泄漏**：修复客户端重连时的任务泄漏
- **`set_level` 实现**：现在可以正确重载日志过滤器
- **文档一致性审查**：修复所有 md 文件中文档与代码之间的多处不一致
- **PPTX 关系 XML 解析**：修复正则要求属性顺序（Target 必须在 Type 之前）导致的"PPTX contains no slides"错误
- **`parse_relationship_targets`**：重写为独立解析各属性，不依赖 XML 属性顺序
- **PDF 页面转图片 DPI**：修复硬编码 2000×2000 像素渲染尺寸。现根据页面宽度（pt / 72″ × DPI）计算目标尺寸，并从 Read 工具传入 `image_dpi` 参数。
- **PPTX 图片格式检测**：将基于文件扩展名的 MIME 猜测替换为 magic byte 检测（`detect_mime_from_bytes`）。PPTX 中嵌入的非光栅格式（EMF、WMF、SVG）现可正确识别并跳过，不再以错误 MIME 类型发送给视觉模型客户端。
- **v0.4.0 审计修复**：
  - 修复 `windows_version.rs` 缺少非 Windows 平台的代码分支导致 Linux/macOS 编译失败
  - 修复 WebP VP8L 图片尺寸检测使用错误字节偏移
  - 修复 handler.rs 中的阻塞 `std::fs::read_dir` 调用
  - 修复 MCP 初始化指令中硬编码的 WebUI URL
  - 修复工具启用检查与并发许可获取之间的 TOCTOU 竞态条件
  - 统一 handler.rs 与 tools/mod.rs 之间的工具描述（11 处不一致）
  - 修复 `system_admin` 预设与 `coding` 预设完全相同的问题
  - 移除 `default_disable_tools` 中的死引用 `HttpRequest`
  - 修复高负载下信号量缩减静默失败
  - 修复 `pdf_replace_text` 忽略 `page_index` 参数
  - 修复 `edit_docx_insert` 忽略 `find_text` 和 `location` 参数
  - 移除 `edit_docx_insert` 中的重复 `read_docx` 调用
  - 修复 PPTX 文本提取中的 N× 临时文件写入性能问题
  - 为 `WebFetch` 添加响应大小限制（50MB）
  - 将阻塞的 sysinfo 调用包裹在 `spawn_blocking` 中
  - 修复 update_config 中持有配置锁时进行阻塞 I/O
  - 在 `extract_text_from_bytes` 中添加旧格式保护检查
  - 修复 WebUI 并发 HUD 始终重置为 0
  - 修复 WebUI 终端 DOM 内存泄漏
  - 修复 `apply_format_to_docx` 中标题格式的 occurrence 跟踪
  - 修复 `edit_pptx_string` 中 PPTX 图形重复替换
  - 修复 `resolve_shell` 中 shell_arg 验证
  - 修复异步上下文中的 `std::sync::Mutex` 阻塞
  - WebUI 数据加载从 `Promise.all` 切换为 `Promise.allSettled`
  - 移除未使用的 `chart.min.js`（200KB 死代码）
  - **WebUI 配置面板刷新**：修复修改配置保存后侧边栏不自动刷新显示的问题（saveConfig 成功后重新 fetch /api/config 并调用 renderConfig）
  - **WebUI 重启确认弹窗**：修复 saveConfig 后 restart_required 时弹窗未正确弹出的时序问题（移除 setTimeout 延迟，改为同步调用）
  - **WebUI 按钮 hover 延迟**：修复工具启用/禁用按钮悬浮响应迟钝的问题（CSS transition 从 all 0.3s 改为具体属性 0.15s）
  - **DOCX 水平分隔线渲染**：修复 markdown `---` 写入 DOCX 后在 Word 中显示为文本框而非水平分隔线的问题（为 HR 段落添加不换行空格 run，扩展支持 `----`、`* * * *` 等变体）
  - **DOCX inline $ 错误捕获**：修复 `$100`、`$变量` 等普通文本被误当作 LaTeX 公式的问题（要求匹配的闭合 $ 且内容不以数字开头）
  - **DOCX 编号列表读取方向**：修复读取 DOCX 时编号列表（1. 2.）统一被渲染为无序列表（- ）的问题（按 numbering property level 输出编号格式）
  - **DOCX Section 断读回**：修复读取 DOCX 时 Section 元素被完全忽略导致分节信息丢失的问题（Section 元素输出为 `---` 分隔符标记）
  - **DOCX 水平分隔线往返**：修复写入的 HR 段落读回时不转换为 `---` 的问题（检测 borders + 空白内容组合）
  - **DOCX 引用块往返**：修复写入的引用块（> ）读回时不输出 `> ` 前缀的问题（检测段落 indent.start >= 720）
  - **DOCX 嵌套引用块**：修复 `> > nested` 内层引用被丢弃的问题（新增 count_blockquote_nesting 函数支持多级嵌套）
  - **DOCX Setext 标题**：新增 Setext 风格标题支持（H1: `===` 下划线，H2: `---` 下划线）
  - **DOCX 工具描述同步更新**：handler.rs、mod.rs、write.rs schema 和 WebUI 中的 Write 工具描述已全面更新，明确列出支持的 Markdown 格式和不支持的格式（引用链接、HTML、脚注等），并说明 PDF 模式使用 LibreOffice 独立转换
- **DOCX 水平分隔线 `---` 边框修复**：修复根本原因 — `ParagraphBorders::default()` 添加了全部4条边框导致显示为文本框；现改用 `ParagraphBorders::with_empty()` 仅设置底部边框，呈现真正的水平线
- **旧版格式编辑拒绝修复**：编辑 .doc/.ppt/.xls 文件现在返回清晰的错误信息而非崩溃；这些二进制格式需先通过 LibreOffice 转换
- **PDF 替换文本页面对象 ID**：修复 `pdf_replace_text` 使用简单的 `page_index+1` 而非 `doc.get_pages()` 获取的实际页面对象 ID
- **PDF 删除页面边界检查**：为 `pdf_delete_page` 添加边界检查和正确的页面键查找
- **PDF 插入文本转义**：修复 `pdf_insert_text` 未转义 PDF 内容流中的反斜杠、换行符和回车符
- **DOCX 插入图片路径验证**：添加图片格式扩展名验证，防止任意文件读取
- **DOCX 图片 MIME 检测**：将基于扩展名的 MIME 猜测替换为 magic byte 检测（与 PPTX 修复一致）
- **Read 工具 offset_chars 行号**：修复前缀以换行符结尾时的差一错误
- **Read 工具 offset_chars 截断提示**：修复非 ASCII 文本中混淆字符偏移和字节偏移的问题
- **Read 工具阻塞 I/O**：将所有同步办公文档转换/提取调用包裹在 `spawn_blocking` 中，防止阻塞异步运行时
- **Read 工具 highlight_line 索引**：修复文档中 0 索引与代码中 1 索引的不一致；现已统一为 0 索引
- **FileStat exist 模式路径穿越**：在 exist 模式中添加 `resolve_path` 安全检查
- **信号量许可泄漏防护**：添加 `CallGuard` 及 `Drop` 实现，确保即使 Future 被取消也会调用 `record_call_end`
- **信号量缺口竞态条件**：将不安全的 load-then-store 替换为 `compare_exchange_weak` 进行原子缺口申领
- **剪贴板图片输出**：修复 `read_image` 输出原始 RGBA 字节；现先转换为 PNG 格式再进行 Base64 编码
- **Glob 模式匹配**：修复 `file_utils` 中 `glob_match` 使用 `.*`（跨目录分隔符）而非 `[^/]*` 的问题
- **CSV 解析器 RFC 4180**：将简单的逗号分割替换为正确的 RFC 4180 解析器，支持带引号的字段和嵌入逗号
- **水平分隔线验证**：修复 `is_horizontal_rule` 拒绝有效的带空格 HR 变体（如 `--- ---`）
- **Setext 标题优先级**：将 Setext 标题检查移至 HR 检查之前，使 `---` 在文本后创建 H2 而非被视为 HR
- **DOCX 插入预览消息**：预览现在反映实际插入位置，而非始终显示"在末尾"
- **DOCX 格式应用单次遍历**：重构 `apply_format_to_docx` 为单次遍历迭代处理标题格式
- **DOCX find_text 表格搜索**：`find_text` 搜索现在检查 Table 子元素，而非仅检查 Paragraph 子元素
- **字符串替换行号追踪**：修复 `old_string` 包含换行符时的行号追踪问题
- **XLSX 替换警告**：添加 XLSX 字符串替换时公式/格式丢失的警告提示
- **PPTX 替换计数**：修复计算元素数而非实际字符串出现次数的问题
- **PPTX DPI 文档说明**：添加注释说明 LibreOffice 下 DPI 参数的限制
- **PPTX 文本提取性能**：修复 O(n²) 重复解析问题；现在每次提取仅打开 PPTX 一次
- **PDF 读取错误编码**：修复 `read_pdf_images` 中 JSON 错误被双重编码的问题
- **图片格式验证**：添加 `image_format` 参数验证（仅支持 png/jpg）
- **DOCX 图片标记正则**：使用 `OnceLock` 缓存，避免每次调用重新编译
- **文件操作重命名覆盖**：修复重命名操作在目标存在时忽略覆盖标志的问题
- **文件操作删除目录**：添加目录删除支持（使用 `remove_dir_all`）
- **文件操作并发操作警告**：添加并发操作限制的文档说明
- **Glob 排序递归模式**：修复 `sort_order: "desc"` 在递归/树模式下被忽略的问题
- **Glob 时间过滤**：修改时间未知的文件现在正确地无法通过时间过滤
- **NotebookEdit 阻塞 I/O**：将同步文件操作包裹在 `spawn_blocking` 中
- **SystemInfo 空 sections**：空 `sections: []` 现在表示无 section 而非所有 section
- **SystemInfo 进程列表优化**：将 `RefreshKind::everything()` 改为 `RefreshKind::nothing().with_processes(...)`，避免冗余数据刷新
- **Archive 阻塞 I/O**：将所有归档操作包裹在 `spawn_blocking` 中
- **Archive ZIP 路径分隔符**：修复 ZIP 条目中 Windows 反斜杠路径分隔符问题
- **旧版格式检测**：在 `is_old_format()` 函数中添加 `Xls`
- **PDF 过滤器解码顺序**：修复 `DCTDecode` 中断跳过前置过滤器的问题；现在返回所有前置过滤器解码后的数据
- **SSRF DNS 解析检查**：为域名主机添加 DNS 解析检查，检测私有 IP 解析
- **IPv4 兼容 IPv6 绕过**：在 SSRF 防护中添加 IPv4 兼容地址（`::x.x.x.x`）检查
- **文本文件默认判定**：将无扩展名文件的默认值从 `true`（文本）改为 `false`（二进制），提高安全性
- **Monitor 缺失命令**：修复缺失命令时返回虚假退出码 -2 的问题；现在返回正确的错误
- **Web 搜索片段对齐**：修复 DuckDuckGo HTML 解析器中标题/片段索引不一致的问题
- **未闭合 Markdown 定界符**：修复 `~~`、`**`、`***`、`__`、`___` 未闭合时可能跳过字符串末尾的问题
- **有序列表空编号**：添加 `dot_pos > 0` 检查，防止 `.hello` 被解析为空编号列表
- **AskUser 最小超时**：添加 `.max(5)` 最小超时验证
- **Grep max_results 验证**：添加 `.max(1)` 防止 `max_results: 0` 产生空结果
- **Grep 符号链接检测**：在递归前通过 `symlink_metadata` 添加符号链接检测
- **图片尺寸读取优化**：`get_image_dimensions` 现在仅读取前 128 字节而非整个文件
- **PDFium 提取 TOCTOU**：先写入临时文件再原子重命名，防止竞态条件
- **行号显示**：从 0 索引改为 1 索引显示，提高用户可读性
- **路径遍历漏洞修复**：修复 `ensure_path_within_working_dir` 目录遍历漏洞，前置路径规范化校验
- **临时图像目录泄漏**：修复 `read.rs` 中临时图像目录永不清理的问题，改用 `tempfile::TempDir` RAII 自动清理
- **LibreOffice 调用超时**：修复 `office_converter.rs` 中 LibreOffice 调用无超时的问题，添加 120 秒超时并在超时后 kill 进程
- **Office 大文件 OOM 防护**：在 `read.rs` 中添加 `MAX_READ_FILE_SIZE = 100MB` 预检，防止读取大 Office 文件时 OOM
- **DOCX 格式化下溢 panic**：修复 `edit.rs` 中 DOCX 格式化 `occurrence=0` 时 `usize` 下溢 panic
- **PDF 页面操作顺序**：修复 `edit.rs` 中 PDF 页面删除/插入/替换依赖 HashMap 不确定顺序的问题，改为收集 keys 后排序
- **Python 沙箱绕过**：修复 `execute_python.rs` 中 Python 沙箱 `os.open` 绕过和符号链接绕过，使用 `os.path.realpath` 解析后再校验前缀
- **LaTeX 解析错误**：修复 `write.rs` 中单行 `$$...$$` LaTeX 被错误解析（丢失公式并吞并后续内容）和多行 `$$...$$` 结束后索引重复递增的问题
- **PDF 重复解析消除**：在 `office_utils.rs` 和 `read.rs` 中新增 `extract_pdf_text_with_stats`，避免 PDF 被重复解析
- **表格数据行过滤**：修复 `write.rs` 中表格数据行被错误过滤（`|` 数据行被当成分隔行）的问题
- **缩进任务列表支持**：修复 `write.rs` 中缩进的任务列表无法识别的问题，现支持前导空格缩进
- **内联 LaTeX 数字开头限制**：修复 `write.rs` 中内联 `$latex$` 禁止以数字开头的问题
- **图片 alt 文本丢失**：修复 `write.rs` 中 `![alt]`（无 URL）的 alt 文本丢失问题
- **Office 多文件静默忽略**：修复 `write.rs` 中 Office 文件创建静默忽略多文件输入的问题，现在返回明确错误
- **Office 文件大小限制**：修复 `write.rs` 中 Office 文件内容未应用 `MAX_FILE_SIZE` 限制的问题
- **DOCX 未知格式图像警告**：修复 `office_utils.rs` 中 DOCX 未知格式图像被静默跳过的问题，添加 `tracing::warn!` 日志
- **PDFium 完整性校验**：修复 `office_converter.rs` 中 PDFium 库文件完整性校验不足的问题，从仅比较大小升级为 SHA256 哈希校验
- **Patch 模式换行符保留**：修复 `edit.rs` 中 Patch 模式强制使用 `\n` 重建文件的问题，检测并保留原始换行符类型
- **DOCX 修订标记处理**：修复 `office_utils.rs` 中 DOCX 修订标记（Track Changes）未处理、被删除文本仍被输出的问题，跳过 `ParagraphChild::Delete`
- **PPTX 关系 XML 正则脆弱性**：修复 `office_converter.rs` 中 PPTX 关系 XML 正则解析过于脆弱的问题，正则现支持单引号属性值
- **内联解析器栈溢出**：修复 `write.rs` 中 `parse_inline_spans` 栈溢出 DoS 风险，添加递归深度限制 `MAX_INLINE_DEPTH = 50`
- **new 模式 TOCTOU 竞态**：修复 `write.rs` 中 `new` 写入模式的 TOCTOU 竞争，使用 `OpenOptions::create_new(true)` 原子创建文件
- **Bash 危险命令确认哈希**：修复 `bash.rs` 中危险命令二次确认未包含 `shell_path`/`shell_arg` 的问题，纳入 pending hash 计算
- **异步命令僵尸进程**：修复 `bash.rs` 中异步命令可能成为僵尸进程的问题，添加 `kill_on_drop(true)`
- **Grep Office 文件大小限制**：修复 `grep.rs` 中单文件搜索 Office 文档时未限制文件大小的问题
- **ZIP 创建内存占用**：修复 `archive.rs` 中创建 ZIP 时一次性将整个源文件读入内存的问题，改用 8KB 缓冲区循环读取
- **Read 工具 TODO 清理**：移除 `read.rs` 中关于 PPTX 原生提取 DPI 限制的 `TODO` 注释，替换为描述性说明
- **Read 工具缺失大小限制**：为 `read_media_mode`（图片文件）和 `read_docx_images_mode` 补充缺失的 `check_file_size` 预检查，防止超大输入导致 OOM
- **Read 工具批量限制**：为批处理 `paths` 模式添加 `MAX_BATCH_FILES = 10` 上限，防止无限制并发读取导致资源耗尽
- **Read 工具重复常量**：在 `offset_chars` 路径中将局部 `MAX_READ_SIZE` 替换为全局 `MAX_READ_FILE_SIZE` 常量，保持一致性
- **Write 工具内联 LaTeX 数字修复**：强制执行文档限制：内联 `$...$` 公式不能以数字开头（例如 `$100` 不再被错误捕获为 LaTeX）
- **Write 工具 DocumentChild 处理**：在 `create_docx_from_markdown` 中将通配 `_ => {}` 替换为显式处理所有 `DocumentChild` 变体；不支持的变体现在记录 `tracing::warn!` 而不再静默丢弃
- **Write 工具 Setext 标题歧义**：修复连续 `---\n---` 行被误判为 Setext H2 标题的问题；Setext 检测现在排除仅由水平线字符组成的行
- **Edit 工具表格 panic 预防**：在 `replace_table_text` 和 `collect_table_text` 中将不可反驳的 `let` 模式替换为安全的 `if let` 匹配
- **Edit 工具异步阻塞**：将所有同步 Office/PDF 编辑操作（`edit_complex_format` 和 `edit_office_string`）包裹在 `spawn_blocking` 中，防止阻塞异步运行时
- **Edit 工具 DOCX 图片路径安全**：在 `edit_docx_insert_image` 中添加 `ensure_path_within_working_dir` 校验，防止读取工作目录外的任意文件
- **Edit 工具 PPTX 图片路径安全**：在 `edit_pptx_insert_image` 中添加 `ensure_path_within_working_dir` 校验，防止读取工作目录外的任意文件
- **Edit 工具 inserted_lines 修复**：`edit_docx_insert` 现在正确返回 `inserted_lines: Some(new_children.len())` 而非 `None`
- **Edit 工具格式 occurrence 修复**：`apply_format_to_paragraph` 现在尊重 `occurrence` 参数；格式仅在段落内前 `occurrence` 次匹配时应用
- **Edit 工具 PPTX 标题计数修复**：`edit_pptx_string` 现在使用 `.matches(old_str).count()` 准确统计标题替换次数，不再无条件加 1
- **Diff 格式重写**：旧版 `unified` 重命名为 `inline_unified`。新增标准统一差异格式（`@@ -start,count +start,count @@` 块）作为默认的 `unified` 格式
- **Read 工具批量错误**：批量读取错误现在返回结构化的部分失败结果（`ReadResult` JSON），而非原始错误字符串
- **Read 工具 `offset_chars`**：在计算偏移量前将 `\r\n` 和 `\r` 规范化为 `\n`，修复 Windows 风格换行符导致的差一错误
- **Write 工具制表符缩进**：新增 `visual_indent()` 辅助函数，将制表符视为 4 个空格，确保 DOCX 列表嵌进一致
- **Write 工具 CSV 换行**：将简单的逗号分割替换为支持带引号字段内含换行符的解析器
- **FileOps 重命名 TOCTOU**：重命名和移动操作现在先直接尝试，若因 `AlreadyExists` 失败且启用覆盖，则删除目标后重试
- **Glob 精简模式**：阻止在精简模式下无条件读取文本文件信息
- **Bash `cwd`/`working_dir` 覆盖**：当同时提供两个参数时添加 `[AUDIT]` 警告日志
- **Python 超时**：移除基于 `sys.settrace` 的超时注入，Rust  watchdog 线程成为唯一超时执行者
- **Python 编译错误**：将暴露给用户的 `{:?}` 编译诊断替换为通用消息；完整详情记录在服务端日志
- **Python 自动求值**：仅当末行编译为有效表达式时才自动包装为 `__result`（`import os` 等语句不再产生混乱错误）
- **Task 长度限制**：标题最大 200 字符，描述最大 5000 字符
- **异步命令信号**：`send_signal` 现在在 `spawn_blocking` 中执行，并针对整个进程组发送信号（Unix 为 `-pid`，Windows 为 `taskkill /T`）
- **WebFetch 属性解析**：修复 `extract_attr` 前缀匹配漏洞，防止 `data-href` 等前缀属性误匹配 `href`
- **WebSearch 重试**：为瞬态 HTTP 故障添加 3 次重试（指数退避：1 秒、2 秒）
- **Archive 错误上下文**：将裸错误字符串替换为包含文件路径和操作的描述性消息
- **Archive 日期格式**：`archive list` 现在将 `last_modified` 格式化为 ISO-8601
- **PDF 渲染上限**：PDF 页面转图片渲染上限设为 8192×8192 像素
- **优雅关闭**：改进 `tokio::select!` 偏向、句柄复用和显式 MCP 任务关闭等待
- **`system_prompt` 统一存储**：将 `system_prompt` 统一为 `AppConfig` 的唯一数据源；从 `ServerState` 中移除重复字段
- **预设信号**：`apply_preset` 仅在工具实际被切换时才广播 `ToolListChangedSignal`
- **`base_instructions` 缓存**：`McpHandler` 缓存 `base_instructions` 字符串，避免每次初始化时重新分配
- **`set_level` 修复**：移除不可达匹配分支和静态日志指令上的 `.parse().unwrap()`
- **`mcp_host` IP 解析**：将 `"0.0.0.0"` 字符串比较替换为正确的 `IpAddr` 解析，以正确处理 IPv6 `::` 和其他未指定地址

### 架构与重构
- **配置系统全面重构**（Phase 2）：加载优先级改为 `CLI > config.json > 环境变量 > 默认值`。`AppConfig::validate()` 在启动时强制校验 preset/transport/log_level/allow_dangerous_commands/working_dir 的合法性。版本号改用 `env!("CARGO_PKG_VERSION")` 替代硬编码。
- **工具元数据单一事实来源**（Phase 2）：`tools/mod.rs` 中的 `TOOLS` 常量数组作为工具名称、描述和危险标志的唯一数据源。`handler.rs` 的 `list_tools` 在运行时从 `TOOLS` 覆盖描述；`presets.rs` 引用 `TOOL_NAME_*` 常量而非硬编码字符串。
- **代码去重**（Phase 2）：提取了 `tool_err!` 宏、共享 `reqwest::Client`（`http_utils.rs`）、`CommandRunner`（`async_command.rs`）、`html_utils.rs`、`TempImageDir`（`utils/temp.rs`），以及从 `write.rs` 提取的 `markdown_to_docx.rs`。
- **ServerState 封装**（Phase 3）：所有字段私有化；外部通过方法访问（`get_working_dir`、`get_webui_token`、`is_tool_enabled`、`update_config`、`save_config` 等）。`pending_commands` 从 `RwLock<HashMap>` 迁移到 `DashMap`。`permit_deficit` 逻辑提取为共享辅助函数。
- **edit.rs 模块化**（Phase 3）：4300+ 行的 `edit.rs` 拆分为 `edit/{mod,text,pdf,pptx,docx}.rs`，未改变函数签名和行为。
- **Office 模块重构**（Phase 3）：`office_converter.rs`/`office_utils.rs` 重组为 `office_format.rs`、`office_extract.rs`（纯 Rust）、`office_render.rs`（依赖外部工具）和 `office_stats.rs`。
- **优雅关闭**（Phase 3）：增加跨平台信号处理：Unix `SIGTERM`、Windows `CTRL_CLOSE_EVENT`/`CTRL_SHUTDOWN_EVENT`。关闭时取消 WebUI/MCP token，等待 5 秒超时后中止剩余任务。
- **任务系统更新**（Phase 4）：`task_update` 签名从 7 个独立 `Option` 参数重构为 `TaskUpdateRequest` 结构体。`Task` 扩展了 `due_date` 和 `assignee` 字段。
- **Grep 性能优化**（Phase 5）：将 O(n²) 大小写不敏感匹配替换为预编译的 `(?i)` 正则，移除 `line_matches_case_insensitive`。
- **稳定哈希**（Phase 5）：`hash_command` 从 `DefaultHasher` 切换为 SHA-256，实现跨平台/跨进程一致性。
- **API 版本化**（Phase 5）：所有处理器挂载到 `/api/v1/` 下，`/api/` 保留为兼容层。`GET /api/status` 标记为废弃，推荐改用 `/api/v1/tools`。
- **RequireAuth 改进**（Phase 5）：Bearer 前缀检测改为大小写不敏感（`bearer`/`BEARER`/`Bearer`）。401 响应区分"缺少请求头"、"格式错误"和"Token 无效"。
- **构建系统增强**（Phase 5）：`build.rs` 增加原生 Rust `.tgz` 解压回退（`flate2` + `tar`）、PDFium 下载 SHA256 校验、ARM64 支持（`aarch64-apple-darwin`、`aarch64-unknown-linux-gnu`）、指数退避重试（3 次）、zstd 压缩级别从 22 降至 17。

### 移除
- **HttpRequest 工具**：因功能不完整而废弃；WebFetch 提供网页内容抓取功能。已从 mod.rs、handler.rs、presets.rs 及所有预设中移除。工具总数从 22 减少至 21。
- **`oldwin` crate**：替换为直接的 VC-LTL5 + YY-Thunks 集成
- **`chart.min.js`**：移除未使用的 200KB Chart.js 库，WebUI 图表使用原生 Canvas API 渲染
- **`.cargo/config.toml` `/FORCE:MULTIPLE` 标志**：移除 `oldwin` 后不再需要

### 安全
- NotebookEdit 写操作现在强制使用工作目录沙箱
- **WebUI Bearer Token 认证**：配置 `--webui-token` 后，mutating WebUI 端点需要 `Authorization: Bearer <token>`
- **CORS 限制**：CORS 来源限制为 `localhost`、`127.0.0.1` 和 `::1`，移除 `AllowOrigin::any()` 回退
- **Archive ZIP 炸弹防护**：解压时强制执行总大小上限（1 GB）、单条目上限（100 MB）、条目数上限（10,000）和压缩比上限（100×）
- **Archive 符号链接跳过**：解压和创建时跳过 ZIP 中的符号链接并记录警告日志
- **WebFetch SSRF**：通过固定解析后的 IP 实现 DNS 重绑定防护；每个验证后的公网 IP 使用独立的 `reqwest::Client`
- **WebSearch 重定向**：禁用自动 HTTP 重定向
- **Python 沙箱网络访问**：文档声明：Python沙箱模式不限制网络访问（socket/urllib/http/ftplib/ssl等模块仍可用）
- **Python 超时时线程泄漏**：文档声明：`ExecutePython` 超时不终止底层 RustPython 执行线程（存在资源累积风险）

## [0.3.0] - 2026-05-05

### 新增功能
- 新增工具 `execute_python`：基于 RustPython 解释器执行 Python 代码，支持本地文件系统访问。具备 stdout/stderr 捕获、超时控制（1-30秒）、自动末行表达式求值、`__working_dir` 全局变量注入等特性。文件系统访问默认禁用（沙箱模式）；该工具本身是安全工具，默认启用。
- **完整的 Python 标准库支持**：在 `rustpython-stdlib` 中启用 `host_env` 和 `ssl-rustls` 特性，使网络模块（`socket`、`urllib`、`http`、`ssl`）在沙箱模式和文件系统模式下均可用。
- **内置 HTTP 请求能力**：基于 `urllib` 的 HTTP 请求现在可在 Python 解释器内直接使用，无需外部依赖。
- **4 个新工具**（总计 25 个）：
  - `clipboard`：跨平台剪贴板操作（`read_text`、`write_text`、`read_image`、`clear`），基于 `arboard`
  - `archive`：ZIP 归档操作（`create`、`extract`、`list`、`append`），支持可配置压缩级别，基于 `zip`
  - `diff`：高级差异比较工具，支持 4 种模式（`compare_text`、`compare_files`、`directory_diff`、`git_diff_file`）和 4 种输出格式（`unified`、`side_by_side`、`summary`、`inline`），基于 `similar`
  - `note_storage`：AI 短期内存便签本，30 分钟无操作自动清空。支持 `create`、`list`、`read`、`update`、`delete`、`append`、`search`
- **工具预设**：6 种预定义工具配置（`minimal`、`coding`、`document`、`data_analysis`、`system_admin`、`full_power`），一键启用
  - 新增 REST API：`GET /api/tool-presets`、`GET /api/tool-presets/current`、`POST /api/tool-presets/apply/{name}`
  - WebUI 侧边栏增加预设面板及当前预设指示器
- **批量工具启用**：`POST /api/tools/batch-enable` 批量启用/禁用多个工具
  - WebUI 侧边栏增加"全部启用"和"全部禁用"按钮
- **内存便签系统**：集成到 `ServerState` 的临时便签存储，30 分钟无操作自动清理
- 新增依赖：`arboard = "3.6"`、`zip = "8.6"`、`similar = "3.1"`

### 安全
- `execute_python` 默认以沙箱模式运行（文件系统访问禁用）。该工具本身是安全工具，默认启用。如需开启文件系统访问，请通过 WebUI 谨慎启用。
- **Python 沙箱加固**：将模块黑名单策略替换为文件系统函数拦截策略。保留 `os` 模块可用性，使网络标准库模块（`socket`、`urllib`、`http`）能够正常工作，但所有 `os` 文件系统函数（`open`、`listdir`、`mkdir`、`remove`、`rename`、`stat`、`walk` 等）在沙箱模式下被阻塞。`subprocess` 和 `ctypes` 仍作为安全基线被阻止。启用文件系统访问时，`open()` 和 `os` 文件系统函数均被限制在工作目录内。
- **HTTP SSRF 防护**：新增 IPv4 映射 IPv6 地址拦截（`::ffff:127.0.0.1`），禁用自动重定向，并为全局 HTTP 客户端配置连接超时和连接池限制。
- **命令执行安全**：超时后通过 `Child::kill()` 终止子进程，而非仅取消等待。新增命令长度限制（10,000 字符）。注入检测新增换行符（`\n`、\r`），并正确处理引号内的反斜杠转义。
- **文件操作加固**：重命名操作通过 `ensure_path_within_working_dir` 校验目标路径。跨文件系统移动时自动回退到复制+删除。消除 TOCTOU 竞态条件，移除 copy/move/delete/rename 前的预检查，直接依赖操作系统错误返回。
- **哈希流式计算**：大文件哈希改用 8KB 分块读取，避免一次性加载整个文件导致 OOM。
- **文件大小限制**：`file_write` 新增 100MB 内容限制，`image_read` 新增 50MB 限制。
- **敏感信息过滤**：`env_get` 对包含 `SECRET`、`PASSWORD`、`TOKEN`、`KEY` 的环境变量进行黑名单过滤。
- `archive` 工具通过 `ensure_path_within_working_dir` 校验所有路径
- `diff` 工具的 `compare_files` 和 `directory_diff` 模式限制在工作目录内
- `note_storage` 数据完全临时（仅内存存储），30 分钟无操作后自动清空

### 修复
- **崩溃修复**：修复 `json_query`、`file_read`（highlight_line）、`http_request`、`execute_command` 中的 UTF-8 截断 panic，使用 `char_indices()` 安全边界检测。
- **计算器正确性**：拒绝尾部多余 token（如 `(1+2))`），修复一元运算符链（`+-5`），对负数的非整数次幂返回错误而非 NaN。
- **file_read offset_chars**：续读提示现在正确报告字符偏移量，不再混淆字节长度。
- **file_search 性能**：每次搜索只编译一次正则表达式；`max_results` 在遍历过程中强制执行，避免读取不必要的文件。
- **file_edit CRLF 处理**：行替换、插入、删除模式现在保留 Windows `\r\n` 换行符。
- **损坏符号链接检测**：`file_stat` 和 `path_exists` 使用 `symlink_metadata()`，正确将损坏的符号链接报告为存在。
- **git_ops 路径处理**：从 `GIT_WORK_TREE` 和 `GIT_DIR` 环境变量中去除 Windows UNC 前缀（`\\?\`），使 git 能正确识别仓库路径。
- **Web API 错误码**：REST 端点现在返回正确的 HTTP 状态码 —— 工具不存在返回 404，配置参数无效返回 400，内部错误返回 500 —— 不再全部返回 500。
- **Web 静态文件**：未知的 `/api/*` 路由现在返回正确的 404，不再回退到 SPA 的 `index.html`。

### 变更
- `md5` 依赖替换为 `md-5`（RustCrypto），支持流式哈希计算。
- `datetime` 改为使用系统本地时区，不再硬编码中国/北京 UTC+8。
- `system_info` 使用 `available_memory()` 替代 `free_memory()`，内存使用率更准确。
- `process_list` 内存单位从 KB 修正为 MB。
- `dir_list` 按 `size`/`modified` 排序时复用预缓存的元数据，避免重复 stat 系统调用。
- 默认 `working_dir` `"."` 现在启动时自动解析为实际当前工作目录。
- `default_disable_tools` 现在包含 `archive`。
- 更新现有工具描述，提升清晰度和一致性。
- `execute_python` 在 `list_tools()` 中的描述不再被覆盖；保留完整详细描述。

## [0.2.0] - 2026-04-22

### 新增功能
- **WebUI 关于对话框**：新增"关于"按钮和模态框，展示软件版本、说明、作者及 GitHub 仓库链接
- **REST API**：新增 `GET /api/version` 端点，返回服务器版本元数据
- **file_edit** 工具：精确的文本替换编辑，支持 `old_string`/`new_string`/`occurrence` 参数
- **base64_codec** 工具：将 `base64_encode` 和 `base64_decode` 合并为单个工具，通过 `operation` 参数切换
- **dir_list** 增强：新增 `pattern`（Glob 过滤）、`brief` 精简模式、`sort_by` 排序；默认 `max_depth` 从 1 提升至 2
- **file_read** 增强：默认 `end_line` 从 100 提升至 500；新增 `offset_chars`、`max_chars`（默认 15000）、`line_numbers`
- **file_search** 增强：现在返回匹配内容片段及周围上下文，而非仅行号；新增 `file_pattern`、`use_regex`、`max_results`、`context_lines`、`brief`；搜索深度从 3 提升至 5；跳过黑名单目录
- **http_request** 增强：新增 `extract_json_path`（JSON Pointer）、`include_response_headers`、`max_response_chars`
- **image_read** 增强：新增 `mode` 参数（`"full"` 与 `"metadata"`），避免大量 base64 数据传输
- **系统指标模块**：基于 `sysinfo` 的实时 CPU、内存、负载监控模块
- **REST API**：新增 `GET /api/system-metrics` 端点，返回实时系统资源使用率
- **WebUI 全面重构**：重新设计为 "Cyberpunk AI Command Center" 主题，包含玻璃态 HUD、动态网格粒子背景、终端日志流面板、3D 卡片悬浮倾斜效果
- 搜索操作目录黑名单：自动跳过 `.git`、`target`、`node_modules`、`__pycache__` 等目录
- README 中新增 Windows 7 交叉编译说明
- 新增 `--allowed-hosts` 和 `--disable-allowed-hosts` 命令行参数，用于控制 DNS 重绑定保护
- `--mcp-host 0.0.0.0` 时自动检测本机网卡 IP 地址

### 修复
- **dir_list** `sort_entries` 在 `flatten=true` 时按 `size` 或 `modified` 排序现在能正确解析相对路径
- **image_read** `full` 模式现在返回标准 MCP `ImageContent`（`type: "image"`）及人类可读的 `TextContent` 元数据，使视觉模型客户端（如 llama.cpp）能将图片送入编码器处理，而非将 base64 当作纯文本令牌

### 变更
- `rmcp` 从 1.3.0 升级至 1.5.0（已配置 `allowed_hosts` DNS 重绑定保护）
- `reqwest` 从 0.12 升级至 0.13
- `schemars` 从 1.0 升级至 1.1
- 默认启用工具：现为 10 个（`calculator`、`dir_list`、`file_read`、`file_search`、`image_read`、`file_stat`、`path_exists`、`json_query`、`git_ops`、`env_get`）

### 移除
- 独立的 `base64_encode` 和 `base64_decode` 工具（由统一的 `base64_codec` 替代）

## [0.1.0] - 2026-03-15

### 新增功能
- Rust MCP Server 初始版本发布
- 18 个内置工具：文件操作、系统信息、HTTP 请求等
- WebUI 控制面板，支持实时更新
- 多传输协议支持（SSE 和 HTTP）
- 危险命令黑名单，支持配置 ID（20 个命令）
- 命令注入检测
- 危险操作两步确认机制
- 文件操作工作目录限制
- 所有命令执行的审计日志
- 国际化支持（中文和英文）
- 完整的文档体系

### 安全特性
- 所有文件操作的工作目录限制
- 危险命令黑名单（20 种命令模式）
- 命令注入模式检测
- 可疑命令两步确认
- 自动清理待确认命令（5 分钟超时）

---

For English version, see [CHANGELOG.md](CHANGELOG.md)
