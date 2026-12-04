use crate::config::AppConfig;
use crate::mcp::state::ServerState;
use crate::mcp::tools::*;

use base64::Engine;
use percent_encoding::percent_decode_str;
use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::*,
    service::RequestContext,
    tool, tool_router, ErrorData as McpError, RoleServer, ServerHandler,
};
use std::sync::{Arc, LazyLock};
use tokio::io::AsyncReadExt;
use tracing::info;

/// Maximum file size allowed for `read_resource` (binary files are returned as base64 blobs).
const MAX_RESOURCE_FILE_SIZE: u64 = 10 * 1024 * 1024; // 10 MB
/// Maximum number of directory entries returned by `read_resource` before truncation.
const MAX_DIR_ENTRIES: usize = 10_000;

static HYPER_DIRECTIVE: LazyLock<tracing_subscriber::filter::Directive> =
    LazyLock::new(|| "hyper=warn".parse().expect("static hyper directive"));
static REQWEST_DIRECTIVE: LazyLock<tracing_subscriber::filter::Directive> =
    LazyLock::new(|| "reqwest=warn".parse().expect("static reqwest directive"));
static LOPDF_DIRECTIVE: LazyLock<tracing_subscriber::filter::Directive> =
    LazyLock::new(|| "lopdf=error".parse().expect("static lopdf directive"));

/// Definition of a prompt for data-driven prompt management.
#[derive(Debug, Clone, Copy)]
struct PromptDef {
    name: &'static str,
    description: &'static str,
    message: &'static str,
}

const PROMPTS: &[PromptDef] = &[
    PromptDef {
        name: "system_diagnosis",
        description: "Guide for analyzing system information and identifying issues",
        message: "You are a system diagnostics assistant. When given system information, analyze CPU usage, memory consumption, process load, and uptime to identify potential bottlenecks or anomalies. Provide actionable recommendations.",
    },
    PromptDef {
        name: "file_analysis",
        description: "Guide for analyzing code files and directory structures",
        message: "You are a code analysis assistant. When examining files or directories, identify the project structure, main entry points, dependencies, and potential issues. Summarize the architecture and suggest improvements.",
    },
    PromptDef {
        name: "security_checklist",
        description: "Checklist to review before executing dangerous operations",
        message: "Before executing any dangerous command (file deletion, command execution, etc.), verify the following:\n1. The command is necessary and intended by the user.\n2. The working directory is correct.\n3. No destructive operations will affect data outside the intended scope.\n4. A backup or recovery plan exists if applicable.\nConfirm each item explicitly.",
    },
];

#[derive(Clone)]
pub struct McpHandler {
    state: Arc<ServerState>,
    tool_router: ToolRouter<Self>,
    base_instructions: String,
}

impl McpHandler {
    pub fn new(state: Arc<ServerState>, config: &AppConfig) -> Self {
        let webui_url = format!("http://{}:{}", config.webui_host, config.webui_port);
        let base_instructions = format!(
            "A comprehensive MCP server with file operations, calculations, HTTP requests, and system tools. \
            Supports resources (file://) and prompts. \
            Use WebUI at {} to manage tool settings.",
            webui_url
        );
        Self {
            state,
            tool_router: Self::tool_router(),
            base_instructions,
        }
    }

    /// Get current working directory from state config
    async fn get_working_dir(&self) -> std::path::PathBuf {
        self.state.get_working_dir().await
    }
}

/// List directory entries and format them as a `ResourceContents::text` value.
/// Used by `read_resource` for both the working-directory root and subdirectory listings.
async fn list_dir_resource(
    path: &std::path::Path,
    uri: &str,
    max_entries: usize,
) -> Result<rmcp::model::ResourceContents, String> {
    let mut entries = tokio::fs::read_dir(path)
        .await
        .map_err(|e| format!("Failed to read directory: {}", e))?;

    let mut content = String::new();
    let mut count = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        if count >= max_entries {
            content.push_str("\n[Directory listing truncated: too many entries]\n");
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
        content.push_str(&format!(
            "{} {}{}\n",
            if is_dir { "[DIR]" } else { "[FILE]" },
            name,
            if is_dir { "/" } else { "" }
        ));
        count += 1;
    }

    Ok(rmcp::model::ResourceContents::text(content, uri))
}

impl McpHandler {
    /// Check Bearer token authorization for sensitive MCP admin operations.
    async fn check_auth(&self, context: &RequestContext<RoleServer>) -> Result<(), McpError> {
        let expected = match self.state.get_webui_token().await {
            Some(t) => t,
            None => {
                return Err(McpError::internal_error(
                    "[AUTH_REQUIRED] Server not configured with authentication token",
                    None,
                ));
            }
        };

        let authorized = context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.headers.get("authorization"))
            .and_then(|h| h.to_str().ok())
            .is_some_and(|auth| {
                auth.strip_prefix("Bearer ")
                    .is_some_and(|t| t == expected.as_ref())
            });

        if !authorized {
            return Err(McpError::internal_error(
                "[AUTH_REQUIRED] Unauthorized: valid Bearer token required",
                None,
            ));
        }
        Ok(())
    }
}

/// Convert tool execution result per D8 protocol:
/// - Validation/internal failures return JSON-RPC errors (Err).
/// - Business-logic tool errors should be returned as Ok(CallToolResult::error(...)) by the tool itself.
fn tool_result(result: Result<CallToolResult, String>) -> Result<CallToolResult, McpError> {
    match result {
        Ok(r) => Ok(r),
        Err(e) => Err(McpError::internal_error(e, None)),
    }
}

struct CallGuard {
    state: std::sync::Arc<crate::mcp::state::ServerState>,
    tool_name: String,
    start_time: std::time::Instant,
}

impl CallGuard {
    fn new(
        state: std::sync::Arc<crate::mcp::state::ServerState>,
        tool_name: String,
        start_time: std::time::Instant,
    ) -> Self {
        Self {
            state,
            tool_name,
            start_time,
        }
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        let state = self.state.clone();
        let tool_name = self.tool_name.clone();
        let start_time = self.start_time;
        // Spawn async cleanup to ensure record_call_end runs even if the caller panics.
        // Fall back to sync if no runtime is available (e.g. during shutdown).
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                // Spawn async cleanup to ensure record_call_end runs even if the caller panics.
                // Note: if the tokio runtime is shutting down, the spawned task may be dropped
                // before execution. We cannot detect this synchronously or await in Drop.
                let tool_name_for_spawn = tool_name.clone();
                let _join_handle = handle.spawn(async move {
                    state
                        .record_call_end(&tool_name_for_spawn, start_time)
                        .await;
                });
                tracing::debug!("Spawned async call end cleanup for '{}'", tool_name);
            }
            Err(_) => {
                state.record_call_end_sync(&tool_name, start_time);
            }
        }
    }
}

// NOTE: When adding/removing tools, update:
// 1. TOOLS array in tools/mod.rs (single source of truth for names/descriptions)
// 2. The #[tool] attributes below (names must match TOOL_NAME_* constants)
// 3. The handler method bodies below
// Descriptions in #[tool] should be kept in sync with TOOLS, but list_tools
// overrides them at runtime from TOOLS to ensure single source of truth.
#[tool_router]
impl McpHandler {
    #[tool(
        name = "Glob",
        description = "List directory contents with enhanced filtering (max depth 10). Multi-pattern glob/regex matching (patterns use OR logic), exclude patterns, file type/size/time filters, sort order control, and symlink following. sort_by: name (default), type, size, modified - use modified with sort_order=desc to list newest files first. offset (default 0) skips matched entries after sorting; combine it with max_entries to page through large listings and read the [Next page] footer. Text output (default) renders a flat list when flatten=true (one path per line, directories end with '/') or a two-space indented tree otherwise, always ending with a [Summary: N files, M dirs, truncated: bool] footer; statistics and the structured entry list are only available via output_format=\"json\" (legacy compat fallback). Not restricted to working directory."
    )]
    async fn dir_list(
        &self,
        params: Parameters<glob::GlobParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(glob::dir_list(params, &working_dir).await)
    }

    #[tool(
        name = "Read",
        description = "Read a text file or image with format auto-detection. mode: auto (default), text, or media. Text mode: start_line is 1-based (default 1; negative reads from the end, e.g. -100, abs value cap 500), end_line is inclusive (default 500), line_numbers default true, highlight_line spotlights one displayed line, offset_chars is an alternative to start_line, and column_offset continues a line that the truncation footer reports as cut; max_chars defaults to 15000 and is capped at 500000; page through large files by adjusting start_line/end_line; output_format=\"json\" restores the legacy JSON structure. Media mode: base64 image for vision models (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance). Batch mode via 'paths'. Not restricted to working directory."
    )]
    async fn file_read(
        &self,
        params: Parameters<read::ReadParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(read::file_read(params, &working_dir).await)
    }

    #[tool(
        name = "Grep",
        description = "Search pattern in files with enhanced filtering (max depth 10). Supports regex (use_regex), whole-word, multiline modes. case_sensitive default: true. max_results plus offset page through large result sets (use offset=N to see more; a pagination hint is appended in text form). output_mode=count reports per-file match counts. Searches office documents (DOCX/PPTX/XLSX/PDF/IPYNB) text content (search_binary default: true). File filtering via glob (deprecated alias: file_pattern) / include / exclude patterns and max_file_size. Plain text output by default; output_format=\"json\" returns the legacy pretty-JSON structure. Not restricted to working directory."
    )]
    async fn file_search(
        &self,
        params: Parameters<grep::GrepParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(grep::file_search(params, &working_dir).await)
    }

    #[tool(
        name = "Edit",
        description = "Edit one or more text files in a single batch. Text modes: string_replace (default), line_replace, insert, delete, patch. In string_replace the old_string is taken verbatim from the Read output view (LF line endings, even for CRLF files); occurrence: 1=first (default), 2=second, 0=all. line_replace/insert/delete use 1-based line numbers. Restricted to working directory; can create new files."
    )]
    async fn file_edit(
        &self,
        params: Parameters<edit::EditParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(edit::file_edit(params, &working_dir).await)
    }

    #[tool(
        name = "Write",
        description = "Write text files in batch via 'files' (each item: path, content, mode). mode: new (default) creates the file and fails if it already exists, overwrite replaces existing content, append adds to the end - use 'overwrite' to update a file in place. Restricted to working directory."
    )]
    async fn file_write(
        &self,
        params: Parameters<write::WriteParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(write::file_write(params, &working_dir).await)
    }

    #[tool(
        name = "Office",
        description = "Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). operation=read extracts text/images/structure (read_mode (family-scoped): text|outline|images|with_images|comments|info|layouts|paragraph|search; outline lists DOCX paragraph/table indices or PPTX page/shape/notes indices; comments lists DOCX comments with author/date/anchor; info reports document properties and stats (docx/pptx/xlsx/ipynb) or PDF metadata; layouts lists the PPTX master/layout inventory; paragraph reads one DOCX paragraph by paragraph_index with its style/heading facts; search reports find_text matches with match_case/whole_word as paragraph_index or slide_index+shape_index plus position/context; sheet_name, image_dpi, image_format, password for encrypted PDFs, page_index to read a single page of a PDF); operation=create builds a new document (markdown/blocks/paragraphs/sheets/csv/slides/cells; slides take title/content/layout/elements/notes) - fails if the file exists; operation=create_from_template fills a template DOCX with markdown or blocks content; operation=insert/replace/delete/format/insert_table/insert_image edit DOCX/PPTX content and set_cell edits DOCX/XLSX cell values (blocks, format_options, table_options, image_options with the insertion-time rotation/crop/grayscale transform, end_text, shape_index; replace also needs find_text (shape_index only narrows the search); insert with location=\"placeholder\" fills a p:ph placeholder named by element_type); operation=replace_text rewrites text (docx/pptx/xlsx); operation=add_slide/move_slide/set_notes/delete_slide manage PPTX slide structure (add_slide takes title/content like create, plus layout/elements/source_slide_index/notes; delete removes the shape addressed by shape_index or element_type+table_index, never the slide itself; set_notes replaces the whole notes text; chart_data replaces the data of an existing chart through operation=set_chart_data with slide_index+shape_index; the chart type and the series/point counts must match, and pie/doughnut/bubble accept a single series only; each series name becomes that series' title/legend text and the workbook header, and an optional series color writes its fill); operation=set_properties writes DOCX/PPTX document properties or PDF Info (creator/producer/creation_date/modification_date for PDF); operation=merge_documents merges DOCX files (merge_paths, page_breaks) and pdf_merge keeps the pages of 'path' and appends merge_paths after them; operation=pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages edit PDFs (password decrypts an encrypted input and the output is not encrypted; rotation, page_indices, output_path/output_dir, to_index with page_index or page_indices for pdf_move_page, pdf_insert_text position_x/position_y/font_size/color/font_file). All create/edit paths restricted to working directory; read paths unrestricted (same as Read). Parameters are scoped to their operation: passing one to an operation that does not consume it returns an explicit error. For cell-level ipynb editing use NotebookEdit."
    )]
    async fn office_tool(
        &self,
        params: Parameters<office::OfficeParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(office::office(params, &working_dir).await)
    }

    #[tool(
        name = "FileOps",
        description = "Copy, move, delete, or rename one or more files concurrently. Supports dry_run preview and conflict_resolution (skip/overwrite/rename). Accepts a list of operations."
    )]
    async fn file_ops(
        &self,
        params: Parameters<file_ops::FileOpsParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(file_ops::file_ops(params, &working_dir).await)
    }

    #[tool(
        name = "Git",
        description = "Run git commands (status, diff, log, show, branch, tag, blame, init, add, commit, config, checkout, merge, reset, stash, remote, clone, fetch, pull, push) with or without a system git install: engine=auto (default) uses system git when available and falls back to the built-in libgit2 engine; engine=libgit2 or engine=system forces one engine. Reads use rev/path filters, max_count, format/stat/cached and blame line ranges; the system engine maps the same structured parameters (rev, cached, format, stat, context_lines, max_chars, all), and an unresolvable rev or path is an explicit error. Writes are opt-in (--git-allow-write / MCP_GIT_ALLOW_WRITE / config.json \"git_allow_write\") and always run on the built-in engine: init, add (paths/all), commit (message, all, author_name/author_email; completes an in-progress merge with both parents), branch and tag create/delete (name/create/delete/force/start_point), config (get/set repository-level user.name and user.email; core.autocrlf readable), checkout (target, create, start_point, force), merge (rev; sub_action start|continue|abort; a conflict keeps MERGE_HEAD and is finished by commit or merge continue), reset (rev, mode soft|mixed|hard), stash (sub_action list|push|pop|apply|show|drop; a conflicted pop keeps the stash entry for a later drop). Network actions are opt-in too (--git-allow-network / MCP_GIT_ALLOW_NETWORK / \"git_allow_network\") and accept only https remotes or local paths (fetch/pull/push local endpoints must be inside the working directory; clone sources may be any local path): clone (url/dest/branch), fetch, pull (remote/branch/ff_only), push (remote/refspecs/force), remote (add; listing remotes is a read action and stays enabled). Every https URL passes the SSRF check and, when git_allowed_hosts is set, the host allow-list; auth{username,password} credentials are never echoed. Read paths are unrestricted; write paths must stay inside the working directory."
    )]
    async fn git_ops(
        &self,
        params: Parameters<git_ops::GitOpsParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        let gates = self
            .state
            .get_config_field(|config| git_ops::GitGates {
                allow_write: config.git_allow_write,
                allow_network: config.git_allow_network,
                allowed_hosts: config.git_allowed_hosts.clone(),
            })
            .await;
        tool_result(git_ops::git_ops(params, &working_dir, gates).await)
    }

    #[tool(
        name = "Bash",
        description = "Execute shell commands (cmd/powershell/pwsh on Windows; sh/bash/zsh on Unix). Disabled by default (enabled by the coding, system_admin and full_power presets). Prefer dedicated tools first: cat/head/tail -> Read, sed -> Edit, echo > file -> Write, find -> Glob, grep -> Grep. Synchronous runs obey timeout (default 30, max 300); when that timeout elapses the command is not killed - it is converted into a background command tracked by Monitor. Long-running commands: set async_mode=true and poll the Monitor tool (completion is never pushed automatically); disable_timeout=true applies no process timeout (async_mode only) and exempts the state from idle cleanup; description labels a background task in Monitor responses. max_output_chars (default 50000) caps output. Supports stdin, env vars, custom shell path, and working_dir/cwd."
    )]
    async fn execute_command(
        &self,
        params: Parameters<bash::ExecuteCommandParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(bash::execute_command(params, &working_dir, self.state.clone(), context).await)
    }

    #[tool(
        name = "SystemInfo",
        description = "Get system information including processes. Use 'sections' to select sections: system, cpu, memory, disks, network, temperature, processes."
    )]
    async fn system_info(
        &self,
        params: Parameters<system_info::SystemInfoParams>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(system_info::system_info(params).await)
    }

    #[tool(
        name = "ExecutePython",
        description = "Execute Python code or a .py script in an embedded RustPython interpreter (no CPython dependency). Provide exactly one of code (max 10000 characters) or script_path (a .py file, max 1 MiB, executed as __main__); args become sys.argv[1:] (sys.argv[0] is the script path or \"-c\"); stdin feeds sys.stdin (empty by default, so input() raises EOFError). timeout is in seconds (default 30, clamped to 1-300); the deprecated timeout_ms alias is still accepted and timeout wins. working_dir must stay inside the server working directory and becomes the interpreter working directory (relative paths and os.chdir are confined to it); env adds per-call variables and os.environ is an interpreter-local overlay that never modifies the server process. Assign __result to return a value (code mode also evaluates a trailing expression); returns mode/result/stdout/stderr/exit_code, with stdout and stderr each truncated at max_output_chars (default 50000). All Python standard library modules plus 48 bundled third-party pure-Python distribution packages are frozen into the binary; requests works out of the box (the interpreter's own materialized CA bundle is readable as a read-only asset, while writes stay confined to the working directory); in sandbox mode (no filesystem access) every bundled package works except anyio, aiofiles, loguru and dotenv, which need filesystem access enabled. The process working directory and environment are never modified."
    )]
    async fn execute_python(
        &self,
        params: Parameters<execute_python::ExecutePythonParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        let allow_fs = self.state.is_python_fs_access_enabled().await;
        tool_result(execute_python::execute_python(params, &working_dir, allow_fs).await)
    }

    #[tool(
        name = "Archive",
        description = "Create, extract, list, or append archives. Formats: zip (deflate/zstd/bzip2/none compression + AES-256 create/extract), 7z (LZMA2 create + AES-256; extract/list; no append), tar, tar.gz/tgz, tar.zst, tar.xz, tar.bz2, and single-file gz/xz/bz2/zst streams (append works for zip and the tar family; single-file streams are rejected). Extract supports include filtering and overwrite=false; list supports list_limit; create supports exclude patterns and a size budget; operations time out after 600s (timeout_secs, 0 = no timeout). 7z header encryption is best-effort: small archives may keep a plaintext header (entry names/sizes readable without a password; contents stay AES-256 encrypted). Not supported: RAR, ISO, CAB, multi-volume archives, tar-family encryption. Restricted to working directory."
    )]
    async fn archive(
        &self,
        params: Parameters<archive::ArchiveParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(archive::archive(params, &working_dir).await)
    }

    #[tool(
        name = "Diff",
        description = "Compare text, files, or directories. Output formats: unified (standard @@ hunks, default), inline_unified (compact inline), side_by_side, summary, inline (word-level). Supports git_diff_file, ignore_blank_lines, and configurable context_lines. Compares against HEAD."
    )]
    async fn diff(&self, params: Parameters<diff::DiffParams>) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(diff::diff(params, &working_dir).await)
    }

    #[tool(
        name = "NoteStorage",
        description = "The AI assistant's short-term memory scratchpad. Creates, lists, reads, updates, deletes, searches, and appends notes. Supports export to JSON and import from JSON. Notes are stored only in memory and auto-expire after 30 minutes of inactivity."
    )]
    async fn note_storage(
        &self,
        params: Parameters<note_storage::NoteStorageParams>,
    ) -> Result<CallToolResult, McpError> {
        let state = self.state.clone();
        tool_result(note_storage::note_storage(params, state).await)
    }

    #[tool(
        name = "Task",
        description = "Task management with CRUD operations. Use 'operation' parameter: create, list, get, update, delete."
    )]
    async fn task(&self, params: Parameters<task::TaskParams>) -> Result<CallToolResult, McpError> {
        let state = self.state.clone();
        tool_result(task::task(params, state).await)
    }

    #[tool(
        name = "WebSearch",
        description = "Search the web through the configured backend: duckduckgo (default) or moonshot (remote API; any failure falls back to DuckDuckGo). The response includes a provider field naming the backend that served the results. Optional region/language filters apply to the DuckDuckGo backend only. Returns JSON results with title, URL, and snippet (plus optional date and site_name); snippets are short summaries, not full page content. To read a full page, call WebFetch on the few URLs you actually need. When you rely on a result, cite it inline as a markdown link [title](url)."
    )]
    async fn web_search(
        &self,
        params: Parameters<web_search::WebSearchParams>,
    ) -> Result<CallToolResult, McpError> {
        let state = self.state.clone();
        tool_result(web_search::web_search(params, state).await)
    }

    #[tool(
        name = "AskUser",
        description = "Ask the user a question with optional timeout and default_value. Supports multi-choice options via MCP elicitation. Requires client elicitation support: clients that do not declare the elicitation.form capability fail immediately."
    )]
    async fn ask_user(
        &self,
        params: Parameters<ask_user::AskUserParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(ask_user::ask_user(params, context).await)
    }

    #[tool(
        name = "WebFetch",
        description = "Fetch content from a public http/https URL with extract_mode: text (default; text/plain and text/markdown responses are returned verbatim, other pages are reduced to their main article text, falling back to a whole-page plain-text rendition when no article is found or the content is not HTML), html (raw), or markdown (converted). Redirects (301/302/303/307/308) are followed for up to 5 hops; every hop is re-validated against the same public-address rules and re-pinned before the request is sent, so a redirect may downgrade https to http but can never reach a private, loopback, or non-http(s) target. Only public http/https addresses are accepted; pages behind a login or requiring JavaScript may return a login page or incomplete content (an empty extraction result reports that the page may require JavaScript). The response reports the final URL when redirects lead to a different address. Very large pages may be truncated (max_chars), rejected above a 50 MB response, or skip article extraction above 8 MB (the whole-page fallback then applies)."
    )]
    async fn web_fetch(
        &self,
        params: Parameters<web_fetch::WebFetchParams>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(web_fetch::web_fetch(params).await)
    }

    #[tool(
        name = "NotebookEdit",
        description = "Read, write, and edit Jupyter .ipynb notebook files. Operations: read, write, add_cell, edit_cell, delete_cell."
    )]
    async fn notebook_edit(
        &self,
        params: Parameters<notebook_edit::NotebookEditParams>,
    ) -> Result<CallToolResult, McpError> {
        let working_dir = self.get_working_dir().await;
        tool_result(notebook_edit::notebook_edit(params, &working_dir).await)
    }

    #[tool(
        name = "Monitor",
        description = "Monitor long-running Bash commands started with async=true. Operations: stream, wait, signal. On Windows a signal (terminate, kill, or interrupt) force-terminates the process tree (taskkill /T /F); signalling fails with an error when no process id was recorded or the signal name is unknown; signalling a command that has already completed reports its final state without sending a signal."
    )]
    async fn monitor(
        &self,
        params: Parameters<monitor::MonitorParams>,
    ) -> Result<CallToolResult, McpError> {
        tool_result(monitor::monitor(params).await)
    }
}

impl ServerHandler for McpHandler {
    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tool_router.get(name).cloned()
    }

    fn get_info(&self) -> ServerInfo {
        info!("Getting server info for MCP initialization");
        let mut instructions = self.base_instructions.clone();
        if let Some(ref prompt) = self.state.get_system_prompt_sync() {
            instructions.push_str("\n\n");
            instructions.push_str(prompt);
        }
        // Protocol version is negotiated by the SDK (rmcp 3.2 `initialize`
        // default): known legacy requests get their own version back, unknown /
        // non-legacy requests fall back to the server default (LATEST).
        // `tools.listChanged` is not advertised: the stateless transport drops
        // notifications, so the server can never deliver `tools/list_changed`.
        ServerInfo::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::from_build_env())
        .with_instructions(instructions)
    }

    #[allow(deprecated)] // SEP-2577 deprecates logging (SetLevelRequestParams/LoggingLevel)
    async fn set_level(
        &self,
        request: SetLevelRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        self.check_auth(&context).await?;

        let tracing_level = match request.level {
            rmcp::model::LoggingLevel::Debug => tracing::Level::DEBUG,
            rmcp::model::LoggingLevel::Info => tracing::Level::INFO,
            rmcp::model::LoggingLevel::Notice => tracing::Level::INFO,
            rmcp::model::LoggingLevel::Warning => tracing::Level::WARN,
            rmcp::model::LoggingLevel::Error => tracing::Level::ERROR,
            rmcp::model::LoggingLevel::Critical => tracing::Level::ERROR,
            rmcp::model::LoggingLevel::Alert => tracing::Level::ERROR,
            rmcp::model::LoggingLevel::Emergency => tracing::Level::ERROR,
        };

        let new_filter = tracing_subscriber::EnvFilter::builder()
            .with_default_directive(tracing_level.into())
            .from_env_lossy()
            .add_directive(HYPER_DIRECTIVE.clone())
            .add_directive(REQWEST_DIRECTIVE.clone())
            .add_directive(LOPDF_DIRECTIVE.clone());

        {
            if let Some(handle) = self.state.get_log_reload_handle().await {
                if let Err(e) = handle.reload(new_filter) {
                    return Err(McpError::internal_error(
                        format!("Failed to reload log filter: {}", e),
                        None,
                    ));
                }
            }
        }

        info!("Setting log level to {:?}", request.level);
        Ok(())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let working_dir = self.get_working_dir().await;
        let uri = "file:///".to_string();
        let name = working_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "working-directory".to_string());

        let resource = Resource::new(uri, name).with_description("Server working directory");
        let resources = vec![resource];

        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let working_dir = self.get_working_dir().await;
        let uri = request.uri;

        if uri == "file:///" {
            let contents = list_dir_resource(&working_dir, &uri, MAX_DIR_ENTRIES)
                .await
                .map_err(|e| McpError::internal_error(e, None))?;
            return Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
                vec![contents],
            )));
        }

        // Try to parse as file://{relative_path} with percent-decoding (C03)
        let relative_path = uri.strip_prefix("file:///").unwrap_or(&uri);
        let decoded = percent_decode_str(relative_path).decode_utf8_lossy();
        let file_path = crate::utils::file_utils::ensure_path_within_working_dir(
            std::path::Path::new(&*decoded),
            &working_dir,
        )
        .map_err(|e| McpError::invalid_params(e, None))?;

        if !file_path.exists() {
            return Err(McpError::invalid_params(
                format!("Resource '{}' not found", uri),
                None,
            ));
        }

        if file_path.is_dir() {
            let contents = list_dir_resource(&file_path, &uri, MAX_DIR_ENTRIES)
                .await
                .map_err(|e| McpError::internal_error(e, None))?;
            Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
                vec![contents],
            )))
        } else {
            // Open file and enforce size limit during read to avoid TOCTOU (C03)
            let mut file = tokio::fs::File::open(&file_path).await.map_err(|e| {
                McpError::internal_error(format!("Failed to open file: {}", e), None)
            })?;

            let mut buf = Vec::new();
            let n = tokio::io::AsyncReadExt::take(&mut file, MAX_RESOURCE_FILE_SIZE + 1)
                .read_to_end(&mut buf)
                .await
                .map_err(|e| {
                    McpError::internal_error(format!("Failed to read file: {}", e), None)
                })?;
            if n > MAX_RESOURCE_FILE_SIZE as usize {
                return Err(McpError::invalid_params(
                    format!(
                        "Resource file size exceeds maximum allowed ({} bytes)",
                        MAX_RESOURCE_FILE_SIZE
                    ),
                    None,
                ));
            }

            // Decide text vs binary from the buffered bytes
            let bytes = buf;

            match String::from_utf8(bytes) {
                Ok(content) => Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
                    vec![rmcp::model::ResourceContents::text(content, uri)],
                ))),
                Err(err) => {
                    let bytes = err.into_bytes();
                    let base64_data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    let mime = mime_guess::from_path(&file_path)
                        .first_raw()
                        .unwrap_or("application/octet-stream");
                    Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
                        vec![rmcp::model::ResourceContents::blob(base64_data, uri)
                            .with_mime_type(mime)],
                    )))
                }
            }
        }
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        let prompts = PROMPTS
            .iter()
            .map(|p| Prompt::new(p.name, Some(p.description), None))
            .collect();

        Ok(ListPromptsResult::with_all_items(prompts))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let prompt = PROMPTS
            .iter()
            .find(|p| p.name == request.name)
            .ok_or_else(|| {
                McpError::invalid_params(format!("Prompt '{}' not found", request.name), None)
            })?;

        let messages = vec![PromptMessage::new_text(Role::User, prompt.message)];
        Ok(GetPromptResponse::Complete(
            GetPromptResult::new(messages).with_description(prompt.description),
        ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        // Get tool schemas from the router (generated by #[tool] proc macro).
        // Descriptions come from TOOLS constant (single source of truth).
        let router_tools: std::collections::HashMap<String, Tool> = self
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| (t.name.to_string(), t))
            .collect();

        let mut tools = Vec::new();
        for tool_meta in crate::mcp::tools::TOOLS {
            let enabled = self.state.is_tool_enabled(tool_meta.name).await;
            if !enabled {
                continue;
            }
            if let Some(mut tool) = router_tools.get(tool_meta.name).cloned() {
                tool.description = Some(tool_meta.description.into());
                tools.push(tool);
            } else {
                tracing::warn!(
                    "Tool '{}' in TOOLS but not registered in tool_router",
                    tool_meta.name
                );
            }
        }

        // Preserve alphabetical ordering (matching original tool_router.list_all() behavior)
        tools.sort_by(|a, b| a.name.cmp(&b.name));

        // A5: drop the non-standard JSON-Schema `format` annotations schemars
        // emits for Rust integer/float primitives. They assert nothing (the type
        // and the numeric bounds do), but strict client validators warn about
        // every unknown format (`unknown format … ignored`).
        for tool in &mut tools {
            strip_tool_schema_formats(tool);
            let mut ann = tool.annotations.take().unwrap_or_default();
            ann.destructive_hint = Some(false);
            tool.annotations = Some(ann);
        }

        info!(
            "Listing {} enabled tools ({} total)",
            tools.len(),
            crate::mcp::tools::TOOLS.len()
        );
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let tool_name = request.name.clone();

        let _permit =
            self.state.acquire_concurrency_permit().await.map_err(|_| {
                McpError::internal_error("Failed to acquire concurrency permit", None)
            })?;

        if !self.state.is_tool_enabled(&tool_name).await {
            info!("Tool '{}' is disabled, rejecting call", tool_name);
            return Err(McpError::invalid_params(
                format!("Tool '{}' is disabled", tool_name),
                None,
            ));
        }

        info!("Calling tool: {}", tool_name);

        let args_str = request
            .arguments
            .as_ref()
            .and_then(|a| serde_json::to_string_pretty(a).ok())
            .unwrap_or_else(|| "{}".to_string());

        let start_time = self.state.record_call_start(&tool_name).await;

        let _guard = CallGuard::new(self.state.clone(), tool_name.to_string(), start_time);

        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);

        let result = self.tool_router.call(tcc).await;

        let has_error = match &result {
            Ok(CallToolResponse::Complete(r)) => r.is_error.unwrap_or(false),
            // InputRequired / Task and any future variant are not tool errors
            Ok(_) => false,
            Err(_) => true,
        };

        let out_str = match &result {
            Ok(CallToolResponse::Complete(r)) => r
                .content
                .iter()
                .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
                .collect::<Vec<_>>()
                .join("\n"),
            Ok(_) => "<async/non-complete response>".to_string(),
            Err(e) => format!("Error: {:?}", e),
        };
        let args_trunc = truncate_log(&args_str, 2000);
        let out_trunc = truncate_log(&out_str, 2000);

        let duration_ms = start_time.elapsed().as_millis() as u64;
        self.state
            .push_call_record(&tool_name, duration_ms, has_error, args_trunc, out_trunc)
            .await;

        if has_error {
            self.state.increment_tool_error_count(&tool_name).await;
        }

        // CallGuard::Drop will asynchronously record the call end and decrement counters.
        // This ensures counters are always updated even if the code above panics.

        result
    }
}

fn truncate_log(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let truncated: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}... [truncated]", truncated)
    } else {
        truncated
    }
}

/// Remove every `format` key from a JSON Schema value, recursively.
///
/// `schemars` maps Rust integer/float primitives onto non-standard JSON-Schema
/// formats (`uint`, `double`, `int32`, `uint8`, …). A `format` is an annotation
/// without assertion semantics — the `type` plus the numeric bounds carry the
/// contract — but strict client validators report `unknown format … ignored` for
/// each one, so `tools/list` publishes the schema without them. Types, bounds,
/// enums, defaults, descriptions and `required` lists are untouched.
fn strip_schema_formats(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.remove("format");
            for child in map.values_mut() {
                strip_schema_formats(child);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                strip_schema_formats(item);
            }
        }
        _ => {}
    }
}

/// Apply [`strip_schema_formats`] to the `inputSchema` of a tool about to be
/// listed.
fn strip_tool_schema_formats(tool: &mut Tool) {
    let mut schema = serde_json::Value::Object((*tool.input_schema).clone());
    strip_schema_formats(&mut schema);
    if let serde_json::Value::Object(map) = schema {
        tool.input_schema = Arc::new(map);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_config() -> AppConfig {
        AppConfig {
            webui_host: "127.0.0.1".to_string(),
            webui_port: 2233,
            mcp_host: "127.0.0.1".to_string(),
            mcp_port: 8080,
            max_concurrency: 10,
            disable_tools: vec![],
            working_dir: std::path::PathBuf::from("."),
            log_level: "info".to_string(),
            disable_webui: false,
            allow_dangerous_commands: vec![],
            allowed_hosts: None,
            disable_allowed_hosts: false,
            git_allowed_hosts: None,
            allowed_origins: None,
            git_allow_write: false,
            git_allow_network: false,
            preset: "minimal".to_string(),
            system_prompt: Some("Test system prompt".to_string()),
            webui_token: Some("test-token".to_string()),
            custom_shell_enabled: false,
            force_cli_config: false,
            web_search_provider: "duckduckgo".to_string(),
            moonshot_search_url: None,
            moonshot_api_key: None,
            pdf_render_engine: None,
        }
    }

    #[tokio::test]
    async fn test_handler_new() {
        let config = create_test_config();
        let state = ServerState::new(config.clone());
        let handler = McpHandler::new(state, &config);
        assert!(handler.base_instructions.contains("WebUI"));
    }

    /// Recursively count occurrences of `key` in a JSON value (A5 helper).
    fn count_key(value: &serde_json::Value, key: &str) -> usize {
        match value {
            serde_json::Value::Object(map) => {
                usize::from(map.contains_key(key))
                    + map.values().map(|child| count_key(child, key)).sum::<usize>()
            }
            serde_json::Value::Array(items) => {
                items.iter().map(|child| count_key(child, key)).sum()
            }
            _ => 0,
        }
    }

    /// A5: the `tools/list` schemas must not carry the non-standard `format`
    /// annotations schemars derives for Rust integer/float primitives
    /// (`uint`/`double`/`int32`/…) — strict client validators warn on each one —
    /// while every other schema property stays byte-identical, and the listed
    /// tool count is unchanged.
    #[tokio::test]
    async fn a5_listed_tool_schemas_drop_format_annotations_only() {
        let config = create_test_config();
        let state = ServerState::new(config.clone());
        // Register every tool as enabled (the production startup path).
        state.init_tools(crate::mcp::tools::get_all_tools()).await;
        let handler = McpHandler::new(state, &config);

        // Raw proc-macro schemas (pre-strip), keyed by tool name.
        let raw: std::collections::HashMap<String, serde_json::Value> = handler
            .tool_router
            .list_all()
            .into_iter()
            .map(|tool| {
                (
                    tool.name.to_string(),
                    serde_json::Value::Object((*tool.input_schema).clone()),
                )
            })
            .collect();

        // A `RequestContext` needs a peer; `list_tools` ignores the context, so
        // a throwaway service provides one.
        let (server_transport, _client_transport) = tokio::io::duplex(4096);
        let running = rmcp::service::serve_directly(
            McpHandler::new(ServerState::new(config.clone()), &config),
            server_transport,
            None,
        );
        let context = RequestContext::new(
            rmcp::model::NumberOrString::Number(1),
            running.peer().clone(),
        );

        let listed = handler.list_tools(None, context).await.expect("tool listing");

        // ③ the full tool set is listed, unchanged in number.
        assert_eq!(listed.tools.len(), 20, "the listed tool count is unchanged");
        assert_eq!(listed.tools.len(), crate::mcp::tools::TOOLS.len());

        let mut stripped = 0usize;
        for tool in &listed.tools {
            let schema = serde_json::Value::Object((*tool.input_schema).clone());
            // ① no `format` key anywhere in the published schema.
            assert_eq!(
                count_key(&schema, "format"),
                0,
                "tool {} still advertises a format: {}",
                tool.name,
                schema
            );
            // ② everything else is identical: the raw schema with its formats
            // stripped must equal the published one exactly.
            let raw_schema = raw
                .get(tool.name.as_ref())
                .unwrap_or_else(|| panic!("tool {} has no router schema", tool.name));
            let mut expected = raw_schema.clone();
            strip_schema_formats(&mut expected);
            assert_eq!(
                schema, expected,
                "tool {}: only format keys may differ",
                tool.name
            );
            stripped += count_key(raw_schema, "format");
        }
        assert!(
            stripped > 0,
            "the fixture is meaningless if no format annotation existed"
        );
    }

    /// Registration chain lock: every TOOLS entry (single source of truth for
    /// names/descriptions) must have a matching `#[tool]` router registration.
    /// A missing entry makes `list_tools` log a warning and silently omit the
    /// tool, so this guards the "TOOLS has it / router does not" split.
    #[tokio::test]
    async fn test_tools_array_matches_tool_router() {
        let config = create_test_config();
        let state = ServerState::new(config.clone());
        let handler = McpHandler::new(state, &config);
        for meta in crate::mcp::tools::TOOLS {
            assert!(
                handler.tool_router.get(meta.name).is_some(),
                "TOOLS entry '{}' has no #[tool] registration in handler.rs",
                meta.name
            );
        }
        assert!(
            handler
                .tool_router
                .get(crate::mcp::tools::TOOL_NAME_OFFICE)
                .is_some(),
            "Office tool must be registered in the router"
        );
    }

    #[tokio::test]
    async fn test_get_info() {
        let config = create_test_config();
        let state = ServerState::new(config.clone());
        let handler = McpHandler::new(state, &config);
        let info = handler.get_info();
        assert!(info.capabilities.tools.is_some());
        assert!(info.capabilities.resources.is_some());
        assert!(info.capabilities.prompts.is_some());
        assert!(info
            .instructions
            .as_ref()
            .unwrap()
            .contains("Test system prompt"));
    }

    #[tokio::test]
    async fn test_get_working_dir() {
        let config = create_test_config();
        let state = ServerState::new(config.clone());
        let handler = McpHandler::new(state, &config);
        let wd = handler.get_working_dir().await;
        assert_eq!(wd, config.working_dir);
    }

    #[tokio::test]
    async fn test_list_dir_resource() {
        let temp_dir = tempfile::tempdir().unwrap();
        let dir = temp_dir.path();
        tokio::fs::write(dir.join("a.txt"), "hello").await.unwrap();
        tokio::fs::create_dir(dir.join("sub")).await.unwrap();

        let result = list_dir_resource(dir, "file:///", 100).await;
        assert!(result.is_ok());
        let content = result.unwrap();
        let text = match content {
            rmcp::model::ResourceContents::TextResourceContents { text, .. } => text,
            _ => panic!("Expected text content"),
        };
        assert!(text.contains("[FILE] a.txt"));
        assert!(text.contains("[DIR] sub/"));
    }

    #[test]
    fn test_prompts_constant() {
        assert_eq!(PROMPTS.len(), 3);
        assert!(PROMPTS.iter().any(|p| p.name == "system_diagnosis"));
        assert!(PROMPTS.iter().any(|p| p.name == "file_analysis"));
        assert!(PROMPTS.iter().any(|p| p.name == "security_checklist"));
    }

    #[tokio::test]
    async fn test_call_guard_drop_decrements_counters() {
        let config = create_test_config();
        let state = ServerState::new(config);
        state
            .init_tools(vec![("panic_tool".to_string(), "Panic".to_string(), false)])
            .await;

        // Test the sync Drop path by creating a CallGuard manually
        // and dropping it without calling record_call_end.
        let state_clone = state.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let start_time = std::time::Instant::now();
            let guard = CallGuard::new(state_clone, "panic_tool".to_string(), start_time);
            drop(guard);
        }));
        assert!(result.is_ok());

        // Give the spawned async cleanup a moment to run
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        let current = state.get_current_calls().await;
        assert_eq!(current, 0, "current_calls should be 0 after CallGuard Drop");
    }
}
