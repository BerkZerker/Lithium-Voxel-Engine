//! What the bodies' part of the last tick cost, by stage: measured for the
//! bench and the logs, never state.

/// Wall milliseconds and work of the bodies' stages of the last tick.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BodyStats {
    /// Before the bodies: stray water dried, frozen water thawed, the
    /// journal gathered.
    pub pre_ms: f32,
    /// The intake's upkeep before the scan: first refreshes listed.
    pub upkeep_ms: f32,
    /// Water whose chunks left the world let go (`still.rs`).
    pub leave_ms: f32,
    /// Of it, the bodies' brick lists walked when the window moved
    /// (`window_moved`), and the seas' bricks let go: their water
    /// masks, their index entries, their brick lists and their columns
    /// (`let_go`).
    pub window_ms: f32,
    /// See [`BodyStats::window_ms`].
    pub let_go_owned_ms: f32,
    /// See [`BodyStats::window_ms`].
    pub let_go_index_ms: f32,
    /// See [`BodyStats::window_ms`].
    pub let_go_list_ms: f32,
    /// See [`BodyStats::window_ms`].
    pub let_go_cols_ms: f32,
    /// The seas' bricks let go.
    pub let_go_bricks: u32,
    /// The stream-in's take-in of chunks newly in reach (`Bodies::scan`).
    pub scan_ms: f32,
    /// Of it, the front's order and loads tested.
    pub front_ms: f32,
    /// Of it, the chunks holding water picked out.
    pub wet_ms: f32,
    /// Of it, the wall time of the chunks' water read (`chunk_water`,
    /// on the pool when more than one).
    pub read_ms: f32,
    /// The work of those reads: the sum over `chunk_water` calls, and the
    /// slowest call. Far under `read_ms` times the threads is time
    /// waiting on the pool.
    pub call_ms: f32,
    /// See [`BodyStats::call_ms`].
    pub call_max_ms: f32,
    /// Batches read on the pool (a join each).
    pub pool_joins: u32,
    /// The journal's writes booked.
    pub book_ms: f32,
    /// A found sea taking the rest of its water (`join.rs`).
    pub join_ms: f32,
    /// Discovery's floods and the bodies they made.
    pub discover_ms: f32,
    /// Of it, the floods' runs and the halos' owners looked for.
    pub flood_ms: f32,
    /// See [`BodyStats::flood_ms`].
    pub halo_ms: f32,
    /// Of it, the first sight's order (nearest the anchors) and its reads
    /// ahead.
    pub sight_ms: f32,
    /// Of `sight_ms`, the loose water walked for the order (counted, and
    /// its bricks' distances), and the order's front picked and sorted.
    pub order_walk_ms: f32,
    /// See [`BodyStats::order_walk_ms`].
    pub order_select_ms: f32,
    /// Of it, the loose water in chunks whose stream-in waits listed.
    pub skip_ms: f32,
    /// Of it, a carried flood's check whether to start again (its water
    /// owned or unloaded meanwhile).
    pub check_ms: f32,
    /// Of it, water joining a sea as its flood goes (`merge_sea`, the
    /// sea's masks, index and frontier).
    pub sea_ms: f32,
    /// Of `sea_ms`, the sea's index grown (`index_more`) and its frontier
    /// kept in order.
    pub sea_index_ms: f32,
    /// See [`BodyStats::sea_index_ms`].
    pub sea_frontier_ms: f32,
    /// Of it, the bricks a stopped flood's halo is looked for in (its
    /// fresh bricks and their neighbours, sorted).
    pub stop_ms: f32,
    /// Of it, the floods' seeds looked for.
    pub seed_ms: f32,
    /// Of it, held water let go.
    pub held_ms: f32,
    /// Of it, a stopped flood's reach gathered (`reached`, `told`).
    pub reached_ms: f32,
    /// Of it, a flood kept to go on next tick (`Partial`).
    pub carry_ms: f32,
    /// Of it, water handed on: held back (its chunks' stream-in waits),
    /// to the refreshes of the bodies it reached, to the columns, or
    /// forgotten (no water any more, or its chunk left).
    pub held_back_ms: f32,
    /// See [`BodyStats::held_back_ms`].
    pub to_refresh_ms: f32,
    /// See [`BodyStats::held_back_ms`].
    pub to_columns_ms: f32,
    /// See [`BodyStats::held_back_ms`].
    pub forgot_ms: f32,
    /// Of it, the seas' brick lists merged with what they took
    /// (`merge_bricks`, once a tick).
    pub merge_ms: f32,
    /// Of it, the bodies made (new lakes and seas, their index, a sea's
    /// rest split off to join later).
    pub make_ms: f32,
    /// Refreshes.
    pub refresh_ms: f32,
    /// The settle's rounds' levels found again (`relevel_all`).
    pub relevel_ms: f32,
    /// Chunks holding water the take-in read.
    pub chunks_read: u32,
    /// Bricks of water they gave.
    pub bricks_taken: u32,
    /// Of the bricks read, those of mixed materials (read voxel by
    /// voxel; the rest are all water).
    pub bricks_mixed: u32,
    /// Bricks a found sea joined.
    pub bricks_joined: u32,
    /// Bricks discovery's floods reached.
    pub bricks_flooded: u32,
    /// Of them, those read from the world (not read ahead).
    pub flood_reads: u32,
    /// Of those, the bricks of mixed materials (read voxel by voxel), and
    /// the reads' time.
    pub flood_mixed: u32,
    /// See [`BodyStats::flood_mixed`].
    pub flood_read_ms: f32,
    /// Discovery's floods' queue pops, those that reached nothing new,
    /// and their in-brick fill passes.
    pub flood_pops: u32,
    /// See [`BodyStats::flood_pops`].
    pub flood_idle: u32,
    /// See [`BodyStats::flood_pops`].
    pub flood_passes: u32,
    /// Time in the floods' eligibility tests (reads included).
    pub flood_eligible_ms: f32,
    /// Time the floods spent building what they reached, at each stop
    /// and their end.
    pub flood_out_ms: f32,
    /// The most bricks one of the tick's floods had asked about, from its
    /// start (its map's size).
    pub flood_size: u32,
    /// Bricks of water held back this tick (a flood that met a chunk
    /// whose stream-in waits).
    pub held_bricks: u32,
    /// Bricks of loose water when discovery started.
    pub loose_bricks: u32,
    /// Times a flood's brick map and its queue grew (moved what they
    /// held) this tick; its masks grow in blocks, never moved.
    pub map_grown: u32,
    /// See [`BodyStats::map_grown`].
    pub queue_grown: u32,
    /// Megabytes of floods' buffers kept for the next floods (all
    /// threads, after the tick).
    pub kept_mb: f32,
    /// Megabytes of brick readers' caches kept for the next readers
    /// (all threads, after the tick; `flood::MASK_MAPS`).
    pub mask_maps_mb: f32,
    /// Carried floods started again.
    pub restarts: u32,
    /// Steps of a large first refresh run, and those that found what an
    /// earlier step found changed and started again.
    pub steps: u32,
    /// See [`BodyStats::steps`].
    pub step_restarts: u32,
}

/// Wall milliseconds since `t`.
pub(super) fn ms(t: std::time::Instant) -> f32 {
    t.elapsed().as_secs_f32() * 1000.0
}
