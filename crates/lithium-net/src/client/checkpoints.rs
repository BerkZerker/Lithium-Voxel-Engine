//! The server's stream into the client's session (networking.md §6,
//! §11): commands into the replay, checkpoints done when the world
//! reaches them (settle, repairs, the hash comparison), the step limit.

use lithium_core::World;

use super::{Client, Item};
use crate::digest::ClientHashes;
use crate::host::NetPeer;
use crate::protocol::{ClientMsg, MAX_REPAIR_REQUEST};

impl Client {
    /// Feed the queued commands to the session and do the checkpoints
    /// the world has reached; set the session's step limit.
    pub(super) fn process(&mut self, peer: &mut dyn NetPeer) {
        let mut need = Vec::new();
        let mut need_step = 0;
        let (world, session) = peer.parts();
        loop {
            match self.items.front() {
                Some(Item::Commands(_)) => {
                    let Some(Item::Commands(entries)) = self.items.pop_front() else {
                        unreachable!("matched above");
                    };
                    session.push_replay(entries);
                }
                Some(&Item::Checkpoint { step, .. }) => {
                    if world.clock.step < step {
                        break;
                    }
                    if world.clock.step > step {
                        log::warn!(
                            "net: the world passed checkpoint {step} (at {})",
                            world.clock.step
                        );
                    }
                    let Some(Item::Checkpoint {
                        step,
                        settle,
                        hashes,
                        repairs,
                    }) = self.items.pop_front()
                    else {
                        unreachable!("matched above");
                    };
                    // Every command stamped `step` is queued before this.
                    session.apply_due(world);
                    if settle {
                        crate::snapshot::settle(world, session);
                    }
                    let h = self.hashes.get_or_insert_with(ClientHashes::default);
                    for (c, record) in repairs {
                        let target = match record {
                            None => None,
                            Some(b) => match World::read_chunk_record(&b) {
                                Ok((at, d)) if at == c => Some(d),
                                Ok(_) | Err(_) => {
                                    log::warn!("net: a bad repair record for chunk {c}");
                                    continue;
                                }
                            },
                        };
                        match world.repair_chunk(c, target) {
                            Ok(out) => {
                                log::debug!("net: repaired chunk {c}: {out:?}");
                                self.stats.repairs_installed += 1;
                            }
                            Err(e) => log::warn!("net: repairing chunk {c}: {e}"),
                        }
                        h.repaired(world, c);
                    }
                    let diff = h.compare(world, &hashes, MAX_REPAIR_REQUEST);
                    if !diff.is_empty() {
                        log::debug!(
                            "net: checkpoint {step}: {} chunks differ: {:?}",
                            diff.len(),
                            &diff[..diff.len().min(4)]
                        );
                        self.stats.repairs_requested += diff.len() as u64;
                        need = diff;
                        need_step = step;
                    }
                    self.stats.checkpoints += 1;
                }
                None => break,
            }
        }
        let checkpoint = self.items.iter().find_map(|i| match i {
            Item::Checkpoint { step, .. } => Some(*step),
            Item::Commands(_) => None,
        });
        session.step_limit = Some(checkpoint.map_or(self.frontier, |c| c.min(self.frontier)));
        if !need.is_empty() {
            self.send(&ClientMsg::NeedRepair {
                step: need_step,
                coords: need,
            });
        }
    }
}
