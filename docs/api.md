# API Documentation

## Authentication

When the server is started with `--webui-token` (or `MCP_WEBUI_TOKEN`), **most** endpoints require an `Authorization` header. The Bearer prefix is case-insensitive:

```
Authorization: Bearer <token>
```

The following endpoints remain **open** without authentication:
- `GET /api/v1/tools`
- `GET /api/v1/status`
- `GET /api/v1/tool-presets`
- `GET /api/v1/python-fs-access`
- `GET /api/v1/events`

All other endpoints—including most `GET` endpoints and all mutating endpoints—require a valid token. If `--webui-token` is not configured, all endpoints are open.

## REST API Endpoints

Base URL: `http://127.0.0.1:2233`

> **Versioning**: The preferred API prefix is `/api/v1/`. The legacy `/api/` prefix is retained as a backward-compatibility layer and routes to the same handlers.

### Tool Management

#### GET /api/tools
Get all tools with their current status.

**Response:**
```json
{
  "tools": [
    {
      "name": "Read",
      "description": "Read a text file or image. Text mode: start_line is 1-based (default 1; negative reads from the end, e.g. -100, abs value cap 500), end_line is inclusive (default 500), line_numbers default true, offset_chars is an alternative to start_line; page through large files by adjusting start_line/end_line; output_format=\"json\" restores the legacy JSON structure. Media mode: base64 image for vision models (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance). Office documents (DOCX/PPTX/XLSX/PDF/IPYNB) are handled by the Office tool: call Office with operation=\"read\". Batch mode via 'paths'. Not restricted to working directory.",
      "enabled": true,
      "call_count": 42,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    },
    {
      "name": "Bash",
      "description": "Execute shell command with optional working_dir, stdin, max_output_chars, and async_mode. Use Monitor tool for async commands.",
      "enabled": false,
      "call_count": 5,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Archive",
      "description": "Create, extract, list, or append archives. Formats: zip (deflate/zstd/bzip2/none compression + AES-256 create/extract), 7z (LZMA2 create + AES-256; extract/list; no append), tar, tar.gz/tgz, tar.zst, tar.xz, tar.bz2, and single-file gz/xz/bz2/zst streams. Extract supports include filtering and overwrite=false; list supports list_limit; create supports exclude patterns and a size budget; operations time out after 600s (timeout_secs, 0 = no timeout). 7z header encryption is best-effort: small archives may keep a plaintext header (entry names/sizes readable without a password; contents stay AES-256 encrypted). Not supported: RAR, ISO, CAB, multi-volume archives, tar-family encryption. Restricted to working directory.",
      "enabled": false,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Office",
      "description": "Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). 22 operations. operation=read extracts text/images/a structure listing (read_mode: text|outline|images|with_images, sheet_name, image_dpi, image_format); operation=create builds a new document (DOCX: blocks or markdown; XLSX: sheets/csv; PPTX: slides with elements/notes; IPYNB: cells; PDF: markdown) - fails if the file exists; operation=create_from_template fills a template DOCX with blocks or markdown content; operation=insert/replace/replace_text/delete/format/insert_table/insert_image/set_cell edits DOCX/PPTX/XLSX with format_options/table_options/image_options and DOCX block replacement (location=block_below/block_between); operation=add_slide/move_slide/set_notes/delete_slide edits PPTX slide structure; operation=set_properties writes docx/pptx core properties; operation=merge_documents appends DOCX sources to a target; operation=pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge edits PDFs. All create/edit paths restricted to working directory; read paths unrestricted (same as Read). For cell-level ipynb editing use NotebookEdit.",
      "enabled": false,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Diff",
      "description": "Compare text, files, or directories. Output formats: unified (standard @@ hunks, default), inline_unified (compact inline), side_by_side, summary, inline. Supports git_diff_file, ignore_blank_lines, and configurable context_lines.",
      "enabled": true,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    },
    {
      "name": "NoteStorage",
      "description": "AI assistant's short-term memory scratchpad with CRUD, search, export/import JSON. Notes auto-expire after 30 minutes of inactivity.",
      "enabled": true,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    }
  ]
}
```

**Fields:**
- `name`: Tool identifier
- `description`: Human-readable description
- `enabled`: Whether the tool is currently enabled
- `call_count`: Total number of calls
- `is_calling`: Whether tool is currently being called
- `is_busy`: Whether concurrency limit is reached
- `is_dangerous`: Whether tool performs dangerous operations

#### GET /api/tool/{name}/stats
Get detailed statistics for a specific tool.

**Response:**
```json
{
  "name": "Read",
  "total_calls": 42,
  "recent_calls_15min": 5,
  "stats_history": [0, 1, 2, 3, 2, 1, 0, 0, 0, 0],
  "recent_call_times": ["2024-03-15 12:00:00", "2024-03-15 11:55:00"],
  "avg_duration_ms": 125.5,
  "error_rate": 0.0
}
```

**Fields:**
- `name`: Tool name
- `total_calls`: Total number of calls since startup
- `recent_calls_15min`: Calls in last 15 minutes
- `stats_history`: Array of call counts per 5-minute interval (last 2 hours)
- `recent_call_times`: Timestamps of recent calls

#### GET /api/tool/{name}/detail
Get detailed information about a tool.

**Response:**
```json
{
  "name": "Read",
  "description": "Read text file content with line range support",
  "usage": "Usage: Provide a 'path' parameter with optional 'start_line' and 'end_line'...",
  "enabled": true,
  "is_dangerous": false
}
```

#### POST /api/tool/{name}/enable
Enable or disable a tool.

**Request:**
```json
{
  "enabled": false
}
```

**Response:**
```json
{
  "success": true,
  "tool": "Read",
  "enabled": false
}
```

**Persistence:** The change is written to `config.json` immediately. If persistence fails, the endpoint returns `500 Internal Server Error`.

#### POST /api/tools/batch-enable
Enable or disable multiple tools at once.

**Request:**
```json
{
  "tools": ["Read", "Write", "Bash"],
  "enabled": true
}
```

**Response:**
```json
{
  "success": true,
  "enabled": true,
  "changed": ["Read", "Write", "Bash"],
  "failed": []
}
```

**Persistence:** After processing, `config.disable_tools` is updated and saved to `config.json`. If persistence fails, the endpoint returns `500 Internal Server Error`.

### Tool Presets

#### GET /api/tool-presets
Get all available tool presets.

**Response:**
```json
[
  {
    "name": "minimal",
    "description": "Minimal safe mode: read-only, computation, and sandboxed Python tools only",
    "tool_count": 8
  },
  {
    "name": "coding",
    "description": "Coding & development: full file operations, git, commands, Python with FS access, Archive, Office, NotebookEdit",
    "tool_count": 19
  },
  {
    "name": "data_analysis",
    "description": "Data analysis: Python with FS access, web tools, file reading/writing, Diff, Archive, Office, NotebookEdit",
    "tool_count": 15
  },
  {
    "name": "system_admin",
    "description": "System administration: system info, processes, commands, Python with FS access, file operations, Archive, Office, Monitor",
    "tool_count": 18
  },
  {
    "name": "research",
    "description": "Research & documentation: web search, content fetching, file reading, notes, task tracking, user elicitation, NotebookEdit",
    "tool_count": 10
  },
  {
    "name": "full_power",
    "description": "Full power: all 21 tools enabled",
    "tool_count": 21
  }
]
```

#### GET /api/tool-presets/current
Get the currently active preset name.

**Response:**
```json
{
  "success": true,
  "preset": "coding"
}
```

#### POST /api/tool-presets/apply/{name}
Apply a tool preset. This atomically enables/disables tools according to the preset configuration.

**Response:**
```json
{
  "success": true,
  "preset": "coding"
}
```

**Persistence:** The preset name and resulting `disable_tools` list are saved to `config.json`. If persistence fails, the endpoint returns `500 Internal Server Error`.

**Available presets:**
- `minimal`: Safe read-only tools + sandboxed Python (8 tools, `ExecutePython` fs=false)
- `coding`: Development-focused tools including file editing, task management, and command execution (19 tools, `ExecutePython` fs=true)
- `data_analysis`: Data analysis tools including Python, Diff, Archive, and web tools (15 tools, `ExecutePython` fs=true)
- `system_admin`: System administration tools including system info, processes, commands, and file operations (18 tools, `ExecutePython` fs=true)
- `research`: Research & documentation tools including web search, web fetch, and file reading (10 tools, `ExecutePython` fs=false)
- `full_power`: All 21 tools enabled (`ExecutePython` fs=true)

### Server Status

#### GET /api/v1/status
Alias for `/api/v1/tools`. Returns all tools with status.

> **Deprecated**: Use `GET /api/v1/tools` instead. This endpoint is kept for backward compatibility.

#### GET /api/server-status
Get server runtime status.

**Response:**
```json
{
  "current_calls": 2,
  "max_concurrency": 10,
  "mcp_running": true
}
```

**Fields:**
- `current_calls`: Number of currently executing tool calls
- `max_concurrency`: Maximum allowed concurrent calls
- `mcp_running`: Whether MCP service is running

### Configuration

#### GET /api/config
Get current server configuration.

**Response:**
```json
{
  "webui_host": "127.0.0.1",
  "webui_port": 2233,
  "mcp_host": "127.0.0.1",
  "mcp_port": 3344,
  "max_concurrency": 10,
  "working_dir": ".",
  "log_level": "info"
}
```

#### PUT /api/config
Update configuration (limited options).

**Request:**
```json
{
  "max_concurrency": 20
}
```

**Response:**
```json
{
  "success": true,
  "message": "Configuration updated.",
  "changes": ["max_concurrency: 20"],
  "restart_required": false
}
```

**Updatable fields:**
- `webui_host`
- `webui_port`
- `mcp_host`
- `mcp_port`
- `max_concurrency` (range: 1-1000)
- `working_dir`
- `log_level` (`"trace"`, `"debug"`, `"info"`, `"warn"`, `"error"`)
- `system_prompt`

**Note:** Changes to `mcp_host`, `mcp_port`, `webui_host`, `webui_port`, `log_level`, or `working_dir` require a server restart to take full effect. The response will include `restart_required: true` when this is the case.

**Persistence:** This endpoint updates `AppConfig` and writes the changes to `config.json` in the executable directory immediately. On the next startup, the server will load from this file if it exists.

### System Metrics

#### GET /api/system-metrics
Get real-time system resource usage.

**Response:**
```json
{
  "cpu_percent": 12.5,
  "memory_total": 17179869184,
  "memory_used": 8589934592,
  "memory_percent": 50.0,
  "cpu_cores": 8,
  "uptime_seconds": 3600,
  "load_average": [0.5, 0.3, 0.2],
  "process_count": 245
}
```

**Fields:**
- `cpu_percent`: Global CPU usage percentage (0-100)
- `memory_total`: Total physical memory in bytes
- `memory_used`: Used physical memory in bytes
- `memory_percent`: Memory usage percentage (0-100)
- `cpu_cores`: Number of logical CPU cores
- `uptime_seconds`: System uptime in seconds
- `load_average`: 1min, 5min, 15min average load (may be zero on Windows)
- `process_count`: Total number of running processes

### MCP Service Control

#### POST /api/mcp/start
Toggle the `mcp_running` state flag to `true`. This does not actually start a new MCP process; a full restart requires an external process manager.

**Response:**
```json
{
  "success": true,
  "message": "MCP service status set to running. Note: full restart requires process manager."
}
```

#### POST /api/mcp/stop
Toggle the `mcp_running` state flag to `false`. This does not actually stop the underlying MCP process; a full restart requires an external process manager.

**Response:**
```json
{
  "success": true,
  "message": "MCP service status set to stopped. Note: full shutdown requires process manager."
}
```

#### POST /api/mcp/restart
Returns an error because in-process MCP restart is not supported. Use an external process manager to restart the server.

**Response:**
```json
{
  "success": false,
  "error": "In-process MCP restart is not supported. Please restart the server process using your process manager."
}
```

### Python Filesystem Access Toggle

#### GET /api/python-fs-access
Get the current filesystem access status for the `ExecutePython` tool.

**Response:**
```json
{
  "success": true,
  "enabled": false
}
```

#### POST /api/python-fs-access
Enable or disable filesystem access for the `ExecutePython` tool.

**Request:**
```json
{
  "enabled": true
}
```

**Response:**
```json
{
  "success": true,
  "enabled": true
}
```

**Note:** When filesystem access is disabled (default), `ExecutePython` runs in sandbox mode where `builtins.open`, `_io.FileIO`, and `os`/`nt`/`posix` modules are blocked. When enabled, Python code can access files within the configured working directory.

### Search

#### GET /api/search?q={query}
Search tools by name or description.

**Response:**
```json
["Read","Grep","Glob"]
```

### Version Information

#### GET /api/version
Get server version and metadata.

**Response:**
```json
{
  "name": "rust-mcp-server",
  "version": "0.5.0",
  "description": "A high-performance MCP server with WebUI control panel"
}
```

### Real-time Updates (SSE)

#### GET /api/v1/events
Server-Sent Events endpoint for real-time updates.

**Event Types:**

##### ToolCallCount
Triggered when a tool's call count changes.

```json
{
  "type": "ToolCallCount",
  "tool": "Read",
  "count": 42,
  "isCalling": false,
  "isBusy": false
}
```

##### ToolEnabled
Triggered when a tool is enabled or disabled.

```json
{
  "type": "ToolEnabled",
  "tool": "Read",
  "enabled": true
}
```

##### McpServiceStatus
Triggered when MCP service status changes.

```json
{
  "type": "McpServiceStatus",
  "running": true
}
```

##### ConcurrentCalls
Triggered when concurrent call count changes.

```json
{
  "type": "ConcurrentCalls",
  "current": 2,
  "max": 10
}
```

##### Log
Triggered for every log record emitted by the `rust_mcp_server` crate at `INFO` level or above (feeds the WebUI terminal panel); records with a blank message are skipped.

```json
{
  "type": "Log",
  "level": "info",
  "message": "Tool 'Read' call started"
}
```

`level` is the record's severity (`info`, `warn`, or `error`); `message` is truncated to 512 characters.

## MCP Protocol

The MCP service uses JSON-RPC 2.0 over streamable HTTP (stateless + JSON responses, no `Mcp-Session-Id`). The server does not declare the `tools.listChanged` capability and does not push `notifications/tools/list_changed`; clients should re-list tools on demand.

Base URL: `http://127.0.0.1:3344/mcp`

### Initialize

Request:
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "initialize",
  "params": {
    "protocolVersion": "2024-11-05",
    "capabilities": {},
    "clientInfo": {
      "name": "example-client",
      "version": "1.0.0"
    }
  }
}
```

### List Tools

Request:
```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "method": "tools/list"
}
```

Response:
```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "result": {
    "tools": [
      {
        "name": "Read",
        "description": "Read a text file or image. Text mode: 1-based line numbers (negative reads from the end), offset_chars, max_chars, line_numbers, highlight_line; media mode returns base64 image content for vision models (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance; single images over 8 MB are rejected). Office documents are handled by the Office tool (operation=\"read\").",
        "inputSchema": {
          "type": "object",
          "properties": {
            "path": {"type": "string", "description": "File path (auto mode)"},
            "mode": {"type": "string", "enum": ["auto", "text", "media"], "description": "Reading mode (default: auto): auto detects text/image; text forces plain text; media returns an image block (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return guidance; single images over 8 MB rejected)"},
            "start_line": {"type": "integer", "description": "Starting line number, 1-based (1 = first line, default: 1); negative values read from the end of the file (abs capped at 500), cannot be combined with end_line/offset_chars; 0 is invalid"},
            "end_line": {"type": "integer", "description": "Ending line number, 1-based and INCLUSIVE (default: 500); must be >= start_line"},
            "offset_chars": {"type": "integer", "description": "Character offset to start reading (alternative to start_line)"},
            "max_chars": {"type": "integer", "description": "Maximum characters to return (default: 15000)"},
            "line_numbers": {"type": "boolean", "description": "Prefix each line with its 1-based line number (default: true)"},
            "highlight_line": {"type": "integer", "description": "Line number to highlight (1-based, equals the displayed line number)"},
            "output_format": {"type": "string", "description": "Output format: \"text\" (default, plain text with footer hints) or \"json\" (legacy JSON structure, compat fallback); not applicable to media mode"},
            "paths": {
              "type": "array",
              "items": {
                "type": "object",
                "properties": {
                  "path": {"type": "string"},
                  "mode": {"type": "string", "description": "Reading mode (same options as ReadParams.mode)"},
                  "start_line": {"type": "integer", "description": "Starting line number, 1-based (1 = first line, default: 1); negative values read from the end of the file (abs capped at 500), cannot be combined with end_line/offset_chars; 0 is invalid"},
                  "end_line": {"type": "integer", "description": "Ending line number, 1-based and INCLUSIVE (default: 500); must be >= start_line"},
                  "offset_chars": {"type": "integer"},
                  "max_chars": {"type": "integer"},
                  "line_numbers": {"type": "boolean", "description": "Prefix each line with its 1-based line number (default: true)"},
                  "highlight_line": {"type": "integer", "description": "Line number to highlight (1-based, equals the displayed line number)"},
                  "output_format": {"type": "string", "description": "Output format: \"text\" (default, plain text with footer hints) or \"json\" (legacy JSON structure, compat fallback); not applicable to media mode"}
                },
                "required": ["path"]
              }
            }
          }
        }
      },
      {
        "name": "Edit",
        "description": "Edit text files. Text modes: string_replace (default), line_replace, insert, delete, patch. In string_replace the old_string is taken verbatim from the Read output view (LF line endings); occurrence: 1=first (default), 2=second, 0=all. line_replace/insert/delete use 1-based line numbers. Office documents (DOCX/PPTX/XLSX/PDF) are handled by the Office tool: call Office with operation=\"insert\"/\"replace_text\"/\"set_cell\" or a pdf_* operation. Restricted to working directory; can create new files.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "operations": {
              "type": "array",
              "items": {
                "type": "object",
                "properties": {
                  "path": {"type": "string"},
                  "mode": {"type": "string", "enum": ["string_replace", "line_replace", "insert", "delete", "patch"]},
                  "old_string": {"type": "string"},
                  "new_string": {"type": "string"},
                  "occurrence": {"type": "integer"},
                  "start_line": {"type": "integer", "description": "Start line (1-based, inclusive)"},
                  "end_line": {"type": "integer", "description": "End line (1-based, inclusive)"},
                  "patch": {"type": "string"}
                },
                "required": ["path"]
              }
            }
          },
          "required": ["operations"]
        }
      },
      {
        "name": "Office",
        "description": "Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). 22 operations (17 original + add_slide, move_slide, set_notes, set_properties, merge_documents); create/edit paths are restricted to the working directory, read paths are not. Disabled by default.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "operation": {"type": "string", "enum": ["read", "create", "create_from_template", "replace_text", "insert", "replace", "delete", "format", "insert_table", "insert_image", "delete_slide", "set_cell", "pdf_delete_page", "pdf_insert_image", "pdf_insert_text", "pdf_replace_text", "pdf_merge", "merge_documents", "set_properties", "add_slide", "move_slide", "set_notes"]},
            "file_type": {"type": "string", "enum": ["docx", "pptx", "xlsx", "pdf", "ipynb"], "description": "File type; required for read and create/create_from_template (docx covers .doc, pptx covers .ppt, xlsx covers .xls)"},
            "path": {"type": "string", "description": "Target file path. read paths are not restricted to the working directory; create/edit paths are restricted."},
            "read_mode": {"type": "string", "enum": ["text", "outline", "images", "with_images"], "description": "read mode: text (default) | outline (docx/pptx only: structure listing with paragraph/table/shape indices, layout and notes) | images (docx/pptx/pdf) | with_images (docx only)"},
            "sheet_name": {"type": "string", "description": "XLS/XLSX: specific sheet name to read"},
            "image_dpi": {"type": "integer", "description": "DPI for PDF/PPTX page image rendering, default 150"},
            "image_format": {"type": "string", "enum": ["png", "jpg"], "description": "Image output format for PDF/PPTX rendering (default: png)"},
            "markdown": {"type": "string", "description": "Markdown content for creating DOCX/PDF (also the content source for insert/replace/insert_table); mutually exclusive with blocks"},
            "blocks": {"type": "array", "items": {"type": "object"}, "description": "DOCX structured content blocks (paragraph/heading/list/table/image/page_break/toc/hyperlink/quote/code) for create/insert/replace; mutually exclusive with markdown"},
            "paragraphs": {"type": "array", "items": {"type": "string"}, "description": "DOCX: array of paragraph texts"},
            "sheets": {"type": "array", "items": {"type": "object"}, "description": "XLSX: array of sheet data"},
            "csv": {"type": "string", "description": "XLSX: CSV content to build sheets"},
            "slides": {"type": "array", "items": {"type": "object"}, "description": "PPTX: array of slide data (per slide: title/content/layout/elements/notes)"},
            "cells": {"type": "array", "items": {"type": "object"}, "description": "IPYNB: array of cells"},
            "template_path": {"type": "string", "description": "Template DOCX path for create_from_template (restricted to working directory)"},
            "old_string": {"type": "string", "description": "replace_text: text to replace (document-level for docx/pptx, whole-sheet rebuild for xlsx)"},
            "new_string": {"type": "string", "description": "replace_text: replacement text"},
            "occurrence": {"type": "integer", "description": "replace_text: 1=first (default), 0=all occurrences"},
            "find_text": {"type": "string", "description": "Anchor text used to locate the insertion/replacement point"},
            "location": {"type": "string", "description": "Placement relative to find_text: before | after | replace | block_below | block_between (block_below/block_between are DOCX replace/delete block semantics; block_between also takes end_text)"},
            "element_type": {"type": "string", "description": "Element type for delete: paragraph | table | image | heading | any"},
            "format_type": {"type": "string", "description": "Format shortcut: bold | italic | heading1..6 | strikethrough (DOCX); bold | italic | underline | strikethrough | hyperlink (PPTX)"},
            "format_options": {"type": "object", "description": "Structured formatting for operation=format (DOCX targets auto/text/paragraph/table/document; PPTX targets text/paragraph/background; target_ref selects paragraph_index/table_index/char_range)"},
            "table_options": {"type": "object", "description": "Table presentation options for operation=insert_table (DOCX): style | header | header_fill | border | column_widths | align | cell_padding | merge | vertical_align"},
            "image_path": {"type": "string", "description": "Image file path for insert_image (restricted to working directory)"},
            "image_width": {"type": "number", "description": "Image width in inches for insert_image (DOCX only; ignored for PPTX)"},
            "slide_index": {"type": "integer", "description": "PPTX: slide index (0-based); add_slide: insert position (default append); move_slide: source slide; set_notes/delete_slide: target slide"},
            "shape_index": {"type": "integer", "description": "PPTX: address a shape by its index in p:spTree (the same order read_mode=outline reports) for format/delete/replace"},
            "page_index": {"type": "integer", "description": "PDF: page index (0-based)"},
            "table_index": {"type": "integer", "description": "Table index (0-based) for set_cell/delete"},
            "row_index": {"type": "integer", "description": "set_cell: row index (0-based)"},
            "col_index": {"type": "integer", "description": "set_cell: column index (0-based)"},
            "cell_text": {"type": "string", "description": "set_cell: new cell text"},
            "merge_paths": {"type": "array", "items": {"type": "string"}, "description": "Source file paths: PDF files for pdf_merge, DOCX files for merge_documents (each restricted to working directory)"},
            "page_breaks": {"type": "boolean", "description": "merge_documents: insert a page break before each appended source document (default: true)"},
            "end_text": {"type": "string", "description": "replace/delete with location=block_between: text of the terminating anchor"},
            "properties": {"type": "object", "description": "set_properties: document properties to write (docx/pptx): title/author/subject/keywords/comments (core.xml) and category (app.xml); create also reads properties.author for the creator"},
            "image_options": {"type": "object", "description": "insert_image (DOCX): image size/alignment override, e.g. {\"height\":2,\"align\":\"center\"}"},
            "elements": {"type": "array", "items": {"type": "object"}, "description": "add_slide (PPTX): slide elements (text_box/table/chart/image/shape/connector/background); images and charts carry their parts over"},
            "layout": {"type": "string", "description": "add_slide (PPTX): layout of the new slide (crate preset names or the deck's own layout names)"},
            "source_slide_index": {"type": "integer", "description": "add_slide (PPTX): copy this existing slide instead of building a new one; mutually exclusive with elements/layout"},
            "to_index": {"type": "integer", "description": "move_slide (PPTX): target position (0-based)"},
            "notes": {"type": "string", "description": "add_slide/set_notes (PPTX): speaker notes; an empty string clears them (set_notes)"}
          },
          "required": ["operation", "path"]
        }
      },
      {
        "name": "FileStat",
        "description": "Get metadata for one or more files or directories, or check path existence (mode: full/exist)",
        "inputSchema": {
          "type": "object",
          "properties": {
            "paths": {
              "type": "array",
              "items": {"type": "string"}
            },
            "mode": {
              "type": "string",
              "enum": ["full", "exist"]
            }
          },
          "required": ["paths"]
        }
      },
      {
        "name": "Git",
        "description": "Run git commands (status, diff, log, show, branch, tag, blame, init, add, commit, config, checkout, merge, reset, stash, remote, clone, fetch, pull, push) with or without a system git install: engine=auto (default) uses system git when available and falls back to the built-in libgit2 engine; engine=libgit2 or engine=system forces one engine. Read actions use rev/path filters, max_count, format/stat/cached and blame line ranges. Write and network actions are opt-in (git_allow_write / git_allow_network, both default false) and always run on the built-in engine. Network remotes are https or local paths (SSRF-checked; optional git_allowed_hosts allow-list); read paths are unrestricted, write paths must stay inside the working directory.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "action": {"type": "string", "description": "status, diff, log, show, branch, tag, blame (read) | init, add, commit, config, checkout, merge, reset, stash (write) | remote, clone, fetch, pull, push (network)"},
            "engine": {"type": "string", "description": "Engine for read actions: auto (default), libgit2, or system; writes and network actions always use the built-in libgit2 engine"},
            "repo_path": {"type": "string", "description": "Repository path (default: the working directory)"},
            "path": {"type": "string", "description": "Path filter (diff/log/show)"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "Extra git CLI arguments; requires engine=\"system\" (the built-in engine rejects it with migration guidance)"},
            "timeout_secs": {"type": "integer", "description": "Operation timeout in seconds (default: 30 read / 60 write / 300 network; max: 3600)"},
            "rev": {"type": "string", "description": "Revision for diff/log/show/blame (default: HEAD), the merge target, or the reset target"},
            "format": {"type": "string", "description": "status: default | porcelain; log: oneline | medium"},
            "stat": {"type": "boolean", "description": "Diffstat summary instead of the full patch (diff, show)"},
            "cached": {"type": "boolean", "description": "Diff the staged changes against HEAD (diff)"},
            "context_lines": {"type": "integer", "description": "Context lines for diff (default: 3, max: 20)"},
            "max_chars": {"type": "integer", "description": "Maximum characters returned by diff, show and log"},
            "max_count": {"type": "integer", "description": "Maximum number of commits for log (default: 50, max: 1000)"},
            "all": {"type": "boolean", "description": "branch list: include remote-tracking branches (default: true); add: stage all changes; commit: stage tracked changes first"},
            "file_path": {"type": "string", "description": "File path for blame (required)"},
            "start_line": {"type": "integer", "description": "First line for blame (1-based)"},
            "end_line": {"type": "integer", "description": "Last line for blame (1-based)"},
            "name": {"type": "string", "description": "Branch or tag name (branch/tag create·delete)"},
            "create": {"type": "boolean", "description": "Create the branch (branch; omit for the list)"},
            "delete": {"type": "boolean", "description": "Delete a branch or tag"},
            "force": {"type": "boolean", "description": "Force a branch move, tag replace, checkout, or push"},
            "start_point": {"type": "string", "description": "Start point revision for branch creation/checkout (default: HEAD)"},
            "initial_branch": {"type": "string", "description": "Initial branch name for init (default: the engine's default branch)"},
            "paths": {"type": "array", "items": {"type": "string"}, "description": "Paths to stage (add), repository-relative or absolute inside the repository"},
            "message": {"type": "string", "description": "Commit message, tag message (annotated tag), merge/stash message"},
            "author_name": {"type": "string", "description": "Author and committer name override (commit, annotated tag)"},
            "author_email": {"type": "string", "description": "Author and committer email override (commit, annotated tag)"},
            "sub_action": {"type": "string", "description": "merge: start | continue | abort; stash: list | push | pop | apply | show | drop; config: get | set; remote: list | add"},
            "key": {"type": "string", "description": "Config key (config; writable: user.name, user.email; readable: core.autocrlf)"},
            "value": {"type": "string", "description": "Config value (config set; control characters are rejected)"},
            "target": {"type": "string", "description": "Checkout target: branch name or revision"},
            "mode": {"type": "string", "description": "Reset mode: soft | mixed (default) | hard"},
            "index": {"type": "boolean", "description": "Reinstate the index for stash pop/apply (rejected for stash push)"},
            "no_ff": {"type": "boolean", "description": "Always create a merge commit even when a fast-forward is possible (merge)"},
            "abort": {"type": "boolean", "description": "Deprecated alias for merge sub_action=\"abort\""},
            "url": {"type": "string", "description": "Clone source (https:// or a local path; clone sources may be any local path)"},
            "dest": {"type": "string", "description": "Clone destination directory (must be inside the working directory)"},
            "remote": {"type": "string", "description": "Remote name (default: origin) or a remote URL/local path (fetch/pull/push; remote add uses url + name)"},
            "branch": {"type": "string", "description": "Branch name (clone --branch; pull remote branch)"},
            "refspecs": {"type": "array", "items": {"type": "string"}, "description": "Explicit push refspecs, e.g. [\"refs/heads/main:refs/heads/main\"]"},
            "ff_only": {"type": "boolean", "description": "Only allow fast-forward on pull"},
            "auth": {"type": "object", "description": "Credentials for https remotes {\"username\", \"password\"} (password = token/PAT; never echoed, never persisted)"}
          },
          "required": ["action"]
        }
      },
      {
      "name": "ExecutePython",
      "description": "Execute Python code for calculations, data processing, and logic evaluation. Set __result for return value. All Python standard library modules are available. Filesystem access is toggleable via WebUI.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "code": {"type": "string", "description": "Python code to execute"},
            "timeout_ms": {"type": "integer", "minimum": 1000, "maximum": 30000, "default": 5000}
          },
          "required": ["code"]
        }
      },
      {
        "name": "AskUser",
        "description": "Ask the user a question via MCP elicitation. Requires client elicitation support: clients that do not declare the elicitation.form capability fail immediately. Disabled by default (included in the default --disable-tools list).",
        "inputSchema": {
          "type": "object",
          "properties": {
            "question": {"type": "string", "description": "Question to ask the user (required, max 1000 chars)"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "Optional list of choices (max 10)"},
            "timeout_sec": {"type": "integer", "description": "Timeout in seconds (default: 120, max: 600); legacy alias timeout"},
            "default_value": {"type": "string", "description": "Default value returned when the user does not respond"}
          },
          "required": ["question"]
        }
      }
    ]
  }
}
```

### Call Tool

Request:
```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "method": "tools/call",
  "params": {
    "name": "Read",
    "arguments": {
      "paths": [
        {"path": "/path/to/file.txt", "start_line": 1, "end_line": 100}
      ]
    }
  }
}
```

Success Response (text tool):
```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "   1 | File content here...\n   2 | More content...\n\n[File info: total_lines=150, lines_displayed=2, hint: start_line=3 end_line=502]"
      }
    ]
  }
}
```

Error Response:
```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "error": {
    "code": -32602,
    "message": "Invalid params",
    "data": "Path is outside working directory (write operation)"
  }
}
```

> **Office tool error forms (intentional convention)**: user-actionable problems (invalid `operation`/parameters, unsupported combinations) are returned inside a normal `tools/call` result — a `success: false` JSON body with guidance, or plain guidance text; the read face returns path-resolution and I/O failures as protocol-level JSON-RPC errors, while the create/edit faces report all failures — including path checks and system errors — as `success: false` JSON results.

## Error Codes

### JSON-RPC Error Codes

| Code | Meaning | Description |
|------|---------|-------------|
| -32700 | Parse error | Invalid JSON |
| -32600 | Invalid Request | Invalid JSON-RPC request |
| -32601 | Method Not Found | Unknown method |
| -32602 | Invalid Params | Invalid method parameters |
| -32603 | Internal Error | Internal server error |
| -32000 | Server Error | Generic server error |
| -32001 | Tool Disabled | Tool is currently disabled |
| -32002 | Security Error | Security check failed |

### HTTP Status Codes

| Status | Endpoint | Meaning |
|--------|----------|---------|
| 200 | All | Success |
| 400 | `/api/config`, `/api/tool/{name}/enable` | Invalid parameters (e.g., out-of-range concurrency, invalid log_level) |
| 401 | Mutating endpoints (`POST`, `PUT`, `DELETE`) when `--webui-token` is set | Missing or invalid Bearer token |
| 404 | `/api/tool/{name}/*`, `/api/search`, unknown `/api/*` routes | Tool not found or endpoint does not exist |
| 500 | All | Internal server error |

**Error Response Body (REST API):**
```json
{
  "success": false,
  "error": "Tool 'unknown_tool' not found"
}
```

## Examples

### Enable a Tool

```bash
curl -X POST http://127.0.0.1:2233/api/v1/tool/Bash/enable \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer <token>" \
  -d '{"enabled": true}'
```

### Get Tool Statistics

```bash
curl http://127.0.0.1:2233/api/v1/tool/Read/stats \
  -H "Authorization: Bearer <token>"
```

### Call MCP Tool via HTTP

```bash
curl -X POST http://127.0.0.1:3344/mcp \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "tools/call",
    "params": {
      "name": "ExecutePython",
      "arguments": {
        "code": "import math\nprint(math.pi * 2)"
      }
    }
  }'
```

### Listen to SSE Events

```bash
curl http://127.0.0.1:2233/api/v1/events
```

---

中文版本请查看 [api-zh.md](api-zh.md)
