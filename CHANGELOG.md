# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.6.0] - 2026-09-13

> Every entry below describes the terminal state of the implemented code.

### Breaking
- **`FileStat` tool removed (tool surface 21 → 20)**: every capability moved to an existing tool — existence checks to `Glob`/`Read`, file metadata to `Read` (status line) / `Bash`, and office `document_stats` to `Office read_mode="info"`. See the migration table in `docs/user-guide.md`.
- **`ExecutePython` timeout renamed and re-united**: `timeout_ms` (milliseconds, default 5000) becomes `timeout` (**seconds**, default 30, clamped to 1–300). `timeout_ms` is kept as a deprecated alias for one release; `timeout` wins when both are given.
- **Bash synchronous timeout no longer kills the process**: a sync command that hits its `timeout` is converted into a background command tracked by `Monitor` (the output produced before the timeout is preserved and `Monitor wait` reports the real exit code). `async_mode` keeps its timeout-kill semantics, and the new `disable_timeout=true` applies no timeout at all (async only).
- **`Office` PPTX + `image_width` now errors** (D-14②): the parameter used to be silently ignored on PPTX; it now returns `'image_width' is only supported for file_type="docx"; use 'placement' for PPTX.` — this guard covers the complex-edit family (`insert`/`replace`/`delete`/`format`/`insert_table`/`insert_image`); the PPTX `replace_text`/`add_slide`/`move_slide`/`delete_slide`/`set_notes` paths still ignore the parameter (documented boundary).
- **`Office` pie/doughnut/bubble reject more than one series** (D-15①): the generators only ever wrote the first series, silently dropping the rest; multi-series input is now refused with guidance to use bar/line or split the chart.
- **`Office` parameters are operation-scoped**: parameters passed to an operation that does not consume them now return an explicit error instead of being silently ignored — `chart_data` on `read`/`create`, `image_options` on a PPTX insert path, `paragraph_index`/`find_text`/`occurrence`/`match_case`/`whole_word` outside their read modes, and `element_type` on `insert` without `location="placeholder"`.
- **`Office` read-mode scope is enforced**: `read_mode` values are family-scoped (docx: text/with_images/images/outline/comments/info/paragraph/search; pptx: text/images/outline/info/layouts/search; xlsx/ipynb: text/info; pdf: text/images/info); a mode outside the addressed family now returns `Invalid read_mode …` instead of degrading.

### Added
- **PDF data face**: `read_mode="info"` (`format: "pdf_info"`) with page count, PDF version, encryption state, the eight standard Info fields and up to 50 custom keys (512-character truncation, `custom_skipped`); a `password` parameter with five-state encryption reporting (password required / incorrect / unsupported security handler / unsupported version / malformed encryption dictionary) that never echoes the password; a PDF branch for `set_properties` (title/author/subject/keywords/creator/producer/creation_date/modification_date, ISO-8601 or PDF `D:…` dates); and four new page operations — `pdf_rotate_page`, `pdf_insert_page`, `pdf_move_page`, `pdf_extract_pages` (single file via `output_path` or split via `output_dir`, never overwriting) — plus multi-page `pdf_delete_page` (`page_indices`).
- **PDF rendering engine (PDFium)**: the payload is embedded in the binary as `assets/pdfium/{x64,x86}/pdfium.dll.zst` (chromium/7881), the PE subsystem version is rewritten to 6.1 at build time and verified against a hard-coded post-rewrite SHA256 sentinel before embedding, and `utils/pdfium.rs` re-verifies the full-path hash on every install (tamper and reparse-point rejection, per-architecture cache sweep, one-shot global load). Page rendering falls back pdfium → pdftoppm (Poppler) → embedded-image extraction and reports `method`/`fallback_reasons`/`image_dpi` in the image meta. New escape hatch `--pdf-render-engine auto|pdfium|legacy` (also `MCP_PDF_RENDER_ENGINE` / `config.json`; no WebUI field, matching the `git_*`/`web_search_*` precedent).
- **PDF text face**: `pdf_insert_text` accepts `position_x`/`position_y` (default 72/700), `font_size` (default 12), `color` (`"RRGGBB"`) and `font_file` (working-directory-restricted, TrueType/glyf, ≤64 MiB); non-Latin text automatically embeds a CJK font **subset** (Type0/CIDFontType2/FontFile2/FontDescriptor/ToUnicode/W object graph, Identity-H CIDs), multi-line text uses 1.2× line spacing, and a missing glyph fails loudly instead of emitting `.notdef`. `pdf_replace_text` pre-checks the round trip and refuses unencodable strings (listing the characters, leaving the file byte-identical).
- **PDF creation without external programs**: markdown→PDF is now pure Rust (pdfrs, Medium compression, subset fonts) — the LibreOffice path and its install hints are gone. `PDFRS_UNICODE_FONT_PATH` is set once at startup for CJK font discovery, an explicit font file may be supplied, and markdown image targets are validated against the working directory with an 8 MiB image gate.
- **Office: chart fidelity (F-O1)**: each chart's embedded workbook is rebuilt with the real data (the static ppt-rs reference workbook is gone), category-family series references are rewritten per column with `c:pt@idx` renumbering and `c:ptCount` added across all 21 chart types, scatter separates y/name columns while keeping `c:xVal` as the numeric index, and pie/doughnut/bubble keep their references verbatim. New chart parameters: `legend` (right/left/top/bottom/none), `data_labels`, `axis_titles{x,y}` and `series[].color`.
- **Office: `set_chart_data`**: replace the data of an existing PPTX chart addressed by `slide_index` + `shape_index` (`chart_data{categories, series[{name, values, color?}]}`) — same chart type and series/point counts required, single-series enforcement for pie/doughnut/bubble, a reference-layout pre-check against the rebuilt workbook, and every validation before the first write (a rejected call leaves the file byte-identical). Series names replace the series title/legend text and the workbook header; an optional colour writes the series fill.
- **Office: new read modes**: `comments` (DOCX comment entries with author/date/anchor paragraph and range text, `count: 0` when empty, `note` for unanchored entries), `info` (docx/pptx/xlsx/ipynb: document properties plus `stats{document_type, pages, words, characters, images, sheets}`, inapplicable fields `null`), `layouts` (PPTX master/layout/placeholder inventory plus the `add_slide.layout` name set), `paragraph` (one DOCX paragraph by `paragraph_index`), and `search` (DOCX/PPTX `find_text` with `occurrence`/`match_case`/`whole_word`, reporting `position` and a ±40-character context window; >200 matches truncated with a note).
- **Office: DOCX/PPTX editing depth**: `paragraph_index` anchoring for insert/replace/delete/format (the same order `read_mode=outline` prints as `[pN]`, mutually exclusive with `find_text`); DOCX table options (alternating rows, layout, table width, per-cell margins, per-cell formatting by row/col with merged-cell grid addressing); PPTX `placement{left,top,width,height}` geometry for `insert_image`/`insert_table` (with `ext@cx` = Σ column widths when explicit widths are given); PPTX table formatting and cell addressing; `TargetRef.row_index`/`col_index`.
- **Office: insertion-time image transforms**: `image_options{rotation, crop, grayscale}` for DOCX `insert_image` — crop → rotate → grayscale in memory, re-encoded as PNG, EMU geometry computed from the transformed pixel size, source file never modified.
- **Office: PPTX placeholder filling**: `insert` + `location="placeholder"` fills an existing `p:ph` selected by `element_type` (type name, `idx=<n>` or a bare index), preserving the template run properties; an unresolvable selector lists the available placeholders.
- **Read: UTF-16 and long-line handling**: BOM sniffing (UTF-8/UTF-16 LE/BE) plus a BOM-less UTF-16 heuristic with an `[Encoding: …]` line and a lossy-transcode warning; non-UTF-8 input returns an iconv hint instead of mojibake. New `column_offset` continues a line the footer reports as cut; the text-mode status line is always printed; an over-budget single line prints `[Continue line N with column_offset=C]` instead of pointing at itself.
- **Read: 500,000-character cap**: `max_chars` above the cap is clamped and reported in the status line.
- **Glob: `offset` paging**: entries are sorted first, then `skip(offset).take(max_entries)`, with a `[Next page: offset=N]` footer, a drift hint when the listing changed, and `offset`/`next_offset` in the JSON form.
- **Grep: `glob` and `output_mode="count"`**: `glob` replaces `file_pattern` (kept as a deprecated alias; giving both with different values is an error) and count mode reports per-file match counts with a page-scoped `[Total: …]` line.
- **Bash: background labels and no-timeout mode**: `description` labels a background task (echoed in the async start response and at the top of every Monitor response) and `disable_timeout` (async only) applies no process timeout while exempting the state from idle cleanup.
- **ExecutePython: parameter face and runtime semantics**: `code` xor `script_path` (`.py`, ≤1 MiB, canonicalized, encoding chain BOM → PEP 263 → strict UTF-8 → GB18030), `args`, `stdin`, `timeout`, `working_dir`, `env`, `max_output_chars`; real script semantics for `sys.argv`, `sys.stdin`, `__name__ == "__main__"`, `sys.modules["__main__"]`, `sys.path[0]`, `__file__` and `SystemExit` → `exit_code` (returned alongside `mode`/`result`/`stdout`/`stderr`/`execution_time_ms`).
- **ExecutePython: 48 frozen third-party pure-Python distributions**: compile-time frozen with `py_freeze!` (no `pip`, no network, no CPython) plus an embedded data channel for non-`.py` data files (in-binary table, certifi CA bundle materialized to a per-process temp path that only the Rust TLS stack reads), and a compatibility shim suite (C1/C2/C3/C4/C5/C7/C9/C10 — C8 is not implemented; `MCP_PYTHON_NO_SHIM=1` disables the compatibility layer only and does not widen the interception surface) that keeps the standard library usable on the VM. Deliberately **not** vendored: `click`/`typer` — the RustPython VM cannot import `click` on Windows (`ctypes.pythonapi`/`_sys.dllhandle` unavailable), and keeping it also broke `httpx` in fs mode.
- **MCP endpoint CORS for local browser pages**: the MCP CORS allow-list now includes the literal `null` origin (browsers send it for **opaque origins**: `file://` pages, sandboxed iframes, `data:` URLs) and the preflight response lists the allowed request headers explicitly (`accept`, `authorization`, `content-type`, `mcp-protocol-version`, `mcp-session-id`) instead of `*` — the wildcard never covered `Authorization`, so a page carrying a Bearer token could not pass its preflight. New `--allowed-origins` (`MCP_ALLOWED_ORIGINS` / `config.json "allowed_origins"`, no WebUI field, matching the `git_*` precedent) appends further **loopback** origins (`http(s)://localhost|127.0.0.1|[::1]`, any port) so pages served from any local port can call the endpoint; non-loopback entries are ignored with a warning and `*` is never emitted.
- **Archive: `max_compression_ratio` escape hatch**: the zip compression-ratio gate (default 100×) can be overridden per call (`0` = no ratio limit) so a legitimately high-ratio archive can be extracted; the entry-size and total-size gates stay in force and the parameter is extract-scoped.

### Changed
- **`read` (text) output contract**: the status line is always printed, an over-budget single line points at its continuation column, and `max_chars` is capped at 500000 — scripts parsing the previous footer should re-read the format.
- **Bash timeout semantics** (see Breaking): conversion to a background command replaces the previous kill-on-timeout behaviour, and the timeout tip text is gone.
- **ExecutePython sandbox tightening**: in sandbox mode the metadata predicates `os.path.{exists,isfile,isdir,lexists,islink,isjunction}` and `pathlib.Path.{exists,is_dir,is_file}` return `False` (they used to bypass both the wrapper and the sandbox and could probe any path); in filesystem mode they resolve against the interpreter working directory and return `False` for out-of-tree paths, matching `open`'s boundary. `os.environ` is a per-call overlay (case-insensitive on Windows) that never touches the server process, and `os.chdir` is confined to the interpreter working directory. Pre-existing and unchanged: `os.open`/`pathlib.Path.open` remain unwrapped in filesystem mode (documented boundary), and network access is unrestricted in both modes.
- **ExecutePython library availability**: `anyio`, `aiofiles`, `loguru` and `dotenv` work only with filesystem access enabled (sandbox mode cannot satisfy their subprocess/filesystem needs); the remaining **44 distributions** work in both modes (the E2E matrix has 43 entries because `bs4`+`soupsieve` share one). `humanize` falls back to English (locale data is not frozen) and `pytz` is not bundled.
- **Office guards tightened**: see the Breaking entries; additionally `image_options` on PPTX keeps its explicit error pointing at `placement`, and `set_cell`/`format` cell addressing follow different cell orders (raw cell order vs grid columns with merged-region resolution).
- **`Office` operation count 22 → 27 and parameter set 43 → 58** (terminal values measured from the code), and the description chain (TOOLS / handler / WebUI usage / `script.js` i18n) now carries the same terminal text for all 20 tools.
- **Tool surface is 20** and the presets follow: minimal 7, coding 18, data_analysis 14, system_admin 17, research 9, full_power 20.
- **Git engine note**: both engines read the same config chain as the user's own `git` (system + global + repository gitconfig, including `core.autocrlf`) - no process-wide `GIT_CONFIG_NOSYSTEM` is injected any more, and the system engine no longer blanks `GIT_CONFIG_GLOBAL/SYSTEM` for its child. A CRLF worktree therefore diffs exactly like the local `git diff`.
- **Windows 7 toolchain upgrade**: YY-Thunks v1.2.1 → **v1.2.2** (pure additions: Cred*/NCrypt*/… stubs); VC-LTL5 v5.3.1 re-verified (source-snapshot fingerprint + vendored libs byte-compare + the official `VC-LTL-Binary.7z` package); release exe rebuilt and re-verified with `YY.Depends.Analyzer.exe /Target:6.1.7600` (empty report) and `objdump` (no `api-ms-win-crt-*` / `VCRUNTIME140*`; subsystem version 6.0).

### Fixed
- **`pdf_insert_text` wrote to the wrong object**: the page number was passed to `add_page_contents` as an object id, so the text landed on an unrelated object (typically the `/Pages` node) and could not be read back; the correct page object id is now resolved and the write is verified by a serialization round-trip.
- **PDF font registration destroyed indirect resources**: when a page's `/Resources` (or its `/Font`) was an indirect reference, replacing it made the page's existing fonts/images unreachable; the two-phase (probe → in-place write) implementation dereferences, merges and materialises inherited values instead, never replacing the dictionary wholesale.
- **PPTX chart defects (X-1/X-2/X-9)**: the embedded workbook was the static reference file (5,346 B of sample data) for every chart, category-family series formulas were off by one row (`$B$2:$B$4` for two points) and `c:pt idx` was always `0` with no `c:ptCount` — all 21 chart types now carry a real workbook, per-column references, renumbered point indices and `ptCount`.
- **`set_chart_data` correctness**: a single-series gate for pie/doughnut/bubble (the workbook writer only emits the first series), `c:ptCount@val` preferred over counting `c:pt` (sparse OOXML caches are accepted), a pre-check that existing references match the rebuilt workbook layout, and CT_TextParagraph child order (`a:pPr → a:r → a:endParaRPr`) when filling an empty placeholder paragraph.
- **Poppler fallback never worked**: `-r {dpi}` was passed as a single argv and the output-file glob assumed four-digit zero padding — both fixed, with a real-render regression test (417×208 @150 dpi).
- **Monitor command-id collisions**: `register` could overwrite an existing id within the same millisecond; it now returns the actual stored id (`-1`/`-2`/… suffix).
- **Read `offset_chars` continuation column was hard-coded to 2000** and the banner could be read as if `offset_chars` and `column_offset` were combinable; both are now exact and bound to the cut line.
- **Workbook byte-equality assertions were wall-clock flaky** (`rust_xlsxwriter` writes `utc_now()` into `docProps/core.xml`); the tests now normalise timestamps while still rejecting real differences.
- **Python CA materialization trusted a pre-existing file**: the cached CA bundle is now re-read and hash-verified (mismatch ⇒ warn, delete, rewrite), and `os.environ.update`/`|=`/kwargs go through the same case-insensitive normalisation as item assignment.
- **PDF creation no longer needs LibreOffice**: the external-converter path (and its installation hints) was removed; a missing CJK font or glyph now fails loudly with actionable guidance instead of producing a broken document.
- **Full-machine test batch (2026-09-13) — Office XLSX / PDF**: `pdf_insert_image` now accepts integer/real/indirect `/MediaBox` entries (the previous `as_f32` accepted only `Real`, so every ordinary PDF failed to receive an image with `object has wrong type; expected type Real but found type Integer`); `pdf_move_page` is reachable again (its scope guards rejected every combination — `page_index` + `to_index` moves one page, `page_indices` + `to_index` moves a block in the given order, and illegal combinations get a readable error); `pdf_merge` treats `path` as the base document and appends `merge_paths` after its pages (it used to drop every page of `path` silently) with a loud error when the base does not exist; `pdf_delete_page` refuses to delete the last page instead of producing a zero-page PDF; `pdf_replace_text` rewrites matching runs with a supplementary font when the page font cannot encode the replacement (base-14 Helvetica for Latin, an embedded system CJK subset otherwise) and only aborts, leaving the file untouched, when neither is possible; `page_index` now selects a single page for `read_mode=text` (out-of-range values fail loudly); the xlsx face no longer claims `format`/`insert` support (the error names the supported surface and points to `set_cell`); xlsx creation validates sheet names before writing and saves through a temp file + atomic rename (a rejected creation leaves no residue and the path stays reusable); xlsx creation with both `sheets` and `csv` is now an explicit error; and non-file read paths report through the structured `success:false` payload.
- **Full-machine test batch (2026-09-13) — Office DOCX / PPTX**: DOCX `insert location="replace"` now really replaces the anchor element (the payload used to be dropped, the content appended at the end of the document and the call still reported `success:true`), and a missing anchor fails loudly with the file untouched; `replace` with `find_text` no longer discards markdown/blocks payloads; `delete` with `element_type=paragraph|heading|image|any` really removes the top-level element (it used to blank the text only) and `heading` fails loudly when it hits a plain paragraph; `add_slide` honours `title`/`content` and writes them into the layout placeholders (they used to be ignored silently), while giving them together with `source_slide_index` is an error; **behaviour change**: PPTX `delete` with `element_type`/`table_index` removes only that shape and **never the slide** (use `delete_slide` to remove a page); markdown `![alt](path)` really embeds the picture part (it used to become the literal text `[Image: …]` with no warning) and a failing image is reported as a warning; documents carrying field codes (`{page}` footers, `toc`) no longer lock themselves out (the write path normalises `<w:instrText>`; every later edit used to be refused); generated packages no longer carry an orphan `comments.xml` or an empty `word/media/` entry; **behaviour change**: `replace_text` honours `occurrence` — the default `1` replaces the first match only and `0` replaces all (every value used to replace all); `format document` with `orientation=landscape` really swaps the page axes (it used to write the `w:orient` marker only); DOCX `read_mode=text` tells unordered from ordered lists through `w:numFmt` (bullets used to render as `1.`) and resolves hyperlink URLs from `document.xml.rels`; markdown tables carry their `w:tblGrid` column definitions (python-docx read a 3-column table as 3×0); markdown `[text](url)` writes a real `w:hyperlink` with an external relationship and `>` quotes share the `Quote` style with `blocks.quote`; **behaviour change**: `read_mode=info` counts DOCX `words` from the text content (`docProps/app.xml` is optional and the generator writes no `Words`; the field used to be `null`, `pages` still is); PPTX `stats.images` counts `ppt/media/` entries only (relationship parts used to be counted too — a one-picture deck reported 11); the outline marks picture and page-break paragraphs as `(image)`/`(page break)` (both used to read `(empty)`); PPTX cell formatting fails loudly on `header_fill` instead of ignoring it; and a missing file on `read`/`info` reports through the structured `success:false` payload.
- **Service-process review surface**: `Office`'s access to `template_path`/`image_path`/`merge_paths`/`image_options` file targets, PDF `font_file`, and markdown image targets are all working-directory restricted and size-gated (fonts 64 MiB, images 8 MiB, PDF ZIP content 500 MB).
- **Environment variables no longer shadowed by auto-written `null` config keys**: a config.json key serialized as `null` now counts as *not set* when merging CLI/file/env config, so `MCP_ALLOWED_ORIGINS` (and other optional settings) take effect until a concrete value is stored.
- **Full-machine test batch (2026-09-13) — Glob**: the singular `pattern` now combines with `exclude_patterns` instead of being dropped (the include filter vanished whenever an exclude list was present), `use_regex=true` applies to the singular spelling too, `sort_by=size`/`modified` honour the `sort_order` direction, tree-mode `[Summary]` counts each matched entry exactly once (and never the queried root), `modified_after`/`modified_before` accept `YYYY-MM-DD HH:MM:SS` and reject unparseable values instead of silently ignoring the filter, and a leading `**/` is a no-op (`**/*.txt` ≡ `*.txt`).
- **Full-machine test batch (2026-09-13) — Grep**: `multiline=true` really matches across line boundaries (whole-file matching, match reported at its starting line), files skipped by `max_file_size` are shown in the footer instead of vanishing, `output_mode=brief` carries the line numbers its description promises, and pagination uses a one-match lookahead so a full last page no longer advertises a phantom next page (`Found at least N … showing M`; `total` is exact when the traversal completed).
- **Full-machine test batch (2026-09-13) — Read**: the BOM-less UTF-16 heuristic now covers **ASCII-dominated, mixed-CJK** samples (the dominant parity must carry at least half of the code units, the stray side at most a quarter of it; pure-CJK and CJK-dominated files do not clear that bar and stay in the UTF-8 bucket, still refused with the `iconv` guidance) while keeping the binary negative gates, a lone CR inside a line is rendered as the `\r` escape instead of leaking a raw 0x0D, `paths` batch mode no longer requires `path`, and the non-actionable `use mode="text"` advice was removed from the encoding errors.
- **Full-machine test batch (2026-09-13) — Diff**: `ignore_whitespace` collapses every whitespace run (leading, trailing and inner) before comparing, and the summary buckets are mutually exclusive (Added/Removed only count pure additions/removals; `Modified` counts paired changes; the components sum to `Total changes`).
- **Full-machine test batch (2026-09-13) — Archive / web tools**: `Archive extract` runs all zip bomb gates in a pre-flight pass, so a rejected archive leaves no partial output in the destination; single-stream `list` reports the same entry name that `extract` writes (the compression suffix is stripped in both); WebFetch `extract_mode=markdown` keeps `<a href>` targets (closing-tag names parsed as empty, so links lost their `](url)`); `WebSearch.num_results` is schema-pinned to 1–20 and out-of-range values are rejected explicitly instead of being clamped.
- **Full-machine test batch (2026-09-13) - Bash / Monitor / SystemInfo / ExecutePython**: the dangerous-command blacklist grows from 20 to **22** profiles (PowerShell `Remove-Item` combined with `-Recurse`/`-Force`, plus `Format-Volume`/`Clear-Disk`/`Initialize-Disk`/`diskpart`) while keeping the configurable two-step confirmation and no false positives on `Get-ChildItem -Recurse` / `Remove-Item file.txt`; an unknown `shell` name is now an explicit error listing the platform's supported values (no silent fallback); a missing shell names the executable and points at PATH; `async_mode`'s `timeout` is documented as a watchdog (it kills the process tree but preserves output produced before the timeout, reports `timed out (killed by the timeout watchdog)`, and records the reason in the Monitor history); Monitor `stream` returns the buffered output and terminal state **immediately** for a finished command; `SystemInfo` rejects unknown `sections` names explicitly (the always-returned core block is documented); and `ExecutePython`'s `requests` works out of the box (the interpreter-owned materialized CA path gets a read-only asset exemption; writes stay confined to the working directory).

- **Second full-machine test batch (2026-09-14) — Office DOCX/PPTX + PDF**: every produced DOCX carried a dangling internal relationship (`rId5 → commentsExtended.xml` survived the part-dropping pass of D07), so the packages were inconsistent OPC and **no** produced file could be opened by python-docx; the write exit now drops every relationship whose target part is absent (parts, relationships and `[Content_Types].xml` stay consistent) and asks the produced package — not the pre-pack comment registry — whether a document carries comments, so the comment parts are kept exactly when they exist; **behaviour change**: `create`/`add_slide` asking for a `title`/`content` their layout cannot render (`blank` renders neither, `titleOnly`/`sectionHeader`/`centeredTitle` render no bullets) now fails loudly with the layout named and nothing written, instead of answering `success:true` with the values dropped silently; the PPTX `shape_index` description no longer claims to replace `find_text` for `replace` (it narrows the search; `find_text` is still required — use `replace_text` to rewrite a shape's whole text); a failed atomic save reports the target path and the likely cause ("open in another program or read-only") instead of a bare `Access denied. (os error 5)`; and every parameter guard of the `Office` read face (`file_type`/`read_mode`, the per-mode anchors, the PDF edit-only parameters) now reports through the structured `success:false` payload instead of bare text a caller keying off `isError` reads as success.
- **Second full-machine test batch (2026-09-14) — `pdf_replace_text` supplementary font**: the fallback aborted the whole call with "the supplementary font is already the font of the matched run" whenever *any* run of the page used that font, even a run without the needle; the guard now applies to a matching run only.

- **Second full-machine test batch (2026-09-14) - Bash / Git / tool schema (RUN-10A)**: **the dangerous-command check is aware of the effective shell** - with `shell="powershell"`/`"pwsh"` (or a `shell_path` pointing at PowerShell, or `shell_arg=-Command`) a bare cmdlet (`Remove-Item -Recurse -Force <dir>`, `Format-Volume`, `Clear-Disk`, `diskpart`) hits profiles 21/22 with the two-step confirmation just like the wrapped form (`powershell -Command "..."`), which used to execute directly (a security-gate bypass); the same text under cmd/sh is unaffected and `Get-ChildItem -Recurse` / `Remove-Item file.txt` stay unflagged; **a synchronous command with >~64 KB of output is no longer reported as a timeout** - stdout/stderr are drained concurrently with the child's exit (the old code waited first and read afterwards, so a 0.2 s command blocked on the pipe buffer, waited the full 30 s and was converted to a background command); the converted path hands the bytes read so far to the monitor together with the pipes, so pre-timeout output is neither lost nor duplicated; **both Git engines now agree** - the process-wide `GIT_CONFIG_NOSYSTEM=1` injection and the system engine's `GIT_CONFIG_GLOBAL/SYSTEM` blanking are gone, so both engines and the user's `git` share one config chain (`core.autocrlf` normalization included: a CRLF worktree diffs exactly like the local `git diff`, previously 26778/16989 raw vs 10809/1020 normalized), and the system engine's `status format=porcelain` reports `## clean` on a clean repository like the built-in engine; **the tool schema drops non-standard `format` annotations** - `tools/list` recursively strips the `format` schemars derives for Rust integer/float primitives (`uint`/`double`/`int32`...) at a single post-processing point, removing the client validator's `unknown format ... ignored` warnings while types, bounds and descriptions stay identical and the 20-tool count is unchanged; **documentation sync** - the `remote` gate wording is unified (listing is a read action, `add` is network: api x2 and AGENTS now match the user guide), the Git config view and line-ending wording (security x2 / user-guide x2 / architecture x2 / AGENTS), and the Monitor running-`stream` follow semantics plus the 300 s completed-state retention window (user-guide x2).

- **Second full-machine test batch (2026-09-14) - Office DOCX/PPTX + XLSX (RUN-10B)**: every produced DOCX now carries the default style markers OPC readers resolve styles through (`w:default="1"` on `Normal` plus default character/table/numbering styles; python-docx answered `None` for `paragraph.style` and raised `AttributeError` on `.style.name` for **93 of 93** archived artifacts, so this was as old as the write path); markdown lists become real Word lists (`w:numPr` + `w:ilvl`, one fresh numbering instance per ordered list so its counter restarts at 1) instead of the literal `• `/`1. ` text, and their nesting depth survives (the parser measured the indentation of the *trimmed* line, which put every level at `left=720`); chart parts generated from `chart` elements get the per-series category cache `c:ser/c:cat` (the generator wrote the labels only on the category axis and in the embedded workbook, so a produced chart lacked the cache every PowerPoint-authored chart has) and `set_chart_data` can then rewrite it; XLSX `read_mode=text` tables escape `|` as `\|` and cell newlines as `<br>` and write the GFM delimiter row (an unescaped pipe shifted the columns of the agent-facing text and a newline split the row); the XLSX formula guard no longer promises an "explicit confirmation" that no parameter provides — it states that this rebuild drops the formulas and is not supported; the `properties.comments`/`category` schema descriptions are marked docx/pptx-only like the PDF-only fields; `read_mode=images` is documented as rendering **every** page of a multi-page PDF (`page_index` rejected, image tokens scale with the page count); and the `Archive` description states its append surface (zip and the tar family; single-file streams rejected) instead of leaving it to the reader.

## [0.5.0] - 2026-09-10

### Breaking
- **New `Office` tool**: All Office document operations are consolidated into a dedicated `Office` tool with 17 operations — `read`, `create`, `create_from_template`, `replace_text`, `insert`, `replace`, `delete`, `format`, `insert_table`, `insert_image`, `delete_slide`, `set_cell`, `pdf_delete_page`, `pdf_insert_image`, `pdf_insert_text`, `pdf_replace_text`, and `pdf_merge`.
- **Read/Edit/Write office modes and parameters removed**: Read's `doc_text`/`doc_with_images`/`doc_images`/`ppt_text`/`ppt_images`/`pdf_text`/`pdf_images` modes and its `sheet_name`/`image_dpi`/`image_format` parameters, Edit's `office_*`/`pdf_*` modes and office fields (`file_type`, `markdown`, `find_text`, `location`, `element_type`, `format_type`, `image_path`, `slide_index`, `page_index`, `merge_paths`), and Write's office creation parameters (`file_type`, `docx_paragraphs`, `xlsx_sheets`, `pptx_slides`, `ipynb_cells`, `office_markdown`, `office_csv`) are removed. Old calls now return a migration message pointing to the Office tool (e.g. `call Office with operation="read"`). Read is text/media only, Edit keeps its five text modes, and Write is text-only.
- **`Clipboard` tool removed**: The clipboard tool and its `arboard` dependency were deleted.
- **`--mcp-transport sse` removed**: The MCP transport is streamable HTTP only. The former `sse` mode was stateful with an SSE stream and no longer exists — `--mcp-transport` accepts only `http`, a `config.json` with `"mcp_transport": "sse"` fails fast at startup, `PUT /api/v1/config` rejects it with 400, and the WebUI config dropdown offers only `http`. Streamable HTTP is stateless with JSON responses (the protocol's built-in SSE fallback is used only for early notifications).

### Added
- **Read text output form**: New `output_format` parameter (`"text"` default, `"json"` legacy compat fallback). Text form renders plain content with a `[File info: total_lines=..., lines_displayed=..., hint: start_line=... end_line=...]` footer and reports truncated lines; batch reads join files with `=== <path> ===` separators. Errors render as a single `Error: <msg>` line.
- **Read tail reads**: `start_line` accepts negative values to read from the end of the file (e.g. `-100` reads the last 100 lines, abs value capped at 500); negative values cannot be combined with `end_line`/`offset_chars`.
- **Grep offset pagination**: New `offset` parameter with pagination hints (`More matches available: use offset=N (total ≥ M)` and `[Truncated: results limited to the first N matches]`); counts are reported via a `Found N matches across M files` summary.
- **Grep text output form**: `output_format` `"text"` (default, plain text with `=== file ===` headers, matched lines, or `file: [line numbers]` lists) vs `"json"` (legacy compat fallback).
- **Glob text output form**: `output_format` `"text"` (default) renders flattened one-path-per-line lists (directories end with `/`) or a two-space indented tree, both ending with a `[Summary: N files, M dirs, truncated: bool]` footer; statistics remain available via `output_format="json"`.
- **Bash long-output snapshots**: When output exceeds `max_output_chars`, the full output is saved to a temp snapshot file and the response includes a `[Full output saved]` block with `output_path`/`output_size_bytes`/`next_step` hints (30-min TTL, orphan sweep at startup).
- **Bash async start message**: Async commands now report the real child `pid` and a `next_step` hint to poll the Monitor tool only when needed.
- **Bash timeout tips**: Timeout errors append a `Tip:` pointing to `async_mode=true` + the Monitor tool.
- **Monitor tail previews**: Wait results now append `[output tail, last N lines]` (≤50 lines); stream mode shows a truncation banner when the buffer exceeds `max_lines`.
- **Monitor sentinel exit codes**: `-9`/`-15`/`-2` are translated to human-readable descriptions in wait output.
- **WebSearch citation note**: Output now carries a top-level `note` — "No search results found." for empty results, otherwise a citation reminder.
- **WebFetch body note**: Text/markdown/html output prefixes a note stating the extraction mode and a citation reminder.
- **Edit error messages**: Early-exit for identical old/new strings, not-found hints with line-ending notes, and occurrence out-of-range hints.
- **`Office` operation set grows to 22 (post-release follow-up)**: the 17 operations released with 0.5.0 gain five more — `add_slide`, `move_slide`, `set_notes`, `set_properties`, and `merge_documents` — alongside a structured content/formatting model for DOCX, element-level creation and package-level editing for PPTX, and the `read_mode=outline` structure listing.
- **`Office` DOCX structured content (`blocks`) (post-release follow-up)**: `create`/`create_from_template`/`insert`/`replace` accept a structured block model — paragraph, heading (levels 1–9), list (real numbering), table, image, page break, table of contents, hyperlink, quote, and code — instead of relying on markdown alone; `blocks` and `markdown` are mutually exclusive (providing both is an error). Generated documents register the Heading1..9/Title/Subtitle/Quote/CodeBlock/Hyperlink style baseline.
- **`Office` DOCX formatting, tables, images and document furniture (post-release follow-up)**: `format_options` adds structured formatting with four targets — text (font/size/colour/highlight/underline/bold/italic/strike/vertical alignment; character ranges split runs without touching hyperlinks or images), paragraph (alignment/indents/line spacing/space before and after), table (merge/shading/borders/column widths/cell padding/alignment), and document (page size/orientation/margins, header/footer with `{page}`/`{numpages}` fields, page-number start); `insert_table` gains `table_options`, `insert_image` gains `image_options` (a single side keeps the aspect ratio), and `replace`/`delete` gain `location="block_below"` / `"block_between"` (with `end_text`) for whole-block rewrites.
- **`Office` PPTX element-level creation (post-release follow-up)**: `slides[].elements` (and the `elements` parameter of `add_slide`) builds text boxes with explicit font/alignment/bullets, tables, charts (21 types), images, shapes, connectors, solid/gradient backgrounds and speaker notes; `title`/`content` and `elements` may be combined, with elements applied on top.
- **`Office` PPTX package-level editing (post-release follow-up)**: new operations `add_slide` (append/insert a generated slide, or copy an existing one — images and charts are carried over with their parts), `move_slide` (reorder slides), and `set_notes` (write/clear speaker notes); all are incremental rewrites that leave every other part byte-identical.
- **`Office` `read_mode=outline` (post-release follow-up)**: DOCX returns a heading tree with paragraph/table indices (`[pN]`/`[tN]`, accepted by the edit selectors), a paragraph list, table list, image count and TOC detection; PPTX returns per-slide layout, shape list (`shape[N]`, the same addressing order as `shape_index`), tables and notes; lists are capped at 200 entries with a truncation hint.
- **`Office` DOCX merging and document properties (post-release follow-up)**: `merge_documents` appends one or more DOCX sources to an existing target (a page break before each source by default; styles follow the first document; images are renumbered; source numbering is rebased; external hyperlinks are renumbered; field-code sources are rejected), and `set_properties` writes core properties (`title`/`author`/`subject`/`keywords`/`comments`/`category`) for DOCX/PPTX at the zip level, preserving every other part byte-for-byte.
- **`Office` PPTX addressing and editing depth (post-release follow-up)**: `shape_index` addresses shapes in `p:spTree` order (the same order `read_mode=outline` reports) for `format`/`delete`/`replace`; PPTX `format_options` writes whitelisted `rPr`/`pPr` attributes and applies solid/gradient backgrounds (six built-in schemes); `format_type="hyperlink"` sets/removes/lists a slide's hyperlinks; and `add_slide` resolves crate layout names plus the deck's own layout names (an unknown name lists the available layouts).
- **`Git` runs on a built-in engine — no system git install required (post-release follow-up)**: the `Git` tool now carries a vendored libgit2 engine (`git2` 0.21) inside the binary, so every action works on a machine without git. `engine` selects the read path: `auto` (default) uses system git when it is installed and falls back to the built-in engine — read actions the CLI path does not implement (`tag`, `blame`, `remote`) always run on the built-in engine — `libgit2` forces the built-in engine, and `system` forces the git CLI (an action it cannot run returns guidance instead of "Invalid git action"). Write and network actions always run on the built-in engine; the `options` CLI-passthrough parameter requires `engine="system"`.
- **`Git` write actions (post-release follow-up)**: `init`, `add` (`paths`/`all`), `commit` (`message`, `all`, `author_name`/`author_email`; a repository in a merge state is completed with both parents), `branch` and `tag` create/delete (`name`/`create`/`delete`/`force`/`start_point`), `config` (repository-level `user.name`/`user.email` get/set, `core.autocrlf` readable), `checkout` (`target`/`create`/`start_point`/`force`), `merge` (`rev`, `sub_action` start|continue|abort, `no_ff`; a conflict keeps MERGE_HEAD and is finished by `commit` or `merge continue`), `reset` (`mode` soft|mixed|hard) and `stash` (list/push/pop/apply/show/drop; a conflicted `pop` keeps the entry). Write actions are **disabled by default** and enabled per deployment with `--git-allow-write` / `MCP_GIT_ALLOW_WRITE` / `"git_allow_write": true`; write paths must stay inside the working directory.
- **`Git` network actions (post-release follow-up)**: `clone`, `fetch`, `pull`, `push` and `remote` (list/add) are available against `https://` remotes or local paths (`http://`, `ssh://` and `git://` are rejected with an explanation). Network actions are **disabled by default** (`--git-allow-network` / `MCP_GIT_ALLOW_NETWORK` / `"git_allow_network": true`). Clone sources may be any local path; `fetch`/`pull`/`push` local endpoints and the clone destination must stay inside the working directory. Every https URL passes the same SSRF check the Web tools use and, when `git_allowed_hosts` is configured, must match that host allow-list (check order: scheme → SSRF → allow-list). `auth {username, password}` credentials are never echoed, and URL userinfo is redacted in results and errors.

### Changed
- **Tool count remains 21**: 21 baseline − Clipboard + Office.
- **`Office` disabled by default**: Added to the default `--disable-tools` list; enabled by the coding/data_analysis/system_admin/full_power presets.
- **`AskUser` disabled by default**: Added to the default `--disable-tools` list and removed from the `minimal` preset; it requires client MCP elicitation support (`elicitation.form`), and clients without that capability fail immediately with a dedicated message.
- **Bash async long-output snapshots**: When an async command's output exceeds `max_output_chars`, the full output is saved to the system temp directory (`temp_dir()/rust-mcp-server-output/`), and Monitor `wait`/`stream` responses append a `[Full output saved]` block with `output_path`, `output_size_bytes`, a `next_step` Read-pagination hint, and a `cleanup:` reminder to delete the file after reading (30-minute TTL).
- **Web dual tools**: WebFetch/WebSearch now send a browser User-Agent instead of the previous bot UA; WebFetch returns `text/plain` and `text/markdown` bodies verbatim in `extract_mode="text"`; WebSearch errors are classified with four prefixes — `Search timed out:`, `Search failed (network):`, `Search failed (authentication):`, and `Search failed:` — with the original message preserved.
- **Archive multi-format**: Added tar/tar.gz/tgz/tar.zst/tar.xz/tar.bz2 and single-stream gz/xz/bz2/zst, plus 7z (create is LZMA2-only with optional AES-256; header encryption is best-effort; append unsupported). ZIP read support covers bzip2/lzma/ppmd/deflate64, create supports deflate/zstd/bzip2/none; non-UTF-8 ZIP entry names are decoded as UTF-8 → GBK → CP437. New parameters: `format`, `max_uncompressed`, `max_entries`, `compression_method`, `include`, `overwrite`, `list_limit` (default 1000), `exclude`, `timeout_secs` (default 600; 0 = no timeout). Extraction keeps the ZIP bomb guard (1 GB total / 100 MB per entry / 10,000 entries / 100× ratio — the ratio gate applies to ZIP only).
- **Read media delivery**: `mode="media"` normalizes BMP/TIFF/ICO to PNG when decodable (PNG/JPEG/GIF/WebP pass through unchanged), rejects single images over 8 MB with actionable guidance, and adds `delivered_format`/`converted_from`/`hint` metadata; SVG/AVIF/HEIC return conversion guidance instead of an image block.
- **MCP SDK upgraded to rmcp 3.2.0** (from 1.8): aligned with MCP 2026-07-28 (legacy clients are still negotiated down), stateless HTTP transport with JSON responses, and `resultType`/MRTR (multi-round tool request) pass-through. The server no longer pins protocol version `2024-11-05`; the version is negotiated by the SDK. The internal `rmcp::model::Content` type was migrated to `ContentBlock`; tool schemas and outputs are unchanged.
- **MCP request body limit**: a single MCP request is capped at 256 MiB (the rmcp default was 4 MiB), covering two 100 MiB `Write` payloads plus JSON overhead; larger batches must be split across requests.
- **`WebFetch` follows redirects with per-hop re-validation**: redirect responses (301/302/303/307/308) are now followed manually for up to 5 hops instead of failing with a 3xx status (the whole follow loop is bounded by a 120 s timeout). Every hop is re-validated against the same public-address rules (scheme allow-list, loopback/private-IP rejection) and re-pinned to the addresses resolved for that hop before the request is sent, so a redirect may downgrade `https` to `http` but can never reach a private, loopback, or non-http(s) target; a 3xx whose `Location` header is missing is not followed and still fails as a non-2xx status; one whose `Location` cannot be resolved fails with a resolution error. The response gains a `final_url` field when the chain ends at a different address.
- **`WebFetch` `extract_mode="text"` now returns the main article text**: pages other than `text/plain`/`text/markdown` are reduced to their main article content (readability-based extraction; navigation, sidebars, and footers are dropped) instead of a whole-page HTML strip; extraction is skipped above 8 MB, the result falls back to the previous whole-page strip when no article is found, and an empty extraction result reports that the page may require JavaScript to render.
- **`WebSearch` backend is configurable**: `--web-search-provider` (env `MCP_WEB_SEARCH_PROVIDER`) selects `duckduckgo` (default) or `moonshot` (remote API; no default endpoint), configured with `--moonshot-search-url` / `MCP_MOONSHOT_SEARCH_URL` and `--moonshot-api-key` / `MCP_MOONSHOT_API_KEY`. Any Moonshot failure logs a single warning that carries only the provider, the error class, and the HTTP status code, then falls back to DuckDuckGo; the response gains a `provider` field naming the backend that served the results, and results may carry `date`/`site_name`. The key is never persisted to `config.json`, never logged, and never echoed by the WebUI — prefer the environment variable (a CLI flag is visible in the process list), and do not embed credentials in the endpoint URL query (the URL is persisted).
- **`WebSearch` `region`/`language` apply to the DuckDuckGo backend only**: the two filters are passed to the DuckDuckGo backend only; the Moonshot backend has no equivalent parameters.
- **Third-party notices updated**: `THIRD_PARTY_NOTICES.md` now records the redirect-following algorithm structure borrowed from Kimi Code and adds a Rust-dependency section for `dom_smoothie` 0.18.1 (MIT), including its transitive MPL-2.0 components and their GPL-3.0 compatibility.
- **Relative paths resolve against `working_dir` on both faces**: relative inputs previously resolved against the process CWD whenever they existed there (the existing-path fast path) and against `working_dir` otherwise; the write face (`ensure_path_within_working_dir`) and the read face (`resolve_path`/`resolve_read_path`) now both anchor relative inputs at the canonical `working_dir` — the process working directory no longer takes part in path semantics. Visible when the CWD differs from `working_dir`: in-tree relative writes that used to be wrongly rejected now succeed, results no longer depend on the launch directory (`out/..` and junction tails fold back to `working_dir` itself), a relative write no longer lands on a same-named file under the CWD (target drift), and a relative read now reads the `working_dir` side instead of the CWD side (a relative path that exists only under the CWD now reports `File '<path>' does not exist`; relative reads also fail fast with `Invalid working directory` when the working directory cannot be canonicalized, while absolute inputs are unaffected). Tightening: `..` inputs that used to fold back through the CWD are now rejected as outside `working_dir` (e.g. `../name` where `name` sits inside `working_dir`, or a bare `..` run from a CWD inside `working_dir`). An existing `working_dir`-side NTFS ADS target (`file.txt:stream`) is now reachable, matching the behavior CWD == `working_dir` already had (the result stays inside `working_dir`).
- **Read index semantics rewritten**: `start_line`/`end_line` are 1-based and inclusive (default 1/500); `start_line: 0` is now an explicit error; `highlight_line` is 1-based and equals the displayed line number; `line_numbers` default flipped to `true` (pass `false` for old behavior). The old `(0, 500)` line set equals the new `(1, 500)` default.
- **Edit CRLF round-trip**: `string_replace` on pure-CRLF files now matches against the LF view (the same view Read shows) and materializes CRLF on write-back; mixed line endings are preserved byte-for-byte.
- **Grep case-sensitivity default flipped**: `case_sensitive` now defaults to `true` (pass `false` for case-insensitive).
- **Tool descriptions contract rewrite**: Glob/Read/Grep/Edit/Write/Bash tool descriptions rewritten to match actual behaviors (1-based semantics, pagination, output forms, async guidance, mode decision trees).
- **Docs sync**: README/README-zh, user-guide (zh/en) and api (zh/en) updated to match code reality — Read index semantics, Grep pagination/defaults, Glob text form, and the Bash command review model.
- **Clippy cleanup**: 38 pre-existing clippy 1.98 lint violations fixed across 15 files (mechanical, zero behavior change).
- **Sort and log-level dropdowns are custom-rendered (post-release follow-up)**: both selects are drawn by the built-in `NeonSelect` component (the native `<select>` stays as the hidden value source), so the popup list follows the page theme instead of the OS-drawn menu.
- **Working-directory display drops the `\\?\` prefix (post-release follow-up)**: the WebUI config dialog strips the Win32 extended-length path prefix for display only — the stored value and API payloads are unchanged, so saving the dialog without edits still reports no change and requires no restart.
- **"Browse" button replaced by a paste hint (post-release follow-up)**: browsers cannot return an absolute path from a folder picker, so the button was removed; the working-directory field now shows a hint to paste a full absolute path.
- **`FileOps` rename resolves relative targets correctly (post-release follow-up)**: a bare target name is now joined to the source file's directory (matching `copy`/`move`), targets containing separators or absolute paths go through the shared resolver, and a missing destination is attributed to the correct side (`Target directory` vs `Source file`).
- **`FileOps` rename no longer overwrites an existing target by default (post-release follow-up)**: rename now defaults to `conflict_resolution="skip"` and reports the same message as `copy`/`move`; pass `overwrite=true` to replace the target.
- **`ExecutePython` sandbox works under a `\\?\` persisted working directory (post-release follow-up)**: the extended-length prefix is stripped before the boundary comparison on both the Rust and embedded-Python sides (a path outside the working directory is still rejected).
- **WebUI tool search supports Chinese and fuzzy matching (post-release follow-up)**: the tools filter now matches Chinese text in tool descriptions (description content is searchable) and supports fuzzy matching — multiple keywords are ANDed and each keyword may also match as a subsequence of a tool name; when nothing matches, the list shows a placeholder hint instead of a blank page.
- **Bash `cwd` relative paths resolve against the server working directory (post-release follow-up)**: relative `cwd` / `working_dir` inputs now resolve against the server working directory (`working_dir`), consistent with every other tool relative path (previously they were absolutized against the process CWD for the containment check, so a relative subdirectory inside the working directory was almost always misreported as out of bounds); the resolved path is also used as the child process's current directory. A `cwd` inside the working directory that does not exist or is not a directory now reports `does not exist` / `is not a directory` respectively (a path outside the working directory still reports the unchanged out-of-bounds message); the rejection mechanism itself is unchanged.

### Behavior Tightening
- **`Write` refuses text writes to office extensions**: Writing text to `.docx`/`.pptx`/`.xlsx`/`.pdf`/`.ipynb` (or passing the removed office parameters) now returns a migration message to the Office tool instead of writing text into an Office file. Note that this also rejects writing plain JSON text to `.ipynb`.
- **`Office` create refuses to overwrite**: `operation="create"` and `create_from_template` fail when the target file already exists (aligned with `Write` mode `new`).
- **No `tools/list_changed` push**: The server no longer declares the `tools.listChanged` capability and does not push `notifications/tools/list_changed` (the stateless transport discards notifications; the 1.8 build did not deliver them either). Clients should re-list tools on demand.
- **Archive extraction errors on truncated or corrupt archives**: truncated or corrupt archives now return an explicit error instead of silently producing a partial output file.
- **Archive extraction writes are atomic (all formats)**: each entry is written to a temporary file in the destination directory and atomically renamed on success — a failed or corrupt extraction never truncates or replaces an existing destination file and leaves no temporary files behind.
- **Archive `append` rejects a wrong password**: when appending to an existing encrypted ZIP, the provided password is verified against the existing entries — a wrong password fails with an explicit error instead of creating an archive whose entries use different passwords.

### Removed
- **MCP transport-mode configuration removed (post-release follow-up)**: the `--mcp-transport` flag and `MCP_TRANSPORT` environment variable, the `config.json` field, the `mcp_transport` field on `GET`/`PUT /api/v1/config`, and the WebUI config form row are all gone — streamable HTTP is the only transport. A `config.json` left by an earlier release that still carries `"mcp_transport"` loads normally (the unknown key is ignored) and the key disappears when the file is rewritten at the next startup; `PUT /api/v1/config` with that key returns 200 with an empty `changes` list. This supersedes the "`--mcp-transport` accepts only `http`" wording recorded earlier in this same section.

### Fixed
- **Bash long output is streamed to disk with bounded memory**: async command output beyond the in-memory limit is streamed to a temporary file while the command runs (64 KiB per stream stays in memory), and the final snapshot is assembled by an atomic rename.
- **Bash no longer stops collecting output at invalid UTF-8**: invalid byte sequences (e.g. CP936 output on Chinese Windows) are decoded as U+FFFD and the rest of the output is kept; previously collection stopped silently at the first invalid byte.
- **Valid write targets with missing parent directories are no longer rejected**: `Write`/`Edit`/`FileOps`/`Archive`/`Office` and other write paths now accept in-tree targets whose parent directories do not exist yet (the directories are created on write); previously such paths could be wrongly rejected as outside the working directory.
- **Startup no longer blocks on the output-snapshot orphan sweep**: the sweep runs in the background, so stale snapshot files no longer delay server startup.
- **WebUI `PUT /api/v1/config` is idempotent for restart-relevant fields**: submitting any restart-relevant field (`mcp_transport`, `mcp_host`, `mcp_port`, `webui_host`, `webui_port`, `log_level`, `working_dir`) with its current value is not reported in `changes` and does not set `restart_required`; `max_concurrency` and `system_prompt` never set `restart_required` (a same-value submit still appears in `changes`).
- **WebUI log stream shows server log events and starts collapsed (post-release follow-up)**: the config panel's log stream now subscribes to server-side log events over SSE (this crate's events at INFO and above, truncated to 512 characters per message) and the panel is collapsed by default.
- **Tool dialogs show Chinese text in the Chinese UI (post-release follow-up)**: the tool info/usage dialog no longer lets the English API description override the built-in Chinese strings; a missing dictionary entry still falls back to the API text.
- **`Edit` applies the operations of one call in input order (post-release follow-up)**: operations used to run concurrently, each against the pre-call snapshot, so several operations on the same file silently lost all but one result while every operation reported success; operations now run strictly in input order and each later operation sees the results of the earlier ones (previews and line-number semantics follow the accumulated view). Cross-file result order is unchanged.
- **`Write` serializes items that target the same file (post-release follow-up)**: items in a single call were written concurrently, so an `append` could be silently truncated away by a concurrent `overwrite` while both reported success; items are now grouped by resolved target path and applied in input order within a group, while different files still run concurrently and the results array keeps input order.
- **Bash passes cmd-family command strings through verbatim (post-release follow-up)**: the command string was escaped for the CRT before being handed to `cmd /C`, so quoted arguments were double-escaped (`echo "hello world"` returned `\"hello world\"`); the cmd family now receives the command string raw so quotes reach `cmd` byte-for-byte, while `powershell`/`pwsh` keep their previous escaping.
- **Bash console output is decoded correctly on Chinese Windows (post-release follow-up)**: GBK (CP936) output from `cmd` and child processes was decoded as U+FFFD replacement characters; console output is now decoded with a strict UTF-8 → GBK → replacement fallback chain (the synchronous output and the async snapshot/stream-capture paths alike). This supersedes the earlier "CP936 output is decoded as U+FFFD" wording; undecodable bytes still fall back to U+FFFD and collection never stops.
- **Bash confirmation prompts name the public tool (post-release follow-up)**: the blacklist and script-execution confirmation messages now say `Bash` instead of the internal `execute_command` name.
- **`Diff`'s `git_diff_file` works when the working directory is not a git repository (post-release follow-up)**: repository discovery now starts from the target file's parent directory (instead of using the server working directory as the cwd) and the relative path is derived with canonical prefix stripping (removing false "outside repository" results caused by `\\?\` prefixes, case and slash-form differences); deployments where `working_dir` sits outside the repository while the target file lives in a repository in a subdirectory can now diff the worktree against HEAD; untracked files still return the explicit error.
- **`Read` sniffs content before rejecting an unknown extension as binary (post-release follow-up)**: text files with an unrecognized extension (no extension, `.dat`, …) used to be rejected as binary in auto mode; the first 8 KiB are now sniffed (NUL bytes, strict UTF-8, control-character ratio) and sniffed text is read normally, while the binary error message now points to both `mode="text"` and `mode="media"`. The forced `mode="text"` path is unchanged.
- **`FileStat` reports sniffed text files as text (post-release follow-up)**: `is_text` uses the same 8 KiB content sniff for unrecognized extensions, so a text file with no extension or a `.dat` extension now reports `is_text: true` with its counts instead of `false` (binary content is still reported as non-text).
- **Office pptx text output no longer lists each shape twice (post-release follow-up)**: the upstream `ppt-rs` `all_text()` counts title/body shapes in both `title`/`body_text` and `shapes`, so every shape text appeared twice in `Office` reads; text is now collected by walking the shapes once, so each paragraph appears exactly once in both the `ppt_text` and `ppt_images` read channels; table rendering is unchanged.
- **`Monitor` `signal` really terminates the process tree on Windows (post-release follow-up)**: `terminate`/`interrupt` used to run `taskkill /T` without `/F`, which cannot stop console processes — the call reported success while the process tree stayed alive; all three signal names now force-terminate the whole tree with `taskkill /T /F`, a failed `taskkill`, a missing process id, or an unknown signal name returns an error instead of a fabricated completion (the failure summary is decoded from the console code page instead of showing mojibake), and the success message only claims the signal was sent and points at `wait` to confirm. The `wait` sentinel exit codes and wording are unchanged.
- **ZIP entries carry the source file's modification time (post-release follow-up)**: `Archive` create/append now stamps each entry (files, directory entries, and appended entries) with the source file's mtime in local time; previously every entry showed the packaging time as a UTC value under a `(local time)` label (off by the timezone offset, identical for all entries). A missing or out-of-range (before 1980 / after 2107) source mtime keeps the previous default timestamp.
- **`NotebookEdit` normalizes cell source lines (post-release follow-up)**: the `write` operation now appends a trailing `\n` to each source line like `add_cell`/`edit_cell` always did, so the same cell renders identically regardless of which operation created it.
- **`WebSearch` no longer presents a failed backend as an empty result set (post-release follow-up)**: a DuckDuckGo response that yields no parseable results and carries neither the `result__a` markup nor a "no results" phrase now adds a warning to `note` (possible anti-bot challenge or network problem; zero results were not confirmed); when the configured provider failed and the DuckDuckGo fallback also returned no results, the warning names the provider failure category.
- **`ppt_images` native extraction no longer reports a phantom empty slide (post-release follow-up)**: the OOXML relationship filter matched `slideMaster`/`slideLayout`/`slideUpdateInfo` and other slide-prefixed relationship types as slides, so every PPTX gained one extra empty `## Slide N+1` section and `slide_count` was one too high; relationship types now match exactly and only `slide<N>.xml` targets count.
- **`Monitor` `signal` on an already-completed command reports its final state (post-release follow-up)**: the command's recorded exit code is read before signalling, and a completed command returns `already completed with <state>; no signal was sent` instead of a stale-PID `taskkill` error (this also removes the tiny risk of terminating an unrelated process that reused the PID).
- **DOCX editing preserves existing image bytes (post-release follow-up)**: every docx edit path (`replace_text`, `format`, `insert`, `replace`, `delete`, `insert_table`, `set_cell`, `insert_image`, block replacement, `merge_documents`, `create_from_template`) used to write the document's existing `word/media/*` parts as zero bytes — and deduplicated distinct images into a single empty part — because the `docx-rs` read model keeps media bytes outside the picture nodes; all docx edits now reach the package through one write step that restores the original bytes before packing, covering the body, headers and footers. Two boundaries are stated as-is: when two parts (e.g. a header and the body) reference different images under the same relationship id, that ambiguous id keeps the previous (empty) part, and images inside footnotes, comments, or text boxes remain outside the upstream collector.
- **DOCX headings are real heading styles now (post-release follow-up)**: generated documents referenced `Heading1..9` styles without registering the style definitions, so headings were bold body text — invisible to Word's navigation pane and TOC, and lost when read back; the style baseline (Heading1..9/Title/Subtitle/Quote/CodeBlock/Hyperlink, with explicit fonts/colours) is now registered, headings round-trip as `#` headings, and `format_type=heading1..6` works.
- **PPTX `replace_text` is lossless and honours `slide_index` (post-release follow-up)**: replacement used to go through `import_pptx` → `save`, which dropped images/charts/notes and reset every slide's layout even for a one-word change; it now rewrites the slide XML in place, preserves the rest of the package, and applies `slide_index` (omitted = all slides — exactly the previous scope), with `preview` reporting per-slide replacement counts.
- **PPTX slide deletion is addressed and validated (post-release follow-up)**: `delete_slide` assumed "slide part number = page index + 1" and rebuilt the affected bookkeeping, which could delete the wrong relationship, leave `presentation.xml` malformed, or produce dangling references — while still reporting success. It now resolves the slide through `p:sldIdLst` + rels, removes the part/rels/Override/`p:sldId` entry and unshared notes in place without renumbering the remaining slides, and validates package consistency before writing (an inconsistent package errors out and writes nothing).
- **PPTX image relationships and slide copying (post-release follow-up)**: `insert_image` wrote `../../media/...` relationship targets that resolved outside the package; targets are now `../media/...` and the page's references are validated before saving. `add_slide` copying a slide (`source_slide_index`) also preserves `TargetMode="External"` relationships (external hyperlinks/images) instead of turning them into missing package parts.
- **`Office` `create` writes real document properties (post-release follow-up)**: generated DOCX/PPTX used to carry `unknown`/`pptx-rs` creators and placeholder or skewed timestamps (docx: 1970-01-01; pptx: a date 17 days off); `created`/`modified` are now set to the generation time and the creator comes from `properties.author` or the environment, never a library name.
- **`Diff` `git_diff_file` runs on the built-in engine (post-release follow-up)**: the mode no longer shells out to `git rev-parse --show-toplevel` / `git show HEAD:<path>`; it discovers the repository from the file's own directory and reads the HEAD blob through the built-in libgit2 engine, so the mode works on a machine with no system git install (on top of the earlier working-directory-independent discovery); the untracked-file error text is unchanged.
- **`Git` anonymous `fetch`/`pull` work (post-release follow-up)**: passing a URL or a local path as `remote` always failed with `'+refs/heads/*' is not a valid refspec` — libgit2 1.9.7 rejects a wildcard fetch refspec without a destination. Anonymous fetch now sends `+HEAD` (the `git fetch <url>` shape, into FETCH_HEAD) and the fetch report/pull target parse FETCH_HEAD as text, so the empty ref name that shape writes no longer trips a panic.
- **`Git` never echoes credentials (post-release follow-up)**: URL userinfo (`https://user:token@host/repo.git`) was interpolated verbatim into anonymous fetch/pull output and could be persisted into an automatically generated merge-commit message; every display path now redacts userinfo (`scheme://[REDACTED]@host`) while local paths and remote names stay readable, and `auth.password` never appears in results, errors or logs.

### Security
- **`disable_allowed_hosts` semantics fixed (fail-closed → fail-open)**: With `disable_allowed_hosts = true` every request used to be rejected (the literal `["*"]` was parsed as an authority and matched nothing). The option now works as intended and accepts any `Host` header. The default path is unchanged: allowed hosts are enforced and forged `Host` headers are still rejected.
- **Bash command review model adjusted**: The command-injection pattern detection chain was removed — shell operators (`;`, `|`, `&`, backticks, command substitution) and redirections no longer trigger confirmation, and commands containing them generally execute directly. Retained as-is: dangerous command blacklist (20 patterns, prefix-anchored with a few pure-substring patterns), script-execution heuristic chain, two-step confirmation, allow-list, env blacklist, and [AUDIT] audit logging. Known boundary stated as-is: a dangerous primitive not in first position (e.g. `echo ok; rm -rf /`) is not blocked by the blacklist; mitigations remain (audit log, Bash disabled by default, WebUI tool toggling).

## [0.4.0] - 2026-05-11

### Added
- **Old format office support**: Read/Edit tools now support legacy .doc, .ppt, and .xls formats via LibreOffice auto-conversion (with native calamine support for .xls)
- **DOCX reading modes**: Three modes — `doc_text` (markdown output with headings/tables/formatting), `doc_with_images` (markdown with inline embedded images), `doc_images` (extracted images only)
- **PPTX slide-to-image mode**: `ppt_images` mode renders slides as PNG/JPG via LibreOffice, returning base64-encoded images as MCP ImageContent for vision model consumption
- **PPTX native image extraction (v0.4.0 update)**: `ppt_images` mode now falls back to pure Rust native extraction when LibreOffice is unavailable. Extracts embedded images from each PPTX slide via ZIP parsing and presents them alongside slide text — each slide first shows all extracted images, followed by text content. Requires no external dependencies.
- **FileStat office document stats**: `FileStat` full mode now returns `document_stats` for office files (DOCX/PPTX/PDF/XLSX) including `document_type`, `page_count`/`slide_count`/`sheet_count`, embedded `image_count`, and `text_char_count`. Enables LLMs to intelligently choose between text and image reading modes.
- **PDF page-to-image mode**: `pdf_images` mode renders each PDF page to PNG/JPG via **pdfium-render v0.9.1** (Chromium's PDF engine). The PDFium DLL/SO is embedded directly into the executable via `include_bytes!` with zstd compression, extracted to a temp directory on first use at runtime. `build.rs` auto-downloads PDFium binaries to `assets/pdfium/` if not present. Zero runtime external dependencies
- **Complex DOCX editing**: New `office_insert`, `office_replace`, `office_delete`, `office_insert_image`, `office_format`, `office_insert_table` modes for structured document manipulation via markdown
- **PDF editing via lopdf**: New `pdf_delete_page`, `pdf_insert_image`, `pdf_insert_text`, `pdf_replace_text` modes using pure Rust lopdf library
- **Markdown-based DOCX/PDF creation**: Write tool supports `office_markdown` parameter to create DOCX with headings/tables/formatting; PDF creation via LibreOffice
- **CSV-based XLSX creation**: Write tool supports `office_csv` parameter for multi-sheet spreadsheet creation
- **New dependencies**: `docx-rs` v0.4, `lopdf` v0.39, `pdfium-render` v0.9.1, `zstd` v0.13, `flate2` v1.0
- **LibreOffice availability detection**: Server detects LibreOffice at startup and reports availability
- **Archive tool AES-256 password encryption**: Added `password` parameter for creating and extracting password-protected ZIP archives
- **Grep tool brief output mode**: New `output_format: "brief"` returns file paths and line numbers only
- **Windows 7 native compatibility (self-contained)**: Removed `oldwin` crate. Replaced with direct integration of **VC-LTL5 v5.3.1** (`assets/vc-ltl/`, CRT replacement) and **YY-Thunks v1.2.1** (`assets/yy-thunks/`, Win8+ API stubs) via `build.rs`. Both are embedded in the repository. Verified by `YY.Depends.Analyzer.exe` targeting `6.1.7600` — zero missing API entries.
- **Windows version-aware `system_info`**: Detects Windows version at runtime using `RtlGetVersion`. On pre-Win10 systems, skips disk/network/temperature collection to avoid compatibility issues.
- **Windows Executable Icon**: Added application icon with rounded-corner transparency.
- **Custom System Prompt**: New `--system-prompt` CLI flag and `MCP_SYSTEM_PROMPT` env var. Configurable via WebUI.
- **Custom Shell Path**: New `shell_path` and `shell_arg` parameters for `Bash` tool.
- **Bilingual CLI Help**: `--help` shows both English and Chinese descriptions.
- **Static resource caching**: Cache headers and ETag support for static assets.
- **Frontend UX**: Filter controls, modal ESC close, and loading states.
- **PDFium asset restructuring**: Moved to `assets/pdfium/` directory. Auto-download supports direct library placement (`.dll`/`.so`/`.dylib`), `.tgz` archive extraction, and automatic download from pdfium-binaries with curl→PowerShell→wget fallback chain. Added **macOS** `libpdfium.dylib` support.
- **PDF merge**: New `pdf_merge` mode in Edit tool for merging multiple PDF files
- **PDF image insertion**: New `pdf_insert_image` mode using lopdf XObject for embedding images into PDF pages
- **PPTX complex editing**: `office_insert`, `office_replace`, `office_delete`, `office_format`, `office_insert_table`, `office_insert_image` modes now support PPTX files via ZIP + XML manipulation
- **WebUI Bearer Token Auth**: New `--webui-token` / `MCP_WEBUI_TOKEN` CLI option. When set, all mutating WebUI endpoints (`POST`, `PUT`, `DELETE`) require `Authorization: Bearer <token>` header
- **SystemInfo TTL Cache**: Added 5-second TTL cache for identical `SystemInfo` parameter calls to reduce resource usage from rapid successive calls

### Changed
- **Markdown-to-DOCX conversion overhaul**: `office_markdown` parameter now supports full inline formatting — bold (`**text**`/`__text__`), italic (`*text*`/`_text_`), bold-italic (`***text***`/`___text___`), strikethrough (`~~text~~`), inline code (`` `code` ``), links `[text](url)`, and escaped characters (`\*`). Block-level support added: fenced code blocks (```), ordered/unordered/task lists with indentation, blockquotes (`>`), horizontal rules (`---`), actual DOCX tables from markdown tables, and block LaTeX (`$$...$$`) rendered as monospace italic paragraphs. LaTeX formulas are NOT rendered as native equations (limitation of docx-rs). Tool descriptions in handler.rs, mod.rs, and schema all updated with supported format documentation.
- **Edit tool markdown parser unified**: `office_insert` and `office_insert_table` modes now use the same full markdown parser, replacing the previous limited (H1/H2 + plain text only) implementation. Shared via `pub(crate) markdown_to_docx_children_full()` and `pub(crate) markdown_table_to_docx_full()` in write.rs.
- **DOCX library migration**: Replaced `docx-rust` with `docx-rs` for superior image extraction, style parsing, and formatting support
- **Read tool redesigned**: Mode system reorganized — `auto`/`text`/`media` for generic files, `doc_text`/`doc_with_images`/`doc_images` for DOC/DOCX, `ppt_text`/`ppt_images` for PPT/PPTX, `pdf_text`/`pdf_images` for PDF
- **Read tool expanded**: New parameters `image_dpi` and `image_format` for slide/page rendering control
- **Edit tool expanded**: Office format detection now includes .doc/.ppt/.xls; new complex editing parameters (`markdown`, `find_text`, `location`, `element_type`, `format_type`, `image_path`, `slide_index`, `page_index`)
- **Write tool expanded**: New `office_markdown` and `office_csv` parameters; PDF file_type support
- **Tool descriptions updated**: Read/Edit/Write descriptions in mod.rs, handler.rs, and WebUI reflect all new capabilities
- **Read tool image modes**: `media`, `pdf_images`, `ppt_images`, and `doc_images` now return base64-encoded image content via MCP `ImageContent` for direct vision model consumption (e.g., llama.cpp) instead of file path metadata
- **Read tool doc_with_images mode**: Images are now embedded inline at their document positions (marked with `{{IMAGE:N}}` markers in text) rather than appended at the end
- **Read tool line_numbers parameter**: Default changed from `true` to `false`
- **All tools parameter descriptions**: Now use `#[schemars(description)]` for complete JSON Schema coverage across all parameter fields
- **Read tool ppt_images mode**: No longer requires LibreOffice. When LibreOffice is unavailable, falls back to pure Rust native extraction (embedded images from PPTX ZIP + slide text via `ppt-rs`). Slides present images first, then text.
- **Read and FileStat tool descriptions**: Updated with detailed mode selection guidance, usage strategies, and office document metadata documentation.
- **FileStat office document support**: Now extracts and returns `document_stats` (document_type, page/slide/sheet count, image count, text character count) for DOCX/PPTX/PDF/XLSX files.
- **Tool Presets overhaul**: Redesigned the 6 presets so each preset now also controls `execute_python` filesystem access state. Server auto-applies the `minimal` preset on startup by default.
- **State optimization**: Optimized `state.rs` with atomic types to reduce lock contention.
- **Frontend performance**: Improved search debouncing and Canvas rendering performance.
- **Build system**: Removed `oldwin`/`oldwin-targets` dependencies. `build.rs` now directly links VC-LTL5 `.lib` files and YY-Thunks `.obj` files with explicit `/NODEFAULTLIB` link order control.
- **Description**: Shortened package description to "Rust Model Context Protocol (MCP) Server".
- **Memory clone reduction**: Replaced multiple `Cursor::new(data.to_vec())` calls with `Cursor::new(data)` in `office_converter.rs` and `read.rs` to reduce unnecessary memory allocations
- **Config persistence in WebUI**: `enable_tool`, `batch_enable_tools`, and `apply_tool_preset` endpoints now synchronize runtime state with `AppConfig` and persist to `config.json` immediately
- **CORS restriction**: CORS origins restricted to `localhost`, `127.0.0.1`, and `::1` only. Removed fallback to `AllowOrigin::any()`

### Fixed
- **PPTX text extraction failure**: Fixed bug where slide text was empty for files using non-standard placeholder types. Switched to low-level `PresentationReader` API which extracts all shape text regardless of placeholder classification
- **Old format incompatibility**: .doc, .ppt files now readable via LibreOffice conversion; .xls files natively supported via calamine
- **DOCX image extraction**: Images embedded in DOCX files can now be extracted to temporary files with dimension/format metadata returned
- **PDF text extraction returns garbled characters**: Switched from `pdf` crate raw byte decoding to `lopdf::Document::extract_text()` which properly handles font encodings, ToUnicode CMaps, and CJK text
- **lopdf benign warnings suppressed**: Set `lopdf` log filter to `error` level to suppress benign Type3 font encoding warnings that cluttered log output
- Fixed broadcast receiver dying on lag, causing tool list change notifications to be lost
- Fixed line ending (\r\n) corruption in edit tool's line_replace, insert, and delete modes
- Fixed dead code in rename auto-rename conflict resolution
- Fixed potential OOM in archive.rs `add_dir_to_zip` and read.rs `offset_chars`
- Fixed enhanced_glob character class parsing that was incorrectly escaping `[]`
- Fixed `process_count` always returning 0 in system_metrics
- Fixed `data_analysis` preset missing Diff and Archive tools
- Fixed web handlers using `String` instead of `ApiError` for error responses
- Fixed XSS vulnerability in WebUI config rendering
- Fixed various `unwrap()` calls that could cause panics
- Fixed race condition in bash sync mode timeout handling
- Fixed temp file symlink attack vector in office_utils
- Fixed HTTP status code not being checked in web_fetch
- Fixed regex recompilation on every call in web_fetch and web_search
- Fixed SSE serialization failures producing silent errors
- **WebUI preset i18n**: Preset buttons now correctly display Chinese names
- **WebUI glassmorphism flickering**: Fixed backdrop-filter animation conflicts when moving mouse over modals
- **Note storage search**: Fixed note search not including tags and category
- **ZIP path traversal**: Fixed path traversal security vulnerability in archive extraction
- **Note content UTF-8 truncation**: Fixed panic when truncating note content at non-UTF-8 boundaries
- **Git diff paths**: Fixed incorrect file paths for git diff in subdirectories
- **Python thread leaks**: Fixed thread leaks during Python code execution
- **Async runtime blocking**: Fixed sync I/O blocking the async runtime in `image_read`, `file_search`, and `diff`
- **Handler task leaks**: Fixed task leaks in MCP handler on client reconnection
- **`set_level` implementation**: Fixed previously empty `set_level` implementation; now properly reloads the log filter
- **Documentation consistency audit**: Fixed multiple inconsistencies between documentation and code across all md files
- **PPTX relationship XML parsing**: Fixed regex requiring attribute order (Target before Type), causing "PPTX contains no slides" error on some files
- **`parse_relationship_targets`**: Rewrote to parse attributes independently regardless of XML attribute order
- **PDF page-to-image DPI**: Fixed hardcoded 2000×2000 pixel render size. Now calculates target dimensions from page width (pt / 72″ × DPI). Passes `image_dpi` parameter through from Read tool.
- **PPTX image format detection**: Replaced file-extension-based MIME guessing with magic-byte detection (`detect_mime_from_bytes`). Non-raster formats (EMF, WMF, SVG embedded in PPTX) are now correctly identified and skipped instead of being sent with wrong MIME types to vision clients.
- **v0.4.0 audit fixes**:
  - Fixed missing `#[cfg(not(windows))]` stub in `windows_version.rs` causing compilation failure on Linux/macOS
  - Fixed WebP VP8L image dimension detection using wrong byte offsets
  - Fixed blocking `std::fs::read_dir` calls in handler.rs async context
  - Fixed hardcoded WebUI URL in MCP initialize instructions
  - Fixed TOCTOU race between tool enable check and concurrency permit acquisition
  - Unified tool descriptions between handler.rs and tools/mod.rs (11 inconsistencies)
  - Fixed `system_admin` preset being identical to `coding` preset
  - Removed dead `HttpRequest` reference from default_disable_tools
  - Fixed semaphore reduction silently failing under high load
  - Fixed `pdf_replace_text` ignoring `page_index` parameter
  - Fixed `edit_docx_insert` ignoring `find_text` and `location` parameters
  - Removed duplicate `read_docx` call in `edit_docx_insert`
  - Fixed N× temp file writes in PPTX text extraction
  - Added response size limit to `WebFetch` (50MB)
  - Wrapped blocking sysinfo calls in `spawn_blocking`
  - Fixed blocking I/O while holding config write lock in update_config
  - Added old format guard in `extract_text_from_bytes`
  - Fixed WebUI concurrency HUD always resetting to 0
  - Fixed WebUI terminal DOM memory leak
  - Fixed heading format occurrence tracking in `apply_format_to_docx`
  - Fixed PPTX shape double-replacement in `edit_pptx_string`
  - Fixed `shell_arg` validation in `resolve_shell`
  - Fixed `std::sync::Mutex` blocking in async context
  - Switched WebUI data loading from `Promise.all` to `Promise.allSettled`
  - Removed unused `chart.min.js` (200KB dead code)
  - **WebUI config panel refresh**: Fixed sidebar not auto-refreshing after saving config (re-fetch /api/config + renderConfig on success)
  - **WebUI restart confirmation modal**: Fixed restart modal not appearing correctly after saveConfig with restart_required (removed setTimeout delay, synchronous call)
  - **WebUI button hover delay**: Fixed slow hover response on tool enable/disable buttons (CSS transition from `all 0.3s` to specific properties at `0.15s`)
  - **DOCX horizontal rule rendering**: Fixed markdown `---` writing as textbox instead of horizontal line in Word (added non-breaking space run, extended HR pattern matching: `----`, `* * * *`, etc.)
  - **DOCX inline $ false capture**: Fixed `$100`, `$variable` being incorrectly captured as LaTeX formulas (requires matching closing $, content must not start with digit)
  - **DOCX numbered list reading direction**: Fixed numbered lists always rendering as unordered lists when reading DOCX (uses numbering property level for numbered output)
  - **DOCX Section break read-back**: Fixed Section elements being completely ignored when reading DOCX (outputs `---` separator marker)
  - **DOCX horizontal rule roundtrip**: Fixed written HR paragraphs not converting back to `---` when reading (detects borders + empty content)
  - **DOCX blockquote roundtrip**: Fixed written blockquotes not outputting `> ` prefix when reading back (detects indent.start >= 720)
  - **DOCX nested blockquotes**: Fixed `> > nested` losing inner quote level (added count_blockquote_nesting function for multi-level support)
  - **DOCX Setext headings**: Added Setext-style heading support (H1: `===` underline, H2: `---` underline)
  - **DOCX tool description sync**: Updated Write tool descriptions in handler.rs, mod.rs, write.rs schema, and WebUI to list supported/unsupported markdown formats and clarify PDF uses LibreOffice independently
- **DOCX horizontal rule `---` borders**: Fixed root cause — `ParagraphBorders::default()` added all 4 borders creating textbox appearance; now uses `ParagraphBorders::with_empty()` with only bottom border for true horizontal line
- **Old format editing rejection**: Editing .doc/.ppt/.xls files now returns a clear error message instead of crashing; these binary formats require LibreOffice conversion first
- **PDF replace text page ID**: Fixed `pdf_replace_text` using naive `page_index+1` instead of actual page object ID from `doc.get_pages()`
- **PDF delete page bounds check**: Added bounds checking and proper page key lookup for `pdf_delete_page`
- **PDF insert text escaping**: Fixed `pdf_insert_text` not escaping backslashes, newlines, and carriage returns in PDF content streams
- **DOCX insert image path validation**: Added image format extension validation to prevent arbitrary file reads
- **DOCX image MIME detection**: Replaced extension-based MIME guessing with magic-byte detection for DOCX image extraction (matching PPTX fix)
- **Read tool offset_chars line number**: Fixed off-by-one error when prefix ends with newline
- **Read tool offset_chars truncation hint**: Fixed mixing character and byte offsets for non-ASCII text
- **Read tool blocking I/O**: Wrapped all synchronous office conversion/extraction calls in `spawn_blocking` to prevent async runtime blocking
- **Read tool highlight_line index**: Fixed inconsistency between 0-indexed documentation and 1-indexed code; now consistently 0-indexed
- **FileStat exist mode path traversal**: Added `resolve_path` security check in exist mode
- **Semaphore permit leak prevention**: Added `CallGuard` with `Drop` impl to ensure `record_call_end` is called even on future cancellation
- **Semaphore deficit race condition**: Replaced racy load-then-store with `compare_exchange_weak` for atomic deficit claiming
- **Clipboard image output**: Fixed `read_image` outputting raw RGBA bytes; now converts to PNG format before base64 encoding
- **Glob pattern matching**: Fixed `glob_match` in `file_utils` using `.*` (crosses directory separators) instead of `[^/]*`
- **CSV parser RFC 4180**: Replaced naive comma-split with proper RFC 4180 parser that handles quoted fields and embedded commas
- **Horizontal rule validation**: Fixed `is_horizontal_rule` rejecting valid spaced HR variants like `--- ---`
- **Setext heading priority**: Moved setext heading check before HR check so `---` after text creates H2 instead of being treated as HR
- **DOCX insert preview message**: Preview now reflects actual insertion location instead of always saying "at end"
- **DOCX format apply single pass**: Restructured `apply_format_to_docx` to single-pass iteration for heading formats
- **DOCX find_text table search**: `find_text` search now checks Table children in addition to Paragraph children
- **String replace line tracking**: Fixed line number tracking when `old_string` contains newlines
- **XLSX replace warning**: Added warning about formula/formatting loss during XLSX string replace
- **PPTX replace count**: Fixed counting elements instead of actual string occurrences
- **PPTX DPI documentation**: Added comment noting DPI parameter limitation with LibreOffice
- **PPTX text extraction performance**: Fixed O(n²) re-parsing; now opens PPTX once per extraction
- **PDF read error encoding**: Fixed double-encoded JSON error in `read_pdf_images`
- **Image format validation**: Added `image_format` parameter validation (only png/jpg supported)
- **DOCX image marker regex**: Cached with `OnceLock` to avoid recompilation per call
- **File ops rename overwrite**: Fixed rename operation ignoring overwrite flag when target exists
- **File ops delete directories**: Added directory deletion support with `remove_dir_all`
- **File ops concurrent ops warning**: Added documentation about concurrent operation limitations
- **Glob sort order recursive**: Fixed `sort_order: "desc"` being ignored in recursive/tree mode
- **Glob time filter**: Files with unknown modification time now correctly fail time filters
- **Notebook edit blocking I/O**: Wrapped synchronous file operations in `spawn_blocking`
- **System info empty sections**: Empty `sections: []` now means no sections instead of all sections
- **System info process list optimization**: Changed `RefreshKind::everything()` to `RefreshKind::nothing().with_processes(...)` to avoid redundant data refresh
- **Archive blocking I/O**: Wrapped all archive operations in `spawn_blocking`
- **Archive ZIP path separators**: Fixed Windows backslash path separators in ZIP entries
- **Old format detection**: Added `Xls` to `is_old_format()` function
- **PDF filter decode order**: Fixed `DCTDecode` break skipping prior filters; now returns data after all preceding filters are decoded
- **SSRF DNS resolution check**: Added DNS resolution check for domain hosts to detect private IP resolution
- **IPv4-compatible IPv6 bypass**: Added check for IPv4-compatible addresses (`::x.x.x.x`) in SSRF protection
- **Is text file default**: Changed default for extensionless files from `true` (text) to `false` (binary) for safety
- **Monitor missing command**: Fixed returning fake exit code -2 for missing commands; now returns proper error
- **Web search snippet alignment**: Fixed title/snippet index misalignment in DuckDuckGo HTML parser
- **Unclosed markdown delimiters**: Fixed `~~`, `**`, `***`, `__`, `___` potentially skipping past string end when unclosed
- **Ordered list empty number**: Added `dot_pos > 0` check to prevent `.hello` being parsed as empty-numbered list
- **Ask user minimum timeout**: Added `.max(5)` minimum timeout validation
- **Grep max_results validation**: Added `.max(1)` to prevent `max_results: 0` producing empty results
- **Grep symlink detection**: Added symlink detection via `symlink_metadata` before recursing
- **Image dimensions read optimization**: `get_image_dimensions` now reads only first 128 bytes instead of entire file
- **PDFium extraction TOCTOU**: Write to temp file then rename atomically to prevent race conditions
- **Line number display**: Changed from 0-indexed to 1-indexed display for user readability
- **Path traversal vulnerability**: Fixed `ensure_path_within_working_dir` directory traversal bug by performing path normalization before validation
- **Temp image directory leak**: Fixed temporary image directories never being cleaned up in `read.rs` by switching to `tempfile::TempDir` for RAII automatic cleanup
- **LibreOffice timeout**: Fixed LibreOffice calls having no timeout in `office_converter.rs` by adding a 120-second timeout with process kill on expiry
- **Office large file OOM protection**: Added `MAX_READ_FILE_SIZE = 100MB` pre-check in `read.rs` to prevent out-of-memory when reading large Office files
- **DOCX format usize underflow**: Fixed `occurrence=0` causing usize underflow panic in `edit.rs` DOCX formatting
- **PDF page operation order**: Fixed PDF page delete/insert/replace relying on HashMap iteration order by collecting and sorting keys first
- **Python sandbox bypasses**: Fixed `os.open` bypass and symlink escape in `execute_python.rs` sandbox by resolving paths with `os.path.realpath` before prefix validation
- **LaTeX parsing errors**: Fixed single-line `$$...$$` LaTeX being incorrectly parsed (losing formula and swallowing subsequent content) and multi-line `$$...$$` index double-increment in `write.rs`
- **PDF duplicate parsing eliminated**: Added `extract_pdf_text_with_stats` in `office_utils.rs` to avoid parsing PDF twice when both text and stats are needed
- **Table data row filtering**: Fixed table data rows being incorrectly filtered out when containing `|` in `write.rs`
- **Indented task list support**: Fixed indented task lists not being recognized; now supports leading spaces in `write.rs`
- **Inline LaTeX number restriction**: Fixed inline `$latex$` incorrectly rejecting formulas starting with a digit in `write.rs`
- **Image alt text loss**: Fixed `![alt]` without URL losing its alt text in `write.rs`
- **Office multi-file silent ignore**: Fixed Office file creation silently ignoring multiple file inputs; now returns a clear error in `write.rs`
- **Office file size limit**: Fixed Office file content not being subject to `MAX_FILE_SIZE` limit in `write.rs`
- **DOCX unknown image format warning**: Fixed DOCX unknown-format images being silently skipped; now logs `tracing::warn!` in `office_utils.rs`
- **PDFium integrity check**: Upgraded PDFium library file integrity verification from size comparison to SHA256 hash check in `office_converter.rs`
- **Patch mode newline preservation**: Fixed Patch mode forcing `\n` when rebuilding files; now detects and preserves the original newline style in `edit.rs`
- **DOCX track changes**: Fixed DOCX revision marks (Track Changes) not being handled; now skips `ParagraphChild::Delete` to prevent deleted text from appearing in output in `office_utils.rs`
- **PPTX relationship XML fragility**: Fixed PPTX relationship XML regex being too strict; now supports single-quoted attribute values in `office_converter.rs`
- **Inline parser stack overflow**: Added recursion depth limit (`MAX_INLINE_DEPTH = 50`) to `parse_inline_spans` in `write.rs` to prevent DoS via stack overflow
- **New mode TOCTOU race**: Fixed TOCTOU race condition in `new` write mode by using `OpenOptions::create_new(true)` for atomic file creation in `write.rs`
- **Bash confirmation hash**: Fixed dangerous command secondary confirmation not including `shell_path`/`shell_arg` in the pending hash calculation in `bash.rs`
- **Async zombie processes**: Fixed asynchronous Bash commands potentially becoming zombie processes by adding `kill_on_drop(true)` in `bash.rs`
- **Grep Office file size limit**: Fixed single-file Office document searches not applying file size limits in `grep.rs`
- **ZIP creation memory usage**: Fixed ZIP creation reading entire source files into memory; now uses an 8KB buffered loop in `archive.rs`
- **Read tool TODO cleanup**: Removed `TODO` comment in `read.rs` regarding PPTX native extraction DPI limitation; replaced with descriptive note
- **Read tool missing size limits**: Added missing `check_file_size` pre-checks to `read_media_mode` (image files) and `read_docx_images_mode` to prevent OOM on oversized inputs
- **Read tool batch limit**: Added `MAX_BATCH_FILES = 10` limit to batch `paths` mode to prevent resource exhaustion from unbounded concurrent reads
- **Read tool duplicate constant**: Replaced local `MAX_READ_SIZE` in `offset_chars` path with the global `MAX_READ_FILE_SIZE` constant for consistency
- **Write tool inline LaTeX digit fix**: Enforced the documented restriction that inline `$...$` formulas cannot start with a digit (e.g., `$100` is no longer captured as LaTeX)
- **Write tool DocumentChild handling**: Replaced catch-all `_ => {}` in `create_docx_from_markdown` with explicit handling for all `DocumentChild` variants; unsupported variants now log a `tracing::warn!` instead of being silently dropped
- **Write tool Setext heading ambiguity**: Fixed consecutive `---\n---` lines being misinterpreted as a Setext H2 heading; Setext detection now excludes lines that consist solely of horizontal-rule characters
- **Edit tool table panic prevention**: Replaced irrefutable `let` patterns for `TableChild::TableRow` and `TableRowChild::TableCell` with safe `if let` matches in `replace_table_text` and `collect_table_text`
- **Edit tool async blocking**: Wrapped all synchronous office/PDF editing operations (`edit_complex_format` and `edit_office_string`) in `spawn_blocking` to prevent blocking the async runtime
- **Edit tool DOCX image path security**: Added `ensure_path_within_working_dir` validation for `image_path` in `edit_docx_insert_image` to prevent arbitrary file reads outside the working directory
- **Edit tool PPTX image path security**: Added `ensure_path_within_working_dir` validation for `image_path` in `edit_pptx_insert_image` to prevent arbitrary file reads outside the working directory
- **Edit tool inserted_lines fix**: `edit_docx_insert` now correctly returns `inserted_lines: Some(new_children.len())` instead of `None`
- **Edit tool format occurrence fix**: `apply_format_to_paragraph` now respects the `occurrence` parameter; formatting is only applied up to the requested occurrence count within a paragraph
- **Edit tool PPTX title count fix**: `edit_pptx_string` now counts actual title replacements with `.matches(old_str).count()` instead of unconditionally incrementing by 1
- **Diff format overhaul**: Renamed legacy `unified` to `inline_unified`. Implemented true unified diff with standard `@@ -start,count +start,count @@` hunks as the new default `unified` format
- **Read tool batch errors**: Batch read errors now return structured partial failures (`ReadResult` JSON) instead of raw error strings
- **Read tool `offset_chars`**: Normalizes `\r\n` and `\r` to `\n` before computing offsets, preventing off-by-one errors on Windows-style line endings
- **Write tool tab indent**: Added `visual_indent()` helper treating tab as 4 spaces for consistent list nesting in DOCX output
- **Write tool CSV newlines**: Replaced naive comma-split with proper parser that handles quoted fields containing newlines
- **FileOps rename TOCTOU**: Rename and move actions now attempt directly first, then reactively remove and retry on `AlreadyExists` when overwrite is enabled
- **Glob brief mode**: Prevented unconditional text file info reads in brief mode
- **Bash `cwd`/`working_dir` override**: Added `[AUDIT]` warning log when both parameters are provided
- **Python timeout**: Removed `sys.settrace`-based timeout injection. Rust watchdog thread is now the sole timeout enforcer
- **Python compilation errors**: Reposed exposed `{:?}` compilation diagnostics with generic user-facing messages; full details logged server-side
- **Python auto-evaluation**: Last line is only auto-wrapped in `__result` if it compiles as a valid expression (statements like `import os` no longer produce confusing errors)
- **Task limits**: Added max 200 characters for title and 5000 for description
- **Async command signaling**: `send_signal` now runs in `spawn_blocking` and targets the entire process group (`-pid` on Unix, `taskkill /T` on Windows)
- **Web fetch attribute parsing**: Fixed `extract_attr` partial match bug preventing prefix attributes like `data-href` from matching `href`
- **Web search retry**: Added 3-attempt retry loop with exponential backoff for transient HTTP failures
- **Archive error context**: Replaced bare error strings with descriptive messages including file path and operation
- **Archive date format**: `archive list` now formats `last_modified` as ISO-8601
- **PDF rendering cap**: PDF page-to-image rendering capped at 8192×8192 pixels
- **Graceful shutdown**: Improved `tokio::select!` bias, handle reuse, and explicit MCP task shutdown wait
- **`system_prompt` unified storage**: Unified `system_prompt` into `AppConfig` as single source of truth; removed duplicate from `ServerState`
- **Preset signal**: `apply_preset` only broadcasts `ToolListChangedSignal` when tools were actually toggled
- **`base_instructions` caching**: `McpHandler` caches `base_instructions` string to avoid allocating on every initialization
- **`set_level` fix**: Removed unreachable match arm and `.parse().unwrap()` on static log directive
- **`mcp_host` IP parsing**: Replaced string comparison to `"0.0.0.0"` with proper `IpAddr` parsing to correctly handle IPv6 `::` and other unspecified addresses

### Architecture & Refactoring
- **Configuration system overhaul** (Phase 2): Loading priority changed to `CLI > config.json > env > default`. `AppConfig::validate()` enforces preset/transport/log_level/allow_dangerous_commands/working_dir validity at startup. Version string now uses `env!("CARGO_PKG_VERSION")` instead of hardcoded value.
- **Tool metadata single source of truth** (Phase 2): `TOOLS` constant array in `tools/mod.rs` serves as the sole source for tool names, descriptions, and danger flags. `handler.rs` `list_tools` overrides descriptions from `TOOLS` at runtime; `presets.rs` references `TOOL_NAME_*` constants instead of hardcoded strings.
- **Code deduplication** (Phase 2): Extracted `tool_err!` macro, shared `reqwest::Client` in `http_utils.rs`, `CommandRunner` in `async_command.rs`, `html_utils.rs`, `TempImageDir` to `utils/temp.rs`, and `markdown_to_docx.rs` from `write.rs`.
- **ServerState encapsulation** (Phase 3): All fields privatized; external access goes through methods (`get_working_dir`, `get_webui_token`, `is_tool_enabled`, `update_config`, `save_config`, etc.). `pending_commands` migrated from `RwLock<HashMap>` to `DashMap`. `permit_deficit` logic deduplicated into shared helper.
- **edit.rs modularization** (Phase 3): The 4300+ line `edit.rs` was split into `edit/{mod,text,pdf,pptx,docx}.rs` without changing function signatures or behavior.
- **Office module refactoring** (Phase 3): `office_converter.rs`/`office_utils.rs` reorganized into `office_format.rs`, `office_extract.rs` (pure Rust), `office_render.rs` (external tool dependent), and `office_stats.rs`.
- **Graceful shutdown** (Phase 3): Cross-platform signal handling added for Unix `SIGTERM` and Windows `CTRL_CLOSE_EVENT`/`CTRL_SHUTDOWN_EVENT`. Shutdown cancels WebUI/MCP tokens, waits up to 5 seconds, then aborts remaining tasks.
- **Task system update** (Phase 4): `task_update` signature refactored from 7 individual `Option` parameters to a `TaskUpdateRequest` struct. `Task` extended with `due_date` and `assignee` fields.
- **Grep performance** (Phase 5): Replaced O(n²) case-insensitive matching with pre-compiled `(?i)` regex, removed `line_matches_case_insensitive`.
- **Stable hashing** (Phase 5): `hash_command` switched from `DefaultHasher` to SHA-256 for cross-platform/process consistency.
- **API versioning** (Phase 5): All handlers mounted under `/api/v1/` with `/api/` retained as backward-compatibility layer. `GET /api/status` marked deprecated in favor of `/api/v1/tools`.
- **RequireAuth improvements** (Phase 5): Bearer prefix detection is now case-insensitive (`bearer`/`BEARER`/`Bearer`). 401 responses distinguish "Missing header", "Format error", and "Invalid token".
- **Build system enhancements** (Phase 5): `build.rs` added native Rust `.tgz` extraction fallback (`flate2` + `tar`), SHA256 checksum verification for PDFium downloads, ARM64 support (`aarch64-apple-darwin`, `aarch64-unknown-linux-gnu`), exponential backoff retry (3 attempts), and zstd compression level reduced from 22 to 17.

### Removed
- **HttpRequest tool**: Deprecated as feature-incomplete; WebFetch covers web content fetching. Removed from mod.rs, handler.rs, presets.rs, and all presets. Tool count reduced from 22 to 21.
- **`oldwin` crate**: Replaced by direct VC-LTL5 + YY-Thunks integration in `build.rs`.
- **`chart.min.js`**: Removed unused 200KB Chart.js library. The WebUI chart is rendered via native Canvas API.
- **`.cargo/config.toml` `/FORCE:MULTIPLE` flag**: No longer needed after removing `oldwin`.

### Security
- NotebookEdit write operations now enforce working directory sandbox
- **WebUI Bearer Token Auth**: Mutating WebUI endpoints require `Authorization: Bearer <token>` when `--webui-token` is configured
- **CORS Restriction**: CORS origins restricted to `localhost`, `127.0.0.1`, and `::1` only; removed `AllowOrigin::any()` fallback
- **Archive ZIP Bomb Protection**: Extraction enforces max total size (1 GB), max entry size (100 MB), max entries (10,000), and max compression ratio (100×)
- **Archive Symlink Skip**: Symlinks in ZIP entries are skipped during extraction and creation with warning logs
- **Web Fetch SSRF**: DNS rebinding protection via pinned resolved IPs; one-off `reqwest::Client` per validated public IP
- **Web Search Redirects**: Disabled automatic HTTP redirects
- **Python Sandbox Network Access**: Documented that Python sandbox mode does not restrict network access (`socket`/`urllib`/`http`/`ftplib`/`ssl` remain available)
- **Python Timeout Thread Leak**: Documented that `ExecutePython` does not terminate the underlying RustPython thread on timeout (resource accumulation risk)

## [0.3.0] - 2026-05-05

### Added
- **New tool `execute_python`**: Execute Python code in a RustPython interpreter with local filesystem access. Supports stdout/stderr capture, timeout control (1-30s), automatic last-line expression evaluation, and `__working_dir` injection. Filesystem access is disabled by default (sandboxed); the tool itself is safe and enabled by default.
- **Full Python standard library support**: Enabled `host_env` and `ssl-rustls` features in `rustpython-stdlib`, making network modules (`socket`, `urllib`, `http`, `ssl`) available in both sandbox and filesystem modes.
- **Embedded HTTP helper**: `urllib`-based HTTP requests now work inside the Python interpreter without external dependencies.
- **4 New Tools** (total 25):
  - `clipboard`: Cross-platform clipboard operations (`read_text`, `write_text`, `read_image`, `clear`) via `arboard`
  - `archive`: ZIP archive operations (`create`, `extract`, `list`, `append`) with configurable compression level via `zip`
  - `diff`: Advanced diff tool with 4 modes (`compare_text`, `compare_files`, `directory_diff`, `git_diff_file`) and 4 output formats (`unified`, `side_by_side`, `summary`, `inline`) via `similar`
  - `note_storage`: In-memory temporary scratchpad for AI short-term memory with auto-expiry after 30 minutes of inactivity. Supports `create`, `list`, `read`, `update`, `delete`, `append`, `search`
- **Tool Presets**: 6 predefined tool configurations (`minimal`, `coding`, `document`, `data_analysis`, `system_admin`, `full_power`) for one-click tool enablement
  - New REST APIs: `GET /api/tool-presets`, `GET /api/tool-presets/current`, `POST /api/tool-presets/apply/{name}`
  - Preset UI in WebUI sidebar with active preset indicator
- **Batch Tool Enable**: `POST /api/tools/batch-enable` to enable/disable multiple tools at once
  - WebUI sidebar buttons for "Enable All" and "Disable All"
- **In-Memory Notes System**: Temporary note storage integrated into `ServerState` with 30-minute auto-cleanup
- New dependencies: `arboard = "3.6"`, `zip = "8.6"`, `similar = "3.1"`

### Security
- `execute_python` runs in sandbox mode by default (filesystem access disabled). It is classified as a safe tool and enabled by default. Filesystem access can be enabled with caution via WebUI.
- **Python sandbox hardening**: Replaced module blacklist approach with filesystem-function interception. The `os` module is kept available so network stdlib modules (`socket`, `urllib`, `http`) can function, but all `os` filesystem functions (`open`, `listdir`, `mkdir`, `remove`, `rename`, `stat`, `walk`, etc.) are blocked in sandbox mode. `subprocess` and `ctypes` remain blocked as a security baseline. When filesystem access is enabled, both `open()` and `os` filesystem functions are restricted to the working directory.
- **HTTP SSRF protection**: Added IPv4-mapped IPv6 address blocking (`::ffff:127.0.0.1`), disabled automatic redirects, and configured connection timeouts and pool limits for the global HTTP client.
- **Command execution safety**: Timeout now kills the child process via `Child::kill()` instead of just cancelling the wait. Added command length limit (10,000 characters). Added newline (`\n`, `\r`) injection detection and backslash escape handling in quote parsing.
- **File operation hardening**: Rename operations now validate target paths with `ensure_path_within_working_dir`. Move operations fallback to copy+delete on cross-device errors. Removed TOCTOU race conditions by relying on kernel error handling instead of pre-flight `exists()` checks.
- **Hash streaming**: Large file hashing now uses 8KB chunked reads instead of loading entire files into memory, preventing OOM on multi-gigabyte files.
- **File size limits**: Added 100MB content limit for `file_write` and 50MB limit for `image_read`.
- **Sensitive data filtering**: `env_get` now blacklists variables containing `SECRET`, `PASSWORD`, `TOKEN`, or `KEY`.
- `archive` tool validates all paths against `working_dir` using `ensure_path_within_working_dir`
- `diff` tool's `compare_files` and `directory_diff` modes are restricted to `working_dir`
- `note_storage` data is purely ephemeral (memory-only) and automatically cleared after 30 minutes of inactivity

### Fixed
- **Crash fixes**: Fixed UTF-8 truncation panics in `json_query`, `file_read` (highlight_line), `http_request`, and `execute_command` by using `char_indices()` safe boundary detection.
- **Calculator correctness**: Rejects trailing tokens (e.g., `(1+2))`), fixes unary operator chains (`+-5`), and adds error for negative-base non-integer powers.
- **file_read offset_chars**: Continuation hint now correctly reports character offsets instead of mixing byte lengths.
- **file_search performance**: Regex is compiled once per search instead of per-file; `max_results` is enforced during traversal to avoid reading unnecessary files.
- **file_edit CRLF handling**: Line replace, insert, and delete modes now preserve Windows `\r\n` line endings.
- **Broken symlink detection**: `file_stat` and `path_exists` now correctly report broken symlinks as existing using `symlink_metadata()`.
- **git_ops path handling**: Windows UNC prefix (`\\?\`) is stripped from `GIT_WORK_TREE` and `GIT_DIR` environment variables so git recognizes repository paths.
- **Web API errors**: REST endpoints now return proper HTTP status codes — 404 for missing tools, 400 for invalid config parameters, 500 for internal errors — instead of always returning 500.
- **Web static files**: Unknown `/api/*` routes now return proper 404 instead of falling back to SPA `index.html`.

### Changed
- `md5` dependency replaced with `md-5` (RustCrypto) to support streaming hash computation.
- `datetime` now uses the system local timezone instead of hardcoded China/Beijing UTC+8.
- `system_info` now reports `available_memory()` instead of `free_memory()` for more accurate memory usage metrics.
- `process_list` memory units corrected from KB to MB.
- `dir_list` sort by `size`/`modified` now uses pre-cached metadata to avoid repeated stat syscalls.
- Default `working_dir` `"."` is now automatically resolved to the actual current working directory at startup.
- `default_disable_tools` now includes `archive`.
- Updated tool descriptions for improved clarity and consistency.
- `execute_python` description in `list_tools()` no longer overridden; full detailed module description is preserved.

## [0.2.0] - 2026-04-22

### Added
- **About dialog in WebUI**: New "About" button and modal displaying software version, description, authors, and GitHub repository link
- **REST API**: New `GET /api/version` endpoint returning server version metadata
- **file_edit** tool: Precise in-file string replacement with `old_string`/`new_string`/`occurrence` parameters
- **base64_codec** tool: Merged `base64_encode` and `base64_decode` into a single tool with `operation` parameter
- **dir_list** enhancements: `pattern` (glob filter), `brief` mode, `sort_by`, default `max_depth` increased from 1 to 2
- **file_read** enhancements: Default `end_line` increased from 100 to 500; added `offset_chars`, `max_chars` (default 15000), and `line_numbers`
- **file_search** enhancements: Now returns content snippets with surrounding context lines instead of bare line numbers; added `file_pattern`, `use_regex`, `max_results`, `context_lines`, `brief`; search depth increased from 3 to 5; skips blacklisted directories
- **http_request** enhancements: Added `extract_json_path` (JSON Pointer), `include_response_headers`, `max_response_chars`
- **image_read** enhancements: Added `mode` parameter (`"full"` vs `"metadata"`) to avoid huge base64 transfers
- **System Metrics**: New `sysinfo`-based module for real-time CPU, memory, and load monitoring
- **REST API**: New `GET /api/system-metrics` endpoint returning live system resource usage
- **WebUI Overhaul**: Complete redesign into "Cyberpunk AI Command Center" theme with glassmorphism HUD, animated grid/particle background, terminal log panel, and 3D card tilt effects
- Directory blacklist in search operations: skips `.git`, `target`, `node_modules`, `__pycache__`, etc.
- Windows 7 cross-compilation instructions in README
- `--allowed-hosts` and `--disable-allowed-hosts` CLI options for DNS rebinding protection control
- Auto-detection of network interface IPs when `--mcp-host 0.0.0.0` is used

### Fixed
- **dir_list** `sort_entries` with `flatten=true` now correctly resolves relative paths when sorting by `size` or `modified`
- **image_read** `full` mode now returns standard MCP `ImageContent` (`type: "image"`) plus human-readable `TextContent` metadata, enabling vision-model clients (e.g., llama.cpp) to route images through their encoder instead of treating base64 as raw text tokens

### Changed
- Upgraded `rmcp` from 1.3.0 to 1.5.0 (with `allowed_hosts` DNS rebinding protection configured)
- Upgraded `reqwest` from 0.12 to 0.13
- Upgraded `schemars` from 1.0 to 1.1
- Default enabled tools: now 10 (`calculator`, `dir_list`, `file_read`, `file_search`, `image_read`, `file_stat`, `path_exists`, `json_query`, `git_ops`, `env_get`)

### Removed
- Standalone `base64_encode` and `base64_decode` tools (replaced by unified `base64_codec`)

## [0.1.0] - 2026-03-15

### Added
- Initial release of Rust MCP Server
- 18 built-in tools for file operations, system info, HTTP requests, and more
- WebUI control panel with real-time updates
- Multi-transport support (SSE and HTTP)
- Dangerous command blacklist with configurable IDs (20 commands)
- Command injection detection
- Two-step confirmation for dangerous operations
- Working directory restriction for file operations
- Audit logging for all command executions
- Internationalization support (English and Chinese)
- Comprehensive documentation

### Security
- Working directory restriction for all file operations
- Dangerous command blacklist (20 command patterns)
- Command injection pattern detection
- Two-step confirmation for suspicious commands
- Automatic pending command cleanup (5-minute timeout)

---

中文版本请查看 [CHANGELOG-zh.md](CHANGELOG-zh.md)
