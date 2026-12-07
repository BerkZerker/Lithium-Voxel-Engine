//! Saves in memory (networking.md §8, §14): the same format as a file,
//! written to and read from a byte buffer, so a server can hand a joining
//! client its world as a save without touching the disk.

use super::{SaveError, SaveIdentity, SaveMeta, SaveSection, SaveStats, SimSave};
use crate::world::World;

/// How strictly a save's world layout must match the loading world's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SaveLayout {
    /// The same level count and window dims (what a file load checks:
    /// a save from another quality preset is refused, as before).
    #[default]
    Exact,
    /// Only the content must fit (the objects in the pools). A save holds
    /// level 0 chunks by global coordinate and derives coarse levels on
    /// load, so machines with other window sizes can share one: a join
    /// snapshot from a server.
    Content,
}

impl World {
    /// [`World::save_sections`] into memory: the save file's bytes.
    pub fn save_to_bytes(
        &self,
        meta: &SaveMeta,
        identity: &SaveIdentity,
        sim: Option<&SimSave>,
        sections: &[SaveSection],
    ) -> Result<(Vec<u8>, SaveStats), SaveError> {
        let mut out = Vec::new();
        let mut stats = self.write_save_to(&mut out, meta, identity, sim, sections)?;
        stats.bytes = out.len() as u64;
        Ok((out, stats))
    }

    /// [`World::read_save`] of a save held in memory, its layout checked
    /// as `layout` says.
    pub fn read_save_bytes(
        &self,
        bytes: &[u8],
        layout: SaveLayout,
    ) -> Result<super::LoadedSave, SaveError> {
        self.read_save_from(bytes, bytes.len() as u64, layout)
    }
}

#[cfg(test)]
mod tests {
    use glam::{DVec3, IVec3, UVec3};

    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::packed::PackedChunk;
    use crate::testutil::mat::{DIRT, STONE};
    use crate::{CommandKind, Edit, FixedEdit};

    fn world(levels: usize, dims: u32) -> World {
        let config = WorldConfig::from_levels(
            (0..levels)
                .map(|_| LevelConfig {
                    dims: UVec3::splat(dims),
                    max_trace_distance: f32::INFINITY,
                })
                .collect(),
        );
        let mut w = crate::testutil::world(config);
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
        w
    }

    fn meta() -> SaveMeta {
        SaveMeta {
            seed: 3,
            camera_position: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
        }
    }

    /// A save in memory is the file's bytes, and loads into a world with
    /// another layout only when asked for the content check.
    #[test]
    fn bytes_equal_the_file_and_load_across_layouts() {
        let mut a = world(1, 4);
        let edit = Edit::Sphere {
            center: DVec3::new(1.0, -0.5, 1.0),
            radius: 0.8,
            material: DIRT,
        };
        a.issue(CommandKind::Edit(FixedEdit::from_edit(&edit).replacing()))
            .unwrap();
        let (bytes, stats) = a
            .save_to_bytes(&meta(), &SaveIdentity::default(), None, &[])
            .unwrap();
        assert_eq!(stats.bytes, bytes.len() as u64);
        let dir = std::env::temp_dir().join(format!("lithium-save-bytes-{}", std::process::id()));
        let path = dir.join("a.lith");
        a.save(&path, &meta()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_dir_all(&dir).ok();

        // Another layout: refused as a file would be, taken by content.
        let b = world(2, 6);
        assert!(matches!(
            b.read_save_bytes(&bytes, SaveLayout::Exact),
            Err(SaveError::ConfigMismatch(_))
        ));
        let mut b = world(2, 6);
        let save = b.read_save_bytes(&bytes, SaveLayout::Content).unwrap();
        b.apply_save(save).unwrap();
        let c = IVec3::new(0, -1, 0);
        assert!(b.edited.is_stored(0, c));
        assert_eq!(b.chunk_hash(0, c), a.chunk_hash(0, c));
        assert_eq!(b.state_hash(), a.state_hash());
    }

    /// A truncated buffer is an error, not a panic.
    #[test]
    fn truncated_bytes_are_refused() {
        let a = world(1, 4);
        let (bytes, _) = a
            .save_to_bytes(&meta(), &SaveIdentity::default(), None, &[])
            .unwrap();
        for n in [0, 7, 20, bytes.len() / 2, bytes.len() - 1] {
            assert!(a.read_save_bytes(&bytes[..n], SaveLayout::Content).is_err());
        }
    }
}
