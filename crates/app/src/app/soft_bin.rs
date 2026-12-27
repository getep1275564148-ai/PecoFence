//! App-side orchestration for PoC-2 Dual-Layer Soft Recycle Bin:
//! - Single `SoftBinStore` backing both the floating drag-time trash dock and the persistent
//!   Global Soft Recycle Bin fence (`FenceTool::SoftBin`).
//! - Zero hard-delete, `Ctrl+Z` undo, collision-free restore back to original fence, and
//!   timestamped backup folder archiving.

use super::*;
use crate::fence_window::{SoftBinRowView, SoftBinView};
use pecofence_core::soft_bin::{SoftBinStore, TrashRequest, format_bytes};
use pecofence_core::{FenceTool, ItemId};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Opens the persistent Soft Recycle Bin store.
///
/// Manifest lives beside `config.json` (portable-friendly), while stored items and backups live
/// under `%LOCALAPPDATA%\PecoFence\soft-bin\` (same C: volume as Desktop so same-volume moves
/// are O(1) zero-copy `MoveFileEx`). Falls back beside `config.json` if LocalAppData is missing.
pub(super) fn open_soft_bin_store(config_path: &Path) -> SoftBinStore {
    let cfg_dir = config_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let manifest_path = cfg_dir.join("soft_bin_manifest.json");
    let data_base = pecofence_platform::shell::local_app_data()
        .map(|(p, _)| p.join("PecoFence"))
        .unwrap_or(cfg_dir);
    let store_root = data_base.join("soft-bin").join("items");
    let backup_root = data_base.join("soft-bin-backups");
    let mut store = SoftBinStore::open(manifest_path, store_root, backup_root);
    store.prune_missing();
    store
}

/// Formats local current timestamp as `YYYYMMDD-HHmm` using Windows local system time.
fn local_backup_stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Offset to Asia/Shanghai or system local offset via `fileinfo`? Use Windows GetLocalTime
    // directly for exact local wall-clock timestamp with zero external dependencies.
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    windows_core::link!("kernel32.dll" "system" fn GetLocalTime(lp: *mut SystemTimeWin));
    let mut st = SystemTimeWin::default();
    // SAFETY: `GetLocalTime` writes into a valid `SYSTEMTIME` struct.
    unsafe { GetLocalTime(&mut st) };
    if st.year >= 2000 {
        format!(
            "{:04}{:02}{:02}-{:02}{:02}",
            st.year, st.month, st.day, st.hour, st.minute
        )
    } else {
        format!("{now}")
    }
}

/// Queries available free bytes on the volume holding `dir` for the 5% free-space quota cap.
fn volume_free_bytes(dir: &Path) -> Option<u64> {
    windows_core::link!("kernel32.dll" "system" fn GetDiskFreeSpaceExW(
        dir: *const u16,
        free_avail: *mut u64,
        total_bytes: *mut u64,
        total_free: *mut u64,
    ) -> i32);
    let probe = dir
        .ancestors()
        .find(|p| p.exists())
        .unwrap_or_else(|| Path::new(r"C:\"));
    let mut wide: Vec<u16> = probe
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut free_avail = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    // SAFETY: NUL-terminated UTF-16 path and valid output pointers.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_mut_ptr(),
            &mut free_avail,
            &mut total,
            &mut total_free,
        )
    };
    (ok != 0).then_some(free_avail)
}

impl App {
    /// Initializes the floating drag-time Liquid Glass trash dock once.
    pub(super) fn ensure_soft_bin_dock(&mut self) {
        if self.soft_bin_dock.is_some() {
            return;
        }
        match crate::soft_bin_dock::SoftBinDock::new(&self.ctx) {
            Ok(dock) => self.soft_bin_dock = Some(dock),
            Err(e) => tracing::warn!(error = %e, "soft bin dock could not be created"),
        }
    }

    /// Builds the view model pushed into any fence showing `FenceTool::SoftBin`.
    pub(super) fn build_soft_bin_view(&self, prev_selected: &HashSet<uuid::Uuid>) -> SoftBinView {
        let mut icons = self.ctx.icons.borrow_mut();
        let rows: Vec<SoftBinRowView> = self
            .soft_bin
            .entries()
            .iter()
            .map(|e| {
                let from_label = e
                    .from_fence_title
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("桌面");
                let subtitle = format!("来自 {from_label} · {}", format_bytes(e.size_bytes));
                let icon_key_model = pecofence_core::IconKey::ByContent {
                    path: e.stored_path.to_string_lossy().to_lowercase(),
                    mtime: e.deleted_at_unix as i64,
                };
                let icon = match icons.get(&icon_key_model, &e.stored_path, 32, 96, false) {
                    crate::icons::Lookup::Ready(img) => img,
                    crate::icons::Lookup::Pending => None,
                };
                SoftBinRowView {
                    id: e.id,
                    name: e.display_name.clone(),
                    subtitle,
                    icon_key: format!("softbin:{}", e.id),
                    icon,
                    is_folder: e.is_folder,
                    selected: prev_selected.contains(&e.id),
                }
            })
            .collect();
        let total = self.soft_bin.total_bytes();
        let count = rows.len();
        let footer_summary = if count == 0 {
            String::new()
        } else {
            format!("{count} 项 · {}", format_bytes(total))
        };
        SoftBinView {
            rows,
            footer_summary,
            scroll_y: 0.0,
            hover: pecofence_render::soft_bin_ui::SoftBinHit::None,
            destroy_started: None,
        }
    }

    /// Refreshes every open fence window currently showing `FenceTool::SoftBin`.
    pub(super) fn refresh_soft_bin_views(&self) {
        let ids: Vec<FenceId> = self
            .state
            .fences()
            .iter()
            .filter(|f| f.tool == Some(FenceTool::SoftBin))
            .map(|f| f.id)
            .collect();
        for id in ids {
            let host = self.state.host_of(id);
            if let Some(w) = self.fences.get(&host)
                && w.active_fence() == id
            {
                let prev = w.soft_bin_selected();
                w.set_soft_bin(Some(self.build_soft_bin_view(&prev)));
            }
        }
    }

    /// Moves files/icons into the soft recycle bin (zero hard-delete, `Ctrl+Z` undoable).
    pub(super) fn soft_bin_trash(
        &mut self,
        paths: Vec<PathBuf>,
        items: Vec<ItemId>,
        from_fence: Option<FenceId>,
    ) {
        let mut requests = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let fence_title = |id: FenceId| -> Option<String> {
            self.state.fence(id).map(|f| f.title.clone())
        };
        let fence_of_item = |id: ItemId| -> Option<FenceId> {
            self.state
                .fences()
                .iter()
                .find(|f| f.items.iter().any(|r| r.item_id == id))
                .map(|f| f.id)
        };

        for id in &items {
            if let Some(item) = self.state.config.items.get(id)
                && let Some(raw_path) = item.path.as_deref()
            {
                let p = PathBuf::from(raw_path);
                let key = p.to_string_lossy().to_lowercase();
                if seen.insert(key) {
                    let owner = from_fence.or_else(|| fence_of_item(*id));
                    requests.push(TrashRequest {
                        path: p,
                        from_fence: owner,
                        from_fence_title: owner.and_then(fence_title),
                    });
                }
            }
        }
        for p in paths {
            let key = p.to_string_lossy().to_lowercase();
            if seen.insert(key) {
                let owner = from_fence.or_else(|| {
                    self.state
                        .item_by_path(&p)
                        .and_then(fence_of_item)
                });
                requests.push(TrashRequest {
                    path: p,
                    from_fence: owner,
                    from_fence_title: owner.and_then(fence_title),
                });
            }
        }
        if requests.is_empty() {
            return;
        }

        let free = volume_free_bytes(self.soft_bin.store_root());
        let stamp = local_backup_stamp();
        let outcome = self.soft_bin.soft_delete(&requests, free, &stamp);
        if !outcome.errors.is_empty() {
            for (path, err) in &outcome.errors {
                tracing::warn!(path = %path.display(), error = %err, "soft bin trash skipped item");
            }
        }
        if outcome.added.is_empty() {
            return;
        }
        let ids: Vec<uuid::Uuid> = outcome.added.iter().map(|e| e.id).collect();
        let count = ids.len();
        self.push_undo(undo::UndoStep::SoftBinTrash { ids });

        let report = self.sync_desktop_if_available("soft bin trash");
        if report.changed() {
            self.refresh_all();
        }
        self.refresh_soft_bin_views();
        self.schedule_save();

        let msg = if outcome.evicted_to_backup.is_empty() {
            format!("已移入软回收站（{count} 项）· Ctrl+Z 可撤销")
        } else {
            format!(
                "已移入软回收站（{count} 项），{} 项超配额已自动归入备份",
                outcome.evicted_to_backup.len()
            )
        };
        tracing::info!(count, evicted = outcome.evicted_to_backup.len(), "soft bin trashed items");
        self.toast(msg);
    }

    /// Restores the given soft-bin entry IDs back to their original paths and fences.
    pub(super) fn soft_bin_restore(&mut self, ids: &[uuid::Uuid]) -> usize {
        let outcome = self.soft_bin.restore(ids);
        for (id, err) in &outcome.errors {
            tracing::warn!(%id, error = %err, "soft bin restore failed for item");
        }
        if outcome.restored.is_empty() {
            self.refresh_soft_bin_views();
            return 0;
        }
        for entry in &outcome.restored {
            if let Some(fence) = entry.from_fence
                && self.state.fence(fence).is_some()
            {
                self.pending_routes.push(PendingRoute {
                    fence,
                    path: entry.restored_path.clone(),
                    since: Instant::now(),
                    rename: false,
                });
            }
        }
        let report = self.sync_desktop_if_available("soft bin restore");
        self.route_pending_creation();
        if report.changed() {
            self.refresh_all();
        }
        self.refresh_soft_bin_views();
        self.schedule_save();
        let count = outcome.restored.len();
        tracing::info!(count, "soft bin restored items");
        self.toast(format!("已从软回收站还原 {count} 项"));
        count
    }

    /// Moves all items currently in the soft recycle bin into a timestamped backup folder.
    pub(super) fn soft_bin_empty_to_backup(&mut self) {
        let stamp = local_backup_stamp();
        let outcome = self.soft_bin.empty_to_backup(None, &stamp);
        for (id, err) in &outcome.errors {
            tracing::warn!(%id, error = %err, "soft bin backup archive error");
        }
        self.refresh_soft_bin_views();
        if outcome.moved_count > 0 {
            tracing::info!(
                count = outcome.moved_count,
                bytes = outcome.moved_bytes,
                dir = ?outcome.backup_dir,
                "soft bin emptied to backup"
            );
            self.toast(format!(
                "已安全清空至备份（{} 项，零硬删）",
                outcome.moved_count
            ));
        }
    }

    /// Opens the soft-bin timestamped backup root folder in File Explorer.
    pub(super) fn soft_bin_open_backups(&self) {
        let dir = self.soft_bin.backup_root();
        let _ = std::fs::create_dir_all(dir);
        super::portals::open_folder_in_explorer(dir);
    }

    /// Creates or brings forward the persistent Global Soft Recycle Bin fence (`FenceTool::SoftBin`).
    pub(super) fn create_or_focus_soft_bin_fence(&mut self, x: i32, y: i32) {
        if let Some(existing) = self
            .state
            .fences()
            .iter()
            .find(|f| f.tool == Some(FenceTool::SoftBin))
            .map(|f| f.id)
        {
            let host = self.state.host_of(existing);
            if let Some(w) = self.fences.get(&host) {
                w.show(false);
                self.queue.push(Command::RaiseFence(w.hwnd()));
            }
            self.refresh_soft_bin_views();
            return;
        }
        self.create_tool_fence(tools::NewTool::SoftBin, Some("软回收站"), None, x, y);
        self.refresh_soft_bin_views();
    }
}
