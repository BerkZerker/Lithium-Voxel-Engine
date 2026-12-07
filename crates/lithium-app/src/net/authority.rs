//! Who applies the player's world changes (networking.md §7): this game
//! (single player, or the host of a game) through its undo history, or,
//! for a client, the server: the change becomes a request in the
//! [`Outbox`] the network client sends, and the world changes when the
//! server's command comes back. The edit, build, break, object and time
//! tools call this instead of `EditHistory` and `World::issue`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use lithium_core::destruct::{DestroyCommand, DestroyPlan, DestroyReport};
use lithium_core::edit::ChunkRange;
use lithium_core::place::{PlaceCommand, RemovePiece};
use lithium_core::sweep::Aabb;
use lithium_core::{
    CommandError, CommandKind, CommandOutcome, CutCommand, Edit, EditHistory, FixedEdit, World,
};
use lithium_net::Request;

/// Requests waiting for the network client (shared with it).
pub(crate) type Outbox = Rc<RefCell<VecDeque<Request>>>;

/// The player's undo history, or the way to the server (module docs).
#[derive(Debug, Default)]
pub(crate) struct Authority {
    local: EditHistory,
    remote: Option<Outbox>,
}

impl Authority {
    /// Send to `outbox` from now on (a client), or apply here (`None`).
    pub(crate) fn set_remote(&mut self, outbox: Option<Outbox>) {
        self.remote = outbox;
    }

    /// Whether changes go to a server.
    pub(crate) fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// The local undo history (its size for the overlay).
    pub(crate) fn local(&self) -> &EditHistory {
        &self.local
    }

    /// Forget the local undo history (a load, a new world).
    pub(crate) fn clear(&mut self) {
        self.local.clear();
    }

    fn send(&self, r: Request) -> bool {
        match &self.remote {
            Some(o) => {
                o.borrow_mut().push_back(r);
                true
            }
            None => false,
        }
    }

    fn send_command(&self, kind: CommandKind, undoable: bool) -> bool {
        self.send(Request::Command { kind, undoable })
    }

    /// Start a stroke (edits until [`Authority::end_stroke`] undo as one).
    pub(crate) fn begin_stroke(&mut self) {
        if !self.send(Request::StrokeBegin) {
            self.local.begin_stroke();
        }
    }

    /// End the stroke.
    pub(crate) fn end_stroke(&mut self) {
        if !self.send(Request::StrokeEnd) {
            self.local.end_stroke();
        }
    }

    /// `EditHistory::apply_fixed`; a client's edit returns `Ok(None)`
    /// (sent).
    pub(crate) fn apply_fixed(
        &mut self,
        world: &mut World,
        edit: &FixedEdit,
    ) -> Result<Option<ChunkRange>, CommandError> {
        if self.send_command(CommandKind::Edit(*edit), true) {
            return Ok(None);
        }
        self.local.apply_fixed(world, edit)
    }

    /// `EditHistory::apply`.
    pub(crate) fn apply(
        &mut self,
        world: &mut World,
        edit: &Edit,
    ) -> Result<Option<ChunkRange>, CommandError> {
        self.apply_fixed(world, &FixedEdit::from_edit(edit))
    }

    /// `EditHistory::cut`; a client's returns `Ok(None)` (the server names
    /// the object).
    pub(crate) fn cut(
        &mut self,
        world: &mut World,
        cut: &CutCommand,
    ) -> Result<Option<u64>, CommandError> {
        if self.send_command(CommandKind::Cut(*cut), true) {
            return Ok(None);
        }
        self.local.cut(world, cut)
    }

    /// A client's cut that its player holds if the pack allows
    /// (`Request::CutAndHold`, the server names the object); returns
    /// whether it was sent (only a client sends).
    pub(crate) fn send_cut_and_hold(&mut self, cut: &CutCommand) -> bool {
        self.send(Request::CutAndHold(*cut))
    }

    /// A break event: a client sends the command (the server plans it),
    /// so it is never planned here. Returns whether it was sent.
    pub(crate) fn send_destroy(&mut self, cmd: DestroyCommand) -> bool {
        self.send_command(CommandKind::Destroy(cmd), true)
    }

    /// `EditHistory::destroy` (a client sends its break events with
    /// [`Authority::send_destroy`] before planning them).
    pub(crate) fn destroy(
        &mut self,
        world: &mut World,
        plan: DestroyPlan,
    ) -> Result<DestroyReport, CommandError> {
        if self.send_command(CommandKind::Destroy(plan.command), true) {
            return Err(CommandError::Invalid("sent to the server"));
        }
        self.local.destroy(world, plan)
    }

    /// `EditHistory::place`; a client's returns an empty `Placed`.
    pub(crate) fn place(
        &mut self,
        world: &mut World,
        place: &PlaceCommand,
        movers: &[Aabb],
    ) -> Result<CommandOutcome, CommandError> {
        if self.send_command(CommandKind::Place(*place), true) {
            return Ok(CommandOutcome::Placed {
                serial: 0,
                pieces: 0,
                report: Box::default(),
            });
        }
        self.local.place(world, place, movers)
    }

    /// `EditHistory::remove_piece`; a client's returns an empty removal.
    pub(crate) fn remove_piece(
        &mut self,
        world: &mut World,
        remove: &RemovePiece,
    ) -> Result<CommandOutcome, CommandError> {
        if self.send_command(CommandKind::RemovePiece(*remove), true) {
            return Ok(CommandOutcome::PieceRemoved(Box::default()));
        }
        self.local.remove_piece(world, remove)
    }

    /// Undo the last step (a client's server-side history).
    pub(crate) fn undo(&mut self, world: &mut World) -> Result<bool, CommandError> {
        if self.send(Request::Undo) {
            return Ok(true);
        }
        self.local.undo(world)
    }

    /// Redo it.
    pub(crate) fn redo(&mut self, world: &mut World) -> Result<bool, CommandError> {
        if self.send(Request::Redo) {
            return Ok(true);
        }
        self.local.redo(world)
    }

    /// `World::issue`, not undoable; a client's returns `Ok(None)` (sent).
    pub(crate) fn issue(
        &mut self,
        world: &mut World,
        kind: CommandKind,
    ) -> Result<Option<CommandOutcome>, CommandError> {
        if self.is_remote() {
            self.send_command(kind, false);
            return Ok(None);
        }
        world.issue(kind).map(Some)
    }
}
