use crate::tool_err;
use crate::utils::file_utils::{
    ensure_path_within_working_dir, resolve_write_path, strip_unc_prefix,
};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

fn resolve_target_rename(target_path: &Path) -> Option<std::path::PathBuf> {
    let stem = target_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = target_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{}", e))
        .unwrap_or_default();
    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
    let mut counter = 1u32;
    loop {
        let new_name = format!("{}({}){}", stem, counter, ext);
        let new_path = parent.join(&new_name);
        if !new_path.exists() {
            return Some(new_path);
        }
        if counter > 999 {
            return None;
        }
        counter += 1;
    }
}

fn resolve_target_conflict(
    target_path: &Path,
    conflict_resolution: &str,
    resolve_by_overwrite: bool,
) -> Option<std::path::PathBuf> {
    if !target_path.exists() || resolve_by_overwrite {
        return Some(target_path.to_path_buf());
    }
    if conflict_resolution == "rename" {
        return resolve_target_rename(target_path);
    }
    None
}

async fn move_copy_fallback(
    source_path: &Path,
    target_path: &Path,
    action: String,
    source: String,
    rename_err: std::io::Error,
) -> FileOpsResult {
    match tokio::fs::copy(source_path, target_path).await {
        Ok(_) => match tokio::fs::remove_file(source_path).await {
            Ok(_) => FileOpsResult {
                action,
                source: strip_unc_prefix(&source_path.to_string_lossy()),
                success: true,
                error: None,
                message: Some(format!(
                    "File '{}' moved to '{}' successfully (cross-filesystem).",
                    strip_unc_prefix(&source_path.to_string_lossy()),
                    strip_unc_prefix(&target_path.to_string_lossy())
                )),
            },
            Err(remove_err) => FileOpsResult {
                action,
                source: strip_unc_prefix(&source_path.to_string_lossy()),
                success: false,
                error: Some(format!(
                    "Copied to target but failed to remove source: {}",
                    remove_err
                )),
                message: None,
            },
        },
        Err(copy_err) if copy_err.kind() == std::io::ErrorKind::NotFound => FileOpsResult {
            action,
            source: strip_unc_prefix(&source_path.to_string_lossy()),
            success: false,
            error: Some(format!("Source file '{}' does not exist", source)),
            message: None,
        },
        Err(copy_err) => FileOpsResult {
            action,
            source: strip_unc_prefix(&source_path.to_string_lossy()),
            success: false,
            error: Some(format!(
                "Failed to move file: {} (rename failed: {})",
                copy_err, rename_err
            )),
            message: None,
        },
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FileOpsOperation {
    /// Operation to perform: copy, move, delete, rename
    #[schemars(description = "Operation: copy, move, delete, or rename")]
    pub action: String,
    /// Source file path (required for all actions)
    #[schemars(description = "Source file path")]
    pub source: String,
    /// Target path (required for copy/move) or new name (required for rename)
    #[schemars(description = "Target path or new name (for copy/move/rename)")]
    pub target: Option<String>,
    /// Overwrite if destination exists (default: false, for copy/move)
    #[schemars(description = "Overwrite if destination exists (default: false)")]
    pub overwrite: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FileOpsParams {
    /// List of file operations to perform concurrently
    #[schemars(description = "List of file operations to perform concurrently")]
    pub operations: Vec<FileOpsOperation>,
    /// Dry run: preview operations without executing (default: false)
    #[schemars(description = "Dry run: preview operations without executing (default: false)")]
    pub dry_run: Option<bool>,
    /// Conflict resolution strategy: "skip" (default), "overwrite", or "rename"
    #[schemars(description = "Conflict resolution: skip (default), overwrite, or rename")]
    pub conflict_resolution: Option<String>,
}

#[derive(Debug, Serialize)]
struct FileOpsResult {
    action: String,
    source: String,
    success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

pub async fn file_ops(
    params: Parameters<FileOpsParams>,
    working_dir: &Path,
) -> Result<CallToolResult, String> {
    let params = params.0;
    let dry_run = params.dry_run.unwrap_or(false);
    let conflict_resolution = params
        .conflict_resolution
        .as_deref()
        .unwrap_or("skip")
        .to_lowercase();

    if !["skip", "overwrite", "rename"].contains(&conflict_resolution.as_str()) {
        return Err(format!(
            "Invalid conflict_resolution: '{}'. Supported: skip, overwrite, rename",
            conflict_resolution
        ));
    }

    // WARNING: concurrent operations on overlapping files (e.g., reading a file
    // that another concurrent operation moves or deletes) may produce unexpected
    // results. Operations are sorted to process reads (copies) before writes
    // (moves/deletes) to reduce, but not eliminate, this risk.
    let mut ops = params.operations;
    ops.sort_by_key(|op| match op.action.to_lowercase().as_str() {
        "copy" => 0,
        "move" | "delete" | "rename" => 1,
        _ => 2,
    });

    let mut futures = Vec::new();
    for op in ops {
        futures.push(process_single_op(
            op,
            working_dir,
            dry_run,
            conflict_resolution.clone(),
        ));
    }

    let results = futures::future::join_all(futures).await;

    let json = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(json),
    ]))
}

async fn process_single_op(
    op: FileOpsOperation,
    working_dir: &Path,
    dry_run: bool,
    conflict_resolution: String,
) -> FileOpsResult {
    let FileOpsOperation {
        action,
        source,
        target,
        overwrite,
    } = op;
    tracing::info!(action = %action, source = %source, target = ?target, "FileOps executing");
    let action_str = action.to_lowercase();
    let source_path_raw = Path::new(&source);
    let overwrite_flag = overwrite.unwrap_or(false);
    let resolve_by_overwrite = conflict_resolution == "overwrite" || overwrite_flag;

    // Security check for source
    let source_path = match ensure_path_within_working_dir(source_path_raw, working_dir) {
        Ok(p) => p,
        Err(e) => {
            return FileOpsResult {
                action,
                source,
                success: false,
                error: Some(e),
                message: None,
            }
        }
    };

    if !source_path.exists() {
        return FileOpsResult {
            action,
            source: strip_unc_prefix(&source_path.to_string_lossy()),
            success: false,
            error: Some(format!("Source file '{}' does not exist", source)),
            message: None,
        };
    }

    let result = match action_str.as_str() {
        "copy" => {
            if dry_run {
                return FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: true,
                    error: None,
                    message: Some(format!(
                        "[DRY RUN] Would copy '{}' to '{}'",
                        strip_unc_prefix(&source_path.to_string_lossy()),
                        target.as_deref().unwrap_or("?")
                    )),
                };
            }
            if source_path.is_dir() {
                return FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: false,
                    error: Some(format!("Source '{}' is a directory. Directory copy is not supported; use individual file copy operations instead.", source)),
                    message: None,
                };
            }
            let target = match target.as_deref() {
                Some(t) => t,
                None => {
                    return FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some("'target' is required for copy operation".to_string()),
                        message: None,
                    }
                }
            };
            let target_path = match resolve_write_path(target, working_dir).await {
                Ok(p) => p,
                Err(e) => {
                    return FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(e),
                        message: None,
                    }
                }
            };

            // Try atomic copy by opening target with create_new, then streaming content.
            // This closes the TOCTOU window that exists when we check existence before copying.
            let atomic_copy = async {
                let mut target_file = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target_path)
                    .await?;
                let mut source_file = tokio::fs::File::open(&source_path).await?;
                tokio::io::copy(&mut source_file, &mut target_file).await?;
                Ok::<_, std::io::Error>(())
            };

            match atomic_copy.await {
                Ok(_) => FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: true,
                    error: None,
                    message: Some(format!(
                        "File '{}' copied to '{}' successfully.",
                        strip_unc_prefix(&source_path.to_string_lossy()),
                        strip_unc_prefix(&target_path.to_string_lossy())
                    )),
                },
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if resolve_by_overwrite {
                        if let Err(rm_err) = tokio::fs::remove_file(&target_path).await {
                            return FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: false,
                                error: Some(tool_err!(
                                    "remove existing file for overwrite",
                                    rm_err
                                )),
                                message: None,
                            };
                        }
                        match tokio::fs::copy(&source_path, &target_path).await {
                            Ok(_) => FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: true,
                                error: None,
                                message: Some(format!(
                                    "File '{}' copied to '{}' successfully (overwrite).",
                                    strip_unc_prefix(&source_path.to_string_lossy()),
                                    strip_unc_prefix(&target_path.to_string_lossy())
                                )),
                            },
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: false,
                                error: Some(format!("Source file '{}' does not exist", source)),
                                message: None,
                            },
                            Err(e) => FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: false,
                                error: Some(tool_err!("copy file", e)),
                                message: None,
                            },
                        }
                    } else if conflict_resolution == "rename" {
                        let renamed_target = resolve_target_rename(&target_path);
                        match renamed_target {
                            Some(new_path) => {
                                if let Some(parent) = new_path.parent() {
                                    if let Err(e) = tokio::fs::create_dir_all(parent).await {
                                        return FileOpsResult {
                                            action,
                                            source: strip_unc_prefix(&source_path.to_string_lossy()),
                                            success: false,
                                            error: Some(tool_err!("create parent directories", e)),
                                            message: None,
                                        };
                                    }
                                }
                                match tokio::fs::copy(&source_path, &new_path).await {
                                    Ok(_) => FileOpsResult {
                                        action,
                                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                                        success: true,
                                        error: None,
                                        message: Some(format!(
                                            "File '{}' copied to '{}' successfully (auto-renamed).",
                                            strip_unc_prefix(&source_path.to_string_lossy()),
                                            strip_unc_prefix(&new_path.to_string_lossy())
                                        )),
                                    },
                                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileOpsResult {
                                        action,
                                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                                        success: false,
                                        error: Some(format!("Source file '{}' does not exist", source)),
                                        message: None,
                                    },
                                    Err(e) => FileOpsResult {
                                        action,
                                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                                        success: false,
                                        error: Some(tool_err!("copy file", e)),
                                        message: None,
                                    },
                                }
                            }
                            None => FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: false,
                                error: Some(format!("Destination file '{}' already exists and auto-rename exhausted 999 attempts.", target)),
                                message: None,
                            },
                        }
                    } else {
                        FileOpsResult {
                            action,
                            source: strip_unc_prefix(&source_path.to_string_lossy()),
                            success: false,
                            error: Some(format!("Destination file '{}' already exists. Set overwrite=true or conflict_resolution=rename to resolve.", target)),
                            message: None,
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: false,
                    error: Some(format!("Source file '{}' does not exist", source)),
                    message: None,
                },
                Err(e) => FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: false,
                    error: Some(tool_err!("copy file", e)),
                    message: None,
                },
            }
        }
        "move" => {
            if dry_run {
                return FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: true,
                    error: None,
                    message: Some(format!(
                        "[DRY RUN] Would move '{}' to '{}'",
                        strip_unc_prefix(&source_path.to_string_lossy()),
                        target.as_deref().unwrap_or("?")
                    )),
                };
            }
            if source_path.is_dir() {
                return FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: false,
                    error: Some(format!("Source '{}' is a directory. Directory move is not supported; use individual file move operations instead.", source)),
                    message: None,
                };
            }
            let target = match target.as_deref() {
                Some(t) => t,
                None => {
                    return FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some("'target' is required for move operation".to_string()),
                        message: None,
                    }
                }
            };
            let target_path = match resolve_write_path(target, working_dir).await {
                Ok(p) => p,
                Err(e) => {
                    return FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(e),
                        message: None,
                    };
                }
            };

            // NOTE: resolve_target_conflict checks target existence before rename.
            // This leaves a TOCTOU window: another process could create the target
            // between the check and the rename. On Unix, rename() overwrites existing
            // targets; on Windows, rename() fails with AlreadyExists, which we handle
            // reactively below. A fully atomic noreplace rename requires platform-specific
            // APIs (e.g., renameat2 on Linux) not available in std.
            let target_path =
                resolve_target_conflict(&target_path, &conflict_resolution, resolve_by_overwrite);
            let target_path = match target_path {
                Some(p) => p,
                None => {
                    return FileOpsResult { action, source: strip_unc_prefix(&source_path.to_string_lossy()), success: false, error: Some(format!("Destination file '{}' already exists. Set overwrite=true or conflict_resolution=rename to resolve.", target)), message: None };
                }
            };

            // Try atomic rename first, fallback to copy+delete for cross-filesystem moves.
            // If destination exists and overwrite is enabled, remove and retry to close the TOCTOU window.
            match tokio::fs::rename(&source_path, &target_path).await {
                Ok(_) => FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: true,
                    error: None,
                    message: Some(format!(
                        "File '{}' moved to '{}' successfully.",
                        strip_unc_prefix(&source_path.to_string_lossy()),
                        strip_unc_prefix(&target_path.to_string_lossy())
                    )),
                },
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && resolve_by_overwrite => {
                    if let Err(rm_err) = tokio::fs::remove_file(&target_path).await {
                        return FileOpsResult {
                            action,
                            source: strip_unc_prefix(&source_path.to_string_lossy()),
                            success: false,
                            error: Some(tool_err!("remove existing file for overwrite", rm_err)),
                            message: None,
                        };
                    }
                    match tokio::fs::rename(&source_path, &target_path).await {
                        Ok(_) => FileOpsResult {
                            action,
                            source: strip_unc_prefix(&source_path.to_string_lossy()),
                            success: true,
                            error: None,
                            message: Some(format!(
                                "File '{}' moved to '{}' successfully (overwrite).",
                                strip_unc_prefix(&source_path.to_string_lossy()),
                                strip_unc_prefix(&target_path.to_string_lossy())
                            )),
                        },
                        Err(e2) => {
                            // Fallback: copy + delete for cross-filesystem moves
                            move_copy_fallback(&source_path, &target_path, action, source, e2).await
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: false,
                    error: Some(format!("Source file '{}' does not exist", source)),
                    message: None,
                },
                Err(e) => {
                    // Fallback: copy + delete for cross-filesystem moves
                    move_copy_fallback(&source_path, &target_path, action, source, e).await
                }
            }
        }
        "delete" => {
            if dry_run {
                return FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: true,
                    error: None,
                    message: Some(format!(
                        "[DRY RUN] Would delete '{}'",
                        strip_unc_prefix(&source_path.to_string_lossy())
                    )),
                };
            }
            if source_path.is_dir() {
                match tokio::fs::remove_dir_all(&source_path).await {
                    Ok(_) => FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: true,
                        error: None,
                        message: Some(format!(
                            "Directory '{}' deleted successfully.",
                            strip_unc_prefix(&source_path.to_string_lossy())
                        )),
                    },
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(format!("Directory '{}' does not exist", source)),
                        message: None,
                    },
                    Err(e) => FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(tool_err!("delete directory", e)),
                        message: None,
                    },
                }
            } else {
                match tokio::fs::remove_file(&source_path).await {
                    Ok(_) => {
                        let parent = source_path.parent();
                        let parent_info = if let Some(parent) = parent {
                            format!(
                                " Parent directory: {}",
                                strip_unc_prefix(&parent.to_string_lossy())
                            )
                        } else {
                            String::new()
                        };
                        FileOpsResult {
                            action,
                            source: strip_unc_prefix(&source_path.to_string_lossy()),
                            success: true,
                            error: None,
                            message: Some(format!(
                                "File '{}' deleted successfully.{}",
                                strip_unc_prefix(&source_path.to_string_lossy()),
                                parent_info
                            )),
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(format!("File '{}' does not exist", source)),
                        message: None,
                    },
                    Err(e) => FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(tool_err!("delete file", e)),
                        message: None,
                    },
                }
            }
        }
        "rename" => {
            if dry_run {
                return FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: true,
                    error: None,
                    message: Some(format!(
                        "[DRY RUN] Would rename '{}' to '{}'",
                        strip_unc_prefix(&source_path.to_string_lossy()),
                        target.as_deref().unwrap_or("?")
                    )),
                };
            }
            let new_name = match target.as_deref() {
                Some(t) => t,
                None => {
                    return FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(
                            "'target' (new name) is required for rename operation".to_string(),
                        ),
                        message: None,
                    }
                }
            };

            let parent = match source_path.parent() {
                Some(p) => p,
                None => {
                    return FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some("Cannot rename root file".to_string()),
                        message: None,
                    }
                }
            };
            // A single-component target (bare name; a trailing separator is normalized
            // away by components()) means "rename inside the source directory"; a
            // multi-component or absolute target is resolved like copy/move: relative
            // to the working directory, with the same containment check.
            let target_path = Path::new(new_name);
            let new_path = if target_path.is_absolute() || target_path.components().count() > 1 {
                resolve_write_path(new_name, working_dir).await
            } else {
                ensure_path_within_working_dir(&parent.join(new_name), working_dir)
            };
            let new_path = match new_path {
                Ok(p) => p,
                Err(e) => {
                    return FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(e),
                        message: None,
                    }
                }
            };

            // Same conflict handling as copy/move: skip (the default) never replaces an
            // existing destination, overwrite replaces it, and conflict_resolution=rename
            // auto-renames next to the conflicting target.
            let new_path =
                resolve_target_conflict(&new_path, &conflict_resolution, resolve_by_overwrite);
            let new_path = match new_path {
                Some(p) => p,
                None => {
                    return FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(format!(
                            "Destination file '{}' already exists. Set overwrite=true or conflict_resolution=rename to resolve.",
                            new_name
                        )),
                        message: None,
                    }
                }
            };

            // Attempt rename directly; handle AlreadyExists reactively to close the TOCTOU window.
            match tokio::fs::rename(&source_path, &new_path).await {
                Ok(_) => FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: true,
                    error: None,
                    message: Some(format!(
                        "File '{}' renamed to '{}' successfully.",
                        strip_unc_prefix(&source_path.to_string_lossy()),
                        strip_unc_prefix(&new_path.to_string_lossy())
                    )),
                },
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if resolve_by_overwrite {
                        let source_is_dir = source_path.is_dir();
                        let target_is_dir = new_path.is_dir();
                        if source_is_dir != target_is_dir {
                            return FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: false,
                                error: Some(if source_is_dir {
                                    "Cannot overwrite a file with a directory".to_string()
                                } else {
                                    "Cannot overwrite a directory with a file".to_string()
                                }),
                                message: None,
                            };
                        }
                        if target_is_dir {
                            if let Err(rm_err) = tokio::fs::remove_dir_all(&new_path).await {
                                return FileOpsResult {
                                    action,
                                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                                    success: false,
                                    error: Some(tool_err!(
                                        "remove existing directory for overwrite",
                                        rm_err
                                    )),
                                    message: None,
                                };
                            }
                        } else if let Err(rm_err) = tokio::fs::remove_file(&new_path).await {
                            return FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: false,
                                error: Some(tool_err!(
                                    "remove existing file for overwrite",
                                    rm_err
                                )),
                                message: None,
                            };
                        }
                        match tokio::fs::rename(&source_path, &new_path).await {
                            Ok(_) => FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: true,
                                error: None,
                                message: Some(format!(
                                    "File '{}' renamed to '{}' successfully (overwrite).",
                                    strip_unc_prefix(&source_path.to_string_lossy()),
                                    strip_unc_prefix(&new_path.to_string_lossy())
                                )),
                            },
                            Err(e2) => FileOpsResult {
                                action,
                                source: strip_unc_prefix(&source_path.to_string_lossy()),
                                success: false,
                                error: Some(tool_err!("rename file", e2)),
                                message: None,
                            },
                        }
                    } else if conflict_resolution == "rename" {
                        // Auto-rename by appending suffix
                        let stem = new_path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("file");
                        let ext = new_path.extension().and_then(|s| s.to_str()).unwrap_or("");
                        let mut counter = 1u32;
                        loop {
                            let candidate = if ext.is_empty() {
                                parent.join(format!("{}_{}", stem, counter))
                            } else {
                                parent.join(format!("{}_{}.{}", stem, counter, ext))
                            };
                            if !candidate.exists() {
                                let candidate =
                                    match ensure_path_within_working_dir(&candidate, working_dir) {
                                        Ok(p) => p,
                                        Err(e) => {
                                            return FileOpsResult {
                                                action: action.clone(),
                                                source: strip_unc_prefix(
                                                    &source_path.to_string_lossy(),
                                                ),
                                                success: false,
                                                error: Some(e),
                                                message: None,
                                            }
                                        }
                                    };
                                return match tokio::fs::rename(&source_path, &candidate).await {
                                    Ok(_) => FileOpsResult {
                                        action,
                                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                                        success: true,
                                        error: None,
                                        message: Some(format!(
                                            "File '{}' renamed to '{}' (auto-renamed).",
                                            strip_unc_prefix(&source_path.to_string_lossy()),
                                            strip_unc_prefix(&candidate.to_string_lossy())
                                        )),
                                    },
                                    Err(e) => FileOpsResult {
                                        action,
                                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                                        success: false,
                                        error: Some(tool_err!("rename file", e)),
                                        message: None,
                                    },
                                };
                            }
                            counter += 1;
                            if counter > 100 {
                                return FileOpsResult {
                                    action,
                                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                                    success: false,
                                    error: Some(format!(
                                        "A file with name '{}' already exists and auto-rename exhausted 100 attempts",
                                        new_name
                                    )),
                                    message: None,
                                };
                            }
                        }
                    } else {
                        FileOpsResult {
                            action,
                            source: strip_unc_prefix(&source_path.to_string_lossy()),
                            success: false,
                            error: Some(format!(
                                "A file with name '{}' already exists in the same directory",
                                new_name
                            )),
                            message: None,
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let missing_target_dir = new_path
                        .parent()
                        .filter(|p| !p.exists())
                        .map(|p| strip_unc_prefix(&p.to_string_lossy()));
                    FileOpsResult {
                        action,
                        source: strip_unc_prefix(&source_path.to_string_lossy()),
                        success: false,
                        error: Some(match missing_target_dir {
                            Some(dir) => format!("Target directory '{}' does not exist", dir),
                            None => format!("Source file '{}' does not exist", source),
                        }),
                        message: None,
                    }
                }
                Err(e) => FileOpsResult {
                    action,
                    source: strip_unc_prefix(&source_path.to_string_lossy()),
                    success: false,
                    error: Some(tool_err!("rename file", e)),
                    message: None,
                },
            }
        }
        _ => FileOpsResult {
            action,
            source: strip_unc_prefix(&source_path.to_string_lossy()),
            success: false,
            error: Some(format!(
                "Invalid action '{}'. Use 'copy', 'move', 'delete', or 'rename'.",
                action_str
            )),
            message: None,
        },
    };

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_file_ops_copy() {
        let temp_dir = TempDir::new().unwrap();
        let source = temp_dir.path().join("source.txt");
        let dest = temp_dir.path().join("dest.txt");
        fs::write(&source, "test content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "copy".to_string(),
                source: source.to_string_lossy().to_string(),
                target: Some(dest.to_string_lossy().to_string()),
                overwrite: Some(false),
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        assert!(dest.exists());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "test content");
    }

    #[tokio::test]
    async fn test_file_ops_move() {
        let temp_dir = TempDir::new().unwrap();
        let source = temp_dir.path().join("source.txt");
        let dest = temp_dir.path().join("dest.txt");
        fs::write(&source, "test content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "move".to_string(),
                source: source.to_string_lossy().to_string(),
                target: Some(dest.to_string_lossy().to_string()),
                overwrite: Some(false),
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        assert!(!source.exists());
        assert!(dest.exists());
    }

    #[tokio::test]
    async fn test_file_ops_delete() {
        let temp_dir = TempDir::new().unwrap();
        let file = temp_dir.path().join("test.txt");
        fs::write(&file, "test content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "delete".to_string(),
                source: file.to_string_lossy().to_string(),
                target: None,
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        assert!(!file.exists());
    }

    #[tokio::test]
    async fn test_file_ops_rename() {
        let temp_dir = TempDir::new().unwrap();
        let file = temp_dir.path().join("old.txt");
        fs::write(&file, "test content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "rename".to_string(),
                source: file.to_string_lossy().to_string(),
                target: Some("new.txt".to_string()),
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        assert!(!file.exists());
        assert!(temp_dir.path().join("new.txt").exists());
    }

    #[tokio::test]
    async fn test_file_ops_invalid_action() {
        let temp_dir = TempDir::new().unwrap();
        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "invalid".to_string(),
                source: "/tmp/test.txt".to_string(),
                target: None,
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());

        if let Ok(ref call_result) = result {
            if let Some(text) = call_result.content.first().and_then(|c| c.as_text()) {
                assert!(text.text.contains("\"success\": false"));
            }
        }
    }

    #[tokio::test]
    async fn test_file_ops_rename_relative_target() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        fs::create_dir_all(work_dir.join("sub")).unwrap();
        fs::write(work_dir.join("sub/old.txt"), "test content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "rename".to_string(),
                source: "sub/old.txt".to_string(),
                target: Some("sub/new.txt".to_string()),
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), work_dir).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.contains("\"success\": true"), "{}", text);
        assert!(!work_dir.join("sub/old.txt").exists());
        assert_eq!(
            fs::read_to_string(work_dir.join("sub/new.txt")).unwrap(),
            "test content"
        );
    }

    // The working directory persisted in config.json is canonicalized (`\\?\C:\...`
    // on Windows), so a relative-target rename must also work against that form.
    #[tokio::test]
    async fn test_file_ops_rename_relative_target_in_canonicalized_working_dir() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = fs::canonicalize(temp_dir.path()).unwrap();
        #[cfg(windows)]
        assert!(work_dir.to_string_lossy().starts_with(r"\\?\"));
        fs::create_dir_all(work_dir.join("sub")).unwrap();
        fs::write(work_dir.join("sub/old.txt"), "test content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "rename".to_string(),
                source: "sub/old.txt".to_string(),
                target: Some("sub/new.txt".to_string()),
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), &work_dir).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.contains("\"success\": true"), "{}", text);
        assert!(!work_dir.join("sub/old.txt").exists());
        assert_eq!(
            fs::read_to_string(work_dir.join("sub/new.txt")).unwrap(),
            "test content"
        );
    }

    // A bare-name target must stay in the source directory even when the source
    // lives in a subdirectory (the new branch predicate is the regression risk).
    #[tokio::test]
    async fn test_file_ops_rename_bare_target_stays_in_source_dir() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        fs::create_dir_all(work_dir.join("sub")).unwrap();
        fs::write(work_dir.join("sub/old.txt"), "test content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "rename".to_string(),
                source: "sub/old.txt".to_string(),
                target: Some("new.txt".to_string()),
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), work_dir).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.contains("\"success\": true"), "{}", text);
        assert!(!work_dir.join("sub/old.txt").exists());
        assert!(!work_dir.join("new.txt").exists());
        assert_eq!(
            fs::read_to_string(work_dir.join("sub/new.txt")).unwrap(),
            "test content"
        );
    }

    // Default conflict_resolution=skip must not replace an existing destination.
    #[tokio::test]
    async fn test_file_ops_rename_existing_target_skipped_by_default() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        fs::create_dir_all(work_dir.join("sub")).unwrap();
        fs::write(work_dir.join("sub/old.txt"), "new content").unwrap();
        fs::write(work_dir.join("sub/new.txt"), "existing content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "rename".to_string(),
                source: "sub/old.txt".to_string(),
                target: Some("sub/new.txt".to_string()),
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), work_dir).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.contains("\"success\": false"), "{}", text);
        assert!(text.contains("already exists"), "{}", text);
        assert!(work_dir.join("sub/old.txt").exists());
        assert_eq!(
            fs::read_to_string(work_dir.join("sub/new.txt")).unwrap(),
            "existing content"
        );
    }

    #[tokio::test]
    async fn test_file_ops_rename_existing_target_overwrite() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        fs::create_dir_all(work_dir.join("sub")).unwrap();
        fs::write(work_dir.join("sub/old.txt"), "new content").unwrap();
        fs::write(work_dir.join("sub/new.txt"), "existing content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "rename".to_string(),
                source: "sub/old.txt".to_string(),
                target: Some("sub/new.txt".to_string()),
                overwrite: Some(true),
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), work_dir).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.contains("\"success\": true"), "{}", text);
        assert!(!work_dir.join("sub/old.txt").exists());
        assert_eq!(
            fs::read_to_string(work_dir.join("sub/new.txt")).unwrap(),
            "new content"
        );
    }

    #[tokio::test]
    async fn test_file_ops_rename_existing_target_auto_rename() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        fs::create_dir_all(work_dir.join("sub")).unwrap();
        fs::write(work_dir.join("sub/old.txt"), "new content").unwrap();
        fs::write(work_dir.join("sub/new.txt"), "existing content").unwrap();

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "rename".to_string(),
                source: "sub/old.txt".to_string(),
                target: Some("sub/new.txt".to_string()),
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: Some("rename".to_string()),
        };

        let result = file_ops(Parameters(params), work_dir).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.contains("\"success\": true"), "{}", text);
        assert!(!work_dir.join("sub/old.txt").exists());
        assert_eq!(
            fs::read_to_string(work_dir.join("sub/new.txt")).unwrap(),
            "existing content"
        );
        assert_eq!(
            fs::read_to_string(work_dir.join("sub/new(1).txt")).unwrap(),
            "new content"
        );
    }

    #[tokio::test]
    async fn test_file_ops_rename_target_outside_working_dir_rejected() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        fs::write(work_dir.join("old.txt"), "test content").unwrap();
        let escaped = work_dir.parent().unwrap().join("uf1-escaped.txt");

        let params = FileOpsParams {
            operations: vec![FileOpsOperation {
                action: "rename".to_string(),
                source: "old.txt".to_string(),
                target: Some("../uf1-escaped.txt".to_string()),
                overwrite: None,
            }],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), work_dir).await.unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        assert!(text.contains("\"success\": false"), "{}", text);
        assert!(text.contains("outside working directory"), "{}", text);
        assert!(!escaped.exists());
        assert!(work_dir.join("old.txt").exists());
    }

    #[tokio::test]
    async fn test_file_ops_concurrent() {
        let temp_dir = TempDir::new().unwrap();
        let file1 = temp_dir.path().join("a.txt");
        let file2 = temp_dir.path().join("b.txt");
        fs::write(&file1, "A").unwrap();
        fs::write(&file2, "B").unwrap();

        let params = FileOpsParams {
            operations: vec![
                FileOpsOperation {
                    action: "delete".to_string(),
                    source: file1.to_string_lossy().to_string(),
                    target: None,
                    overwrite: None,
                },
                FileOpsOperation {
                    action: "delete".to_string(),
                    source: file2.to_string_lossy().to_string(),
                    target: None,
                    overwrite: None,
                },
            ],
            dry_run: None,
            conflict_resolution: None,
        };

        let result = file_ops(Parameters(params), temp_dir.path()).await;
        assert!(result.is_ok());
        assert!(!file1.exists());
        assert!(!file2.exists());
    }
}
