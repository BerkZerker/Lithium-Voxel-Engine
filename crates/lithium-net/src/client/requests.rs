//! What the client sends (networking.md §7, §9): requests with their
//! sequence numbers, the player's input for the prediction, predicted
//! edits, and the answers to its cuts (the server's serials, §7 item 2).

use std::time::Instant;

use lithium_core::{CommandKind, World};
use lithium_entity::PlayerInput;
use lithium_entity::player::PLAYER_INPUT;

use super::{Client, ClientEvent};
use crate::predict_edits::EditPredictor;
use crate::protocol::{ClientMsg, Request};

impl Client {
    /// Send `request`; returns its sequence number.
    pub fn request(&mut self, request: Request) -> u32 {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        if let Request::Command {
            kind: CommandKind::Cut(cut),
            ..
        }
        | Request::CutAndHold(cut) = &request
        {
            self.cuts.push((seq, cut.serial));
        }
        self.send(&ClientMsg::Request { seq, request });
        seq
    }

    /// Request `seq` came back (`applied`) or was refused: a
    /// [`ClientEvent::Cut`] if it was a cut.
    pub(super) fn answer_cut(&mut self, seq: u32, applied: Option<(u64, u64)>) {
        if let Some(i) = self.cuts.iter().position(|&(s, _)| s == seq) {
            let (_, asked) = self.cuts.remove(i);
            self.events.push(ClientEvent::Cut { asked, applied });
        }
    }

    /// Send the local player's input if it changed (look and glider-stick
    /// changes at most [`ClientConfig::look_rate_hz`] a second), as the player input
    /// command for `world`'s registry, and note it for the prediction at
    /// [`Client::prediction_target`]. Returns whether it was sent.
    pub fn send_input(&mut self, world: &World, input: &PlayerInput) -> bool {
        let Some(id) = self.player else {
            return false;
        };
        let input = input.quantised();
        let now = Instant::now();
        if let Some((last, at)) = self.last_input {
            if last == input {
                return false;
            }
            // The look and the glider's mouse stick move every frame.
            let look_only = PlayerInput {
                yaw: last.yaw,
                pitch: last.pitch,
                stick: last.stick,
                ..input
            } == last;
            let gap = 1.0 / self.config.look_rate_hz.max(1.0);
            if look_only && (now - at).as_secs_f64() < gap {
                return false;
            }
        }
        let Some(kind) = world.commands.command(PLAYER_INPUT, input.encode(id.0)) else {
            return false;
        };
        let seq = self.request(Request::Command {
            kind,
            undoable: false,
        });
        let at = self.prediction_target();
        self.predictor.sent(seq, at, input);
        self.last_input = Some((input, now));
        true
    }

    /// A command for the server, through the client's server-side undo
    /// history when `undoable`.
    pub fn command(&mut self, kind: CommandKind, undoable: bool) -> u32 {
        self.request(Request::Command { kind, undoable })
    }

    /// [`Client::request`], showing a predicted command (a brush edit) in
    /// `world` at once; the world must have its predictions on (between
    /// [`EditPredictor::reapply`] and the next
    /// [`EditPredictor::retract`]).
    pub fn request_predicted(&mut self, world: &mut World, request: Request) -> u32 {
        let kind = match &request {
            Request::Command { kind, .. } if EditPredictor::predicts(kind) => Some(kind.clone()),
            _ => None,
        };
        let seq = self.request(request);
        if let Some(kind) = kind
            && self.is_playing()
        {
            self.edits.sent(world, seq, &kind);
        }
        seq
    }
}
