//! 解压防护参数：由原 archive.rs 的四个常量迁移而来，默认值不变，可由
//! `ArchiveParams` 的 `max_uncompressed` / `max_entries` / `max_compression_ratio`
//! 覆盖（比值门 0 = 只关闭该门，其余三道门保持生效，见 `Guard::from_params`）。

use super::ArchiveParams;

/// 默认解压总量上限（1 GB）。
pub(super) const DEFAULT_MAX_TOTAL_UNCOMPRESSED_SIZE: u64 = 1_000_000_000;
/// 默认单条解压上限（100 MB）。
pub(super) const DEFAULT_MAX_ENTRY_UNCOMPRESSED_SIZE: u64 = 100_000_000;
/// 默认条目数上限。
pub(super) const DEFAULT_MAX_ENTRIES: usize = 10_000;
/// 默认压缩比上限（解压大小 / 压缩大小）。
pub(super) const DEFAULT_MAX_COMPRESSION_RATIO: u64 = 100;

/// 解压防护参数集合（ZIP bomb 防护）。
#[derive(Debug, Clone, Copy)]
pub(super) struct Guard {
    /// 解压总量上限。
    pub max_total: u64,
    /// 单条解压上限。
    pub max_entry: u64,
    /// 条目数上限。
    pub max_entries: usize,
    /// 压缩比上限（仅 ZIP 可逐条计算）。
    pub max_ratio: u64,
}

impl Default for Guard {
    fn default() -> Self {
        Self {
            max_total: DEFAULT_MAX_TOTAL_UNCOMPRESSED_SIZE,
            max_entry: DEFAULT_MAX_ENTRY_UNCOMPRESSED_SIZE,
            max_entries: DEFAULT_MAX_ENTRIES,
            max_ratio: DEFAULT_MAX_COMPRESSION_RATIO,
        }
    }
}

impl Guard {
    /// 由调用参数构造防护参数（未提供的项取默认值）。
    pub(super) fn from_params(params: &ArchiveParams) -> Self {
        let mut guard = Self::default();
        if let Some(max_total) = params.max_uncompressed {
            guard.max_total = max_total;
        }
        if let Some(max_entries) = params.max_entries {
            guard.max_entries = max_entries as usize;
        }
        if let Some(max_ratio) = params.max_compression_ratio {
            // ARCNET-03: 0 = 关闭比值门（其余两道门保持生效）。
            guard.max_ratio = max_ratio;
        }
        guard
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> ArchiveParams {
        ArchiveParams {
            operation: "extract".to_string(),
            archive_path: "a.zip".to_string(),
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

    #[test]
    fn test_guard_defaults_match_legacy_constants() {
        let guard = Guard::default();
        assert_eq!(guard.max_total, 1_000_000_000);
        assert_eq!(guard.max_entry, 100_000_000);
        assert_eq!(guard.max_entries, 10_000);
        assert_eq!(guard.max_ratio, 100);
    }

    #[test]
    fn test_guard_param_overrides() {
        let mut p = params();
        p.max_uncompressed = Some(42);
        p.max_entries = Some(7);
        p.max_compression_ratio = Some(0);
        let guard = Guard::from_params(&p);
        assert_eq!(guard.max_total, 42);
        assert_eq!(guard.max_entries, 7);
        assert_eq!(guard.max_entry, 100_000_000);
        assert_eq!(guard.max_ratio, 0, "0 disables the ratio gate");
        p.max_compression_ratio = Some(250);
        assert_eq!(Guard::from_params(&p).max_ratio, 250);
    }
}
