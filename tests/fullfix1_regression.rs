//! RUN-1 fullfix regression suite.
//!
//! Every test reproduces a defect reported by the 2026-09-13 full-machine test
//! run (shared/research/fulltest-{a-write,b-search,g-archive-web}-20260913.md)
//! at the tool boundary, and is named after the report's defect id.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rust_mcp_server::mcp::tools::archive::{archive, ArchiveParams};
use rust_mcp_server::mcp::tools::diff::{diff, DiffParams};
use rust_mcp_server::mcp::tools::glob::{dir_list, GlobParams};
use rust_mcp_server::mcp::tools::grep::{file_search, GrepParams};
use rust_mcp_server::mcp::tools::read::{file_read, ReadItem, ReadParams};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text())
        .map(|t| t.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

fn json_of(result: &CallToolResult) -> serde_json::Value {
    let text = text_of(result);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("not JSON: {e}\n{text}"))
}

/// 2020-01-01T00:00:00Z plus `days` whole days.
fn jan_2020(days: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800 + days * 86_400)
}

fn set_mtime(path: &Path, time: SystemTime) {
    let file = fs::File::options()
        .write(true)
        .open(path)
        .unwrap_or_else(|e| panic!("open {} to set mtime: {e}", path.display()));
    file.set_modified(time).expect("set mtime");
}

fn glob_params(path: &Path) -> GlobParams {
    GlobParams {
        path: path.to_string_lossy().to_string(),
        max_depth: Some(2),
        include_hidden: Some(false),
        pattern: None,
        brief: Some(true),
        sort_by: None,
        flatten: Some(true),
        patterns: None,
        use_regex: None,
        exclude_patterns: None,
        case_sensitive: Some(true),
        min_depth: None,
        file_types: None,
        min_size: None,
        max_size: None,
        modified_after: None,
        modified_before: None,
        follow_symlinks: None,
        sort_order: None,
        max_entries: None,
        offset: None,
        recurse_unmatched_dirs: None,
        output_format: Some("json".to_string()),
    }
}

fn glob_names(value: &serde_json::Value) -> Vec<String> {
    value["entries"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|e| e["name"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn make_page_fixture(dir: &Path) {
    for i in 1..=12 {
        fs::write(dir.join(format!("p{i:02}.txt")), format!("file {i}")).unwrap();
    }
}

fn grep_params(path: &Path, pattern: &str) -> GrepParams {
    GrepParams {
        path: path.to_string_lossy().to_string(),
        pattern: pattern.to_string(),
        use_regex: None,
        glob: None,
        file_pattern: None,
        max_depth: None,
        max_results: None,
        offset: None,
        context_lines: Some(0),
        output_mode: None,
        include: None,
        exclude: None,
        case_sensitive: Some(true),
        whole_word: None,
        multiline: None,
        max_file_size: None,
        search_binary: Some(false),
        output_format: None,
    }
}

fn read_params(path: &Path) -> ReadParams {
    ReadParams {
        path: path.to_string_lossy().to_string(),
        mode: Some("text".to_string()),
        start_line: None,
        end_line: None,
        offset_chars: None,
        column_offset: None,
        max_chars: None,
        line_numbers: None,
        highlight_line: None,
        output_format: None,
        paths: None,
    }
}

fn diff_params(old: &str, new: &str, format: Option<&str>) -> DiffParams {
    DiffParams {
        operation: "compare_text".to_string(),
        old_text: Some(old.to_string()),
        new_text: Some(new.to_string()),
        old_path: None,
        new_path: None,
        file_path: None,
        output_format: format.map(str::to_string),
        context_lines: None,
        ignore_whitespace: None,
        ignore_case: None,
        max_output_lines: None,
        word_level: None,
        ignore_blank_lines: None,
    }
}

fn archive_params(op: &str, archive_path: &Path) -> ArchiveParams {
    ArchiveParams {
        operation: op.to_string(),
        archive_path: archive_path.to_string_lossy().to_string(),
        source_paths: None,
        destination: None,
        compression_level: None,
        password: None,
        format: None,
        include: None,
        max_uncompressed: None,
        max_entries: None,
        compression_method: None,
        list_limit: None,
        overwrite: None,
        exclude: None,
        timeout_secs: None,
        max_compression_ratio: None,
    }
}

// ---- B01: singular pattern + non-empty exclude_patterns ----

#[tokio::test]
async fn b01_singular_pattern_with_excludes_keeps_include_filter() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("page");
    fs::create_dir(&dir).unwrap();
    make_page_fixture(&dir);

    let mut params = glob_params(&dir);
    params.pattern = Some("p01.txt".to_string());
    params.exclude_patterns = Some(vec!["nope*.xyz".to_string()]);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    let names = glob_names(&json_of(&result));
    assert_eq!(names, vec!["p01.txt".to_string()], "names={names:?}");

    let mut params = glob_params(&dir);
    params.pattern = Some("p0*.txt".to_string());
    params.exclude_patterns = Some(vec!["p02*".to_string()]);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    let names = glob_names(&json_of(&result));
    assert_eq!(names.len(), 8, "p0*.txt minus p02*: {names:?}");

    // Control: plural patterns already combined both filters correctly.
    let mut params = glob_params(&dir);
    params.patterns = Some(vec!["p01.txt".to_string()]);
    params.exclude_patterns = Some(vec!["nope*.xyz".to_string()]);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    assert_eq!(glob_names(&json_of(&result)).len(), 1);
}

// ---- B02: use_regex with the singular pattern ----

#[tokio::test]
async fn b02_use_regex_singular_pattern_is_a_real_regex() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("page");
    fs::create_dir(&dir).unwrap();
    make_page_fixture(&dir);

    let mut params = glob_params(&dir);
    params.pattern = Some(".*".to_string());
    params.use_regex = Some(true);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    assert_eq!(glob_names(&json_of(&result)).len(), 12, "'.*' must match all");

    let mut params = glob_params(&dir);
    params.pattern = Some(r"^p01\.txt$".to_string());
    params.use_regex = Some(true);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    assert_eq!(glob_names(&json_of(&result)), vec!["p01.txt".to_string()]);

    let mut params = glob_params(&dir);
    params.pattern = Some(r"p0[0-9]\.txt".to_string());
    params.use_regex = Some(true);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    assert_eq!(glob_names(&json_of(&result)).len(), 9);
}

// ---- B03: sort_by size/modified direction ----

#[tokio::test]
async fn b03_sort_order_alignment() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("sort");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("s1.txt"), "a".repeat(30)).unwrap();
    fs::write(dir.join("s2.txt"), "a".repeat(20)).unwrap();
    fs::write(dir.join("s3.txt"), "a".repeat(10)).unwrap();
    set_mtime(&dir.join("s1.txt"), jan_2020(2));
    set_mtime(&dir.join("s2.txt"), jan_2020(1));
    set_mtime(&dir.join("s3.txt"), jan_2020(0));

    async fn names(dir: &Path, working: &Path, sort_by: &str, order: &str) -> Vec<String> {
        let mut params = glob_params(dir);
        params.flatten = Some(true);
        params.sort_by = Some(sort_by.to_string());
        params.sort_order = Some(order.to_string());
        let result = dir_list(Parameters(params), working).await.unwrap();
        glob_names(&json_of(&result))
    }

    // name
    assert_eq!(
        names(&dir, temp.path(), "name", "asc").await,
        vec!["s1.txt", "s2.txt", "s3.txt"]
    );
    assert_eq!(
        names(&dir, temp.path(), "name", "desc").await,
        vec!["s3.txt", "s2.txt", "s1.txt"]
    );
    // size: asc = smallest first, desc = largest first
    assert_eq!(
        names(&dir, temp.path(), "size", "asc").await,
        vec!["s3.txt", "s2.txt", "s1.txt"],
        "size asc must list ascending sizes"
    );
    assert_eq!(
        names(&dir, temp.path(), "size", "desc").await,
        vec!["s1.txt", "s2.txt", "s3.txt"]
    );
    // modified: asc = oldest first, desc = newest first
    assert_eq!(
        names(&dir, temp.path(), "modified", "asc").await,
        vec!["s3.txt", "s2.txt", "s1.txt"],
        "modified asc must list oldest first"
    );
    assert_eq!(
        names(&dir, temp.path(), "modified", "desc").await,
        vec!["s1.txt", "s2.txt", "s3.txt"]
    );
    // type (all files, ties fall back to the name order)
    assert_eq!(
        names(&dir, temp.path(), "type", "asc").await,
        vec!["s1.txt", "s2.txt", "s3.txt"]
    );
    assert_eq!(
        names(&dir, temp.path(), "type", "desc").await,
        vec!["s3.txt", "s2.txt", "s1.txt"]
    );
}

// ---- B04: Grep multiline cross-line matching ----

#[tokio::test]
async fn b04_multiline_cross_line_matching() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("multi.txt");
    fs::write(&file, "alpha-start here\nmiddle line\nomega-end here\n").unwrap();

    let mut params = grep_params(&file, r"(?s)alpha-start.*omega-end");
    params.use_regex = Some(true);
    params.multiline = Some(true);
    let text = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(text.contains("Found 1 matches"), "got: {text}");

    let mut params = grep_params(&file, r"alpha-start[\s\S]*omega-end");
    params.use_regex = Some(true);
    params.multiline = Some(true);
    let text = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(text.contains("Found 1 matches"), "got: {text}");

    let mut params = grep_params(&file, r"alpha-start[^!]*omega-end");
    params.use_regex = Some(true);
    params.multiline = Some(true);
    let text = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(text.contains("Found 1 matches"), "got: {text}");

    let mut params = grep_params(&file, "alpha-start here\nmiddle line");
    params.multiline = Some(true);
    let text = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(text.contains("Found 1 matches"), "got: {text}");

    // Single-line baseline unchanged.
    let mut params = grep_params(&file, "omega-end");
    params.multiline = Some(true);
    let text = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(text.contains("Found 1 matches"), "got: {text}");

    // Without multiline, a cross-line regex must not match.
    let mut params = grep_params(&file, r"alpha-start[\s\S]*omega-end");
    params.use_regex = Some(true);
    let text = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(text.contains("Found 0 matches"), "got: {text}");
}

// ---- B05: tree summary counts ----

#[tokio::test]
async fn b05_tree_summary_counts_match_entries() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("page");
    fs::create_dir(&dir).unwrap();
    make_page_fixture(&dir);

    let mut params = glob_params(&dir);
    params.flatten = Some(false);
    params.pattern = Some("*.txt".to_string());
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    let value = json_of(&result);
    assert_eq!(value["summary"]["total_files"], 12, "value={value}");
    assert_eq!(value["summary"]["total_dirs"], 0, "value={value}");

    let mut params = glob_params(&dir);
    params.flatten = Some(false);
    params.pattern = Some("*.txt".to_string());
    params.exclude_patterns = Some(vec!["p0*".to_string()]);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    let value = json_of(&result);
    assert_eq!(value["summary"]["total_files"], 3, "value={value}");
    assert_eq!(value["summary"]["total_dirs"], 0, "value={value}");

    // file_types=dir at the root: the queried root itself is not an entry.
    let mut params = glob_params(&dir);
    params.flatten = Some(false);
    params.file_types = Some(vec!["dir".to_string()]);
    params.max_depth = Some(1);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    let value = json_of(&result);
    assert_eq!(value["summary"]["total_dirs"], 0, "no child dirs: {value}");

    // Control: flatten mode was already correct.
    let mut params = glob_params(&dir);
    params.flatten = Some(true);
    params.pattern = Some("*.txt".to_string());
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    let value = json_of(&result);
    assert_eq!(value["summary"]["total_files"], 12, "value={value}");
    assert_eq!(value["summary"]["total_dirs"], 0, "value={value}");
}

// ---- B06: modified_after/before parsing ----

#[tokio::test]
async fn b06_modified_time_formats_and_invalid_input() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("page");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("old.txt"), "old").unwrap();
    fs::write(dir.join("new.txt"), "new").unwrap();
    set_mtime(&dir.join("old.txt"), jan_2020(3)); // 2020-01-04
    set_mtime(&dir.join("new.txt"), jan_2020(5)); // 2020-01-06

    // Space-separated timestamps are accepted.
    let mut params = glob_params(&dir);
    params.modified_after = Some("2020-01-05 12:00:00".to_string());
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    assert_eq!(glob_names(&json_of(&result)), vec!["new.txt".to_string()]);

    // ISO-T timestamps keep working.
    let mut params = glob_params(&dir);
    params.modified_after = Some("2020-01-05T12:00:00".to_string());
    params.modified_before = Some("2020-01-07T12:00:00".to_string());
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    assert_eq!(glob_names(&json_of(&result)), vec!["new.txt".to_string()]);

    // Unparseable input is an explicit error, never silently ignored.
    let mut params = glob_params(&dir);
    params.modified_after = Some("xyz-not-a-date".to_string());
    let err = dir_list(Parameters(params), temp.path()).await.unwrap_err();
    assert!(err.contains("modified_after"), "got: {err}");
    assert!(err.contains("xyz-not-a-date"), "got: {err}");
}

// ---- B12: '**' prefix ----

#[tokio::test]
async fn b12_double_star_prefix_behaves_like_plain_pattern() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("page");
    fs::create_dir(&dir).unwrap();
    make_page_fixture(&dir);
    fs::create_dir(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/deep.txt"), "deep").unwrap();

    let mut params = glob_params(&dir);
    params.pattern = Some("**/*.txt".to_string());
    params.max_depth = Some(3);
    let result = dir_list(Parameters(params), temp.path()).await.unwrap();
    let names = glob_names(&json_of(&result));
    assert!(names.contains(&"p01.txt".to_string()), "names={names:?}");
    assert_eq!(names.len(), 12, "names={names:?}");
}

// ---- B07: oversize file skip visibility ----

#[tokio::test]
async fn b07_oversize_file_skip_is_visible() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("big.txt");
    fs::write(&file, "x".repeat(200) + "\nHIT\n").unwrap();

    let mut params = grep_params(&file, "HIT");
    params.max_file_size = Some(50);
    let text = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(text.contains("skipped"), "got: {text}");
    assert!(text.contains("max_file_size"), "got: {text}");
    assert!(text.contains("Found 0 matches"), "got: {text}");
}

// ---- B08: brief output carries line numbers ----

#[tokio::test]
async fn b08_brief_output_includes_line_numbers() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("hits.txt");
    fs::write(&file, "HIT one\nskip\nHIT two\nskip\nHIT three\n").unwrap();

    let mut params = grep_params(&file, "HIT");
    params.output_mode = Some("brief".to_string());
    let text = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(text.contains("hits.txt ==="), "got: {text}");
    assert!(text.contains("[1, 3, 5]"), "got: {text}");
}

// ---- B11: pagination footer and count wording ----

#[tokio::test]
async fn b11_pagination_last_page_has_no_more_hint() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("hits.txt");
    let body: String = (0..10).map(|_| "HIT\n").collect();
    fs::write(&file, body).unwrap();

    let mut params = grep_params(&file, "HIT");
    params.max_results = Some(5);
    let page1 = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(page1.contains("offset=5"), "page1: {page1}");
    assert!(page1.contains("at least"), "page1: {page1}");

    let mut params = grep_params(&file, "HIT");
    params.max_results = Some(5);
    params.offset = Some(5);
    let page2 = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(
        !page2.contains("More matches"),
        "last page must not claim more: {page2}"
    );
    assert!(page2.contains("Found 10 matches"), "page2: {page2}");

    let mut params = grep_params(&file, "HIT");
    params.max_results = Some(5);
    params.offset = Some(10);
    let page3 = text_of(&file_search(Parameters(params), temp.path()).await.unwrap());
    assert!(!page3.contains("More matches"), "page3: {page3}");
    assert!(page3.contains("showing 0"), "page3: {page3}");
}

// ---- B09/B10: Read encoding heuristic and lone CR display ----

#[tokio::test]
async fn b09_bomless_utf16_cjk_is_detected() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("utf16le-nobom.txt");
    let text = "第一行：Hello 世界\nSecond line 的结束\n第3行 end\n";
    let mut bytes = Vec::new();
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&file, bytes).unwrap();

    let result = file_read(Parameters(read_params(&file)), temp.path())
        .await
        .unwrap();
    let out = text_of(&result);
    assert!(out.contains("第一行：Hello 世界"), "got: {out}");
    assert!(out.contains("[Encoding: UTF-16 LE"), "got: {out}");

    let file = temp.path().join("utf16be-nobom.txt");
    let mut bytes = Vec::new();
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    fs::write(&file, bytes).unwrap();
    let result = file_read(Parameters(read_params(&file)), temp.path())
        .await
        .unwrap();
    let out = text_of(&result);
    assert!(out.contains("第一行：Hello 世界"), "got: {out}");
    assert!(out.contains("[Encoding: UTF-16 BE"), "got: {out}");

    // Pure-CJK samples have no NUL evidence and stay in the UTF-8 bucket (the
    // heuristic cannot pick a direction); only mixed CJK/ASCII is covered.
}

#[tokio::test]
async fn b09_encoding_error_drops_invalid_mode_text_advice() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("gbk.dat");
    fs::write(&file, [0xD6u8, 0xD0, 0xCE, 0xC4]).unwrap();

    let result = file_read(Parameters(read_params(&file)), temp.path())
        .await
        .unwrap();
    let out = text_of(&result);
    assert!(out.contains("iconv -f GBK -t UTF-8"), "got: {out}");
    assert!(
        !out.contains("use mode=\"text\" to force a text read"),
        "the mode=text advice is not actionable and must be gone: {out}"
    );
}

#[tokio::test]
async fn b10_lone_cr_is_rendered_as_escape() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("mixed-eol.txt");
    fs::write(&file, b"line1-crlf\r\nline2-lf\nline3-lone-cr\rline4-after-cr\nline5-final\n")
        .unwrap();

    let result = file_read(Parameters(read_params(&file)), temp.path())
        .await
        .unwrap();
    let out = text_of(&result);
    assert!(!out.contains('\r'), "no raw CR may survive: {out:?}");
    assert!(out.contains("line3-lone-cr\\rline4-after-cr"), "got: {out:?}");
}

// ---- A-W-01/A-W-02: Diff whitespace and summary counts ----

#[tokio::test]
async fn aw01_ignore_whitespace_covers_inner_runs() {
    let mut params = diff_params("a b\n", "a  b\n", None);
    params.ignore_whitespace = Some(true);
    let text = text_of(&diff(Parameters(params), Path::new(".")).await.unwrap());
    assert!(text.contains("No differences found."), "got: {text}");

    let mut params = diff_params("\ta b\n", " a b\n", None);
    params.ignore_whitespace = Some(true);
    let text = text_of(&diff(Parameters(params), Path::new(".")).await.unwrap());
    assert!(text.contains("No differences found."), "got: {text}");

    // A real content change is still reported.
    let mut params = diff_params("a b\n", "a c\n", None);
    params.ignore_whitespace = Some(true);
    let text = text_of(&diff(Parameters(params), Path::new(".")).await.unwrap());
    assert!(!text.contains("No differences found."), "got: {text}");
}

#[tokio::test]
async fn aw02_summary_counts_are_mutually_exclusive() {
    fn numbers(text: &str) -> (usize, usize, usize, usize) {
        fn field(text: &str, label: &str) -> usize {
            text.lines()
                .find(|l| l.contains(label))
                .and_then(|l| l.rsplit(':').next())
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or_else(|| panic!("missing '{label}' in: {text}"))
        }
        (
            field(text, "Added lines"),
            field(text, "Removed lines"),
            field(text, "Modified lines"),
            field(text, "Total changes"),
        )
    }

    let mut params = diff_params("one\ntwo\n", "one\ntwo\nthree\n", Some("summary"));
    params.ignore_whitespace = None;
    let text = text_of(&diff(Parameters(params), Path::new(".")).await.unwrap());
    let (added, removed, modified, total) = numbers(&text);
    assert_eq!((added, removed, modified, total), (1, 0, 0, 1), "{text}");
    assert_eq!(added + removed + modified, total);

    let mut params = diff_params("alpha\nbeta\ngamma\n", "alpha\nBETA\ngamma\n", Some("summary"));
    params.ignore_whitespace = None;
    let text = text_of(&diff(Parameters(params), Path::new(".")).await.unwrap());
    let (added, removed, modified, total) = numbers(&text);
    assert_eq!((added, removed, modified, total), (0, 0, 1, 1), "{text}");
    assert_eq!(added + removed + modified, total);
}

// ---- A-W-03: Read batch mode schema ----

#[test]
fn aw03_read_schema_allows_paths_batch_without_path() {
    let schema = schemars::schema_for!(ReadParams);
    let value = serde_json::to_value(&schema).unwrap();
    let required = value["required"].as_array().cloned().unwrap_or_default();
    assert!(
        !required.iter().any(|v| v == "path"),
        "'path' must not be schema-required for batch mode: {value}"
    );
}

#[tokio::test]
async fn aw03_read_batch_paths_only_call_succeeds() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("a.txt");
    let b = temp.path().join("b.txt");
    fs::write(&a, "alpha\n").unwrap();
    fs::write(&b, "bravo\n").unwrap();

    let mut params = read_params(&a);
    params.path = String::new();
    params.paths = Some(vec![
        ReadItem {
            path: a.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
        },
        ReadItem {
            path: b.to_string_lossy().to_string(),
            mode: Some("text".to_string()),
            start_line: None,
            end_line: None,
            offset_chars: None,
            column_offset: None,
            max_chars: None,
            line_numbers: None,
            highlight_line: None,
            output_format: None,
        },
    ]);
    let result = file_read(Parameters(params), temp.path()).await.unwrap();
    let out = text_of(&result);
    assert!(out.contains("alpha"), "got: {out}");
    assert!(out.contains("bravo"), "got: {out}");

    // Missing both path and paths is an explicit error.
    let mut params = read_params(&a);
    params.path = String::new();
    let err = file_read(Parameters(params), temp.path()).await.unwrap_err();
    assert!(err.contains("path"), "got: {err}");
}

// ---- ARCNET-01/03/05: Archive extract gates and single-stream naming ----

async fn create_zip_with_bomb(work: &Path, archive_path: &Path) {
    let small = work.join("a.txt");
    let bomb = work.join("bomb.txt");
    fs::write(&small, "small payload\n").unwrap();
    fs::write(&bomb, "A".repeat(20_000)).unwrap();

    let mut params = archive_params("create", archive_path);
    params.source_paths = Some(vec![
        small.to_string_lossy().to_string(),
        bomb.to_string_lossy().to_string(),
    ]);
    let result = archive(Parameters(params), work).await.unwrap();
    assert!(text_of(&result).contains("created"));
}

#[tokio::test]
async fn arcnet01_gate_rejection_leaves_no_partial_output() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path();
    let archive_path = work.join("base.zip");
    create_zip_with_bomb(work, &archive_path).await;

    let dest = work.join("out");
    let mut params = archive_params("extract", &archive_path);
    params.destination = Some(dest.to_string_lossy().to_string());
    let err = archive(Parameters(params), work).await.unwrap_err();
    assert!(err.contains("compression ratio"), "got: {err}");

    let leftovers: Vec<String> = std::fs::read_dir(&dest)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "gate rejection left partial output: {leftovers:?}"
    );
}

#[tokio::test]
async fn arcnet03_max_compression_ratio_override() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path();
    let archive_path = work.join("base.zip");
    create_zip_with_bomb(work, &archive_path).await;

    // Default guard rejects the high-ratio entry.
    let dest = work.join("out-default");
    let mut params = archive_params("extract", &archive_path);
    params.destination = Some(dest.to_string_lossy().to_string());
    let err = archive(Parameters(params), work).await.unwrap_err();
    assert!(err.contains("compression ratio"), "got: {err}");

    // max_compression_ratio=0 disables the gate and the archive extracts.
    let dest = work.join("out-open");
    let mut params = archive_params("extract", &archive_path);
    params.destination = Some(dest.to_string_lossy().to_string());
    params.max_compression_ratio = Some(0);
    let result = archive(Parameters(params), work).await.unwrap();
    assert!(text_of(&result).contains("Extracted 2 entries"));
    assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"small payload\n");
    assert_eq!(fs::read(dest.join("bomb.txt")).unwrap().len(), 20_000);

    // An explicit higher cap also works.
    let dest = work.join("out-capped");
    let mut params = archive_params("extract", &archive_path);
    params.destination = Some(dest.to_string_lossy().to_string());
    params.max_compression_ratio = Some(10_000);
    let result = archive(Parameters(params), work).await.unwrap();
    assert!(text_of(&result).contains("Extracted 2 entries"));
}

#[tokio::test]
async fn arcnet05_single_stream_list_name_matches_extract_output() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path();
    let src = work.join("payload.txt");
    fs::write(&src, "stream payload".repeat(100)).unwrap();

    let archive_path = work.join("single-large.gz");
    let mut params = archive_params("create", &archive_path);
    params.source_paths = Some(vec![src.to_string_lossy().to_string()]);
    params.format = Some("gz".to_string());
    archive(Parameters(params), work).await.unwrap();

    let mut params = archive_params("list", &archive_path);
    params.format = Some("gz".to_string());
    let listed = json_of(&archive(Parameters(params), work).await.unwrap());
    let listed_name = listed[0]["name"].as_str().unwrap().to_string();

    let dest = work.join("out");
    let mut params = archive_params("extract", &archive_path);
    params.format = Some("gz".to_string());
    params.destination = Some(dest.to_string_lossy().to_string());
    archive(Parameters(params), work).await.unwrap();

    let extracted: Vec<String> = fs::read_dir(&dest)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(extracted, vec![listed_name.clone()]);
    assert_eq!(listed_name, "single-large");
}
