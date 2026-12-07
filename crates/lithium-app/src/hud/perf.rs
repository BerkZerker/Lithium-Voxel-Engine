//! The performance overlay (F6): a compact, translucent block at the top
//! right with the frame rate, frame, GPU and CPU time, p99, the five
//! slowest GPU passes, the simulation's CPU time, the water's bodies,
//! awake tiles and streams, the brick pool and the streaming queue, the light store, RAM and GPU
//! memory, over a sparkline of the last frames. Shown by default. The F1 overlay keeps the full breakdown.

use std::fmt::Write as _;

use egui::{Color32, FontId, Id, LayerId, Order, Pos2, Rect, Shape, Stroke, Vec2};
use lithium_core::World;
use lithium_render::RendererStats;
use lithium_render::passes::cache::LightFill;
use lithium_render::timing::PASS_COUNT;
use lithium_stream::StreamerStats;

use super::mem::{MemoryReading, write_gb};
use super::top::{PANEL, TEXT};
use crate::profile::{FrameHistory, HISTORY};

/// Gap from the window's top right corner (points); below the top line.
const MARGIN: Vec2 = Vec2::new(12.0, 44.0);
/// Text size (points).
const TEXT_PT: f32 = 12.0;
/// Sparkline height (points).
const SPARK_PT: f32 = 28.0;
/// Passes listed.
const TOP_PASSES: usize = 5;

/// What the overlay reads.
pub(crate) struct PerfInputs<'a> {
    /// Frame interval, CPU and GPU history, CPU stages.
    pub history: &'a FrameHistory,
    /// GPU pass times.
    pub stats: &'a RendererStats,
    /// The streaming queue.
    pub stream: &'a StreamerStats,
    /// The brick pool.
    pub world: &'a World,
    /// The water's counts (`None`: no simulation).
    pub water: Option<WaterCount>,
    /// RAM and GPU memory in use.
    pub memory: MemoryReading,
    /// The light store (`None`: the light pages are off).
    pub light: Option<LightStore>,
}

/// What the overlay counts of the water: the core's bodies, awake column
/// tiles and fall streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WaterCount {
    /// Bodies of still water.
    pub bodies: u32,
    /// Column tiles holding moving water.
    pub tiles: u32,
    /// Fall streams carrying water.
    pub streams: u32,
}

/// How full the light store is: its GPU pool and its RAM store.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LightStore {
    /// The GPU pool.
    pub fill: LightFill,
    /// Bytes in the RAM store, and its budget (0: off).
    pub ram: u64,
    /// The RAM store's budget in bytes.
    pub ram_budget: u64,
}

/// The `p`-quantile of the history's frame intervals (no allocation).
fn interval_quantile(history: &FrameHistory, p: f32) -> f32 {
    let mut v = [0.0f32; HISTORY];
    let mut n = 0;
    for (slot, f) in v.iter_mut().zip(history.iter()) {
        *slot = f.interval;
        n += 1;
    }
    if n == 0 {
        return 0.0;
    }
    let k = ((n - 1) as f32 * p).round() as usize;
    *v[..n].select_nth_unstable_by(k, f32::total_cmp).1
}

/// Write the overlay's text into `s`.
pub(super) fn text(s: &mut String, t: &PerfInputs<'_>) {
    s.clear();
    let h = t.history;
    let ms = h.mean_interval_ms();
    let stages = h.stages();
    let _ = writeln!(
        s,
        "{:.0} fps   {:.2} ms   p99 {:.1}",
        1000.0 / ms.max(0.001),
        ms,
        interval_quantile(h, 0.99)
    );
    let st = t.stats;
    let _ = write!(s, "CPU {:.2} ms", stages.total());
    if st.timestamps {
        let _ = writeln!(s, "   GPU {:.2} ms", st.gpu_total_ms);
        let mut order: [usize; PASS_COUNT] = std::array::from_fn(|i| i);
        order.sort_unstable_by(|&a, &b| st.pass_ms[b].total_cmp(&st.pass_ms[a]));
        for &p in order.iter().take(TOP_PASSES) {
            if st.pass_mean_ms[p].is_some() && st.pass_ms[p] > 0.0 {
                let _ = writeln!(s, "  {:<12}{:>6.2}", st.pass_names[p], st.pass_ms[p]);
            }
        }
    } else {
        let _ = writeln!(s, "   GPU timestamps unavailable");
    }
    let _ = write!(s, "sim {:.2} ms", stages.sim);
    match t.water {
        Some(WaterCount {
            bodies,
            tiles,
            streams,
        }) => {
            let _ = writeln!(
                s,
                "   water {bodies} bodies, {tiles} tiles, {streams} streams"
            );
        }
        None => s.push('\n'),
    }
    let b = &t.world.bricks;
    let _ = writeln!(
        s,
        "bricks {} / {} ({:.0} %)",
        b.used(),
        b.capacity(),
        100.0 * b.used() as f64 / b.capacity().max(1) as f64
    );
    let q = t.stream;
    let _ = writeln!(
        s,
        "stream {} queued, {} in flight{}",
        q.queued,
        q.in_flight,
        if q.pool_full { ", POOL FULL" } else { "" }
    );
    if let Some(l) = &t.light {
        light_lines(s, l);
    }
    s.push_str("RAM ");
    write_gb(s, t.memory.ram);
    s.push_str("   VRAM ");
    write_gb(s, t.memory.vram);
}

/// The light store's lines: the GPU pool's pages and entry blocks (the
/// fuller one decides when it is full) and the RAM store.
fn light_lines(s: &mut String, l: &LightStore) {
    let f = &l.fill;
    let pct = |n: u32, cap: u32| 100.0 * n as f64 / cap.max(1) as f64;
    let _ = write!(
        s,
        "light {:.0} % pages, {:.0} % blocks of ",
        pct(f.pages, f.page_capacity),
        pct(f.blocks, f.block_capacity)
    );
    write_gb(s, Some(f.pool_bytes));
    s.push_str(if f.full { ", FULL\n" } else { "\n" });
    if l.ram_budget > 0 {
        s.push_str("light RAM ");
        write_gb(s, Some(l.ram));
        s.push_str(" / ");
        write_gb(s, Some(l.ram_budget));
        s.push('\n');
    }
}

/// Draw the overlay.
pub(super) fn ui(ctx: &egui::Context, scratch: &mut String, t: &PerfInputs<'_>) {
    text(scratch, t);
    let painter = ctx.layer_painter(LayerId::new(Order::Background, Id::new("hud-perf")));
    let galley = painter.layout_no_wrap(scratch.clone(), FontId::monospace(TEXT_PT), TEXT);
    let pad = Vec2::splat(8.0);
    let width = galley.size().x.max(180.0);
    let size = Vec2::new(width, galley.size().y + 6.0 + SPARK_PT) + 2.0 * pad;
    let vp = ctx.viewport_rect();
    let rect = Rect::from_min_size(
        Pos2::new(vp.right() - MARGIN.x - size.x, vp.top() + MARGIN.y),
        size,
    );
    painter.rect_filled(rect, 4.0, PANEL);
    let text_size = galley.size();
    painter.galley(rect.min + pad, galley, TEXT);
    let spark = Rect::from_min_size(
        rect.min + pad + Vec2::new(0.0, text_size.y + 6.0),
        Vec2::new(width, SPARK_PT),
    );
    sparkline(&painter, spark, t.history);
}

/// The frame intervals of the history as a line over `rect`, scaled to
/// at least 20 ms, with a faint 60 fps guide.
fn sparkline(painter: &egui::Painter, rect: Rect, h: &FrameHistory) {
    let peak = h.iter().map(|f| f.interval).fold(20.0f32, f32::max);
    let y = |ms: f32| rect.bottom() - (ms / peak).min(1.0) * rect.height();
    let g = y(1000.0 / 60.0);
    painter.line_segment(
        [Pos2::new(rect.left(), g), Pos2::new(rect.right(), g)],
        Stroke::new(1.0, Color32::from_white_alpha(35)),
    );
    let dx = rect.width() / (HISTORY - 1) as f32;
    let points: Vec<Pos2> = h
        .iter()
        .enumerate()
        .map(|(i, f)| Pos2::new(rect.left() + i as f32 * dx, y(f.interval)))
        .collect();
    painter.add(Shape::line(
        points,
        Stroke::new(1.0, Color32::from_rgb(230, 230, 230)),
    ));
}
