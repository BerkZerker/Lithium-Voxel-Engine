//! The upscaler bench's table (Markdown) and JSON.

use std::fmt::Write as _;

use glam::UVec2;

use super::{BenchOptions, Row};

/// What every row shares.
pub(super) struct Header {
    /// The adapter ("name (backend)").
    pub adapter: String,
    /// Output size.
    pub size: UVec2,
    /// The options.
    pub options: BenchOptions,
}

fn ms(v: Option<f64>) -> String {
    v.map_or_else(|| "-".to_owned(), |m| format!("{m:.3}"))
}

/// One row as a log line.
pub(super) fn line(r: &Row) -> String {
    format!(
        "{} {} {} ({}x{}): GPU {} ms (upscaler {} ms), PSNR {:.2} dB, SSIM {:.4}, FLIP {:.4}",
        r.scene,
        r.combo.upscaler.label(),
        r.combo.mode,
        r.internal.x,
        r.internal.y,
        ms(r.gpu_ms),
        ms(r.upscale_ms),
        r.error.psnr,
        r.error.ssim,
        r.error.flip
    )
}

/// The Markdown report: per scene a table sorted by GPU time, so the
/// cheapest image at each quality is easy to find.
pub(super) fn markdown(h: &Header, rows: &[Row]) -> String {
    let mut s = String::new();
    let o = &h.options;
    let _ = writeln!(
        s,
        "# Upscaler bench\n\n{} at {}x{}; {} warm-up and {} measured frames per row; reference: TAA at 100 %, {}x supersampled, {} frames.\n",
        h.adapter, h.size.x, h.size.y, o.warmup, o.frames, o.ss, o.reference
    );
    let _ = writeln!(
        s,
        "PSNR and SSIM: higher is closer to the reference; FLIP: lower is closer. GPU ms: every timed pass of the frame.\n"
    );
    let mut scenes: Vec<&str> = Vec::new();
    for r in rows {
        if !scenes.contains(&r.scene.as_str()) {
            scenes.push(&r.scene);
        }
    }
    for scene in scenes {
        let _ = writeln!(
            s,
            "## {scene}\n\n| upscaler | mode | internal | GPU ms | upscaler ms | PSNR dB | SSIM | FLIP |\n|---|---|---|---|---|---|---|---|"
        );
        let mut v: Vec<&Row> = rows.iter().filter(|r| r.scene == scene).collect();
        v.sort_by(|a, b| {
            a.gpu_ms
                .unwrap_or(f64::MAX)
                .total_cmp(&b.gpu_ms.unwrap_or(f64::MAX))
        });
        for r in v {
            let _ = writeln!(
                s,
                "| {} | {} | {}x{} | {} | {} | {:.2} | {:.4} | {:.4} |",
                r.combo.upscaler.label(),
                r.combo.mode,
                r.internal.x,
                r.internal.y,
                ms(r.gpu_ms),
                ms(r.upscale_ms),
                r.error.psnr,
                r.error.ssim,
                r.error.flip
            );
        }
        s.push('\n');
    }
    s
}

fn num(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{x:.4}"),
        _ => "null".to_owned(),
    }
}

fn text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The JSON report.
pub(super) fn json(h: &Header, rows: &[Row]) -> String {
    let o = &h.options;
    let mut s = String::new();
    let _ = write!(
        s,
        "{{\n  \"adapter\": {},\n  \"size\": [{}, {}],\n  \"frames\": {},\n  \"warmup\": {},\n  \"reference_frames\": {},\n  \"reference_ss\": {},\n  \"rows\": [",
        text(&h.adapter),
        h.size.x,
        h.size.y,
        o.frames,
        o.warmup,
        o.reference,
        o.ss
    );
    for (i, r) in rows.iter().enumerate() {
        let _ = write!(
            s,
            "{}\n    {{\"scene\": {}, \"upscaler\": {}, \"mode\": {}, \"scale\": {:.4}, \"internal\": [{}, {}], \"gpu_ms\": {}, \"upscaler_ms\": {}, \"psnr\": {}, \"ssim\": {}, \"flip\": {}}}",
            if i == 0 { "" } else { "," },
            text(&r.scene),
            text(r.combo.upscaler.name()),
            text(&r.combo.mode),
            r.combo.scale,
            r.internal.x,
            r.internal.y,
            num(r.gpu_ms),
            num(r.upscale_ms),
            num(Some(r.error.psnr)),
            num(Some(r.error.ssim)),
            num(Some(r.error.flip))
        );
    }
    s.push_str("\n  ]\n}\n");
    s
}
