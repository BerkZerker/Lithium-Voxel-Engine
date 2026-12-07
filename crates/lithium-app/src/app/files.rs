//! Saving, loading and new worlds from the app (the scene's `persist.rs`
//! and `new_world.rs` do the work): status lines, and after the world is
//! replaced the edit history, the sound, the renderer's history and the
//! player re-attached.

use std::path::PathBuf;

use lithium_core::stats::MIB;

use super::App;

impl App {
    /// Save the edited world to the current slot (F5); whether it worked.
    pub(super) fn save(&mut self) -> bool {
        match &self.net {
            crate::net::Net::Client(_) => {
                self.edit.status = "the server saves this world".into();
                return false;
            }
            crate::net::Net::Host(_) => {
                // At the next checkpoint, where every peer settles its
                // water with the save (networking.md §14).
                self.scene.net_save = Some(self.save_path.clone());
                self.edit.status = format!(
                    "saving to {} at the next checkpoint",
                    self.save_path.display()
                );
                return true;
            }
            crate::net::Net::Off => {}
        }
        let (status, ok) = match self.scene.save_to(&self.save_path) {
            Ok(s) => (
                format!(
                    "saved {} chunks, {:.2} MB to {}",
                    s.chunks,
                    s.bytes as f64 / MIB,
                    self.save_path.display()
                ),
                true,
            ),
            Err(e) => {
                log::error!("{e:#}");
                (format!("save failed: {e:#}"), false)
            }
        };
        self.edit.status = status;
        ok
    }

    /// Replace the world with the current slot (F9); whether it worked.
    pub(super) fn load(&mut self) -> bool {
        if self.net.is_on() {
            self.edit.status = "leave the game (/leave) before loading another world".into();
            return false;
        }
        self.edit.release();
        let (status, ok) = match self.scene.load_from(&self.save_path, false) {
            Ok(s) => {
                self.world_replaced();
                (format!("loaded {} chunks", s.chunks), true)
            }
            Err(e) => {
                log::error!("{e:#}");
                (format!("load failed: {e:#}"), false)
            }
        };
        self.edit.status = status;
        ok
    }

    /// Load the slot at `path`, which becomes the current slot if it
    /// loads.
    pub(super) fn load_slot(&mut self, path: PathBuf) -> bool {
        let previous = std::mem::replace(&mut self.save_path, path);
        let ok = self.load();
        if !ok {
            self.save_path = previous;
        }
        ok
    }

    /// Replace the world with a new one; whether it worked. The current
    /// slot becomes a fresh name, so F5 never overwrites the old world.
    pub(super) fn new_world(&mut self, world: &crate::new_world::NewWorld) -> bool {
        if self.net.is_on() {
            self.edit.status = "leave the game (/leave) before making a new world".into();
            return false;
        }
        self.edit.release();
        let args = world.args(&self.args);
        match self.scene.new_world(&args) {
            Ok(()) => {
                self.world_replaced();
                self.walking = true;
                self.save_path = self.menu.saves.fresh_path("world");
                self.edit.status = format!(
                    "new world, seed {}; F5 saves to {}",
                    world.seed,
                    self.save_path.display()
                );
                true
            }
            Err(e) => {
                log::error!("{e:#}");
                self.edit.status = format!("new world failed: {e:#}");
                false
            }
        }
    }

    /// After a load or a new world: forget the edit history, re-attach
    /// the player, reset the sound and the renderer's history.
    pub(super) fn world_replaced(&mut self) {
        self.edit.history.clear();
        self.edit.destroyer.clear();
        if let Err(e) = self.player.attach(&mut self.scene) {
            log::error!("{e:#}");
        }
        crate::carry::adopt(&self.scene, &mut self.edit, self.player.id);
        if let Some((p, _)) = self.player.state(&self.scene) {
            self.walking = p.input.mode == lithium_entity::MoveMode::Walk;
        }
        if let Some(e) = self.audio.engine.as_mut() {
            e.reset();
        }
        // The world is replaced and the camera may jump; reprojection
        // cannot explain either.
        if let Some(gfx) = &mut self.gfx {
            gfx.renderer.reset_history();
        }
    }
}
