//! The A/B panel's "Glider" fields: the steering the player's input
//! carries and every number of `player.toml`'s `[glider]`, sent as
//! `lithium.glider_tune` (recorded, so a replay glides the same) at the
//! next frame. A refused set of numbers (a stall speed over the best
//! glide speed) is kept out.

use lithium_entity::{GliderParams, MAX_GLIDER_SHAKE_RAD, Steering};

use super::builtin::{index, names, number};
use super::{AbField, AbKind, AbRegistry, AbValue};

const GROUP: &str = "Glider";

/// Each number: its name, range and help, in `GliderParams::to_array`
/// order. The stall's range ends under the best glide's, so every value
/// of every range flies.
const NUMBERS: [(&str, f32, f32, &str); 12] = [
    (
        "glide ratio",
        3.0,
        25.0,
        "Best glide: distance flown over height lost",
    ),
    ("best glide m/s", 15.0, 50.0, "Airspeed of the best glide"),
    (
        "stall m/s",
        3.0,
        14.0,
        "Slowest airspeed that holds level flight",
    ),
    (
        "stall angle",
        4.0,
        30.0,
        "Angle of attack where the lift breaks (degrees)",
    ),
    (
        "boost thrust",
        2.0,
        80.0,
        "Thrust of the boost (Shift held) along the nose, m/s^2",
    ),
    (
        "boost top m/s",
        10.0,
        120.0,
        "Airspeed where the boost's thrust has faded to nothing",
    ),
    (
        "crash m/s",
        1.0,
        60.0,
        "Speed into a surface that closes the wings (slower slides)",
    ),
    (
        "roll deg/s",
        20.0,
        400.0,
        "Fastest roll at the best glide speed",
    ),
    (
        "rudder deg/s",
        1.0,
        180.0,
        "Fastest yaw from A / D (mouse stick steering)",
    ),
    (
        "max bank",
        10.0,
        85.0,
        "Steepest bank the aim steering flies (degrees)",
    ),
    (
        "control response s",
        0.02,
        0.6,
        "Time constant of the controls",
    ),
    (
        "carry s",
        0.1,
        10.0,
        "How long the speed lasts after the wings close in the air",
    ),
];

/// Push the glider fields onto `r`.
pub(crate) fn push(r: &mut AbRegistry) {
    r.push(
        AbField::live(
            GROUP,
            "glider steering",
            names(Steering::ALL.map(Steering::name)),
            |t| AbValue::Index(t.glider.steering as usize),
            |t, v| {
                let s = Steering::ALL[index(v).min(Steering::ALL.len() - 1)];
                t.glider.steering = s;
                format!("glider steering: {}", s.name())
            },
        )
        .help("Mouse aims: the glider banks and pitches to follow the mouse, A / D bank harder. A / D bank: A / D roll and the bank turns, the mouse pitches. Mouse stick: mouse X rolls, Y pitches, A / D the rudder. W / S pitch in all three"),
    );
    r.push(
        AbField::live(
            GROUP,
            "glider mouse sensitivity",
            AbKind::Range {
                min: 0.05,
                max: 2.0,
            },
            |t| AbValue::Number(t.glider.mouse_scale),
            |t, v| {
                let x = number(v).clamp(0.05, 2.0);
                t.glider.mouse_scale = x;
                format!("glider mouse sensitivity {x:.2}")
            },
        )
        .help("The mouse while gliding, as a share of the look's sensitivity"),
    );
    for (k, (name, min, max, help)) in NUMBERS.into_iter().enumerate() {
        r.push(
            AbField::live(
                GROUP,
                name,
                AbKind::Range { min, max },
                move |t| AbValue::Number(t.glider.params.to_array()[k]),
                move |t, v| {
                    let mut a = t.glider.params.to_array();
                    a[k] = number(v).clamp(min, max);
                    let p = GliderParams {
                        shake_rad: t.glider.params.shake_rad,
                        ..GliderParams::from_array(a)
                    };
                    if let Err(e) = p.validate() {
                        return format!("{name}: {e}");
                    }
                    t.glider.params = p;
                    t.glider.tuned = true;
                    format!("{name} {:.2}", a[k])
                },
            )
            .help(help),
        );
    }
    r.push(
        AbField::live(
            GROUP,
            "glider shake",
            AbKind::Range {
                min: 0.0,
                max: MAX_GLIDER_SHAKE_RAD,
            },
            |t| AbValue::Number(t.glider.params.shake_rad),
            |t, v| {
                let x = number(v).clamp(0.0, MAX_GLIDER_SHAKE_RAD);
                t.glider.params.shake_rad = x;
                format!("glider shake {x:.4} rad")
            },
        )
        .help("The camera's shake in a 10 m/s wind at the best glide speed, radians (0: none); a stronger wind shakes no more (player.toml [glider] shake_rad)")
        .pack("player.toml", "glider", "shake_rad"),
    );
}
