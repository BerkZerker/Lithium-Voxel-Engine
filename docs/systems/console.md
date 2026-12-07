# Console commands

## What it is

A **console command** is a line such as `/time set noon` or
`/fill ~ ~ ~ ~4 ~2 ~4 stone`: a name, then arguments. The engine owns
the registry, the parser and the completion (`lithium_core::console`);
a client (the reference client, a game's own) owns the input line, the
output log and the context the handlers act on.

Console commands are not world commands. A handler that changes the
world issues a `CommandKind` through `World::issue`, so
the change is logged, recorded and replayed as integers, exactly like a
key press or a brush stroke; the typed line is never recorded. A replay
of a session in which the player typed `/time set night` replays the
`SetTime` the handler issued, without a console
(`console_commands_record_and_replay`).

## The registry

`Console<C>` (`console/mod.rs`) is a registry of commands over a
context type `C`, the client state handlers get `&mut C` of. Each
command is a `CommandSpec`: a name (lower-case letters, digits, `_`,
`-`, `.`, `:`; a game prefixes its own, `mygame:beacon`), one line of
help, and one or more **forms**, each a list of typed `Arg`s:

| `ArgKind` | Accepts | Tab offers |
|---|---|---|
| `Literal(word)` | exactly the word (a sub-command, `set` in `/time set`) | the word |
| `Int { min, max }` | a whole number in range | - |
| `Float { min, max }` | a finite number in range | - |
| `Bool` | `true`/`false`, `on`/`off`, `yes`/`no` | `true`, `false` |
| `Word` | one word; a double-quoted run is one word | - |
| `Text` | the rest of the line as typed (last argument only) | - |
| `Choice(options)` | one of the options | the options |
| `Coords` | three numbers in metres, each absolute or `~`-relative (`~`, `~2`, `~-0.5`) to the issuer's feet | `~` |

Trailing arguments may be optional. The forms are tried in order and the
first that matches is the call (`Args::form`); the handler reads its
arguments by name (`Args::int`, `float`, `str`, `bool`, `coords`, `has`)
and returns the text to show or why it refused. Registration refuses a
duplicate or malformed name, a required argument after an optional one,
a text argument that is not last and an empty choice.

`Console::prepare(line)` parses a line (the `/` is optional) into a
`Prepared` call, which runs on a context without borrowing the registry
(so the registry can live inside the context); `Console::run` does both.
A line that does not parse is a `ConsoleError`: empty, an unclosed quote,
an unknown name (with the closest registered name when one is close:
"unknown command /tme (did you mean /time?)"), or the arguments fitting
no form, which names what was wrong in the form that got furthest and
lists every usage line ("<count> must be 1 to 64, not 65; usage: ...").
`/help` is built in: the commands with their help, or one command's
usage lines.

**Completion** (`Console::complete`) looks at the end of the line: the
first word completes to command names; later words to what the forms
whose earlier words fit accept there (literals, choices, booleans, `~`
inside coordinates); `/help`'s word to command names. It returns where
the word starts and the sorted candidates, and `Completion::common_prefix`
is what one Tab press fills in. `Console::hint` gives the typed
command's usage lines for a hint under the input.

**Adopting** (`Console::adopt`) moves the commands of a `Console<D>`
into a `Console<C>` through a projection `fn(&mut C) -> &mut D`: the
world built-ins are written once over `dyn ConsoleWorld` and adopted by
any client whose context can lend one.

## The world built-ins

`register_world_commands` (`console/world.rs`) registers, for any
context implementing `ConsoleWorld` (the world, the issuer's feet for
`~`, and where `/time stop` keeps the day length `/time start` restores):

| Command | World command | Notes |
|---|---|---|
| `/time set <sunrise\|day\|noon\|sunset\|night\|midnight>` | `SetTime` | 06:00, 07:00, 12:00, 18:00, 21:00, 00:00 (night is full dark under the default sun) |
| `/time set <hour>` | `SetTime` | hours 0 to 24 |
| `/time add <hours>` | `SetTime` | -240 to 240, wraps at 24 |
| `/time stop`, `/time start` | `SetDayLength` | stop keeps the running length for start |
| `/time query` | - | the hour and the day length |
| `/weather storm [seconds] [ramp]` | `SetWeather` | a storm at the pack's strength for `seconds` (1 to 3600; default the pack's `storm_s`), the wind turning over `ramp` seconds (default a quarter of `storm_s`, at most half of `seconds`); refused if the pack has no storms ([wind.md](wind.md)) |
| `/weather clear [seconds] [ramp]` | `SetWeather` | no storm for `seconds` (a scheduled one included), the same defaults |
| `/weather`, `/weather query` | - | the wind of the moment and what blows it (a storm by command or schedule and how long it has left, or when the next is due) |
| `/fill <from> <to> <material> [replace\|keep]` | `Edit` (a box) | the box between the corners (metres, `~` relative); `air` clears; `replace` (default) overwrites, `keep` fills only air, liquid and ground cover (matching brush fill); at most `MAX_FILL_M3` (4096 m³); refused whole on unloaded terrain |

A `/fill` is not on the undo history: it is a console write, not a
brush stroke.

## The reference client

**The console** (`lithium-app/src/console/`, `app/console.rs`) opens
with the `console` action, `/` or T by default (`actions.rs`), not over
a menu. It is a chat-style line bottom left above
the hotbar in the pack's theme (`ui.toml`: the HUD strip and text, the
accent for the `/` prompt, the error colour for refusals): the input,
the usage lines of the command being typed, the Tab candidates, and the
output log (the line as typed, then its output or error). While it is
open the mouse is free and every key is the console's: Enter runs the
line and closes, Esc closes, Tab completes (one candidate replaces the
word and adds a space; several fill in their common prefix and are
listed, and a second Tab takes the first), Up and Down walk the history
(64 lines, repeats kept once) back to what was typed. The world keeps
running while the console is open. Closed, the last eight log
lines stay for ten seconds and fade; the log keeps 64 lines.

**Its commands** are a `Console<dyn Host>` (`console/mod.rs`): `Host`
is the client as the commands see it (the scene, the player, walking or
flying, the hotbar, the save slots), implemented by the app and by
offscreen runs (`OffscreenHost`). Beside the adopted `/time`,
`/weather` and `/fill` (and a game's commands, `Game::console`):

| Command | What it does | Reaches the world as |
|---|---|---|
| `/tp <x y z>` | the player's feet to the point (`~` is where you stand); without a player the camera | `lithium.teleport_entity` ([characters.md](characters.md#5-commands-determinism-and-recording)) |
| `/fly`, `/walk` | flying or walking, as pressing F | the player's next `lithium.player_input` |
| `/give <item>` | the pack's item (`items.toml`, tab completes) on the hotbar: the slot already holding it, else the first empty one, else the selected one; selected and kept in `hud.toml` | - (client state) |
| `/seed` | the world's seed (and "random this session") | - |
| `/save [name]` | the world to the current slot or to slot `name` (quotes for spaces), which becomes current | - (a save is a snapshot, not a change) |
| `/load <name>` | the world from slot `name` (refused while `--record` records) | - |
| `/host [port]` | host this world on a UDP port (7700) | - (the world becomes the server's; [networking.md](networking.md) §3) |
| `/join <address>` | join the game at `host` or `host:port` | - (the world is replaced by the server's) |
| `/leave` | leave the game or stop hosting; single player again | - |
| `/players` | who is in the game, with round trip times | - |
| `/invite [hours]` | a secure host (`--public-address`): write an invite file for one player, valid 24 h by default (at most 720) | - ([networking.md](networking.md) §4) |

Joined to a server, `/time`, `/fill`, `/tp`, `/save` and `/load` are
refused: they run on the server, in the host's console.

`/give` takes no count: the inventory is creative (every item, no
stacks). **`--command LINE`** (repeatable) runs lines at start: in the
window once the view has streamed in (at most 20 s later), offscreen
after streaming and the demos and before rendering, where a failing
line stops the run. `--replay` refuses it: a replay applies only the
recorded commands. Results go to the log (`log::info!`) and, in the
window, to the console's log.

## Extending

A game registers its commands in a `Console` over its own context
(`register`), adopts the world built-ins, and runs lines from wherever
it takes them. A command that changes world state issues a world
command (built-in kind or a `CommandHandler` custom command), never a
direct write, so it records and replays.
See [extending.md](extending.md#console-commands).

## Rejected

- **Recording the typed line.** The world commands a handler issues are
  what changes the world; a recorded line would need the console, its
  registrations and the issuer's position at replay, and a line that
  refers to `~` means something else on another machine.
- **Commands as `CommandHandler`s.** The custom command registry is for
  world changes with integer payloads; a console command also reads and
  changes client state (the hotbar, the save slot) and may issue several
  world commands or none.
- **Target selectors (`@p`, `@e`) and `^` local coordinates.** Not
  provided: a command acts on the one local player.
