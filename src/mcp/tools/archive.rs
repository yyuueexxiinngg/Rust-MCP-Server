//! Archive 工具入口：参数定义、格式解析、分发与错误语义。
//!
//! 具体格式实现见 `archive/` 子模块：
//! - `detect`：格式判定（magic → 扩展名 → ustar）
//! - `guard`：解压防护参数（默认值同历史常量）
//! - `path_safety`：解压路径安全校验
//! - `codec`：gz/zst/xz/bz2 编解码器统一封装
//! - `zip` / `tar` / `tar_compressed` / `single_stream`：各格式 create/extract/list/append

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

mod atomic_write;
mod codec;
mod detect;
mod guard;
mod path_safety;
mod seven_z;
mod single_stream;
mod tar;
mod tar_compressed;
mod zip;

use detect::{unsupported_format_message, ArchiveFormat};
use guard::Guard;

use crate::utils::enhanced_glob::GlobMatcher;
use crate::utils::output_limiter::{truncate_total, DEFAULT_MAX_OUTPUT_CHARS};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArchiveParams {
    #[schemars(description = "Operation: create, extract, list, or append")]
    pub operation: String,
    #[schemars(description = "Path to the archive file")]
    pub archive_path: String,
    #[schemars(description = "For create/append: list of file or directory paths to include")]
    pub source_paths: Option<Vec<String>>,
    #[schemars(description = "For extract: destination directory (default: working_dir)")]
    pub destination: Option<String>,
    #[schemars(
        description = "Compression level 1-9 (default: 6), for create/append (7z: create only)"
    )]
    pub compression_level: Option<u32>,
    #[schemars(
        description = "Password for encrypted archives: zip create/append encrypt (AES-256) and extract decrypts (AES-256 or ZipCrypto); 7z create encrypts with AES-256 and extract/list decrypt header-encrypted archives. 7z header encryption is best-effort: small archives may keep a plaintext header (entry names/sizes readable without a password; contents stay AES-256 encrypted)"
    )]
    pub password: Option<String>,
    #[schemars(
        description = "Archive format: auto (default for extract/list/append), zip, 7z, tar, tar.gz, tgz, tar.zst, tar.xz, tar.bz2, gz, xz, bz2, zst. create defaults to zip when omitted"
    )]
    pub format: Option<String>,
    #[schemars(
        description = "For extract: only extract entries whose path or file name matches one of these glob patterns (empty = all entries)"
    )]
    pub include: Option<Vec<String>>,
    #[schemars(
        description = "Override maximum total uncompressed size in bytes (default: 1000000000); for create it is the size budget"
    )]
    pub max_uncompressed: Option<u64>,
    #[schemars(description = "Override maximum entry count (default: 10000)")]
    pub max_entries: Option<u32>,
    #[schemars(
        description = "zip create only: deflate (default), zstd, bzip2, none. LZMA/Deflate64 are decoding-only in the zip crate; PPMd is supported upstream (read and write) but not exposed by this tool"
    )]
    pub compression_method: Option<String>,
    #[schemars(
        description = "For list: maximum number of entries to return (default: 1000; 0 = unlimited). Extra entries are omitted with a truncation notice"
    )]
    pub list_limit: Option<u32>,
    #[schemars(
        description = "For extract: overwrite existing files (default: true); false skips existing files and reports the count"
    )]
    pub overwrite: Option<bool>,
    #[schemars(
        description = "For create: skip files or directories whose path or file name matches one of these glob patterns"
    )]
    pub exclude: Option<Vec<String>>,
    #[schemars(
        description = "Operation timeout in seconds (default: 600; 0 = no timeout). On timeout the operation is aborted and files may be incomplete"
    )]
    pub timeout_secs: Option<u64>,
    #[schemars(
        description = "For extract: override the zip compression-ratio gate (default: 100; 0 = no ratio limit). Raise it to extract legitimate archives whose entries exceed the default ratio; the entry-size and total-size gates stay in force"
    )]
    pub max_compression_ratio: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
struct ArchiveListEntry {
    name: String,
    size: u64,
    compressed_size: u64,
    last_modified: String,
    /// 仅 zip 提供；tar 家族恒为 None（序列化时省略）。
    #[serde(skip_serializing_if = "Option::is_none")]
    is_encrypted: Option<bool>,
}

/// 单文件压缩流的 list 输出（方案 §五）。
#[derive(Debug, Serialize)]
struct StreamMeta {
    name: String,
    size: u64,
    compressed_size: Option<u64>,
    last_modified: String,
}

pub(super) fn success(message: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![rmcp::model::ContentBlock::text(message.into())])
}

/// 统一的 extract 结果文案（overwrite=false 时附跳过计数）。
pub(super) fn extract_summary(extracted: usize, skipped_existing: usize, dest: &Path) -> String {
    if skipped_existing > 0 {
        format!(
            "Extracted {} entries to {} ({} existing files skipped, overwrite=false)",
            extracted,
            dest.display(),
            skipped_existing
        )
    } else {
        format!("Extracted {} entries to {}", extracted, dest.display())
    }
}

/// 默认操作超时（秒）；`timeout_secs` 为 0 表示不设超时。
const DEFAULT_TIMEOUT_SECS: u64 = 600;

/// extract 可选项：include 筛选 / overwrite 策略 / zip 解密密码。
struct ExtractOptions {
    guard: Guard,
    matcher: Option<GlobMatcher>,
    overwrite: bool,
    password: Option<String>,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            guard: Guard::default(),
            matcher: None,
            overwrite: true,
            password: None,
        }
    }
}

impl ExtractOptions {
    fn from_params(p: &ArchiveParams, guard: Guard) -> Result<Self, String> {
        let matcher = match p.include.as_deref() {
            Some(patterns) if !patterns.is_empty() => Some(
                GlobMatcher::new(patterns, &[], false, false)
                    .map_err(|e| format!("Invalid include pattern: {}", e))?,
            ),
            _ => None,
        };
        Ok(Self {
            guard,
            matcher,
            overwrite: p.overwrite.unwrap_or(true),
            password: p.password.clone(),
        })
    }

    /// 条目是否通过 include 筛选（空 = 全部通过；完整路径与文件名都参与匹配）。
    fn matches_include(&self, name: &str) -> bool {
        match &self.matcher {
            None => true,
            Some(matcher) => {
                let basename = name.rsplit('/').next().unwrap_or(name);
                matcher.matches(name) || matcher.matches(basename)
            }
        }
    }
}

/// create 可选项：exclude 排除 / 预计大小预算（复用 `max_uncompressed`）。
#[derive(Default)]
struct CreateOptions {
    matcher: Option<GlobMatcher>,
    budget: Option<u64>,
}

impl CreateOptions {
    fn from_params(p: &ArchiveParams) -> Result<Self, String> {
        let matcher = match p.exclude.as_deref() {
            Some(patterns) if !patterns.is_empty() => Some(
                GlobMatcher::new(&[], patterns, false, false)
                    .map_err(|e| format!("Invalid exclude pattern: {}", e))?,
            ),
            _ => None,
        };
        Ok(Self {
            matcher,
            budget: p.max_uncompressed,
        })
    }

    /// 源路径是否被 exclude 排除（完整相对路径与文件名都参与匹配）。
    fn is_excluded(&self, name: &str) -> bool {
        match &self.matcher {
            None => false,
            Some(matcher) => {
                let basename = name.rsplit('/').next().unwrap_or(name);
                matcher.is_excluded(name) || matcher.is_excluded(basename)
            }
        }
    }

    /// create 侧预算检查（累计预计大小超 `max_uncompressed` 即报错）。
    fn check_budget(&self, used: u64) -> Result<(), String> {
        if let Some(budget) = self.budget {
            if used > budget {
                return Err(format!(
                    "Archive would exceed the maximum total uncompressed size ({} > {}); adjust max_uncompressed or exclude more files",
                    used, budget
                ));
            }
        }
        Ok(())
    }
}

/// 在 blocking 线程上执行并施加超时（0 = 不设超时）。
///
/// 超时后底层 blocking 任务无法取消，只中止等待；文件可能不完整（方案 §七 步骤 15
/// 明确「先文档化而非硬机制」）。
async fn run_blocking<T, F>(op: &'static str, timeout_secs: u64, task: F) -> Result<T, String>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let handle = tokio::task::spawn_blocking(task);
    if timeout_secs == 0 {
        return handle
            .await
            .map_err(|e| format!("Archive {} task failed: {}", op, e));
    }
    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), handle).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(format!("Archive {} task failed: {}", op, e)),
        Err(_) => Err(format!(
            "Archive {} timed out after {} seconds; the operation was aborted and the file may be incomplete",
            op, timeout_secs
        )),
    }
}

/// 为输出文件补齐缺失的父目录（对齐 Write/Edit/Office create 与各格式 extract 的语义）。
///
/// 调用点已先经 `ensure_path_within_working_dir` 校验，故新建目录必然落在 working_dir
/// 内；对已存在的父目录 `create_dir_all` 是空操作。
fn create_parent_dirs(path: &Path) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(parent).map_err(|e| {
        format!(
            "Failed to create parent directories for '{}': {}",
            path.display(),
            e
        )
    })
}

/// 渲染 list 输出：`list_limit` 截断 + `truncate_total` 字符上限（JSON 保持合法数组）。
/// list 默认条数上限（方案 §4.1：默认 1000；显式 0 = 不限）。
const DEFAULT_LIST_LIMIT: u32 = 1000;

/// 按 `list_limit` 截断条目（0 = 不限），返回（结果, 是否按条数截断）。
fn apply_list_limit(
    mut entries: Vec<ArchiveListEntry>,
    list_limit: u32,
) -> (Vec<ArchiveListEntry>, bool) {
    if list_limit > 0 && entries.len() > list_limit as usize {
        entries.truncate(list_limit as usize);
        (entries, true)
    } else {
        (entries, false)
    }
}

fn render_list(entries: Vec<ArchiveListEntry>, list_limit: u32) -> Result<CallToolResult, String> {
    let total = entries.len();
    let (limited, truncated_by_limit) = apply_list_limit(entries, list_limit);
    let (fitted, truncated_by_chars) = shrink_entries_to_char_budget(&limited)?;
    let json = serde_json::to_string_pretty(&fitted)
        .map_err(|e| format!("Failed to serialize entries: {}", e))?;
    let (json, truncated_by_limiter) = truncate_total(&json, DEFAULT_MAX_OUTPUT_CHARS);
    let truncated = truncated_by_limit || truncated_by_chars || truncated_by_limiter;
    if truncated {
        let note = format!(
            "[Archive list truncated: showing {} of {} entries (list_limit: {})]",
            fitted.len(),
            total,
            list_limit
        );
        Ok(CallToolResult::success(vec![
            rmcp::model::ContentBlock::text(json),
            rmcp::model::ContentBlock::text(note),
        ]))
    } else {
        Ok(success(json))
    }
}

/// 在字符上限内保留尽量多的条目（返回前缀 + 是否发生截断）。
fn shrink_entries_to_char_budget(
    entries: &[ArchiveListEntry],
) -> Result<(Vec<ArchiveListEntry>, bool), String> {
    let json = serde_json::to_string_pretty(entries)
        .map_err(|e| format!("Failed to serialize entries: {}", e))?;
    if json.chars().count() <= DEFAULT_MAX_OUTPUT_CHARS {
        return Ok((entries.to_vec(), false));
    }
    let mut kept = Vec::new();
    let mut used = 2usize; // "[]"
    for entry in entries {
        let item = serde_json::to_string_pretty(std::slice::from_ref(entry))
            .map_err(|e| format!("Failed to serialize entries: {}", e))?;
        let cost = item.chars().count().saturating_sub(2) + 2;
        if used + cost > DEFAULT_MAX_OUTPUT_CHARS {
            break;
        }
        used += cost;
        kept.push(entry.clone());
    }
    if kept.is_empty() {
        if let Some(first) = entries.first() {
            kept.push(first.clone());
        }
    }
    Ok((kept, true))
}

/// 参数作用域校验（显式拒绝跨操作使用，避免静默忽略）。
fn validate_param_scope(p: &ArchiveParams, op: &str) -> Result<(), String> {
    let scoped = [
        ("include", p.include.is_some(), "extract"),
        ("overwrite", p.overwrite.is_some(), "extract"),
        ("max_compression_ratio", p.max_compression_ratio.is_some(), "extract"),
        ("list_limit", p.list_limit.is_some(), "list"),
        ("exclude", p.exclude.is_some(), "create"),
    ];
    for (name, provided, allowed) in scoped {
        if provided && op != allowed {
            return Err(format!(
                "'{}' is only supported for {} operations",
                name, allowed
            ));
        }
    }
    Ok(())
}

pub async fn archive(
    params: Parameters<ArchiveParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let p = params.0;
    let op = p.operation.to_lowercase();
    let archive_path = crate::utils::file_utils::ensure_path_within_working_dir(
        Path::new(&p.archive_path),
        working_dir,
    )
    .map_err(|e| e.to_string())?;
    let timeout_secs = p.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);

    match op.as_str() {
        "create" => {
            let sources = p
                .source_paths
                .clone()
                .ok_or("Missing 'source_paths' for create operation")?;
            let format = detect::parse_create_format(p.format.as_deref())?;
            validate_param_scope(&p, "create")?;
            if p.password.is_some() && !matches!(format, ArchiveFormat::Zip | ArchiveFormat::SevenZ)
            {
                return Err(encryption_unsupported(format));
            }
            if p.compression_method.is_some() && format != ArchiveFormat::Zip {
                return Err(format!(
                    "compression_method is only supported for zip create (requested format: '{}')",
                    format.as_str()
                ));
            }
            let method = zip::parse_compression_method(p.compression_method.as_deref())?;
            let level = p.compression_level.unwrap_or(6).clamp(1, 9);
            let create_opts = CreateOptions::from_params(&p)?;
            let password = p.password.clone();
            let archive_path_str = archive_path.to_string_lossy().to_string();
            let working_dir_str = working_dir.to_string_lossy().to_string();
            run_blocking("create", timeout_secs, move || {
                let archive_path = Path::new(&archive_path_str);
                let working_dir = Path::new(&working_dir_str);
                // 归档产物不要求父目录已存在（对齐 Write/Edit/Office create）。
                create_parent_dirs(archive_path)?;
                match format {
                    ArchiveFormat::Zip => zip::create(
                        &sources,
                        archive_path,
                        working_dir,
                        level,
                        password.as_deref(),
                        method,
                        &create_opts,
                    ),
                    ArchiveFormat::Tar => {
                        tar::create(&sources, archive_path, working_dir, &create_opts)
                    }
                    f if f.is_tar_family() => tar_compressed::create(
                        f,
                        &sources,
                        archive_path,
                        working_dir,
                        level,
                        &create_opts,
                    ),
                    f if f.is_single_stream() => single_stream::create(
                        f,
                        &sources,
                        archive_path,
                        working_dir,
                        level,
                        &create_opts,
                    ),
                    ArchiveFormat::SevenZ => seven_z::create(
                        &sources,
                        archive_path,
                        working_dir,
                        level,
                        password.as_deref(),
                        &create_opts,
                    ),
                    f => Err(unsupported_format_message(f.as_str())),
                }
            })
            .await?
        }
        "extract" => {
            let dest = match p.destination.as_deref() {
                Some(d) => crate::utils::file_utils::ensure_path_within_working_dir(
                    Path::new(d),
                    working_dir,
                )
                .map_err(|e| e.to_string())?,
                None => working_dir.to_path_buf(),
            };
            let format = detect::detect(&archive_path, p.format.as_deref())?;
            validate_param_scope(&p, "extract")?;
            if p.password.is_some() && !matches!(format, ArchiveFormat::Zip | ArchiveFormat::SevenZ)
            {
                return Err(encryption_unsupported(format));
            }
            let extract_opts = ExtractOptions::from_params(&p, Guard::from_params(&p))?;
            let archive_path_str = archive_path.to_string_lossy().to_string();
            let dest_str = dest.to_string_lossy().to_string();
            run_blocking("extract", timeout_secs, move || {
                let archive_path = Path::new(&archive_path_str);
                let dest = Path::new(&dest_str);
                match format {
                    ArchiveFormat::Zip => zip::extract(archive_path, dest, &extract_opts),
                    ArchiveFormat::Tar => tar::extract(archive_path, dest, &extract_opts),
                    f if f.is_tar_family() => {
                        tar_compressed::extract(f, archive_path, dest, &extract_opts)
                    }
                    f if f.is_single_stream() => {
                        single_stream::extract(f, archive_path, dest, &extract_opts)
                    }
                    ArchiveFormat::SevenZ => seven_z::extract(archive_path, dest, &extract_opts),
                    f => Err(unsupported_format_message(f.as_str())),
                }
            })
            .await?
        }
        "list" => {
            let format = detect::detect(&archive_path, p.format.as_deref())?;
            validate_param_scope(&p, "list")?;
            let guard = Guard::from_params(&p);
            let list_limit = p.list_limit.unwrap_or(DEFAULT_LIST_LIMIT);
            let list_password = p.password.clone();
            let archive_path_str = archive_path.to_string_lossy().to_string();
            run_blocking("list", timeout_secs, move || {
                let archive_path = Path::new(&archive_path_str);
                match format {
                    ArchiveFormat::Zip => render_list(zip::list_entries(archive_path)?, list_limit),
                    ArchiveFormat::Tar => render_list(tar::list_entries(archive_path)?, list_limit),
                    f if f.is_tar_family() => {
                        render_list(tar_compressed::list_entries(f, archive_path)?, list_limit)
                    }
                    f if f.is_single_stream() => single_stream::list(f, archive_path, &guard),
                    ArchiveFormat::SevenZ => render_list(
                        seven_z::list_entries(archive_path, list_password.as_deref())?,
                        list_limit,
                    ),
                    f => Err(unsupported_format_message(f.as_str())),
                }
            })
            .await?
        }
        "append" => {
            let sources = p
                .source_paths
                .clone()
                .ok_or("Missing 'source_paths' for append operation")?;
            let format = if archive_path.exists() {
                detect::detect(&archive_path, p.format.as_deref())?
            } else {
                detect::parse_create_format(p.format.as_deref())?
            };
            validate_param_scope(&p, "append")?;
            if format.is_single_stream() || format == ArchiveFormat::SevenZ {
                return Err(format!(
                    "Format '{}' does not support append; extract and re-create the archive instead",
                    format.as_str()
                ));
            }
            if p.password.is_some() && format != ArchiveFormat::Zip {
                return Err(encryption_unsupported(format));
            }
            if p.compression_method.is_some() {
                return Err("compression_method is only supported for zip create".to_string());
            }
            let level = p.compression_level.unwrap_or(6).clamp(1, 9);
            let password = p.password.clone();
            let archive_path_str = archive_path.to_string_lossy().to_string();
            let working_dir_str = working_dir.to_string_lossy().to_string();
            run_blocking("append", timeout_secs, move || {
                let archive_path = Path::new(&archive_path_str);
                let working_dir = Path::new(&working_dir_str);
                match format {
                    ArchiveFormat::Zip => zip::append(
                        &sources,
                        archive_path,
                        working_dir,
                        level,
                        password.as_deref(),
                    ),
                    ArchiveFormat::Tar => tar::append(&sources, archive_path, working_dir),
                    f if f.is_tar_family() => {
                        tar_compressed::append(f, &sources, archive_path, working_dir, level)
                    }
                    f => Err(unsupported_format_message(f.as_str())),
                }
            })
            .await?
        }
        _ => Err(format!(
            "Unknown archive operation: '{}'. Supported: create, extract, list, append",
            p.operation
        )),
    }
}

fn encryption_unsupported(format: ArchiveFormat) -> String {
    format!(
        "Format '{}' does not support encryption; use zip (AES-256) instead",
        format.as_str()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn params(op: &str, archive_path: &Path) -> ArchiveParams {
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

    fn result_text(result: &CallToolResult) -> String {
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    async fn create(
        work: &Path,
        archive_path: &Path,
        sources: &[PathBuf],
        format: Option<&str>,
        method: Option<&str>,
        password: Option<&str>,
    ) -> Result<CallToolResult, String> {
        let mut p = params("create", archive_path);
        p.source_paths = Some(
            sources
                .iter()
                .map(|s| s.to_string_lossy().to_string())
                .collect(),
        );
        p.format = format.map(|f| f.to_string());
        p.compression_method = method.map(|m| m.to_string());
        p.password = password.map(|w| w.to_string());
        archive(Parameters(p), work).await
    }

    async fn list(
        work: &Path,
        archive_path: &Path,
        format: Option<&str>,
    ) -> Result<CallToolResult, String> {
        let mut p = params("list", archive_path);
        p.format = format.map(|f| f.to_string());
        archive(Parameters(p), work).await
    }

    async fn extract(
        work: &Path,
        archive_path: &Path,
        dest: &Path,
        format: Option<&str>,
    ) -> Result<CallToolResult, String> {
        let mut p = params("extract", archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.format = format.map(|f| f.to_string());
        archive(Parameters(p), work).await
    }

    async fn assert_roundtrip(
        work: &Path,
        format: &str,
        sources: &[PathBuf],
        expected: &[(String, Vec<u8>)],
    ) {
        let archive_path = work.join(format!("roundtrip.{}", format));
        let dest = work.join(format!("out-{}", format));
        create(work, &archive_path, sources, Some(format), None, None)
            .await
            .unwrap_or_else(|e| panic!("create {} failed: {}", format, e));

        let listed = list(work, &archive_path, None)
            .await
            .unwrap_or_else(|e| panic!("list {} failed: {}", format, e));
        let json = result_text(&listed);
        for (name, _) in expected {
            assert!(
                json.contains(name),
                "list {} should contain '{}': {}",
                format,
                name,
                json
            );
        }

        extract(work, &archive_path, &dest, None)
            .await
            .unwrap_or_else(|e| panic!("extract {} failed: {}", format, e));
        for (name, bytes) in expected {
            let path = dest.join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
            let actual = std::fs::read(&path).unwrap_or_else(|e| {
                panic!("read {} after {} extract: {}", path.display(), format, e)
            });
            assert_eq!(
                &actual, bytes,
                "content mismatch for {} in {}",
                name, format
            );
        }
    }

    #[tokio::test]
    async fn test_archive_create_and_list() {
        let temp_dir = tempfile::tempdir().unwrap();
        let working_dir = temp_dir.path();
        let archive_path = working_dir.join("test.zip");
        let test_file = working_dir.join("hello.txt");
        std::fs::write(&test_file, "Hello, Archive!").unwrap();

        // Create
        let create_params = Parameters(ArchiveParams {
            operation: "create".to_string(),
            archive_path: archive_path.to_string_lossy().to_string(),
            source_paths: Some(vec![test_file.to_string_lossy().to_string()]),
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
        });
        let result = archive(create_params, working_dir).await;
        assert!(result.is_ok(), "Create failed: {:?}", result);

        // List
        let list_params = Parameters(ArchiveParams {
            operation: "list".to_string(),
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
        });
        let result = archive(list_params, working_dir).await;
        assert!(result.is_ok());
    }

    /// Build a minimal ZIP archive with a single entry that claims a huge uncompressed size
    /// but has very little compressed data (high compression ratio) to simulate a ZIP bomb.
    fn build_zip_bomb_entry(name: &str, claimed_size: u64, compressed_payload: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut out = Vec::new();
        // Local file header
        out.write_all(b"PK\x03\x04").unwrap(); // local file header signature
        out.write_all(&[20, 0]).unwrap(); // version needed (2.0)
        out.write_all(&[0, 0]).unwrap(); // general purpose bit flag
        out.write_all(&[0, 0]).unwrap(); // compression method (stored)
        out.write_all(&[0, 0]).unwrap(); // file last mod time
        out.write_all(&[0, 0]).unwrap(); // file last mod date
        out.write_all(&[0, 0, 0, 0]).unwrap(); // crc-32 (placeholder)
        out.write_all(&(compressed_payload.len() as u32).to_le_bytes())
            .unwrap(); // compressed size
        out.write_all(&(claimed_size as u32).to_le_bytes()).unwrap(); // uncompressed size
        out.write_all(&(name.len() as u16).to_le_bytes()).unwrap(); // file name length
        out.write_all(&[0, 0]).unwrap(); // extra field length
        out.write_all(name.as_bytes()).unwrap(); // file name
        out.write_all(compressed_payload).unwrap(); // file data

        // Central directory header
        let cd_offset = out.len();
        out.write_all(b"PK\x01\x02").unwrap(); // central dir signature
        out.write_all(&[20, 0]).unwrap(); // version made by
        out.write_all(&[20, 0]).unwrap(); // version needed
        out.write_all(&[0, 0]).unwrap(); // general purpose bit flag
        out.write_all(&[0, 0]).unwrap(); // compression method
        out.write_all(&[0, 0]).unwrap(); // mod time
        out.write_all(&[0, 0]).unwrap(); // mod date
        out.write_all(&[0, 0, 0, 0]).unwrap(); // crc-32
        out.write_all(&(compressed_payload.len() as u32).to_le_bytes())
            .unwrap(); // compressed size
        out.write_all(&(claimed_size as u32).to_le_bytes()).unwrap(); // uncompressed size
        out.write_all(&(name.len() as u16).to_le_bytes()).unwrap(); // file name length
        out.write_all(&[0, 0]).unwrap(); // extra field length
        out.write_all(&[0, 0]).unwrap(); // comment length
        out.write_all(&[0, 0]).unwrap(); // disk number start
        out.write_all(&[0, 0]).unwrap(); // internal file attributes
        out.write_all(&[0, 0, 0, 0]).unwrap(); // external file attributes
        out.write_all(&[0, 0, 0, 0]).unwrap(); // relative offset of local header
        out.write_all(name.as_bytes()).unwrap(); // file name

        // End of central directory record
        let cd_size = out.len() - cd_offset;
        out.write_all(b"PK\x05\x06").unwrap(); // eocdr signature
        out.write_all(&[0, 0]).unwrap(); // disk number
        out.write_all(&[0, 0]).unwrap(); // disk with cd
        out.write_all(&[1, 0]).unwrap(); // number of entries on this disk
        out.write_all(&[1, 0]).unwrap(); // total number of entries
        out.write_all(&(cd_size as u32).to_le_bytes()).unwrap(); // size of central directory
        out.write_all(&(cd_offset as u32).to_le_bytes()).unwrap(); // offset of start of central directory
        out.write_all(&[0, 0]).unwrap(); // comment length
        out
    }

    #[tokio::test]
    async fn test_zip_bomb_compression_ratio_rejected() {
        let temp_dir = tempfile::tempdir().unwrap();
        let working_dir = temp_dir.path();
        let archive_path = working_dir.join("bomb.zip");

        // Build a ZIP bomb: 1 byte compressed claims 10_000 bytes uncompressed (ratio 10000:1)
        let bomb = build_zip_bomb_entry("bomb.txt", 10_000, b"X");
        std::fs::write(&archive_path, bomb).unwrap();

        let extract_params = Parameters(ArchiveParams {
            operation: "extract".to_string(),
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
        });
        let result = archive(extract_params, working_dir).await;
        assert!(result.is_err(), "Expected ZIP bomb to be rejected");
        let err = result.unwrap_err();
        assert!(
            err.to_lowercase().contains("zip bomb")
                || err.to_lowercase().contains("compression ratio"),
            "Error should mention ZIP bomb or compression ratio: {}",
            err
        );
    }

    /// Build a valid multi-entry ZIP where each entry claims a huge uncompressed size.
    fn build_multi_entry_zip_bomb(entries: &[(String, u64, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut out = Vec::new();
        let mut cd_entries = Vec::new();

        for (name, claimed_size, payload) in entries {
            let local_offset = out.len();

            // Local file header
            out.write_all(b"PK\x03\x04").unwrap();
            out.write_all(&[20, 0]).unwrap(); // version needed
            out.write_all(&[0, 0]).unwrap(); // general purpose bit flag
            out.write_all(&[0, 0]).unwrap(); // compression method (stored)
            out.write_all(&[0, 0]).unwrap(); // mod time
            out.write_all(&[0, 0]).unwrap(); // mod date
            out.write_all(&[0, 0, 0, 0]).unwrap(); // crc-32
            out.write_all(&(payload.len() as u32).to_le_bytes())
                .unwrap(); // compressed size
            out.write_all(&(*claimed_size as u32).to_le_bytes())
                .unwrap(); // uncompressed size
            out.write_all(&(name.len() as u16).to_le_bytes()).unwrap(); // file name length
            out.write_all(&[0, 0]).unwrap(); // extra field length
            out.write_all(name.as_bytes()).unwrap(); // file name
            out.write_all(payload).unwrap(); // file data

            // Central directory header
            let mut cd = Vec::new();
            cd.write_all(b"PK\x01\x02").unwrap();
            cd.write_all(&[20, 0]).unwrap(); // version made by
            cd.write_all(&[20, 0]).unwrap(); // version needed
            cd.write_all(&[0, 0]).unwrap(); // general purpose bit flag
            cd.write_all(&[0, 0]).unwrap(); // compression method
            cd.write_all(&[0, 0]).unwrap(); // mod time
            cd.write_all(&[0, 0]).unwrap(); // mod date
            cd.write_all(&[0, 0, 0, 0]).unwrap(); // crc-32
            cd.write_all(&(payload.len() as u32).to_le_bytes()).unwrap(); // compressed size
            cd.write_all(&(*claimed_size as u32).to_le_bytes()).unwrap(); // uncompressed size
            cd.write_all(&(name.len() as u16).to_le_bytes()).unwrap(); // file name length
            cd.write_all(&[0, 0]).unwrap(); // extra field length
            cd.write_all(&[0, 0]).unwrap(); // comment length
            cd.write_all(&[0, 0]).unwrap(); // disk number start
            cd.write_all(&[0, 0]).unwrap(); // internal file attributes
            cd.write_all(&[0, 0, 0, 0]).unwrap(); // external file attributes
            cd.write_all(&(local_offset as u32).to_le_bytes()).unwrap(); // relative offset
            cd.write_all(name.as_bytes()).unwrap(); // file name
            cd_entries.push(cd);
        }

        let cd_offset = out.len();
        for cd in cd_entries {
            out.extend_from_slice(&cd);
        }
        let cd_size = out.len() - cd_offset;
        let entry_count = entries.len();

        // End of central directory
        out.write_all(b"PK\x05\x06").unwrap();
        out.write_all(&[0, 0]).unwrap(); // disk number
        out.write_all(&[0, 0]).unwrap(); // disk with cd
        out.write_all(&(entry_count as u16).to_le_bytes()).unwrap(); // entries on this disk
        out.write_all(&(entry_count as u16).to_le_bytes()).unwrap(); // total entries
        out.write_all(&(cd_size as u32).to_le_bytes()).unwrap(); // cd size
        out.write_all(&(cd_offset as u32).to_le_bytes()).unwrap(); // cd offset
        out.write_all(&[0, 0]).unwrap(); // comment length

        out
    }

    #[tokio::test]
    async fn test_zip_bomb_total_size_rejected() {
        let temp_dir = tempfile::tempdir().unwrap();
        let working_dir = temp_dir.path();
        let archive_path = working_dir.join("bomb.zip");

        // Build a valid ZIP with many entries each claiming 20MB uncompressed but 1 byte compressed
        // Total claimed > 1GB to trigger total size check
        let entry_count = 60;
        let claimed_per_entry: u64 = 20_000_000;
        let mut entries = Vec::new();
        for i in 0..entry_count {
            entries.push((format!("file{}.txt", i), claimed_per_entry, b"X".as_slice()));
        }
        let bomb = build_multi_entry_zip_bomb(&entries);
        std::fs::write(&archive_path, bomb).unwrap();

        let extract_params = Parameters(ArchiveParams {
            operation: "extract".to_string(),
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
        });
        let result = archive(extract_params, working_dir).await;
        assert!(
            result.is_err(),
            "Expected total size ZIP bomb to be rejected"
        );
        let err = result.unwrap_err();
        assert!(
            err.to_lowercase().contains("zip bomb")
                || err.to_lowercase().contains("total uncompressed"),
            "Error should mention ZIP bomb or total uncompressed size: {}",
            err
        );
    }

    #[tokio::test]
    async fn test_zip_bomb_zero_compressed_size_rejected() {
        let temp_dir = tempfile::tempdir().unwrap();
        let working_dir = temp_dir.path();
        let archive_path = working_dir.join("bomb.zip");

        // Build a ZIP entry with zero compressed size but non-zero uncompressed size
        let bomb = build_zip_bomb_entry("bomb.txt", 1000, b"");
        std::fs::write(&archive_path, bomb).unwrap();

        let extract_params = Parameters(ArchiveParams {
            operation: "extract".to_string(),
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
        });
        let result = archive(extract_params, working_dir).await;
        assert!(
            result.is_err(),
            "Expected zero-compressed-size ZIP bomb to be rejected"
        );
        let err = result.unwrap_err();
        assert!(
            err.to_lowercase().contains("zip bomb")
                || err.to_lowercase().contains("zero compressed size"),
            "Error should mention ZIP bomb or zero compressed size: {}",
            err
        );
    }

    /// 构造「源目录 + 空目录 + Unicode 文件名」测试素材。
    fn make_sources(work: &Path) -> (PathBuf, Vec<(String, Vec<u8>)>) {
        let src = work.join("src");
        std::fs::create_dir_all(src.join("empty")).unwrap();
        std::fs::create_dir_all(src.join("nested")).unwrap();
        std::fs::write(src.join("hello.txt"), b"hello archive").unwrap();
        std::fs::write(src.join("nested").join("data.bin"), b"\x00\x01\x02binary").unwrap();
        std::fs::write(src.join("中文文件.txt"), "中文内容".as_bytes()).unwrap();
        let expected = vec![
            ("hello.txt".to_string(), b"hello archive".to_vec()),
            (
                "nested/data.bin".to_string(),
                b"\x00\x01\x02binary".to_vec(),
            ),
            ("中文文件.txt".to_string(), "中文内容".as_bytes().to_vec()),
        ];
        (src, expected)
    }

    #[tokio::test]
    async fn test_tar_create_list_extract_roundtrip() {
        let work = tempfile::tempdir().unwrap();
        let (src, expected) = make_sources(work.path());
        assert_roundtrip(work.path(), "tar", std::slice::from_ref(&src), &expected).await;

        // 空目录往返（目录条目保留）
        let archive_path = work.path().join("roundtrip.tar");
        let dest = work.path().join("out-tar");
        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        assert!(
            dest.join("empty").is_dir(),
            "empty directory should survive roundtrip"
        );
        let listed = list(work.path(), &archive_path, None).await.unwrap();
        assert!(result_text(&listed).contains("empty"));
    }

    #[tokio::test]
    async fn test_compressed_tar_roundtrip_all_formats() {
        let work = tempfile::tempdir().unwrap();
        let (src, expected) = make_sources(work.path());
        for format in ["tar.gz", "tar.zst", "tar.xz", "tar.bz2"] {
            assert_roundtrip(work.path(), format, std::slice::from_ref(&src), &expected).await;
        }
    }

    #[tokio::test]
    async fn test_single_stream_roundtrip_all_formats() {
        let work = tempfile::tempdir().unwrap();
        let payload: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
        let src = work.path().join("data.bin");
        std::fs::write(&src, &payload).unwrap();

        for format in ["gz", "xz", "bz2", "zst"] {
            let archive_path = work.path().join(format!("data.bin.{}", format));
            let dest = work.path().join(format!("out-{}", format));
            create(
                work.path(),
                &archive_path,
                std::slice::from_ref(&src),
                Some(format),
                None,
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("create {} failed: {}", format, e));

            let listed = list(work.path(), &archive_path, None).await.unwrap();
            let json = result_text(&listed);
            let meta: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(meta[0]["size"].as_u64().unwrap(), payload.len() as u64);
            // ARCNET-05: the listed entry name is the extracted-output name
            // (the archive name with its compression suffix stripped).
            assert_eq!(meta[0]["name"].as_str().unwrap(), "data.bin");

            extract(work.path(), &archive_path, &dest, None)
                .await
                .unwrap_or_else(|e| panic!("extract {} failed: {}", format, e));
            assert_eq!(std::fs::read(dest.join("data.bin")).unwrap(), payload);
        }
    }

    #[tokio::test]
    async fn test_zip_compression_methods_roundtrip() {
        let work = tempfile::tempdir().unwrap();
        let (src, expected) = make_sources(work.path());
        for method in ["deflate", "zstd", "bzip2", "none"] {
            let archive_path = work.path().join(format!("method-{}.zip", method));
            let dest = work.path().join(format!("out-{}", method));
            create(
                work.path(),
                &archive_path,
                std::slice::from_ref(&src),
                Some("zip"),
                Some(method),
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("create zip/{} failed: {}", method, e));
            extract(work.path(), &archive_path, &dest, None)
                .await
                .unwrap_or_else(|e| panic!("extract zip/{} failed: {}", method, e));
            for (name, bytes) in &expected {
                let path = dest.join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
                assert_eq!(
                    &std::fs::read(&path).unwrap(),
                    bytes,
                    "content mismatch for {} in zip/{}",
                    name,
                    method
                );
            }
        }
    }

    #[tokio::test]
    async fn test_zip_readonly_and_unexposed_method_write_rejected() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"data").unwrap();
        let archive_path = work.path().join("readonly.zip");

        // zip 8.6 writer 对 LZMA/Deflate64 只读（解码可用、写入不可用）
        for method in ["lzma", "deflate64"] {
            let err = create(
                work.path(),
                &archive_path,
                std::slice::from_ref(&src),
                Some("zip"),
                Some(method),
                None,
            )
            .await
            .unwrap_err();
            assert!(err.contains("decoding-only"), "method {}: {}", method, err);
        }

        // PPMd 上游 writer 可写（zip 8.6.0 write.rs Ppmd 分支返回 Ok），本工具不开放
        let err = create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("zip"),
            Some("ppmd"),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("not exposed by this tool"),
            "method ppmd: {}",
            err
        );
    }

    /// PPMd 能力来自 zip crate 的 `ppmd` feature：本工具 create 不暴露 PPMd 写入，
    /// 但解码面已开放——直接用 zip crate 造 PPMd 条目，经 extract 读面验证内容一致。
    #[tokio::test]
    async fn test_zip_ppmd_read_supported() {
        use std::io::Write as _;
        let work = tempfile::tempdir().unwrap();
        let payload: &[u8] = b"ppmd read support";
        let archive_path = work.path().join("ppmd.zip");

        let file = std::fs::File::create(&archive_path).unwrap();
        let mut writer = ::zip::ZipWriter::new(file);
        let options = ::zip::write::SimpleFileOptions::default()
            .compression_method(::zip::CompressionMethod::Ppmd)
            .compression_level(Some(6));
        writer.start_file("ppmd.txt", options).unwrap();
        writer.write_all(payload).unwrap();
        writer.finish().unwrap();

        let dest = work.path().join("out-ppmd");
        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        assert_eq!(std::fs::read(dest.join("ppmd.txt")).unwrap(), payload);
    }

    #[tokio::test]
    async fn test_auto_detection_without_format_param() {
        let work = tempfile::tempdir().unwrap();
        let (src, expected) = make_sources(work.path());
        let archive_path = work.path().join("auto.tar.zst");
        let dest = work.path().join("out-auto");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("tar.zst"),
            None,
            None,
        )
        .await
        .unwrap();

        // list / extract 均不传 format → magic 自动判定
        let listed = list(work.path(), &archive_path, None).await.unwrap();
        assert!(result_text(&listed).contains("hello.txt"));
        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(dest.join("hello.txt")).unwrap(),
            expected[0].1
        );
    }

    #[tokio::test]
    async fn test_append_single_stream_rejected() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"data").unwrap();
        let archive_path = work.path().join("a.txt.gz");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("gz"),
            None,
            None,
        )
        .await
        .unwrap();

        let mut p = params("append", &archive_path);
        p.source_paths = Some(vec![src.to_string_lossy().to_string()]);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(err.contains("does not support append"), "{}", err);
    }

    #[tokio::test]
    async fn test_encryption_on_tar_family_rejected() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"data").unwrap();
        let archive_path = work.path().join("a.tar.gz");
        let err = create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("tar.gz"),
            None,
            Some("secret"),
        )
        .await
        .unwrap_err();
        assert!(err.contains("does not support encryption"), "{}", err);

        // 已有 tar.gz 上 extract 传 password → 同样拒绝（§4.3）
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("tar.gz"),
            None,
            None,
        )
        .await
        .unwrap();
        let mut p = params("extract", &archive_path);
        p.password = Some("secret".to_string());
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(err.contains("does not support encryption"), "{}", err);
    }

    #[tokio::test]
    async fn test_param_scope_rejected() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"data").unwrap();
        let archive_path = work.path().join("a.zip");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("zip"),
            None,
            None,
        )
        .await
        .unwrap();

        // include/overwrite 仅 extract；list_limit 仅 list；exclude 仅 create
        let mut p = params("create", &archive_path);
        p.source_paths = Some(vec![src.to_string_lossy().to_string()]);
        p.include = Some(vec!["*.txt".to_string()]);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("'include' is only supported for extract"),
            "{}",
            err
        );

        let mut p = params("create", &archive_path);
        p.source_paths = Some(vec![src.to_string_lossy().to_string()]);
        p.list_limit = Some(1);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("'list_limit' is only supported for list"),
            "{}",
            err
        );

        let mut p = params("extract", &archive_path);
        p.exclude = Some(vec!["*.log".to_string()]);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("'exclude' is only supported for create"),
            "{}",
            err
        );

        let mut p = params("list", &archive_path);
        p.overwrite = Some(false);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("'overwrite' is only supported for extract"),
            "{}",
            err
        );
    }

    #[tokio::test]
    async fn test_zip_append_roundtrip() {
        let work = tempfile::tempdir().unwrap();
        let one = work.path().join("one.txt");
        let two = work.path().join("two.txt");
        std::fs::write(&one, b"first").unwrap();
        std::fs::write(&two, b"second").unwrap();
        let archive_path = work.path().join("append.zip");

        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&one),
            Some("zip"),
            None,
            None,
        )
        .await
        .unwrap();
        let mut p = params("append", &archive_path);
        p.source_paths = Some(vec![two.to_string_lossy().to_string()]);
        archive(Parameters(p), work.path()).await.unwrap();

        let listed = list(work.path(), &archive_path, None).await.unwrap();
        let json = result_text(&listed);
        assert!(
            json.contains("one.txt") && json.contains("two.txt"),
            "{}",
            json
        );

        let dest = work.path().join("out");
        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        assert_eq!(std::fs::read(dest.join("one.txt")).unwrap(), b"first");
        assert_eq!(std::fs::read(dest.join("two.txt")).unwrap(), b"second");
    }

    #[tokio::test]
    async fn test_zip_aes256_create_extract_roundtrip() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("secret.txt");
        std::fs::write(&src, b"top secret payload").unwrap();
        let archive_path = work.path().join("secret.zip");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("zip"),
            None,
            Some("hunter2"),
        )
        .await
        .unwrap();

        // list 标记加密
        let listed = list(work.path(), &archive_path, None).await.unwrap();
        let entries: serde_json::Value = serde_json::from_str(&result_text(&listed)).unwrap();
        assert_eq!(entries[0]["is_encrypted"], serde_json::Value::Bool(true));

        // 无密码解压 → 明确报错
        let dest_no_pw = work.path().join("out-no-pw");
        let err = extract(work.path(), &archive_path, &dest_no_pw, None)
            .await
            .unwrap_err();
        assert!(err.contains("encrypted but no password"), "{}", err);

        // 带密码解压 → 内容一致
        let dest = work.path().join("out-pw");
        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.password = Some("hunter2".to_string());
        archive(Parameters(p), work.path()).await.unwrap();
        assert_eq!(
            std::fs::read(dest.join("secret.txt")).unwrap(),
            b"top secret payload"
        );
    }

    #[tokio::test]
    async fn test_zip_append_password_consistency() {
        let work = tempfile::tempdir().unwrap();
        let one = work.path().join("one.txt");
        let two = work.path().join("two.txt");
        std::fs::write(&one, b"first").unwrap();
        std::fs::write(&two, b"second").unwrap();
        let plain = work.path().join("plain.zip");
        let encrypted = work.path().join("encrypted.zip");

        create(
            work.path(),
            &plain,
            std::slice::from_ref(&one),
            Some("zip"),
            None,
            None,
        )
        .await
        .unwrap();
        create(
            work.path(),
            &encrypted,
            std::slice::from_ref(&one),
            Some("zip"),
            None,
            Some("pwd"),
        )
        .await
        .unwrap();

        // 明文档 + 密码 → 拒绝
        let mut p = params("append", &plain);
        p.source_paths = Some(vec![two.to_string_lossy().to_string()]);
        p.password = Some("pwd".to_string());
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("not encrypted but a password was provided"),
            "{}",
            err
        );

        // 加密档 + 无密码 → 拒绝
        let mut p = params("append", &encrypted);
        p.source_paths = Some(vec![two.to_string_lossy().to_string()]);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("encrypted but no password provided"),
            "{}",
            err
        );

        // 加密档 + 正确密码 → 成功
        let mut p = params("append", &encrypted);
        p.source_paths = Some(vec![two.to_string_lossy().to_string()]);
        p.password = Some("pwd".to_string());
        archive(Parameters(p), work.path()).await.unwrap();
    }

    #[tokio::test]
    async fn test_extract_include_filter() {
        let work = tempfile::tempdir().unwrap();
        let keep = work.path().join("keep.txt");
        let drop = work.path().join("drop.log");
        std::fs::write(&keep, b"keep me").unwrap();
        std::fs::write(&drop, b"drop me").unwrap();
        let archive_path = work.path().join("filter.zip");
        create(
            work.path(),
            &archive_path,
            &[keep.clone(), drop.clone()],
            Some("zip"),
            None,
            None,
        )
        .await
        .unwrap();

        let dest = work.path().join("out");
        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.include = Some(vec!["*.txt".to_string()]);
        archive(Parameters(p), work.path()).await.unwrap();
        assert!(dest.join("keep.txt").exists());
        assert!(!dest.join("drop.log").exists());
    }

    #[tokio::test]
    async fn test_extract_overwrite_false_skips_existing() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"original").unwrap();
        let archive_path = work.path().join("overwrite.zip");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("zip"),
            None,
            None,
        )
        .await
        .unwrap();

        let dest = work.path().join("out");
        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        std::fs::write(dest.join("a.txt"), b"locally modified").unwrap();

        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.overwrite = Some(false);
        let result = archive(Parameters(p), work.path()).await.unwrap();
        let text = result_text(&result);
        assert!(text.contains("skipped"), "{}", text);
        assert_eq!(
            std::fs::read(dest.join("a.txt")).unwrap(),
            b"locally modified"
        );

        // 默认（overwrite=true）覆盖
        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        assert_eq!(std::fs::read(dest.join("a.txt")).unwrap(), b"original");
    }

    #[tokio::test]
    async fn test_list_limit_truncates_with_notice() {
        let work = tempfile::tempdir().unwrap();
        let mut sources = Vec::new();
        for i in 0..3 {
            let path = work.path().join(format!("f{}.txt", i));
            std::fs::write(&path, b"x").unwrap();
            sources.push(path);
        }
        let archive_path = work.path().join("many.zip");
        create(
            work.path(),
            &archive_path,
            &sources,
            Some("zip"),
            None,
            None,
        )
        .await
        .unwrap();

        let mut p = params("list", &archive_path);
        p.list_limit = Some(2);
        let result = archive(Parameters(p), work.path()).await.unwrap();
        assert_eq!(
            result.content.len(),
            2,
            "truncation notice should be a second block"
        );
        let entries: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(entries.as_array().unwrap().len(), 2);
        let note = result.content[1].as_text().unwrap().text.clone();
        assert!(
            note.contains("truncated") && note.contains("of 3"),
            "{}",
            note
        );

        // 3 条目在默认上限（1000）下不触发条数截断
        let listed = list(work.path(), &archive_path, None).await.unwrap();
        let entries: serde_json::Value = serde_json::from_str(&result_text(&listed)).unwrap();
        assert_eq!(entries.as_array().unwrap().len(), 3);
    }

    fn entry(name: &str) -> ArchiveListEntry {
        ArchiveListEntry {
            name: name.to_string(),
            size: 1,
            compressed_size: 1,
            last_modified: String::new(),
            is_encrypted: None,
        }
    }

    #[test]
    fn test_apply_list_limit_semantics() {
        let entries: Vec<ArchiveListEntry> = (0..1005).map(|i| entry(&format!("f{}", i))).collect();
        // 默认 1000 → 截到 1000
        let (limited, truncated) = apply_list_limit(entries.clone(), DEFAULT_LIST_LIMIT);
        assert_eq!(limited.len(), 1000);
        assert!(truncated);
        // 显式 0 = 不限
        let (all, truncated) = apply_list_limit(entries.clone(), 0);
        assert_eq!(all.len(), 1005);
        assert!(!truncated);
        // 大值 = 不截断
        let (all, truncated) = apply_list_limit(entries, 100_000);
        assert_eq!(all.len(), 1005);
        assert!(!truncated);
    }

    /// 直接用 zip crate 造 1001 条目归档（避免 1001 次文件写入）。
    fn build_zip_with_entries(path: &Path, count: usize) {
        let file = std::fs::File::create(path).unwrap();
        let mut writer = ::zip::ZipWriter::new(file);
        let options = ::zip::write::SimpleFileOptions::default();
        for i in 0..count {
            writer.start_file(format!("f{}.txt", i), options).unwrap();
        }
        writer.finish().unwrap();
    }

    #[tokio::test]
    async fn test_list_default_limit_is_1000_end_to_end() {
        let work = tempfile::tempdir().unwrap();
        let archive_path = work.path().join("thousand.zip");
        build_zip_with_entries(&archive_path, 1001);

        // 不传 list_limit → 按默认 1000 截断（通知块自述 list_limit: 1000）
        let listed = list(work.path(), &archive_path, None).await.unwrap();
        assert_eq!(listed.content.len(), 2, "默认应触发截断提示块");
        let entries: serde_json::Value = serde_json::from_str(&result_text(&listed)).unwrap();
        let returned = entries.as_array().unwrap().len();
        assert!(
            (1..=1000).contains(&returned),
            "默认上限 1000 内，实际 {}",
            returned
        );
        let note = listed.content[1].as_text().unwrap().text.clone();
        assert!(
            note.contains("of 1001") && note.contains("list_limit: 1000"),
            "{}",
            note
        );

        // 显式 0 = 不限条数（字符上限仍兜底；通知块自述 list_limit: 0）
        let mut p = params("list", &archive_path);
        p.list_limit = Some(0);
        let result = archive(Parameters(p), work.path()).await.unwrap();
        assert_eq!(result.content.len(), 2, "字符上限仍会截断");
        let note = result.content[1].as_text().unwrap().text.clone();
        assert!(
            note.contains("of 1001") && note.contains("list_limit: 0"),
            "{}",
            note
        );
    }

    #[tokio::test]
    async fn test_list_is_encrypted_field() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"data").unwrap();
        let plain = work.path().join("plain.zip");
        let encrypted = work.path().join("encrypted.zip");
        let tar_path = work.path().join("a.tar");

        create(
            work.path(),
            &plain,
            std::slice::from_ref(&src),
            Some("zip"),
            None,
            None,
        )
        .await
        .unwrap();
        create(
            work.path(),
            &encrypted,
            std::slice::from_ref(&src),
            Some("zip"),
            None,
            Some("pwd"),
        )
        .await
        .unwrap();
        create(
            work.path(),
            &tar_path,
            std::slice::from_ref(&src),
            Some("tar"),
            None,
            None,
        )
        .await
        .unwrap();

        let entries: serde_json::Value = serde_json::from_str(&result_text(
            &list(work.path(), &plain, None).await.unwrap(),
        ))
        .unwrap();
        assert_eq!(entries[0]["is_encrypted"], serde_json::Value::Bool(false));

        let entries: serde_json::Value = serde_json::from_str(&result_text(
            &list(work.path(), &encrypted, None).await.unwrap(),
        ))
        .unwrap();
        assert_eq!(entries[0]["is_encrypted"], serde_json::Value::Bool(true));

        // tar 家族恒 None（序列化时省略）
        let tar_json = result_text(&list(work.path(), &tar_path, None).await.unwrap());
        assert!(!tar_json.contains("is_encrypted"), "{}", tar_json);
    }

    #[tokio::test]
    async fn test_create_exclude_patterns() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("keep.txt"), b"keep").unwrap();
        std::fs::write(src.join("drop.log"), b"drop").unwrap();

        for (format, ext) in [("zip", "zip"), ("tar.gz", "tar.gz")] {
            let archive_path = work.path().join(format!("exclude.{}", ext));
            let mut p = params("create", &archive_path);
            p.source_paths = Some(vec![src.to_string_lossy().to_string()]);
            p.format = Some(format.to_string());
            p.exclude = Some(vec!["*.log".to_string()]);
            archive(Parameters(p), work.path()).await.unwrap();

            let json = result_text(&list(work.path(), &archive_path, None).await.unwrap());
            assert!(json.contains("keep.txt"), "{}: {}", format, json);
            assert!(!json.contains("drop.log"), "{}: {}", format, json);
        }
    }

    #[tokio::test]
    async fn test_create_budget_exceeded() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("big.txt");
        std::fs::write(&src, vec![b'x'; 100]).unwrap();
        let archive_path = work.path().join("budget.zip");

        let mut p = params("create", &archive_path);
        p.source_paths = Some(vec![src.to_string_lossy().to_string()]);
        p.max_uncompressed = Some(10);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("would exceed the maximum total uncompressed size"),
            "{}",
            err
        );
    }

    #[tokio::test]
    async fn test_create_creates_missing_parent_directories() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("hello.txt");
        std::fs::write(&src, b"nested archive").unwrap();

        // 两级目录均不存在：create 必须自建父目录而不是报 OS 错误。
        let archive_path = work.path().join("out").join("sub").join("nested.zip");
        assert!(!archive_path.parent().unwrap().exists());

        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("zip"),
            None,
            None,
        )
        .await
        .expect("create must succeed when the parent directories are missing");

        assert!(
            archive_path.is_file(),
            "archive was not created at {}",
            archive_path.display()
        );
        assert!(
            archive_path.parent().unwrap().is_dir(),
            "parent directory was not created for {}",
            archive_path.display()
        );

        let json = result_text(&list(work.path(), &archive_path, None).await.unwrap());
        assert!(json.contains("hello.txt"), "{}", json);
    }

    #[tokio::test]
    async fn test_timeout_param_zero_disables_timeout() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"data").unwrap();
        let archive_path = work.path().join("timeout.zip");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("zip"),
            None,
            None,
        )
        .await
        .unwrap();

        let dest = work.path().join("out");
        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.timeout_secs = Some(0);
        archive(Parameters(p), work.path()).await.unwrap();
        assert!(dest.join("a.txt").exists());
    }

    /// 单条目 stored zip，name 为原始字节、UTF-8 flag 置 0（构造 GBK/CP437 名用例）。
    fn build_zip_raw_name(name: &[u8], data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let crc = crc.sum();
        let mut out = Vec::new();
        out.write_all(b"PK\x03\x04").unwrap();
        out.write_all(&[20, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&crc.to_le_bytes()).unwrap();
        out.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        out.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        out.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(name).unwrap();
        out.write_all(data).unwrap();

        let cd_offset = out.len();
        out.write_all(b"PK\x01\x02").unwrap();
        out.write_all(&[20, 0]).unwrap();
        out.write_all(&[20, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&crc.to_le_bytes()).unwrap();
        out.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        out.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
        out.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0, 0, 0]).unwrap();
        out.write_all(&[0, 0, 0, 0]).unwrap();
        out.write_all(name).unwrap();

        let cd_size = out.len() - cd_offset;
        out.write_all(b"PK\x05\x06").unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out.write_all(&[1, 0]).unwrap();
        out.write_all(&[1, 0]).unwrap();
        out.write_all(&(cd_size as u32).to_le_bytes()).unwrap();
        out.write_all(&(cd_offset as u32).to_le_bytes()).unwrap();
        out.write_all(&[0, 0]).unwrap();
        out
    }

    #[tokio::test]
    async fn test_zip_gbk_name_roundtrip() {
        let work = tempfile::tempdir().unwrap();
        let archive_path = work.path().join("gbk.zip");
        let (gbk_bytes, _, had_errors) = encoding_rs::GBK.encode("中文.txt");
        assert!(!had_errors);
        std::fs::write(
            &archive_path,
            build_zip_raw_name(gbk_bytes.as_ref(), b"gbk payload"),
        )
        .unwrap();

        // list 应解码为「中文.txt」而非 CP437 mojibake
        let listed = list(work.path(), &archive_path, None).await.unwrap();
        let json = result_text(&listed);
        assert!(json.contains("中文.txt"), "{}", json);
        assert!(!json.contains("╓╨╬─"), "CP437 mojibake leaked: {}", json);

        // extract 落盘名同样正确
        let dest = work.path().join("out");
        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(dest.join("中文.txt")).unwrap(),
            b"gbk payload"
        );
    }

    #[tokio::test]
    async fn test_zip_non_utf8_non_gbk_falls_back() {
        let work = tempfile::tempdir().unwrap();
        let archive_path = work.path().join("cp437.zip");
        // 0x82 是 GBK 前导字节但缺少合法尾字节 → GBK 解码失败，退回 CP437 结果
        std::fs::write(
            &archive_path,
            build_zip_raw_name(&[0x82, b'.', b't', b'x', b't'], b"legacy"),
        )
        .unwrap();
        let listed = list(work.path(), &archive_path, None).await.unwrap();
        let json = result_text(&listed);
        assert!(json.contains(".txt"), "{}", json);

        let dest = work.path().join("out");
        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        let names: Vec<String> = std::fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names.len(), 1);
        assert!(names[0].ends_with(".txt"), "{:?}", names);
    }

    #[tokio::test]
    async fn test_sevenz_roundtrip() {
        let work = tempfile::tempdir().unwrap();
        let (src, expected) = make_sources(work.path());
        let archive_path = work.path().join("roundtrip.7z");
        let dest = work.path().join("out-7z");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("7z"),
            None,
            None,
        )
        .await
        .unwrap();

        let listed = list(work.path(), &archive_path, None).await.unwrap();
        let json = result_text(&listed);
        for (name, _) in &expected {
            assert!(json.contains(name), "list missing {}: {}", name, json);
        }
        assert!(
            json.contains("is_encrypted"),
            "7z list should expose is_encrypted"
        );
        assert!(json.contains("\"is_encrypted\": false"), "{}", json);

        extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap();
        for (name, bytes) in &expected {
            let path = dest.join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
            assert_eq!(&std::fs::read(&path).unwrap(), bytes, "{}", name);
        }
        assert!(dest.join("empty").is_dir(), "空目录应保留");
    }

    #[tokio::test]
    async fn test_sevenz_aes256_roundtrip_and_password_errors() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("secret.txt");
        std::fs::write(&src, b"top secret 7z").unwrap();
        let archive_path = work.path().join("secret.7z");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("7z"),
            None,
            Some("pwd7z"),
        )
        .await
        .unwrap();

        // 内容为 AES-256；头是否加密取决于库的尺寸启发式（小档案可能保留明文头）
        let dest_no_pw = work.path().join("out-no-pw");
        let err = extract(work.path(), &archive_path, &dest_no_pw, None)
            .await
            .unwrap_err();
        assert!(
            err.contains("decrypt") || err.contains("password") || err.contains("encrypted"),
            "{}",
            err
        );
        assert!(!err.contains("pwd7z"), "password leaked: {}", err);

        // 错误密码 → 明确报错且不泄露密码
        let mut p = params("extract", &archive_path);
        p.destination = Some(dest_no_pw.to_string_lossy().to_string());
        p.password = Some("bogus-pass-xyz".to_string());
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("decrypt") || err.contains("password") || err.contains("encrypted"),
            "{}",
            err
        );
        assert!(!err.contains("bogus-pass-xyz"), "password leaked: {}", err);

        // 正确密码 list + extract
        let mut p = params("list", &archive_path);
        p.password = Some("pwd7z".to_string());
        let listed = archive(Parameters(p), work.path()).await.unwrap();
        let json = result_text(&listed);
        assert!(json.contains("secret.txt"), "{}", json);
        assert!(json.contains("\"is_encrypted\": true"), "{}", json);

        let dest = work.path().join("out-pw");
        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.password = Some("pwd7z".to_string());
        archive(Parameters(p), work.path()).await.unwrap();
        assert_eq!(
            std::fs::read(dest.join("secret.txt")).unwrap(),
            b"top secret 7z"
        );
    }

    #[tokio::test]
    async fn test_sevenz_header_encrypted_requires_password() {
        // 前提：sevenz-rust2 的头加密是尺寸启发式——3 条目目录的头足够大而触发加密；
        // 上游启发式若变化本测试可能失效（P3①，记 done.md 遗留）。
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..3 {
            std::fs::write(src.join(format!("entry_{}.txt", i)), b"x").unwrap();
        }
        let archive_path = work.path().join("hdr.7z");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("7z"),
            None,
            Some("pwd7z"),
        )
        .await
        .unwrap();

        // 目录源的头加密可被触发 → 无密码 list 明确报错
        let err = list(work.path(), &archive_path, None).await.unwrap_err();
        assert!(err.contains("encrypted"), "{}", err);

        let mut p = params("list", &archive_path);
        p.password = Some("pwd7z".to_string());
        let listed = archive(Parameters(p), work.path()).await.unwrap();
        assert!(result_text(&listed).contains("entry_0.txt"));
    }

    #[tokio::test]
    async fn test_sevenz_wrong_password_preserves_existing_files() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("secret.txt");
        std::fs::write(&src, b"new content from archive").unwrap();
        let archive_path = work.path().join("secret.7z");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("7z"),
            None,
            Some("pwd7z"),
        )
        .await
        .unwrap();

        // dest 预置既有文件（P1-1 回归：错密码不得截断它）
        let dest = work.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let existing = dest.join("secret.txt");
        std::fs::write(&existing, b"GOOD EXISTING CONTENT").unwrap();

        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.password = Some("bogus-pass-xyz".to_string());
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("decrypt") || err.contains("password") || err.contains("Corrupted"),
            "{}",
            err
        );
        assert_eq!(
            std::fs::read(&existing).unwrap(),
            b"GOOD EXISTING CONTENT",
            "existing file must not be truncated on wrong password"
        );
        let leftover: Vec<String> = std::fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name.contains(".part") || name.starts_with(".archive-part-"))
            .collect();
        assert!(
            leftover.is_empty(),
            "temp part files must be cleaned: {:?}",
            leftover
        );

        // 正确密码 → 正常覆盖
        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.password = Some("pwd7z".to_string());
        archive(Parameters(p), work.path()).await.unwrap();
        assert_eq!(
            std::fs::read(&existing).unwrap(),
            b"new content from archive"
        );
    }

    #[tokio::test]
    async fn test_sevenz_empty_password_create_rejected() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"data").unwrap();
        let archive_path = work.path().join("empty-pwd.7z");
        let err = create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("7z"),
            None,
            Some(""),
        )
        .await
        .unwrap_err();
        assert!(err.contains("must not be empty"), "{}", err);
        assert!(
            !archive_path.exists(),
            "half-written 7z archive must be cleaned up"
        );
    }

    #[tokio::test]
    async fn test_sevenz_append_rejected_and_auto_detection() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("a.txt");
        std::fs::write(&src, b"data").unwrap();
        let archive_path = work.path().join("auto.7z");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("7z"),
            None,
            None,
        )
        .await
        .unwrap();

        // auto 判定（magic 37 7A BC AF 27 1C）
        let listed = list(work.path(), &archive_path, None).await.unwrap();
        assert!(result_text(&listed).contains("a.txt"));

        // append 不支持
        let mut p = params("append", &archive_path);
        p.source_paths = Some(vec![src.to_string_lossy().to_string()]);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(err.contains("does not support append"), "{}", err);
    }

    /// 标准 CRC-32（ISO-HDLC，同 crc32fast）：夹具自算，不引入新依赖。
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    /// 7z 头的 REAL_UINT64 变长编码（首字节高位标记后续字节数）。
    fn write_7z_u64(out: &mut Vec<u8>, value: u64) {
        let mut first = 0u8;
        let mut i = 0usize;
        while i < 8 {
            if value < (1u64 << (7 * (i + 1))) {
                first |= (value >> (8 * i)) as u8;
                break;
            }
            first |= 0x80u8 >> i;
            i += 1;
        }
        out.push(first);
        for j in 0..i {
            out.push((value >> (8 * j)) as u8);
        }
    }

    /// TD-1 审查 P2-1 回归：夹具编码必须与 `sevenz-rust2::read_u64` 往返一致
    /// （曾经的 `for j in 1..=i` 把 ≥128 的声明尺寸整体右移 8 位）。
    #[test]
    fn test_write_7z_u64_roundtrip_matches_reader() {
        /// `sevenz-rust2 0.11` `reader.rs::read_u64` 的等价实现。
        fn read_u64(bytes: &[u8]) -> (u64, usize) {
            let first = bytes[0] as u64;
            let mut mask = 0x80u64;
            let mut value = 0u64;
            let mut used = 1usize;
            for i in 0..8 {
                if (first & mask) == 0 {
                    return (value | ((first & (mask - 1)) << (8 * i)), used);
                }
                value |= (bytes[used] as u64) << (8 * i);
                used += 1;
                mask >>= 1;
            }
            (value, used)
        }

        for value in [
            0u64,
            1,
            127,
            128,
            255,
            16_383,
            16_384,
            2_000_000,
            200_000_000,
            u32::MAX as u64,
            u64::MAX,
        ] {
            let mut encoded = Vec::new();
            write_7z_u64(&mut encoded, value);
            let (decoded, used) = read_u64(&encoded);
            assert_eq!(decoded, value, "declared size {value} must round-trip");
            assert_eq!(used, encoded.len(), "no trailing bytes for {value}");
        }
    }

    /// 手工构造最小 7z（Copy 编码器 + 单条目）：头部声明 `declared_size`，
    /// 实际打包数据仅 `payload` 字节 —— 对齐 zip 侧伪造头 bomb 夹具手法。
    fn build_forged_sevenz(declared_size: u64, payload: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut header = Vec::new();
        header.write_all(&[0x01]).unwrap(); // K_HEADER
        header.write_all(&[0x04]).unwrap(); // K_MAIN_STREAMS_INFO
        header.write_all(&[0x06]).unwrap(); // K_PACK_INFO
        write_7z_u64(&mut header, 0); // packPos
        write_7z_u64(&mut header, 1); // numPackStreams
        header.write_all(&[0x09]).unwrap(); // K_SIZE
        write_7z_u64(&mut header, payload.len() as u64);
        header.write_all(&[0x00]).unwrap(); // K_END
        header.write_all(&[0x07]).unwrap(); // K_UNPACK_INFO
        header.write_all(&[0x0B]).unwrap(); // K_FOLDER
        write_7z_u64(&mut header, 1); // numFolders
        header.write_all(&[0x00]).unwrap(); // external
        write_7z_u64(&mut header, 1); // numCoders
        header.write_all(&[0x01]).unwrap(); // coder 标志：1 字节 ID、simple、无属性
        header.write_all(&[0x00]).unwrap(); // 方法 ID：Copy
        header.write_all(&[0x0C]).unwrap(); // K_CODERS_UNPACK_SIZE
        write_7z_u64(&mut header, declared_size); // 伪造声明尺寸
        header.write_all(&[0x0A]).unwrap(); // K_CRC
        header.write_all(&[0x01]).unwrap(); // 全部已定义
        header.write_all(&0u32.to_le_bytes()).unwrap();
        header.write_all(&[0x00]).unwrap(); // K_END
        header.write_all(&[0x08]).unwrap(); // K_SUB_STREAMS_INFO
        header.write_all(&[0x0D]).unwrap(); // K_NUM_UNPACK_STREAM
        write_7z_u64(&mut header, 1);
        header.write_all(&[0x00]).unwrap(); // K_END
        header.write_all(&[0x00]).unwrap(); // K_END（streams info 结束）
        header.write_all(&[0x05]).unwrap(); // K_FILES_INFO
        write_7z_u64(&mut header, 1); // numFiles
        let name: Vec<u8> = "bomb.txt"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .chain([0u8, 0u8])
            .collect();
        header.write_all(&[0x11]).unwrap(); // K_NAME
        write_7z_u64(&mut header, name.len() as u64 + 1); // 含 external 字节
        header.write_all(&[0x00]).unwrap(); // external
        header.write_all(&name).unwrap();
        header.write_all(&[0x00]).unwrap(); // files info K_END
        header.write_all(&[0x00]).unwrap(); // header K_END

        let mut out = Vec::new();
        out.extend_from_slice(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]); // 7z magic
        out.extend_from_slice(&[0x00, 0x04]); // version
        let mut start_header = Vec::new();
        start_header.extend_from_slice(&(payload.len() as u64).to_le_bytes()); // nextHeaderOffset
        start_header.extend_from_slice(&(header.len() as u64).to_le_bytes()); // nextHeaderSize
        start_header.extend_from_slice(&crc32(&header).to_le_bytes()); // nextHeaderCRC
        out.extend_from_slice(&crc32(&start_header).to_le_bytes());
        out.extend_from_slice(&start_header);
        out.extend_from_slice(payload);
        out.extend_from_slice(&header);
        out
    }

    /// 目录内 `.part` 临时文件（失败后必须为空）。
    fn part_files(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
                    .filter(|name| name.contains(".part") || name.starts_with(".archive-part-"))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 3c P2-2：7z 伪造头（声明超大尺寸）→ 单条预检拒绝。
    #[tokio::test]
    async fn test_sevenz_forged_header_entry_bomb_rejected() {
        let work = tempfile::tempdir().unwrap();
        let archive_path = work.path().join("forged-entry.7z");
        // 声明 200 MB > 单条上限 100 MB，实际数据仅 1 字节
        std::fs::write(&archive_path, build_forged_sevenz(200_000_000, b"x")).unwrap();

        let dest = work.path().join("out");
        let err = extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap_err();
        assert!(err.contains("exceeds maximum uncompressed size"), "{}", err);
        assert!(!dest.exists(), "预检拒绝时不应创建 dest");
    }

    /// 3c P2-2：7z 伪造头 → 总量预检拒绝（单条低于上限、总量超 `max_uncompressed`）。
    #[tokio::test]
    async fn test_sevenz_forged_header_total_bomb_rejected() {
        let work = tempfile::tempdir().unwrap();
        let archive_path = work.path().join("forged-total.7z");
        std::fs::write(&archive_path, build_forged_sevenz(2_000_000, b"x")).unwrap();

        let dest = work.path().join("out");
        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.max_uncompressed = Some(1_000_000);
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(
            err.contains("Total uncompressed size exceeds maximum"),
            "{}",
            err
        );
        assert!(!dest.exists(), "预检拒绝时不应创建 dest");
    }

    /// 7z 偶发定化：错密码可能让 LZMA2 首字节解出 0x00（结束标记），库解码器
    /// 返回干净 EOF 且 CRC 校验被跳过（remaining > 0）→ 静默写出 0/短文件。
    /// 夹具「声明 100 字节、实际 1 字节」确定性复现该短读路径。
    #[tokio::test]
    async fn test_sevenz_short_decode_rejected_and_preserves_existing() {
        let work = tempfile::tempdir().unwrap();
        let archive_path = work.path().join("short.7z");
        std::fs::write(&archive_path, build_forged_sevenz(100, b"x")).unwrap();

        let dest = work.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let existing = dest.join("bomb.txt");
        std::fs::write(&existing, b"GOOD EXISTING CONTENT").unwrap();

        let err = extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap_err();
        assert!(
            err.contains("decoded 1 bytes") && err.contains("declares 100"),
            "{}",
            err
        );
        assert_eq!(
            std::fs::read(&existing).unwrap(),
            b"GOOD EXISTING CONTENT",
            "短读不得覆盖既有文件"
        );
        assert!(part_files(&dest).is_empty(), "{:?}", part_files(&dest));
    }

    /// append 错密码拒绝（3b P2-1）：不再产生「各条目密码不同」的归档。
    #[tokio::test]
    async fn test_zip_append_wrong_password_rejected_and_correct_password_roundtrip() {
        let work = tempfile::tempdir().unwrap();
        let one = work.path().join("one.txt");
        let two = work.path().join("two.txt");
        std::fs::write(&one, b"first").unwrap();
        std::fs::write(&two, b"second").unwrap();
        let archive_path = work.path().join("encrypted.zip");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&one),
            Some("zip"),
            None,
            Some("pwd"),
        )
        .await
        .unwrap();
        let before = std::fs::read(&archive_path).unwrap();

        // 错密码 → 明确报错、不泄露密码、归档字节不变
        let mut p = params("append", &archive_path);
        p.source_paths = Some(vec![two.to_string_lossy().to_string()]);
        p.password = Some("wrong-password".to_string());
        let err = archive(Parameters(p), work.path()).await.unwrap_err();
        assert!(err.contains("wrong password"), "{}", err);
        assert!(!err.contains("wrong-password"), "password leaked: {}", err);
        assert_eq!(
            std::fs::read(&archive_path).unwrap(),
            before,
            "拒绝时归档必须零改动"
        );

        // 正确密码 → append 成功且可解压出两条
        let mut p = params("append", &archive_path);
        p.source_paths = Some(vec![two.to_string_lossy().to_string()]);
        p.password = Some("pwd".to_string());
        archive(Parameters(p), work.path()).await.unwrap();

        let dest = work.path().join("out");
        let mut p = params("extract", &archive_path);
        p.destination = Some(dest.to_string_lossy().to_string());
        p.password = Some("pwd".to_string());
        archive(Parameters(p), work.path()).await.unwrap();
        assert_eq!(std::fs::read(dest.join("one.txt")).unwrap(), b"first");
        assert_eq!(std::fs::read(dest.join("two.txt")).unwrap(), b"second");
    }

    /// 临时文件统一（zip）：损坏 stored 条目 → 读取 CRC 失败，既有文件不变。
    #[tokio::test]
    async fn test_zip_corrupt_archive_does_not_truncate_existing_file() {
        let work = tempfile::tempdir().unwrap();
        let payload = b"ZIP-STORED-PAYLOAD-0123456789".repeat(4);
        let src = work.path().join("payload.bin");
        std::fs::write(&src, &payload).unwrap();
        let archive_path = work.path().join("stored.zip");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("zip"),
            Some("none"),
            None,
        )
        .await
        .unwrap();

        // 破坏 stored 数据（central directory 完好 → 条目可打开，读取时 CRC 失败）
        let mut bytes = std::fs::read(&archive_path).unwrap();
        let pos = bytes
            .windows(payload.len())
            .position(|w| w == payload.as_slice())
            .expect("stored payload not found");
        bytes[pos] ^= 0xFF;
        std::fs::write(&archive_path, &bytes).unwrap();

        let dest = work.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let existing = dest.join("payload.bin");
        std::fs::write(&existing, b"GOOD EXISTING CONTENT").unwrap();

        let err = extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap_err();
        assert!(!err.is_empty(), "损坏 zip 必须报错");
        assert_eq!(
            std::fs::read(&existing).unwrap(),
            b"GOOD EXISTING CONTENT",
            "{}",
            err
        );
        assert!(part_files(&dest).is_empty(), "{:?}", part_files(&dest));
    }

    /// 临时文件统一（tar）：数据区被截断 → 声明尺寸核对报错，既有文件不变。
    #[tokio::test]
    async fn test_tar_truncated_archive_does_not_truncate_existing_file() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("payload.bin");
        std::fs::write(&src, vec![b'T'; 1024]).unwrap();
        let archive_path = work.path().join("trunc.tar");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("tar"),
            None,
            None,
        )
        .await
        .unwrap();

        // 保留 512 字节头 + 100 字节数据（声明 1024）
        let mut bytes = std::fs::read(&archive_path).unwrap();
        assert!(bytes.len() > 612);
        bytes.truncate(512 + 100);
        std::fs::write(&archive_path, &bytes).unwrap();

        let dest = work.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let existing = dest.join("payload.bin");
        std::fs::write(&existing, b"GOOD EXISTING CONTENT").unwrap();

        let err = extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap_err();
        assert!(!err.is_empty(), "截断 tar 必须报错");
        assert_eq!(
            std::fs::read(&existing).unwrap(),
            b"GOOD EXISTING CONTENT",
            "{}",
            err
        );
        assert!(part_files(&dest).is_empty(), "{:?}", part_files(&dest));
    }

    /// 临时文件统一（tar.gz）：压缩流被截断 → 报错，既有文件不变。
    #[tokio::test]
    async fn test_tar_gz_truncated_archive_does_not_truncate_existing_file() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("payload.bin");
        std::fs::write(&src, vec![b'G'; 8192]).unwrap();
        let archive_path = work.path().join("trunc.tar.gz");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("tar.gz"),
            None,
            None,
        )
        .await
        .unwrap();

        let mut bytes = std::fs::read(&archive_path).unwrap();
        bytes.truncate(bytes.len() / 2);
        std::fs::write(&archive_path, &bytes).unwrap();

        let dest = work.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let existing = dest.join("payload.bin");
        std::fs::write(&existing, b"GOOD EXISTING CONTENT").unwrap();

        let err = extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap_err();
        assert!(!err.is_empty(), "截断 tar.gz 必须报错");
        assert_eq!(
            std::fs::read(&existing).unwrap(),
            b"GOOD EXISTING CONTENT",
            "{}",
            err
        );
        assert!(part_files(&dest).is_empty(), "{:?}", part_files(&dest));
    }

    /// 临时文件统一（单流 gz）：压缩流被截断 → 报错，既有文件不变。
    #[tokio::test]
    async fn test_single_stream_truncated_archive_does_not_truncate_existing_file() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("data");
        std::fs::write(&src, vec![b'S'; 8192]).unwrap();
        let archive_path = work.path().join("data.gz");
        create(
            work.path(),
            &archive_path,
            std::slice::from_ref(&src),
            Some("gz"),
            None,
            None,
        )
        .await
        .unwrap();

        let mut bytes = std::fs::read(&archive_path).unwrap();
        bytes.truncate(bytes.len() / 2);
        std::fs::write(&archive_path, &bytes).unwrap();

        let dest = work.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let existing = dest.join("data");
        std::fs::write(&existing, b"GOOD EXISTING CONTENT").unwrap();

        let err = extract(work.path(), &archive_path, &dest, None)
            .await
            .unwrap_err();
        assert!(!err.is_empty(), "截断 gz 必须报错");
        assert_eq!(
            std::fs::read(&existing).unwrap(),
            b"GOOD EXISTING CONTENT",
            "{}",
            err
        );
        assert!(part_files(&dest).is_empty(), "{:?}", part_files(&dest));
    }
}
