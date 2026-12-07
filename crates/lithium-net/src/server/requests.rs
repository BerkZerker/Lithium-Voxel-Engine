//! Applying clients' requests (networking.md §7): the rate limit, the
//! policy, the authority's serials, the client's server-side undo
//! history, and the log entries tagged with the client's id and the
//! request's sequence number.

use lithium_core::destruct::MAX_DEBRIS_OBJECTS;
use lithium_core::object::carry::CarrySettings;
use lithium_core::{ClientId, CommandError, CommandKind, EditHistory, Session, World};
use lithium_entity::{CARRY_OBJECT, CarryOrder, EntityId, EntitySystem, carry_payload};

use super::{Phase, Server};
use crate::policy::{CommandPolicy, Sender};
use crate::protocol::{Request, ServerMsg};

/// The authority's fields of a client's command: serials come from the
/// server's counters, never the client's.
fn rewrite(kind: CommandKind, world: &mut World) -> CommandKind {
    match kind {
        CommandKind::Cut(mut c) => {
            c.serial = world.allocate_object_serial();
            CommandKind::Cut(c)
        }
        CommandKind::Spawn(mut s) => {
            s.serial = world.allocate_object_serial();
            CommandKind::Spawn(s)
        }
        CommandKind::Destroy(mut d) => {
            if d.serial.is_some() {
                d.serial = Some(world.allocate_object_serials(MAX_DEBRIS_OBJECTS));
            }
            CommandKind::Destroy(d)
        }
        CommandKind::Place(mut p) => {
            p.serial = world.allocate_placement_serial();
            CommandKind::Place(p)
        }
        other => other,
    }
}

/// Apply `kind` through `history` when `undoable` and it is a kind the
/// history records, else at once.
fn apply_command(
    world: &mut World,
    history: &mut EditHistory,
    kind: CommandKind,
    undoable: bool,
) -> Result<(), CommandError> {
    if !undoable {
        return world.issue(kind).map(|_| ());
    }
    match kind {
        CommandKind::Edit(e) => history.apply_fixed(world, &e).map(|_| ()),
        CommandKind::Cut(c) => history.cut(world, &c).map(|_| ()),
        CommandKind::Destroy(d) => {
            let plan = world.plan_destroy(&d)?;
            history.destroy(world, plan).map(|_| ())
        }
        CommandKind::Place(p) => history.place(world, &p, &[]).map(|_| ()),
        CommandKind::RemovePiece(r) => history.remove_piece(world, &r).map(|_| ()),
        other => world.issue(other).map(|_| ()),
    }
}

/// The [`Sender`] of a request: its client, player and feet (`who`).
fn sender<'a>(
    world: &'a World,
    carry: &'a CarrySettings,
    who: (ClientId, Option<EntityId>, Option<glam::DVec3>),
) -> Sender<'a> {
    let (client, player, feet) = who;
    Sender {
        client,
        player,
        feet,
        world,
        carry,
    }
}

/// The order for `player` to hold the object `serial` a cut just made, at
/// the pack's distance, if the policy allows it (the pack's `[carry]`);
/// otherwise the cut stays an object and falls, as in single player.
fn hold_cut(
    policy: &mut dyn CommandPolicy,
    sender: &Sender<'_>,
    player: EntityId,
    serial: u64,
) -> Option<CommandKind> {
    let o = sender.world.object(serial)?;
    let hold = CarryOrder::Hold {
        object: serial,
        distance_m: sender.carry.distance_m(o),
    };
    let kind = sender
        .world
        .commands
        .command(CARRY_OBJECT, carry_payload(player, hold))?;
    match policy.check(sender, &kind) {
        Ok(()) => Some(kind),
        Err(why) => {
            log::debug!("net: not holding cut {serial}: {why}");
            None
        }
    }
}

/// Tag the log entries from `from` on with `client` and `seq`.
fn tag(world: &mut World, from: usize, client: ClientId, seq: u32) {
    for (_, c) in world.log.entries.iter_mut().skip(from) {
        c.origin = client;
        c.seq = seq;
    }
}

impl Server {
    /// Apply every playing client's waiting requests at the world's
    /// current step, clients in id order, each client's in the order
    /// sent (networking.md §7).
    pub(super) fn apply_requests(&mut self, world: &mut World, session: &mut Session, dt_s: f64) {
        let rs: Vec<u64> = self.slots.keys().copied().collect();
        let refill = self.config.requests_per_s * dt_s;
        for r in rs {
            let mut refused = Vec::new();
            {
                let Some(slot) = self.slots.get_mut(&r) else {
                    continue;
                };
                if !matches!(slot.phase, Phase::Playing) {
                    continue;
                }
                slot.tokens = (slot.tokens + refill).min(self.config.request_burst);
                while let Some((seq, request)) = slot.requests.pop_front() {
                    let feet = slot.player.and_then(|p| {
                        session
                            .entities_as::<EntitySystem>()?
                            .entities
                            .transform(p)
                            .map(|t| t.position)
                    });
                    let result = apply_one(
                        world,
                        &mut *self.policy,
                        &self.config.carry,
                        slot,
                        feet,
                        seq,
                        request,
                    );
                    if let Err(reason) = result {
                        log::debug!("net: {}'s request {seq} refused: {reason}", slot.name);
                        refused.push(ServerMsg::Refused { seq, reason });
                    }
                }
            }
            for m in refused {
                self.push(r, m.encode());
            }
        }
    }
}

/// One request of `slot`'s client (see [`Server::apply_requests`]).
fn apply_one(
    world: &mut World,
    policy: &mut dyn CommandPolicy,
    carry: &CarrySettings,
    slot: &mut super::Slot,
    feet: Option<glam::DVec3>,
    seq: u32,
    request: Request,
) -> Result<(), String> {
    let (client, player) = (slot.id, slot.player);
    let who = (client, player, feet);
    let before = world.log.entries.len();
    let result = match request {
        Request::Command { kind, undoable } => {
            if slot.tokens < 1.0 {
                return Err("too many requests".into());
            }
            slot.tokens -= 1.0;
            policy.check(&sender(world, carry, who), &kind)?;
            let kind = rewrite(kind, world);
            apply_command(world, &mut slot.history, kind, undoable)
        }
        Request::CutAndHold(cut) => {
            if slot.tokens < 1.0 {
                return Err("too many requests".into());
            }
            slot.tokens -= 1.0;
            let kind = CommandKind::Cut(cut);
            policy.check(&sender(world, carry, who), &kind)?;
            let CommandKind::Cut(cut) = rewrite(kind, world) else {
                unreachable!("a cut stays a cut");
            };
            slot.history.cut(world, &cut).map(|made| {
                let hold = match (made, player) {
                    (Some(serial), Some(player)) => {
                        hold_cut(policy, &sender(world, carry, who), player, serial)
                    }
                    _ => None,
                };
                if let Some(kind) = hold
                    && let Err(e) = world.issue(kind)
                {
                    log::debug!("net: holding a cut: {e}");
                }
            })
        }
        Request::Undo | Request::Redo => {
            if !policy.may_undo(&sender(world, carry, who)) {
                return Err("undo is not allowed".into());
            }
            let r = if matches!(request, Request::Undo) {
                slot.history.undo(world)
            } else {
                slot.history.redo(world)
            };
            r.map(|_| ())
        }
        Request::StrokeBegin => {
            slot.history.begin_stroke();
            Ok(())
        }
        Request::StrokeEnd => {
            slot.history.end_stroke();
            Ok(())
        }
    };
    tag(world, before, slot.id, seq);
    result.map_err(|e| e.to_string())
}
