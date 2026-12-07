//! Benchmark reports: per-frame samples summarised as mean, p50, p99 and
//! max, printed as a table and optionally written as JSON
//! (`--bench-json`), shared by the offscreen and interactive benchmarks.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context as _, Result};

/// All samples of one quantity. Grows by one entry per frame, so it is
/// for benchmarks only (the overlay uses fixed-size rings).
#[derive(Debug, Clone, Default)]
pub(crate) struct Series {
    samples: Vec<f64>,
}

impl Series {
    /// Record one sample.
    pub(crate) fn push(&mut self, v: f64) {
        self.samples.push(v);
    }

    /// Whether no sample is above zero (an empty pass's series).
    pub(crate) fn all_zero(&self) -> bool {
        self.samples.iter().all(|&v| v <= 0.0)
    }

    /// The samples in the order they were recorded.
    pub(crate) fn samples(&self) -> &[f64] {
        &self.samples
    }

    /// Number of samples.
    pub(crate) fn len(&self) -> usize {
        self.samples.len()
    }

    fn sorted(&self) -> Vec<f64> {
        let mut v = self.samples.clone();
        v.sort_unstable_by(f64::total_cmp);
        v
    }

    /// Mean, percentiles and maximum (zeros when empty).
    pub(crate) fn summary(&self) -> Summary {
        if self.samples.is_empty() {
            return Summary::default();
        }
        let v = self.sorted();
        Summary {
            n: v.len(),
            mean: v.iter().sum::<f64>() / v.len() as f64,
            p50: nearest_rank(&v, 0.5),
            p99: nearest_rank(&v, 0.99),
            max: v[v.len() - 1],
        }
    }

    /// Percentile `p` (0 to 1) by the same nearest-rank rule as
    /// [`Series::summary`] (0 when empty). Every report uses this rule, so
    /// percentiles compare across reports.
    pub(crate) fn percentile(&self, p: f64) -> f64 {
        nearest_rank(&self.sorted(), p)
    }
}

impl FromIterator<f64> for Series {
    fn from_iter<I: IntoIterator<Item = f64>>(iter: I) -> Self {
        Self {
            samples: iter.into_iter().collect(),
        }
    }
}

/// Whether row `pass` of the GPU passes is a split sub-pass
/// (`timing::pass::SPLIT_PASSES`) that was not timed: reports leave it out.
pub(crate) fn split_row_empty(pass: usize, series: &Series) -> bool {
    lithium_render::timing::pass::SPLIT_PASSES.contains(&pass) && series.all_zero()
}

/// Nearest-rank percentile `p` (0 to 1) of ascending `sorted` (0 when
/// empty): the smallest sample with at least `p` of the samples at or
/// below it.
fn nearest_rank(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1]
}

/// Statistics of a [`Series`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Summary {
    /// Number of samples.
    pub n: usize,
    /// Arithmetic mean.
    pub mean: f64,
    /// Median (nearest rank).
    pub p50: f64,
    /// 99th percentile (nearest rank).
    pub p99: f64,
    /// Largest sample.
    pub max: f64,
}

/// A metadata value of a report.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    /// A number.
    Num(f64),
    /// A string.
    Str(String),
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Num(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::Str(v.to_owned())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::Str(v)
    }
}

/// A benchmark result: metadata plus groups of summarised quantities
/// (e.g. group "gpu ms" with one row per pass).
#[derive(Debug, Clone, Default)]
pub(crate) struct Report {
    /// One-line description printed first.
    pub title: String,
    /// Key/value metadata (sizes, camera, settings, counters).
    pub meta: Vec<(String, Value)>,
    /// `(group, row, summary)` in print order.
    pub rows: Vec<(String, String, Summary)>,
}

impl Report {
    /// A report titled `title`.
    pub(crate) fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    /// Add a metadata entry.
    pub(crate) fn meta(&mut self, key: &str, value: impl Into<Value>) {
        self.meta.push((key.to_owned(), value.into()));
    }

    /// Add a row (skipped if the series is empty).
    pub(crate) fn row(&mut self, group: &str, name: &str, series: &Series) {
        if series.len() > 0 {
            self.rows
                .push((group.to_owned(), name.to_owned(), series.summary()));
        }
    }

    /// The report as an aligned text table.
    pub(crate) fn to_table(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{}", self.title);
        for (k, v) in &self.meta {
            let v = match v {
                Value::Num(n) => format_num(*n),
                Value::Str(s) => s.clone(),
            };
            let _ = writeln!(out, "  {k:<22} {v}");
        }
        let mut group = "";
        for (g, name, s) in &self.rows {
            if g != group {
                group = g;
                let _ = writeln!(
                    out,
                    "  {g:<22} {:>9} {:>9} {:>9} {:>9} {:>7}",
                    "mean", "p50", "p99", "max", "n"
                );
            }
            let _ = writeln!(
                out,
                "    {name:<20} {:9.3} {:9.3} {:9.3} {:9.3} {:7}",
                s.mean, s.p50, s.p99, s.max, s.n
            );
        }
        out
    }

    /// The report as JSON: `{"title", "meta": {..}, "groups": {group:
    /// {row: {n, mean, p50, p99, max}}}}`.
    pub(crate) fn to_json(&self) -> String {
        let mut out = String::from("{\n");
        let _ = writeln!(out, "  \"title\": {},", json_str(&self.title));
        out.push_str("  \"meta\": {");
        for (i, (k, v)) in self.meta.iter().enumerate() {
            let v = match v {
                Value::Num(n) => json_num(*n),
                Value::Str(s) => json_str(s),
            };
            let sep = if i == 0 { "" } else { "," };
            let _ = write!(out, "{sep}\n    {}: {v}", json_str(k));
        }
        out.push_str("\n  },\n  \"groups\": {");
        let mut groups: Vec<&str> = Vec::new();
        for (g, _, _) in &self.rows {
            if !groups.contains(&g.as_str()) {
                groups.push(g);
            }
        }
        for (gi, g) in groups.iter().enumerate() {
            let sep = if gi == 0 { "" } else { "," };
            let _ = write!(out, "{sep}\n    {}: {{", json_str(g));
            let rows = self.rows.iter().filter(|(rg, _, _)| rg == g);
            for (ri, (_, name, s)) in rows.enumerate() {
                let sep = if ri == 0 { "" } else { "," };
                let _ = write!(
                    out,
                    "{sep}\n      {}: {{\"n\": {}, \"mean\": {}, \"p50\": {}, \"p99\": {}, \"max\": {}}}",
                    json_str(name),
                    s.n,
                    json_num(s.mean),
                    json_num(s.p50),
                    json_num(s.p99),
                    json_num(s.max)
                );
            }
            out.push_str("\n    }");
        }
        out.push_str("\n  }\n}\n");
        out
    }

    /// Print the table to stdout.
    pub(crate) fn print(&self) {
        print!("{}", self.to_table());
    }

    /// Write [`Report::to_json`] to `path` (parent directories created).
    pub(crate) fn write_json(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(path, self.to_json())
            .with_context(|| format!("writing {}", path.display()))?;
        log::info!("benchmark JSON written to {}", path.display());
        Ok(())
    }
}

/// A number for the table: integers without decimals.
fn format_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{n:.0}")
    } else {
        format!("{n:.3}")
    }
}

/// A JSON number (non-finite values become null).
fn json_num(n: f64) -> String {
    if n.is_finite() {
        format!("{}", (n * 1e4).round() / 1e4)
    } else {
        "null".into()
    }
}

/// A JSON string literal.
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_percentiles() {
        let mut s = Series::default();
        for v in 1..=100 {
            s.push(v as f64);
        }
        let m = s.summary();
        assert_eq!((m.n, m.p50, m.p99, m.max), (100, 50.0, 99.0, 100.0));
        assert!((m.mean - 50.5).abs() < 1e-9);
        assert_eq!(Series::default().summary(), Summary::default());
        assert_eq!(s.percentile(0.9), 90.0);
    }

    #[test]
    fn one_percentile_rule_for_every_report() {
        // The bench, trace and edit reports all summarise through `Series`,
        // so the same samples give the same p99 everywhere.
        let samples: Vec<f64> = (0..37).map(|i| ((i * 7919) % 101) as f64).collect();
        let s: Series = samples.iter().copied().collect();
        let p99 = s.summary().p99;
        assert_eq!(s.percentile(0.99), p99);
        let its: Vec<u32> = samples.iter().map(|&v| v as u32).collect();
        assert!(crate::trace_report::summary(&its).contains(&format!("p99 {:4}", p99 as u32)));
        let ms = crate::edits_cli::summary(&samples);
        assert!(ms.contains(&format!("p99 {p99:.2}")), "{ms}");
    }

    #[test]
    fn json_shape() {
        let mut r = Report::new("t \"x\"");
        r.meta("frames", 240.0);
        r.meta("camera", "0,1,2");
        let mut s = Series::default();
        s.push(1.5);
        r.row("gpu ms", "primary", &s);
        r.row("gpu ms", "empty", &Series::default());
        let j = r.to_json();
        assert!(j.contains("\"title\": \"t \\\"x\\\"\""));
        assert!(j.contains("\"frames\": 240"));
        assert!(j.contains("\"primary\": {\"n\": 1, \"mean\": 1.5"));
        assert!(!j.contains("empty"));
        assert!(r.to_table().contains("primary"));
    }
}
