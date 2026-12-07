//! The app's own pipeline cache on disk: every pipeline is built through
//! one `wgpu::PipelineCache`, loaded at start from a file of its own and
//! saved off the main thread when more pipelines were built, so a launch
//! does not depend on the driver's shared disk cache (which can evict
//! pipelines across builds and add tens of seconds to startup).
//!
//! Vulkan only (`Features::PIPELINE_CACHE`, `wgpu::util::pipeline_cache_key`);
//! on Metal and DX12 [`DiskPipelineCache::open`] gives `None` and their
//! system and driver caches work as before. One file per adapter, driver
//! and binary (the executable's size and modification time): a driver
//! update or a rebuild starts a new file, and the directory keeps the
//! [`KEEP_FILES`] newest. wgpu and the driver also check the data's
//! header and start empty when it does not match.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use lithium_core::work::Task;

use crate::context::GpuContext;

/// Cache files the directory keeps (the newest, by modification time).
pub const KEEP_FILES: usize = 4;
/// Largest cache saved, bytes (a full set is typically 12-13 MB).
pub const MAX_BYTES: usize = 256 << 20;

/// The pipeline cache of this run and the file it is kept in.
#[derive(Debug)]
pub struct DiskPipelineCache {
    cache: wgpu::PipelineCache,
    path: PathBuf,
    /// Pipelines built through the cache so far.
    built: AtomicU64,
    /// [`DiskPipelineCache::built`] when the file was last written.
    saved: AtomicU64,
    /// Bytes of the file as loaded or last written (data of the same
    /// size holds no new pipelines: not written again).
    saved_bytes: AtomicUsize,
    /// A save is running on the work pool.
    saving: AtomicBool,
    /// The last save's job ([`DiskPipelineCache::finish_saving`]).
    task: Mutex<Option<Task<()>>>,
}

/// Longest the renderer waits at its end for a save under way
/// ([`DiskPipelineCache::finish_saving`]).
pub const FINISH_SAVE: Duration = Duration::from_secs(2);

impl DiskPipelineCache {
    /// The cache for `ctx`'s device in `dir` (made if missing), loaded from
    /// its file if there is one; `None` where the backend has no pipeline
    /// cache or the device was made without `Features::PIPELINE_CACHE`.
    pub fn open(ctx: &GpuContext, dir: &Path) -> Option<Arc<Self>> {
        if !ctx
            .device
            .features()
            .contains(wgpu::Features::PIPELINE_CACHE)
        {
            return None;
        }
        let info = ctx.adapter.get_info();
        let key = wgpu::util::pipeline_cache_key(&info)?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&info.driver, &info.driver_info).hash(&mut h);
        let driver = h.finish();
        let path = dir.join(format!("{key}_{driver:016x}_{:016x}.bin", binary_id()));
        if let Err(e) = std::fs::create_dir_all(dir) {
            log::warn!("pipeline cache: {} not made: {e}", dir.display());
            return None;
        }
        let data = std::fs::read(&path).ok();
        if data.is_some() {
            // In use: newest, so another run's pruning keeps it.
            let _ = std::fs::File::options()
                .write(true)
                .open(&path)
                .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        log::info!(
            "pipeline cache: {} ({} KiB)",
            path.display(),
            data.as_ref().map_or(0, |d| d.len() >> 10)
        );
        // SAFETY: the data was written by `get_data` of a cache for an
        // adapter with this `pipeline_cache_key` (the file name holds it);
        // with `fallback` wgpu checks its header and starts empty when it
        // does not match.
        let cache = unsafe {
            ctx.device
                .create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                    label: Some("lithium pipelines"),
                    data: data.as_deref(),
                    fallback: true,
                })
        };
        prune(dir, &path);
        Some(Arc::new(Self {
            cache,
            path,
            built: AtomicU64::new(0),
            saved: AtomicU64::new(0),
            saved_bytes: AtomicUsize::new(data.map_or(0, |d| d.len())),
            saving: AtomicBool::new(false),
            task: Mutex::new(None),
        }))
    }

    /// The cache to build pipelines with.
    pub fn cache(&self) -> &wgpu::PipelineCache {
        &self.cache
    }

    /// Count a pipeline built through the cache.
    pub fn note_built(&self) {
        self.built.fetch_add(1, Ordering::Relaxed);
    }

    /// Write the file on the work pool if pipelines were built since the
    /// last write (one save at a time; cheap to call every frame).
    pub fn save_if_grown(self: &Arc<Self>) {
        let built = self.built.load(Ordering::Relaxed);
        if built == self.saved.load(Ordering::Relaxed) || self.saving.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = Arc::clone(self);
        let task = lithium_core::work::engine().spawn(
            lithium_core::work::Priority::Background,
            move || {
                me.save(built);
                me.saving.store(false, Ordering::Release);
            },
        );
        *self.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
    }

    /// Finish a save under way, so the next launch keeps the pipelines it
    /// holds and no worker is left inside the driver when the process
    /// exits: one not started runs here, one running is waited for up to
    /// `limit` (logged when it is still running then).
    pub fn finish_saving(&self, limit: Duration) {
        let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        let start = Instant::now();
        while !task.is_queued() && !task.is_finished() {
            if start.elapsed() >= limit {
                log::warn!(
                    "pipeline cache: a save still running after {:.1} s; not waited for",
                    limit.as_secs_f32()
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = task.join();
    }

    /// Write the cache's data (a temporary file renamed over the old one).
    fn save(&self, built: u64) {
        let Some(data) = self.cache.get_data() else {
            return;
        };
        self.saved.store(built, Ordering::Relaxed);
        if data.len() == self.saved_bytes.load(Ordering::Relaxed) {
            return;
        }
        if data.len() > MAX_BYTES {
            log::warn!(
                "pipeline cache: {} MiB, over {} MiB: not saved",
                data.len() >> 20,
                MAX_BYTES >> 20
            );
            return;
        }
        let temp = temp_path(&self.path);
        let r = std::fs::write(&temp, &data).and_then(|()| std::fs::rename(&temp, &self.path));
        match r {
            Ok(()) => {
                self.saved_bytes.store(data.len(), Ordering::Relaxed);
                log::info!(
                    "pipeline cache: {built} pipelines, {} KiB saved",
                    data.len() >> 10
                );
            }
            Err(e) => log::warn!("pipeline cache: {} not saved: {e}", self.path.display()),
        }
    }
}

/// The temporary file a save writes before renaming it over `path`: one
/// per process, so two runs of one binary never write the same one.
fn temp_path(path: &Path) -> PathBuf {
    path.with_extension(format!("{}.temp", std::process::id()))
}

/// The running executable's size and modification time, hashed: a new
/// build gets a file of its own.
fn binary_id() -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(m) = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
    {
        m.len().hash(&mut h);
        m.modified().ok().hash(&mut h);
    }
    h.finish()
}

/// Delete the cache files of `dir` past the [`KEEP_FILES`] newest (`ours`
/// always kept) and the temporary files of other runs (a run's rename
/// that fails for it leaves its file as it was).
fn prune(dir: &Path, ours: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        match p.extension().and_then(|x| x.to_str()) {
            Some("bin") if p != ours => {
                let t = e.metadata().and_then(|m| m.modified());
                files.push((t.unwrap_or(std::time::UNIX_EPOCH), p));
            }
            Some("temp") if p != temp_path(ours) => {
                let _ = std::fs::remove_file(&p);
            }
            _ => {}
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, p) in files.into_iter().skip(KEEP_FILES - 1) {
        match std::fs::remove_file(&p) {
            Ok(()) => log::info!("pipeline cache: {} removed", p.display()),
            Err(e) => log::debug!("pipeline cache: {} not removed: {e}", p.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruning_keeps_the_newest_files_and_ours() {
        let dir = std::env::temp_dir().join(format!("lithium-pcache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let t0 = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
        let mut paths = Vec::new();
        for i in 0..7u64 {
            let p = dir.join(format!("c{i}.bin"));
            std::fs::write(&p, b"x").unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(t0 + std::time::Duration::from_secs(i * 10))
                .unwrap();
            paths.push(p);
        }
        std::fs::write(dir.join("c9.temp"), b"x").unwrap();
        // Ours is the oldest: kept, with the three newest others.
        prune(&dir, &paths[0]);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["c0.bin", "c4.bin", "c5.bin", "c6.bin"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
