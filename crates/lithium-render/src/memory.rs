//! The machine's memory, which the world's fixed pools are checked
//! against (`GpuWorld::memory_warning`; ARCHITECTURE §6.3).
//!
//! The pools take what the view and simulation distances hold at worst.
//! Past a safe share of RAM or VRAM the world keeps running (the driver
//! pages, frames may stutter) and the player is told to lower the
//! distances, the way games warn about settings too high for a card.

/// Share of the VRAM the world's GPU buffers may take before the warning
/// (the renderer's other buffers, the light pages among them, and the
/// other programs take the rest).
pub const SAFE_VRAM_SHARE: f64 = 0.5;

/// Share of the RAM the world's bricks may take before the warning (with a
/// unified-memory GPU, its buffers count here too).
pub const SAFE_RAM_SHARE: f64 = 0.5;

/// Why the player should lower the distances: the world's memory is past
/// a safe share, its brick pool is full, or the GPU ran out of
/// memory ([`crate::RendererStats::memory_warning`]). Shown by the app's
/// HUD and settings; a `Display` that ends in what to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryWarning {
    /// The world's GPU buffers are past [`SAFE_VRAM_SHARE`] of the GPU's
    /// memory.
    Vram {
        /// Bytes of the world's buffers.
        used: u64,
        /// Bytes of the GPU's memory.
        total: u64,
    },
    /// The world's bricks in RAM, with a unified-memory GPU its buffers
    /// too, are past [`SAFE_RAM_SHARE`] of the RAM.
    Ram {
        /// Bytes the world takes.
        used: u64,
        /// Bytes of RAM.
        total: u64,
    },
    /// The brick pool is full: streaming evicts the farthest chunks for
    /// nearer ones.
    PoolCeiling {
        /// The pool's size.
        bricks: u32,
    },
    /// The render targets of the size asked for do not fit in GPU memory:
    /// frames are skipped until a size that fits is asked for.
    OutOfMemory,
    /// The light pages' pool does not fit in GPU memory: the lighting runs
    /// without them.
    LightPool,
}

impl std::fmt::Display for MemoryWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let gb = |b: u64| b as f64 / GB;
        match *self {
            Self::Vram { used, total } => write!(
                f,
                "the world takes {:.1} GB of the GPU's {:.1} GB",
                gb(used),
                gb(total)
            )?,
            Self::Ram { used, total } => write!(
                f,
                "the world takes {:.1} GB of {:.1} GB of RAM",
                gb(used),
                gb(total)
            )?,
            Self::PoolCeiling { bricks } => write!(
                f,
                "the world needs more than the brick pool's {:.1}M bricks",
                bricks as f64 / 1e6
            )?,
            Self::OutOfMemory => {
                return write!(
                    f,
                    "out of GPU memory, frames are skipped: lower the resolution or the upscaler's quality"
                );
            }
            Self::LightPool => {
                return write!(
                    f,
                    "the light pool does not fit in GPU memory, the lighting runs without it: lower the view distance or the light pool"
                );
            }
        }
        write!(f, ": lower the view or simulation distance")
    }
}

/// What the adapter and the system report, `None` where they do not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryBudget {
    /// Installed RAM, bytes.
    pub ram: Option<u64>,
    /// The GPU's own memory (its largest device-local heap), bytes;
    /// `None` on a unified-memory GPU and where the backend does not say
    /// (Vulkan reports it).
    pub vram: Option<u64>,
    /// The GPU shares the RAM (an integrated GPU, Apple silicon).
    pub unified: bool,
}

const GB: f64 = (1u64 << 30) as f64;

impl MemoryBudget {
    /// The budget of the machine `adapter` runs on.
    pub fn of(adapter: &wgpu::Adapter) -> Self {
        let unified = adapter.get_info().device_type == wgpu::DeviceType::IntegratedGpu;
        Self {
            ram: system_ram(),
            vram: if unified { None } else { vram(adapter) },
            unified,
        }
    }

    /// Whether `cpu_bytes` of bricks in RAM and `gpu_bytes` of world
    /// buffers are past the safe shares ([`SAFE_RAM_SHARE`],
    /// [`SAFE_VRAM_SHARE`]); `None` while they are within them or nothing
    /// is known.
    pub fn over(&self, cpu_bytes: u64, gpu_bytes: u64) -> Option<MemoryWarning> {
        if let Some(total) = self.vram
            && gpu_bytes as f64 > total as f64 * SAFE_VRAM_SHARE
        {
            return Some(MemoryWarning::Vram {
                used: gpu_bytes,
                total,
            });
        }
        let used = cpu_bytes + if self.unified { gpu_bytes } else { 0 };
        if let Some(total) = self.ram
            && used as f64 > total as f64 * SAFE_RAM_SHARE
        {
            return Some(MemoryWarning::Ram { used, total });
        }
        None
    }
}

/// Installed RAM.
#[cfg(unix)]
fn system_ram() -> Option<u64> {
    // SAFETY: `sysconf` reads two constants of the system; it takes no
    // pointers and is thread-safe.
    let (pages, size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    (pages > 0 && size > 0).then(|| pages as u64 * size as u64)
}

/// Installed RAM (not read on this platform yet).
#[cfg(not(unix))]
fn system_ram() -> Option<u64> {
    None
}

/// The largest device-local memory heap of a Vulkan adapter.
#[cfg(not(target_vendor = "apple"))]
fn vram(adapter: &wgpu::Adapter) -> Option<u64> {
    // SAFETY: the raw adapter is only read (its instance and physical
    // device handles), and the guard is dropped before this returns.
    let props = unsafe {
        let hal = adapter.as_hal::<wgpu::hal::api::Vulkan>()?;
        hal.shared_instance()
            .raw_instance()
            .get_physical_device_memory_properties(hal.raw_physical_device())
    };
    // VK_MEMORY_HEAP_DEVICE_LOCAL_BIT.
    const DEVICE_LOCAL: u32 = 1;
    props.memory_heaps[..props.memory_heap_count as usize]
        .iter()
        .filter(|h| h.flags.as_raw() & DEVICE_LOCAL != 0)
        .map(|h| h.size)
        .max()
}

/// wgpu has no Vulkan backend on Apple platforms (Metal adapters are
/// unified memory, read as no VRAM figure).
#[cfg(target_vendor = "apple")]
fn vram(_adapter: &wgpu::Adapter) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_warning_comes_past_half_the_memory() {
        let gb = 1u64 << 30;
        let card = MemoryBudget {
            ram: Some(32 * gb),
            vram: Some(12 * gb),
            unified: false,
        };
        assert_eq!(card.over(4 * gb, 6 * gb), None);
        let w = card.over(4 * gb, 7 * gb).unwrap();
        assert_eq!(
            w.to_string(),
            "the world takes 7.0 GB of the GPU's 12.0 GB: lower the view or simulation distance"
        );
        assert!(matches!(
            card.over(17 * gb, gb),
            Some(MemoryWarning::Ram { .. })
        ));
        let mac = MemoryBudget {
            ram: Some(16 * gb),
            vram: None,
            unified: true,
        };
        assert_eq!(mac.over(3 * gb, 4 * gb), None);
        assert_eq!(
            mac.over(4 * gb, 5 * gb),
            Some(MemoryWarning::Ram {
                used: 9 * gb,
                total: 16 * gb
            })
        );
        assert_eq!(
            MemoryBudget::default().over(u64::MAX / 4, u64::MAX / 4),
            None
        );
    }

    #[test]
    fn this_machine_reports_its_ram() {
        if cfg!(unix) {
            assert!(system_ram().is_some_and(|r| r > 1 << 28));
        }
    }
}
