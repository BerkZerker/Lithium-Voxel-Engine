//! An in-place radix-2 inverse Fourier transform of a square grid of
//! complex numbers, in scalar `f32` with a fixed order.

/// The transform's tables for a grid of `size` (a power of two) a side.
#[derive(Debug, Clone)]
pub(super) struct Fft {
    size: usize,
    /// `e^(+2πi j / size)` for `j` below half the size.
    twiddle: Vec<[f32; 2]>,
    /// Each index with its bits reversed.
    reversed: Vec<u16>,
    column: Vec<[f32; 2]>,
}

impl Fft {
    pub(super) fn new(size: usize) -> Self {
        assert!(
            size.is_power_of_two() && size <= 1 << 15,
            "a small power of two"
        );
        let bits = size.trailing_zeros();
        let twiddle = (0..size / 2)
            .map(|j| {
                let a = std::f64::consts::TAU * j as f64 / size as f64;
                [libm::cos(a) as f32, libm::sin(a) as f32]
            })
            .collect();
        let reversed = (0..size)
            .map(|i| ((i as u32).reverse_bits() >> (32 - bits)) as u16)
            .collect();
        Self {
            size,
            twiddle,
            reversed,
            column: vec![[0.0; 2]; size],
        }
    }

    /// One row of `size` numbers: `out[j] = Σ in[n] e^(+2πi n j / size)`.
    fn row(&self, a: &mut [[f32; 2]]) {
        let n = self.size;
        for (i, &j) in self.reversed[..n].iter().enumerate() {
            let j = j as usize;
            if j > i {
                a.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let stride = n / len;
            for start in (0..n).step_by(len) {
                for j in 0..len / 2 {
                    let w = self.twiddle[j * stride];
                    let (p, q) = (start + j, start + j + len / 2);
                    let (x, y) = (a[p], a[q]);
                    let t = [y[0] * w[0] - y[1] * w[1], y[0] * w[1] + y[1] * w[0]];
                    a[p] = [x[0] + t[0], x[1] + t[1]];
                    a[q] = [x[0] - t[0], x[1] - t[1]];
                }
            }
            len *= 2;
        }
    }

    /// The whole grid (`size * size`, row by row): rows, then columns.
    pub(super) fn inverse(&mut self, grid: &mut [[f32; 2]]) {
        let n = self.size;
        debug_assert_eq!(grid.len(), n * n);
        for r in grid.chunks_exact_mut(n) {
            self.row(r);
        }
        let mut column = std::mem::take(&mut self.column);
        for x in 0..n {
            for (y, c) in column.iter_mut().enumerate() {
                *c = grid[y * n + x];
            }
            self.row(&mut column);
            for (y, c) in column.iter().enumerate() {
                grid[y * n + x] = *c;
            }
        }
        self.column = column;
    }
}
