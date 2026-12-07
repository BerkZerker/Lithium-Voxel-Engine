//! The reference client's own console commands: `/tp`, `/fly`, `/walk`,
//! `/give`, `/seed`, `/save` and `/load` (the engine's `/time` and
//! `/fill` and a game's are adopted beside them, `super::registry`).
//! `/tp` is the `lithium.teleport_entity` command, `/fly` and `/walk`
//! reach the world as the player's next input command; the hotbar and
//! the save slot are client state.

use lithium_content::ItemRegistry;
use lithium_core::console::{Arg, Args, CommandSpec, Console, RegisterError};

use super::{Dyn, Host, NetRequest};

/// Register the client's commands in `c`; `/give` offers `items`.
pub(super) fn register(
    c: &mut Console<dyn Host>,
    items: &ItemRegistry,
) -> Result<(), RegisterError> {
    let tp = CommandSpec::new(
        "tp",
        "teleport to a point in metres (~ is where you stand: /tp ~ ~20 ~)",
    )
    .form(vec![Arg::coords("to")]);
    c.register(tp, teleport)?;
    c.register(
        CommandSpec::new("fly", "fly (F switches too)"),
        |h: &mut Dyn, _: &Args| set_walking(h, false),
    )?;
    c.register(
        CommandSpec::new("walk", "walk (F switches too)"),
        |h: &mut Dyn, _: &Args| set_walking(h, true),
    )?;
    let names: Vec<&str> = items.items().iter().map(|i| i.name.as_str()).collect();
    let give = CommandSpec::new("give", "put an item on the hotbar and hold it")
        .form(vec![Arg::choice("item", &names)]);
    c.register(give, |h: &mut Dyn, a: &Args| {
        let name = a.str("item").ok_or("which item?")?;
        let index = h
            .scene()
            .pack
            .items
            .index_of(name)
            .ok_or_else(|| format!("unknown item `{name}`"))?;
        h.give(index)
    })?;
    c.register(
        CommandSpec::new("seed", "the world's seed (New world takes it)"),
        |h: &mut Dyn, _: &Args| {
            let s = h.scene();
            Ok(if s.seed_note.is_empty() {
                format!("seed {}", s.seed)
            } else {
                format!("seed {} ({})", s.seed, s.seed_note)
            })
        },
    )?;
    let save = CommandSpec::new(
        "save",
        "save the world to the current slot, or to a named one (quotes for spaces)",
    )
    .form(vec![Arg::word("name").optional()]);
    c.register(save, |h: &mut Dyn, a: &Args| {
        let path = match a.str("name") {
            Some(n) => slot(h, n)?,
            None => h.save_path(),
        };
        h.save_to(path)
    })?;
    let host = CommandSpec::new(
        "host",
        "host a game others join (UDP port, 7700 by default)",
    )
    .form(vec![Arg::word("port").optional()]);
    c.register(host, |h: &mut Dyn, a: &Args| {
        let port = match a.str("port") {
            Some(p) => p.parse().map_err(|_| format!("`{p}` is not a port"))?,
            None => lithium_net::DEFAULT_PORT,
        };
        h.network(NetRequest::Host(port))
    })?;
    let join = CommandSpec::new("join", "join the game at an address (host or host:port)")
        .form(vec![Arg::word("address")]);
    c.register(join, |h: &mut Dyn, a: &Args| {
        let addr = a.str("address").ok_or("which address?")?;
        h.network(NetRequest::Join(addr.to_string()))
    })?;
    c.register(
        CommandSpec::new("leave", "stop hosting, or leave the game you joined"),
        |h: &mut Dyn, _: &Args| h.network(NetRequest::Leave),
    )?;
    c.register(
        CommandSpec::new("players", "who is in the game"),
        |h: &mut Dyn, _: &Args| h.network(NetRequest::Players),
    )?;
    let invite = CommandSpec::new(
        "invite",
        "write an invite to this secure game (hosted with --public-address), valid for hours (24)",
    )
    .form(vec![Arg::float("hours", 0.01, 720.0).optional()]);
    c.register(invite, |h: &mut Dyn, a: &Args| {
        h.network(NetRequest::Invite(a.float("hours").unwrap_or(24.0)))
    })?;
    let load = CommandSpec::new("load", "replace the world with a save slot")
        .form(vec![Arg::word("name")]);
    c.register(load, |h: &mut Dyn, a: &Args| {
        let path = slot(h, a.str("name").ok_or("which slot?")?)?;
        if !path.exists() {
            return Err(format!("no save slot {}", path.display()));
        }
        h.load_from(path)
    })?;
    Ok(())
}

/// The file of slot `name` in the saves directory.
fn slot(h: &dyn Host, name: &str) -> Result<std::path::PathBuf, String> {
    let list = crate::menu::saves::SaveList {
        dir: h.saves_dir(),
        ..Default::default()
    };
    list.path_for(name)
        .ok_or_else(|| format!("`{name}` is not a slot name (letters, digits, spaces, - and _)"))
}

/// `/tp`: the player's feet to the point (a teleport command), or the
/// camera without a player.
fn teleport(h: &mut Dyn, a: &Args) -> Result<String, String> {
    let to = a.coords("to").ok_or("where to?")?.resolve(h.origin());
    if !lithium_core::coords::inside_world(to) {
        return Err("that point lies past the world's edge".into());
    }
    let id = h.player();
    let scene = h.scene();
    match id {
        Some(id) => crate::player::issue_entity(
            scene,
            lithium_entity::command::TELEPORT_ENTITY,
            lithium_entity::command::teleport_payload(id, to),
        )
        .map_err(|e| e.to_string())?,
        None => scene.camera.position = to,
    }
    Ok(format!("teleported to {:.2} {:.2} {:.2}", to.x, to.y, to.z))
}

/// `/fly` and `/walk`.
fn set_walking(h: &mut Dyn, walking: bool) -> Result<String, String> {
    let w = h.walking().ok_or("there is no player to move")?;
    *w = walking;
    Ok(if walking { "walking" } else { "flying" }.into())
}
