//! The back tier's lower OS priority: Linux per thread (`SCHED_IDLE`, a
//! nice step where that is refused), macOS a QoS class; other platforms
//! keep the default priority. And the simulation thread's raised one.

use std::sync::atomic::AtomicBool;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::sync::atomic::Ordering;

/// Log `what` unless `warned` says a thread of the tier already did.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn warn_once(warned: &AtomicBool, what: std::fmt::Arguments) {
    if !warned.swap(true, Ordering::Relaxed) {
        log::warn!("work pool: {what}");
    }
}

/// The nice step the back tier takes where `SCHED_IDLE` is refused (busy
/// terrain workers otherwise took the cores the main thread waited for).
#[cfg(target_os = "linux")]
const FALLBACK_NICE: i32 = 10;

/// Lower the calling thread to `SCHED_IDLE`, so a waking front or main
/// thread takes the core at once and a core running only back threads
/// counts as idle (at a nice step the main thread still waited for a core
/// behind them); a nice step where that is refused.
#[cfg(target_os = "linux")]
pub(super) fn lower_priority(warned: &AtomicBool) {
    let param = libc::sched_param { sched_priority: 0 };
    // SAFETY: `param` outlives the call; pid 0 names the calling
    // thread. Lowering a thread's own policy needs no privilege.
    if unsafe { libc::sched_setscheduler(0, libc::SCHED_IDLE, &param) } == 0 {
        return;
    }
    warn_once(
        warned,
        format_args!(
            "SCHED_IDLE refused ({}), the back tier runs nice +{FALLBACK_NICE} instead",
            std::io::Error::last_os_error()
        ),
    );
    // SAFETY: getpriority and setpriority take integers only and touch no
    // memory of ours; PRIO_PROCESS with id 0 names the calling thread.
    let r = unsafe {
        let now = libc::getpriority(libc::PRIO_PROCESS, 0);
        libc::setpriority(libc::PRIO_PROCESS, 0, (now + FALLBACK_NICE).min(19))
    };
    if r != 0 {
        warn_once(
            warned,
            format_args!("priority not lowered: {}", std::io::Error::last_os_error()),
        );
    }
}

/// Lower the calling thread's QoS class to utility: below the main
/// thread's, and the system may run it on the efficiency cores.
#[cfg(target_os = "macos")]
pub(super) fn lower_priority(warned: &AtomicBool) {
    // SAFETY: takes plain values and changes only the calling thread.
    let r = unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
    if r != 0 {
        warn_once(
            warned,
            format_args!(
                "QoS class not lowered: {}",
                std::io::Error::from_raw_os_error(r)
            ),
        );
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn lower_priority(_warned: &AtomicBool) {}

/// Mark the calling thread as one the player waits on (the simulation
/// thread): on macOS the user-interactive QoS class, whose timers are not
/// coalesced, so its sleeps end on time (a default-class thread can wake
/// over a millisecond late on Apple Silicon); other platforms keep the default, which
/// wakes within a tenth of that.
#[cfg(target_os = "macos")]
pub(crate) fn interactive_priority() {
    // SAFETY: takes plain values and changes only the calling thread.
    let r = unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0)
    };
    if r != 0 {
        log::warn!(
            "simulation thread: QoS class not raised: {}",
            std::io::Error::from_raw_os_error(r)
        );
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn interactive_priority() {}
