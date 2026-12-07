//! Image error metrics for `--upscale-bench`: PSNR over RGB, SSIM over
//! luma (Wang et al., "Image quality assessment: from error visibility to
//! structural similarity", IEEE TIP 2004: 11x11 Gaussian window, sigma
//! 1.5, K1 0.01, K2 0.03), and LDR-FLIP (Andersson et al., "FLIP: A
//! Difference Evaluator for Alternating Images", HPG 2020), implemented
//! here from the paper: the colour pipeline (YCxCz, contrast-sensitivity
//! filters, Hunt-adjusted L*a*b*, HyAB distance, the paper's compression),
//! the feature pipeline (edges and points of the achromatic channel) and
//! their combination, at 67 pixels per degree. It follows the paper's
//! constants but is not NVIDIA's reference code: compare its numbers with
//! each other, not with published FLIP scores.
//!
//! Every function takes 8-bit sRGB RGBA images of the same size.

/// The three numbers of one comparison.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct ImageError {
    /// Peak signal-to-noise ratio over R, G and B, dB (higher is closer;
    /// 99 for identical images).
    pub(crate) psnr: f64,
    /// Mean structural similarity of the luma (1 is identical).
    pub(crate) ssim: f64,
    /// Mean LDR-FLIP error (0 is identical, 1 the largest).
    pub(crate) flip: f64,
}

/// Compare `test` with `reference` (`w` x `h` RGBA8 sRGB).
pub(crate) fn compare(reference: &[u8], test: &[u8], w: usize, h: usize) -> ImageError {
    ImageError {
        psnr: psnr(reference, test),
        ssim: ssim(reference, test, w, h),
        flip: flip(reference, test, w, h).0,
    }
}

/// PSNR over the RGB channels of two RGBA8 images.
pub(crate) fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mut se = 0.0f64;
    let mut n = 0u64;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        for c in 0..3 {
            let d = (pa[c] as f64 - pb[c] as f64) / 255.0;
            se += d * d;
            n += 1;
        }
    }
    let mse = se / n.max(1) as f64;
    if mse <= 0.0 {
        99.0
    } else {
        (10.0 * (1.0 / mse).log10()).min(99.0)
    }
}

/// A normalised 1D Gaussian of standard deviation `sigma` and radius `r`.
fn gaussian(sigma: f32, r: usize) -> Vec<f32> {
    let mut k: Vec<f32> = (0..=2 * r)
        .map(|i| {
            let x = i as f32 - r as f32;
            (-x * x / (2.0 * sigma * sigma)).exp()
        })
        .collect();
    let s: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= s);
    k
}

/// `img` convolved with `kx` along x and `ky` along y (clamped edges).
fn separable(img: &[f32], w: usize, h: usize, kx: &[f32], ky: &[f32]) -> Vec<f32> {
    let (rx, ry) = (kx.len() / 2, ky.len() / 2);
    let mut tmp = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut s = 0.0;
            for (i, k) in kx.iter().enumerate() {
                let sx = (x as isize + i as isize - rx as isize).clamp(0, w as isize - 1) as usize;
                s += k * img[y * w + sx];
            }
            tmp[y * w + x] = s;
        }
    }
    let mut out = vec![0.0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut s = 0.0;
            for (i, k) in ky.iter().enumerate() {
                let sy = (y as isize + i as isize - ry as isize).clamp(0, h as isize - 1) as usize;
                s += k * tmp[sy * w + x];
            }
            out[y * w + x] = s;
        }
    }
    out
}

/// Mean SSIM of the luma (BT.601 weights, 0..255).
pub(crate) fn ssim(a: &[u8], b: &[u8], w: usize, h: usize) -> f64 {
    let luma = |img: &[u8]| -> Vec<f32> {
        img.as_chunks::<4>()
            .0
            .iter()
            .map(|p| 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32)
            .collect()
    };
    let (x, y) = (luma(a), luma(b));
    let g = gaussian(1.5, 5);
    let blur = |v: &[f32]| separable(v, w, h, &g, &g);
    let mx = blur(&x);
    let my = blur(&y);
    let xx: Vec<f32> = x.iter().map(|v| v * v).collect();
    let yy: Vec<f32> = y.iter().map(|v| v * v).collect();
    let xy: Vec<f32> = x.iter().zip(&y).map(|(p, q)| p * q).collect();
    let (sxx, syy, sxy) = (blur(&xx), blur(&yy), blur(&xy));
    let c1 = (0.01f32 * 255.0).powi(2);
    let c2 = (0.03f32 * 255.0).powi(2);
    let mut sum = 0.0f64;
    for i in 0..w * h {
        let (ux, uy) = (mx[i], my[i]);
        let vx = (sxx[i] - ux * ux).max(0.0);
        let vy = (syy[i] - uy * uy).max(0.0);
        let cxy = sxy[i] - ux * uy;
        let s =
            ((2.0 * ux * uy + c1) * (2.0 * cxy + c2)) / ((ux * ux + uy * uy + c1) * (vx + vy + c2));
        sum += s as f64;
    }
    sum / (w * h).max(1) as f64
}

// ---- LDR-FLIP ----

/// Pixels per degree of visual angle the evaluation assumes (the paper's
/// default: a 0.7 m wide 3840-pixel monitor at 0.7 m).
pub(crate) const FLIP_PPD: f32 = 67.0;
const QC: f32 = 0.7;
const QF: f32 = 0.5;
const PC: f32 = 0.4;
const PT: f32 = 0.95;
/// D65 reference white.
const WHITE: [f32; 3] = [0.950_428_5, 1.0, 1.088_900_4];

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_rgb_to_xyz(c: [f32; 3]) -> [f32; 3] {
    [
        0.412_390_8 * c[0] + 0.357_584_3 * c[1] + 0.180_480_8 * c[2],
        0.212_639 * c[0] + 0.715_168_7 * c[1] + 0.072_192_3 * c[2],
        0.019_330_8 * c[0] + 0.119_194_8 * c[1] + 0.950_532_2 * c[2],
    ]
}

fn xyz_to_linear_rgb(c: [f32; 3]) -> [f32; 3] {
    [
        3.240_97 * c[0] - 1.537_383_2 * c[1] - 0.498_610_8 * c[2],
        -0.969_243_6 * c[0] + 1.875_967_5 * c[1] + 0.041_555_1 * c[2],
        0.055_630_1 * c[0] - 0.203_977 * c[1] + 1.056_971_5 * c[2],
    ]
}

fn xyz_to_ycxcz(c: [f32; 3]) -> [f32; 3] {
    let (x, y, z) = (c[0] / WHITE[0], c[1] / WHITE[1], c[2] / WHITE[2]);
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

fn ycxcz_to_xyz(c: [f32; 3]) -> [f32; 3] {
    let y = (c[0] + 16.0) / 116.0;
    let x = c[1] / 500.0 + y;
    let z = y - c[2] / 200.0;
    [x * WHITE[0], y * WHITE[1], z * WHITE[2]]
}

fn xyz_to_lab(c: [f32; 3]) -> [f32; 3] {
    let f = |t: f32| {
        let d = 6.0f32 / 29.0;
        if t > d * d * d {
            t.cbrt()
        } else {
            t / (3.0 * d * d) + 4.0 / 29.0
        }
    };
    let (fx, fy, fz) = (f(c[0] / WHITE[0]), f(c[1] / WHITE[1]), f(c[2] / WHITE[2]));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// L*a*b* with a* and b* scaled by 0.01 L* (the Hunt effect).
fn hunt_lab(rgb: [f32; 3]) -> [f32; 3] {
    let l = xyz_to_lab(linear_rgb_to_xyz(rgb));
    [l[0], 0.01 * l[0] * l[1], 0.01 * l[0] * l[2]]
}

fn hyab(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).abs() + ((a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The contrast sensitivity filter of one opponent channel, as the
/// weights and 1D kernels of its two Gaussians (FLIP paper:
/// `a sqrt(pi / b) exp(-pi^2 x^2 / b)`, x in degrees).
fn csf(a1: f32, b1: f32, a2: f32, b2: f32) -> Vec<(f32, Vec<f32>)> {
    let deg = 1.0 / FLIP_PPD;
    let r = (3.0 * (b1.max(b2) / (2.0 * std::f32::consts::PI.powi(2))).sqrt() * FLIP_PPD).ceil()
        as usize;
    let mut parts = Vec::new();
    for (a, b) in [(a1, b1), (a2, b2)] {
        if a == 0.0 {
            continue;
        }
        let k: Vec<f32> = (0..=2 * r)
            .map(|i| {
                let x = (i as f32 - r as f32) * deg;
                (-std::f32::consts::PI.powi(2) * x * x / b).exp()
            })
            .collect();
        let s: f32 = k.iter().sum();
        // The 2D component's total weight: a (pi / b) times its sampled
        // area, so components keep their relative strength.
        let weight = a * std::f32::consts::PI / b * s * s;
        parts.push((weight, k.iter().map(|v| v / s).collect()));
    }
    let total: f32 = parts.iter().map(|(w, _)| w).sum();
    parts.iter_mut().for_each(|(w, _)| *w /= total);
    parts
}

fn filter(img: &[f32], w: usize, h: usize, parts: &[(f32, Vec<f32>)]) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h];
    for (weight, k) in parts {
        let f = separable(img, w, h, k, k);
        out.iter_mut().zip(f).for_each(|(o, v)| *o += weight * v);
    }
    out
}

/// The CSF-filtered, Hunt-adjusted L*a*b* of an RGBA8 sRGB image, and its
/// normalised achromatic channel for the feature pipeline.
fn flip_prepare(img: &[u8], w: usize, h: usize) -> (Vec<[f32; 3]>, Vec<f32>) {
    let n = w * h;
    let mut ch = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];
    let mut achromatic = vec![0.0f32; n];
    for (i, p) in img.as_chunks::<4>().0.iter().enumerate() {
        let lin = [0, 1, 2].map(|c| srgb_to_linear(p[c] as f32 / 255.0));
        let y = xyz_to_ycxcz(linear_rgb_to_xyz(lin));
        for c in 0..3 {
            ch[c][i] = y[c];
        }
        achromatic[i] = (y[0] + 16.0) / 116.0;
    }
    let filters = [
        csf(1.0, 0.0047, 0.0, 1e-5),
        csf(1.0, 0.0053, 0.0, 1e-5),
        csf(34.1, 0.04, 13.5, 0.025),
    ];
    let f: Vec<Vec<f32>> = (0..3).map(|c| filter(&ch[c], w, h, &filters[c])).collect();
    let lab = (0..n)
        .map(|i| {
            let rgb = xyz_to_linear_rgb(ycxcz_to_xyz([f[0][i], f[1][i], f[2][i]]));
            hunt_lab(rgb.map(|v| v.clamp(0.0, 1.0)))
        })
        .collect();
    (lab, achromatic)
}

/// Edge and point responses (FLIP paper): first and second derivatives
/// of a Gaussian of 0.5 x 0.082 degrees, positive and negative weights
/// each normalised to one.
fn features(l: &[f32], w: usize, h: usize) -> (Vec<f32>, Vec<f32>) {
    let sd = 0.5 * 0.082 * FLIP_PPD;
    let r = (3.0 * sd).ceil() as usize;
    let xs: Vec<f32> = (0..=2 * r).map(|i| i as f32 - r as f32).collect();
    let g: Vec<f32> = xs
        .iter()
        .map(|x| (-x * x / (2.0 * sd * sd)).exp())
        .collect();
    let gs: f32 = g.iter().sum();
    let g: Vec<f32> = g.iter().map(|v| v / gs).collect();
    let normalise = |k: Vec<f32>| -> Vec<f32> {
        let pos: f32 = k.iter().filter(|v| **v > 0.0).sum();
        let neg: f32 = -k.iter().filter(|v| **v < 0.0).sum::<f32>();
        k.iter()
            .map(|v| {
                if *v > 0.0 {
                    v / pos.max(1e-12)
                } else {
                    v / neg.max(1e-12)
                }
            })
            .collect()
    };
    let d1 = normalise(xs.iter().zip(&g).map(|(x, g)| -x * g).collect());
    let d2 = normalise(
        xs.iter()
            .zip(&g)
            .map(|(x, g)| (x * x / (sd * sd) - 1.0) * g)
            .collect(),
    );
    let ex = separable(l, w, h, &d1, &g);
    let ey = separable(l, w, h, &g, &d1);
    let px = separable(l, w, h, &d2, &g);
    let py = separable(l, w, h, &g, &d2);
    let edge = ex.iter().zip(&ey).map(|(a, b)| a.hypot(*b)).collect();
    let point = px.iter().zip(&py).map(|(a, b)| a.hypot(*b)).collect();
    (edge, point)
}

/// Mean LDR-FLIP error and the per-pixel map.
pub(crate) fn flip(reference: &[u8], test: &[u8], w: usize, h: usize) -> (f64, Vec<f32>) {
    let (lr, ar) = flip_prepare(reference, w, h);
    let (lt, at) = flip_prepare(test, w, h);
    let cmax = hyab(hunt_lab([0.0, 1.0, 0.0]), hunt_lab([0.0, 0.0, 1.0])).powf(QC);
    let (er, pr) = features(&ar, w, h);
    let (et, pt) = features(&at, w, h);
    let mut map = vec![0.0f32; w * h];
    let mut sum = 0.0f64;
    for i in 0..w * h {
        let d = hyab(lr[i], lt[i]).powf(QC);
        let ec = if d < PC * cmax {
            PT / (PC * cmax) * d
        } else {
            PT + (d - PC * cmax) / (cmax - PC * cmax) * (1.0 - PT)
        }
        .clamp(0.0, 1.0);
        let df = (er[i] - et[i]).abs().max((pr[i] - pt[i]).abs());
        let ef = (std::f32::consts::FRAC_1_SQRT_2 * df)
            .clamp(0.0, 1.0)
            .powf(QF);
        let e = ec.powf(1.0 - ef);
        map[i] = e;
        sum += e as f64;
    }
    (sum / (w * h).max(1) as f64, map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        let mut v = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let c = f(x, y);
                v.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        v
    }

    #[test]
    fn identical_images_have_no_error() {
        let a = image(32, 24, |x, y| [(x * 8) as u8, (y * 10) as u8, 128]);
        let e = compare(&a, &a, 32, 24);
        assert_eq!(e.psnr, 99.0);
        assert!((e.ssim - 1.0).abs() < 1e-6, "{}", e.ssim);
        assert!(e.flip < 1e-4, "{}", e.flip);
    }

    #[test]
    fn errors_grow_with_the_difference() {
        let (w, h) = (48, 32);
        let a = image(w, h, |x, y| {
            if (x / 4 + y / 4) % 2 == 0 {
                [200; 3]
            } else {
                [40; 3]
            }
        });
        let near = image(w, h, |x, y| {
            if (x / 4 + y / 4) % 2 == 0 {
                [190; 3]
            } else {
                [50; 3]
            }
        });
        let blurred = image(w, h, |_, _| [120; 3]);
        let e1 = compare(&a, &near, w, h);
        let e2 = compare(&a, &blurred, w, h);
        assert!(e1.psnr > e2.psnr);
        assert!(e1.ssim > e2.ssim);
        assert!(e1.flip < e2.flip, "{} {}", e1.flip, e2.flip);
        // PSNR of a uniform 10/255 offset: 20 log10(255 / 10).
        let flat = image(w, h, |_, _| [100; 3]);
        let off = image(w, h, |_, _| [110; 3]);
        assert!((psnr(&flat, &off) - 28.13).abs() < 0.01);
    }

    #[test]
    fn green_against_blue_is_the_largest_flip_error() {
        let g = image(16, 16, |_, _| [0, 255, 0]);
        let b = image(16, 16, |_, _| [0, 0, 255]);
        let (e, _) = flip(&g, &b, 16, 16);
        assert!(e > 0.9, "{e}");
    }
}
