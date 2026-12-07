# Security policy

## Reporting a vulnerability

Report security problems privately through GitHub's
[private vulnerability report form](https://github.com/BerkZerker/Lithium-Voxel-Engine/security/advisories/new).
Do not open a public issue for them.

Include what you found, the affected version or commit, and the steps or a
file that reproduces it. Please allow time for a fix before disclosing it
publicly.

## Scope

Lithium is pre-1.0. Fixes go to `main` and the latest release only.

The areas where untrusted input reaches the engine, and where reports are
most useful:

- **Networking** (`lithium-net`, `lithium-server`): packets from peers,
  invite and connect-token handling, the unsecured transport.
- **Save files** (`lithium-core` save format): loading a save someone else
  made.
- **Content packs** (`lithium-content`): loading a pack someone else made,
  including its TOML files, fonts and audio samples.

Crashes from malformed input in these areas count as security issues.
A GPU driver crash or hang caused by an ordinary world is a bug; report it
as an issue.
