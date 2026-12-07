//! CPU twin of the light pages' index maths (`light_pages.wgsl`,
//! `light_build.wgsl`): which voxel faces of a brick are exposed,
//! where a face's entry sits in its page (the exposure index) and the
//! way back (the inverse index the update rays use), the entry encodings
//! with their dithered rounding, and the free-bit selection of the page
//! and block pools. The GPU is never needed to test these.

/// Words of a page header (WGSL twin: `LPAGE_HEADER_WORDS`): 8 words of
/// owner, 96 face mask words, 48 words of 16-bit prefixes, 24 block ids.
pub const HEADER_WORDS: u32 = 176;
/// Header word of the first face mask (WGSL twin: `LPAGE_H_MASKS`).
pub const H_MASKS: u32 = 8;
/// Header word of the first prefix pair (WGSL twin: `LPAGE_H_PREFIX`).
pub const H_PREFIX: u32 = 104;
/// Header word of the block table (WGSL twin: `LPAGE_H_BLOCKS`).
pub const H_BLOCKS: u32 = 152;
/// Entries per block (WGSL twin: `LPAGE_BLOCK_ENTRIES`).
pub const BLOCK_ENTRIES: u32 = 64;
/// Most blocks of one page (WGSL twin: `LPAGE_MAX_BLOCKS`): a brick has at
/// most 1536 exposed faces (a 3D checkerboard).
pub const MAX_BLOCKS: u32 = 24;
/// Mask words of one face direction: 512 voxels, 32 bits a word.
pub const FACE_WORDS: usize = 16;
/// Mask words of a page: six directions, face-major in `cache_face`
/// order (x+, x-, y+, y-, z+, z-).
pub const MASK_WORDS: usize = 6 * FACE_WORDS;

/// What a voxel is for exposure: nothing, an opaque voxel, or a
/// translucent one (light crosses it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoxelClass {
    /// Air (or outside the loaded world).
    Empty,
    /// A voxel light does not cross.
    Opaque,
    /// A translucent voxel (water, glass).
    Translucent,
}

/// The unit offset of face `face` (`cache_face` order).
pub fn face_offset(face: usize) -> [i32; 3] {
    let mut o = [0; 3];
    o[face >> 1] = if face & 1 == 0 { 1 } else { -1 };
    o
}

/// Whether a voxel of class `v` shows its face towards a neighbour of
/// class `n`: an occupied voxel next to air, or an opaque voxel next to a
/// translucent one (the bed under water). Two translucent voxels share no
/// lit face.
pub fn exposed(v: VoxelClass, n: VoxelClass) -> bool {
    match v {
        VoxelClass::Empty => false,
        VoxelClass::Opaque => n != VoxelClass::Opaque,
        VoxelClass::Translucent => n == VoxelClass::Empty,
    }
}

/// A brick's exposure index: the face masks, the running count of exposed
/// faces before each mask word, and the total.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exposure {
    /// Bit `i & 31` of word `face * 16 + (i >> 5)`: voxel `i` (x + y*8 +
    /// z*64) shows its face `face`.
    pub masks: [u32; MASK_WORDS],
    /// Exposed faces before each mask word, face-major.
    pub prefix: [u16; MASK_WORDS],
    /// Exposed faces of the brick.
    pub count: u32,
}

impl Exposure {
    /// The exposure of a brick whose voxel classes `class` gives at brick
    /// coordinates -1..=8 per axis (the apron reads the neighbours).
    pub fn build(class: impl Fn([i32; 3]) -> VoxelClass) -> Self {
        let mut masks = [0u32; MASK_WORDS];
        for i in 0..512usize {
            let p = [(i & 7) as i32, ((i >> 3) & 7) as i32, (i >> 6) as i32];
            let v = class(p);
            for (face, mask) in masks.chunks_mut(FACE_WORDS).enumerate() {
                let o = face_offset(face);
                let n = class([p[0] + o[0], p[1] + o[1], p[2] + o[2]]);
                if exposed(v, n) {
                    mask[i >> 5] |= 1 << (i & 31);
                }
            }
        }
        let mut prefix = [0u16; MASK_WORDS];
        let mut run = 0u32;
        for (p, m) in prefix.iter_mut().zip(&masks) {
            *p = run as u16;
            run += m.count_ones();
        }
        Self {
            masks,
            prefix,
            count: run,
        }
    }

    /// The entry index of voxel `i`'s face `face` in its page, if exposed:
    /// the prefix of its mask word plus the exposed faces below it in the
    /// word (WGSL twin: `lpage_find`).
    pub fn entry(&self, face: usize, i: usize) -> Option<u32> {
        let w = face * FACE_WORDS + (i >> 5);
        let bit = 1u32 << (i & 31);
        let m = self.masks[w];
        (m & bit != 0).then(|| u32::from(self.prefix[w]) + (m & (bit - 1)).count_ones())
    }

    /// The face and voxel of entry `e` (< count): the last mask word whose
    /// prefix is at most `e` (a binary search), then the remaining rank's
    /// set bit in it (WGSL twin: `lpage_entry_face`).
    pub fn inverse(&self, e: u32) -> (usize, usize) {
        let (mut lo, mut hi) = (0usize, MASK_WORDS - 1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if u32::from(self.prefix[mid]) <= e {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut m = self.masks[lo];
        for _ in 0..e - u32::from(self.prefix[lo]) {
            m &= m - 1;
        }
        (
            lo / FACE_WORDS,
            (lo % FACE_WORDS) * 32 + m.trailing_zeros() as usize,
        )
    }
}

/// Largest value RGB9E5 holds: (511 / 512) * 2^16.
pub const RGB9E5_MAX: f32 = 65408.0;

/// Pack `c` (clamped to 0..RGB9E5_MAX) into a shared-exponent 9-bit
/// mantissa triple, rounding each mantissa down after adding its dither
/// `u` in [0, 1) (WGSL twin: `lpage_pack_rgb9e5`): the expected value of
/// the stored colour is the colour, so a running average below one step
/// per sample still moves.
pub fn pack_rgb9e5(c: [f32; 3], u: [f32; 3]) -> u32 {
    let rc = c.map(|v| v.clamp(0.0, RGB9E5_MAX));
    let maxc = rc[0].max(rc[1]).max(rc[2]);
    let e = ((((maxc.to_bits() >> 23) & 0xFF) as i32) - 127).max(-16);
    let shared = (e + 16) as u32;
    let scale = 2f32.powi(24 - shared as i32);
    let m: [u32; 3] = std::array::from_fn(|i| ((rc[i] * scale + u[i]).floor() as u32).min(511));
    m[0] | (m[1] << 9) | (m[2] << 18) | (shared << 27)
}

/// The colour of a packed RGB9E5 word (WGSL twin: `lpage_unpack_rgb9e5`).
pub fn unpack_rgb9e5(w: u32) -> [f32; 3] {
    let scale = 2f32.powi((w >> 27) as i32 - 24);
    [w & 511, (w >> 9) & 511, (w >> 18) & 511].map(|m| m as f32 * scale)
}

/// Like [`pack_rgb9e5`] with 8-bit mantissas (bits 0..23) and the
/// exponent in bits 24..28: a light page entry's emitter words, whose
/// top three bits hold part of the face's AO (WGSL twin:
/// `lpage_pack_rgb8e5`).
pub fn pack_rgb8e5(c: [f32; 3], u: [f32; 3]) -> u32 {
    let rc = c.map(|v| v.clamp(0.0, RGB9E5_MAX));
    let maxc = rc[0].max(rc[1]).max(rc[2]);
    let e = ((((maxc.to_bits() >> 23) & 0xFF) as i32) - 127).max(-16);
    let shared = (e + 16) as u32;
    let scale = 2f32.powi(23 - shared as i32);
    let m: [u32; 3] = std::array::from_fn(|i| ((rc[i] * scale + u[i]).floor() as u32).min(255));
    m[0] | (m[1] << 8) | (m[2] << 16) | (shared << 24)
}

/// The colour of a packed RGB8E5 word, its top three bits ignored (WGSL
/// twin: `lpage_unpack_rgb8e5`).
pub fn unpack_rgb8e5(w: u32) -> [f32; 3] {
    let scale = 2f32.powi(((w >> 24) & 31) as i32 - 23);
    [w & 255, (w >> 8) & 255, (w >> 16) & 255].map(|m| m as f32 * scale)
}

/// `v` in [0, 1] on `levels` steps, rounded down after adding the dither
/// `u` in [0, 1) (WGSL twin: `lpage_quantize`).
pub fn quantize(v: f32, levels: u32, u: f32) -> u32 {
    ((v.clamp(0.0, 1.0) * levels as f32 + u).floor() as u32).min(levels)
}

/// Segments of a pool bitmap whose free counts the allocator scans (one
/// per thread of its workgroup; WGSL twin: `LPAGE_SEGMENTS`).
pub const SEGMENTS: usize = 256;

/// Free (zero) bits per segment of `bitmap` (`bitmap.len()` a multiple of
/// [`SEGMENTS`]), as exclusive prefixes, and the total.
pub fn free_prefix(bitmap: &[u32]) -> (Vec<u32>, u32) {
    let per = bitmap.len() / SEGMENTS;
    let mut run = 0;
    let prefix = bitmap
        .chunks(per)
        .map(|s| {
            let p = run;
            run += s.iter().map(|w| w.count_zeros()).sum::<u32>();
            p
        })
        .collect();
    (prefix, run)
}

/// Index of the `k`-th free bit of `bitmap` (k < total free), found as the
/// GPU finds it (WGSL twin: `lpage_kth_free`): the last segment whose
/// prefix is at most `k`, then a word scan.
pub fn kth_free(bitmap: &[u32], prefix: &[u32], k: u32) -> u32 {
    let (mut lo, mut hi) = (0usize, SEGMENTS - 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if prefix[mid] <= k {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let per = bitmap.len() / SEGMENTS;
    let mut r = k - prefix[lo];
    for (w, word) in bitmap.iter().enumerate().skip(lo * per).take(per) {
        let mut free = !word;
        let n = free.count_ones();
        if r < n {
            for _ in 0..r {
                free &= free - 1;
            }
            return w as u32 * 32 + free.trailing_zeros();
        }
        r -= n;
    }
    unreachable!("k is below the free count")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift32, so the tests need no RNG crate.
    fn rng(seed: &mut u32) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed
    }

    fn random_brick(seed: &mut u32, fill: u32) -> Vec<VoxelClass> {
        (0..1000)
            .map(|_| match rng(seed) % 100 {
                r if r < fill => VoxelClass::Opaque,
                r if r < fill + 10 => VoxelClass::Translucent,
                _ => VoxelClass::Empty,
            })
            .collect()
    }

    fn apron(b: &[VoxelClass]) -> impl Fn([i32; 3]) -> VoxelClass + '_ {
        |p| b[((p[0] + 1) + (p[1] + 1) * 10 + (p[2] + 1) * 100) as usize]
    }

    #[test]
    fn index_and_inverse_are_a_bijection_on_random_bricks() {
        let mut seed = 0x1234_5678;
        for fill in [0, 5, 30, 50, 70, 90, 100] {
            let b = random_brick(&mut seed, fill);
            let x = Exposure::build(apron(&b));
            let mut seen = vec![false; x.count as usize];
            for face in 0..6 {
                for i in 0..512 {
                    let p = [(i & 7) as i32, ((i >> 3) & 7) as i32, (i >> 6) as i32];
                    let o = face_offset(face);
                    let want = exposed(
                        apron(&b)(p),
                        apron(&b)([p[0] + o[0], p[1] + o[1], p[2] + o[2]]),
                    );
                    match x.entry(face, i) {
                        Some(e) => {
                            assert!(want && e < x.count && !seen[e as usize]);
                            seen[e as usize] = true;
                            assert_eq!(x.inverse(e), (face, i));
                        }
                        None => assert!(!want),
                    }
                }
            }
            assert!(seen.iter().all(|s| *s));
            assert!(x.count <= MAX_BLOCKS * BLOCK_ENTRIES);
        }
    }

    #[test]
    fn a_checkerboard_has_the_most_faces() {
        let x = Exposure::build(|p| {
            let inside = p.iter().all(|c| (0..8).contains(c));
            if inside && (p[0] + p[1] + p[2]) % 2 == 0 {
                VoxelClass::Opaque
            } else {
                VoxelClass::Empty
            }
        });
        assert_eq!(x.count, MAX_BLOCKS * BLOCK_ENTRIES);
        // A brick of solid ground under air shows only its top.
        let x = Exposure::build(|p| {
            if p[1] < 8 {
                VoxelClass::Opaque
            } else {
                VoxelClass::Empty
            }
        });
        assert_eq!(x.count, 64);
    }

    #[test]
    fn rgb9e5_round_trips_within_a_mantissa_step() {
        let mut seed = 99;
        for _ in 0..10_000 {
            let c: [f32; 3] = std::array::from_fn(|_| (rng(&mut seed) % 100_000) as f32 / 1000.0);
            let d = unpack_rgb9e5(pack_rgb9e5(c, [0.5; 3]));
            let maxc = c[0].max(c[1]).max(c[2]);
            for i in 0..3 {
                assert!((d[i] - c[i]).abs() <= maxc / 256.0 + 1e-6, "{c:?} -> {d:?}");
            }
        }
        assert_eq!(unpack_rgb9e5(pack_rgb9e5([0.0; 3], [0.99; 3])), [0.0; 3]);
        let big = unpack_rgb9e5(pack_rgb9e5([1e9; 3], [0.0; 3]));
        assert_eq!(big, [RGB9E5_MAX; 3]);
    }

    #[test]
    fn rgb8e5_round_trips_within_a_mantissa_step_and_leaves_the_top_bits() {
        let mut seed = 7;
        for _ in 0..10_000 {
            let c: [f32; 3] = std::array::from_fn(|_| (rng(&mut seed) % 100_000) as f32 / 1000.0);
            let w = pack_rgb8e5(c, [0.5; 3]);
            assert_eq!(w >> 29, 0);
            let d = unpack_rgb8e5(w | (7 << 29));
            let maxc = c[0].max(c[1]).max(c[2]);
            for i in 0..3 {
                assert!((d[i] - c[i]).abs() <= maxc / 128.0 + 1e-6, "{c:?} -> {d:?}");
            }
        }
        assert_eq!(unpack_rgb8e5(pack_rgb8e5([0.0; 3], [0.99; 3])), [0.0; 3]);
        let big = unpack_rgb8e5(pack_rgb8e5([1e9; 3], [0.0; 3]));
        assert_eq!(big, [65280.0; 3]);
    }

    #[test]
    fn dithered_rounding_is_unbiased() {
        // A value between two steps averages to itself over the dither.
        for v in [0.3f32, 1.2345, 17.77, 0.0012] {
            let n = 4096;
            let mean: f32 = (0..n)
                .map(|k| {
                    unpack_rgb9e5(pack_rgb9e5(
                        [v, v * 0.5, 0.0],
                        [(k as f32 + 0.5) / n as f32; 3],
                    ))[0]
                })
                .sum::<f32>()
                / n as f32;
            assert!((mean - v).abs() <= v * 1e-3, "{v} -> {mean}");
            let q: f32 = (0..n)
                .map(|k| quantize(v.fract(), 255, (k as f32 + 0.5) / n as f32) as f32 / 255.0)
                .sum::<f32>()
                / n as f32;
            assert!((q - v.fract()).abs() < 1e-3);
        }
    }

    #[test]
    fn kth_free_matches_a_scan() {
        let mut seed = 7;
        let bitmap: Vec<u32> = (0..SEGMENTS * 4)
            .map(|_| rng(&mut seed) & rng(&mut seed))
            .collect();
        let (prefix, total) = free_prefix(&bitmap);
        let free: Vec<u32> = (0..bitmap.len() as u32 * 32)
            .filter(|b| bitmap[(b >> 5) as usize] & (1 << (b & 31)) == 0)
            .collect();
        assert_eq!(free.len() as u32, total);
        for (k, want) in free.iter().enumerate().step_by(37) {
            assert_eq!(kth_free(&bitmap, &prefix, k as u32), *want);
        }
    }
}
