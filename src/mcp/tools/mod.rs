pub mod archive;
pub mod ask_user;
pub mod bash;
pub mod diff;
pub mod edit;
pub mod execute_python;
pub mod file_ops;
pub mod git_libgit2;
pub mod git_ops;
pub mod glob;
pub mod grep;
pub mod monitor;
pub mod note_storage;
pub mod notebook_edit;
pub mod office;
pub mod python_libs;
pub mod python_shim;
pub mod read;
pub mod system_info;
pub mod task;
pub mod web_fetch;
pub mod web_search;
pub mod write;

/// Macro for constructing consistent tool error messages.
///
/// Usage: `tool_err!("read file", e)` expands to `format!("Failed to read file: {}", e)`.
#[macro_export]
macro_rules! tool_err {
    ($action:expr, $err:expr) => {
        format!("Failed to {}: {}", $action, $err)
    };
}

#[derive(Debug, Clone, Copy)]
pub struct ToolMeta {
    pub name: &'static str,
    pub description: &'static str,
    pub is_dangerous: bool,
}

pub const TOOL_NAME_GLOB: &str = "Glob";
pub const TOOL_NAME_READ: &str = "Read";
pub const TOOL_NAME_GREP: &str = "Grep";
pub const TOOL_NAME_EDIT: &str = "Edit";
pub const TOOL_NAME_WRITE: &str = "Write";
pub const TOOL_NAME_OFFICE: &str = "Office";
pub const TOOL_NAME_FILE_OPS: &str = "FileOps";
pub const TOOL_NAME_GIT: &str = "Git";
pub const TOOL_NAME_BASH: &str = "Bash";
pub const TOOL_NAME_SYSTEM_INFO: &str = "SystemInfo";
pub const TOOL_NAME_EXECUTE_PYTHON: &str = "ExecutePython";
pub const TOOL_NAME_ARCHIVE: &str = "Archive";
pub const TOOL_NAME_DIFF: &str = "Diff";
pub const TOOL_NAME_NOTE_STORAGE: &str = "NoteStorage";
pub const TOOL_NAME_TASK: &str = "Task";
pub const TOOL_NAME_WEB_SEARCH: &str = "WebSearch";
pub const TOOL_NAME_ASK_USER: &str = "AskUser";
pub const TOOL_NAME_WEB_FETCH: &str = "WebFetch";
pub const TOOL_NAME_NOTEBOOK_EDIT: &str = "NotebookEdit";
pub const TOOL_NAME_MONITOR: &str = "Monitor";

// NOTE: When adding/removing tools, update:
// 1. TOOLS array below (single source of truth for names/descriptions)
// 2. handler.rs #[tool] attributes (names must match TOOL_NAME_* constants)
// 3. handler.rs tool handler methods
pub const TOOLS: &[ToolMeta] = &[
    ToolMeta {
        name: TOOL_NAME_GLOB,
        description: "List directory contents with enhanced filtering (max depth 10). Multi-pattern glob/regex matching (patterns use OR logic), exclude patterns, file type/size/time filters, sort order control, and symlink following. sort_by: name (default), type, size, modified - use modified with sort_order=desc to list newest files first. offset (default 0) skips matched entries after sorting; combine it with max_entries to page through large listings and read the [Next page] footer. Text output (default) renders a flat list when flatten=true (one path per line, directories end with '/') or a two-space indented tree otherwise, always ending with a [Summary: N files, M dirs, truncated: bool] footer; statistics and the structured entry list are only available via output_format=\"json\" (legacy compat fallback). Not restricted to working directory.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_READ,
        description: "Read a text file or image with format auto-detection. mode: auto (default), text, or media. Text mode: start_line is 1-based (default 1; negative reads from the end, e.g. -100, abs value cap 500), end_line is inclusive (default 500), line_numbers default true, highlight_line spotlights one displayed line, offset_chars is an alternative to start_line, and column_offset continues a line that the truncation footer reports as cut; max_chars defaults to 15000 and is capped at 500000; page through large files by adjusting start_line/end_line; output_format=\"json\" restores the legacy JSON structure. Media mode: base64 image for vision models (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance). Batch mode via 'paths'. Not restricted to working directory.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_GREP,
        description: "Search pattern in files with enhanced filtering (max depth 10). Supports regex (use_regex), whole-word, multiline modes. case_sensitive default: true. max_results plus offset page through large result sets (use offset=N to see more; a pagination hint is appended in text form). output_mode=count reports per-file match counts. Searches office documents (DOCX/PPTX/XLSX/PDF/IPYNB) text content (search_binary default: true). File filtering via glob (deprecated alias: file_pattern) / include / exclude patterns and max_file_size. Plain text output by default; output_format=\"json\" returns the legacy pretty-JSON structure. Not restricted to working directory.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_EDIT,
        description: "Edit one or more text files in a single batch. Text modes: string_replace (default), line_replace, insert, delete, patch. In string_replace the old_string is taken verbatim from the Read output view (LF line endings, even for CRLF files); occurrence: 1=first (default), 2=second, 0=all. line_replace/insert/delete use 1-based line numbers. Restricted to working directory; can create new files.",
        is_dangerous: true,
    },
    ToolMeta {
        name: TOOL_NAME_WRITE,
        description: "Write text files in batch via 'files' (each item: path, content, mode). mode: new (default) creates the file and fails if it already exists, overwrite replaces existing content, append adds to the end - use 'overwrite' to update a file in place. Restricted to working directory.",
        is_dangerous: true,
    },
    ToolMeta {
        name: TOOL_NAME_OFFICE,
        description: "Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). operation=read extracts text/images/structure (read_mode (family-scoped): text|outline|images|with_images|comments|info|layouts|paragraph|search; outline lists DOCX paragraph/table indices or PPTX page/shape/notes indices; comments lists DOCX comments with author/date/anchor; info reports document properties and stats (docx/pptx/xlsx/ipynb) or PDF metadata; layouts lists the PPTX master/layout inventory; paragraph reads one DOCX paragraph by paragraph_index with its style/heading facts; search reports find_text matches with match_case/whole_word as paragraph_index or slide_index+shape_index plus position/context; sheet_name, image_dpi, image_format, password for encrypted PDFs, page_index to read a single page of a PDF); operation=create builds a new document (markdown/blocks/paragraphs/sheets/csv/slides/cells; slides take title/content/layout/elements/notes) - fails if the file exists; operation=create_from_template fills a template DOCX with markdown or blocks content; operation=insert/replace/delete/format/insert_table/insert_image edit DOCX/PPTX content and set_cell edits DOCX/XLSX cell values (blocks, format_options, table_options, image_options with the insertion-time rotation/crop/grayscale transform, end_text, shape_index; replace also needs find_text (shape_index only narrows the search); insert with location=\"placeholder\" fills a p:ph placeholder named by element_type); operation=replace_text rewrites text (docx/pptx/xlsx); operation=add_slide/move_slide/set_notes/delete_slide manage PPTX slide structure (add_slide takes title/content like create, plus layout/elements/source_slide_index/notes; delete removes the shape addressed by shape_index or element_type+table_index, never the slide itself; set_notes replaces the whole notes text; chart_data replaces the data of an existing chart through operation=set_chart_data with slide_index+shape_index; the chart type and the series/point counts must match, and pie/doughnut/bubble accept a single series only; each series name becomes that series' title/legend text and the workbook header, and an optional series color writes its fill); operation=set_properties writes DOCX/PPTX document properties or PDF Info (creator/producer/creation_date/modification_date for PDF); operation=merge_documents merges DOCX files (merge_paths, page_breaks) and pdf_merge keeps the pages of 'path' and appends merge_paths after them; operation=pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages edit PDFs (password decrypts an encrypted input and the output is not encrypted; rotation, page_indices, output_path/output_dir, to_index with page_index or page_indices for pdf_move_page, pdf_insert_text position_x/position_y/font_size/color/font_file). All create/edit paths restricted to working directory; read paths unrestricted (same as Read). Parameters are scoped to their operation: passing one to an operation that does not consume it returns an explicit error. For cell-level ipynb editing use NotebookEdit.",
        is_dangerous: true,
    },
    ToolMeta {
        name: TOOL_NAME_FILE_OPS,
        description: "Copy, move, delete, or rename one or more files concurrently. Supports dry_run preview and conflict_resolution (skip/overwrite/rename). Accepts a list of operations.",
        is_dangerous: true,
    },
    ToolMeta {
        name: TOOL_NAME_GIT,
        description: "Run git commands (status, diff, log, show, branch, tag, blame, init, add, commit, config, checkout, merge, reset, stash, remote, clone, fetch, pull, push) with or without a system git install: engine=auto (default) uses system git when available and falls back to the built-in libgit2 engine; engine=libgit2 or engine=system forces one engine. Reads use rev/path filters, max_count, format/stat/cached and blame line ranges; the system engine maps the same structured parameters (rev, cached, format, stat, context_lines, max_chars, all), and an unresolvable rev or path is an explicit error. Writes are opt-in (--git-allow-write / MCP_GIT_ALLOW_WRITE / config.json \"git_allow_write\") and always run on the built-in engine: init, add (paths/all), commit (message, all, author_name/author_email; completes an in-progress merge with both parents), branch and tag create/delete (name/create/delete/force/start_point), config (get/set repository-level user.name and user.email; core.autocrlf readable), checkout (target, create, start_point, force), merge (rev; sub_action start|continue|abort; a conflict keeps MERGE_HEAD and is finished by commit or merge continue), reset (rev, mode soft|mixed|hard), stash (sub_action list|push|pop|apply|show|drop; a conflicted pop keeps the stash entry for a later drop). Network actions are opt-in too (--git-allow-network / MCP_GIT_ALLOW_NETWORK / \"git_allow_network\") and accept only https remotes or local paths (fetch/pull/push local endpoints must be inside the working directory; clone sources may be any local path): clone (url/dest/branch), fetch, pull (remote/branch/ff_only), push (remote/refspecs/force), remote (add; listing remotes is a read action and stays enabled). Every https URL passes the SSRF check and, when git_allowed_hosts is set, the host allow-list; auth{username,password} credentials are never echoed. Read paths are unrestricted; write paths must stay inside the working directory.",
        is_dangerous: true,
    },
    ToolMeta {
        name: TOOL_NAME_BASH,
        description: "Execute shell commands (cmd/powershell/pwsh on Windows; sh/bash/zsh on Unix). Disabled by default (enabled by the coding, system_admin and full_power presets). Prefer dedicated tools first: cat/head/tail -> Read, sed -> Edit, echo > file -> Write, find -> Glob, grep -> Grep. Synchronous runs obey timeout (default 30, max 300); when that timeout elapses the command is not killed - it is converted into a background command tracked by Monitor. In async_mode the timeout is a watchdog: it kills the process tree, but output produced before the timeout is preserved and the final state reads \"timed out (killed by the timeout watchdog)\"; disable_timeout=true applies no process timeout (async_mode only) and exempts the state from idle cleanup; description labels a background task in Monitor responses. Unknown shell names are rejected (supported values are listed in the error). max_output_chars (default 50000) caps output. Supports stdin, env vars, custom shell path, and working_dir/cwd.",
        is_dangerous: true,
    },
    ToolMeta {
        name: TOOL_NAME_SYSTEM_INFO,
        description: "Get system information including processes. Use 'sections' to select sections: system, cpu, memory, disks, network, temperature, processes (unknown names are rejected with the valid list). The core block (os/cpu/memory/swap/uptime) is always returned; 'system', 'cpu' and 'memory' are accepted names for it, while disks/network/temperature/processes select the optional heavy blocks. On Windows 7, disk/network/temperature are skipped for compatibility.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_EXECUTE_PYTHON,
        description: "Execute Python code or a .py script in an embedded RustPython interpreter (no CPython dependency). Provide exactly one of code (max 10000 characters) or script_path (a .py file, max 1 MiB, executed as __main__); args become sys.argv[1:] (sys.argv[0] is the script path or \"-c\"); stdin feeds sys.stdin (empty by default, so input() raises EOFError). timeout is in seconds (default 30, clamped to 1-300); the deprecated timeout_ms alias is still accepted and timeout wins. working_dir must stay inside the server working directory and becomes the interpreter working directory (relative paths and os.chdir are confined to it); env adds per-call variables and os.environ is an interpreter-local overlay that never modifies the server process. Assign __result to return a value (code mode also evaluates a trailing expression); returns mode/result/stdout/stderr/exit_code, with stdout and stderr each truncated at max_output_chars (default 50000). All Python standard library modules plus 48 bundled third-party pure-Python distribution packages are frozen into the binary; requests works out of the box (the interpreter's own materialized CA bundle is readable as a read-only asset, while writes stay confined to the working directory); in sandbox mode (no filesystem access) every bundled package works except anyio, aiofiles, loguru and dotenv, which need filesystem access enabled. The process working directory and environment are never modified.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_ARCHIVE,
        description: "Create, extract, list, or append archives. Formats: zip (deflate/zstd/bzip2/none compression + AES-256 create/extract), 7z (LZMA2 create + AES-256; extract/list; no append), tar, tar.gz/tgz, tar.zst, tar.xz, tar.bz2, and single-file gz/xz/bz2/zst streams (append works for zip and the tar family; single-file streams are rejected). Extract supports include filtering and overwrite=false; list supports list_limit; create supports exclude patterns and a size budget; operations time out after 600s (timeout_secs, 0 = no timeout). 7z header encryption is best-effort: small archives may keep a plaintext header (entry names/sizes readable without a password; contents stay AES-256 encrypted). Not supported: RAR, ISO, CAB, multi-volume archives, tar-family encryption. Restricted to working directory.",
        is_dangerous: true,
    },
    ToolMeta {
        name: TOOL_NAME_DIFF,
        description: "Compare text, files, or directories. Output formats: unified (standard @@ hunks, default), inline_unified (compact inline), side_by_side, summary, inline (word-level). Supports git_diff_file, ignore_blank_lines, and configurable context_lines. Compares against HEAD.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_NOTE_STORAGE,
        description: "The AI assistant's short-term memory scratchpad. Creates, lists, reads, updates, deletes, searches, and appends notes. Supports export to JSON and import from JSON (import restores title/content/tags/category only: exported ids and timestamps are not preserved - each imported note gets a fresh id and current timestamps). Notes are stored only in memory and auto-expire after 30 minutes of inactivity.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_TASK,
        description: "Task management with CRUD operations. Use 'operation' parameter: create, list, get, update, delete. Tags are limited to 5 per task with 50 characters each: over-limit tag input and an add_tags overflow on a full task are reported as explicit errors instead of being silently dropped, and add_tags/remove_tags in one call apply the removals first.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_WEB_SEARCH,
        description: "Search the web through the configured backend: duckduckgo (default) or moonshot (remote API; any failure falls back to DuckDuckGo). The response includes a provider field naming the backend that served the results. Optional region/language filters apply to the DuckDuckGo backend only. Returns JSON results with title, URL, and snippet (plus optional date and site_name); snippets are short summaries, not full page content. To read a full page, call WebFetch on the few URLs you actually need. When you rely on a result, cite it inline as a markdown link [title](url).",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_ASK_USER,
        description: "Ask the user a question with optional timeout and default_value. Supports multi-choice options via MCP elicitation. Requires client elicitation support: clients that do not declare the elicitation.form capability fail immediately.",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_WEB_FETCH,
        description: "Fetch content from a public http/https URL with extract_mode: text (default; text/plain and text/markdown responses are returned verbatim, other pages are reduced to their main article text, falling back to a whole-page plain-text rendition when no article is found or the content is not HTML), html (raw), or markdown (converted). Redirects (301/302/303/307/308) are followed for up to 5 hops; every hop is re-validated against the same public-address rules and re-pinned before the request is sent, so a redirect may downgrade https to http but can never reach a private, loopback, or non-http(s) target. Only public http/https addresses are accepted; pages behind a login or requiring JavaScript may return a login page or incomplete content (an empty extraction result reports that the page may require JavaScript). The response reports the final URL when redirects lead to a different address. Very large pages may be truncated (max_chars), rejected above a 50 MB response, or skip article extraction above 8 MB (the whole-page fallback then applies).",
        is_dangerous: false,
    },
    ToolMeta {
        name: TOOL_NAME_NOTEBOOK_EDIT,
        description: "Read, write, and edit Jupyter .ipynb notebook files. Operations: read, write, add_cell, edit_cell, delete_cell.",
        is_dangerous: true,
    },
    ToolMeta {
        name: TOOL_NAME_MONITOR,
        description: "Monitor long-running Bash commands started with async=true. Operations: stream, wait, signal. stream returns the buffered output plus the terminal state immediately once the command has finished (it does not block for the caller timeout). On Windows a signal (terminate, kill, or interrupt) force-terminates the process tree (taskkill /T /F); signalling fails with an error when no process id was recorded or the signal name is unknown; signalling a command that has already completed reports its final state without sending a signal.",
        is_dangerous: false,
    },
];

/// Get all available tools with their descriptions and danger levels
pub fn get_all_tools() -> Vec<(String, String, bool)> {
    TOOLS
        .iter()
        .map(|t| {
            (
                t.name.to_string(),
                t.description.to_string(),
                t.is_dangerous,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tool surface lock: FileStat was removed (21 -> 20). TOOLS is the single
    /// source of truth for `list_tools`, so this pins the public surface.
    #[test]
    fn test_tool_surface_is_twenty_without_file_stat() {
        assert_eq!(TOOLS.len(), 20, "tool surface must be 20");
        assert!(
            !TOOLS.iter().any(|t| t.name == "FileStat"),
            "FileStat must be gone from TOOLS"
        );
    }

    /// H2/H3 smoke: every tool description (including the rewritten six) must
    /// be non-empty and must carry a meaningful length.
    #[test]
    fn test_tool_descriptions_nonempty() {
        for t in TOOLS {
            assert!(
                !t.description.trim().is_empty(),
                "tool {} has an empty description",
                t.name
            );
            assert!(
                t.description.len() >= 10,
                "tool {} description looks too short: {}",
                t.name,
                t.description
            );
        }
    }
}
