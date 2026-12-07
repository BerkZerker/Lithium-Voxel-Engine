//! The heat field's memory per hot brick, measured with a counting
//! allocator (heat-math §6): the cells' `BTreeMap` of packed brick keys
//! and 16-byte cells, filled the way halos fill it (blocks of bricks in
//! scattered order).

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicIsize, Ordering};

use glam::IVec3;
use lithium_sim::heat::{HeatCell, pack};

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

// SAFETY: forwards to the system allocator and only counts the bytes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        LIVE.fetch_add(l.size() as isize, Ordering::Relaxed);
        // SAFETY: the caller's layout, passed on unchanged.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size() as isize, Ordering::Relaxed);
        // SAFETY: `p` came from `alloc` with this layout.
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

#[test]
fn memory_per_hot_brick() {
    let cell = HeatCell {
        t: 20_000,
        last: 0,
        wake: i32::MAX,
        weight: 0,
        src: 0,
        flags: 0,
    };
    let before = LIVE.load(Ordering::Relaxed);
    let mut map: BTreeMap<u64, HeatCell> = BTreeMap::new();
    // 64 halos of 5 x 5 x 5 bricks, 40 bricks apart, inserted halo by
    // halo in a scattered order inside each.
    let mut n = 0usize;
    for h in 0..64i32 {
        let centre = IVec3::new((h % 8) * 40, 0, (h / 8) * 40);
        for i in 0..125i32 {
            let j = (i * 37) % 125;
            let d = IVec3::new(j % 5, (j / 5) % 5, j / 25) - 2;
            map.insert(pack(centre + d).unwrap(), cell);
            n += 1;
        }
    }
    let bytes = LIVE.load(Ordering::Relaxed) - before;
    let per = bytes as f64 / n as f64;
    eprintln!("{n} hot bricks: {bytes} bytes, {per:.1} bytes a hot brick");
    assert_eq!(map.len(), n);
    assert!(per < 48.0, "{per} bytes a hot brick");
}
