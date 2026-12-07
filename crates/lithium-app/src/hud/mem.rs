//! Memory readings for the performance overlay: the process's resident
//! memory and the GPU memory the device holds, sampled twice a second
//! (both are too slow to read every frame: a file read and a walk of the
//! GPU allocator's blocks).

use std::time::{Duration, Instant};

/// How often the readings refresh.
const PERIOD: Duration = Duration::from_millis(500);

/// The last readings, in bytes (`None`: not available on this platform
/// or backend).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MemoryReading {
    /// Resident memory of the process (RAM in use).
    pub ram: Option<u64>,
    /// GPU memory the device has reserved (Vulkan and DX12; `None` on
    /// Metal and GL, whose wgpu backends keep no allocator report).
    pub vram: Option<u64>,
    /// When they were taken.
    at: Option<Instant>,
}

impl MemoryReading {
    /// Read again if the last reading is older than [`PERIOD`];
    /// `vram` is only called then.
    pub(crate) fn refresh(&mut self, now: Instant, vram: impl FnOnce() -> Option<u64>) {
        if self.at.is_some_and(|t| now.duration_since(t) < PERIOD) {
            return;
        }
        self.at = Some(now);
        self.ram = resident_bytes();
        self.vram = vram();
    }
}

/// Resident memory of this process: `VmRSS` of `/proc/self/status`,
/// read into a stack buffer (no allocation).
#[cfg(target_os = "linux")]
fn resident_bytes() -> Option<u64> {
    use std::io::Read as _;

    let mut buf = [0u8; 4096];
    let mut file = std::fs::File::open("/proc/self/status").ok()?;
    let mut n = 0;
    while n < buf.len() {
        match file.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    parse_vm_rss(&buf[..n])
}

/// No cheap reading elsewhere yet (macOS needs `task_info`).
#[cfg(not(target_os = "linux"))]
fn resident_bytes() -> Option<u64> {
    None
}

/// The `VmRSS:   123 kB` line of a `/proc/<pid>/status` file, in bytes.
#[cfg(any(target_os = "linux", test))]
fn parse_vm_rss(status: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(status).ok()?;
    let line = text.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line["VmRSS:".len()..]
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(kb * 1024)
}

/// `bytes` as gigabytes with two decimals, or "n/a".
pub(crate) fn write_gb(s: &mut String, bytes: Option<u64>) {
    use std::fmt::Write as _;
    match bytes {
        Some(b) => {
            let _ = write!(s, "{:.2} GB", b as f64 / (1u64 << 30) as f64);
        }
        None => s.push_str("n/a"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vm_rss() {
        let status = b"Name:\tlithium\nVmPeak:\t  999 kB\nVmRSS:\t  204800 kB\nThreads:\t9\n";
        assert_eq!(parse_vm_rss(status), Some(200 << 20));
        assert_eq!(parse_vm_rss(b"Name:\tx\n"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_this_process() {
        let ram = resident_bytes().expect("VmRSS on Linux");
        assert!(ram > 1 << 20, "{ram}");
    }

    #[test]
    fn refreshes_twice_a_second() {
        let mut m = MemoryReading::default();
        let t = Instant::now();
        let mut calls = 0;
        m.refresh(t, || {
            calls += 1;
            Some(5)
        });
        m.refresh(t + Duration::from_millis(100), || {
            calls += 1;
            Some(6)
        });
        assert_eq!((calls, m.vram), (1, Some(5)));
        m.refresh(t + PERIOD, || Some(7));
        assert_eq!(m.vram, Some(7));
    }
}
