//! A wet span's surface at its corners (the surface's rules 1-4), in fill
//! units. A span's corner `c = sx + 2 sz` lies toward -x (`sx` 0) or +x (1)
//! and -z (`sz` 0) or +z (1); its sides are -x, +x, -z, +z as
//! [`Adjacent`]'s.

use lithium_core::water::SLOPE_FIX;

use super::{F, round_div};
use crate::water::core::present::adjacent::Adjacent;

/// A span's own corner estimates and rise over two cells ([`estimate`]).
pub(super) type Own = ([i64; 4], [i64; 2]);
/// A span's final corner heights, slopes and foam ([`corners`]).
pub(super) type Corners = ([i64; 4], [(i32, i32); 4], [u8; 4]);

/// No span (as [`Adjacent::near_span`] says).
const NONE: u32 = u32::MAX;

/// The level a span at `own` sees across each side, its connected
/// neighbours' `sides`: a side without one continues the slope from the
/// opposite side, never above `own` (a front thins toward its dry side,
/// water at rest against a wall stays level).
fn virtual_levels(own: i64, sides: [Option<i64>; 4]) -> [i64; 4] {
    let fill = |n: Option<i64>, opp: Option<i64>| {
        n.unwrap_or_else(|| own.min(opp.map_or(own, |o| 2 * own - o)))
    };
    [
        fill(sides[0], sides[1]),
        fill(sides[1], sides[0]),
        fill(sides[2], sides[3]),
        fill(sides[3], sides[2]),
    ]
}

/// A span's own estimate of the surface at each of its corners and its
/// rise along x and z over two cells (fill units), from its level `own`
/// and its neighbours' `sides`: a corner is the mean of its level, the
/// two sides' and the diagonal's (the plane through the three, clamped to
/// their range).
pub(super) fn estimate(own: i64, sides: [Option<i64>; 4]) -> Own {
    let v = virtual_levels(own, sides);
    let mut est = [own; 4];
    for (c, e) in est.iter_mut().enumerate() {
        let (nx, nz) = (v[c & 1], v[2 + (c >> 1)]);
        let lo = own.min(nx).min(nz);
        let hi = own.max(nx).max(nz);
        let diag = (nx + nz - own).clamp(lo, hi);
        *e = (own + nx + nz + diag).div_euclid(4);
    }
    (est, [v[1] - v[0], v[3] - v[2]])
}

/// Span `a`'s final corners: per corner the mean of the estimates of that
/// corner by the spans around it (`a`, its connected neighbours across the
/// corner's two sides, and the diagonal one reached through either), in
/// fill units, the mean of their slopes, [`SLOPE_FIX`] steps of rise
/// over run, and the mean of their foam (`foam[i]`, 0..=255). Connected
/// cells agree at the corners they share, so their patches meet. `own[i]`
/// is span i's [`estimate`].
pub(super) fn corners(a: usize, adjacent: &Adjacent, own: &[Own], foam: &[u8]) -> Corners {
    let near = &adjacent.near_span;
    let mut now = [0; 4];
    let mut slope = [(0, 0); 4];
    let mut white = [0; 4];
    for c in 0..4 {
        let (sx, sz) = (c & 1, 2 + (c >> 1));
        let (x, z) = (near[a][sx], near[a][sz]);
        let diag = match (x, z) {
            (x, _) if x != NONE && near[x as usize][sz] != NONE => near[x as usize][sz],
            (_, z) if z != NONE => near[z as usize][sx],
            _ => NONE,
        };
        // Each span's own corner at this one: across x the corner's x
        // side flips, across z its z side, on the diagonal both.
        let around = [(a as u32, c), (x, c ^ 1), (z, c ^ 2), (diag, c ^ 3)];
        let (mut sum, mut rise, mut n, mut fo) = (0i64, [0i64; 2], 0i64, 0i64);
        for (s, k) in around {
            if s == NONE {
                continue;
            }
            let (est, r) = &own[s as usize];
            sum += est[k];
            rise[0] += r[0];
            rise[1] += r[1];
            fo += i64::from(foam[s as usize]);
            n += 1;
        }
        now[c] = sum.div_euclid(n);
        white[c] = round_div(fo, n) as u8;
        // Rise over two cells of four voxels each, clamped as a page
        // holds it (so equal slopes compare equal before they are set).
        let run = 8 * F * n;
        let step = |r: i64| {
            round_div(r * i64::from(SLOPE_FIX), run).clamp(i64::from(i8::MIN), i64::from(i8::MAX))
                as i32
        };
        slope[c] = (step(rise[0]), step(rise[1]));
    }
    (now, slope, white)
}
