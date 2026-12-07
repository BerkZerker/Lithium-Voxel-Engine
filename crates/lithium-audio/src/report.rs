//! `--audio-report`: what the engine hears, as text
//! (`docs/systems/audio.md` "Diagnostics").
//!
//! Everything in [`AudioEngine::report`] is a function of the world, the
//! tick and the listener (no timings, no thread counts), so the same
//! scene prints the same bytes on every machine; timings are in
//! [`AudioEngine::timing_report`].

use std::fmt::Write as _;

use crate::aggregate::{HERO, azimuth};
use crate::engine::AudioEngine;
use crate::mixer::to_db;

impl AudioEngine {
    /// The deterministic report (see the module docs).
    pub fn report(&self, listener: &crate::mixer::ListenerPose) -> String {
        let mut s = String::new();
        let map = self.map();
        let table = map.table();
        let _ = writeln!(
            s,
            "listener {:.2},{:.2},{:.2} yaw {:.1} pitch {:.1}",
            listener.position.x,
            listener.position.y,
            listener.position.z,
            listener.yaw.to_degrees(),
            listener.pitch.to_degrees()
        );
        let _ = writeln!(
            s,
            "sound map: {} chunks within {:.0} m",
            map.chunk_map().len(),
            map.radius_m
        );
        let _ = writeln!(s, "\ncounts (voxels within reach):");
        for (i, slot) in table.slots.iter().enumerate() {
            let total: u64 = map.chunk_map().values().map(|c| c.counts[i] as u64).sum();
            let chunks = map.chunk_map().values().filter(|c| c.counts[i] > 0).count();
            let _ = writeln!(
                s,
                "  {:<14} {:>10} in {:>4} chunks",
                slot.name, total, chunks
            );
        }
        let agg = self.aggregator();
        if !agg.flow.is_empty() || !agg.foam.is_empty() {
            let flow: f32 = agg.flow.iter().map(|c| c.value).sum();
            let foam: f32 = agg.foam.iter().map(|c| c.value).sum();
            let _ = writeln!(
                s,
                "  water flux {:.0} in {} chunks, foam {:.0} in {} chunks",
                flow,
                agg.flow.len(),
                foam,
                agg.foam.len()
            );
        }
        let _ = writeln!(
            s,
            "\ncategories (level dB = 20 log10 of the summed heard level):"
        );
        for plan in &agg.plans {
            let ems = &agg.emitters[plan.first..plan.first + plan.count];
            let level: f32 = ems
                .iter()
                .map(|e| e.heard() * e.heard())
                .sum::<f32>()
                .sqrt();
            let active = ems.iter().filter(|e| e.heard() > 1e-4).count();
            let _ = writeln!(
                s,
                "  {:<12} id {:>4}  {:>2} active  level {:>7.1} dB",
                plan.name,
                plan.id,
                active,
                to_db(level)
            );
        }
        let r = &self.room;
        let _ = writeln!(
            s,
            "\nroom (smoothed): V {:.0} m3, S {:.0} m2, mean free path {:.2} m, alpha {:.3}, \
             T60 {:.2} s (Eyring {:.2} s), pre-delay {:.1} ms, critical distance {:.1} m, \
             openness {:.2}, enclosure {:.2}",
            r.volume,
            r.surface,
            r.mean_free_path,
            r.alpha,
            r.t60,
            r.t60_raw,
            r.predelay * 1000.0,
            r.critical_distance,
            r.openness,
            r.enclosure
        );
        for (k, d) in r.drips.iter().enumerate() {
            if let Some(p) = d {
                let _ = writeln!(s, "  drip point {k}: {:.2},{:.2},{:.2}", p.x, p.y, p.z);
            }
        }
        let _ = writeln!(
            s,
            "\nvirtual emitters (azimuth: degrees from straight ahead, positive left):"
        );
        let _ = writeln!(
            s,
            "  {:<18} {:>8} {:>8} {:>9} {:>8} {:>9} {:>8} {:>8}",
            "emitter", "azimuth", "dist m", "energy", "gain dB", "occlusion", "cutoff", "send dB"
        );
        let fwd = std::f32::consts::FRAC_PI_2 + listener.yaw;
        for (i, e) in agg.emitters.iter().enumerate() {
            if e.heard() <= 1e-4 {
                continue;
            }
            let az = if e.ambient {
                0.0
            } else {
                let a = azimuth(e.position - self.frame.to_frame(listener.position)) - fwd;
                (a.to_degrees() + 540.0).rem_euclid(360.0) - 180.0
            };
            let _ = writeln!(
                s,
                "  {:<18} {:>8.0} {:>8.1} {:>9.1} {:>8.1} {:>9.2} {:>8.0} {:>8.1}",
                agg.emitter_name(i),
                az,
                e.distance,
                e.energy,
                to_db(e.heard()),
                e.occlusion,
                e.cutoff_hz,
                to_db(e.send)
            );
            let _ = e.index == HERO;
        }
        s
    }

    /// Main-thread and worker timings (not deterministic).
    pub fn timing_report(&mut self) -> String {
        let t = &mut self.timings;
        let mut s = String::new();
        for (name, samples) in [
            ("main thread", &mut t.main),
            ("  sound map", &mut t.map),
            ("  aggregation", &mut t.aggregate),
            ("  parameter push", &mut t.push),
            ("acoustic rays (wall, per update)", &mut t.rays),
        ] {
            let m = samples.summary();
            if m.n == 0 {
                continue;
            }
            let _ = writeln!(
                s,
                "{name}: mean {:.3} ms, p50 {:.3}, p99 {:.3}, max {:.3} ms over {}",
                m.mean, m.p50, m.p99, m.max, m.n
            );
        }
        let rays = t.ray_count.summary();
        let per = t.per_ray_us.summary();
        if rays.n > 0 {
            let _ = writeln!(
                s,
                "rays per update: mean {:.0}; CPU per ray: mean {:.1} us, p99 {:.1} us",
                rays.mean, per.mean, per.p99
            );
        }
        s
    }
}
