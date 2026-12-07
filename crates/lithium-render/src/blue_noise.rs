//! A tileable blue-noise threshold map generated at startup with
//! Ulichney's void-and-cluster method (1993), and its GPU texture.
//!
//! The lighting pass turns it into per-pixel, per-frame sample points
//! (`sample2` in `lighting.wgsl`): blue noise across the screen,
//! an R2 low-discrepancy sequence across frames. Blue-noise error is
//! high-frequency, which the à-trous filter removes far better than white
//! noise of the same variance.

/// Edge of the square map in pixels. WGSL twin: `NOISE_SIZE` in
/// `lighting.wgsl`.
pub const NOISE_SIZE: usize = 64;

/// Texture format of [`BlueNoise::texture`].
pub const NOISE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// Standard deviation of the energy filter in pixels (Ulichney's 1.5).
const SIGMA: f32 = 1.5;

/// Fraction of pixels set in the initial binary pattern.
const INITIAL_DENSITY: f32 = 0.1;

/// Ranks normalised to `(0, 1)`: `(rank + 0.5) / N`, row-major,
/// `NOISE_SIZE * NOISE_SIZE` values, each rank exactly once. Deterministic.
pub fn void_and_cluster() -> Vec<f32> {
    const N: usize = NOISE_SIZE * NOISE_SIZE;
    let s = NOISE_SIZE as i32;
    // Toroidal Gaussian kernel indexed by (dy mod S) * S + (dx mod S).
    let mut kernel = vec![0.0f32; N];
    for dy in -s / 2..s / 2 {
        for dx in -s / 2..s / 2 {
            let w = (-((dx * dx + dy * dy) as f32) / (2.0 * SIGMA * SIGMA)).exp();
            kernel[(dy.rem_euclid(s) * s + dx.rem_euclid(s)) as usize] = w;
        }
    }
    let mut set = vec![false; N];
    let mut energy = vec![0.0f32; N];
    // NOISE_SIZE is a power of two, so `& MASK` is the toroidal wrap.
    const MASK: usize = NOISE_SIZE - 1;
    const _: () = assert!(NOISE_SIZE.is_power_of_two());
    let update = |energy: &mut [f32], p: usize, sign: f32| {
        let (px, py) = (p % NOISE_SIZE, p / NOISE_SIZE);
        for (qy, row) in energy
            .as_chunks_mut::<NOISE_SIZE>()
            .0
            .iter_mut()
            .enumerate()
        {
            let krow = &kernel[((qy + NOISE_SIZE - py) & MASK) * NOISE_SIZE..][..NOISE_SIZE];
            for (qx, e) in row.iter_mut().enumerate() {
                *e += sign * krow[(qx + NOISE_SIZE - px) & MASK];
            }
        }
    };
    // Tightest cluster: the set pixel with the highest energy; largest
    // void: the unset pixel with the lowest.
    let extreme = |energy: &[f32], set: &[bool], want: bool| -> usize {
        let mut best = usize::MAX;
        for p in 0..N {
            if set[p] != want {
                continue;
            }
            let better = best == usize::MAX
                || if want {
                    energy[p] > energy[best]
                } else {
                    energy[p] < energy[best]
                };
            if better {
                best = p;
            }
        }
        best
    };

    // Initial pattern: deterministic white noise (xorshift), then swap the
    // tightest cluster into the largest void until that is a no-op.
    let mut rng = 0x9E37_79B9u32;
    let initial = (N as f32 * INITIAL_DENSITY) as usize;
    let mut placed = 0;
    while placed < initial {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let p = rng as usize % N;
        if !set[p] {
            set[p] = true;
            update(&mut energy, p, 1.0);
            placed += 1;
        }
    }
    loop {
        let cluster = extreme(&energy, &set, true);
        set[cluster] = false;
        update(&mut energy, cluster, -1.0);
        let void = extreme(&energy, &set, false);
        set[void] = true;
        update(&mut energy, void, 1.0);
        if void == cluster {
            break;
        }
    }

    let mut rank = vec![0usize; N];
    // Phase 1: ranks below the initial count, removing tightest clusters
    // from a copy of the pattern.
    let (mut set1, mut energy1) = (set.clone(), energy.clone());
    for r in (0..initial).rev() {
        let p = extreme(&energy1, &set1, true);
        set1[p] = false;
        update(&mut energy1, p, -1.0);
        rank[p] = r;
    }
    // Phases 2 and 3: fill the largest void until the map is full.
    for r in initial..N {
        let p = extreme(&energy, &set, false);
        set[p] = true;
        update(&mut energy, p, 1.0);
        rank[p] = r;
    }
    rank.iter().map(|&r| (r as f32 + 0.5) / N as f32).collect()
}

/// The blue-noise map on the GPU.
#[derive(Debug)]
pub struct BlueNoise {
    /// `NOISE_SIZE` square [`NOISE_FORMAT`] texture.
    pub texture: wgpu::Texture,
    /// Its full view.
    pub view: wgpu::TextureView,
}

impl BlueNoise {
    /// Generate the map (a few milliseconds) and upload it.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let t = std::time::Instant::now();
        let values = void_and_cluster();
        let size = wgpu::Extent3d {
            width: NOISE_SIZE as u32,
            height: NOISE_SIZE as u32,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("blue noise"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: NOISE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(&values),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(NOISE_SIZE as u32 * 4),
                rows_per_image: None,
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        log::debug!(
            "blue noise {NOISE_SIZE}x{NOISE_SIZE} generated in {:.1} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
        Self { texture, view }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_are_a_permutation_with_blue_spectrum() {
        let v = void_and_cluster();
        let n = NOISE_SIZE * NOISE_SIZE;
        let mut ranks: Vec<usize> = v.iter().map(|x| (x * n as f32) as usize).collect();
        ranks.sort_unstable();
        assert!(ranks.iter().enumerate().all(|(i, &r)| i == r));
        // Blue noise: horizontal neighbours differ more than for white
        // noise (expected |a - b| = 1/3 there).
        let mut diff = 0.0;
        for y in 0..NOISE_SIZE {
            for x in 0..NOISE_SIZE {
                let a = v[y * NOISE_SIZE + x];
                let b = v[y * NOISE_SIZE + (x + 1) % NOISE_SIZE];
                diff += (a - b).abs();
            }
        }
        let mean = diff / n as f32;
        assert!(mean > 0.38, "neighbour difference {mean}");
        // Any threshold gives an even spread: the lowest 1/16 of ranks
        // puts about one point in every 4x4 tile.
        let mut tiles_hit = 0;
        for ty in 0..NOISE_SIZE / 4 {
            for tx in 0..NOISE_SIZE / 4 {
                let hit =
                    (0..16).any(|i| v[(ty * 4 + i / 4) * NOISE_SIZE + tx * 4 + i % 4] < 1.0 / 16.0);
                tiles_hit += hit as usize;
            }
        }
        assert!(tiles_hit > 256 * 3 / 4, "{tiles_hit} of 256 tiles");
    }
}
