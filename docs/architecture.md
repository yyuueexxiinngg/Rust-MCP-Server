# Architecture Overview

## System Architecture

```
┌─────────────────────────────────────────────────────────────────────┐
│                        Rust MCP Server v0.6.0                       │
├─────────────────────────────────────────────────────────────────────┤
│  ┌─────────────────┐  ┌─────────────────┐  ┌─────────────────────┐  │
│  │   WebUI (Axum)  │  │  MCP Service    │  │   Tool Registry     │  │
│  │                 │  │   (rmcp)        │  │                     │  │
│  │  ┌───────────┐  │  │                 │  │  ┌───────────────┐  │  │
│  │  │ Static    │  │  │  ┌──────────┐   │  │  │ Glob         │  │  │
│  │  │ Files     │  │  │  │Streamable│   │  │  │ Read         │  │  │
│  │  └───────────┘  │  │  │   HTTP   │   │  │  │ Write        │  │  │
│  │  ┌───────────┐  │  │  └──────────┘   │  │  │ Bash         │  │  │
│  │  │ REST API  │  │  │                 │  │  │ ... (20 tools)│  │  │
│  │  │ /api/*    │  │  │                 │  │  └───────────────┘  │  │
│  │  └───────────┘  │  │                 │  │  └───────────────┘  │  │
│  │  ┌───────────┐  │  │                 │  │                     │  │
│  │  │ SSE       │  │  │                 │  │                     │  │
│  │  │ /events   │  │  │                 │  │                     │  │
│  │  └───────────┘  │  │                 │  │                     │  │
│  │  ┌───────────┐  │  │                 │  │                     │  │
│  │  │ System    │  │  │                 │  │                     │  │
│  │  │ Metrics   │  │  │                 │  │                     │  │
│  │  └───────────┘  │  │                 │  │                     │  │
│  └─────────────────┘  └─────────────────┘  └─────────────────────┘  │
├─────────────────────────────────────────────────────────────────────┤
│  ┌─────────────────┐  ┌─────────────────┐  ┌─────────────────────┐  │
│  │  ServerState    │  │  Configuration  │  │  Security Layer     │  │
│  │                 │  │                 │  │                     │  │
│  │  - Tool status  │  │  - CLI args     │  │  - Path validation  │  │
│  │  - Call stats   │  │  - Env vars     │  │  - Dangerous cmd    │  │
│  │  - Concurrent   │  │  - Defaults     │  │  - Script heuristic │  │
│  │  - Pending cmds │  │  - Working dir  │  │  - Audit log        │  │
│  │  - Tool presets │  │                 │  │                     │  │
│  │  - Notes (mem)  │  │                 │  │                     │  │
│  └─────────────────┘  └─────────────────┘  └─────────────────────┘  │
└─────────────────────────────────────────────────────────────────────┘
```

## Component Details

### WebUI (Axum Web Server)

The WebUI provides a modern control panel for managing the MCP server.

**Features:**
- **Static Files**: HTML, CSS, JS for the control panel (embedded at compile time)
- **REST API**: Endpoints for tool management and statistics
- **SSE Endpoint**: Real-time status updates (`/api/v1/events`)

**API Endpoints (versioned):**
All endpoints are available under `/api/v1/` (preferred). The legacy `/api/` prefix is retained as a backward-compatibility layer.

- `GET /api/v1/tools` - List all tools with status
- `GET /api/v1/tool/{name}/stats` - Get tool statistics
- `GET /api/v1/tool/{name}/detail` - Get tool details
- `POST /api/v1/tool/{name}/enable` - Enable/disable tool
- `POST /api/v1/tools/batch-enable` - Batch enable/disable tools
- `GET /api/v1/tool-presets` - List tool presets
- `GET /api/v1/tool-presets/current` - Get active preset
- `POST /api/v1/tool-presets/apply/{name}` - Apply a preset
- `GET /api/v1/server-status` - Server runtime status
- `GET /api/v1/system-metrics` - Get real-time CPU, memory, and load metrics
- `GET /api/v1/version` - Get server version information
- `GET /api/v1/config` - Get configuration
- `PUT /api/v1/config` - Update configuration
- `POST /api/v1/mcp/start` - Toggle `mcp_running` state flag to `true` (does not control actual process)
- `POST /api/v1/mcp/stop` - Toggle `mcp_running` state flag to `false` (does not control actual process)
- `POST /api/v1/mcp/restart` - Returns error; in-process restart is not supported (use external process manager)
- `GET /api/v1/python-fs-access` - Get `execute_python` filesystem access status
- `POST /api/v1/python-fs-access` - Toggle `execute_python` filesystem access
- `GET /api/v1/events` - SSE endpoint for real-time updates

**Authentication:**
When `--webui-token` is configured, **most** endpoints require `Authorization: Bearer <token>` (case-insensitive prefix). The following unauthenticated endpoints remain open:
`GET /api/v1/tools`, `GET /api/v1/status`, `GET /api/v1/tool-presets`, `GET /api/v1/python-fs-access`, `GET /api/v1/events`.
All other endpoints—including most `GET` endpoints and all mutating endpoints—require a valid token.

**Default Bind Address**: `127.0.0.1:2233`

### MCP Service (rmcp)

Implements the Model Context Protocol using the `rmcp` crate.

**Transport:**
- **streamable-http**: the only transport; stateless + JSON responses. The protocol's built-in SSE fallback is used only for early notifications; the legacy `sse` transport was removed in 0.5.0, and there is no transport-mode configuration.

**Default Bind Address**: `127.0.0.1:3344`

**Protocol Support:**
- JSON-RPC 2.0
- MCP protocol version negotiated with the client (supports up to 2026-07-28; known legacy versions are echoed back; unknown requests fall back to 2025-11-25)
- Tool discovery and invocation

**Capabilities:**
- `tools.listChanged` is not declared and `notifications/tools/list_changed` is not pushed (stateless transport); clients should re-list tools on demand.

### Tool Registry

20 built-in tools organized by category:

#### File Operations (6 tools)
| Tool | Description | Dangerous | Working Dir Restriction |
|------|-------------|-----------|------------------------|
| `Glob` | List directory contents with enhanced filtering (max depth 10). Multi-pattern glob/regex matching (OR logic), exclude patterns, file type/size/time filters, sort order control, and symlink following. `offset` (default 0) skips matched entries after sorting; combined with `max_entries` it pages through large listings and prints a `[Next page: offset=N]` footer (plus a drift hint when the listing changed). Text output renders a flat list (`flatten=true`) or a two-space indented tree, always ending with a `[Summary: N files, M dirs, truncated: bool]` footer; structured statistics are available via `output_format="json"`. Not restricted to working directory. | No | No |
| `Read` | Read a text file or image with format auto-detection (`mode`: auto/text/media). Text mode: `start_line` is 1-based (default 1; negative reads from the end, abs value capped at 500), `end_line` is inclusive (default 500), `line_numbers` default true, `highlight_line`, `offset_chars` (an alternative to `start_line`), and `column_offset` to continue a line the truncation footer reports as cut. `max_chars` defaults to 15000 and is capped at 500000; the status line is always printed and a single over-budget line points at its continuation column. Text files are decoded through a BOM/UTF-16 heuristic chain with an explicit encoding line and a lossy-transcode warning; non-UTF-8 input returns an iconv conversion hint. `output_format="json"` returns the legacy JSON structure. Media mode returns a base64 image for vision models with three gates: BMP/TIFF/ICO are auto-converted to PNG when decodable (SVG/AVIF/HEIC return conversion guidance instead of an image block), single images over 8 MB are rejected up front with guidance, and meta carries `delivered_format`/`converted_from`/`hint`. Batch mode via `paths`. Not restricted to working directory. | No | No |
| `Grep` | Search pattern in files with enhanced filtering (max depth 10). Supports regex, case-sensitive, whole-word, multiline modes. `max_results` plus `offset` page through large result sets (a pagination hint is appended in text form); `output_mode=count` reports per-file match counts (the `[Total: N matches in M files]` line covers the current page). File filtering via `glob` (deprecated alias `file_pattern`; giving both with different values is an error), include/exclude patterns and `max_file_size`. Searches office documents (DOCX/PPTX/XLSX/PDF/IPYNB) text content. Not restricted to working directory. | No | No |
| `Write` | Write text files in batch via `files` (each item: path, content, mode). mode=new (default) fails when the file already exists, overwrite replaces content, append adds to the end. Restricted to working directory. | Yes | Yes |
| `FileOps` | Copy, move, delete, or rename files and directories concurrently. Supports dry_run preview and conflict_resolution. | Yes | Yes |
| `Edit` | Edit one or more text files in a single batch. Text modes: string_replace (default), line_replace, insert, delete, patch (1-based line numbers); in string_replace the `old_string` is taken verbatim from the Read output view (LF line endings) and `occurrence` selects 1=first (default), 2=second or 0=all. Restricted to working directory; can create new files. | Yes | Yes |

#### Query & Data Tools (1 tool)
| Tool | Description | Dangerous | Working Dir Restriction |
|------|-------------|-----------|------------------------|
| `Git` | Run git commands (status, diff, log, show, branch, tag, blame, init, add, commit, config, checkout, merge, reset, stash, remote, clone, fetch, pull, push) with or without a system git install: `engine=auto` (default) uses system git when available and falls back to the built-in libgit2 engine; `engine=libgit2`/`engine=system` force one engine. Read actions support path/rev filters, max_count, format/stat/cached and blame line ranges; the write and network actions are opt-in (`git_allow_write`/`git_allow_network`, both default false) and always run on the built-in engine. Network remotes are https or local paths (SSRF-checked; optional `git_allowed_hosts` allow-list); read paths are unrestricted, write paths must stay inside the working directory. Both engines read the same config chain as the git CLI (system/global/repository gitconfig, including `core.autocrlf`). | Yes | No for read / Yes for write·network |

#### System Tools (3 tools)
| Tool | Description | Dangerous | Working Dir Restriction |
|------|-------------|-----------|------------------------|
| `SystemInfo` | Get system information including processes via sections parameter. Disk/network/temperature data omitted on legacy Windows. | No | No |
| `Bash` | Execute shell commands (cmd/powershell/pwsh on Windows; sh/bash/zsh on Unix) with optional working_dir, stdin, env, custom shell and `max_output_chars` (default 50,000 characters per stream; over the limit the full output is snapshotted to the system temp directory and the response carries a `[Full output saved]` block plus a delete-after-reading reminder). A synchronous command that hits its `timeout` (default 30s, max 300s) is **not killed**: it is converted into a background command tracked by Monitor. `async_mode=true` runs long commands in the background (`description` labels the task in Monitor responses; completion is never pushed automatically), and `disable_timeout=true` (async only) applies no process timeout while exempting the state from idle cleanup. | Yes | Yes |
| `ExecutePython` | Execute Python code or a .py script in an embedded RustPython interpreter (no CPython dependency): `code` (max 10000 chars) or `script_path` (max 1 MiB, run as `__main__`), plus `args`/`stdin`/`timeout` (seconds, default 30, clamp 1-300; `timeout_ms` is a deprecated alias)/`working_dir`/`env`/`max_output_chars`. Returns `mode`/`result`/`stdout`/`stderr`/`exit_code`; `sys.argv`, `sys.stdin`, `__name__ == "__main__"`, `sys.path[0]` and `SystemExit` exit codes behave like a real script. `os.environ` is a per-call overlay (never modifies the server process) and `os.chdir` is confined to the interpreter working directory (never touches the process cwd). All standard-library modules plus **48 frozen third-party pure-Python distribution packages** are available; in sandbox mode all of them work except anyio/aiofiles/loguru/dotenv, which need filesystem access. Filesystem access is toggleable via the WebUI/API. | No | Yes (when fs access enabled) |

#### Network Tools (1 tool)
| Tool | Description | Dangerous | Working Dir Restriction |
|------|-------------|-----------|------------------------|
| `WebFetch` | Fetch a public http/https URL with a browser User-Agent, using extract_mode: text (default; text/plain and text/markdown responses are returned verbatim, other HTML pages are reduced to their main article text with a whole-page plain-text fallback), html (raw), or markdown (converted). Only public addresses are accepted (SSRF protection + pinned resolution); redirects are followed manually, one hop at a time (301/302/303/307/308, up to 5 hops, each hop fully re-validated and re-pinned, 120-second budget for the chain); responses are capped at 50 MB, article extraction has an additional 8 MB input gate, and oversized pages are truncated by `max_chars`; `final_url` is reported when redirects lead to a different address. | No | No |

#### Utility Tools (3 tools)
| Tool | Description | Dangerous | Working Dir Restriction |
|------|-------------|-----------|------------------------|
| `Archive` | Create, extract, list, or append archives. Formats: zip (deflate/zstd/bzip2/none + AES-256), 7z (LZMA2 create + AES-256; extract/list; no append), tar, tar.gz/tgz, tar.zst, tar.xz, tar.bz2, and single-file gz/xz/bz2/zst streams. Extract supports include filtering and overwrite=false; list supports list_limit; create supports exclude patterns and a size budget; operations time out after 600s. 7z header encryption is best-effort (small archives may keep a plaintext header). Not supported: RAR, ISO, CAB, multi-volume archives, tar-family encryption. | Yes | Yes |
| `Diff` | Compare text, files, or directories. Output formats: `unified` (standard `@@` hunks, default), `inline_unified` (compact inline), `side_by_side`, `summary`, `inline`. Supports `git_diff_file`, `ignore_blank_lines`, and configurable `context_lines`. File/directory modes restricted to working directory. | No | Yes (file/dir modes) |
| `NoteStorage` | AI short-term memory scratchpad with export/import. Notes auto-expire after 30 minutes. | No | No |

#### Web & Interaction Tools (2 tools)
| Tool | Description | Dangerous | Working Dir Restriction |
|------|-------------|-----------|------------------------|
| `WebSearch` | Search the web (browser User-Agent) through a configurable backend — DuckDuckGo by default, or a Moonshot-compatible remote API (`POST {"text_query": …}` with Bearer auth; any failure falls back to DuckDuckGo, reported in the output `note`, and `provider` names the backend that actually served the results). The region/language filters apply to the DuckDuckGo backend only. Returns JSON results (title/URL/snippet, with optional date/site_name); snippets are short summaries, not full page content — use WebFetch on the few URLs you actually need. Errors are classified with four prefixes: `Search timed out:`, `Search failed (network):`, `Search failed (authentication):`, `Search failed:`. | No | No |
| `AskUser` | Prompt the user for input or confirmation with optional options/timeout_sec/default_value. Requires client MCP elicitation support: clients that do not declare the `elicitation.form` capability fail immediately. Disabled by default. | No | No |

#### Task Management (1 tool)
| Tool | Description | Dangerous | Working Dir Restriction |
|------|-------------|-----------|------------------------|
| `Task` | Unified task management with CRUD operations via operation parameter (create/list/get/update/delete) | No | No |

#### Office & Monitoring Tools (3 tools)
| Tool | Description | Dangerous | Working Dir Restriction |
|------|-------------|-----------|------------------------|
| `Office` | Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB) with **27 operations**: read, create, create_from_template, replace_text, insert, replace, delete, format, insert_table, insert_image, set_cell, add_slide, move_slide, set_notes, set_chart_data, delete_slide, set_properties, merge_documents, pdf_delete_page, pdf_insert_image, pdf_insert_text, pdf_replace_text, pdf_merge, pdf_rotate_page, pdf_insert_page, pdf_move_page, pdf_extract_pages. Read modes are family-scoped (`read_mode`): docx = text/with_images/images/outline/comments/info/paragraph/search; pptx = text/images/outline/info/layouts/search; xlsx/ipynb = text/info; pdf = text/images/info. DOCX supports structured content blocks, deep formatting (paragraph-index anchoring, table options, merged-cell grid addressing), comments reading and document-level merging; PPTX supports element-level slide creation, package-level slide editing (add/move/notes/delete), placeholder filling, insertion-time image transforms (rotation/crop/grayscale), chart data replacement (`set_chart_data`, same chart type and series/point counts required) and XML-level text replacement that preserves images/charts/notes; PDF supports encrypted input (`password`, five-state reporting, output is never encrypted), page operations (rotate/insert/move/delete/extract; move takes page_index or page_indices with to_index, merge keeps the pages of `path` and appends merge_paths after them, and deleting the last page is refused), Info metadata, text insertion with a CJK font subset, and markdown→PDF creation with a pdfrs-backed pure-Rust pipeline (no LibreOffice). Read paths are not restricted (same as Read); create/edit paths are restricted; creation refuses to overwrite an existing file; XLSX editing is rebuild-based (formulas and formatting are not preserved, and files with formulas are rejected) and is limited to read/create/set_cell/replace_text (insert/format/table/image operations are DOCX/PPTX only); parameters are scoped to their operation (passing one to an operation that does not consume it returns an explicit error). Disabled by default; enabled by the coding/data_analysis/system_admin/full_power presets. | Yes | No for read / Yes for create·edit |
| `NotebookEdit` | Read, write, and edit Jupyter .ipynb notebook files. Write operations sandboxed to working directory. | Yes | Yes |
| `Monitor` | Monitor long-running Bash commands started with async=true. Operations: stream, wait, signal. On Windows a signal (`terminate`, `kill`, or `interrupt`) force-terminates the process tree (`taskkill /T /F`); an unknown signal name or a missing process id returns an error. | No | No |

### Web Tool Internals (WebFetch / WebSearch)

Architectural notes for the two web tools (the same wording is used in the tool descriptions and the security guide):

- **Redirect loop and pure-function seam (WebFetch)**: reqwest's automatic redirect handling is disabled (`redirect::Policy::none()`); a manual per-hop loop runs instead — each iteration first fully validates that hop's target (`validate_url`: scheme allowlist + localhost/private-IP checks + full DNS resolution), then builds a fresh client that pins that hop's resolved addresses via `resolve()` before the request is sent. The hop budget is 5 and the whole chain has a 120-second limit. The follow/stop decision is a pure function `plan_hop` (`HopDecision`: Follow / TooMany / StopFinal / BadLocation), unit-testable offline across the full matrix; redirect response bodies are neither read nor buffered. The final response continues through the existing status → Content-Type → 50 MB double gate → encoding → extraction → `max_chars` pipeline, and `final_url` is reported when redirects land on a different address.
- **Article extraction pipeline (WebFetch, text mode)**: article extraction (the `dom_smoothie` Readability port) is attempted only for "text mode + not passthrough (not text/plain or text/markdown) + HTML content type + body ≤ 8 MB"; a successful extraction returns the article text, while any failure (empty page, JavaScript-only shell, parse error) falls back to the existing whole-page `strip_html_tags`; the "may require JavaScript" note appears only when extraction was attempted, failed, and the result is still empty. The `html` / `markdown` modes, passthrough bodies, and non-HTML types keep their previous paths.
- **Backend abstraction and fallback chain (WebSearch)**: `SearchProvider` (DuckDuckGo / Moonshot) plus the pure function `resolve_backend` resolve the configured backend; the Moonshot path sends `POST {"text_query": …}` with `Authorization: Bearer`, reads the response as a stream that is aborted past 1 MiB, and treats any non-200 status or malformed JSON as a failure; a failure logs one warn line (backend name + error category + HTTP status code only — no response body, headers, or key) and falls back to DuckDuckGo, with `provider` naming the backend that served the results and `note` disclosing the fallback; when both fail, the DuckDuckGo error classification is returned (the existing four-prefix contract is unchanged). The key is never persisted, never logged, and never echoed, and is configurable only via CLI / environment variables / `config.json`.

### Resources

The server exposes the working directory as an MCP resource (`file:///`). Clients can:
- **List resources**: Get the working directory entry with `uri`, `name`, and `description`
- **Read resources**: Fetch directory listings or file contents via `file:///{relative_path}`

Resource contents are returned as `TextResourceContents` with MIME type `text/plain`.

### Prompts

3 built-in prompts available for client use:

| Prompt | Description |
|--------|-------------|
| `system_diagnosis` | Guide for analyzing system information and identifying issues |
| `file_analysis` | Guide for analyzing code files and directory structures |
| `security_checklist` | Checklist to review before executing dangerous operations |

Prompts are retrieved via `prompts/get` and return a list of `PromptMessage` with `User` role.

### ServerState

Shared state across all components using `Arc` for thread-safe sharing. All fields are private or `pub(crate)`; access is restricted to encapsulated methods.

**Components:**
- **Tool Registry**: `DashMap<String, ToolStatus>` (concurrent HashMap) mapping tool names to metadata
- **Statistics**: Call counts, history, recent calls (protected by `tokio::sync::RwLock`)
- **Concurrency Control**: `tokio::sync::Semaphore` for limiting concurrent calls, plus atomic counters (`AtomicUsize`) for `current_calls` and `max_concurrency`
- **Pending Commands**: `DashMap<String, PendingCommand>` for storing commands awaiting confirmation
- **Notes & Tasks**: `DashMap` collections with timeout-based cleanup
- **Config**: `tokio::sync::RwLock<AppConfig>` with cached `webui_token` (`StdRwLock<Option<Arc<str>>>`) and `system_prompt` for fast synchronous reads
- **Allowed Hosts Cache**: `tokio::sync::RwLock<Option<Vec<String>>>` to avoid repeated network enumeration

### Security Layer

Multi-layer security system:

1. **Path Validation**: Canonicalization and working directory check
2. **Dangerous Command Detection**: 20 configurable dangerous command patterns
3. **Script Execution Heuristic Detection**: Heuristic detection of interpreter/script-file wrappers
4. **Two-Step Confirmation**: User confirmation for dangerous operations
5. **Audit Logging**: All command executions logged
6. **Bearer Token Auth**: Optional `Authorization: Bearer <token>` on mutating WebUI endpoints
7. **CORS Restriction**: Origins limited to `localhost`, `127.0.0.1`, and `::1`, plus the literal `null` origin of **opaque origins** (`file://` pages, sandboxed iframes, `data:` URLs) and further loopback origins opted in via `--allowed-origins` (never `*`)
8. **Python Sandbox**: Filesystem function interception with `os.path.realpath` prefix validation; metadata predicates follow the same boundary (sandbox mode: `os.path.*`/`pathlib` predicates return `False`; fs mode: relative paths resolve against the interpreter working directory and out-of-tree predicates return `False`)
9. **HTTP SSRF Protection**: Private IP blocking, DNS rebinding protection via pinned IPs, redirects followed per hop with full re-validation (≤5 hops)

## Data Flow

### Tool Execution Flow

```
1. Client sends tool call request (via MCP protocol)
2. MCP Handler receives and parses request
3. Check if tool is enabled in ServerState
4. Acquire concurrency permit from semaphore
5. Route to tool implementation
6. Execute security checks (path/command validation)
7. Execute tool logic with timeout protection
8. Record statistics and update state
9. Release concurrency permit
10. Return result to client
11. Trigger SSE update for WebUI
```

### WebUI Update Flow

```
1. Tool execution updates ServerState
2. State change triggers SSE broadcast
3. Connected WebUI clients receive update
4. UI components refresh automatically
```

### Command Execution Security Flow

```
Command Input
    ↓
Working Directory Validation
    ↓
Dangerous Command Check (Blacklist: 22 patterns)
    ↓
Script Execution Heuristic Detection (interpreter/script-file wrappers)
    ↓
Two-Step Confirmation (if needed)
    ↓
Execute with Audit Log + Timeout
    ↓
Output truncated per stream by max_output_chars (default 50,000 characters)
    ↓
Over-limit output snapshotted to the system temp directory (with a cleanup reminder)
```

## Configuration System

**Sources** (in order of precedence):
1. **CLI arguments** — explicitly provided flags always take precedence
2. **`config.json`** in the executable directory — loaded if present, but only fields explicitly present in the file override lower-priority sources
3. **Environment variables** — used when neither CLI nor config.json provides a value
4. **Default values** — lowest priority

**Persistence:**
The effective configuration is merged according to the priority above and written to `config.json`. Runtime changes made via the WebUI (tool enable/disable, preset application) are persisted immediately. The `webui_token`, `system_prompt`, and `moonshot_api_key` fields are never serialized to disk (marked with `#[serde(skip_serializing)]` and stripped before writing).

**Key Configuration Options:**

| Option | CLI Flag | Env Variable | Default |
|--------|----------|--------------|---------|
| WebUI Host | `--webui-host` | `MCP_WEBUI_HOST` | `127.0.0.1` |
| WebUI Port | `--webui-port` | `MCP_WEBUI_PORT` | `2233` |
| MCP Host | `--mcp-host` | `MCP_HOST` | `127.0.0.1` |
| MCP Port | `--mcp-port` | `MCP_PORT` | `3344` |
| Max Concurrency | `--max-concurrency` | `MCP_MAX_CONCURRENCY` | `10` |
| Working Directory | `--working-dir` | `MCP_WORKING_DIR` | `.` |
| Log Level | `--log-level` | `MCP_LOG_LEVEL` | `info` |
| Disabled Tools | `--disable-tools` | `MCP_DISABLE_TOOLS` | See below |
| Dangerous Commands | `--allow-dangerous-commands` | `MCP_ALLOW_DANGEROUS_COMMANDS` | (none) |
| System Prompt | `--system-prompt` | `MCP_SYSTEM_PROMPT` | (none) |
| WebUI Token | `--webui-token` | `MCP_WEBUI_TOKEN` | (none) |
| Custom Shell | `--custom-shell-enabled` | `MCP_CUSTOM_SHELL_ENABLED` | false |
| Web Search Backend | `--web-search-provider` | `MCP_WEB_SEARCH_PROVIDER` | `duckduckgo` |
| Moonshot Search URL | `--moonshot-search-url` | `MCP_MOONSHOT_SEARCH_URL` | (none) |
| Moonshot API Key | `--moonshot-api-key` | `MCP_MOONSHOT_API_KEY` | (none; never persisted) |
| PDF Render Engine | `--pdf-render-engine` | `MCP_PDF_RENDER_ENGINE` | `auto` (`auto`/`pdfium`/`legacy`; CLI/config.json/env only — no WebUI field) |

**Tool Presets:**
The server starts with the `minimal` preset by default (7 tools enabled, `execute_python` sandboxed). Available presets:
- `minimal`: 7 tools, `ExecutePython` fs=false
- `coding`: 18 tools, `ExecutePython` fs=true
- `data_analysis`: 14 tools, `ExecutePython` fs=true
- `system_admin`: 17 tools, `ExecutePython` fs=true
- `research`: 9 tools, `ExecutePython` fs=false
- `full_power`: 20 tools, `ExecutePython` fs=true

`Office` and `AskUser` are in the default `--disable-tools` list; `Office` is explicitly enabled only by coding/data_analysis/system_admin/full_power, and `AskUser` by coding/system_admin/research/full_power. Use `--preset <name>` to set the startup preset, or `--preset none` to skip auto-applying.

## Technology Stack

- **Runtime**: Tokio (async runtime)
- **Web Framework**: Axum
- **MCP Protocol**: rmcp crate
- **Serialization**: serde + serde_json
- **Logging**: tracing + tracing-subscriber
- **CLI Parsing**: clap
- **Concurrency**: tokio::sync (Semaphore, RwLock)
- **Collections**: dashmap (concurrent HashMap)
- **Office Documents**: docx-rs v0.4 (DOCX reading/writing), ppt-rs v0.2 (PPTX), lopdf v0.42 (PDF editing/text extraction), calamine v0.36 (XLS/XLSX reading), rust_xlsxwriter v0.94 (XLSX writing). The Office surface is consolidated under `office/{mod,read,create,edit,edit_docx,edit_pptx,edit_pdf,docx_content,pptx_content,pptx_package}.rs` (the former `read_office.rs` moved into `office/read.rs`, and `edit/{docx,pptx,pdf}.rs` moved out to `office/`; `edit/` now keeps only `{mod,text}.rs`; `docx_content.rs`/`pptx_content.rs` hold the structured content/element models, and `pptx_package.rs` the incremental PPTX package editor); `office_converter.rs`/`office_utils.rs` are compatibility re-exports whose implementations were split into `office_format.rs`, `office_extract.rs` (pure Rust), `office_render.rs` (external tools), and `office_stats.rs`. PDF page operations live in `office/pdf_pages.rs`; `utils/pdf_create.rs`, `utils/pdf_font.rs` and `utils/pdfium.rs` hold creation, font subsetting and the PDFium loader respectively.
- **PDF Rendering**: pdfium-render v0.9 (feature `pdfium_latest`, i.e. PDFium `chromium/7881`) with the payload embedded in the binary as `assets/pdfium/{x64,x86}/pdfium.dll.zst`; build.rs rewrites the PE subsystem version to 6.1 (Windows 7) and verifies a hard-coded post-rewrite SHA256 sentinel before embedding, and `utils/pdfium.rs` re-verifies the full path hash on every install. Rendering falls back pdfium → pdftoppm (Poppler) → embedded-image extraction, reporting `method`/`fallback_reasons`/`image_dpi` in the image meta; `--pdf-render-engine auto|pdfium|legacy` is the escape hatch. Missing assets fail the build (or warn under `RUST_MCP_PDFIUM_OPTIONAL=1`).
- **PDF Creation & Fonts**: `pdfrs` v0.1 (markdown→PDF, Medium compression, subset fonts), `subsetter` and `ttf-parser` drive the TrueType(glyf)/TTC subset embedding used by `pdf_insert_text`; CJK fonts are probed from the system (or given via `font_file` / the process-wide `PDFRS_UNICODE_FONT_PATH` set once at startup), and CFF/OpenType-outline fonts are rejected.
- **Document Conversion**: LibreOffice (detected on demand, used only for legacy `.doc`/`.ppt` conversion and for PPTX slide rendering when no pure-Rust path applies; PDF page rendering never depends on it — see the PDFium chain above — and PDF creation is pure Rust)
- **System Metrics**: sysinfo (CPU, memory, process monitoring)
- **Python Sandbox**: rustpython-vm 0.5 (interpreter; no CPython dependency) with `rustpython-stdlib`/`-pylib`, compile-time frozen third-party libraries under `python-libs/` (`python_libs.rs`) and the compatibility shim suite (`python_shim.rs`); non-`.py` data files are embedded through a generated index and materialized on demand
- **Git Engine**: git2 v0.21 (vendored libgit2 1.9.7; on Windows the `https` transport uses the system WinHTTP stack, so no OpenSSL is linked) — the built-in engine behind the `Git` tool, so no system git install is required; read actions can opt into the system git CLI (`engine=system`), while write and network actions always run on the built-in engine.
- **Third-Party Licenses**: see `THIRD_PARTY_NOTICES.md` at the repository root (full MIT license text and the Kimi Code 0.41.0 attribution)

---

中文版本请查看 [architecture-zh.md](architecture-zh.md)
