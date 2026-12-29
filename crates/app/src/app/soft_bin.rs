//! App-side orchestration for PoC-2.5 Dual-Layer Soft Recycle Bin:
//! - Single `SoftBinStore` backing the zero-latency floating drag-time trash icon, the desktop
//!   84×84 Master Recycle Bin tile, and the expanded Global Soft Recycle Bin panel (`FenceTool::SoftBin`).
//! - Live appearance customization synced directly from「设置 › 栅栏 › 外观」.
//! - In-app Liquid Glass `Ctrl+Z` undo toast on every trash drop.

use super::*;
use crate::fence_window::{SoftBinRowView, SoftBinView};
use pecofence_core::soft_bin::{SoftBinStore, TrashRequest, format_bytes};
use pecofence_core::{FenceMaterial, FenceTool, GlassTone, ItemId};
use pecofence_platform::monitors;
use pecofence_render::ColorF;
use pecofence_render::soft_bin_ui::SoftBinLook;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Opens the persistent Soft Recycle Bin store.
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

fn local_backup_stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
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
    // SAFETY: valid SYSTEMTIME struct pointer.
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
    /// Computes the customized Liquid Glass / Frosted visual look for both the 84×84 desktop
    /// Master Recycle Bin tile and the 76×76 floating drag trash icon from the「软回收站」fence's
    ///「设置 › 栅栏 › 外观」override (falling back to global theme settings).
    pub(super) fn compute_soft_bin_look(&self) -> SoftBinLook {
        let theme = self.ctx.theme.borrow();
        let fence = self
            .state
            .fences()
            .iter()
            .find(|f| f.tool == Some(FenceTool::SoftBin));
        let ov = fence.and_then(|f| f.appearance.as_ref());

        let tone = ov.and_then(|a| a.glass_tone).unwrap_or(GlassTone::Auto);
        let dark_base = match tone {
            GlassTone::Dark => true,
            GlassTone::Light => false,
            GlassTone::Clear | GlassTone::Auto => super::visuals::desktop_wallpaper_brightness()
                .map_or(theme.text_primary.r > 0.5, |b| b < 140),
        };
        let mat = ov.and_then(|a| a.material);
        let opacity_scale = ov.and_then(|a| a.opacity).unwrap_or(1.0).clamp(0.15, 1.5);
        let base_alpha = match (tone, mat) {
            (GlassTone::Clear, _) => 0.28,
            (_, Some(FenceMaterial::Acrylic)) => 0.72,
            (_, Some(FenceMaterial::Fluent)) => 0.82,
            (_, Some(FenceMaterial::Frosted)) => 0.58,
            _ if dark_base => 0.46,
            _ => 0.52,
        };
        let alpha = (base_alpha * opacity_scale).clamp(0.20, 0.90);

        let mut bg = if dark_base {
            ColorF {
                r: 0.06,
                g: 0.08,
                b: 0.12,
                a: alpha,
            }
        } else {
            ColorF {
                r: 0.94,
                g: 0.96,
                b: 0.99,
                a: alpha,
            }
        };
        // Blend optional per-fence tint color (「色调」in「设置 › 栅栏 › 外观」).
        if let Some([r, g, b]) = ov.and_then(|a| a.tint_rgb) {
            let mix = 0.42;
            bg.r = bg.r * (1.0 - mix) + (f32::from(r) / 255.0) * mix;
            bg.g = bg.g * (1.0 - mix) + (f32::from(g) / 255.0) * mix;
            bg.b = bg.b * (1.0 - mix) + (f32::from(b) / 255.0) * mix;
        }

        let rim_strength = ov
            .and_then(|a| a.glass_rim)
            .map(|r| r.clamp(0.0, 1.5))
            .unwrap_or(0.22);
        let rim_width = if rim_strength <= 0.01 {
            0.0
        } else {
            (0.85 + rim_strength * 0.35).clamp(0.8, 1.35)
        };
        let rim = if dark_base {
            ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: (0.10 + rim_strength * 0.32).clamp(0.0, 0.62),
            }
        } else {
            ColorF {
                r: 0.12,
                g: 0.16,
                b: 0.24,
                a: (0.10 + rim_strength * 0.26).clamp(0.0, 0.50),
            }
        };

        let icon = if dark_base {
            ColorF {
                r: 0.96,
                g: 0.97,
                b: 1.0,
                a: 0.94,
            }
        } else {
            ColorF {
                r: 0.12,
                g: 0.15,
                b: 0.22,
                a: 0.92,
            }
        };

        let sheen_a = match mat {
            Some(FenceMaterial::Fluent) => 0.03,
            Some(FenceMaterial::Acrylic) => 0.06,
            _ => if dark_base { 0.12 } else { 0.22 },
        };
        let corner_radius = ov
            .and_then(|a| a.corner_radius)
            .map(|r| f32::from(r).clamp(4.0, 34.0))
            .unwrap_or(20.0);
        let blur_dip = ov
            .and_then(|a| a.glass_blur)
            .map(|b| b.clamp(0.0, 24.0))
            .unwrap_or(match mat {
                Some(FenceMaterial::Frosted) => 18.0,
                Some(FenceMaterial::Acrylic) => 16.0,
                _ => 10.0,
            });
        let refraction = ov
            .and_then(|a| a.glass_refraction)
            .map(|r| r.clamp(0.0, 1.5))
            .unwrap_or(match mat {
                Some(FenceMaterial::Frosted) => 0.35,
                Some(FenceMaterial::Acrylic) => 0.0,
                _ => 1.0,
            });
        let use_gpu_glass = !matches!(mat, Some(FenceMaterial::Fluent));

        SoftBinLook {
            bg,
            sheen: ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: sheen_a,
            },
            rim,
            rim_width,
            icon,
            accent: theme.accent,
            corner_radius,
            blur_dip,
            refraction,
            rim_light: rim_strength,
            use_gpu_glass,
        }
    }

    /// Computes a Liquid Glass / Frosted visual look that matches normal folder fences (`draw_plate`)
    /// 1:1 so the Dock bar shares the exact same crystal-clear blur, veil, rim, and tone.
    pub(super) fn compute_dock_look(&self) -> SoftBinLook {
        let theme = self.ctx.theme.borrow();
        // Prefer the customized appearance used by the user's normal folder fences so changing
        //「设置 › 栅栏 › 外观」/「应用到所有栅栏」immediately keeps the Dock visually identical.
        let sample = self
            .state
            .fences()
            .iter()
            .find(|f| f.tool.is_none() && !f.desktop_layout && f.appearance.is_some())
            .or_else(|| {
                self.state
                    .fences()
                    .iter()
                    .find(|f| f.tool.is_none() && !f.desktop_layout)
            });
        let ov = sample.and_then(|f| f.appearance.as_ref());
        let tone = ov.and_then(|a| a.glass_tone).unwrap_or(GlassTone::Auto);
        let dark_backdrop = theme.text_primary.r > 0.5;
        let mat = ov.and_then(|a| a.material);
        let opacity = ov.and_then(|a| a.opacity).unwrap_or(1.0).clamp(0.15, 1.5);

        // Exact translucent veil formula from `fence_chrome.rs::draw_plate`.
        let mut bg = match mat {
            Some(FenceMaterial::Fluent) => {
                let base = if dark_backdrop {
                    ColorF::from_rgba8(0x18, 0x1B, 0x22, 0xD0)
                } else {
                    ColorF::from_rgba8(0xF4, 0xF7, 0xFC, 0xD8)
                };
                ColorF {
                    a: (base.a * opacity.min(1.0)).clamp(0.15, 0.92),
                    ..base
                }
            }
            Some(FenceMaterial::Acrylic) => {
                let base = if dark_backdrop {
                    ColorF::from_rgba8(0x10, 0x14, 0x1D, 0x82)
                } else {
                    ColorF::from_rgba8(0xF5, 0xF8, 0xFC, 0x7A)
                };
                ColorF {
                    a: (base.a * opacity.min(1.0)).clamp(0.12, 0.86),
                    ..base
                }
            }
            _ => {
                let base = if theme.glass_layer_fill.a >= 0.05 {
                    theme.glass_layer_fill
                } else {
                    match tone {
                        GlassTone::Auto => {
                            if dark_backdrop {
                                ColorF::from_rgba8(0x0C, 0x10, 0x18, 0x3A)
                            } else {
                                ColorF::from_rgba8(0xF6, 0xF8, 0xFC, 0x22)
                            }
                        }
                        GlassTone::Clear => {
                            if dark_backdrop {
                                ColorF::from_rgba8(0x0C, 0x10, 0x18, 0x14)
                            } else {
                                ColorF::from_rgba8(0xFF, 0xFF, 0xFF, 0x10)
                            }
                        }
                        GlassTone::Dark => ColorF::from_rgba8(0x0A, 0x0E, 0x16, 0x56),
                        GlassTone::Light => ColorF::from_rgba8(0xF4, 0xF7, 0xFC, 0x36),
                    }
                };
                ColorF {
                    a: (base.a * opacity.min(1.0)).clamp(0.04, 0.85),
                    ..base
                }
            }
        };
        if let Some([r, g, b]) = ov.and_then(|a| a.tint_rgb) {
            let mix = 0.36;
            bg.r = bg.r * (1.0 - mix) + (f32::from(r) / 255.0) * mix;
            bg.g = bg.g * (1.0 - mix) + (f32::from(g) / 255.0) * mix;
            bg.b = bg.b * (1.0 - mix) + (f32::from(b) / 255.0) * mix;
        }

        let rim_strength = ov
            .and_then(|a| a.glass_rim)
            .map(|r| r.clamp(0.0, 1.5))
            .unwrap_or(theme.lens.rim_light.clamp(0.0, 1.5));
        let rim_width = if rim_strength <= 0.01 {
            0.0
        } else {
            (0.85 + rim_strength * 0.28).clamp(0.8, 1.25)
        };
        let rim = if dark_backdrop {
            ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: (0.14 + rim_strength * 0.24).clamp(0.0, 0.56),
            }
        } else {
            ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: (0.18 + rim_strength * 0.26).clamp(0.0, 0.62),
            }
        };
        let blur_dip = ov
            .and_then(|a| a.glass_blur)
            .map(|b| b.clamp(0.0, 24.0))
            .unwrap_or(match mat {
                Some(FenceMaterial::Frosted) => 18.0,
                Some(FenceMaterial::Acrylic) => 14.0,
                _ => 6.0,
            });
        let refraction = ov
            .and_then(|a| a.glass_refraction)
            .map(|r| r.clamp(0.0, 1.5))
            .unwrap_or(theme.lens.refraction.clamp(0.0, 1.5));
        let corner_radius = ov
            .and_then(|a| a.corner_radius)
            .map(|r| f32::from(r).clamp(6.0, 32.0))
            .unwrap_or(theme.corner_radius.clamp(12.0, 28.0));
        let use_gpu_glass = !matches!(mat, Some(FenceMaterial::Fluent));

        SoftBinLook {
            bg,
            sheen: ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: if dark_backdrop { 0.08 } else { 0.14 },
            },
            rim,
            rim_width,
            icon: theme.text_primary,
            accent: theme.accent,
            corner_radius,
            blur_dip,
            refraction,
            rim_light: rim_strength,
            use_gpu_glass,
        }
    }

    /// Pushes the customized SoftBin look live to the desktop 84×84 Master Tile and syncs Dock look.
    pub(super) fn sync_soft_bin_appearance(&self) {
        let look = self.compute_soft_bin_look();
        if let Some(tile) = &self.soft_bin_tile {
            tile.set_look(look);
        }
        if let Some(dock) = &self.dock_bar {
            dock.set_look(self.compute_dock_look());
        }
    }

    /// Initializes or hides the standalone desktop 84×84 Master Recycle Bin tile depending on
    /// whether the user merged it into the right end of the Dock bar.
    pub(super) fn ensure_soft_bin_dock(&mut self) {
        let tools = &self.state.config.settings.tools;
        let merged_into_dock =
            tools.enabled && tools.dock_enabled && tools.dock_merge_recycle_bin;
        if merged_into_dock {
            if self.soft_bin_tile.take().is_some() {
                tracing::info!("standalone soft bin tile hidden (merged into Dock bar)");
            }
            if let Some(dock) = &self.dock_bar {
                dock.set_recycle_count(self.soft_bin.entries().len());
            }
            return;
        }
        let look = self.compute_soft_bin_look();
        if self.soft_bin_tile.is_none() {
            let saved_pos = self.soft_bin.tile_pos();
            let count = self.soft_bin.entries().len();
            match crate::soft_bin_tile::SoftBinTile::new(&self.ctx, saved_pos, look, count) {
                Ok(tile) => self.soft_bin_tile = Some(tile),
                Err(e) => tracing::warn!(error = %e, "desktop master soft bin tile failed"),
            }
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
                    stored_path: e.stored_path.clone(),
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

    /// Refreshes every open SoftBin fence window AND updates the Master Tile / Dock bin badge.
    pub(super) fn refresh_soft_bin_views(&self) {
        let count = self.soft_bin.entries().len();
        if let Some(tile) = &self.soft_bin_tile {
            tile.set_count(count);
        }
        if let Some(dock) = &self.dock_bar {
            dock.set_recycle_count(count);
        }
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

    /// Moves files/icons into the soft recycle bin (zero hard-delete, instant in-app Ctrl+Z toast).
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
                let owner = from_fence.or_else(|| self.state.item_by_path(&p).and_then(fence_of_item));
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
        for (path, err) in &outcome.errors {
            tracing::warn!(path = %path.display(), error = %err, "soft bin trash skipped item");
        }
        if outcome.added.is_empty() {
            return;
        }
        let ids: Vec<uuid::Uuid> = outcome.added.iter().map(|e| e.id).collect();
        let count = ids.len();
        let batch_id = undo::next_soft_bin_batch_id();
        self.push_undo(undo::UndoStep::SoftBinTrash { batch_id, ids });

        let report = self.sync_desktop_if_available("soft bin trash");
        if report.changed() {
            self.refresh_all();
        }
        self.refresh_soft_bin_views();
        if let Some(tile) = &self.soft_bin_tile {
            tile.play_trash_anim();
        }
        if let Some(dock) = &self.dock_bar {
            dock.play_trash_anim();
        }
        self.schedule_save();

        tracing::info!(
            count,
            evicted = outcome.evicted_to_backup.len(),
            "soft bin trashed items"
        );
        self.offer_undo_soft_bin(batch_id, count, outcome.evicted_to_backup.len());
    }

    /// Restores the given soft-bin entry IDs back to their original paths and fences.
    pub(super) fn soft_bin_restore(&mut self, ids: &[uuid::Uuid]) -> usize {
        self.soft_bin_restore_to(ids, None)
    }

    /// Restores soft-bin entries and optionally routes them into the fence window `target_hwnd`
    /// where the user dropped them (used by drag-out restore from the expanded SoftBin panel).
    pub(super) fn soft_bin_restore_to(
        &mut self,
        ids: &[uuid::Uuid],
        target_hwnd: Option<HWND>,
    ) -> usize {
        let explicit_fence = target_hwnd.and_then(|hwnd| {
            self.fences
                .iter()
                .find(|(_, w)| w.hwnd() == hwnd)
                .map(|(_, w)| w.active_fence())
                .filter(|id| {
                    self.state
                        .fence(*id)
                        .is_some_and(|f| f.tool != Some(FenceTool::SoftBin))
                })
        });
        let outcome = self.soft_bin.restore(ids);
        for (id, err) in &outcome.errors {
            tracing::warn!(%id, error = %err, "soft bin restore failed for item");
        }
        if outcome.restored.is_empty() {
            self.refresh_soft_bin_views();
            return 0;
        }
        for entry in &outcome.restored {
            let dest_fence = explicit_fence.or(entry.from_fence);
            if let Some(fence) = dest_fence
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
        tracing::info!(count, ?explicit_fence, "soft bin restored items");
        count
    }

    fn soft_bin_dialog_owner(&self) -> Option<HWND> {
        self.state
            .fences()
            .iter()
            .find(|f| f.tool == Some(FenceTool::SoftBin))
            .and_then(|f| self.fences.get(&self.state.host_of(f.id)))
            .filter(|w| w.is_visible())
            .map(|w| w.hwnd())
    }

    /// Permanently deletes selected (or all, when `ids` is empty) soft-bin items directly via
    /// Windows' native `IFileOperation` confirmation dialog, bypassing the System Recycle Bin.
    pub(super) fn soft_bin_permanent_delete(&mut self, ids: Vec<uuid::Uuid>) {
        self.start_soft_bin_shell_delete(ids, true);
    }

    /// Moves all items currently in the soft recycle bin directly into Windows' System Recycle
    /// Bin via `IFileOperation` on a worker thread.
    pub(super) fn soft_bin_empty_to_system_recycle(&mut self) {
        self.start_soft_bin_shell_delete(Vec::new(), false);
    }

    fn start_soft_bin_shell_delete(&mut self, selected: Vec<uuid::Uuid>, permanent: bool) {
        let filter: Option<HashSet<uuid::Uuid>> = (!selected.is_empty()).then(|| {
            selected.into_iter().collect()
        });
        let entries: Vec<_> = self
            .soft_bin
            .entries()
            .iter()
            .filter(|e| filter.as_ref().is_none_or(|set| set.contains(&e.id)))
            .cloned()
            .collect();
        if entries.is_empty() {
            return;
        }
        let ids: Vec<uuid::Uuid> = entries.iter().map(|e| e.id).collect();
        let paths: Vec<PathBuf> = entries
            .iter()
            .filter(|e| e.stored_path.exists())
            .map(|e| e.stored_path.clone())
            .collect();
        if paths.is_empty() {
            let removed = self.soft_bin.remove_recycled_entries(&ids);
            self.refresh_soft_bin_views();
            if removed > 0 {
                self.toast(format!("已清理失效条目（{} 项）", removed));
            }
            return;
        }
        let owner = self.soft_bin_dialog_owner();
        let then = super::fileops::FileOpThen::SoftBinDelete { ids, permanent };
        self.run_fileop(owner, then, move |owner| {
            let recycled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            pecofence_platform::shell::delete_items(&paths, owner, permanent, &recycled)
        });
    }

    pub(super) fn finish_soft_bin_delete(
        &mut self,
        ids: &[uuid::Uuid],
        permanent: bool,
        result: &std::result::Result<bool, String>,
    ) {
        if let Err(e) = result {
            tracing::warn!(error = %e, permanent, "soft bin shell delete failed");
            self.toast(format!("删除失败：{e}"));
        }
        let removed = self.soft_bin.remove_recycled_entries(ids);
        self.refresh_soft_bin_views();
        if removed > 0 {
            if permanent {
                tracing::info!(count = removed, "soft bin items permanently deleted");
                self.toast(format!("已彻底删除（{} 项）", removed));
            } else {
                pecofence_platform::shell::recycle_bin_took_items();
                tracing::info!(
                    count = removed,
                    "soft bin emptied to Windows system recycle bin"
                );
                self.toast(format!("已移至系统回收站（{} 项）", removed));
            }
        }
    }

    /// Keeps the expanded Soft Recycle Bin panel gliding cleanly beside the 84×84 Master Tile
    /// while dragging it, and persists `tile_pos` once dragging finishes.
    pub(super) fn on_soft_bin_tile_moved(&mut self, x: i32, y: i32, dragging: bool) {
        if !dragging {
            self.soft_bin.set_tile_pos(x, y);
        }
        let Some(tile) = &self.soft_bin_tile else {
            return;
        };
        let anchor = tile.rect();
        if let Some(existing) = self
            .state
            .fences()
            .iter()
            .find(|f| f.tool == Some(FenceTool::SoftBin))
            .map(|f| f.id)
        {
            let host = self.state.host_of(existing);
            if let Some(w) = self.fences.get(&host)
                && w.is_visible()
            {
                let r = Self::panel_rect_beside_tile(anchor);
                w.set_bounds(r);
            }
        }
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

    /// Computes a neat panel rect right beside the 84×84 Master Tile (clamped to work area).
    fn panel_rect_beside_tile(anchor: RECT) -> RECT {
        let cx = (anchor.left + anchor.right) / 2;
        let cy = (anchor.top + anchor.bottom) / 2;
        let (work, scale) = monitors::query(monitors::monitor_from_point(cx, cy))
            .map(|m| (m.work_area, m.dpi.max(96) as f32 / 96.0))
            .unwrap_or((
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1040,
                },
                1.0,
            ));
        let w = (290.0 * scale).round() as i32;
        let h = (310.0 * scale).round() as i32;
        let gap = (12.0 * scale).round() as i32;

        // Prefer opening directly above the tile when near bottom edge; else to the left.
        let (x, y) = if anchor.top - gap - h >= work.top {
            let x = (anchor.right - w).clamp(work.left, (work.right - w).max(work.left));
            (x, anchor.top - gap - h)
        } else if anchor.left - gap - w >= work.left {
            let y = anchor.top.clamp(work.top, (work.bottom - h).max(work.top));
            (anchor.left - gap - w, y)
        } else {
            let x = (anchor.right + gap).clamp(work.left, (work.right - w).max(work.left));
            let y = anchor.top.clamp(work.top, (work.bottom - h).max(work.top));
            (x, y)
        };
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }

    /// Toggles the expanded Liquid Glass「软回收站」panel right beside the 84×84 Master Tile.
    pub(super) fn toggle_master_soft_bin(&mut self, anchor: RECT) {
        if let Some(existing) = self
            .state
            .fences()
            .iter()
            .find(|f| f.tool == Some(FenceTool::SoftBin))
            .map(|f| f.id)
        {
            let host = self.state.host_of(existing);
            let mut need_unroll = false;
            if let Some(w) = self.fences.get(&host) {
                if w.is_visible() {
                    w.hide_panel();
                    return;
                }
                need_unroll = w.is_rolled();
                let r = Self::panel_rect_beside_tile(anchor);
                w.set_bounds(r);
                w.show_panel();
                self.queue.push(Command::RaiseFence(w.hwnd()));
            }
            if need_unroll {
                self.set_roll(existing, false);
            }
            self.refresh_soft_bin_views();
            self.sync_soft_bin_appearance();
            return;
        }
        let r = Self::panel_rect_beside_tile(anchor);
        self.create_tool_fence(tools::NewTool::SoftBin, Some("软回收站"), Some(r), r.left, r.top);
        self.refresh_soft_bin_views();
        self.sync_soft_bin_appearance();
    }

    /// Ensures a「软回收站」fence exists (so it appears in「设置 › 栅栏 › 外观」) and opens Settings.
    pub(super) fn open_soft_bin_appearance(&mut self) {
        let has_fence = self
            .state
            .fences()
            .iter()
            .any(|f| f.tool == Some(FenceTool::SoftBin));
        if !has_fence {
            let anchor = self
                .soft_bin_tile
                .as_ref()
                .map(|t| t.rect())
                .unwrap_or(RECT {
                    left: 1600,
                    top: 900,
                    right: 1684,
                    bottom: 984,
                });
            let r = Self::panel_rect_beside_tile(anchor);
            self.create_tool_fence(
                tools::NewTool::SoftBin,
                Some("软回收站"),
                Some(r),
                r.left,
                r.top,
            );
            self.refresh_soft_bin_views();
            self.sync_soft_bin_appearance();
        }
        self.push_settings_state();
        self.open_settings_page("fences", None);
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
            let need_unroll = self.fences.get(&host).is_some_and(|w| w.is_rolled());
            if let Some(w) = self.fences.get(&host) {
                w.show_panel();
                self.queue.push(Command::RaiseFence(w.hwnd()));
            }
            if need_unroll {
                self.set_roll(existing, false);
            }
            self.refresh_soft_bin_views();
            self.sync_soft_bin_appearance();
            return;
        }
        self.create_tool_fence(tools::NewTool::SoftBin, Some("软回收站"), None, x, y);
        self.refresh_soft_bin_views();
        self.sync_soft_bin_appearance();
    }
}
