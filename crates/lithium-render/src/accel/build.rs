//! Rebuilding one cell's instance and structure.

use lithium_core::{ChunkRefKind, World};

use super::cells::{CLASSES, Cell, CellAs, class_of, slot_coord};
use super::gather::chunk_prims;
use super::{Accel, Block, Build, LEVEL_SHIFT, NO_PRIMS, RqRecord, blas_desc, size};

impl Accel {
    /// Rebuild cell `g` for what the CPU world holds there now.
    pub(super) fn rebuild_cell(
        &mut self,
        device: &wgpu::Device,
        world: &World,
        g: u32,
        coarsest: usize,
    ) {
        let (li, slot) = self.cells.locate(g);
        let level = &world.levels[li];
        let r = level.table[slot];
        let coord = slot_coord(slot, level.origin, level.dims);
        if let CellAs::Prims { class, block } = self.cells.cell(g).what {
            self.free[class as usize].push(block);
        }
        let what = match r.kind() {
            // A simulation margin's chunks are never traced.
            _ if !level.in_trace_box(coord) => CellAs::None,
            ChunkRefKind::Pool(ci) => {
                let first = self.aabbs.len() as u32;
                self.bricks.clear();
                self.pool_boxes.clear();
                let n = chunk_prims(
                    world.chunks.get(ci),
                    level.lod,
                    &world.bricks,
                    &mut self.aabbs,
                    &mut self.bricks,
                    &mut self.pool_boxes,
                );
                for &(pi, packed) in &self.pool_boxes {
                    if let Some(c) = self.brick_cell.get_mut(pi as usize) {
                        *c = g;
                        self.brick_boxes[pi as usize] = packed;
                    }
                }
                if n == 0 {
                    CellAs::None
                } else {
                    let class = class_of(n);
                    let block = self.take_block(device, class);
                    let base = self.pools[class][block as usize].prims;
                    let end = base as usize + n as usize;
                    self.prims[base as usize..end].copy_from_slice(&self.bricks);
                    self.prims_dirty.add(base, end as u32);
                    self.builds.push(Build {
                        class: class as u8,
                        block,
                        first,
                    });
                    self.build_sizes.push(size(n));
                    CellAs::Prims {
                        class: class as u8,
                        block,
                    }
                }
            }
            ChunkRefKind::Uniform(_) => CellAs::Box,
            ChunkRefKind::Unloaded if li != coarsest => CellAs::Box,
            _ => CellAs::None,
        };
        let prims = match what {
            CellAs::Prims { class, block } => self.pools[class as usize][block as usize].prims,
            _ => NO_PRIMS,
        };
        self.records[g as usize] = RqRecord {
            chunk: coord.to_array(),
            prims,
        };
        self.records_dirty.add(g, g + 1);
        let transform = self.transform(coord, level.lod);
        let custom = g | (li as u32) << LEVEL_SHIFT;
        let mask = 1u8 << li;
        self.tlas[g as usize] = match what {
            CellAs::None => None,
            CellAs::Box => Some(wgpu::TlasInstance::new(
                &self.boxes[li],
                transform,
                custom,
                mask,
            )),
            CellAs::Prims { class, block } => Some(wgpu::TlasInstance::new(
                &self.pools[class as usize][block as usize].blas,
                transform,
                custom,
                mask,
            )),
        };
        self.touched = true;
        self.cells.set(
            g,
            Cell {
                built: r,
                coord,
                what,
            },
        );
    }

    /// A free structure of size class `class`, created if none is free.
    fn take_block(&mut self, device: &wgpu::Device, class: usize) -> u32 {
        if let Some(b) = self.free[class].pop() {
            return b;
        }
        let blas = device.create_blas(
            &blas_desc(),
            wgpu::BlasGeometrySizeDescriptors::AABBs {
                descriptors: vec![size(CLASSES[class])],
            },
        );
        let prims = self.prim_top;
        self.prim_top += CLASSES[class];
        if self.prim_top as usize > self.prims.len() {
            self.prims
                .resize((self.prim_top as usize).next_power_of_two(), 0);
        }
        self.pools[class].push(Block { blas, prims });
        (self.pools[class].len() - 1) as u32
    }
}
