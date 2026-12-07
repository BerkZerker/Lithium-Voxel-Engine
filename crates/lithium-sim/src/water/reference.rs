//! The water's reference runs: [`v2::dam_break`], the dam break
//! `lithium --water-report` runs on 1, 2, 4 and 8 threads, whose digest
//! is pinned so matching digests across x86_64 and ARM64 confirm
//! bit-exact cross-platform determinism.

pub mod v2;
