//! Shader hot reload: watch the shader directory and report changes
//! (feature `hot-reload`).

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};

use notify::{EventKind, RecursiveMode, Watcher};

/// Watches a directory for `.wgsl` changes.
pub struct ShaderWatcher {
    _watcher: notify::RecommendedWatcher,
    rx: Receiver<notify::Result<notify::Event>>,
}

impl std::fmt::Debug for ShaderWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShaderWatcher").finish_non_exhaustive()
    }
}

impl ShaderWatcher {
    /// Start watching `dir`; `None` (with a warning) if the platform watcher
    /// cannot be created.
    pub fn new(dir: &Path) -> Option<Self> {
        let (tx, rx) = channel();
        let mut watcher = match notify::recommended_watcher(move |e| {
            // The receiver lives as long as the watcher; a send error only
            // happens during teardown.
            let _ = tx.send(e);
        }) {
            Ok(w) => w,
            Err(e) => {
                log::warn!("shader hot reload disabled: {e}");
                return None;
            }
        };
        if let Err(e) = watcher.watch(dir, RecursiveMode::NonRecursive) {
            log::warn!(
                "shader hot reload disabled: cannot watch {}: {e}",
                dir.display()
            );
            return None;
        }
        log::info!("shader hot reload: watching {}", dir.display());
        Some(Self {
            _watcher: watcher,
            rx,
        })
    }

    /// Whether any `.wgsl` file changed since the last call (non-blocking).
    pub fn changed(&self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Ok(ev) => {
                    let relevant = matches!(ev.kind, EventKind::Modify(_) | EventKind::Create(_))
                        && ev
                            .paths
                            .iter()
                            .any(|p| p.extension().is_some_and(|x| x == "wgsl"));
                    changed |= relevant;
                }
                Err(e) => log::warn!("shader watcher: {e}"),
            }
        }
        changed
    }
}
