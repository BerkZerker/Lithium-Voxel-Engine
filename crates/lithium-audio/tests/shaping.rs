//! The softening of a one-shot (tone, attack, tail): what footsteps use
//! to lose the harsh edge of a recording.

use lithium_audio::prelude::*;
use lithium_audio::voice::StereoFrame;
use lithium_audio::voices::event::{EventKind, EventVoice, slot};

const RATE: f32 = 48_000.0;

/// One step-kind play with `tone`, `attack` and `tail`, rendered for a
/// second (mono).
fn play(tone: f32, attack: f32, tail: f32) -> Vec<f32> {
    let c = VoiceControls::new();
    let mut v = EventVoice::new(c.clone(), 5, None);
    v.set_sample_rate(RATE);
    c.set_level(1.0);
    c.set_param(slot::KIND, EventKind::Step as u32 as f32);
    c.set_param(slot::HARDNESS, 1.0);
    c.set_param(slot::GRIT, 1.0);
    c.set_param(slot::PITCH, 1.0);
    c.set_param(slot::TONE, tone);
    c.set_param(slot::ATTACK, attack);
    c.set_param(slot::TAIL, tail);
    c.trigger();
    let mut out = vec![StereoFrame::ZERO; RATE as usize];
    v.render(&mut out);
    out.iter().map(|f| f.left).collect()
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum()
}

/// Energy of the first difference: a crude measure of the high end.
fn brightness(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>() / energy(x).max(1e-9)
}

#[test]
fn a_tone_low_pass_dulls_the_step() {
    let open = play(0.0, 0.0, 0.0);
    let dull = play(1500.0, 0.0, 0.0);
    assert!(energy(&open) > 0.0);
    assert!(brightness(&dull) < 0.6 * brightness(&open));
}

#[test]
fn an_attack_removes_the_edge_at_the_start() {
    let sharp = play(0.0, 0.0, 0.0);
    let soft = play(0.0, 0.01, 0.0);
    let head = |x: &[f32]| x[..48].iter().map(|v| v.abs()).fold(0.0, f32::max);
    assert!(head(&soft) < 0.5 * head(&sharp).max(1e-6) || head(&sharp) < 1e-4);
    assert!(head(&soft) < 0.05, "{}", head(&soft));
}

#[test]
fn a_tail_cap_ends_the_sound_with_a_fade() {
    let long = play(0.0, 0.0, 0.0);
    let capped = play(0.0, 0.0, 0.05);
    let last_active = |x: &[f32]| x.iter().rposition(|v| v.abs() > 1e-6).unwrap_or(0);
    assert!(last_active(&capped) <= (0.05 * RATE) as usize + 1);
    assert!(
        last_active(&long) > last_active(&capped) || last_active(&long) <= (0.05 * RATE) as usize
    );
    // The last samples are faded to nothing.
    let end = last_active(&capped);
    assert!(capped[end].abs() < 0.02, "{}", capped[end]);
}
