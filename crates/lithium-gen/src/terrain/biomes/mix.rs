//! How the climate picks biomes: the two nearest of a point (with the
//! masked biomes, the scar's, a tepui top's and the coastal column
//! fields', taking over by their masks) and every biome's continuous
//! share for the landforms.

use super::super::field::smoothstep;
use super::{BiomeMix, BiomeTable, Climate, MAX_SHARES};

impl BiomeTable {
    /// How much a masked biome (the scar's, a tepui top's, the coastal
    /// column fields') takes over at climate `c` (`[0, 1]`) and its
    /// index: the strongest (a tepui never stands near a crater).
    #[inline]
    fn mask_share(&self, c: &Climate) -> Option<(u8, f32)> {
        let share = |m: Option<(u8, f32, f32)>, v: f32| {
            let (b, lo, hi) = m?;
            (v > lo).then(|| (b, smoothstep(lo, hi, v)))
        };
        [
            share(self.scar, c.s),
            share(self.top, c.p),
            share(self.coast, c.k),
        ]
        .into_iter()
        .flatten()
        .reduce(|a, b| if b.1 > a.1 { b } else { a })
    }

    /// Whether biome `i` is chosen by a mask, never by the climate.
    #[inline]
    fn is_masked(&self, i: usize) -> bool {
        [self.scar, self.top, self.coast]
            .iter()
            .any(|m| m.is_some_and(|(b, _, _)| b as usize == i))
    }

    /// The biomes the climate `c` blends: the two nearest, or where a
    /// mask (the scar influence, a tepui top) is high its biome and the
    /// nearest.
    pub fn mix(&self, c: &Climate) -> BiomeMix {
        let near = self.mix_climate(c);
        let Some((sb, k)) = self.mask_share(c) else {
            return near;
        };
        if k >= 1.0 {
            return BiomeMix {
                a: sb,
                b: sb,
                w: 0.0,
            };
        }
        // The scar's share `k` of a two-biome blend whose second weight
        // is at most a half: the nearest climate biome and the scar.
        if k < 0.5 {
            BiomeMix {
                a: near.a,
                b: sb,
                w: k,
            }
        } else {
            BiomeMix {
                a: sb,
                b: near.a,
                w: 1.0 - k,
            }
        }
    }

    /// The two nearest biomes of the climate alone.
    fn mix_climate(&self, c: &Climate) -> BiomeMix {
        let (mut d1, mut d2) = (f32::INFINITY, f32::INFINITY);
        let (mut a, mut b) = (0u8, 0u8);
        for (i, bi) in self.biomes.iter().enumerate() {
            if self.is_masked(i) {
                continue;
            }
            let d = bi.distance2(c);
            if d < d1 {
                (d2, b) = (d1, a);
                (d1, a) = (d, i as u8);
            } else if d < d2 {
                (d2, b) = (d, i as u8);
            }
        }
        if d2 == f32::INFINITY {
            return BiomeMix { a, b: a, w: 0.0 };
        }
        let gap = d2.sqrt() - d1.sqrt();
        BiomeMix {
            a,
            b,
            w: 0.5 * (1.0 - smoothstep(0.0, self.band, gap)),
        }
    }

    /// Every biome's share of the climate `(t, m, w)`, continuous
    /// everywhere: biome `i` weighs `1 - S(0, band, d_i - d_min)` (`d`
    /// the distance of its centre), normalised; `(index, share)` in table
    /// order, the first `len` entries. Unlike [`BiomeTable::mix`], whose
    /// second biome switches where three biomes meet, nothing steps, so
    /// heights blended by it have no seams (the biomes' landforms).
    pub fn shares(&self, c: &Climate) -> ([(u8, f32); MAX_SHARES], usize) {
        let near = self
            .biomes
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.is_masked(*i))
            .map(|(_, b)| b.distance2(c))
            .fold(f32::INFINITY, f32::min)
            .sqrt();
        let reach = (near + self.band) * (near + self.band);
        let mut out = [(0u8, 0.0f32); MAX_SHARES];
        let (mut len, mut total) = (0, 0.0);
        for (i, b) in self.biomes.iter().enumerate() {
            if self.is_masked(i) {
                continue;
            }
            let d = b.distance2(c);
            if d >= reach || len == MAX_SHARES {
                continue;
            }
            let k = 1.0 - smoothstep(0.0, self.band, d.sqrt() - near);
            if k > 0.0 {
                out[len] = (i as u8, k);
                len += 1;
                total += k;
            }
        }
        let mask = self.mask_share(c);
        let k = mask.map_or(0.0, |(_, k)| k);
        for o in &mut out[..len] {
            o.1 *= (1.0 - k) / total;
        }
        if let Some((sb, k)) = mask {
            if len == MAX_SHARES {
                len -= 1;
            }
            out[len] = (sb, k);
            len += 1;
        }
        (out, len)
    }
}
