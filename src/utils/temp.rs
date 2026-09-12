//! Temporary-file helpers.
//!
//! [`TempImageDir`] serves short-lived image extraction dirs (deleted on
//! drop). [`OutputSnapshotStore`] is the opposite semantic: full command
//! output snapshots that must survive on disk well after the tool call
//! returns, so a model can page through them later with the Read tool.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use dashmap::DashMap;
use tokio::io::AsyncWriteExt;
use tracing::warn;

/// Dedicated time-to-live for output snapshots.
///
/// Intentionally independent from the 300s async-command expiry window:
/// snapshots exist precisely so the output can be re-read much later.
pub const OUTPUT_SNAPSHOT_TTL: Duration = Duration::from_secs(30 * 60);

/// Name of the dedicated subdirectory (under the system temp dir) that holds
/// output snapshots, isolating them from other temporary artifacts.
const SNAPSHOT_DIR_NAME: &str = "rust-mcp-server-output";

/// Monotonic sequence number making snapshot file names unique within the
/// process even when two snapshots are saved in the same millisecond.
static NEXT_SNAPSHOT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Bytes kept in memory per stream by [`StreamCapture`] before it spills the
/// rest to a spool file. Bounds async-command memory independently of how much
/// output the child produces (a 300s command can emit gigabytes).
pub const STREAM_CAPTURE_MEM_LIMIT: usize = 64 * 1024;

/// Process-wide registry of saved output snapshots.
///
/// Tracks `{path -> created_at}` for every snapshot written by [`OutputSnapshotStore::save`]
/// so the periodic sweeper can delete both the registry entry and its file
/// once [`OUTPUT_SNAPSHOT_TTL`] has elapsed. Files left behind by a previous
/// process run (crash, kill) are not in the registry; they are covered by
/// the startup orphan sweep ([`OutputSnapshotStore::sweep_orphans`]) which
/// judges by file mtime instead.
///
/// A second map links an async command id to its snapshot path
/// ([`OutputSnapshotStore::save_for_command`]) so Monitor responses can point
/// at the full output of a finished async command.
pub struct OutputSnapshotStore {
    entries: DashMap<PathBuf, Instant>,
    command_paths: DashMap<String, PathBuf>,
}

static OUTPUT_SNAPSHOTS: OnceLock<OutputSnapshotStore> = OnceLock::new();

/// Restrict a snapshot file-name tag to characters that are safe on every
/// supported platform; anything else becomes `_`. The length is bounded so a
/// hostile tag cannot produce an unusable file name.
fn sanitize_tag(tag: &str) -> String {
    let sanitized: String = tag
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "cmd".to_string()
    } else {
        sanitized
    }
}

impl OutputSnapshotStore {
    fn singleton() -> &'static OutputSnapshotStore {
        OUTPUT_SNAPSHOTS.get_or_init(|| OutputSnapshotStore {
            entries: DashMap::new(),
            command_paths: DashMap::new(),
        })
    }

    /// Directory where output snapshots are stored:
    /// `std::env::temp_dir()/rust-mcp-server-output/`.
    pub fn snapshot_dir() -> PathBuf {
        std::env::temp_dir().join(SNAPSHOT_DIR_NAME)
    }

    /// Persist the full (untruncated) stdout/stderr of a command and
    /// register the file with [`OUTPUT_SNAPSHOT_TTL`].
    ///
    /// The file name combines process id, timestamp and an in-process
    /// sequence counter (no command id: the sync execution path has none),
    /// so concurrent saves never collide. Uses synchronous IO on purpose:
    /// it runs at most once per oversized sync command, right after that
    /// command already blocked for its entire runtime.
    pub fn save(stdout: &str, stderr: &str) -> io::Result<PathBuf> {
        let path = Self::write_snapshot(None, stdout, stderr)?;
        Self::register(None, &path);
        Ok(path)
    }

    /// Persist the full output of an async command and register the file
    /// under `command_id`, so [`OutputSnapshotStore::path_for_command`] can
    /// find it when building Monitor responses.
    ///
    /// Same file format and TTL as [`OutputSnapshotStore::save`]; the command
    /// id only contributes a sanitized tag to the file name.
    pub fn save_for_command(command_id: &str, stdout: &str, stderr: &str) -> io::Result<PathBuf> {
        let path = Self::write_snapshot(Some(command_id), stdout, stderr)?;
        Self::register(Some(command_id), &path);
        Ok(path)
    }

    /// Snapshot path registered for `command_id`, if the file still exists.
    ///
    /// A missing file (externally deleted, or removed by the sweeper) drops
    /// the stale registry entry and returns `None`.
    pub fn path_for_command(command_id: &str) -> Option<PathBuf> {
        let store = Self::singleton();
        let path = store.command_paths.get(command_id)?.clone();
        if path.exists() {
            Some(path)
        } else {
            store.command_paths.remove(command_id);
            None
        }
    }

    /// Trailing response block pointing a caller at a saved snapshot.
    ///
    /// Single source of truth for the block text shared by the sync Bash
    /// response and the async Monitor responses. The cleanup line carries the
    /// project rule that snapshots live in the system temp directory and must
    /// be deleted by the reader once consumed.
    pub fn saved_block(path: &Path) -> String {
        let size_bytes = std::fs::metadata(path).map_or(0, |meta| meta.len());
        let ttl_minutes = OUTPUT_SNAPSHOT_TTL.as_secs() / 60;
        format!(
            "[Full output saved]\noutput_path: {}\noutput_size_bytes: {}\nnext_step: Use Read with start_line/end_line to page through the full log\ncleanup: stored in the system temp directory and auto-deleted after {} minutes — delete it yourself once you have read it",
            path.display(),
            size_bytes,
            ttl_minutes
        )
    }

    /// Build a unique snapshot file name in the snapshot directory.
    fn next_file_name(tag: Option<&str>) -> String {
        let seq = NEXT_SNAPSHOT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let millis = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        match tag {
            Some(tag) => format!(
                "snapshot-{}-{}-{}-{}.log",
                sanitize_tag(tag),
                std::process::id(),
                millis,
                seq
            ),
            None => format!("snapshot-{}-{}-{}.log", std::process::id(), millis, seq),
        }
    }

    /// Register an already-written snapshot file: TTL entry plus, when the
    /// snapshot belongs to an async command, the command-id lookup.
    fn register(command_id: Option<&str>, path: &Path) {
        let store = Self::singleton();
        store.entries.insert(path.to_path_buf(), Instant::now());
        if let Some(command_id) = command_id {
            store
                .command_paths
                .insert(command_id.to_string(), path.to_path_buf());
        }
    }

    fn write_snapshot(tag: Option<&str>, stdout: &str, stderr: &str) -> io::Result<PathBuf> {
        let dir = Self::snapshot_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(Self::next_file_name(tag));
        let mut content = String::with_capacity(stdout.len() + stderr.len() + 32);
        content.push_str("STDOUT:\n");
        content.push_str(stdout);
        content.push_str("\nSTDERR:\n");
        content.push_str(stderr);
        std::fs::write(&path, content)?;
        Ok(path)
    }

    /// Publish a snapshot whose streams were captured by [`StreamCapture`],
    /// possibly spilling to disk, without ever holding the full output in
    /// memory.
    ///
    /// Writes both sections into a temporary sibling, flushes it and renames
    /// it into place (atomic on one volume), then registers the result under
    /// `command_id`. Spool files are consumed and removed either way, so a
    /// failed assembly never leaves temporary artifacts behind.
    pub async fn save_streamed(
        command_id: &str,
        stdout: SnapshotSource,
        stderr: SnapshotSource,
    ) -> io::Result<PathBuf> {
        let dir = Self::snapshot_dir();
        tokio::fs::create_dir_all(&dir).await?;
        let final_path = dir.join(Self::next_file_name(Some(command_id)));
        let tmp_path = final_path.with_extension("log.part");
        let assembled = Self::assemble_streamed(&tmp_path, &stdout, &stderr).await;
        for source in [&stdout, &stderr] {
            if let SnapshotSource::Spool(path) = source {
                let _ = tokio::fs::remove_file(path).await;
            }
        }
        if let Err(e) = assembled {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(e);
        }
        tokio::fs::rename(&tmp_path, &final_path).await?;
        Self::register(Some(command_id), &final_path);
        Ok(final_path)
    }

    async fn assemble_streamed(
        tmp_path: &Path,
        stdout: &SnapshotSource,
        stderr: &SnapshotSource,
    ) -> io::Result<()> {
        let mut out = tokio::fs::File::create(tmp_path).await?;
        out.write_all(b"STDOUT:\n").await?;
        Self::copy_source(stdout, &mut out).await?;
        out.write_all(b"\nSTDERR:\n").await?;
        Self::copy_source(stderr, &mut out).await?;
        out.flush().await?;
        out.sync_all().await?;
        Ok(())
    }

    async fn copy_source(source: &SnapshotSource, out: &mut tokio::fs::File) -> io::Result<()> {
        match source {
            SnapshotSource::Text(text) => out.write_all(text.as_bytes()).await,
            SnapshotSource::Spool(path) => {
                let mut spool = tokio::fs::File::open(path).await?;
                tokio::io::copy(&mut spool, out).await?;
                Ok(())
            }
        }
    }

    /// Delete every registered snapshot whose age exceeds
    /// [`OUTPUT_SNAPSHOT_TTL`] (measured against `now`), removing the file,
    /// its registry entry and any command-id lookup pointing at it. Returns
    /// the number of snapshots removed.
    ///
    /// Called from the 60s periodic cleanup task; only sees files this
    /// process registered — use [`OutputSnapshotStore::sweep_orphans`] at
    /// startup for leftovers from previous runs.
    pub fn sweep_expired(now: Instant) -> usize {
        let store = Self::singleton();
        let expired: Vec<PathBuf> = store
            .entries
            .iter()
            .filter(|entry| {
                now.checked_duration_since(*entry.value())
                    .map(|age| age > OUTPUT_SNAPSHOT_TTL)
                    .unwrap_or(false)
            })
            .map(|entry| entry.key().clone())
            .collect();
        let mut removed = 0;
        for path in expired {
            let _ = std::fs::remove_file(&path);
            store.entries.remove(&path);
            store.command_paths.retain(|_, mapped| *mapped != path);
            removed += 1;
        }
        removed
    }

    /// Startup orphan sweep: scan the snapshot directory and delete files
    /// whose mtime is older than [`OUTPUT_SNAPSHOT_TTL`].
    ///
    /// Orphans are snapshots from previous process runs (abnormal exit), so
    /// they are absent from this process's registry and can only be judged
    /// by file mtime (`SystemTime`). Files with an unreadable or future
    /// mtime are conservatively kept. Returns the number of files deleted.
    pub fn sweep_orphans() -> usize {
        let dir = Self::snapshot_dir();
        let now = SystemTime::now();
        let mut removed = 0;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return 0;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let expired = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .map(|mtime| {
                    now.duration_since(mtime)
                        .map(|age| age > OUTPUT_SNAPSHOT_TTL)
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            if expired && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

/// RAII wrapper around a temporary directory for image extraction/rendering.
///
/// The directory is automatically cleaned up when this value is dropped.
pub struct TempImageDir(tempfile::TempDir);

impl TempImageDir {
    pub fn new() -> Result<Self, String> {
        tempfile::tempdir()
            .map(Self)
            .map_err(|e| format!("Failed to create temp dir: {}", e))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// Source of one stream's complete text when publishing a streamed snapshot.
pub enum SnapshotSource {
    /// The whole stream fit inside the in-memory capture limit.
    Text(String),
    /// The stream overflowed the in-memory limit and was spilled to `path`;
    /// the file holds the complete text.
    Spool(PathBuf),
}

/// Which decoder a [`StreamCapture`] is currently feeding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecodeMode {
    /// Strict incremental UTF-8 (the default).
    Utf8,
    /// GBK, entered after the first definite invalid UTF-8 sequence.
    Gbk,
}

/// Feed `src` through the incremental GBK decoder into `out`.
///
/// [`encoding_rs::Decoder::decode_to_string`] treats the destination
/// `String`'s capacity as the output limit and guarantees not to reallocate
/// it, so the buffer is reserved up front; GBK output cannot exceed three
/// UTF-8 bytes per input byte, so the reserve makes `OutputFull` unreachable
/// and the loop terminates on the first `InputEmpty`. An incomplete trailing
/// GBK pair stays buffered inside the decoder until the next call (or until
/// `last == true` flushes it as U+FFFD).
fn decode_gbk(decoder: &mut encoding_rs::Decoder, src: &[u8], last: bool, out: &mut String) {
    let mut rest = src;
    loop {
        out.reserve(rest.len() * 3 + 8);
        let (result, read, _replaced) = decoder.decode_to_string(rest, out, last);
        match result {
            encoding_rs::CoderResult::InputEmpty => break,
            encoding_rs::CoderResult::OutputFull => rest = &rest[read..],
        }
    }
}

/// Bounded, spill-to-disk capture of one async output stream.
///
/// Keeps at most [`STREAM_CAPTURE_MEM_LIMIT`] bytes in memory; anything beyond
/// that is streamed to a spool file in the snapshot directory, so a long
/// running command cannot exhaust process memory with its output. The
/// snapshot keeps every byte the child produced, matching the sync path.
///
/// Decoding starts in UTF-8: an incomplete sequence at a chunk boundary is
/// carried over to the next call, so a multi-byte character split across two
/// chunks is still decoded correctly. The first *definite* invalid UTF-8
/// sequence (not a merely incomplete one) switches the rest of the stream to
/// GBK decoding — the console code page on Chinese Windows, where `cmd`
/// output such as `ping` is not UTF-8. The switch is one-way; output already
/// decoded is kept as-is. A stream that is neither clean UTF-8 nor GBK falls
/// back to lossy UTF-8 (U+FFFD).
///
/// Ambiguity boundary: a GBK byte pair that happens to be valid UTF-8 is
/// decoded as UTF-8 (an already-correct UTF-8 stream must stay unchanged).
pub struct StreamCapture {
    enabled: bool,
    stream: &'static str,
    command_id: String,
    mem: String,
    carry: Vec<u8>,
    chars: usize,
    spool_path: Option<PathBuf>,
    spool: Option<tokio::fs::File>,
    failed: bool,
    decode_mode: DecodeMode,
    gbk_decoder: Option<encoding_rs::Decoder>,
}

impl StreamCapture {
    /// `enabled == false` (unlimited `max_output_chars`) turns the capture into
    /// a no-op: no snapshot can ever be needed, so nothing is retained.
    pub fn new(command_id: &str, stream: &'static str, enabled: bool) -> Self {
        Self {
            enabled,
            stream,
            command_id: command_id.to_string(),
            mem: String::new(),
            carry: Vec::new(),
            chars: 0,
            spool_path: None,
            spool: None,
            failed: false,
            decode_mode: DecodeMode::Utf8,
            gbk_decoder: None,
        }
    }

    /// Total characters observed so far (replacement characters included).
    pub fn char_count(&self) -> usize {
        self.chars
    }

    /// True when spilling to disk failed and the capture is incomplete.
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Feed raw bytes from the child's stream.
    pub async fn push(&mut self, bytes: &[u8]) {
        if !self.enabled || self.failed {
            return;
        }
        let mut text = String::new();
        match self.decode_mode {
            DecodeMode::Gbk => {
                let decoder = self
                    .gbk_decoder
                    .get_or_insert_with(|| encoding_rs::GBK.new_decoder_without_bom_handling());
                decode_gbk(decoder, bytes, false, &mut text);
            }
            DecodeMode::Utf8 => {
                let mut buf = std::mem::take(&mut self.carry);
                buf.extend_from_slice(bytes);
                let rest: &[u8] = &buf;
                match std::str::from_utf8(rest) {
                    Ok(valid) => text.push_str(valid),
                    Err(err) => {
                        let valid = err.valid_up_to();
                        if let Ok(prefix) = std::str::from_utf8(&rest[..valid]) {
                            text.push_str(prefix);
                        }
                        match err.error_len() {
                            Some(_) => {
                                // The first definite invalid sequence means
                                // the stream is not UTF-8 from here on: hand
                                // the remaining bytes (including the invalid
                                // one) to the GBK decoder.
                                self.decode_mode = DecodeMode::Gbk;
                                let decoder = self.gbk_decoder.get_or_insert_with(|| {
                                    encoding_rs::GBK.new_decoder_without_bom_handling()
                                });
                                decode_gbk(decoder, &rest[valid..], false, &mut text);
                            }
                            None => {
                                // Incomplete sequence at the chunk boundary:
                                // carry it to the next call.
                                self.carry = rest[valid..].to_vec();
                            }
                        }
                    }
                }
            }
        }
        self.chars += text.chars().count();
        self.append(&text).await;
    }

    /// Flush the trailing incomplete bytes (or the GBK decoder state) and
    /// close the spool file.
    pub async fn finish(&mut self) {
        if !self.enabled || self.failed {
            return;
        }
        let mut text = String::new();
        match self.decode_mode {
            DecodeMode::Gbk => {
                if let Some(decoder) = self.gbk_decoder.as_mut() {
                    decode_gbk(decoder, &[], true, &mut text);
                }
            }
            DecodeMode::Utf8 => {
                if !self.carry.is_empty() {
                    let carry = std::mem::take(&mut self.carry);
                    text = String::from_utf8_lossy(&carry).into_owned();
                }
            }
        }
        self.chars += text.chars().count();
        self.append(&text).await;
        if let Some(mut spool) = self.spool.take() {
            if let Err(e) = spool.flush().await {
                warn!(
                    "[AUDIT] Failed to flush async output spool for command {}: {}",
                    self.command_id, e
                );
                self.failed = true;
            }
        }
    }

    /// Consume the capture into a publishable source.
    pub fn into_source(self) -> SnapshotSource {
        match self.spool_path {
            Some(path) => SnapshotSource::Spool(path),
            None => SnapshotSource::Text(self.mem),
        }
    }

    /// Drop a capture that will not become a snapshot (within the output
    /// limit), removing any spool file it created.
    pub async fn discard(self) {
        if let Some(path) = self.spool_path {
            let _ = tokio::fs::remove_file(&path).await;
        }
    }

    async fn append(&mut self, text: &str) {
        if text.is_empty() || self.failed {
            return;
        }
        if self.spool.is_none() && self.mem.len() + text.len() <= STREAM_CAPTURE_MEM_LIMIT {
            self.mem.push_str(text);
            return;
        }
        if self.spool.is_none() {
            match Self::create_spool(&self.command_id, self.stream).await {
                Ok((path, mut spool)) => {
                    let prefix = std::mem::take(&mut self.mem);
                    if let Err(e) = spool.write_all(prefix.as_bytes()).await {
                        warn!(
                            "[AUDIT] Failed to spill async output for command {}: {}",
                            self.command_id, e
                        );
                        self.failed = true;
                        let _ = tokio::fs::remove_file(&path).await;
                        return;
                    }
                    self.spool_path = Some(path);
                    self.spool = Some(spool);
                }
                Err(e) => {
                    warn!(
                        "[AUDIT] Failed to create async output spool for command {}: {}",
                        self.command_id, e
                    );
                    self.failed = true;
                    return;
                }
            }
        }
        if let Some(spool) = self.spool.as_mut() {
            if let Err(e) = spool.write_all(text.as_bytes()).await {
                warn!(
                    "[AUDIT] Failed to spill async output for command {}: {}",
                    self.command_id, e
                );
                self.failed = true;
            }
        }
    }

    async fn create_spool(
        command_id: &str,
        stream: &str,
    ) -> io::Result<(PathBuf, tokio::fs::File)> {
        let dir = OutputSnapshotStore::snapshot_dir();
        tokio::fs::create_dir_all(&dir).await?;
        let seq = NEXT_SNAPSHOT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let millis = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let path = dir.join(format!(
            "spool-{}-{}-{}-{}.{}.part",
            sanitize_tag(command_id),
            std::process::id(),
            millis,
            seq,
            stream
        ));
        let spool = tokio::fs::File::create(&path).await?;
        Ok((path, spool))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;

    #[test]
    fn test_snapshot_save_writes_complete_content() {
        let stdout_text = "line one\nline two\n".repeat(50);
        let stderr_text = "err detail";
        let path = OutputSnapshotStore::save(&stdout_text, stderr_text)
            .expect("snapshot save should succeed");
        assert!(path.exists());
        assert!(path.starts_with(OutputSnapshotStore::snapshot_dir()));
        let content = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(content.contains(&stdout_text));
        assert!(content.contains(stderr_text));
        // Freshly saved snapshot must survive a sweep (TTL not yet elapsed).
        OutputSnapshotStore::sweep_expired(Instant::now());
        assert!(path.exists());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_snapshot_names_are_unique_per_save() {
        let a = OutputSnapshotStore::save("a", "a").expect("first save");
        let b = OutputSnapshotStore::save("b", "b").expect("second save");
        assert_ne!(a, b);
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
    }

    #[test]
    fn test_sweep_expired_removes_stale_entries_only() {
        let stale_path = OutputSnapshotStore::save("stale", "").expect("stale save");
        let fresh_path = OutputSnapshotStore::save("fresh", "").expect("fresh save");
        let store = OutputSnapshotStore::singleton();
        // Backdate via checked_sub: raw `Instant - Duration` panics when the
        // machine uptime is shorter than the TTL (freshly booted host).
        let stale_created = Instant::now()
            .checked_sub(OUTPUT_SNAPSHOT_TTL + Duration::from_secs(1))
            .expect("host uptime must exceed OUTPUT_SNAPSHOT_TTL for this test");
        store.entries.insert(stale_path.clone(), stale_created);
        let removed = OutputSnapshotStore::sweep_expired(Instant::now());
        assert!(removed >= 1, "at least the stale entry is removed");
        assert!(!stale_path.exists(), "stale snapshot file deleted");
        assert!(
            store.entries.get(&stale_path).is_none(),
            "entry unregistered"
        );
        assert!(fresh_path.exists(), "fresh snapshot survives");
        let _ = std::fs::remove_file(&fresh_path);
    }

    #[test]
    fn test_orphan_sweep_removes_expired_mtime_files_only() {
        let dir = OutputSnapshotStore::snapshot_dir();
        std::fs::create_dir_all(&dir).expect("snapshot dir creatable");
        let stale = dir.join(format!("orphan-test-stale-{}.log", std::process::id()));
        let fresh = dir.join(format!("orphan-test-fresh-{}.log", std::process::id()));
        std::fs::write(&stale, "left by a previous run").expect("stale fixture written");
        std::fs::write(&fresh, "just written").expect("fresh fixture written");
        // Backdate the stale file's mtime beyond the TTL.
        let old = SystemTime::now() - OUTPUT_SNAPSHOT_TTL - Duration::from_secs(60);
        let f = OpenOptions::new()
            .write(true)
            .open(&stale)
            .expect("stale file openable");
        f.set_times(
            std::fs::FileTimes::new()
                .set_accessed(old)
                .set_modified(old),
        )
        .expect("mtime backdated");
        drop(f);

        let removed = OutputSnapshotStore::sweep_orphans();
        assert!(removed >= 1, "at least the stale orphan is removed");
        assert!(!stale.exists(), "expired orphan deleted");
        assert!(fresh.exists(), "fresh file kept");
        let _ = std::fs::remove_file(&fresh);
    }

    #[test]
    fn test_command_snapshot_lookup_and_sweep_cleanup() {
        let command_id = format!("cmd_test_{}", std::process::id());
        let path = OutputSnapshotStore::save_for_command(&command_id, "out text", "err text")
            .expect("command snapshot save should succeed");
        assert!(path.exists());
        assert!(path.starts_with(OutputSnapshotStore::snapshot_dir()));
        assert_eq!(
            OutputSnapshotStore::path_for_command(&command_id).as_deref(),
            Some(path.as_path()),
            "registered command id resolves to its snapshot"
        );

        // A file deleted behind the registry drops the stale lookup.
        std::fs::remove_file(&path).expect("snapshot removable");
        assert!(OutputSnapshotStore::path_for_command(&command_id).is_none());

        // The sweeper removes expired command snapshots from both registries.
        let path = OutputSnapshotStore::save_for_command(&command_id, "out 2", "err 2")
            .expect("second command snapshot save should succeed");
        let store = OutputSnapshotStore::singleton();
        let stale_created = Instant::now()
            .checked_sub(OUTPUT_SNAPSHOT_TTL + Duration::from_secs(1))
            .expect("host uptime must exceed OUTPUT_SNAPSHOT_TTL for this test");
        store.entries.insert(path.clone(), stale_created);
        OutputSnapshotStore::sweep_expired(Instant::now());
        assert!(!path.exists(), "expired command snapshot file deleted");
        assert!(
            OutputSnapshotStore::path_for_command(&command_id).is_none(),
            "command lookup cleaned up with the snapshot"
        );
    }

    #[tokio::test]
    async fn test_stream_capture_keeps_full_text_after_spill() {
        let command_id = format!("cmd_capture_{}", std::process::id());
        let mut capture = StreamCapture::new(&command_id, "stdout", true);
        let chunk = "x".repeat(16 * 1024);
        // Feed well past the in-memory limit to force the spool path.
        for _ in 0..8 {
            capture.push(chunk.as_bytes()).await;
        }
        capture.finish().await;
        assert!(!capture.failed());
        assert_eq!(capture.char_count(), 8 * chunk.len());

        let source = capture.into_source();
        let spool_path = match &source {
            SnapshotSource::Spool(path) => path.clone(),
            SnapshotSource::Text(_) => {
                panic!("capture over the memory limit must spill to a spool file")
            }
        };
        let spilled = std::fs::read_to_string(&spool_path).expect("spool readable");
        assert_eq!(spilled, chunk.repeat(8), "spool holds every captured byte");

        let path = OutputSnapshotStore::save_streamed(
            &command_id,
            source,
            SnapshotSource::Text("err tail".to_string()),
        )
        .await
        .expect("streamed snapshot publishes");
        let content = std::fs::read_to_string(&path).expect("snapshot readable");
        assert!(
            content.starts_with("STDOUT:\n"),
            "section format: {content:?}"
        );
        assert_eq!(
            content,
            format!("STDOUT:\n{}\nSTDERR:\nerr tail", chunk.repeat(8)),
            "assembled snapshot holds the complete streamed output"
        );
        assert!(!spool_path.exists(), "consumed spool file removed");
        assert_eq!(
            OutputSnapshotStore::path_for_command(&command_id).as_deref(),
            Some(path.as_path()),
            "streamed snapshot registered under the command id"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn test_stream_capture_switches_to_gbk_after_invalid_utf8() {
        let command_id = format!("cmd_gbk_{}", std::process::id());
        let mut capture = StreamCapture::new(&command_id, "stdout", true);
        // "你好" in UTF-8 split across two chunks, then the same text in GBK
        // bytes (a definite invalid UTF-8 sequence), then ASCII.
        capture.push(&[0xE4, 0xBD]).await;
        capture.push(&[0xA0, 0xE5, 0xA5]).await;
        capture
            .push(&[0xBD, 0xC4, 0xE3, 0xBA, 0xC3, b'a', b'b', b'c'])
            .await;
        capture.finish().await;
        assert!(!capture.failed());
        let SnapshotSource::Text(text) = capture.into_source() else {
            panic!("small capture stays in memory");
        };
        assert_eq!(
            text, "你好你好abc",
            "the first definite invalid UTF-8 sequence switches the rest of \
             the stream to GBK decoding: {text:?}"
        );
        assert!(
            !text.contains(char::REPLACEMENT_CHARACTER),
            "both encodings decode cleanly: {text:?}"
        );
        // Boundary note (plan R-3): a GBK pair split across two `push` calls
        // is reassembled by the decoder's internal state, but the 16 KiB
        // line-fragment split in `bash.rs` decodes each fragment on its own,
        // so a pair cut by that boundary may add one U+FFFD. The capture path
        // never fragments, so its output stays clean.
    }

    #[tokio::test]
    async fn test_stream_capture_reassembles_split_utf8_cleanly() {
        let command_id = format!("cmd_utf8_{}", std::process::id());
        let mut capture = StreamCapture::new(&command_id, "stdout", true);
        // A clean UTF-8 stream split at every possible boundary must stay
        // byte-for-byte intact — no GBK switch may fire.
        capture.push(&[0xE4]).await;
        capture.push(&[0xBD]).await;
        capture.push(&[0xA0]).await;
        capture.push(&[0xE5, 0xA5]).await;
        capture.push(&[0xBD, b'!']).await;
        capture.finish().await;
        assert!(!capture.failed());
        let SnapshotSource::Text(text) = capture.into_source() else {
            panic!("small capture stays in memory");
        };
        assert_eq!(text, "你好!");
        assert!(!text.contains(char::REPLACEMENT_CHARACTER));
    }

    #[tokio::test]
    async fn test_stream_capture_flushes_incomplete_tail_as_replacement() {
        let command_id = format!("cmd_tail_{}", std::process::id());
        let mut capture = StreamCapture::new(&command_id, "stdout", true);
        capture.push(b"ok").await;
        capture.push(&[0xE4, 0xBD]).await; // truncated 3-byte sequence
        capture.finish().await;
        assert!(!capture.failed());
        let SnapshotSource::Text(text) = capture.into_source() else {
            panic!("small capture stays in memory");
        };
        assert!(text.starts_with("ok"), "{text:?}");
        assert!(
            text.contains(char::REPLACEMENT_CHARACTER),
            "an incomplete tail at finish() is flushed lossily: {text:?}"
        );
    }

    #[tokio::test]
    async fn test_stream_capture_disabled_retains_nothing() {
        let command_id = format!("cmd_disabled_{}", std::process::id());
        let mut capture = StreamCapture::new(&command_id, "stdout", false);
        capture.push("ignored".as_bytes()).await;
        capture.finish().await;
        assert_eq!(capture.char_count(), 0, "unlimited mode captures nothing");
        let SnapshotSource::Text(text) = capture.into_source() else {
            panic!("disabled capture never spills");
        };
        assert!(text.is_empty());
    }
}
