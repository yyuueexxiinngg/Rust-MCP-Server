// ============================================================
// Cyberpunk AI Command Center — Frontend Controller
// ============================================================

function debounce(fn, delay) {
    let timer = null;
    return function(...args) {
        clearTimeout(timer);
        timer = setTimeout(() => fn.apply(this, args), delay);
    };
}

const HTML_ESCAPE_MAP = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };

// ============================================================
// NEON SELECT — themed dropdown built over a hidden native <select>.
// The native select stays the only value source (id/name/FormData are
// untouched); the component mirrors it and dispatches a real `change`.
// ============================================================

const NEON_SELECT_WIRED = new WeakSet();
const NEON_SELECT_ACTIVE = new WeakMap();
let _neonSelectDocBound = false;

function neonEscape(value) {
    return String(value).replace(/[&<>"']/g, c => HTML_ESCAPE_MAP[c]);
}

function neonParts(selectEl) {
    const wrap = selectEl && selectEl.closest ? selectEl.closest('.neon-select') : null;
    if (!wrap) return null;
    const trigger = wrap.querySelector('.neon-select-trigger');
    const menu = wrap.querySelector('.neon-select-menu');
    if (!trigger || !menu) return null;
    return { wrap, trigger, menu, label: wrap.querySelector('.neon-select-label') };
}

function setNeonActive(selectEl, index) {
    const parts = neonParts(selectEl);
    if (!parts) return;
    const items = Array.from(parts.menu.querySelectorAll('.neon-select-option'));
    if (items.length === 0) {
        parts.trigger.setAttribute('aria-activedescendant', '');
        return;
    }
    const clamped = Math.min(Math.max(index, 0), items.length - 1);
    NEON_SELECT_ACTIVE.set(selectEl, clamped);
    items.forEach((item, i) => item.classList.toggle('active', i === clamped));
    parts.trigger.setAttribute('aria-activedescendant', items[clamped].id);
    if (typeof items[clamped].scrollIntoView === 'function') {
        items[clamped].scrollIntoView({ block: 'nearest' });
    }
}

function setNeonOpen(selectEl, open) {
    const parts = neonParts(selectEl);
    if (!parts) return;
    parts.wrap.classList.toggle('open', open);
    parts.trigger.setAttribute('aria-expanded', String(open));
    if (open) setNeonActive(selectEl, NEON_SELECT_ACTIVE.get(selectEl) ?? selectEl.selectedIndex);
}

function commitNeonValue(selectEl, value) {
    selectEl.value = value;
    setNeonOpen(selectEl, false);
    selectEl.dispatchEvent(new Event('change'));
    // Consumers without a change listener (e.g. the config form) still need the
    // label/selected state mirrored, so refresh unconditionally.
    refreshNeonSelect(selectEl);
}

// Idempotent re-mirror: rebuilds menu items, selected state, label and
// aria-activedescendant from the native select. Never binds listeners.
function refreshNeonSelect(selectEl) {
    const parts = neonParts(selectEl);
    if (!parts) return;
    const options = Array.from(selectEl.options || []);
    const selectedIndex = options.length === 0 ? -1 : Math.min(Math.max(selectEl.selectedIndex, 0), options.length - 1);
    const baseId = selectEl.id || 'neon-select';
    parts.menu.innerHTML = options.map((opt, i) => {
        const selected = i === selectedIndex;
        return `<li class="neon-select-option${selected ? ' selected' : ''}" id="${neonEscape(baseId)}-opt-${i}" role="option" aria-selected="${selected}" data-value="${neonEscape(opt.value)}">${neonEscape(opt.textContent)}</li>`;
    }).join('');
    if (parts.label) {
        parts.label.textContent = selectedIndex >= 0 ? options[selectedIndex].textContent : '';
    }
    setNeonActive(selectEl, selectedIndex);
}

function initNeonSelect(selectEl) {
    const parts = neonParts(selectEl);
    if (!parts) return;
    if (NEON_SELECT_WIRED.has(selectEl)) {
        refreshNeonSelect(selectEl);
        return;
    }
    NEON_SELECT_WIRED.add(selectEl);
    const { wrap, trigger, menu } = parts;

    trigger.addEventListener('click', () => {
        setNeonOpen(selectEl, !wrap.classList.contains('open'));
    });

    trigger.addEventListener('keydown', (e) => {
        const isOpen = wrap.classList.contains('open');
        const items = Array.from(menu.querySelectorAll('.neon-select-option'));
        const active = NEON_SELECT_ACTIVE.get(selectEl) ?? selectEl.selectedIndex;
        switch (e.key) {
            case 'ArrowDown':
                e.preventDefault();
                if (isOpen) setNeonActive(selectEl, active + 1); else setNeonOpen(selectEl, true);
                break;
            case 'ArrowUp':
                e.preventDefault();
                if (isOpen) setNeonActive(selectEl, active - 1); else setNeonOpen(selectEl, true);
                break;
            case 'Home':
                if (isOpen) { e.preventDefault(); setNeonActive(selectEl, 0); }
                break;
            case 'End':
                if (isOpen) { e.preventDefault(); setNeonActive(selectEl, items.length - 1); }
                break;
            case 'Enter':
            case ' ':
                e.preventDefault();
                if (isOpen && items[active]) commitNeonValue(selectEl, items[active].dataset.value);
                else setNeonOpen(selectEl, true);
                break;
            case 'Escape':
                if (isOpen) { e.stopPropagation(); setNeonOpen(selectEl, false); }
                break;
            case 'Tab':
                if (isOpen) setNeonOpen(selectEl, false);
                break;
            default:
                break;
        }
    });

    menu.addEventListener('click', (e) => {
        const option = e.target.closest('.neon-select-option');
        if (!option) return;
        commitNeonValue(selectEl, option.dataset.value);
        trigger.focus();
    });

    // One document-level outside-click listener for every NeonSelect.
    if (!_neonSelectDocBound) {
        _neonSelectDocBound = true;
        document.addEventListener('click', (e) => {
            document.querySelectorAll('.neon-select.open').forEach((openWrap) => {
                if (openWrap.contains(e.target)) return;
                const sel = openWrap.querySelector('select');
                if (sel) setNeonOpen(sel, false);
            });
        });
    }

    refreshNeonSelect(selectEl);
}

function initNeonSelects() {
    document.querySelectorAll('.neon-select select').forEach(initNeonSelect);
}

class CommandCenter {
    constructor() {
        this.lang = 'zh';
        this.tools = [];
        this.currentFilter = 'all';
        this.currentSort = 'name';
        this.searchQuery = '';
        this.callHistory = {};
        this.currentAlphabet = 'all';
        this.sseSource = null;
        this.terminalLogs = [];
        this.terminalCollapsed = true;
        this._mobileTerminalCollapsed = false;
        this.config = null;
        this.currentConcurrency = 0;
        this.metricsInterval = null;
        this.theme = 'system'; // 'dark' | 'light' | 'system'
        this.pythonFsAccessEnabled = false;
        this.presets = [];
        this.currentPreset = null;
        this.canvasAccentColor = '157, 160, 168';
        this._canvasResizeHandler = null;
        this._mediaQueryList = null;
        this._mediaQueryListener = null;
        this._resizeHandler = null;
        this._errorTimeout = null;
        this._successTimeout = null;
        this._cardTiltState = new WeakMap();
        this.webuiToken = localStorage.getItem('webui_token') || null;
        this.apiBase = '/api/v1';
        this._responsiveClass = '';
        this._resizeObserver = null;

        this.i18n = {
            zh: {
                title: 'AI 命令中心',
                safeTools: '安全工具',
                dangerousTools: '危险工具',
                mcpRunning: 'MCP运行中',
                mcpStopped: 'MCP已停止',
                config: '配置',
                searchPlaceholder: '搜索工具...',
                sortByName: '按名称排序',
                sortByCalls: '按调用次数排序',
                toolInfo: '工具信息',
                recentCalls: '最近调用',
                usage: '使用说明',
                close: '关闭',
                enable: '启用',
                disable: '禁用',
                editConfig: '编辑配置',
                configTitle: '系统配置',
                save: '保存',
                cancel: '取消',
                cfgWebuiHost: 'WebUI 主机',
                cfgWebuiPort: 'WebUI 端口',
                cfgMcpHost: 'MCP 主机',
                cfgMcpPort: 'MCP 端口',
                cfgMaxConcurrency: '最大并发数',
                cfgWorkingDir: '工作目录',
                workingDirHint: '浏览器无法打开系统目录选择器，请粘贴完整绝对路径（如 D:\\projects）',
                cfgLogLevel: '日志级别',
                callCount: '调用次数',
                lastCall: '最后调用',
                avgDuration: '平均耗时',
                errorRate: '错误率',
                callTrend: '调用趋势',
                restartServer: '重启服务器',
                noTools: '没有找到匹配的工具',
                connectionError: '连接错误',
                confirmRestart: '确认重启',
                restartConfirmText: '确定要重启服务器吗？这将中断所有正在进行的操作。',
                errorLoading: '加载工具列表失败',
                errorSSE: 'SSE连接断开，正在尝试重连...',
                terminalTitle: '系统日志流',
                cpu: 'CPU',
                memory: '内存',
                calls: '调用',
                pyFsAccess: 'Python 文件系统访问',
                concurrency: '并发',
                about: '关于',
                author: '作者',
                license: '许可证',
                aboutDescription: '高性能模型上下文协议（MCP）服务器，带 WebUI 控制面板。',
                presetSection: '工具预设',
                batchSection: '批量操作',
                batchEnableAll: '全部启用',
                batchDisableAll: '全部禁用',
                presetNameMinimal: '最小模式',
                presetNameCoding: '编码开发',
                presetNameResearch: '研究文档',
                presetNameDataAnalysis: '数据分析',
                presetNameSystemAdmin: '系统管理',
                presetNameFullPower: '全功能',
                presetToolsCount: '{count} 个工具',
                github: 'GitHub',
                loading: '加载中...',
                retry: '重试',
                filterAll: '全部',
                filterSafe: '安全',
                filterDangerous: '危险',
                restartInProcessError: '进程内重启不受支持。请通过进程管理器重启服务器。',
                restartAuthError: '认证失败。请检查您的令牌后重试。',
                restartServerError: '服务器内部错误（{status}）。请检查服务器日志。',
                restartNetworkError: '网络已断开。请检查网络连接后重试。',
                restartServerUnreachable: '无法连接到服务器。服务器可能正在重启或已停止。请确认服务器正在运行。',
                restartRequestFailed: '请求失败: {status} {statusText}',
                restartSuccess: '服务器正在重启...',
                batchEnableSuccess: '所有工具已启用',
                batchDisableSuccess: '所有工具已禁用',
                presetApplied: '预设 "{name}" 已应用',
                batchSizeExceeded: '批量操作工具数量超过上限（100个）',
            },
            en: {
                title: 'AI Command Center',
                safeTools: 'Safe Tools',
                dangerousTools: 'Dangerous Tools',
                mcpRunning: 'MCP Running',
                mcpStopped: 'MCP Stopped',
                config: 'Config',
                searchPlaceholder: 'Search tools...',
                sortByName: 'Sort by Name',
                sortByCalls: 'Sort by Calls',
                toolInfo: 'Tool Info',
                recentCalls: 'Recent Calls',
                usage: 'Usage',
                close: 'Close',
                enable: 'Enable',
                disable: 'Disable',
                editConfig: 'Edit Config',
                configTitle: 'System Config',
                save: 'Save',
                cancel: 'Cancel',
                cfgWebuiHost: 'WebUI Host',
                cfgWebuiPort: 'WebUI Port',
                cfgMcpHost: 'MCP Host',
                cfgMcpPort: 'MCP Port',
                cfgMaxConcurrency: 'Max Concurrency',
                cfgWorkingDir: 'Working Directory',
                workingDirHint: 'Browsers cannot open the system folder picker — paste a full absolute path (e.g. D:\\projects).',
                cfgLogLevel: 'Log Level',
                callCount: 'Call Count',
                lastCall: 'Last Call',
                avgDuration: 'Avg Duration',
                errorRate: 'Error Rate',
                callTrend: 'Call Trend',
                restartServer: 'Restart Server',
                noTools: 'No matching tools found',
                connectionError: 'Connection Error',
                confirmRestart: 'Confirm Restart',
                restartConfirmText: 'Are you sure you want to restart the server? This will interrupt all ongoing operations.',
                errorLoading: 'Failed to load tool list',
                errorSSE: 'SSE connection lost, attempting to reconnect...',
                terminalTitle: 'System Log Stream',
                cpu: 'CPU',
                memory: 'MEM',
                calls: 'Calls',
                pyFsAccess: 'Python filesystem access',
                concurrency: 'Conc',
                about: 'About',
                author: 'Author',
                license: 'License',
                aboutDescription: 'A high-performance Model Context Protocol (MCP) server with WebUI control panel.',
                presetSection: 'Tool Presets',
                batchSection: 'Batch Actions',
                batchEnableAll: 'Enable All',
                batchDisableAll: 'Disable All',
                presetNameMinimal: 'Minimal',
                presetNameCoding: 'Coding',
                presetNameResearch: 'Research',
                presetNameDataAnalysis: 'Data Analysis',
                presetNameSystemAdmin: 'System Admin',
                presetNameFullPower: 'Full Power',
                presetToolsCount: '{count} tools',
                github: 'GitHub',
                loading: 'Loading...',
                retry: 'Retry',
                filterAll: 'All',
                filterSafe: 'Safe',
                filterDangerous: 'Dangerous',
                restartInProcessError: 'In-process restart is not supported. Please restart via your process manager.',
                restartAuthError: 'Authentication failed. Please check your token and try again.',
                restartServerError: 'Server internal error ({status}). Please check server logs.',
                restartNetworkError: 'Network disconnected. Please check your network connection and try again.',
                restartServerUnreachable: 'Unable to connect to the server. The server may be restarting or has stopped. Please verify the server is running.',
                restartRequestFailed: 'Request failed: {status} {statusText}',
                restartSuccess: 'Server restarting...',
                batchEnableSuccess: 'All tools enabled',
                batchDisableSuccess: 'All tools disabled',
                presetApplied: 'Preset "{name}" applied',
                batchSizeExceeded: 'Batch size exceeds maximum of 100',
            }
        };

        this.toolI18n = {
            zh: {
                Glob: { desc: '列出目录内容，支持增强过滤（最大深度10）。默认输出纯文本列表（statistics 经 output_format=json 回退）；offset 跳过排序后的前 N 条以配合 max_entries 分页', usage: '用法：列出目录内容。\n参数：path（路径），可选 max_depth（默认2，最大10），可选 pattern（glob 如 "*.rs"），可选 brief（默认true），可选 sort_by（name/type/size/modified），可选 flatten，可选 max_entries（默认500），可选 offset（默认0，跳过排序后前 N 条）\n示例：{"path": "/home/user", "pattern": "*.rs", "brief": true}' },
                Read: { desc: '读取文本或图片文件（自动识别文本/媒体），支持按行范围截取和批量读取', usage: '用法：读取文件。\n参数：path（路径），可选 mode（auto/text/media，默认auto），可选 start_line/end_line/offset_chars/column_offset（长行续读列）/max_chars（默认15000，上限500000）/line_numbers/highlight_line\n说明：media 模式下 BMP/TIFF/ICO 可解码时自动转为 PNG，SVG/AVIF/HEIC 返回转换指引（不发图片块），单图超过 8MB 拒绝并给出指引；文本模式的状态行恒输出，单行超预算时给出续读列指引\n示例：{"path": "file.txt", "start_line": 1, "end_line": 100}' },
                Grep: { desc: '在文件中搜索模式，支持增强过滤（最大深度10）。支持正则、大小写敏感、全词匹配、多行模式。输出模式：detailed/compact/location/brief/count。可搜索办公文档内容', usage: '用法：搜索关键词/模式。\n参数：path（路径），pattern（模式），可选 glob（文件过滤，如 "*.rs"；file_pattern 为兼容别名），可选 use_regex（默认false），可选 output_mode（detailed/compact/location/brief/count），可选 max_results（默认20），可选 offset（默认0），可选 context_lines（默认3）\n示例：{"path": "/home/user/src", "pattern": "TODO", "context_lines": 3}' },
                Edit: { desc: '批量编辑多个文本文件（5 种模式，可创建新文件，危险操作）', usage: '用法：编辑多个文件。\n参数：operations（操作列表），每个操作包含 path, mode 及对应模式的参数\n模式：string_replace(path, old_string, new_string, occurrence)/line_replace(path, start_line, end_line, new_string)/insert(path, start_line, new_string)/delete(path, start_line, end_line)/patch(path, patch)\n示例：{"operations": [{"path": "main.rs", "mode": "string_replace", "old_string": "fn old()", "new_string": "fn new()"}]}' },
                Write: { desc: '并发写入文本文件（新建/追加/覆盖）', usage: '用法：并发写入文件。\n参数：files（文件列表），每项含 path, content, mode（new 默认，目标已存在则失败/overwrite/append）\n示例：{"files": [{"path": "test.txt", "content": "Hello", "mode": "new"}]}' },
                Office: { desc: '创建、读取和编辑 Office 文档（DOCX/PPTX/XLSX/PDF/IPYNB），以 operation 参数分派；支持结构化 blocks/elements、格式与表格选项、PPTX 与 PDF 的页结构管理、PDF 加密读取与文档信息、DOCX 合并（危险操作）', usage: '用法：Office 文档操作。\n参数：operation（read/create/create_from_template/insert/replace/delete/format/insert_table/insert_image/set_cell/replace_text/add_slide/move_slide/set_notes/set_chart_data/delete_slide/set_properties/merge_documents/pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages），path（文件路径），可选 file_type（docx/pptx/xlsx/pdf/ipynb）\n读取：可选 read_mode（按族作用域：text/outline/images/with_images/comments/info/layouts/paragraph/search；outline = 结构清单：DOCX 段落/表格索引、PPTX 逐页形状索引与备注；comments = DOCX 批注（作者/日期/锚定段落）；info = 文档属性与统计（docx/pptx/xlsx/ipynb）或 PDF 文档信息；layouts = PPTX 母版/布局/占位符清单；paragraph = 按 paragraph_index 读 DOCX 单个段落（含样式/标题信息）；search = 按 find_text + match_case/whole_word 查找，occurrence（0=全部），docx 报 paragraph_index、pptx 报 slide_index+shape_index 与 position/context）、sheet_name、image_dpi、image_format、password（加密 PDF）、page_index（read_mode=text 时只读该页）\n创建：可选 markdown 或 blocks（DOCX 结构化内容，二者互斥）、paragraphs/sheets/csv/slides（每页 title/content/layout/elements/notes）/cells、properties（author 写入 creator）；目标已存在则失败（xlsx 的 sheets 与 csv 互斥）；create_from_template 用 template_path + markdown/blocks\n编辑内容：replace_text（old_string/new_string/occurrence）、insert/replace/delete（find_text/location/end_text + markdown/blocks；location="placeholder" 填充 PPTX 中 element_type 指定的 p:ph 占位符）、format（format_type 或 format_options：text/paragraph/table/document/background）、insert_table（markdown + table_options）、insert_image（image_path/image_width/image_options：width/height/align 及插入时 rotation/crop/grayscale 变换）、set_cell（table_index/row_index/col_index/cell_text）——insert/replace/delete/format/insert_table/insert_image 为 DOCX/PPTX；set_cell 为 DOCX/XLSX；xlsx 面仅 create/read/set_cell/replace_text\n编辑页与文档：add_slide（layout/title/content/source_slide_index/elements/notes；title/content 与 create 的页内容同义）、move_slide（slide_index/to_index）、set_notes（slide_index/notes；整体替换该页备注）、delete_slide（slide_index）、delete（shape_index，或 element_type+table_index：只删该形状，不删页）、set_chart_data（chart_data{categories,series} 替换 slide_index+shape_index 现有图表的数据；要求图表类型与系列数/点数一致，pie/doughnut/bubble 仅单系列；系列名替换该系列标题/图例文本与工作簿表头，可选 color 写系列填充）、set_properties（properties；PDF 写入 Info：title/author/subject/keywords/creator/producer/creation_date/modification_date）、merge_documents（merge_paths/page_breaks）\n定位：slide_index、shape_index（与 read_mode=outline 报告同一 p:spTree 顺序；replace 仍需 find_text，shape_index 只收窄搜索范围）、page_index\n编辑 PDF：pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages — password（加密输入；输出不加密）、rotation（pdf_rotate_page）、page_indices（pdf_delete_page/pdf_extract_pages/pdf_move_page）、to_index（pdf_move_page，配 page_index 或 page_indices）、output_path/output_dir（pdf_extract_pages）；pdf_merge 保留 path 自身页并把 merge_paths 依序追加其后；pdf_delete_page 拒绝删除最后一页、pdf_insert_text 版式（position_x/position_y 默认 72/700、font_size 默认 12、color "RRGGBB"、font_file 限工作目录；非拉丁文本自动嵌入系统 CJK 字体子集）\n说明：create/edit 路径限制在工作目录内，read 路径不受限；ipynb 单元格级编辑请用 NotebookEdit\n示例：{"operation": "read", "file_type": "docx", "path": "report.docx", "read_mode": "outline"} | {"operation": "format", "file_type": "pptx", "path": "deck.pptx", "shape_index": 1, "format_options": {"text": {"bold": true}}} | {"operation": "merge_documents", "file_type": "docx", "path": "main.docx", "merge_paths": ["part1.docx"]} | {"operation": "set_cell", "file_type": "docx", "path": "report.docx", "table_index": 0, "row_index": 1, "col_index": 2, "cell_text": "已复核"} | {"operation": "pdf_extract_pages", "file_type": "pdf", "path": "manual.pdf", "page_indices": [0, 2], "output_dir": "out"}' },
                Diff: { desc: '比较文本、文件或目录的差异，支持多种输出格式', usage: '用法：比较差异。\n参数：operation（compare_text/compare_files/directory_diff/git_diff_file），可选 old_text/new_text，可选 output_format（unified/side_by_side/summary/inline，默认unified），可选 context_lines（默认3）\n示例：{"operation": "compare_text", "old_text": "foo", "new_text": "bar", "output_format": "unified"}' },
                WebFetch: { desc: '抓取公开 http/https 网页内容，extract_mode 支持 text（默认；text/plain 与 text/markdown 原样返回，其余页面抽取正文，抽取不到或内容非 HTML 时回退整页纯文本）/html（原始）/markdown（转换）；跟随重定向（301/302/303/307/308，最多 5 跳，每跳重新校验并重新固定解析地址，可 https→http 降级但不会跳到私有/回环/非 http(s) 地址）；超过 8 MB 跳过正文抽取；重定向到不同地址时响应含 final_url', usage: '用法：获取网页内容。\n参数：url（地址），可选 max_chars（默认 50000，最大 100000），可选 extract_mode（text/html/markdown，默认 text）\n说明：仅支持公开 http/https 地址（私有/回环地址被拒绝）；跟随重定向（最多 5 跳，每跳重新校验并重新固定解析地址）；登录墙或需 JS 的页面可能返回登录页或不完整内容（正文抽取为空时会提示页面可能需要 JS）；超大页面可能被截断（max_chars）、超过 50 MB 被拒绝、超过 8 MB 跳过正文抽取（回退整页纯文本）\n输出：{ url, title, text_content, content_length, encoding, final_url? }（重定向到不同地址时含 final_url）\n示例：{"url": "https://example.com", "extract_mode": "markdown"}' },
                Archive: { desc: '创建、解压、列出或追加归档。支持 zip（deflate/zstd/bzip2/none + AES-256 创建/解压）、7z（LZMA2 创建 + AES-256；解压/列表，无追加）、tar、tar.gz/tgz、tar.zst、tar.xz、tar.bz2 及单文件 gz/xz/bz2/zst（append 适用于 zip 与 tar 家族；单文件流与 7z 不支持）；解压支持 include 筛选与 overwrite=false，列表支持 list_limit，创建支持 exclude 与大小预算；7z 头加密为尽力而为（小档案可能保留明文头，文件名/大小可无密码读取，内容仍 AES-256 加密）；不支持 RAR/ISO/CAB/分卷/tar 系加密（危险操作）', usage: '用法：归档操作。\n参数：operation（create/extract/list/append），archive_path，可选 format（extract/list/append 默认 auto 自动识别；create 缺省 zip），可选 source_paths（create/append），可选 destination（extract），可选 compression_level（1-9，默认6），可选 compression_method（仅 zip create：deflate/zstd/bzip2/none），可选 password（zip AES-256 创建/解压/追加；7z AES-256 创建/解压/列表，头加密 7z 必须提供；7z 头加密为尽力而为，小档案可能保留明文头），可选 include（extract 通配筛选），可选 overwrite（extract，默认 true），可选 list_limit（list，默认 1000），可选 exclude（create 通配排除），可选 max_uncompressed/max_entries（上限；max_uncompressed 亦为 create 预算），可选 max_compression_ratio（extract 压缩比门覆盖，默认 100，0=不限），可选 timeout_secs（默认 600，0=不限）\n示例：{"operation": "create", "archive_path": "backup.7z", "format": "7z", "source_paths": ["src"], "password": "secret"} | {"operation": "extract", "archive_path": "backup.tar.gz", "destination": "./out", "include": ["*.txt"], "overwrite": false}' },
                NoteStorage: { desc: 'AI助手的短期记忆便签板，支持CRUD、搜索和JSON导出', usage: '用法：管理便签。\n参数：operation（create/list/read/update/delete/append/search/export/import），及对应内容\n示例：{"operation": "create", "content": "记住这个信息..."}' },
                Task: { desc: '维护任务清单，任务带状态（待办/进行中/完成）、优先级和标签', usage: '用法：管理任务。\n参数：operation（create/list/get/update/delete），及对应内容\n示例：{"operation": "create", "title": "完成报告", "priority": "high"}' },
                WebSearch: { desc: '通过可配置后端搜索网页：duckduckgo（默认）或 moonshot（远端 API，失败自动回退 DuckDuckGo）；响应含 provider 字段标明实际后端；region/language 仅对 DuckDuckGo 后端生效；返回标题/URL/短摘要，需要全文时用 WebFetch 读取少数关键 URL', usage: '用法：搜索网页。\n参数：query（搜索内容，最长 500 字符），可选 num_results（1-20，默认 10），可选 region（地区代码，如 us-en；仅 DuckDuckGo 后端生效），可选 language（语言代码，如 zh-CN；仅 DuckDuckGo 后端生效）\n说明：后端可配置（duckduckgo 默认 / moonshot 远端，moonshot 失败自动回退 DuckDuckGo，响应含 provider 字段）；snippet 为短摘要，需要全文时用 WebFetch 读取少数关键 URL；引用结果时请标注来源链接 [title](url)\n输出：{ results: [{ title, url, snippet, date?, site_name? }], query, total_results, provider, note? }\n示例：{"query": "Rust MCP server"}' },
                AskUser: { desc: '暂停并向用户提问或提供多选，可设超时和默认值；需客户端支持 elicitation（未声明 elicitation.form 的客户端会立即失败）', usage: '用法：向用户提问。\n参数：question（问题），可选 timeout_sec，可选 options\n注意：需客户端支持 MCP elicitation（elicitation.form）；不支持的客户端立即失败\n示例：{"question": "确认删除？", "options": ["yes", "no"]}' },
                Bash: { desc: '执行 Shell 命令，长命令可异步运行并配合 Monitor 跟踪；同步命令超时后不杀进程，转为受 Monitor 跟踪的后台命令（危险操作）', usage: '用法：执行Shell命令。\n参数：command（命令），可选 working_dir/cwd，可选 stdin（标准输入），可选 max_output_chars（默认50000），可选 timeout（默认30秒，最大300；同步模式下超时转为后台命令而非终止，async_mode 下作为看门狗：杀进程树但保留已产出输出，终态显示 timed out），可选 async_mode（默认false），可选 description（后台任务标签，Monitor 回显），可选 disable_timeout（仅 async_mode：不施加进程超时且状态免清理），可选 shell_path/shell_arg\n示例：{"command": "ls -la", "working_dir": "/home/user"}' },
                SystemInfo: { desc: '查询 CPU、内存、磁盘、网络、温度与进程等系统状态', usage: '用法：获取系统信息。\n参数：可选 sections（类别列表），可选 process_limit（默认50），可选 process_sort（cpu/memory/name，默认cpu）\n示例：{"sections": ["cpu", "memory", "processes"]}' },
                ExecutePython: { desc: 'RustPython 解释器（无 CPython 依赖），内冻结 48 个第三方纯 Python 发行包，适合计算、数据处理与逻辑判断', usage: '用法：执行 Python 代码或磁盘上的 .py 脚本。\n参数：code（代码，≤10000 字符）与 script_path（.py 文件，≤1 MiB，按 __main__ 执行）二选一；可选 args（sys.argv[1:]；sys.argv[0] = 脚本路径或 "-c"）、stdin（sys.stdin；缺省为空，input() 抛 EOFError）、timeout（秒，默认 30，上限 300；旧名 timeout_ms 仍接受且 timeout 优先）、working_dir（须在服务器工作目录内；相对路径与 os.chdir 均受其约束）、env（仅本次调用可见；os.environ 为解释器本地覆盖层，不修改服务器进程）、max_output_chars（默认 50000，stdout/stderr 各自截断）\n通过 __result 返回结果（code 模式末行表达式也会自动求值）；返回 mode/result/stdout/stderr/exit_code\n库面：sandbox 模式（未开文件系统访问）下除 anyio/aiofiles/loguru/dotenv 外的发行包均可用，这四者需开启文件系统访问\n示例：{"code": "x = 42\n__result = x * 2"} | {"script_path": "tools/report.py", "args": ["--today"], "timeout": 60}' },
                Git: { desc: '执行 git 命令（status/diff/log/show/branch/tag/blame/init/add/commit/config/checkout/merge/reset/stash/remote/clone/fetch/pull/push），无系统 git 时自动回落到内置 libgit2 引擎；写操作默认关闭（需开启 git_allow_write / git_allow_network）', usage: '用法：执行Git命令。\n参数：action（只读：status/diff/log/show/branch/tag/blame；写：init/add/commit/config/checkout/merge/reset/stash；网络：clone/fetch/pull/push/remote-add），可选 repo_path（仓库路径），可选 engine（auto/libgit2/system，默认auto），可选 rev（版本，默认HEAD；merge/reset 目标），可选 target（checkout 目标：分支名或版本），可选 name（branch/tag 名称），可选 create/delete/force/start_point（branch/tag/checkout），可选 mode（reset：soft/mixed/hard，默认mixed），可选 sub_action（merge：start/continue/abort；stash：list/push/pop/apply/show/drop；config：get/set），可选 no_ff（merge 强制合并提交），可选 abort（merge abort 的兼容别名），可选 index（stash pop/apply 恢复索引），可选 path（文件路径过滤），可选 max_count（log条数，默认50），可选 format（status: default/porcelain；log: oneline/medium），可选 stat/cached/context_lines/max_chars（diff、show），可选 all（branch是否含远程，默认true；add=全部暂存；commit=先暂存已跟踪修改），可选 file_path/start_line/end_line（blame），可选 initial_branch（init 初始分支），可选 paths（add 路径列表），可选 message（commit 必填；tag 有值=附注标签；merge/stash 消息），可选 author_name/author_email（commit、附注标签身份覆写），可选 key/value（config：读写仓库级 user.name/user.email，core.autocrlf 可读），可选 timeout_secs（默认 30 只读/60 写/300 网络，上限 3600），可选 url/dest/branch（clone），可选 remote/branch/refspecs/ff_only（fetch/pull/push），可选 auth{username,password}（https 凭据，绝不回显），可选 options（仅 engine=system 时可用）\n注意：写操作默认关闭，开启方式 --git-allow-write / MCP_GIT_ALLOW_WRITE / config.json 的 git_allow_write；写与网络操作固定走内置引擎；网络操作默认关闭，开启方式 --git-allow-network / MCP_GIT_ALLOW_NETWORK / config.json 的 git_allow_network（仅 https 与本地路径；fetch/pull/push 的本地对端必须在工作目录内、clone 源可任意本地路径；https 一律过 SSRF 校验，配置 git_allowed_hosts 后仅允许表内主机）；merge 冲突保留 MERGE_HEAD，用 commit 或 merge continue 收尾、merge abort 回滚；stash pop 冲突不丢条目（解决后手动 drop）；只读不受工作目录限制，写路径（repo_path/paths）必须在工作目录内\n示例：{"action": "status", "engine": "libgit2"} | {"action": "checkout", "target": "main"} | {"action": "merge", "rev": "feature"} | {"action": "stash", "sub_action": "pop"} | {"action": "clone", "url": "https://example.com/repo.git", "dest": "repo"}' },
                Monitor: { desc: '监控Bash工具启动的异步长时间运行命令。支持流式输出、等待完成或发送信号', usage: '用法：监控异步命令。\n参数：command_id（Bash异步模式返回的ID），可选 operation（stream/wait/signal，默认wait），可选 timeout（默认60秒），可选 signal（terminate/kill/interrupt）\n说明：signal 向进程树发送（Windows 上三值均强制终止进程树，taskkill /T /F）；无 PID 记录或信号名非法时返回错误；对已完成命令的 signal 直接报告最终状态、不发送信号；用 wait 确认最终状态\n示例：{"command_id": "abc123", "operation": "stream"}' },
                NotebookEdit: { desc: '读取和编辑 Jupyter .ipynb 笔记本的单元格（危险操作）', usage: '用法：编辑Jupyter笔记本。\n参数：path（.ipynb文件路径），operation（add_cell/edit_cell/delete_cell），可选 cell_index/cell_id，可选 source/cell_type\n示例：{"operation": "add_cell", "path": "notebook.ipynb", "cell_type": "code", "source": "print(1)"}' },
                FileOps: { desc: '并发复制、移动、删除或重命名文件。支持dry_run预览和conflict_resolution（skip/overwrite/rename）。限制在工作目录内操作（危险操作）', usage: '用法：批量操作文件。\n参数：operations（操作列表），每个包含 path, operation（copy/move/delete/rename），可选 destination/new_path，可选 overwrite\n示例：{"operations": [{"path": "old.txt", "operation": "rename", "new_path": "new.txt"}]}' },
            },
            en: {
                Glob: { desc: 'List directory contents with enhanced filtering (max depth 10). Text output by default (statistics via output_format=json fallback); offset skips the first N matched entries so it can page with max_entries', usage: 'Usage: List directory contents.\nParameters: path, optional max_depth (default: 2, max: 10), optional pattern (glob e.g. "*.rs"), optional brief (default: true), optional sort_by (name/type/size/modified), optional flatten, optional max_entries (default: 500), optional offset (default: 0, skip the first N entries after sorting)\nExample: {"path": "/home/user", "pattern": "*.rs", "brief": true}' },
                Read: { desc: 'Read text or image files (auto text/media detection); supports line ranges and batch reads', usage: 'Usage: Read file.\nParameters: path, optional mode (auto/text/media, default: auto), optional start_line/end_line/offset_chars/column_offset (continue a long line from a column)/max_chars (default 15000, max 500000)/line_numbers/highlight_line\nNote: media mode converts BMP/TIFF/ICO to PNG when decodable, returns conversion guidance for SVG/AVIF/HEIC (no image block), and rejects single images over 8 MB with guidance; text mode always prints a status line and points at the continuation column when a single line exceeds the budget\nExample: {"path": "file.txt", "start_line": 1, "end_line": 100}' },
                Grep: { desc: 'Search pattern in files with enhanced filtering (max depth 10). Searches office documents. Supports regex, case-sensitive, whole-word, multiline modes. Output modes: detailed/compact/location/brief/count', usage: 'Usage: Search for keyword/pattern.\nParameters: path, pattern, optional glob (file filter, e.g. "*.rs"; file_pattern is a deprecated alias), optional use_regex (default: false), optional output_mode (detailed/compact/location/brief/count), optional max_results (default: 20), optional offset (default: 0), optional context_lines (default: 3)\nExample: {"path": "/home/user/src", "pattern": "TODO", "context_lines": 3}' },
                Edit: { desc: 'Edit one or more text files (5 text modes; can create new files; dangerous)', usage: 'Usage: Edit multiple files.\nParameters: operations (list), each with path, mode, and mode-specific params.\nModes: string_replace(path, old_string, new_string, occurrence)/line_replace(path, start_line, end_line, new_string)/insert(path, start_line, new_string)/delete(path, start_line, end_line)/patch(path, patch)\nExample: {"operations": [{"path": "main.rs", "mode": "string_replace", "old_string": "fn old()", "new_string": "fn new()"}]}' },
                Write: { desc: 'Write text files concurrently (new/append/overwrite)', usage: 'Usage: Write files.\nParameters: files (list), each with path, content, mode (new default - fails if the file exists; overwrite; append)\nExample: {"files": [{"path": "test.txt", "content": "Hello", "mode": "new"}]}' },
                Office: { desc: 'Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB) via the operation parameter; supports structured blocks/elements, format and table options, PPTX and PDF page structure, PDF encryption and document info, and DOCX merging (dangerous)', usage: 'Usage: Office document operations.\nParameters: operation (read/create/create_from_template/insert/replace/delete/format/insert_table/insert_image/set_cell/replace_text/add_slide/move_slide/set_notes/set_chart_data/delete_slide/set_properties/merge_documents/pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages), path, optional file_type (docx/pptx/xlsx/pdf/ipynb)\nRead: optional read_mode (family-scoped: text/outline/images/with_images/comments/info/layouts/paragraph/search; outline = structure listing: DOCX paragraph/table indices, PPTX per-page shape indices and notes; comments = DOCX comment entries (author/date/anchor paragraph); info = document properties and stats (docx/pptx/xlsx/ipynb) or PDF metadata; layouts = PPTX master/layout/placeholder inventory; paragraph = one DOCX paragraph by paragraph_index (style/heading facts); search = find_text matches with match_case/whole_word and occurrence (0 = all), reported as paragraph_index (docx) or slide_index+shape_index (pptx) with position/context), sheet_name, image_dpi, image_format, password (encrypted PDF), page_index (read_mode=text reads just that page)\nCreate: optional markdown or blocks (DOCX structured content, mutually exclusive), paragraphs/sheets/csv/slides (per slide: title/content/layout/elements/notes)/cells, properties (author becomes the creator); fails if the file exists (sheets and csv are mutually exclusive for xlsx); create_from_template uses template_path + markdown/blocks\nEdit content: replace_text (old_string/new_string/occurrence), insert/replace/delete (find_text/location/end_text + markdown/blocks; location="placeholder" fills the PPTX p:ph named by element_type), format (format_type or format_options: text/paragraph/table/document/background), insert_table (markdown + table_options), insert_image (image_path/image_width/image_options: width/height/align plus the insertion-time rotation/crop/grayscale transform), set_cell (table_index/row_index/col_index/cell_text) — insert/replace/delete/format/insert_table/insert_image are DOCX/PPTX, set_cell is DOCX/XLSX, and the xlsx face is create/read/set_cell/replace_text only\nEdit slides and documents: add_slide (layout/title/content/source_slide_index/elements/notes; title/content mean the same as in create), move_slide (slide_index/to_index), set_notes (slide_index/notes; replaces the whole notes text), delete_slide (slide_index), delete (shape_index, or element_type+table_index: removes that shape and never the slide), set_chart_data (chart_data{categories,series} replaces the data of the existing chart at slide_index+shape_index; same chart type and series/point counts required, pie/doughnut/bubble single-series only; each series name replaces the title/legend text of that series and the workbook header, an optional color writes the series fill), set_properties (properties; PDF Info accepts title/author/subject/keywords/creator/producer/creation_date/modification_date), merge_documents (merge_paths/page_breaks)\nSelectors: slide_index, shape_index (same p:spTree order read_mode=outline reports; replace also needs find_text, shape_index only narrows the search), page_index\nEdit PDF: pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages — password (encrypted input; the output is not encrypted), rotation (pdf_rotate_page), page_indices (pdf_delete_page/pdf_extract_pages/pdf_move_page), to_index (pdf_move_page, with page_index or page_indices), output_path/output_dir (pdf_extract_pages); pdf_merge keeps the pages of path and appends merge_paths after them; pdf_delete_page refuses to delete the last page, pdf_insert_text layout (position_x/position_y default 72/700, font_size default 12, color "RRGGBB", font_file restricted to the working directory; non-Latin text embeds a system CJK font subset)\nNote: create/edit paths are restricted to the working directory; read paths are unrestricted; for cell-level ipynb editing use NotebookEdit\nExample: {"operation": "read", "file_type": "docx", "path": "report.docx", "read_mode": "outline"} | {"operation": "format", "file_type": "pptx", "path": "deck.pptx", "shape_index": 1, "format_options": {"text": {"bold": true}}} | {"operation": "merge_documents", "file_type": "docx", "path": "main.docx", "merge_paths": ["part1.docx"]} | {"operation": "set_cell", "file_type": "docx", "path": "report.docx", "table_index": 0, "row_index": 1, "col_index": 2, "cell_text": "reviewed"} | {"operation": "pdf_extract_pages", "file_type": "pdf", "path": "manual.pdf", "page_indices": [0, 2], "output_dir": "out"}' },
                Diff: { desc: 'Compare text, files, or directories with multiple output formats', usage: 'Usage: Compare differences.\nParameters: operation (compare_text/compare_files/directory_diff/git_diff_file), optional old_text/new_text, optional output_format (unified/side_by_side/summary/inline, default: unified), optional context_lines (default: 3)\nExample: {"operation": "compare_text", "old_text": "foo", "new_text": "bar", "output_format": "unified"}' },
                WebFetch: { desc: 'Fetch a public http/https URL; extract_mode: text (default; verbatim for text/plain and text/markdown, otherwise main article text with a whole-page plain-text fallback when no article is found or the content is not HTML), html, or markdown; redirects (301/302/303/307/308) are followed up to 5 hops with per-hop re-validation and re-pinning (https may downgrade to http, but private, loopback, and non-http(s) targets are refused); pages over 8 MB skip article extraction; the response reports the final URL when redirects change the address', usage: 'Usage: Fetch web content.\nParameters: url, optional max_chars (default: 50000, max: 100000), optional extract_mode (text/html/markdown, default: text)\nNote: only public http/https addresses are accepted (private/loopback rejected); redirects (301/302/303/307/308) are followed up to 5 hops with every hop re-validated and re-pinned (https may downgrade to http; private, loopback, or non-http(s) targets are refused); pages behind a login or requiring JavaScript may return a login page or incomplete content (an empty extraction result notes that the page may require JavaScript); very large pages may be truncated (max_chars), rejected above a 50 MB response, or skip article extraction above 8 MB (whole-page fallback applies)\nOutput: { url, title, text_content, content_length, encoding, final_url? } (final_url is present when redirects lead to a different address)\nExample: {"url": "https://example.com", "extract_mode": "markdown"}' },
                Archive: { desc: 'Create, extract, list, or append archives: zip (deflate/zstd/bzip2/none + AES-256 create/extract), 7z (LZMA2 create + AES-256; extract/list; no append), tar, tar.gz/tgz, tar.zst, tar.xz, tar.bz2, and single-file gz/xz/bz2/zst streams (append works for zip and the tar family; single-file streams are rejected). Extract supports include filtering and overwrite=false; list supports list_limit; create supports exclude patterns and a size budget. 7z header encryption is best-effort: small archives may keep a plaintext header (names/sizes readable without the password; contents stay AES-256 encrypted). RAR/ISO/CAB/multi-volume/tar-family encryption not supported (dangerous)', usage: 'Usage: Archive operations.\nParameters: operation (create/extract/list/append), archive_path, optional format (auto by default for extract/list/append; create defaults to zip), optional source_paths (create/append), optional destination (extract), optional compression_level (1-9, default: 6), optional compression_method (zip create only: deflate/zstd/bzip2/none), optional password (zip AES-256 create/extract/append; 7z AES-256 create/extract/list - header-encrypted 7z requires it; 7z header encryption is best-effort, small archives may keep a plaintext header so names/sizes can be read without the password while contents stay AES-256 encrypted), optional include (extract glob filter), optional overwrite (extract, default: true), optional list_limit (list, default: 1000), optional exclude (create glob filter), optional max_uncompressed/max_entries (limits; max_uncompressed is also the create size budget), optional max_compression_ratio (extract ratio-gate override, default: 100; 0 = no ratio limit), optional timeout_secs (default: 600; 0 = no timeout)\nExample: {"operation": "create", "archive_path": "backup.7z", "format": "7z", "source_paths": ["src"], "password": "secret"} | {"operation": "extract", "archive_path": "backup.tar.gz", "destination": "./out", "include": ["*.txt"], "overwrite": false}' },
                NoteStorage: { desc: 'AI assistant short-term memory scratchpad with CRUD, search, export/import JSON', usage: 'Usage: Manage notes.\nParameters: operation (create/list/read/update/delete/append/search/export/import), and content\nExample: {"operation": "create", "content": "Remember this info..."}' },
                Task: { desc: 'Maintains a task list; tasks carry status (pending/in_progress/completed), priority, and tags', usage: 'Usage: Manage tasks.\nParameters: operation (create/list/get/update/delete), and content\nExample: {"operation": "create", "title": "Complete report", "priority": "high"}' },
                WebSearch: { desc: 'Search the web via the configured backend: duckduckgo (default) or moonshot (remote API with DuckDuckGo fallback); the response provider field names the backend used, and region/language apply to the DuckDuckGo backend only; results are short snippets - use WebFetch to read the few URLs you actually need', usage: 'Usage: Search the web.\nParameters: query (max 500 chars), optional num_results (1-20, default: 10), optional region (DuckDuckGo backend only, e.g. us-en), optional language (DuckDuckGo backend only, e.g. zh-CN)\nNote: backend is configurable (duckduckgo by default; moonshot remote API falls back to DuckDuckGo on failure) and the response carries a provider field; snippets are short summaries only; use WebFetch to read the few URLs you actually need, and cite results as [title](url)\nOutput: { results: [{ title, url, snippet, date?, site_name? }], query, total_results, provider, note? }\nExample: {"query": "Rust MCP server"}' },
                AskUser: { desc: 'Pause to ask the user a question or multi-choice, with optional timeout and default value; requires client elicitation support (elicitation.form)', usage: 'Usage: Ask user a question.\nParameters: question, optional timeout_sec, optional options\nNote: requires client elicitation support (elicitation.form); clients without it fail immediately\nExample: {"question": "Confirm deletion?", "options": ["yes", "no"]}' },
                Bash: { desc: 'Run shell commands; long-running commands can run async and be tracked via Monitor; a sync command that hits its timeout is converted to a background command (dangerous)', usage: 'Usage: Execute shell command.\nParameters: command, optional working_dir/cwd, optional stdin, optional max_output_chars (default: 50000), optional timeout (default: 30s, max: 300; in sync mode expiry converts the command to a background command instead of killing it, in async_mode it is a watchdog: it kills the process tree but preserves output produced before the timeout and reports a timed-out terminal state), optional async_mode (default: false), optional description (background task label echoed by Monitor), optional disable_timeout (async_mode only: no process timeout, state exempt from idle cleanup), optional shell_path/shell_arg\nExample: {"command": "ls -la", "working_dir": "/home/user"}' },
                SystemInfo: { desc: 'Query system state: CPU, memory, disks, network, temperature, and processes', usage: 'Usage: Get system info.\nParameters: optional sections (list of categories), optional process_limit (default: 50), optional process_sort (cpu/memory/name, default: cpu)\nExample: {"sections": ["cpu", "memory", "processes"]}' },
                ExecutePython: { desc: 'Embedded RustPython interpreter (no CPython dependency) with 48 bundled third-party pure-Python distribution packages, for computation, data processing, and logic', usage: 'Usage: Execute Python code or a .py script on disk.\nParameters: exactly one of code (max 10000 characters) or script_path (.py file, max 1 MiB, run as __main__); optional args (sys.argv[1:]; sys.argv[0] = script path or "-c"), stdin (sys.stdin; empty by default so input() raises EOFError), timeout (seconds, default 30, max 300; the deprecated timeout_ms alias is still accepted and timeout wins), working_dir (must stay inside the server working directory; relative paths and os.chdir are confined to it), env (per-call only; os.environ is an interpreter-local overlay that never modifies the server process), max_output_chars (default 50000, applies to stdout and stderr each)\nUse __result for the return value (code mode also evaluates a trailing expression); returns mode/result/stdout/stderr/exit_code\nLibraries: in sandbox mode (filesystem access off) every bundled package works except anyio/aiofiles/loguru/dotenv, which need filesystem access enabled\nExample: {"code": "x = 42\n__result = x * 2"} | {"script_path": "tools/report.py", "args": ["--today"], "timeout": 60}' },
                Git: { desc: 'Run git commands (status/diff/log/show/branch/tag/blame/init/add/commit/config/checkout/merge/reset/stash/remote/clone/fetch/pull/push); falls back to the built-in libgit2 engine when no system git is installed; write and network actions are disabled by default (enable with git_allow_write / git_allow_network)', usage: 'Usage: Run git commands.\nParameters: action (read: status/diff/log/show/branch/tag/blame; write: init/add/commit/config/checkout/merge/reset/stash; network: clone/fetch/pull/push/remote-add), optional repo_path, optional engine (auto/libgit2/system, default: auto), optional rev (default: HEAD; merge/reset target), optional target (checkout: branch or revision), optional name (branch/tag), optional create/delete/force/start_point (branch/tag/checkout), optional mode (reset: soft/mixed/hard, default mixed), optional sub_action (merge: start/continue/abort; stash: list/push/pop/apply/show/drop; config: get/set), optional no_ff (merge: always create a merge commit), optional abort (deprecated alias for merge sub_action=abort), optional index (stash pop/apply: reinstate the index), optional path (file filter), optional max_count (log, default: 50), optional format (status: default/porcelain; log: oneline/medium), optional stat/cached/context_lines/max_chars (diff, show), optional all (branch list: include remotes, default true; add: stage everything; commit: stage tracked changes first), optional file_path/start_line/end_line (blame), optional initial_branch (init), optional paths (add), optional message (commit; annotated tag; merge/stash message), optional author_name/author_email (commit, annotated tag), optional key/value (config: repository-level user.name/user.email; core.autocrlf readable), optional timeout_secs (default: 30 read / 60 write / 300 network, max: 3600), optional url/dest/branch (clone), optional remote/branch/refspecs/ff_only (fetch/pull/push), optional auth {username, password} (https credentials, never echoed), optional options (requires engine=system)\nNote: write actions are disabled by default - enable with --git-allow-write / MCP_GIT_ALLOW_WRITE / "git_allow_write" in config.json; writes and network calls always run on the built-in engine; network actions are disabled by default - enable with --git-allow-network / MCP_GIT_ALLOW_NETWORK / "git_allow_network" (only https remotes and local paths; fetch/pull/push local endpoints must be inside the working directory, clone sources may be any local path; every https URL passes the SSRF check and, when git_allowed_hosts is set, only listed hosts are allowed); a merge conflict keeps MERGE_HEAD and is finished with action="commit" or merge sub_action="continue" (sub_action="abort" rolls back); a conflicted stash pop keeps the entry until you drop it; read paths are unrestricted while write paths (repo_path/paths) must stay inside the working directory\nExample: {"action": "status", "engine": "libgit2"} | {"action": "checkout", "target": "main"} | {"action": "merge", "rev": "feature"} | {"action": "stash", "sub_action": "pop"} | {"action": "clone", "url": "https://example.com/repo.git", "dest": "repo"}' },
                Monitor: { desc: 'Monitor long-running Bash commands started with async=true. Stream output, wait for completion, or send signals', usage: 'Usage: Monitor async commands.\nParameters: command_id (from Bash async mode), optional operation (stream/wait/signal, default: wait), optional timeout (default: 60s), optional signal (terminate/kill/interrupt)\nNote: signal is sent to the process tree (on Windows all three names force-terminate it via taskkill /T /F); the call fails when no process id was recorded or the signal name is unknown; signalling a command that has already completed reports its final state without sending a signal; use wait to confirm the final state\nExample: {"command_id": "abc123", "operation": "stream"}' },
                NotebookEdit: { desc: 'Read and edit Jupyter .ipynb notebook cells (dangerous)', usage: 'Usage: Edit Jupyter notebook.\nParameters: path (.ipynb file), operation (add_cell/edit_cell/delete_cell), optional cell_index/cell_id, optional source/cell_type\nExample: {"operation": "add_cell", "path": "notebook.ipynb", "cell_type": "code", "source": "print(1)"}' },
                FileOps: { desc: 'Copy, move, delete, or rename files concurrently. Supports dry_run and conflict_resolution (skip/overwrite/rename). Restricted to working directory (dangerous)', usage: 'Usage: Batch file operations.\nParameters: operations (list), each with path, operation (copy/move/delete/rename), optional destination/new_path, optional overwrite\nExample: {"operations": [{"path": "old.txt", "operation": "rename", "new_path": "new.txt"}]}' },
            }
        };

        this.init();
    }

    // ============================================================
    // INIT
    // ============================================================
    init() {
        this.initTheme();
        this.initBackgroundCanvas();
        this.initResponsive();
        this.bindEvents();
        this.setTerminalCollapsed(this.terminalCollapsed);
        this.loadData();
        this.loadFooterVersion();
        this.initSSE();
        this.initMetricsPolling();
        this.addTerminalLog('info', 'Command Center initialized. Waiting for telemetry...');
        this.render();
        this.initCleanup();
    }

    // ============================================================
    // THEME MANAGEMENT
    // ============================================================
    initTheme() {
        const saved = localStorage.getItem('cc-theme');
        this.theme = saved || 'system';
        this.applyTheme();
    }

    getEffectiveTheme() {
        if (this.theme === 'system') {
            return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
        }
        return this.theme;
    }

    applyTheme() {
        const effective = this.getEffectiveTheme();
        document.documentElement.setAttribute('data-theme', effective);
        const btn = document.getElementById('theme-toggle');
        if (btn) btn.textContent = this.getThemeIcon();
        const sidebarBtn = document.getElementById('sidebar-theme-toggle');
        if (sidebarBtn) sidebarBtn.textContent = this.getThemeIcon();
        this.updateCanvasAccentColor();

        if (this.theme === 'system') {
            if (!this._mediaQueryListener) {
                this._mediaQueryList = window.matchMedia('(prefers-color-scheme: dark)');
                this._mediaQueryListener = () => this.applyTheme();
                this._mediaQueryList.addEventListener('change', this._mediaQueryListener);
            }
        } else if (this._mediaQueryList && this._mediaQueryListener) {
            this._mediaQueryList.removeEventListener('change', this._mediaQueryListener);
            this._mediaQueryList = null;
            this._mediaQueryListener = null;
        }
    }

    getThemeIcon() {
        if (this.theme === 'dark') return '☀️';
        if (this.theme === 'light') return '🌙';
        return '💻';
    }

    updateCanvasAccentColor() {
        const style = getComputedStyle(document.documentElement);
        this.canvasAccentColor = style.getPropertyValue('--canvas-accent').trim() || '157, 160, 168';
    }

    initResponsive() {
        const apply = () => {
            const app = document.getElementById('app');
            if (!app) return;
            const w = window.innerWidth;
            let cls = '';
            if (w <= 768) cls = 'viewport-mobile';
            else if (w <= 1024) cls = 'viewport-tablet';
            else cls = 'viewport-desktop';
            app.classList.remove('viewport-mobile', 'viewport-tablet', 'viewport-desktop');
            app.classList.add(cls);
            this._responsiveClass = cls;
            // Mobile: collapse terminal by default to save screen space
            if (cls === 'viewport-mobile' && !this.terminalCollapsed && !this._mobileTerminalCollapsed) {
                this._mobileTerminalCollapsed = true;
                this.setTerminalCollapsed(true);
            }
        };
        apply();
        this._resizeHandler = debounce(apply, 150);
        window.addEventListener('resize', this._resizeHandler);
    }

    cycleTheme() {
        const order = ['system', 'light', 'dark'];
        const idx = order.indexOf(this.theme);
        this.theme = order[(idx + 1) % order.length];
        localStorage.setItem('cc-theme', this.theme);
        // If leaving system mode, remove old media query listener
        if (this.theme !== 'system' && this._mediaQueryList && this._mediaQueryListener) {
            this._mediaQueryList.removeEventListener('change', this._mediaQueryListener);
            this._mediaQueryList = null;
            this._mediaQueryListener = null;
        }
        this.applyTheme();
    }

    // ============================================================
    // BACKGROUND CANVAS — Animated Grid + Particles
    // ============================================================
    initBackgroundCanvas() {
        const canvas = document.getElementById('bg-canvas');
        if (!canvas) return;
        const ctx = canvas.getContext('2d');
        let particles = [];
        let gridOffset = 0;

        this._canvasResizeHandler = () => {
            canvas.width = window.innerWidth;
            canvas.height = window.innerHeight;
        };
        this._canvasResizeHandler();
        window.addEventListener('resize', this._canvasResizeHandler);

        for (let i = 0; i < 20; i++) {
            particles.push({
                x: Math.random() * canvas.width,
                y: Math.random() * canvas.height,
                vx: (Math.random() - 0.5) * 0.3,
                vy: (Math.random() - 0.5) * 0.3,
                size: Math.random() * 2 + 0.5,
                alpha: Math.random() * 0.5 + 0.2,
            });
        }

        const draw = () => {
            if (!this.bgAnimationPaused) {
                const accent = this.canvasAccentColor;
                ctx.clearRect(0, 0, canvas.width, canvas.height);

                // Subtle perspective grid
                gridOffset = (gridOffset + 0.2) % 40;
                ctx.strokeStyle = `rgba(${accent}, 0.015)`;
                ctx.lineWidth = 1;

                // Horizontal lines with perspective
                for (let i = 0; i < canvas.height / 2; i += 40) {
                    const y = i + gridOffset;
                    if (y > canvas.height / 2) continue;
                    const perspective = 1 - (y / (canvas.height / 2)) * 0.7;
                    ctx.globalAlpha = perspective * 0.5;
                    ctx.beginPath();
                    ctx.moveTo(0, y + canvas.height / 2);
                    ctx.lineTo(canvas.width, y + canvas.height / 2);
                    ctx.stroke();
                }
                ctx.globalAlpha = 1;

                // Vertical lines
                for (let i = 0; i < canvas.width; i += 60) {
                    ctx.beginPath();
                    ctx.moveTo(i, canvas.height / 2);
                    ctx.lineTo(i + (i - canvas.width / 2) * 0.3, canvas.height);
                    ctx.stroke();
                }

                // Particles
                particles.forEach(p => {
                    p.x += p.vx;
                    p.y += p.vy;
                    if (p.x < 0) p.x = canvas.width;
                    if (p.x > canvas.width) p.x = 0;
                    if (p.y < 0) p.y = canvas.height;
                    if (p.y > canvas.height) p.y = 0;

                    ctx.beginPath();
                    ctx.arc(p.x, p.y, p.size, 0, Math.PI * 2);
                    ctx.fillStyle = `rgba(${accent}, ${p.alpha})`;
                    ctx.fill();
                });

                // Connect nearby particles
                for (let i = 0; i < particles.length; i++) {
                    for (let j = i + 1; j < particles.length; j++) {
                        const dx = particles[i].x - particles[j].x;
                        const dy = particles[i].y - particles[j].y;
                        const dist = Math.sqrt(dx * dx + dy * dy);
                        if (dist < 120) {
                            ctx.beginPath();
                            ctx.moveTo(particles[i].x, particles[i].y);
                            ctx.lineTo(particles[j].x, particles[j].y);
                            ctx.strokeStyle = `rgba(${accent}, ${0.05 * (1 - dist / 120)})`;
                            ctx.stroke();
                        }
                    }
                }
            }
            requestAnimationFrame(draw);
        };
        draw();
    }

    // ============================================================
    // METRICS POLLING
    // ============================================================
    initMetricsPolling() {
        this._metricsPollingActive = true;
        const poll = async () => {
            if (!this._metricsPollingActive) return;
            await this.updateMetrics();
            if (this._metricsPollingActive) {
                this.metricsTimeout = setTimeout(poll, 3000);
            }
        };
        poll();
    }

    async updateMetrics() {
        try {
            const res = await this.apiFetch('/api/system-metrics');
            if (!res.ok) return;
            const data = await res.json();

            // Update HUD CPU
            const cpuRing = document.querySelector('.hud-ring[data-metric="cpu"] .hud-ring-fill');
            const cpuVal = document.querySelector('.hud-ring[data-metric="cpu"] .hud-value');
            if (cpuRing && cpuVal) {
                const pct = Math.min(data.cpu_percent || 0, 100);
                const circ = 2 * Math.PI * 18;
                cpuRing.style.strokeDasharray = `${circ * pct / 100} ${circ}`;
                cpuVal.textContent = pct.toFixed(0) + '%';
                cpuRing.style.stroke = pct > 80 ? 'var(--neon-red)' : 'var(--neon-cyan)';
            }

            // Update HUD Memory
            const memBar = document.querySelector('.hud-bar-container[data-metric="memory"] .hud-bar-fill');
            const memVal = document.querySelector('.hud-bar-container[data-metric="memory"] .hud-bar-value');
            if (memBar && memVal) {
                const pct = Math.min(data.memory_percent || 0, 100);
                memBar.style.width = pct + '%';
                memVal.textContent = pct.toFixed(0) + '%';
                memBar.style.background = pct > 80
                    ? 'linear-gradient(90deg, var(--neon-red), var(--neon-amber))'
                    : 'linear-gradient(90deg, var(--neon-cyan), var(--neon-purple))';
            }
        } catch (e) {
            // silently ignore
        }
    }

    initCleanup() {
        window.addEventListener('beforeunload', () => {
            if (this.sseSource) {
                this.sseSource.close();
                this.sseSource = null;
            }
            this._metricsPollingActive = false;
            if (this.metricsTimeout) {
                clearTimeout(this.metricsTimeout);
                this.metricsTimeout = null;
            }
            if (this._canvasResizeHandler) {
                window.removeEventListener('resize', this._canvasResizeHandler);
            }
            if (this._mediaQueryList && this._mediaQueryListener) {
                this._mediaQueryList.removeEventListener('change', this._mediaQueryListener);
            }
            if (this._resizeHandler) {
                window.removeEventListener('resize', this._resizeHandler);
            }
            if (this._keydownHandler) {
                document.removeEventListener('keydown', this._keydownHandler);
            }
        });
    }

    // ============================================================
    // SSE
    // ============================================================
    // EventSource cannot send custom headers; when a token exists it is
    // passed as the `token` query parameter (backend contract).
    buildSseUrl() {
        const url = '/api/v1/events';
        const token = this.webuiToken || localStorage.getItem('webui_token') || null;
        return token ? `${url}?token=${encodeURIComponent(token)}` : url;
    }

    initSSE() {
        const connect = () => {
            if (this.sseSource) {
                this.sseSource.close();
                this.sseSource = null;
            }
            this.sseSource = new EventSource(this.buildSseUrl());

            this.sseSource.onmessage = (event) => {
                try {
                    const data = JSON.parse(event.data);
                    this.handleSSE(data);
                } catch (e) {
                    console.error('SSE parse error:', e);
                }
            };

            this.sseSource.onopen = () => {
                this._sseReconnectAttempts = 0;
                this.addTerminalLog('info', 'SSE connected');
            };

            this.sseSource.onerror = () => {
                this.addTerminalLog('error', this.t('errorSSE'));
                if (this.sseSource) {
                    this.sseSource.close();
                    this.sseSource = null;
                }
                this._sseReconnectAttempts = (this._sseReconnectAttempts || 0) + 1;
                const delay = Math.min(1000 * Math.pow(2, this._sseReconnectAttempts), 30000);
                setTimeout(connect, delay);
            };
        };
        connect();
    }

    handleSSE(data) {
        if (data.type === 'ToolCallCount') {
            const tool = this.tools.find(t => t.name === data.tool);
            if (tool) {
                const isCalling = data.is_calling !== undefined ? data.is_calling : data.isCalling;
                const isBusy = data.is_busy !== undefined ? data.is_busy : data.isBusy;
                tool.call_count = data.count;
                tool.is_calling = isCalling;
                tool.is_busy = isBusy;
                if (!this.callHistory[tool.name]) this.callHistory[tool.name] = [];
                this.callHistory[tool.name].push({
                    time: new Date().toLocaleTimeString(),
                    count: data.count,
                    is_calling: isCalling
                });
                if (this.callHistory[tool.name].length > 50) {
                    this.callHistory[tool.name].shift();
                }
                this.render();
                if (!isCalling && document.getElementById('calls-modal')?.classList.contains('show')) {
                    clearTimeout(this._callsRefreshTimer);
                    this._callsRefreshTimer = setTimeout(() => this.loadGlobalCalls(), 80);
                }
            }
        } else if (data.type === 'ToolEnabled') {
            const tool = this.tools.find(t => t.name === data.tool);
            if (tool) {
                tool.enabled = data.enabled;
                this.render();
            }
        } else if (data.type === 'McpServiceStatus') {
            this.updateMCPStatus(data.running);
            this.addTerminalLog('info', `MCP service running=${data.running}`);
        } else if (data.type === 'ConcurrentCalls') {
            this.currentConcurrency = data.current;
            const el = document.querySelector('.hud-number[data-metric="concurrency"]');
            if (el) el.textContent = `${data.current}/${data.max}`;
        } else if (data.type === 'Log') {
            const rawLevel = String(data.level || 'info').toLowerCase();
            const level = ['info', 'warn', 'error', 'debug', 'trace'].includes(rawLevel) ? rawLevel : 'info';
            this.addTerminalLog(level, data.message || '');
        }
    }

    updateMCPStatus(running) {
        const toggleEl = document.getElementById('mcp-toggle');
        if (toggleEl) toggleEl.checked = running;
        const labelEl = document.getElementById('mcp-toggle-label');
        if (labelEl) labelEl.title = running ? this.t('mcpRunning') : this.t('mcpStopped');
    }

    // ============================================================
    // TERMINAL LOG (Modal + Bounded History + Collapsible ARGS/OUTPUT)
    // ============================================================
    addTerminalLog(level, message, customTime = null) {
        const time = customTime || new Date().toLocaleTimeString();
        this.terminalLogs.push({ time, level, message });
        if (this.terminalLogs.length > 300) this.terminalLogs.shift();

        const container = document.getElementById('terminal-logs');
        if (!container) return;

        const shouldAutoScroll = this.isLogsNearBottom(container);
        const line = document.createElement('div');
        line.className = 'terminal-line';

        let msgHtml = '';
        const nlIdx = message.indexOf('\n');
        if (nlIdx !== -1 || message.length > 120) {
            const headline = nlIdx !== -1
                ? message.slice(0, nlIdx)
                : message.slice(0, 72) + '...';
            const body = nlIdx !== -1 ? message.slice(nlIdx + 1) : message;
            const compact = body
                .replace(/^(ARGS|OUTPUT):\s*/i, '')
                .replace(/\s+/g, ' ')
                .trim();
            const preview = nlIdx !== -1
                ? (compact.length > 80 ? compact.slice(0, 80) + '...' : compact)
                : '';
            const previewHtml = preview
                ? `<span class="log-preview-chip">${this.escapeHtml(preview)}</span>`
                : '';
            const kind = message.includes('\nARGS:\n')
                ? 'args'
                : (message.includes('\nOUTPUT:\n') ? 'output' : 'other');
            const expandArgs = localStorage.getItem('mcp_expand_args') === '1';
            const expandOutput = localStorage.getItem('mcp_expand_output') === '1';
            const isOpen = (kind === 'args' && expandArgs) || (kind === 'output' && expandOutput);
            msgHtml = `<details class="log-expandable" data-log-kind="${kind}"${isOpen ? ' open' : ''}><summary class="log-expandable-summary">${this.escapeHtml(headline)}${previewHtml}</summary><pre class="log-expandable-body">${this.escapeHtml(body)}</pre></details>`;
        } else {
            msgHtml = this.escapeHtml(message);
        }

        line.innerHTML = `<span class="terminal-timestamp">${this.escapeHtml(time)}</span><span class="terminal-level ${level}">${level.toUpperCase()}</span><span class="terminal-msg">${msgHtml}</span>`;
        container.appendChild(line);

        while (container.children.length > 300) {
            container.removeChild(container.firstChild);
        }
        if (shouldAutoScroll) {
            container.scrollTop = container.scrollHeight;
        }
    }

    isLogsNearBottom(container, threshold = 40) {
        if (!container) return true;
        return container.scrollHeight - container.scrollTop - container.clientHeight <= threshold;
    }

    scrollLogsToBottom() {
        const container = document.getElementById('terminal-logs');
        if (!container) return;
        container.scrollTop = container.scrollHeight;
        requestAnimationFrame(() => {
            container.scrollTop = container.scrollHeight;
        });
    }

    async loadLogHistory() {
        try {
            const res = await this.apiFetch('/api/logs/history');
            if (!res.ok) return;
            const entries = await res.json();
            this.terminalLogs = [];
            const container = document.getElementById('terminal-logs');
            if (container) container.innerHTML = '';
            for (const item of entries) {
                this.addTerminalLog(item.level || 'info', item.message || '', item.timestamp || '');
            }
            this.scrollLogsToBottom();
        } catch (e) {}
    }

    async clearTerminal() {
        this.terminalLogs = [];
        const container = document.getElementById('terminal-logs');
        if (container) container.innerHTML = '';
        try {
            await this.apiFetch('/api/logs/clear', { method: 'POST' });
        } catch (e) {}
    }

    setTerminalCollapsed(_collapsed) {
        // Replaced by #log-modal
    }

    // ============================================================
    // GLOBAL CALL HISTORY (Decoupled from System Logs + Highlight + Filter)
    // ============================================================
    highlightWithHljs(raw, lang) {
        const text = String(raw || '');
        if (window.hljs) {
            try {
                if (lang && lang !== 'auto' && window.hljs.getLanguage(lang)) {
                    return window.hljs.highlight(text, { language: lang, ignoreIllegals: true }).value;
                }
                if (lang === 'auto') {
                    return window.hljs.highlightAuto(text).value;
                }
            } catch (e) {}
        }
        return this.escapeHtml(text);
    }

    highlightJson(raw) {
        if (window.hljs) return this.highlightWithHljs(raw || '{}', 'json');
        const escaped = this.escapeHtml(raw || '{}');
        return escaped.replace(
            /(&quot;(?:\\.|[^&])*?&quot;)(\s*:)?|\b(true|false|null)\b|\b(-?\d+(?:\.\d+)?)\b/g,
            (match, str, colon, boolVal, numVal) => {
                if (str) {
                    if (colon) return `<span class="hl-key">${str}</span>${colon}`;
                    return `<span class="hl-str">${str}</span>`;
                }
                if (boolVal) return `<span class="hl-num">${boolVal}</span>`;
                if (numVal) return `<span class="hl-num">${numVal}</span>`;
                return match;
            }
        );
    }

    highlightBashOutput(raw) {
        return this.escapeHtml(raw || '')
            .replace(/^(Exit code:\s*0)$/gm, '<span class="hl-ok">$1</span>')
            .replace(/^(Exit code:\s*(?!0\b)\d+|STDERR:|Error:.*)$/gm, '<span class="hl-err">$1</span>')
            .replace(/^(STDOUT:)$/gm, '<span class="hl-lbl">$1</span>');
    }

    highlightShell(cmd) {
        if (window.hljs) {
            try {
                const html = this.highlightWithHljs(cmd || '', 'bash');
                const tmp = document.createElement('div');
                tmp.innerHTML = html;
                let isCmdPos = true;
                const keepCmdKw = new Set(['if', 'then', 'else', 'elif', 'do', 'while', 'until', 'sudo', 'nohup', 'exec', 'time', 'env']);
                const walk = (node) => {
                    const children = Array.from(node.childNodes);
                    for (const child of children) {
                        if (child.nodeType === 1) {
                            const cls = child.className || '';
                            if (cls.includes('hljs-built_in') || cls.includes('hljs-keyword')) {
                                const txt = child.textContent.trim();
                                isCmdPos = keepCmdKw.has(txt);
                            } else if (cls.includes('hljs-string') || cls.includes('hljs-number') || cls.includes('hljs-variable')) {
                                isCmdPos = false;
                            }
                            continue;
                        }
                        if (child.nodeType !== 3) continue;
                        const text = child.nodeValue || '';
                        if (!text) continue;
                        const frag = document.createDocumentFragment();
                        const re = /(&&|\|\||>>|<<|[|;&<>()\n])|(--?[A-Za-z0-9_.-]+)|([^\s;&|<>()]+)/g;
                        let lastIdx = 0;
                        let m;
                        while ((m = re.exec(text)) !== null) {
                            if (m.index > lastIdx) {
                                frag.appendChild(document.createTextNode(text.slice(lastIdx, m.index)));
                            }
                            const [tok, op, flag, word] = m;
                            if (op) {
                                if (op === '\n') {
                                    frag.appendChild(document.createTextNode('\n'));
                                } else {
                                    const sp = document.createElement('span');
                                    sp.className = 'hl-op';
                                    sp.textContent = op;
                                    frag.appendChild(sp);
                                }
                                isCmdPos = (op !== ')');
                            } else if (flag) {
                                const sp = document.createElement('span');
                                sp.className = 'hl-flag';
                                sp.textContent = flag;
                                frag.appendChild(sp);
                                isCmdPos = false;
                            } else if (word) {
                                if (isCmdPos && /^[A-Za-z_][A-Za-z0-9_]*=/.test(word)) {
                                    const eqIdx = word.indexOf('=');
                                    const vSp = document.createElement('span');
                                    vSp.className = 'hl-var';
                                    vSp.textContent = word.slice(0, eqIdx);
                                    frag.appendChild(vSp);
                                    frag.appendChild(document.createTextNode(word.slice(eqIdx)));
                                } else if (isCmdPos) {
                                    const sp = document.createElement('span');
                                    sp.className = 'hl-cmd';
                                    sp.textContent = word;
                                    frag.appendChild(sp);
                                    isCmdPos = keepCmdKw.has(word);
                                } else if (/^(~\/|\/|\.\/|\.\.\/)/.test(word)) {
                                    const sp = document.createElement('span');
                                    sp.className = 'hl-path';
                                    sp.textContent = word;
                                    frag.appendChild(sp);
                                } else {
                                    frag.appendChild(document.createTextNode(word));
                                }
                            }
                            lastIdx = re.lastIndex;
                        }
                        if (lastIdx < text.length) {
                            frag.appendChild(document.createTextNode(text.slice(lastIdx)));
                        }
                        node.replaceChild(frag, child);
                    }
                };
                walk(tmp);
                return tmp.innerHTML;
            } catch (e) {}
        }
        const kw = new Set([
            'if', 'then', 'else', 'elif', 'fi', 'for', 'in', 'do', 'done',
            'while', 'until', 'case', 'esac', 'function', 'export', 'local',
            'return', 'exit', 'exec', 'nohup', 'sudo', 'true', 'false'
        ]);
        return String(cmd || '').split('\n').map(line => {
            const escaped = this.escapeHtml(line);
            const trimmed = escaped.trimStart();
            if (trimmed.startsWith('#')) {
                return `<span class="hl-cmt">${escaped}</span>`;
            }
            let isCmdPos = true;
            return escaped.replace(
                /(&quot;(?:\\.|[^&])*?&quot;|&#39;[^&]*?&#39;)|(\$\{?[A-Za-z_][A-Za-z0-9_]*\}?)|(\s--?[A-Za-z0-9_-]+)|(&amp;&amp;|\|\||[|;&<>]+)|(\b[A-Za-z0-9_./-]+\b)/g,
                (m, str, varTok, flag, op, word) => {
                    if (str) { isCmdPos = false; return `<span class="hl-str">${str}</span>`; }
                    if (varTok) { isCmdPos = false; return `<span class="hl-var">${varTok}</span>`; }
                    if (flag) { isCmdPos = false; return `<span class="hl-flag">${flag}</span>`; }
                    if (op) { isCmdPos = true; return `<span class="hl-op">${op}</span>`; }
                    if (word) {
                        if (kw.has(word)) {
                            isCmdPos = (word === 'sudo' || word === 'nohup' || word === 'exec');
                            return `<span class="hl-kw">${word}</span>`;
                        }
                        if (isCmdPos) {
                            isCmdPos = false;
                            return `<span class="hl-cmd">${word}</span>`;
                        }
                        return word;
                    }
                    return m;
                }
            );
        }).join('\n');
    }

    detectLangByPath(filePath) {
        const ext = String(filePath || '').split('.').pop().toLowerCase();
        const map = {
            rs: 'rust', py: 'python', js: 'javascript', mjs: 'javascript', cjs: 'javascript',
            ts: 'typescript', tsx: 'typescript', jsx: 'javascript', json: 'json',
            yaml: 'yaml', yml: 'yaml', toml: 'ini', ini: 'ini', conf: 'ini',
            html: 'xml', htm: 'xml', xml: 'xml', svg: 'xml', css: 'css', scss: 'scss',
            md: 'markdown', sh: 'bash', bash: 'bash', zsh: 'bash', sql: 'sql',
            go: 'go', java: 'java', c: 'c', h: 'c', cpp: 'cpp', hpp: 'cpp',
            diff: 'diff', patch: 'diff'
        };
        return map[ext] || '';
    }

    highlightOutput(rec, parsedArgs) {
        const out = String(rec.output || '');
        if (!out) return '';
        if (rec.tool_name === 'Bash') return this.highlightBashOutput(out);
        if (rec.tool_name === 'Diff') return this.highlightWithHljs(out, 'diff');
        const trimmed = out.trimStart();
        if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
            return this.highlightWithHljs(out, 'json');
        }
        if (rec.tool_name === 'Read' && parsedArgs && parsedArgs.path) {
            const lang = this.detectLangByPath(parsedArgs.path);
            if (lang) return this.highlightWithHljs(out, lang);
        }
        return this.escapeHtml(out);
    }

    getToolBadgeClass(name) {
        if (name === 'Bash' || name === 'ExecutePython') return 'tool-bash';
        if (['Read', 'Glob', 'Grep', 'Diff'].includes(name)) return 'tool-read';
        if (['Edit', 'Write', 'FileOps', 'Office', 'Git'].includes(name)) return 'tool-write';
        return '';
    }

    extractCallPreview(rec) {
        const raw = rec.args || '{}';
        try {
            const obj = JSON.parse(raw);
            if (rec.tool_name === 'Bash' && obj.command) {
                const firstLine = String(obj.command).split('\n')[0].trim();
                const text = '$ ' + (firstLine.length > 90 ? firstLine.slice(0, 90) + '...' : firstLine);
                return `<span class="call-record-preview call-cmd-preview">${this.escapeHtml(text)}</span>`;
            }
            if (rec.tool_name === 'ExecutePython' && obj.code) {
                const firstLine = String(obj.code).split('\n')[0].trim();
                const text = 'py: ' + (firstLine.length > 90 ? firstLine.slice(0, 90) + '...' : firstLine);
                return `<span class="call-record-preview call-cmd-preview">${this.escapeHtml(text)}</span>`;
            }
            if (obj.path) {
                const prefix = obj.pattern ? `${obj.pattern} @ ` : '';
                const text = prefix + String(obj.path);
                return `<span class="call-record-preview call-path-preview">${this.escapeHtml(text.length > 90 ? text.slice(0, 90) + '...' : text)}</span>`;
            }
            if (Array.isArray(obj.files) && obj.files.length && obj.files[0].path) {
                const extra = obj.files.length > 1 ? ` (+${obj.files.length - 1})` : '';
                const text = String(obj.files[0].path) + extra;
                return `<span class="call-record-preview call-path-preview">${this.escapeHtml(text.length > 90 ? text.slice(0, 90) + '...' : text)}</span>`;
            }
            if (Array.isArray(obj.paths) && obj.paths.length) {
                const extra = obj.paths.length > 1 ? ` (+${obj.paths.length - 1})` : '';
                const text = String(obj.paths[0]) + extra;
                return `<span class="call-record-preview call-path-preview">${this.escapeHtml(text.length > 90 ? text.slice(0, 90) + '...' : text)}</span>`;
            }
        } catch (e) {
            const cmdMatch = raw.match(/"command"\s*:\s*"((?:\\.|[^"\\])+)"/);
            if (rec.tool_name === 'Bash' && cmdMatch) {
                const text = '$ ' + cmdMatch[1].replace(/\\n/g, ' ').trim();
                return `<span class="call-record-preview call-cmd-preview">${this.escapeHtml(text.length > 90 ? text.slice(0, 90) + '...' : text)}</span>`;
            }
            const pathMatch = raw.match(/"path"\s*:\s*"([^"]+)"/);
            if (pathMatch) {
                const text = pathMatch[1];
                return `<span class="call-record-preview call-path-preview">${this.escapeHtml(text.length > 90 ? text.slice(0, 90) + '...' : text)}</span>`;
            }
        }
        const compact = raw.replace(/\s+/g, ' ').trim();
        return `<span class="call-record-preview">${this.escapeHtml(compact.length > 80 ? compact.slice(0, 80) + '...' : compact)}</span>`;
    }

    async loadGlobalCalls() {
        try {
            const res = await this.apiFetch('/api/calls/history');
            if (!res.ok) return;
            this.globalCallRecords = await res.json();
            this.populateCallToolFilter();
            this.renderGlobalCalls();
        } catch (e) {}
    }

    populateCallToolFilter() {
        const sel = document.getElementById('calls-tool-filter');
        if (!sel) return;
        const current = sel.value;
        const names = new Set((this.globalCallRecords || []).map(r => r.tool_name));
        const sorted = Array.from(names).sort();
        sel.innerHTML = '<option value="">全部工具</option>' +
            sorted.map(n => `<option value="${this.escapeHtml(n)}">${this.escapeHtml(n)}</option>`).join('');
        if (names.has(current)) sel.value = current;
    }

    renderGlobalCalls() {
        const container = document.getElementById('calls-history-list');
        if (!container) return;
        const expandedIds = new Set(
            Array.from(container.querySelectorAll('details.call-record-item[open]'))
                .map(el => Number(el.dataset.callId))
        );
        const toolFilter = document.getElementById('calls-tool-filter')?.value || '';
        const statusFilter = document.getElementById('calls-status-filter')?.value || '';
        const query = (document.getElementById('calls-search-input')?.value || '').trim().toLowerCase();
        const expandArgs = localStorage.getItem('mcp_calls_expand_args') === '1';
        const expandOutput = localStorage.getItem('mcp_calls_expand_output') === '1';

        const filtered = (this.globalCallRecords || []).filter(rec => {
            if (toolFilter && rec.tool_name !== toolFilter) return false;
            if (statusFilter === 'ok' && rec.error) return false;
            if (statusFilter === 'err' && !rec.error) return false;
            if (query) {
                const hay = `${rec.tool_name}\n${rec.args}\n${rec.output}`.toLowerCase();
                if (!hay.includes(query)) return false;
            }
            return true;
        });

        if (!filtered.length) {
            container.innerHTML = '<div style="padding:1rem;color:var(--text-muted)">暂无匹配的调用记录</div>';
            return;
        }

        this.fullCallCache = this.fullCallCache || {};
        this.expandedFullIds = this.expandedFullIds || new Set();

        container.innerHTML = filtered.map(rec => {
            const isFullExpanded = this.expandedFullIds.has(rec.id) && !!this.fullCallCache[rec.id];
            const activeRec = isFullExpanded
                ? { ...rec, args: this.fullCallCache[rec.id].args, output: this.fullCallCache[rec.id].output }
                : rec;
            const badgeCls = this.getToolBadgeClass(rec.tool_name);
            const previewHtml = this.extractCallPreview(rec);
            const preCls = isFullExpanded ? 'call-record-pre expanded-full' : 'call-record-pre';
            const mkExpandBtn = (isTrunc, totalLen) => (isTrunc || isFullExpanded)
                ? `<button type="button" class="call-expand-btn" data-expand-full="${rec.id}">${isFullExpanded ? '收起完整' : `展开完整 (${totalLen} 字)`}</button>`
                : '';
            let parsedArgs = null;
            try { parsedArgs = JSON.parse(activeRec.args || '{}'); } catch (e) {}
            let bashCmdBlock = '';
            if (rec.tool_name === 'Bash' && parsedArgs && parsedArgs.command) {
                bashCmdBlock = `
                        <details data-part="cmd"${expandArgs ? ' open' : ''}>
                            <summary class="call-record-label" style="cursor:pointer">COMMAND <button type="button" class="call-copy-btn" data-copy="cmd" data-id="${rec.id}">复制</button>${mkExpandBtn(rec.args_truncated, rec.args_len)}</summary>
                            <pre class="${preCls} hljs">${this.highlightShell(parsedArgs.command)}</pre>
                        </details>`;
            } else if (rec.tool_name === 'ExecutePython' && parsedArgs && parsedArgs.code) {
                bashCmdBlock = `
                        <details data-part="cmd"${expandArgs ? ' open' : ''}>
                            <summary class="call-record-label" style="cursor:pointer">PYTHON <button type="button" class="call-copy-btn" data-copy="cmd" data-id="${rec.id}">复制</button>${mkExpandBtn(rec.args_truncated, rec.args_len)}</summary>
                            <pre class="${preCls} hljs">${this.highlightWithHljs(parsedArgs.code, 'python')}</pre>
                        </details>`;
            }
            const argsHtml = this.highlightJson(activeRec.args);
            const outHtml = this.highlightOutput(activeRec, parsedArgs);
            const anyOpen = expandArgs || expandOutput || expandedIds.has(rec.id) || isFullExpanded;
            return `
            <div class="call-record-li">
                <details class="call-record-item" data-call-id="${rec.id}"${anyOpen ? ' open' : ''}>
                    <summary class="call-record-summary">
                        <span>${this.escapeHtml(rec.timestamp)}</span>
                        <span class="call-tool-badge ${badgeCls}">${this.escapeHtml(rec.tool_name)}</span>
                        ${previewHtml}
                        <span class="call-record-meta">
                            <span>${rec.duration_ms} ms</span>
                            <span class="${rec.error ? 'call-badge-err' : 'call-badge-ok'}">${rec.error ? 'ERR' : 'OK'}</span>
                        </span>
                    </summary>
                    <div class="call-record-body">
                        ${bashCmdBlock}
                        <details data-part="args"${(expandArgs && !bashCmdBlock) ? ' open' : ''}>
                            <summary class="call-record-label" style="cursor:pointer">ARGS <button type="button" class="call-copy-btn" data-copy="args" data-id="${rec.id}">复制</button>${mkExpandBtn(rec.args_truncated, rec.args_len)}</summary>
                            <pre class="${preCls}">${argsHtml}</pre>
                        </details>
                        <details data-part="output"${expandOutput ? ' open' : ''}>
                            <summary class="call-record-label" style="cursor:pointer">OUTPUT <button type="button" class="call-copy-btn" data-copy="output" data-id="${rec.id}">复制</button>${mkExpandBtn(rec.output_truncated, rec.output_len)}</summary>
                            <pre class="${preCls}">${outHtml}</pre>
                        </details>
                    </div>
                </details>
            </div>`;
        }).join('');
    }

    async clearGlobalCalls() {
        this.globalCallRecords = [];
        this.renderGlobalCalls();
        try {
            await this.apiFetch('/api/calls/clear', { method: 'POST' });
        } catch (e) {}
    }

    // ============================================================
    // DATA LOADING
    // ============================================================

    /**
     * Unified API fetch wrapper.
     * Automatically injects Authorization: Bearer <token> when available.
     * Automatically upgrades legacy /api/... paths to /api/v1/... .
     * Token priority: instance property > localStorage.
     */
    async apiFetch(url, options = {}) {
        const token = this.webuiToken || localStorage.getItem('webui_token') || null;
        const merged = { ...options };
        if (token) {
            merged.headers = {
                ...(options.headers || {}),
                'Authorization': `Bearer ${token}`
            };
        }
        // Route legacy /api/xxx to versioned /api/v1/xxx
        // apiBase 无尾斜杠，升级时需补上 '/'，否则会拼出 /api/v1tools
        const resolvedUrl = (url.startsWith('/api/') && !url.startsWith('/api/v1/'))
            ? this.apiBase + '/' + url.substring(5)
            : url;
        return fetch(resolvedUrl, merged);
    }

    async loadData() {
        this.showLoading(true);
        this.showRetry(false);
        try {
            const results = await Promise.allSettled([
                this.apiFetch('/api/tools'),
                this.apiFetch('/api/config'),
                this.apiFetch('/api/python-fs-access'),
                this.apiFetch('/api/tool-presets'),
                this.apiFetch('/api/tool-presets/current')
            ]);

            const [toolsRes, configRes, fsRes, presetsRes, currentPresetRes] = results.map(r => {
                if (r.status === 'fulfilled') return r.value;
                return null;
            });

            if (toolsRes && toolsRes.ok) {
                const toolsData = await toolsRes.json();
                this.tools = Array.isArray(toolsData) ? toolsData : (toolsData.tools || []);
                this.tools.forEach(t => {
                    if (!this.callHistory[t.name]) this.callHistory[t.name] = [];
                });
            } else {
                this.tools = [];
            }

            if (configRes && configRes.ok) {
                this.config = await configRes.json();
                if (this.config.webui_token) {
                    this.webuiToken = this.config.webui_token;
                    localStorage.setItem('webui_token', this.config.webui_token);
                }
            }

            if (fsRes && fsRes.ok) {
                const fsData = await fsRes.json();
                this.pythonFsAccessEnabled = fsData.enabled || false;
            }

            if (presetsRes && presetsRes.ok) {
                this.presets = await presetsRes.json();
            }

            if (currentPresetRes && currentPresetRes.ok) {
                const data = await currentPresetRes.json();
                this.currentPreset = data.preset || null;
            }

            this.showLoading(false);
            this.render();
        } catch (err) {
            this.showLoading(false);
            this.showRetry(true, this.t('errorLoading'));
        }
    }

    async loadToolInfo(name) {
        try {
            const res = await this.apiFetch(`/api/tool/${encodeURIComponent(name)}/detail`);
            if (res.ok) return await res.json();
        } catch (e) {}
        return null;
    }

    // ============================================================
    // 3D CARD TILT (Event Delegation)
    // ============================================================
    initCardTiltDelegation() {
        const safeContainer = document.getElementById('safe-tools');
        const dangerContainer = document.getElementById('dangerous-tools');

        const getCard = (el) => el?.closest('.tool-card');

        const handleMouseEnter = (e) => {
            const card = getCard(e.target);
            if (!card) return;
            const relatedCard = getCard(e.relatedTarget);
            if (relatedCard === card) return;
            if (!this._cardTiltState.has(card)) {
                this._cardTiltState.set(card, { rafId: null, targetTransform: '' });
            }
        };

        const handleMouseMove = (e) => {
            const card = getCard(e.target);
            if (!card) return;
            let state = this._cardTiltState.get(card);
            if (!state) {
                state = { rafId: null, targetTransform: '' };
                this._cardTiltState.set(card, state);
            }
            const rect = card.getBoundingClientRect();
            const x = e.clientX - rect.left;
            const y = e.clientY - rect.top;
            const cx = rect.width / 2;
            const cy = rect.height / 2;
            const dx = (x - cx) / cx;
            const dy = (y - cy) / cy;
            state.targetTransform = `perspective(800px) rotateY(${dx * 5}deg) rotateX(${-dy * 5}deg) translateZ(8px)`;
            if (!state.rafId) {
                state.rafId = requestAnimationFrame(() => {
                    if (state.targetTransform) {
                        card.style.transform = state.targetTransform;
                        card.style.transition = 'transform 0.1s ease-out';
                    }
                    state.rafId = null;
                });
            }
        };

        const handleMouseLeave = (e) => {
            const card = getCard(e.target);
            if (!card) return;
            const relatedCard = getCard(e.relatedTarget);
            if (relatedCard === card) return;
            const state = this._cardTiltState.get(card);
            if (state) {
                if (state.rafId) {
                    cancelAnimationFrame(state.rafId);
                    state.rafId = null;
                }
                state.targetTransform = '';
            }
            card.style.transform = 'perspective(800px) rotateY(0) rotateX(0) translateZ(0)';
            card.style.transition = 'transform 0.3s ease-out';
        };

        [safeContainer, dangerContainer].forEach(container => {
            if (!container) return;
            container.addEventListener('mouseenter', handleMouseEnter, true);
            container.addEventListener('mousemove', handleMouseMove);
            container.addEventListener('mouseleave', handleMouseLeave, true);
        });
    }

    // ============================================================
    // EVENT BINDING
    // ============================================================
    bindEvents() {
        // Language
        document.getElementById('lang-toggle')?.addEventListener('click', () => {
            this.lang = this.lang === 'zh' ? 'en' : 'zh';
            document.getElementById('lang-toggle').textContent = this.lang === 'zh' ? 'EN' : '中文';
            this.render();
        });

        // Theme toggle
        document.getElementById('theme-toggle')?.addEventListener('click', () => {
            this.cycleTheme();
        });

        // Sidebar
        document.getElementById('menu-btn')?.addEventListener('click', () => {
            document.getElementById('sidebar')?.classList.add('open');
            document.getElementById('overlay')?.classList.add('show');
            document.getElementById('menu-btn')?.setAttribute('aria-expanded', 'true');
        });
        document.getElementById('close-sidebar')?.addEventListener('click', this.closeSidebar.bind(this));
        document.getElementById('overlay')?.addEventListener('click', this.closeSidebar.bind(this));

        // MCP Toggle
        document.getElementById('mcp-toggle')?.addEventListener('change', (e) => {
            this.toggleMCPService(e.target.checked);
        });

        // Search
        const searchInput = document.getElementById('search-input');
        if (searchInput) {
            const debouncedSearch = debounce((e) => {
                this.searchQuery = e.target.value.toLowerCase().slice(0, 128);
                this.render();
            }, 150);
            searchInput.addEventListener('input', debouncedSearch);
        }

        // Sort
        document.getElementById('sort-select')?.addEventListener('change', (e) => {
            this.currentSort = e.target.value;
            this.render();
        });

        // Global Call History Modal
        const callsExpandArgs = document.getElementById('calls-expand-args');
        const callsExpandOutput = document.getElementById('calls-expand-output');
        if (callsExpandArgs) {
            callsExpandArgs.checked = localStorage.getItem('mcp_calls_expand_args') === '1';
            callsExpandArgs.addEventListener('change', (e) => {
                localStorage.setItem('mcp_calls_expand_args', e.target.checked ? '1' : '0');
                this.renderGlobalCalls();
            });
        }
        if (callsExpandOutput) {
            callsExpandOutput.checked = localStorage.getItem('mcp_calls_expand_output') === '1';
            callsExpandOutput.addEventListener('change', (e) => {
                localStorage.setItem('mcp_calls_expand_output', e.target.checked ? '1' : '0');
                this.renderGlobalCalls();
            });
        }
        document.getElementById('open-calls-btn')?.addEventListener('click', async () => {
            await this.loadGlobalCalls();
            this.openModal('calls-modal');
        });
        document.getElementById('close-calls-modal')?.addEventListener('click', () => this.closeModal('calls-modal'));
        document.getElementById('calls-refresh-btn')?.addEventListener('click', () => this.loadGlobalCalls());
        document.getElementById('calls-clear-btn')?.addEventListener('click', () => this.clearGlobalCalls());
        document.getElementById('calls-tool-filter')?.addEventListener('change', () => this.renderGlobalCalls());
        document.getElementById('calls-status-filter')?.addEventListener('change', () => this.renderGlobalCalls());
        document.getElementById('calls-search-input')?.addEventListener('input', () => this.renderGlobalCalls());
        document.getElementById('calls-history-list')?.addEventListener('click', async (e) => {
            const expandBtn = e.target.closest('.call-expand-btn');
            if (expandBtn) {
                e.preventDefault();
                e.stopPropagation();
                const id = Number(expandBtn.dataset.expandFull);
                this.expandedFullIds = this.expandedFullIds || new Set();
                this.fullCallCache = this.fullCallCache || {};
                if (this.expandedFullIds.has(id)) {
                    this.expandedFullIds.delete(id);
                    this.renderGlobalCalls();
                    return;
                }
                if (!this.fullCallCache[id]) {
                    expandBtn.textContent = '加载中...';
                    expandBtn.disabled = true;
                    try {
                        const res = await this.apiFetch(`/api/calls/${id}/full`);
                        if (res.ok) {
                            const data = await res.json();
                            this.fullCallCache[id] = { args: data.args || '', output: data.output || '' };
                        }
                    } catch (err) {}
                }
                this.expandedFullIds.add(id);
                this.renderGlobalCalls();
                return;
            }
            const btn = e.target.closest('.call-copy-btn');
            if (!btn) return;
            e.preventDefault();
            e.stopPropagation();
            const id = Number(btn.dataset.id);
            const part = btn.dataset.copy;
            const rec = (this.globalCallRecords || []).find(r => r.id === id);
            if (!rec) return;
            const cached = this.fullCallCache?.[id];
            const srcArgs = cached ? cached.args : (rec.args || '');
            const srcOut = cached ? cached.output : (rec.output || '');
            let txt = part === 'args' ? srcArgs : srcOut;
            if (part === 'cmd') {
                try { const p = JSON.parse(srcArgs || '{}'); txt = p.command || p.code || ''; } catch (err) {}
            }
            navigator.clipboard?.writeText(txt);
            const orig = btn.textContent;
            btn.textContent = '已复制';
            setTimeout(() => { btn.textContent = orig; }, 1200);
        });

        // Log Stream Modal
        const expandArgsToggle = document.getElementById('toggle-expand-args');
        const expandOutputToggle = document.getElementById('toggle-expand-output');
        if (expandArgsToggle) {
            expandArgsToggle.checked = localStorage.getItem('mcp_expand_args') === '1';
            expandArgsToggle.addEventListener('change', (e) => {
                const on = e.target.checked;
                localStorage.setItem('mcp_expand_args', on ? '1' : '0');
                document.querySelectorAll('#terminal-logs details.log-expandable[data-log-kind="args"]').forEach(el => {
                    el.open = on;
                });
            });
        }
        if (expandOutputToggle) {
            expandOutputToggle.checked = localStorage.getItem('mcp_expand_output') === '1';
            expandOutputToggle.addEventListener('change', (e) => {
                const on = e.target.checked;
                localStorage.setItem('mcp_expand_output', on ? '1' : '0');
                document.querySelectorAll('#terminal-logs details.log-expandable[data-log-kind="output"]').forEach(el => {
                    el.open = on;
                });
            });
        }
        document.getElementById('open-logs-btn')?.addEventListener('click', async () => {
            this.openModal('log-modal');
            await this.loadLogHistory();
            this.scrollLogsToBottom();
        });
        document.getElementById('close-log-modal')?.addEventListener('click', () => this.closeModal('log-modal'));
        document.getElementById('terminal-clear')?.addEventListener('click', (e) => {
            e.stopPropagation();
            this.clearTerminal();
        });

        // Modals
        document.getElementById('close-config-modal')?.addEventListener('click', () => this.closeModal('config-modal'));
        document.getElementById('close-restart-modal')?.addEventListener('click', () => this.closeModal('restart-modal'));
        document.getElementById('cancel-restart')?.addEventListener('click', () => this.closeModal('restart-modal'));
        document.getElementById('confirm-restart')?.addEventListener('click', () => this.doRestart());
        document.getElementById('edit-config-btn')?.addEventListener('click', () => this.openConfigModal());
        document.getElementById('restart-btn')?.addEventListener('click', () => this.openRestartModal());
        document.getElementById('save-config-btn')?.addEventListener('click', () => this.saveConfig());
        document.getElementById('cancel-config-btn')?.addEventListener('click', () => this.closeModal('config-modal'));

        // Custom dropdowns (NeonSelect); the hidden native <select> stays the value source.
        initNeonSelects();

        // Tool modal close
        document.getElementById('close-tool-modal')?.addEventListener('click', () => this.closeModal('tool-modal'));
        document.getElementById('close-tool-modal-btn')?.addEventListener('click', () => this.closeModal('tool-modal'));
        document.getElementById('tool-modal-toggle')?.addEventListener('click', () => this.toggleCurrentTool());

        // About modal
        document.getElementById('about-btn')?.addEventListener('click', () => this.openAboutModal());
        document.getElementById('close-about-modal')?.addEventListener('click', () => this.closeModal('about-modal'));
        document.getElementById('close-about-btn')?.addEventListener('click', () => this.closeModal('about-modal'));

        // Batch actions
        document.getElementById('batch-enable-all')?.addEventListener('click', () => this.batchEnableTools(true));
        document.getElementById('batch-disable-all')?.addEventListener('click', () => this.batchEnableTools(false));

        // Filter buttons
        document.querySelectorAll('#filter-group .filter-btn').forEach(btn => {
            btn.addEventListener('click', () => {
                this.currentFilter = btn.dataset.filter;
                document.querySelectorAll('#filter-group .filter-btn').forEach(b => b.classList.remove('active'));
                btn.classList.add('active');
                this.render();
            });
        });

        // Retry button
        document.getElementById('retry-btn')?.addEventListener('click', () => this.loadData());

        // Modal background click & ESC
        document.querySelectorAll('.modal').forEach(modal => {
            modal.addEventListener('click', (e) => {
                if (e.target === modal) {
                    this.closeModal(modal.id);
                }
            });
        });
        this._keydownHandler = (e) => {
            if (e.key === 'Escape') {
                const openModal = document.querySelector('.modal.show');
                if (openModal) {
                    this.closeModal(openModal.id);
                }
                if (document.getElementById('sidebar')?.classList.contains('open')) {
                    this.closeSidebar();
                }
            }
        };
        document.addEventListener('keydown', this._keydownHandler);

        // Sidebar mobile actions
        document.getElementById('sidebar-lang-toggle')?.addEventListener('click', () => {
            this.lang = this.lang === 'zh' ? 'en' : 'zh';
            const text = this.lang === 'zh' ? 'EN' : '中文';
            document.getElementById('lang-toggle').textContent = text;
            const sidebarLang = document.getElementById('sidebar-lang-toggle');
            if (sidebarLang) sidebarLang.textContent = text;
            this.render();
        });
        document.getElementById('sidebar-theme-toggle')?.addEventListener('click', () => {
            this.cycleTheme();
        });
        document.getElementById('sidebar-about-btn')?.addEventListener('click', () => {
            this.closeSidebar();
            this.openAboutModal();
        });

        // Event delegation for tool cards — avoids memory leaks and focus loss
        // from repeatedly cloning nodes and adding listeners on every render.
        const handleCardClick = (e) => {
            const toggleBtn = e.target.closest('.tool-toggle-btn');
            if (toggleBtn) {
                e.stopPropagation();
                const name = toggleBtn.dataset.tool;
                const enable = toggleBtn.dataset.action === 'enable';
                this.toggleTool(name, enable);
                return;
            }
            if (e.target.closest('.tool-fs-toggle')) return;
            const card = e.target.closest('.tool-card[data-tool]');
            if (card) {
                this.openToolModal(card.dataset.tool);
            }
        };
        document.getElementById('safe-tools')?.addEventListener('click', handleCardClick);
        document.getElementById('dangerous-tools')?.addEventListener('click', handleCardClick);

        const handleCardChange = (e) => {
            const fsToggle = e.target.closest('input[data-toggle="fs-access"]');
            if (fsToggle) {
                e.stopPropagation();
                this.togglePythonFsAccess(e.target.checked);
            }
        };
        document.getElementById('safe-tools')?.addEventListener('change', handleCardChange);
        document.getElementById('dangerous-tools')?.addEventListener('change', handleCardChange);

        // Event delegation for preset grid — avoids memory leaks from rebinding on every render
        document.getElementById('preset-grid')?.addEventListener('click', (e) => {
            const btn = e.target.closest('.preset-btn');
            if (btn) {
                const name = btn.dataset.preset;
                this.applyPreset(name);
            }
        });

        // Event delegation for alphabet nav — avoids memory leaks from rebinding on every render
        document.getElementById('alphabet-nav')?.addEventListener('click', (e) => {
            const btn = e.target.closest('button[data-letter]');
            if (btn) {
                this.setAlphabetFilter(btn.dataset.letter);
            }
        });

        this.initCardTiltDelegation();
    }

    closeSidebar() {
        document.getElementById('sidebar')?.classList.remove('open');
        document.getElementById('overlay')?.classList.remove('show');
        document.getElementById('menu-btn')?.setAttribute('aria-expanded', 'false');
    }

    closeModal(id) {
        document.getElementById(id)?.classList.remove('show');
        this.bgAnimationPaused = false;
        document.body.classList.remove('modal-open');
    }

    openModal(id) {
        document.getElementById(id)?.classList.add('show');
        this.bgAnimationPaused = true;
        document.body.classList.add('modal-open');
    }

    // ============================================================
    // ERROR HELPERS
    // ============================================================
    resolveApiError(err, res, operation) {
        if (!navigator.onLine) {
            return 'Network disconnected. Please check your network connection and try again.';
        }
        if (err instanceof TypeError || err?.name === 'TypeError') {
            return 'Server unreachable. Please verify the server is running.';
        }
        if (res) {
            if (res.status === 401) {
                return `Authentication failed (${operation}). Please check your token and try again.`;
            }
            if (res.status === 400) {
                return `Invalid request (${operation}). Please check your input.`;
            }
            if (res.status >= 500) {
                return `Server internal error (${operation}): ${res.status}. Please check server logs.`;
            }
            return `Request failed (${operation}): ${res.status} ${res.statusText}`;
        }
        return err?.message || 'Unknown error';
    }

    async parseErrorResponse(res) {
        try {
            const data = await res.json();
            return data?.error || `${res.status} ${res.statusText}`;
        } catch (e) {
            return `${res.status} ${res.statusText}`;
        }
    }

    // ============================================================
    // ACTIONS
    // ============================================================
    async toggleMCPService(enable) {
        let res = null;
        try {
            const endpoint = enable ? '/api/mcp/start' : '/api/mcp/stop';
            res = await this.apiFetch(endpoint, { method: 'POST' });
            if (!res.ok) {
                const msg = await this.parseErrorResponse(res);
                throw new Error(msg);
            }
            const data = await res.json();
            this.updateMCPStatus(enable);
        } catch (err) {
            const msg = this.resolveApiError(err, res, 'toggleMCPService');
            this.showError(msg);
            document.getElementById('mcp-toggle').checked = !enable;
        }
    }

    async toggleTool(name, enable) {
        let res = null;
        try {
            res = await this.apiFetch(`/api/tool/${encodeURIComponent(name)}/enable`, {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ enabled: enable })
            });
            if (!res.ok) {
                const msg = await this.parseErrorResponse(res);
                throw new Error(msg);
            }
            const tool = this.tools.find(t => t.name === name);
            if (tool) { tool.enabled = enable; this.render(); }
            return true;
        } catch (err) {
            const msg = this.resolveApiError(err, res, 'toggleTool');
            this.showError(msg);
            return false;
        }
    }

    async batchEnableTools(enabled) {
        let res = null;
        try {
            const toolNames = this.tools.map(t => t.name);
            if (toolNames.length > 100) {
                this.showError(this.t('batchSizeExceeded'));
                return;
            }
            res = await this.apiFetch('/api/tools/batch-enable', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ tools: toolNames, enabled })
            });
            if (!res.ok) {
                const msg = await this.parseErrorResponse(res);
                throw new Error(msg);
            }
            const data = await res.json();
            if (Array.isArray(data.changed)) {
                data.changed.forEach(name => {
                    const tool = this.tools.find(t => t.name === name);
                    if (tool) tool.enabled = enabled;
                });
            }
            if (Array.isArray(data.failed) && data.failed.length > 0) {
                const failedNames = data.failed.map(f => f[0]).join(', ');
                this.showError(`Failed to update: ${failedNames}`);
            } else {
                this.showSuccess(enabled ? this.t('batchEnableSuccess') : this.t('batchDisableSuccess'));
            }
            this.currentPreset = null; // Custom selection overrides preset
            this.render();
        } catch (err) {
            const msg = this.resolveApiError(err, res, 'batchEnableTools');
            this.showError(msg);
        }
    }

    async applyPreset(name) {
        let res = null;
        try {
            res = await this.apiFetch(`/api/tool-presets/apply/${encodeURIComponent(name)}`, {
                method: 'POST'
            });
            if (!res.ok) {
                const msg = await this.parseErrorResponse(res);
                throw new Error(msg);
            }
            const data = await res.json();
            if (data.success) {
                this.currentPreset = name;
                // Refresh tools to get updated enabled states
                const toolsRes = await this.apiFetch('/api/tools');
                if (toolsRes.ok) {
                    const toolsData = await toolsRes.json();
                    this.tools = toolsData.tools || [];
                }
                this.render();
                this.showSuccess(this.t('presetApplied').replace('{name}', name));
            }
        } catch (err) {
            const msg = this.resolveApiError(err, res, 'applyPreset');
            this.showError(msg);
        }
    }

    async togglePythonFsAccess(enabled) {
        let res = null;
        try {
            res = await this.apiFetch('/api/python-fs-access', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ enabled })
            });
            if (!res.ok) {
                const msg = await this.parseErrorResponse(res);
                throw new Error(msg);
            }
            this.pythonFsAccessEnabled = enabled;
            this.render();
            this.showSuccess(enabled ? 'Filesystem access enabled' : 'Filesystem access disabled');
        } catch (err) {
            const msg = this.resolveApiError(err, res, 'togglePythonFsAccess');
            this.showError(msg);
        }
    }

    currentModalToolName = null;

    getToolDescription(name) {
        const t = this.toolI18n[this.lang]?.[name];
        return t?.desc || this.tools.find(x => x.name === name)?.description || '';
    }

    getToolUsage(name) {
        const t = this.toolI18n[this.lang]?.[name];
        return t?.usage || this.tools.find(x => x.name === name)?.description || 'N/A';
    }

    async openToolModal(name) {
        this.currentModalToolName = name;
        const [info, stats] = await Promise.all([
            this.loadToolInfo(name),
            this.loadToolStats(name)
        ]);
        const tool = this.tools.find(t => t.name === name);
        if (!tool) return;

        const entry = this.toolI18n[this.lang]?.[name];
        document.getElementById('modal-tool-name').textContent = name;
        document.getElementById('modal-tool-description').textContent =
            (entry && entry.desc) || (info && info.description) || this.getToolDescription(name);
        document.getElementById('modal-tool-usage').textContent =
            (entry && entry.usage) || (info && info.usage) || 'N/A';

        const toggleBtn = document.getElementById('tool-modal-toggle');
        toggleBtn.textContent = tool.enabled ? this.t('disable') : this.t('enable');
        toggleBtn.className = `btn ${tool.enabled ? 'btn-warning' : 'btn-primary'}`;

        // Stats
        document.getElementById('modal-call-count').textContent = tool.call_count || 0;
        const recentCalls = stats?.recent_call_times || [];
        document.getElementById('modal-last-call').textContent = recentCalls[0] || 'N/A';
        document.getElementById('modal-avg-duration').textContent =
            (stats?.avg_duration_ms && stats.avg_duration_ms > 0) ? `${stats.avg_duration_ms.toFixed(0)} ms` : 'N/A';
        document.getElementById('modal-error-rate').textContent =
            (stats?.error_rate !== undefined) ? `${stats.error_rate.toFixed(1)}%` : 'N/A';

        // Chart — defer draw until layout is complete
        requestAnimationFrame(() => {
            this.drawToolChart(name, stats?.stats_history || []);
        });

        // Recent calls
        const callsList = document.getElementById('recent-calls-list');
        const recentRecords = stats?.recent_records || [];
        if (recentRecords.length) {
            callsList.innerHTML = recentRecords.map(rec => {
                const compactArgs = (rec.args || '{}').replace(/\s+/g, ' ').trim();
                const preview = compactArgs.length > 55 ? compactArgs.slice(0, 55) + '...' : compactArgs;
                return `
                <li class="call-record-li">
                    <details class="call-record-item">
                        <summary class="call-record-summary">
                            <span>${this.escapeHtml(rec.timestamp)}</span>
                            <span class="call-record-preview">${this.escapeHtml(preview)}</span>
                            <span class="call-record-meta">
                                <span>${rec.duration_ms} ms</span>
                                <span class="${rec.error ? 'call-badge-err' : 'call-badge-ok'}">${rec.error ? 'ERR' : 'OK'}</span>
                            </span>
                        </summary>
                        <div class="call-record-body">
                            <div class="call-record-label">ARGS</div>
                            <pre class="call-record-pre">${this.escapeHtml(rec.args || '{}')}</pre>
                            <div class="call-record-label">OUTPUT</div>
                            <pre class="call-record-pre">${this.escapeHtml(rec.output || '')}</pre>
                        </div>
                    </details>
                </li>
            `;
            }).join('');
        } else {
            callsList.innerHTML = recentCalls.length
                ? recentCalls.map(t => `<li>${this.escapeHtml(t)}</li>`).join('')
                : '<li>No recent calls</li>';
        }

        this.openModal('tool-modal');
    }

    async loadToolStats(name) {
        try {
            const res = await this.apiFetch(`/api/tool/${encodeURIComponent(name)}/stats`);
            if (res.ok) return await res.json();
        } catch (e) {}
        return null;
    }

    async toggleCurrentTool() {
        if (!this.currentModalToolName) return;
        const tool = this.tools.find(t => t.name === this.currentModalToolName);
        if (!tool) return;
        const success = await this.toggleTool(tool.name, !tool.enabled);
        if (success) this.closeModal('tool-modal');
        // 失败时 modal 保持打开，且错误已在 toggleTool 中显示
    }

    drawToolChart(name, history) {
        const canvas = document.getElementById('tool-chart');
        if (!canvas) return;
        const ctx = canvas.getContext('2d');
        const data = history.slice(-24);
        if (data.length < 2) { ctx.clearRect(0, 0, canvas.width, canvas.height); return; }

        const dpr = window.devicePixelRatio || 1;
        const cssWidth = canvas.offsetWidth || 300;
        const cssHeight = canvas.offsetHeight || 150;
        if (cssWidth === 0 || cssHeight === 0) return;
        canvas.width = cssWidth * dpr;
        canvas.height = cssHeight * dpr;
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        ctx.clearRect(0, 0, cssWidth, cssHeight);

        const max = Math.max(...data, 1);
        const w = cssWidth, h = cssHeight;
        const padLeft = 42, padRight = 15, padTop = 15, padBottom = 28;
        const chartW = w - padLeft - padRight;
        const chartH = h - padTop - padBottom;

        // Theme-aware colors
        const rootStyle = getComputedStyle(document.documentElement);
        const accent = rootStyle.getPropertyValue('--neon-cyan').trim() || '#2dd4bf';
        const muted = rootStyle.getPropertyValue('--text-muted').trim() || '#64748b';
        const gridColor = rootStyle.getPropertyValue('--border-color').trim() || 'rgba(45, 212, 191, 0.25)';

        // Parse accent hex to rgba for gradients
        let r = 45, g = 212, b = 191;
        const hexMatch = accent.match(/^#?([a-f\d]{2})([a-f\d]{2})([a-f\d]{2})$/i);
        if (hexMatch) {
            r = parseInt(hexMatch[1], 16);
            g = parseInt(hexMatch[2], 16);
            b = parseInt(hexMatch[3], 16);
        }

        // Compute points
        const points = data.map((count, i) => ({
            x: padLeft + (i / (data.length - 1)) * chartW,
            y: padTop + chartH - (count / max) * chartH
        }));

        // Grid lines (horizontal, dashed)
        ctx.strokeStyle = gridColor;
        ctx.lineWidth = 1;
        ctx.setLineDash([4, 4]);
        const ySteps = 4;
        for (let i = 0; i <= ySteps; i++) {
            const y = padTop + (i / ySteps) * chartH;
            ctx.beginPath();
            ctx.moveTo(padLeft, y);
            ctx.lineTo(padLeft + chartW, y);
            ctx.stroke();
        }
        ctx.setLineDash([]);

        // Y-axis labels (call count)
        ctx.fillStyle = muted;
        ctx.font = '10px var(--font-mono)';
        ctx.textAlign = 'right';
        ctx.textBaseline = 'middle';
        for (let i = 0; i <= ySteps; i++) {
            const val = Math.round(max * (1 - i / ySteps));
            const y = padTop + (i / ySteps) * chartH;
            ctx.fillText(val.toString(), padLeft - 8, y);
        }

        // X-axis labels (time intervals)
        ctx.textAlign = 'center';
        ctx.textBaseline = 'top';
        const xLabels = ['now', '30m', '60m', '90m', '120m'];
        const xIndices = [0, Math.floor(data.length / 4), Math.floor(data.length / 2), Math.floor(data.length * 3 / 4), data.length - 1];
        xIndices.forEach((idx, i) => {
            if (idx >= 0 && idx < data.length) {
                const x = padLeft + (idx / (data.length - 1)) * chartW;
                ctx.fillText(xLabels[i] || '', x, padTop + chartH + 8);
            }
        });

        // Smooth curve (Catmull-Rom spline → cubic Bezier with clamped control points)
        ctx.beginPath();
        ctx.strokeStyle = accent;
        ctx.lineWidth = 2.5;
        ctx.shadowColor = accent;
        ctx.shadowBlur = 14;
        ctx.lineCap = 'round';
        ctx.lineJoin = 'round';

        const chartMinY = padTop;
        const chartMaxY = padTop + chartH;

        ctx.moveTo(points[0].x, points[0].y);
        for (let i = 0; i < points.length - 1; i++) {
            const p0 = points[Math.max(0, i - 1)];
            const p1 = points[i];
            const p2 = points[i + 1];
            const p3 = points[Math.min(points.length - 1, i + 2)];

            // Lower tension (0.15 vs original 1/6≈0.167) to reduce overshoot
            const tension = 0.15;
            let cp1x = p1.x + (p2.x - p0.x) * tension;
            let cp1y = p1.y + (p2.y - p0.y) * tension;
            let cp2x = p2.x - (p3.x - p1.x) * tension;
            let cp2y = p2.y - (p3.y - p1.y) * tension;

            // Clamp control-point Y to chart bounds so the curve never dips below/above
            cp1y = Math.max(chartMinY, Math.min(chartMaxY, cp1y));
            cp2y = Math.max(chartMinY, Math.min(chartMaxY, cp2y));

            ctx.bezierCurveTo(cp1x, cp1y, cp2x, cp2y, p2.x, p2.y);
        }
        ctx.stroke();
        ctx.shadowBlur = 0;

        // Fill area under curve
        ctx.lineTo(points[points.length - 1].x, padTop + chartH);
        ctx.lineTo(points[0].x, padTop + chartH);
        ctx.closePath();
        const grad = ctx.createLinearGradient(0, padTop, 0, padTop + chartH);
        grad.addColorStop(0, `rgba(${r}, ${g}, ${b}, 0.22)`);
        grad.addColorStop(1, `rgba(${r}, ${g}, ${b}, 0.0)`);
        ctx.fillStyle = grad;
        ctx.fill();
    }

    // Display-only helper: strip the Win32 extended-length prefix (`\\?\` / `\\?\UNC\`).
    // Stored values and API payloads are untouched.
    formatWorkingDir(path) {
        if (path === undefined || path === null || path === '') return '';
        const s = String(path);
        if (/^\\\\\?\\UNC\\/.test(s)) return '\\\\' + s.slice(8);
        if (/^\\\\\?\\/.test(s)) return s.slice(4);
        return s;
    }

    openConfigModal() {
        this.openModal('config-modal');
        if (this.config) {
            const setVal = (name, val) => {
                const el = document.querySelector(`#config-form [name="${name}"]`);
                if (el) el.value = (val !== undefined && val !== null) ? val : '';
            };
            setVal('webui_host', this.config.webui_host);
            setVal('webui_port', this.config.webui_port);
            setVal('mcp_host', this.config.mcp_host);
            setVal('mcp_port', this.config.mcp_port);
            setVal('max_concurrency', this.config.max_concurrency);
            setVal('working_dir', this.formatWorkingDir(this.config.working_dir));
            setVal('log_level', this.config.log_level);
        }
        refreshNeonSelect(document.getElementById('cfg-log-level'));
    }

    async saveConfig() {
        const form = document.getElementById('config-form');
        if (!form) { this.closeModal('config-modal'); return; }

        const body = {};
        const fd = new FormData(form);
        // Note: system_prompt is intentionally not sent — the read API redacts it,
        // so echoing it back would wipe the server-side value.
        const nullableFields = ['working_dir'];
        for (const [key, val] of fd.entries()) {
            if (val !== '') {
                if (key === 'webui_port' || key === 'mcp_port' || key === 'max_concurrency') {
                    const n = parseInt(val, 10);
                    if (!isNaN(n)) body[key] = n;
                } else {
                    body[key] = val;
                }
            } else if (nullableFields.includes(key)) {
                body[key] = null;
            }
        }

        let restartRequired = false;
        let res = null;
        try {
            res = await this.apiFetch('/api/config', {
                method: 'PUT',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify(body)
            });
            if (!res.ok) {
                const msg = await this.parseErrorResponse(res);
                throw new Error(msg);
            }
            const data = await res.json();
            this.showSuccess(data.message || 'Config saved');
            restartRequired = data.restart_required === true;

            const configRes = await this.apiFetch('/api/config');
            if (configRes.ok) {
                this.config = await configRes.json();
                if (this.config.webui_token) {
                    this.webuiToken = this.config.webui_token;
                    localStorage.setItem('webui_token', this.config.webui_token);
                }
            }
        } catch (err) {
            const msg = this.resolveApiError(err, res, 'saveConfig');
            this.showError(msg);
        }
        this.closeModal('config-modal');

        if (restartRequired) {
            this.openRestartModal();
        }
    }

    openRestartModal() {
        document.getElementById('restart-modal-title').textContent = this.t('confirmRestart');
        document.getElementById('restart-message').textContent = this.t('restartConfirmText');
        this.openModal('restart-modal');
    }

    async openAboutModal() {
        // Update static i18n texts
        document.getElementById('about-modal-title').textContent = this.t('about');
        document.getElementById('about-desc').textContent = this.t('aboutDescription');
        document.getElementById('about-author-label').textContent = this.t('author');
        document.getElementById('about-license-label').textContent = this.t('license');
        document.getElementById('about-github').querySelector('span').textContent = this.t('github');

        // Try to fetch version from API
        try {
            const res = await this.apiFetch('/api/version');
            if (res.ok) {
                const data = await res.json();
                document.getElementById('about-version').textContent = data.version ? 'v' + data.version : 'unknown';
                if (data.authors) {
                    document.getElementById('about-author').textContent = data.authors;
                }
            } else {
                document.getElementById('about-version').textContent = 'unknown';
            }
        } catch (e) {
            document.getElementById('about-version').textContent = 'unknown';
        }

        this.openModal('about-modal');
    }

    // Fill the footer version from /api/version (unauthenticated); "unknown" on failure.
    async loadFooterVersion() {
        const el = document.getElementById('footer-version');
        if (!el) return;
        try {
            const res = await this.apiFetch('/api/version');
            if (res.ok) {
                const data = await res.json();
                el.textContent = data.version ? 'v' + data.version : 'unknown';
                return;
            }
        } catch (e) {
            // fall through to placeholder
        }
        el.textContent = 'unknown';
    }

    async doRestart() {
        this.closeModal('restart-modal');
        try {
            const res = await this.apiFetch('/api/mcp/restart', { method: 'POST' });
            if (res.ok) {
                this.showSuccess(this.t('restartSuccess'));
                setTimeout(() => location.reload(), 3000);
                return;
            }
            // Distinguish error types by status code
            let msg;
            if (res.status === 400) {
                // Try to extract backend error message first
                let backendMsg = null;
                try {
                    const data = await res.clone().json();
                    backendMsg = data.error || data.message || null;
                } catch (_) {
                    // ignore parse error
                }
                msg = backendMsg || this.t('restartInProcessError');
            } else if (res.status === 401) {
                msg = this.t('restartAuthError');
            } else if (res.status >= 500) {
                msg = this.t('restartServerError').replace('{status}', res.status);
            } else {
                msg = this.t('restartRequestFailed')
                    .replace('{status}', res.status)
                    .replace('{statusText}', res.statusText);
            }
            this.showError(msg);
        } catch (err) {
            // Network-level errors (fetch threw) — distinguish disconnect from generic failure
            if (!navigator.onLine) {
                this.showError(this.t('restartNetworkError'));
            } else if (err.name === 'TypeError' || err.message?.includes('fetch') || err.message?.includes('network')) {
                this.showError(this.t('restartServerUnreachable'));
            } else {
                this.showError(this.t('connectionError'));
            }
        }
    }

    setAlphabetFilter(letter) {
        this.currentAlphabet = letter;
        this.render();
    }

    // ============================================================
    // RENDER
    // ============================================================
    t(key) { return this.i18n[this.lang][key] || key; }

    // Convert snake_case to camelCase for i18n key lookup
    toCamelCase(s) { return s.replace(/_([a-z])/g, (_, ch) => ch.toUpperCase()); }

    // Translate a preset name (e.g. 'data_analysis' -> '数据分析')
    translatePresetName(name) {
        const key = 'presetName' + this.toCamelCase(name.charAt(0).toUpperCase() + name.slice(1));
        return this.i18n[this.lang][key] || name;
    }

    escapeHtml(str) {
        return String(str).replace(/[&<>"']/g, c => HTML_ESCAPE_MAP[c]);
    }

    // Search matcher (frozen spec): all tokens must match (AND); an empty token
    // list matches everything. R1/R2 target the tool name (substring / in-order
    // subsequence for tokens of 2+ chars); R3 targets the descriptions in tiers
    // (non-ASCII: substring; ASCII 1 char: never; ASCII 2-3: word-initial;
    // ASCII 4+: substring). The `usage` text is intentionally not searched.
    matchesQuery(tool, lang, query) {
        const tokens = String(query || '').toLowerCase().trim().slice(0, 128).split(/\s+/).filter(Boolean);
        if (tokens.length === 0) return true;
        const name = String(tool.name || '').toLowerCase();
        const i18nDesc = this.toolI18n[lang]?.[tool.name]?.desc || '';
        const description = `${i18nDesc} ${tool.description || ''}`.toLowerCase();
        return tokens.every(token => this._matchesToken(name, description, token));
    }

    _matchesToken(name, description, token) {
        if (name.includes(token)) return true;
        if (token.length >= 2) {
            let index = 0;
            for (const ch of name) {
                if (ch === token[index]) index += 1;
                if (index === token.length) return true;
            }
        }
        if (!/^[\x20-\x7e]+$/.test(token)) return description.includes(token);
        if (token.length === 1) return false;
        if (token.length <= 3) {
            const escaped = token.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
            return new RegExp(`(^|[^a-z0-9])${escaped}`, 'i').test(description);
        }
        return description.includes(token);
    }

    filterTools() {
        let filtered = [...this.tools];
        if (this.currentFilter !== 'all') {
            filtered = filtered.filter(t => t.is_dangerous === (this.currentFilter === 'dangerous'));
        }
        if (this.searchQuery) {
            filtered = filtered.filter(t => this.matchesQuery(t, this.lang, this.searchQuery));
        }
        if (this.currentAlphabet !== 'all') {
            filtered = filtered.filter(t => t.name.toLowerCase().startsWith(this.currentAlphabet.toLowerCase()));
        }
        return filtered;
    }

    sortTools(tools) {
        const sorted = [...tools];
        switch (this.currentSort) {
            case 'name':
                sorted.sort((a, b) => a.name.localeCompare(b.name));
                break;
            case 'calls':
                sorted.sort((a, b) => (b.call_count || 0) - (a.call_count || 0));
                break;

        }
        return sorted;
    }

    render() {
        this.renderAlphabetNav();
        this.renderTools();
        this.renderPresets();
        this.updateLangUI();
        this.updateCallsHud();
    }

    renderPresets() {
        const grid = document.getElementById('preset-grid');
        if (!grid) return;
        grid.innerHTML = this.presets.map(p => {
            const name = this.translatePresetName(p.name);
            const countText = this.t('presetToolsCount').replace('{count}', p.tool_count);
            return `
            <button class="preset-btn ${this.currentPreset === p.name ? 'active' : ''}" data-preset="${this.escapeHtml(p.name)}">
                <span class="preset-name">${name}</span>
                <span class="preset-count">${countText}</span>
            </button>
        `}).join('');
    }

    updateCallsHud() {
        const callsEl = document.querySelector('.hud-number[data-metric="calls"]');
        if (callsEl) {
            const total = this.tools.reduce((sum, t) => sum + (t.call_count || 0), 0);
            callsEl.textContent = total;
        }
        const concEl = document.querySelector('.hud-number[data-metric="concurrency"]');
        if (concEl && this.config) {
            concEl.textContent = `${this.currentConcurrency}/${this.config.max_concurrency}`;
        }
    }

    renderAlphabetNav() {
        const nav = document.getElementById('alphabet-nav');
        if (!nav) return;
        // Only render first letters that actually exist in the tool list
        const letters = new Set(this.tools.map(t => t.name.charAt(0).toUpperCase()));
        if (this.currentAlphabet !== 'all' && !letters.has(this.currentAlphabet.toUpperCase())) {
            this.currentAlphabet = 'all';
        }
        const entries = ['all', ...Array.from(letters).sort()];
        nav.innerHTML = entries.map(l =>
            `<button class="${this.currentAlphabet === l ? 'active' : ''}" data-letter="${l}">${l === 'all' ? this.t('filterAll') : l}</button>`
        ).join('');
    }

    renderTools() {
        const safeContainer = document.getElementById('safe-tools');
        const dangerContainer = document.getElementById('dangerous-tools');
        const safeSection = document.getElementById('safe-section');
        const dangerSection = document.getElementById('danger-section');
        if (!safeContainer || !dangerContainer) return;

        const filtered = this.sortTools(this.filterTools());
        const safeTools = filtered.filter(t => !t.is_dangerous);
        const dangerTools = filtered.filter(t => t.is_dangerous);
        // A non-empty search without matches keeps the safe section visible so the
        // "no tools" placeholder shows instead of hiding both sections.
        const noMatches = !!this.searchQuery && filtered.length === 0;

        safeSection.style.display = (safeTools.length || noMatches) ? '' : 'none';
        dangerSection.style.display = dangerTools.length ? '' : 'none';

        this._renderToolSection(safeContainer, safeTools);
        this._renderToolSection(dangerContainer, dangerTools);
    }

    _renderToolSection(container, tools) {
        if (tools.length === 0) {
            if (container.children.length !== 1 || !container.firstElementChild?.classList.contains('no-tools')) {
                container.innerHTML = `<div class="no-tools">${this.t('noTools')}</div>`;
            }
            return;
        }
        const existing = new Map();
        Array.from(container.children).forEach(child => {
            const name = child.dataset?.tool;
            if (name) existing.set(name, child);
        });

        const allCards = new Map();
        const fragment = document.createDocumentFragment();
        tools.forEach((tool, index) => {
            let card = existing.get(tool.name);
            if (card) {
                this.updateToolCard(card, tool);
                existing.delete(tool.name);
                if (card !== container.children[index]) {
                    container.insertBefore(card, container.children[index] || null);
                }
            } else {
                card = this.createToolCard(tool);
                fragment.appendChild(card);
            }
            allCards.set(tool.name, card);
        });

        if (fragment.childNodes.length > 0) {
            container.appendChild(fragment);
            tools.forEach((tool, index) => {
                const card = allCards.get(tool.name);
                if (card && card !== container.children[index]) {
                    container.insertBefore(card, container.children[index] || null);
                }
            });
        }

        existing.forEach(child => child.remove());
        const placeholder = container.querySelector('.no-tools');
        if (placeholder) placeholder.remove();
    }

    // The stats row only appears once a tool has been called (or for
    // ExecutePython, which always hosts the filesystem toggle).
    shouldShowToolStats(tool) {
        return (tool.call_count || 0) > 0 || tool.name === 'ExecutePython';
    }

    renderToolStatsInner(tool) {
        const fsToggle = tool.name === 'ExecutePython' ? `
            <div class="tool-fs-toggle">
                <label class="neon-switch small" title="${this.t('pyFsAccess')}">
                    <input type="checkbox" data-tool="ExecutePython" data-toggle="fs-access" ${this.pythonFsAccessEnabled ? 'checked' : ''}>
                    <span class="slider"></span>
                </label>
            </div>
        ` : '';
        return `
            <div class="tool-stats-summary">
                <div class="tool-stat">
                    <span class="tool-stat-label">${this.t('calls')}:</span>
                    <span class="tool-stat-value">${tool.call_count || 0}</span>
                </div>
                ${fsToggle}
            </div>
        `;
    }

    renderToolCardInner(tool) {
        const dotClass = tool.enabled ? (tool.is_calling ? 'calling' : '') : 'disabled';
        const description = this.getToolDescription(tool.name);

        return `
            <div class="tool-header">
                <div class="tool-name">
                    <span class="tool-status-dot ${dotClass}"></span>
                    ${this.escapeHtml(tool.name)}
                </div>
                <button class="tool-toggle-btn btn ${tool.enabled ? 'btn-warning' : 'btn-primary'}"
                        data-tool="${this.escapeHtml(tool.name)}" data-action="${tool.enabled ? 'disable' : 'enable'}">
                    ${tool.enabled ? this.t('disable') : this.t('enable')}
                </button>
            </div>
            <div class="tool-description">${this.escapeHtml(description)}</div>
            ${this.shouldShowToolStats(tool) ? this.renderToolStatsInner(tool) : ''}
        `;
    }

    createToolCard(tool) {
        const el = document.createElement('div');
        el.className = `tool-card ${tool.is_dangerous ? 'dangerous' : ''} ${!tool.enabled ? 'disabled' : ''}`;
        el.dataset.tool = tool.name;
        el.innerHTML = this.renderToolCardInner(tool);
        return el;
    }

    updateToolCard(el, tool) {
        el.className = `tool-card ${tool.is_dangerous ? 'dangerous' : ''} ${!tool.enabled ? 'disabled' : ''}`;
        const dot = el.querySelector('.tool-status-dot');
        if (dot) {
            const dotClass = tool.enabled ? (tool.is_calling ? 'calling' : '') : 'disabled';
            dot.className = `tool-status-dot ${dotClass}`;
        }
        const btn = el.querySelector('.tool-toggle-btn');
        if (btn) {
            btn.className = `tool-toggle-btn btn ${tool.enabled ? 'btn-warning' : 'btn-primary'}`;
            btn.dataset.action = tool.enabled ? 'disable' : 'enable';
            btn.textContent = tool.enabled ? this.t('disable') : this.t('enable');
        }
        const desc = el.querySelector('.tool-description');
        if (desc) desc.textContent = this.getToolDescription(tool.name);
        // Stats row: create it when it first becomes visible (0→1, or the
        // ExecutePython fs toggle), remove it when no longer needed.
        const statsRow = el.querySelector('.tool-stats-summary');
        if (this.shouldShowToolStats(tool)) {
            if (statsRow) {
                const callLabel = statsRow.querySelector('.tool-stat-label');
                if (callLabel) callLabel.textContent = `${this.t('calls')}:`;
                const callVal = statsRow.querySelector('.tool-stat-value');
                if (callVal) callVal.textContent = tool.call_count || 0;
            } else {
                const row = document.createElement('div');
                row.innerHTML = this.renderToolStatsInner(tool);
                el.appendChild(row.firstElementChild);
            }
        } else if (statsRow) {
            statsRow.remove();
        }
        if (tool.name === 'ExecutePython') {
            const fsInput = el.querySelector('input[data-toggle="fs-access"]');
            if (fsInput) {
                fsInput.checked = this.pythonFsAccessEnabled;
                const fsLabel = fsInput.closest('label');
                if (fsLabel) fsLabel.title = this.t('pyFsAccess');
            }
        }
    }

    updateLangUI() {
        const t = document.getElementById('brand-title');
        if (t) t.textContent = this.t('title');

        // HUD labels
        const hudCpu = document.getElementById('hud-label-cpu');
        if (hudCpu) hudCpu.textContent = this.t('cpu');
        const hudMem = document.getElementById('hud-label-mem');
        if (hudMem) hudMem.textContent = this.t('memory');
        const hudCalls = document.getElementById('hud-label-calls');
        if (hudCalls) hudCalls.textContent = this.t('calls');
        const hudConc = document.getElementById('hud-label-conc');
        if (hudConc) hudConc.textContent = this.t('concurrency');

        const safeHeader = document.getElementById('safe-header-text');
        const dangerHeader = document.getElementById('danger-header-text');
        if (safeHeader) safeHeader.textContent = this.t('safeTools');
        if (dangerHeader) dangerHeader.textContent = this.t('dangerousTools');

        const search = document.getElementById('search-input');
        if (search) search.placeholder = this.t('searchPlaceholder');

        const sort = document.getElementById('sort-select');
        if (sort) {
            sort.innerHTML = `
                <option value="name">${this.t('sortByName')}</option>
                <option value="calls">${this.t('sortByCalls')}</option>
            `;
            sort.value = this.currentSort;
        }
        refreshNeonSelect(sort);

        const mcpToggle = document.getElementById('mcp-toggle');
        const mcpToggleLabel = document.getElementById('mcp-toggle-label');
        if (mcpToggle && mcpToggleLabel) {
            mcpToggleLabel.title = mcpToggle.checked ? this.t('mcpRunning') : this.t('mcpStopped');
        }

        const terminalTitle = document.getElementById('terminal-title-text');
        if (terminalTitle) terminalTitle.textContent = this.t('terminalTitle');

        const sidebarTitle = document.getElementById('sidebar-title');
        if (sidebarTitle) sidebarTitle.textContent = this.t('config');

        const presetSectionTitle = document.getElementById('preset-section-title');
        if (presetSectionTitle) presetSectionTitle.textContent = this.t('presetSection');

        const batchSectionTitle = document.getElementById('batch-section-title');
        if (batchSectionTitle) batchSectionTitle.textContent = this.t('batchSection');

        const batchEnableAll = document.getElementById('batch-enable-all');
        if (batchEnableAll) batchEnableAll.textContent = this.t('batchEnableAll');

        const batchDisableAll = document.getElementById('batch-disable-all');
        if (batchDisableAll) batchDisableAll.textContent = this.t('batchDisableAll');

        const configTitle = document.getElementById('config-modal-title');
        if (configTitle) configTitle.textContent = this.t('configTitle');

        const toolInfoTitle = document.getElementById('tool-info-title');
        if (toolInfoTitle) toolInfoTitle.textContent = this.t('toolInfo');

        const recentCallsTitle = document.getElementById('recent-calls-title');
        if (recentCallsTitle) recentCallsTitle.textContent = this.t('recentCalls');

        const toolUsageTitle = document.getElementById('tool-usage-title');
        if (toolUsageTitle) toolUsageTitle.textContent = this.t('usage');

        const statCallCount = document.getElementById('stat-call-count-label');
        if (statCallCount) statCallCount.textContent = this.t('callCount');

        const statLastCall = document.getElementById('stat-last-call-label');
        if (statLastCall) statLastCall.textContent = this.t('lastCall');

        const statAvgDur = document.getElementById('stat-avg-duration-label');
        if (statAvgDur) statAvgDur.textContent = this.t('avgDuration');

        const statErrorRate = document.getElementById('stat-error-rate-label');
        if (statErrorRate) statErrorRate.textContent = this.t('errorRate');

        const chartTitle = document.getElementById('chart-title');
        if (chartTitle) chartTitle.textContent = this.t('callTrend');

        const btnEditConfig = document.getElementById('edit-config-btn');
        if (btnEditConfig) btnEditConfig.textContent = this.t('editConfig');

        const btnRestart = document.getElementById('restart-btn');
        if (btnRestart) btnRestart.textContent = this.t('restartServer');

        const btnSave = document.getElementById('save-config-btn');
        if (btnSave) btnSave.textContent = this.t('save');

        const btnCancel = document.getElementById('cancel-config-btn');
        if (btnCancel) btnCancel.textContent = this.t('cancel');

        const restartModalTitle = document.querySelector('#restart-modal .modal-header h3');
        if (restartModalTitle) restartModalTitle.textContent = this.t('confirmRestart');

        const btnConfirmRestart = document.getElementById('confirm-restart');
        if (btnConfirmRestart) btnConfirmRestart.textContent = this.t('confirmRestart');

        const btnCancelRestart = document.getElementById('cancel-restart');
        if (btnCancelRestart) btnCancelRestart.textContent = this.t('cancel');

        // Modal "Close" buttons
        const closeToolModalBtn = document.getElementById('close-tool-modal-btn');
        if (closeToolModalBtn) closeToolModalBtn.textContent = this.t('close');
        const closeAboutBtn = document.getElementById('close-about-btn');
        if (closeAboutBtn) closeAboutBtn.textContent = this.t('close');

        // Config form labels
        document.querySelectorAll('#config-form [data-i18n-key]').forEach(el => {
            const key = el.getAttribute('data-i18n-key');
            if (key) el.textContent = this.t(key);
        });

        // Filter buttons
        const filterAll = document.getElementById('filter-all');
        const filterSafe = document.getElementById('filter-safe');
        const filterDanger = document.getElementById('filter-danger');
        if (filterAll) filterAll.textContent = this.t('filterAll');
        if (filterSafe) filterSafe.textContent = this.t('filterSafe');
        if (filterDanger) filterDanger.textContent = this.t('filterDangerous');

        // Language toggle buttons
        const langText = this.lang === 'zh' ? 'EN' : '中文';
        const langBtn = document.getElementById('lang-toggle');
        if (langBtn) langBtn.textContent = langText;
        const sidebarLangBtn = document.getElementById('sidebar-lang-toggle');
        if (sidebarLangBtn) sidebarLangBtn.textContent = langText;
    }

    showError(msg) {
        const el = document.getElementById('error-message');
        if (el) {
            clearTimeout(this._errorTimeout);
            el.textContent = msg;
            el.style.display = 'block';
            this._errorTimeout = setTimeout(() => el.style.display = 'none', 5000);
        }
    }

    showSuccess(msg) {
        const el = document.getElementById('success-message');
        if (el) {
            clearTimeout(this._successTimeout);
            el.textContent = msg;
            el.style.display = 'block';
            this._successTimeout = setTimeout(() => el.style.display = 'none', 3000);
        }
    }

    showLoading(show) {
        const el = document.getElementById('loading-indicator');
        const text = document.getElementById('loading-text');
        if (el) el.style.display = show ? 'flex' : 'none';
        if (text) text.textContent = this.t('loading');
    }

    showRetry(show, msg) {
        const el = document.getElementById('retry-message');
        const text = document.getElementById('retry-text');
        const btn = document.getElementById('retry-btn');
        if (el) el.style.display = show ? 'flex' : 'none';
        if (text) text.textContent = msg || '';
        if (btn) btn.textContent = this.t('retry');
    }
}

// ============================================================
// BOOT
// ============================================================
document.addEventListener('DOMContentLoaded', () => {
    window.cc = new CommandCenter();
});
