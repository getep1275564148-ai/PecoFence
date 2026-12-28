//! Dual-entry soft recycle bin store: one manifest and isolated per-volume storage shared by
//! the floating drag-time trash dock and the persistent global Soft Recycle Bin fence.
//!
//! Safety invariants:
//! - Zero hard-delete on user data: trashing moves items into `<store_root>/<uuid>/<name>`,
//!   and emptying or quota eviction moves items into `<backup_root>/回收站-<timestamp>/`.
//! - Same-volume moves use O(1) `std::fs::rename` (zero copy); cross-volume falls back to
//!   verified copy + source cleanup.
//! - Restore never overwrites an existing file at `original_path`: collisions automatically
//!   receive ` (2)`, ` (3)`, ... suffixes.

use crate::model::FenceId;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Hard upper bound for soft-bin quota (2 GiB).
pub const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum fraction of volume free space allowed for the soft bin (5%).
pub const DEFAULT_FREE_FRACTION: f64 = 0.05;
/// Maximum directory depth walked when measuring folder size.
const MAX_SIZE_WALK_DEPTH: usize = 32;
/// Maximum entries counted in a single size walk so huge folders never stall the UI.
const MAX_SIZE_WALK_ENTRIES: usize = 20_000;

/// Quota policy: `min(max_bytes, free_bytes * max_free_fraction)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoftBinQuota {
    pub max_bytes: u64,
    pub max_free_fraction: f64,
}

impl Default for SoftBinQuota {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            max_free_fraction: DEFAULT_FREE_FRACTION,
        }
    }
}

impl SoftBinQuota {
    /// Computes the effective quota in bytes given optional volume free space.
    pub fn effective_limit(self, free_bytes: Option<u64>) -> u64 {
        match free_bytes {
            Some(free) => {
                let frac = (free as f64 * self.max_free_fraction.clamp(0.0, 1.0)) as u64;
                self.max_bytes.min(frac)
            }
            None => self.max_bytes,
        }
    }
}

/// One item stored in the soft recycle bin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoftBinEntry {
    pub id: Uuid,
    pub original_path: PathBuf,
    pub stored_path: PathBuf,
    pub display_name: String,
    pub is_folder: bool,
    pub size_bytes: u64,
    pub deleted_at_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_fence: Option<FenceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_fence_title: Option<String>,
}

/// On-disk manifest format (`soft_bin_manifest.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoftBinManifest {
    pub version: u32,
    #[serde(default)]
    pub entries: Vec<SoftBinEntry>,
    /// Saved screen coordinates `[x, y]` of the desktop 84x84 Master Recycle Bin tile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tile_pos: Option<[i32; 2]>,
}

impl Default for SoftBinManifest {
    fn default() -> Self {
        Self {
            version: 1,
            entries: Vec::new(),
            tile_pos: None,
        }
    }
}

/// Input descriptor for trashing a single path into the soft bin.
#[derive(Clone, Debug)]
pub struct TrashRequest {
    pub path: PathBuf,
    pub from_fence: Option<FenceId>,
    pub from_fence_title: Option<String>,
}

/// Result of a batch soft-delete operation.
#[derive(Clone, Debug, Default)]
pub struct SoftDeleteOutcome {
    pub added: Vec<SoftBinEntry>,
    pub evicted_to_backup: Vec<PathBuf>,
    pub errors: Vec<(PathBuf, String)>,
}

/// One item restored from the soft bin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoredEntry {
    pub id: Uuid,
    pub original_path: PathBuf,
    pub restored_path: PathBuf,
    pub from_fence: Option<FenceId>,
}

/// Result of restoring one or more entries.
#[derive(Clone, Debug, Default)]
pub struct RestoreOutcome {
    pub restored: Vec<RestoredEntry>,
    pub errors: Vec<(Uuid, String)>,
}

/// Result of emptying the soft bin into a timestamped backup directory.
#[derive(Clone, Debug, Default)]
pub struct BackupOutcome {
    pub backup_dir: Option<PathBuf>,
    pub moved_count: usize,
    pub moved_bytes: u64,
    pub errors: Vec<(Uuid, String)>,
}

/// Persistent soft recycle bin store.
#[derive(Clone, Debug)]
pub struct SoftBinStore {
    manifest_path: PathBuf,
    store_root: PathBuf,
    backup_root: PathBuf,
    quota: SoftBinQuota,
    manifest: SoftBinManifest,
}

impl SoftBinStore {
    /// Opens an existing manifest or creates an empty store in memory (directories are created
    /// lazily on first write).
    pub fn open(manifest_path: PathBuf, store_root: PathBuf, backup_root: PathBuf) -> Self {
        let manifest = fs::read(&manifest_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SoftBinManifest>(&bytes).ok())
            .unwrap_or_default();
        Self {
            manifest_path,
            store_root,
            backup_root,
            quota: SoftBinQuota::default(),
            manifest,
        }
    }

    pub fn with_quota(mut self, quota: SoftBinQuota) -> Self {
        self.quota = quota;
        self
    }

    pub fn entries(&self) -> &[SoftBinEntry] {
        &self.manifest.entries
    }

    pub fn backup_root(&self) -> &Path {
        &self.backup_root
    }

    pub fn store_root(&self) -> &Path {
        &self.store_root
    }

    pub fn total_bytes(&self) -> u64 {
        self.manifest.entries.iter().map(|e| e.size_bytes).sum()
    }

    pub fn quota(&self) -> SoftBinQuota {
        self.quota
    }

    pub fn tile_pos(&self) -> Option<[i32; 2]> {
        self.manifest.tile_pos
    }

    pub fn set_tile_pos(&mut self, x: i32, y: i32) {
        self.manifest.tile_pos = Some([x, y]);
        let _ = self.save();
    }

    /// Removes manifest records whose backing files are no longer on disk. Returns whether the
    /// manifest changed.
    pub fn prune_missing(&mut self) -> bool {
        let before = self.manifest.entries.len();
        self.manifest.entries.retain(|e| e.stored_path.exists());
        if self.manifest.entries.len() != before {
            let _ = self.save();
            true
        } else {
            false
        }
    }

    /// Moves each requested file or folder into the isolated soft-bin store and enforces quota
    /// by FIFO-evicting older items into a timestamped backup folder (never hard-deleting).
    pub fn soft_delete(
        &mut self,
        requests: &[TrashRequest],
        free_bytes: Option<u64>,
        backup_stamp: &str,
    ) -> SoftDeleteOutcome {
        let mut outcome = SoftDeleteOutcome::default();
        if requests.is_empty() {
            return outcome;
        }
        if let Err(e) = fs::create_dir_all(&self.store_root) {
            for r in requests {
                outcome
                    .errors
                    .push((r.path.clone(), format!("create store root failed: {e}")));
            }
            return outcome;
        }
        let now_unix = now_unix_secs();
        let mut newly_added_ids: HashSet<Uuid> = HashSet::new();

        for req in requests {
            let src = &req.path;
            if !src.exists() {
                outcome
                    .errors
                    .push((src.clone(), "source does not exist".into()));
                continue;
            }
            if is_inside(src, &self.store_root) || is_inside(src, &self.backup_root) {
                outcome
                    .errors
                    .push((src.clone(), "path is already inside soft-bin storage".into()));
                continue;
            }
            let Some(file_name) = src.file_name().map(|n| n.to_os_string()) else {
                outcome
                    .errors
                    .push((src.clone(), "path has no file name".into()));
                continue;
            };
            let meta = match fs::symlink_metadata(src) {
                Ok(m) => m,
                Err(e) => {
                    outcome.errors.push((src.clone(), e.to_string()));
                    continue;
                }
            };
            let is_folder = meta.is_dir();
            let size_bytes = if is_folder {
                dir_size_bounded(src)
            } else {
                meta.len()
            };
            let id = Uuid::new_v4();
            let slot = self.store_root.join(id.to_string());
            if let Err(e) = fs::create_dir_all(&slot) {
                outcome.errors.push((src.clone(), e.to_string()));
                continue;
            }
            let dst = slot.join(&file_name);
            if let Err(e) = move_path_safe(src, &dst) {
                let _ = fs::remove_dir(&slot);
                outcome.errors.push((src.clone(), e.to_string()));
                continue;
            }
            let display_name = file_name.to_string_lossy().into_owned();
            let entry = SoftBinEntry {
                id,
                original_path: src.clone(),
                stored_path: dst,
                display_name,
                is_folder,
                size_bytes,
                deleted_at_unix: now_unix,
                from_fence: req.from_fence,
                from_fence_title: req.from_fence_title.clone(),
            };
            newly_added_ids.insert(id);
            outcome.added.push(entry.clone());
            // Newest first for immediate display.
            self.manifest.entries.insert(0, entry);
        }

        // Enforce quota by moving oldest non-newly-added entries to timestamped backup.
        let limit = self.quota.effective_limit(free_bytes);
        if limit > 0 && self.total_bytes() > limit {
            let mut evict_dir: Option<PathBuf> = None;
            while self.total_bytes() > limit {
                // Find oldest entry not in the batch the user just dropped (tail = oldest).
                let oldest_idx = self
                    .manifest
                    .entries
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, e)| !newly_added_ids.contains(&e.id))
                    .min_by_key(|(_, e)| e.deleted_at_unix)
                    .map(|(i, _)| i);
                let Some(idx) = oldest_idx else {
                    break;
                };
                let entry = self.manifest.entries[idx].clone();
                let dir = match &evict_dir {
                    Some(d) => d.clone(),
                    None => {
                        let d = unique_dir_path(
                            &self.backup_root,
                            &format!("回收站-{backup_stamp}-配额归档"),
                        );
                        if fs::create_dir_all(&d).is_err() {
                            break;
                        }
                        evict_dir = Some(d.clone());
                        d
                    }
                };
                let target = unique_destination(&dir.join(&entry.display_name));
                if move_path_safe(&entry.stored_path, &target).is_ok() {
                    cleanup_empty_slot(&entry.stored_path, &self.store_root);
                    self.manifest.entries.remove(idx);
                    outcome.evicted_to_backup.push(target);
                } else {
                    break;
                }
            }
        }

        let _ = self.save();
        outcome
    }

    /// Restores the given entry IDs back to their original paths (auto-numbering on collision so
    /// existing files are never overwritten).
    pub fn restore(&mut self, ids: &[Uuid]) -> RestoreOutcome {
        let mut outcome = RestoreOutcome::default();
        if ids.is_empty() {
            return outcome;
        }
        let wanted: HashSet<Uuid> = ids.iter().copied().collect();
        let mut restored_ids: HashSet<Uuid> = HashSet::new();

        for entry in self
            .manifest
            .entries
            .iter()
            .filter(|e| wanted.contains(&e.id))
        {
            if !entry.stored_path.exists() {
                outcome
                    .errors
                    .push((entry.id, "stored item missing on disk".into()));
                continue;
            }
            if let Some(parent) = entry.original_path.parent()
                && let Err(e) = fs::create_dir_all(parent)
            {
                outcome.errors.push((entry.id, e.to_string()));
                continue;
            }
            let target = unique_destination(&entry.original_path);
            if let Err(e) = move_path_safe(&entry.stored_path, &target) {
                outcome.errors.push((entry.id, e.to_string()));
                continue;
            }
            cleanup_empty_slot(&entry.stored_path, &self.store_root);
            restored_ids.insert(entry.id);
            outcome.restored.push(RestoredEntry {
                id: entry.id,
                original_path: entry.original_path.clone(),
                restored_path: target,
                from_fence: entry.from_fence,
            });
        }

        if !restored_ids.is_empty() {
            self.manifest
                .entries
                .retain(|e| !restored_ids.contains(&e.id));
            let _ = self.save();
        }
        outcome
    }

    /// Moves all (or selected) soft-bin items into a timestamped backup folder. Never hard-deletes.
    pub fn empty_to_backup(&mut self, ids: Option<&[Uuid]>, backup_stamp: &str) -> BackupOutcome {
        let mut outcome = BackupOutcome::default();
        let targets: Vec<SoftBinEntry> = match ids {
            Some(list) => {
                let wanted: HashSet<Uuid> = list.iter().copied().collect();
                self.manifest
                    .entries
                    .iter()
                    .filter(|e| wanted.contains(&e.id))
                    .cloned()
                    .collect()
            }
            None => self.manifest.entries.clone(),
        };
        if targets.is_empty() {
            return outcome;
        }
        let dir = unique_dir_path(&self.backup_root, &format!("回收站-{backup_stamp}"));
        if let Err(e) = fs::create_dir_all(&dir) {
            for t in &targets {
                outcome.errors.push((t.id, e.to_string()));
            }
            return outcome;
        }
        let mut moved_ids: HashSet<Uuid> = HashSet::new();
        for entry in &targets {
            if !entry.stored_path.exists() {
                moved_ids.insert(entry.id);
                continue;
            }
            let dst = unique_destination(&dir.join(&entry.display_name));
            match move_path_safe(&entry.stored_path, &dst) {
                Ok(()) => {
                    cleanup_empty_slot(&entry.stored_path, &self.store_root);
                    moved_ids.insert(entry.id);
                    outcome.moved_count += 1;
                    outcome.moved_bytes = outcome.moved_bytes.saturating_add(entry.size_bytes);
                }
                Err(e) => outcome.errors.push((entry.id, e.to_string())),
            }
        }
        if !moved_ids.is_empty() {
            self.manifest.entries.retain(|e| !moved_ids.contains(&e.id));
            let _ = self.save();
        }
        if outcome.moved_count > 0 {
            outcome.backup_dir = Some(dir);
        } else {
            let _ = fs::remove_dir(&dir);
        }
        outcome
    }

    /// Removes manifest entries whose stored files were confirmed moved to Windows' Recycle Bin
    /// via `IFileOperation`, cleaning up empty slot folders and persisting the manifest.
    pub fn remove_recycled_entries(&mut self, ids: &[Uuid]) -> usize {
        let wanted: HashSet<Uuid> = ids.iter().copied().collect();
        let mut removed = 0usize;
        self.manifest.entries.retain(|e| {
            if wanted.contains(&e.id) && !e.stored_path.exists() {
                cleanup_empty_slot(&e.stored_path, &self.store_root);
                removed += 1;
                false
            } else {
                true
            }
        });
        if removed > 0 {
            let _ = self.save();
        }
        removed
    }

    /// Atomically persists the manifest via `<manifest>.tmp` + rename.
    pub fn save(&self) -> io::Result<()> {
        if let Some(parent) = self.manifest_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(&self.manifest)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let tmp = self.manifest_path.with_extension("json.tmp");
        fs::write(&tmp, bytes)?;
        // On Windows `fs::rename` fails if the destination exists; remove old manifest only after
        // the temporary file is completely written.
        if self.manifest_path.exists() {
            let _ = fs::remove_file(&self.manifest_path);
        }
        fs::rename(&tmp, &self.manifest_path)
    }
}

/// Formats a byte count for compact UI display (e.g. `12.4 KB`, `3.8 MB`, `1.25 GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

/// Returns `desired` if it does not exist, otherwise `stem (2).ext`, `stem (3).ext`, ...
pub fn unique_destination(desired: &Path) -> PathBuf {
    if !desired.exists() {
        return desired.to_path_buf();
    }
    let parent = desired.parent().unwrap_or_else(|| Path::new(""));
    let stem = desired
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".into());
    let ext = desired
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 2..10_000u32 {
        let candidate = parent.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{stem}-{}{ext}", Uuid::new_v4()))
}

fn unique_dir_path(root: &Path, name: &str) -> PathBuf {
    let base = root.join(name);
    if !base.exists() {
        return base;
    }
    for n in 2..1000u32 {
        let candidate = root.join(format!("{name}-{n}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    root.join(format!("{name}-{}", Uuid::new_v4()))
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_inside(path: &Path, dir: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    let p = norm(path);
    let d = norm(dir).trim_end_matches('\\').to_string();
    !d.is_empty() && (p == d || p.starts_with(&format!("{d}\\")))
}

fn cleanup_empty_slot(stored_path: &Path, store_root: &Path) {
    if let Some(slot) = stored_path.parent()
        && slot != store_root
        && is_inside(slot, store_root)
    {
        let _ = fs::remove_dir(slot);
    }
}

/// Moves `src` to `dst` using O(1) `fs::rename` on the same volume, falling back to verified
/// copy + cleanup only when crossing volumes.
fn move_path_safe(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            // Only fall back to copy+remove on cross-device moves (Windows ERROR_NOT_SAME_DEVICE=17
            // or Unix EXDEV).
            let cross_dev = matches!(
                rename_err.kind(),
                io::ErrorKind::CrossesDevices
            ) || rename_err.raw_os_error() == Some(17);
            if !cross_dev {
                return Err(rename_err);
            }
            let meta = fs::symlink_metadata(src)?;
            if meta.is_dir() {
                copy_dir_recursive(src, dst)?;
                fs::remove_dir_all(src)?;
            } else {
                let copied = fs::copy(src, dst)?;
                if copied != meta.len() {
                    let _ = fs::remove_file(dst);
                    return Err(io::Error::other("cross-volume copy size mismatch"));
                }
                fs::remove_file(src)?;
            }
            Ok(())
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn dir_size_bounded(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut visited = 0usize;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_SIZE_WALK_DEPTH || visited >= MAX_SIZE_WALK_ENTRIES {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited >= MAX_SIZE_WALK_ENTRIES {
                break;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push((entry.path(), depth + 1));
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_sandbox(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pecofence-softbin-{name}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn soft_delete_and_restore_roundtrip_preserves_files_and_fence() {
        let root = temp_sandbox("roundtrip");
        let desk = root.join("desktop");
        fs::create_dir_all(&desk).unwrap();
        let file = desk.join("notes.txt");
        fs::write(&file, b"hello soft bin").unwrap();

        let mut store = SoftBinStore::open(
            root.join("manifest.json"),
            root.join("items"),
            root.join("backups"),
        );
        let fence_id = Uuid::new_v4();
        let out = store.soft_delete(
            &[TrashRequest {
                path: file.clone(),
                from_fence: Some(fence_id),
                from_fence_title: Some("工作".into()),
            }],
            Some(100 * 1024 * 1024 * 1024),
            "20261227-1920",
        );
        assert!(out.errors.is_empty());
        assert_eq!(out.added.len(), 1);
        assert!(!file.exists(), "source file moved into soft bin");
        assert!(out.added[0].stored_path.exists());

        // Reload from disk to verify persistence.
        let mut reloaded = SoftBinStore::open(
            root.join("manifest.json"),
            root.join("items"),
            root.join("backups"),
        );
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.entries()[0].from_fence, Some(fence_id));

        let restored = reloaded.restore(&[out.added[0].id]);
        assert!(restored.errors.is_empty());
        assert_eq!(restored.restored.len(), 1);
        assert_eq!(restored.restored[0].restored_path, file);
        assert_eq!(fs::read(&file).unwrap(), b"hello soft bin");
        assert!(reloaded.entries().is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_collision_auto_numbers_without_overwriting() {
        let root = temp_sandbox("collision");
        let desk = root.join("desktop");
        fs::create_dir_all(&desk).unwrap();
        let file = desk.join("report.docx");
        fs::write(&file, b"original-v1").unwrap();

        let mut store = SoftBinStore::open(
            root.join("manifest.json"),
            root.join("items"),
            root.join("backups"),
        );
        let trashed = store.soft_delete(
            &[TrashRequest {
                path: file.clone(),
                from_fence: None,
                from_fence_title: None,
            }],
            None,
            "20261227-1921",
        );
        // A new file appears at the original path before restore.
        fs::write(&file, b"newer-v2").unwrap();

        let restored = store.restore(&[trashed.added[0].id]);
        assert_eq!(restored.restored.len(), 1);
        let expected = desk.join("report (2).docx");
        assert_eq!(restored.restored[0].restored_path, expected);
        assert_eq!(fs::read(&file).unwrap(), b"newer-v2");
        assert_eq!(fs::read(&expected).unwrap(), b"original-v1");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_to_backup_moves_files_without_hard_deleting() {
        let root = temp_sandbox("backup");
        let desk = root.join("desktop");
        fs::create_dir_all(&desk).unwrap();
        let f1 = desk.join("a.txt");
        let f2 = desk.join("b.txt");
        fs::write(&f1, b"alpha").unwrap();
        fs::write(&f2, b"beta").unwrap();

        let mut store = SoftBinStore::open(
            root.join("manifest.json"),
            root.join("items"),
            root.join("backups"),
        );
        store.soft_delete(
            &[
                TrashRequest {
                    path: f1,
                    from_fence: None,
                    from_fence_title: None,
                },
                TrashRequest {
                    path: f2,
                    from_fence: None,
                    from_fence_title: None,
                },
            ],
            None,
            "20261227-1922",
        );
        assert_eq!(store.entries().len(), 2);

        let backed = store.empty_to_backup(None, "20261227-1923");
        assert_eq!(backed.moved_count, 2);
        assert!(store.entries().is_empty());
        let bdir = backed.backup_dir.unwrap();
        assert_eq!(fs::read(bdir.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(fs::read(bdir.join("b.txt")).unwrap(), b"beta");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn quota_overflow_evicts_oldest_to_backup_instead_of_deleting() {
        let root = temp_sandbox("quota");
        let desk = root.join("desktop");
        fs::create_dir_all(&desk).unwrap();
        let old_file = desk.join("old.bin");
        let new_file = desk.join("new.bin");
        fs::write(&old_file, vec![1u8; 600]).unwrap();
        fs::write(&new_file, vec![2u8; 600]).unwrap();

        let mut store = SoftBinStore::open(
            root.join("manifest.json"),
            root.join("items"),
            root.join("backups"),
        )
        .with_quota(SoftBinQuota {
            max_bytes: 1000,
            max_free_fraction: 0.05,
        });

        let first = store.soft_delete(
            &[TrashRequest {
                path: old_file,
                from_fence: None,
                from_fence_title: None,
            }],
            Some(100_000),
            "20261227-1924",
        );
        assert_eq!(first.added.len(), 1);
        assert!(first.evicted_to_backup.is_empty());

        // Second item pushes total to 1200 > 1000: oldest item must move to backup, not vanish.
        let second = store.soft_delete(
            &[TrashRequest {
                path: new_file,
                from_fence: None,
                from_fence_title: None,
            }],
            Some(100_000),
            "20261227-1925",
        );
        assert_eq!(second.added.len(), 1);
        assert_eq!(second.evicted_to_backup.len(), 1);
        assert!(second.evicted_to_backup[0].exists());
        assert_eq!(fs::read(&second.evicted_to_backup[0]).unwrap().len(), 600);
        assert_eq!(store.entries().len(), 1);
        assert_eq!(store.entries()[0].display_name, "new.bin");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn quota_uses_minimum_of_2gb_and_5_percent_free() {
        let q = SoftBinQuota::default();
        // 100 GiB free -> 5% is 5 GiB -> capped at 2 GiB.
        assert_eq!(
            q.effective_limit(Some(100 * 1024 * 1024 * 1024)),
            DEFAULT_MAX_BYTES
        );
        // 10 GiB free -> 5% is 512 MiB -> below 2 GiB cap.
        assert_eq!(
            q.effective_limit(Some(10 * 1024 * 1024 * 1024)),
            512 * 1024 * 1024
        );
    }
}
