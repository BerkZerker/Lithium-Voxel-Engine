//! The messages of the protocol and their binary form
//! (networking-math §2). Every message goes on the reliable ordered
//! channel; each starts with a one-byte tag. Commands are the recording
//! codec's bytes ([`lithium_core::command::codec::encode_command`]), so
//! the wire and `--record` agree on every command.

use glam::IVec3;
use lithium_core::command::codec::{decode_command, encode_command};
use lithium_core::{ClientId, Command, CommandKind, CutCommand};

use crate::codec::{DecodeError, In, Out};
use crate::identity::NetIdentity;

/// The protocol's version: builds with another one never connect (the
/// transport's protocol id hashes it) and the handshake says so. 3: a
/// destroy command's strengths per tool class; 4: a destroy command's
/// hits tool power and fade steps (wear); 5: every destroy's damage is
/// wear (the damage variants went).
pub const PROTOCOL_VERSION: u32 = 5;

/// What a server sends.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerMsg {
    /// First message after the transport connects.
    Info {
        /// [`PROTOCOL_VERSION`] of the server.
        protocol: u32,
        /// The world's seed (the client computes its identity for it).
        seed: u64,
        /// The server's name.
        name: String,
    },
    /// The handshake failed; the server disconnects.
    Reject {
        /// Why, for the player.
        reason: String,
    },
    /// The handshake passed; a snapshot of `length` bytes taken at
    /// checkpoint `step` follows in [`ServerMsg::SnapshotPart`]s.
    Welcome {
        /// This client's id in `origin` fields.
        client: ClientId,
        /// The client's player entity serial ([`NO_PLAYER`]: none).
        player: u64,
        /// The checkpoint the snapshot was taken at.
        step: u64,
        /// Snapshot length in bytes.
        length: u32,
    },
    /// Part of the join snapshot (a save file's bytes).
    SnapshotPart {
        /// Where the part goes.
        offset: u32,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// Commands the server applied, in order, with the step each applies
    /// at.
    Commands(Vec<(u64, Command)>),
    /// Every command stamped below this step has been sent.
    Frontier(u64),
    /// Checkpoint `step` (networking.md §6, §11), done by the client in
    /// this order once every command stamped `step` applied: settle
    /// moving water (a join or a save happened here), install the
    /// repairs, then compare the hashes of the level 0 chunks that
    /// changed since the last checkpoint.
    Checkpoint {
        /// The checkpoint's step.
        step: u64,
        /// Settle moving water at this checkpoint.
        settle: bool,
        /// `(chunk, World::chunk_hash)` of the changed chunks.
        hashes: Vec<(IVec3, u64)>,
        /// Chunks this client asked for: each one's save record
        /// (`World::chunk_record`), or `None`: unedited on the server.
        repairs: Vec<(IVec3, Option<Vec<u8>>)>,
    },
    /// The client's request `seq` was refused.
    Refused {
        /// The request.
        seq: u32,
        /// Why.
        reason: String,
    },
}

/// What a client asks the server to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// Apply a command (validated, serials rewritten by the server).
    Command {
        /// The command.
        kind: CommandKind,
        /// Through the client's server-side undo history.
        undoable: bool,
    },
    /// Undo the client's last step.
    Undo,
    /// Redo it.
    Redo,
    /// Start a stroke: commands until `StrokeEnd` undo as one step.
    StrokeBegin,
    /// End the stroke.
    StrokeEnd,
    /// Cut the region into an object (undoable, as `Command`) and have
    /// the sender's player hold it if the pack's `[carry]` allows: the
    /// objects item's pick-up in one step.
    CutAndHold(CutCommand),
}

/// What a client sends.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientMsg {
    /// The answer to [`ServerMsg::Info`].
    Hello {
        /// [`PROTOCOL_VERSION`] of the client.
        protocol: u32,
        /// Its identity for the server's seed.
        identity: NetIdentity,
        /// The player's name.
        name: String,
    },
    /// A request, numbered by the client.
    Request {
        /// Sequence number (the server's command carries it as `seq`).
        seq: u32,
        /// What to do.
        request: Request,
    },
    /// Chunks whose hash differed at checkpoint `step`.
    NeedRepair {
        /// The checkpoint.
        step: u64,
        /// The chunks.
        coords: Vec<IVec3>,
    },
}

/// [`ServerMsg::Welcome`]'s player serial when the client has no player
/// (entity serials start at 0).
pub const NO_PLAYER: u64 = u64::MAX;

/// Most chunks one [`ClientMsg::NeedRepair`] may name.
pub const MAX_REPAIR_REQUEST: usize = 64;

fn command_bytes(o: &mut Out, c: &Command) {
    o.bytes(&encode_command(c));
}

fn read_command(r: &mut In<'_>) -> Result<Command, DecodeError> {
    decode_command(r.bytes()?).map_err(|_| DecodeError("bad command"))
}

impl ServerMsg {
    /// The message's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o;
        match self {
            ServerMsg::Info {
                protocol,
                seed,
                name,
            } => {
                o = Out::tagged(1);
                o.u32(*protocol).u64(*seed).str(name);
            }
            ServerMsg::Reject { reason } => {
                o = Out::tagged(2);
                o.str(reason);
            }
            ServerMsg::Welcome {
                client,
                player,
                step,
                length,
            } => {
                o = Out::tagged(3);
                o.u16(client.0).u64(*player).u64(*step).u32(*length);
            }
            ServerMsg::SnapshotPart { offset, bytes } => {
                o = Out::tagged(4);
                o.u32(*offset).bytes(bytes);
            }
            ServerMsg::Commands(entries) => {
                o = Out::tagged(5);
                o.u32(entries.len() as u32);
                for (step, c) in entries {
                    o.u64(*step);
                    command_bytes(&mut o, c);
                }
            }
            ServerMsg::Frontier(step) => {
                o = Out::tagged(6);
                o.u64(*step);
            }
            ServerMsg::Checkpoint {
                step,
                settle,
                hashes,
                repairs,
            } => {
                o = Out::tagged(7);
                o.u64(*step).u8(*settle as u8).u32(hashes.len() as u32);
                for (c, h) in hashes {
                    o.ivec3(*c).u64(*h);
                }
                o.u32(repairs.len() as u32);
                for (c, record) in repairs {
                    o.ivec3(*c);
                    match record {
                        None => o.u8(0),
                        Some(b) => o.u8(1).bytes(b),
                    };
                }
            }
            ServerMsg::Refused { seq, reason } => {
                o = Out::tagged(8);
                o.u32(*seq).str(reason);
            }
        }
        o.finish()
    }

    /// Read a message, checked.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = In(bytes);
        let m = match r.u8()? {
            1 => ServerMsg::Info {
                protocol: r.u32()?,
                seed: r.u64()?,
                name: r.str()?,
            },
            2 => ServerMsg::Reject { reason: r.str()? },
            3 => ServerMsg::Welcome {
                client: ClientId(r.u16()?),
                player: r.u64()?,
                step: r.u64()?,
                length: r.u32()?,
            },
            4 => ServerMsg::SnapshotPart {
                offset: r.u32()?,
                bytes: r.bytes()?.to_vec(),
            },
            5 => {
                let n = r.count(12)?;
                let mut entries = Vec::with_capacity(n);
                for _ in 0..n {
                    let step = r.u64()?;
                    entries.push((step, read_command(&mut r)?));
                }
                ServerMsg::Commands(entries)
            }
            6 => ServerMsg::Frontier(r.u64()?),
            7 => {
                let step = r.u64()?;
                let settle = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(DecodeError("checkpoint flags")),
                };
                let n = r.count(20)?;
                let mut hashes = Vec::with_capacity(n);
                for _ in 0..n {
                    hashes.push((r.ivec3()?, r.u64()?));
                }
                let n = r.count(13)?;
                let mut repairs = Vec::with_capacity(n);
                for _ in 0..n {
                    let c = r.ivec3()?;
                    let record = match r.u8()? {
                        0 => None,
                        1 => Some(r.bytes()?.to_vec()),
                        _ => return Err(DecodeError("repair form")),
                    };
                    repairs.push((c, record));
                }
                ServerMsg::Checkpoint {
                    step,
                    settle,
                    hashes,
                    repairs,
                }
            }
            8 => ServerMsg::Refused {
                seq: r.u32()?,
                reason: r.str()?,
            },
            _ => return Err(DecodeError("unknown server message")),
        };
        r.end()?;
        Ok(m)
    }
}

impl ClientMsg {
    /// The message's bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut o;
        match self {
            ClientMsg::Hello {
                protocol,
                identity,
                name,
            } => {
                o = Out::tagged(64);
                o.u32(*protocol);
                identity.write(&mut o);
                o.str(name);
            }
            ClientMsg::Request { seq, request } => {
                o = Out::tagged(65);
                o.u32(*seq);
                match request {
                    Request::Command { kind, undoable } => {
                        o.u8(0);
                        command_bytes(&mut o, &Command::local(kind.clone()));
                        o.u8(*undoable as u8);
                    }
                    Request::Undo => {
                        o.u8(1);
                    }
                    Request::Redo => {
                        o.u8(2);
                    }
                    Request::StrokeBegin => {
                        o.u8(3);
                    }
                    Request::StrokeEnd => {
                        o.u8(4);
                    }
                    Request::CutAndHold(cut) => {
                        o.u8(5);
                        command_bytes(&mut o, &Command::local(CommandKind::Cut(*cut)));
                    }
                }
            }
            ClientMsg::NeedRepair { step, coords } => {
                o = Out::tagged(66);
                o.u64(*step).u32(coords.len() as u32);
                for c in coords {
                    o.ivec3(*c);
                }
            }
        }
        o.finish()
    }

    /// Read a message, checked.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = In(bytes);
        let m = match r.u8()? {
            64 => ClientMsg::Hello {
                protocol: r.u32()?,
                identity: NetIdentity::read(&mut r)?,
                name: r.str()?,
            },
            65 => {
                let seq = r.u32()?;
                let request = match r.u8()? {
                    0 => {
                        let kind = read_command(&mut r)?.kind;
                        let undoable = match r.u8()? {
                            0 => false,
                            1 => true,
                            _ => return Err(DecodeError("request flag")),
                        };
                        Request::Command { kind, undoable }
                    }
                    1 => Request::Undo,
                    2 => Request::Redo,
                    3 => Request::StrokeBegin,
                    4 => Request::StrokeEnd,
                    5 => match read_command(&mut r)?.kind {
                        CommandKind::Cut(cut) => Request::CutAndHold(cut),
                        _ => return Err(DecodeError("cut and hold without a cut")),
                    },
                    _ => return Err(DecodeError("unknown request")),
                };
                ClientMsg::Request { seq, request }
            }
            66 => {
                let step = r.u64()?;
                let n = r.count(12)?;
                if n > MAX_REPAIR_REQUEST {
                    return Err(DecodeError("repair request too long"));
                }
                let mut coords = Vec::with_capacity(n);
                for _ in 0..n {
                    coords.push(r.ivec3()?);
                }
                ClientMsg::NeedRepair { step, coords }
            }
            _ => return Err(DecodeError("unknown client message")),
        };
        r.end()?;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_core::{Edit, FixedEdit};

    fn edit() -> CommandKind {
        CommandKind::Edit(FixedEdit::from_edit(&Edit::Sphere {
            center: glam::DVec3::new(1.0, 2.0, -3.5),
            radius: 0.75,
            material: 4,
        }))
    }

    fn server_msgs() -> Vec<ServerMsg> {
        vec![
            ServerMsg::Info {
                protocol: PROTOCOL_VERSION,
                seed: 77,
                name: "dedicated".into(),
            },
            ServerMsg::Reject {
                reason: "content pack version".into(),
            },
            ServerMsg::Welcome {
                client: ClientId(3),
                player: 5,
                step: 1200,
                length: 4096,
            },
            ServerMsg::SnapshotPart {
                offset: 64,
                bytes: vec![1, 2, 3],
            },
            ServerMsg::Commands(vec![
                (
                    10,
                    Command {
                        origin: ClientId(2),
                        seq: 9,
                        kind: edit(),
                    },
                ),
                (11, Command::local(CommandKind::Despawn { serial: 4 })),
            ]),
            ServerMsg::Frontier(12),
            ServerMsg::Checkpoint {
                step: 120,
                settle: true,
                hashes: vec![(IVec3::new(1, -2, 3), 0xdead), (IVec3::ZERO, 1)],
                repairs: vec![
                    (IVec3::new(-5, 0, 9), Some(vec![9; 40])),
                    (IVec3::ONE, None),
                ],
            },
            ServerMsg::Checkpoint {
                step: 240,
                settle: false,
                hashes: Vec::new(),
                repairs: Vec::new(),
            },
            ServerMsg::Refused {
                seq: 4,
                reason: "out of reach".into(),
            },
        ]
    }

    fn client_msgs() -> Vec<ClientMsg> {
        vec![
            ClientMsg::Hello {
                protocol: PROTOCOL_VERSION,
                identity: NetIdentity {
                    pack_name: "p".into(),
                    tps: 20,
                    ..Default::default()
                },
                name: "alice".into(),
            },
            ClientMsg::Request {
                seq: 1,
                request: Request::Command {
                    kind: edit(),
                    undoable: true,
                },
            },
            ClientMsg::Request {
                seq: 2,
                request: Request::Undo,
            },
            ClientMsg::Request {
                seq: 3,
                request: Request::StrokeEnd,
            },
            ClientMsg::Request {
                seq: 4,
                request: Request::CutAndHold(CutCommand::at_rest(
                    FixedEdit::from_edit(&Edit::Sphere {
                        center: glam::DVec3::new(1.0, 2.0, -3.5),
                        radius: 0.4,
                        material: 0,
                    }),
                    9,
                )),
            },
            ClientMsg::NeedRepair {
                step: 360,
                coords: vec![IVec3::X, IVec3::NEG_Y],
            },
        ]
    }

    #[test]
    fn every_message_round_trips() {
        for m in server_msgs() {
            assert_eq!(ServerMsg::decode(&m.encode()).unwrap(), m);
        }
        for m in client_msgs() {
            assert_eq!(ClientMsg::decode(&m.encode()).unwrap(), m);
        }
    }

    #[test]
    fn junk_is_an_error_never_a_panic() {
        for m in server_msgs() {
            let b = m.encode();
            for n in 0..b.len() {
                assert!(ServerMsg::decode(&b[..n]).is_err(), "{m:?} cut at {n}");
            }
            let mut long = b.clone();
            long.push(0);
            assert!(ServerMsg::decode(&long).is_err());
        }
        for m in client_msgs() {
            let b = m.encode();
            for n in 0..b.len() {
                assert!(ClientMsg::decode(&b[..n]).is_err(), "{m:?} cut at {n}");
            }
        }
        assert!(ServerMsg::decode(&[200]).is_err());
        assert!(ClientMsg::decode(&[1, 2, 3]).is_err());
        // A count that claims more than the message holds.
        let mut o = Out::tagged(5);
        o.u32(u32::MAX);
        assert!(ServerMsg::decode(&o.finish()).is_err());
    }
}
