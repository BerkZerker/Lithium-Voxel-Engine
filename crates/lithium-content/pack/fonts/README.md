# The default pack's fonts

Both are under the SIL Open Font License 1.1 (the licence texts are
beside them) and come unmodified from the Google Fonts repository
(`ofl/<family>/`).

| File | Family | Used for | Authors |
|---|---|---|---|
| `Silkscreen-Bold.ttf` | Silkscreen | the title screen's game name (`ui.toml` `logo_font`) | The Silkscreen Project Authors (Jason Kottke) |
| `ChakraPetch-Medium.ttf` | Chakra Petch | the menus, the HUD and the console (`ui.toml` `font`) | The Chakra Petch Project Authors (Cadson Demak) |

`lithium-content`'s build embeds every `.ttf` and `.otf` under `fonts/`
of the built-in pack, so the default binary has them without the pack
directory.
