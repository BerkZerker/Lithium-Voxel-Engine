//! The receive masks' bit arithmetic: one class's bricks dilated by one
//! brick horizontally, across chunk borders.

/// Bits of the bricks with x == 0 in a z slice word (bit `y*8 + x`).
const COL0: u64 = 0x0101_0101_0101_0101;
/// Bits of the bricks with x == 7.
const COL7: u64 = 0x8080_8080_8080_8080;

/// A z slice dilated by one brick in x, with the facing columns of the
/// chunks to the left (-x) and right (+x).
fn dilate_x(w: u64, left: u64, right: u64) -> u64 {
    w | ((w << 1) & !COL0) | ((w >> 1) & !COL7) | ((left & COL7) >> 7) | ((right & COL0) << 7)
}

/// The receive mask of one class: `n[dz + 1][dx + 1]` are the class masks
/// of the chunk and its eight horizontal neighbours.
pub(super) fn receive(n: [[&[u64; 8]; 3]; 3]) -> [u64; 8] {
    // Rows -1 and 8 come from the chunks behind (-z) and in front (+z).
    let mut xd = [0u64; 10];
    xd[0] = dilate_x(n[0][1][7], n[0][0][7], n[0][2][7]);
    for z in 0..8 {
        xd[z + 1] = dilate_x(n[1][1][z], n[1][0][z], n[1][2][z]);
    }
    xd[9] = dilate_x(n[2][1][0], n[2][0][0], n[2][2][0]);
    std::array::from_fn(|z| xd[z] | xd[z + 1] | xd[z + 2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receive_dilates_across_chunk_borders() {
        let empty = [0u64; 8];
        let mut own = [0u64; 8];
        own[3] = 1 << (2 * 8 + 4); // brick (4, 2, 3)
        let mut left = [0u64; 8];
        left[0] = 1 << (5 * 8 + 7); // (7, 5, 0) of the chunk at -x
        let mut corner = [0u64; 8];
        corner[7] = 1 << 7; // (7, 0, 7) of the chunk at (-x, -z)
        let n = [
            [&corner, &empty, &empty],
            [&left, &own, &empty],
            [&empty, &empty, &empty],
        ];
        let r = receive(n);
        let bit = |m: &[u64; 8], x: u32, y: u32, z: usize| m[z] >> (y * 8 + x) & 1 == 1;
        for z in 2..=4 {
            for x in 3..=5 {
                assert!(bit(&r, x, 2, z), "{x} {z}");
            }
        }
        assert!(!bit(&r, 6, 2, 3) && !bit(&r, 4, 3, 3) && !bit(&r, 4, 2, 5));
        // From the left chunk's (7, 5, 0): our x = 0 at z 0 and 1.
        assert!(bit(&r, 0, 5, 0) && bit(&r, 0, 5, 1) && !bit(&r, 1, 5, 0) && !bit(&r, 0, 5, 2));
        // From the corner chunk's (7, 0, 7): our (0, 0, 0) only.
        assert!(bit(&r, 0, 0, 0) && !bit(&r, 1, 0, 0) && !bit(&r, 0, 0, 1));
        let count: u32 = r.iter().map(|w| w.count_ones()).sum();
        assert_eq!(count, 9 + 2 + 1);
    }
}
