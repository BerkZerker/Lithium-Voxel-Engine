//! The documented command line and controls against the code: the long
//! flags each docs/CLI.md table documents must be exactly the ones the
//! command accepts, and README.md's Controls table must list the keys of
//! `controls::CONTROLS` (AGENTS.md: keep both in sync with the code).

use std::collections::BTreeSet;

use clap::CommandFactory;

use crate::Cli;

/// Long flags the command accepts that docs/CLI.md leaves out on purpose,
/// as `(command, flag)`; `lithium` is the renderer, `gen-stats` the
/// subcommand. Empty: every flag is documented.
const UNDOCUMENTED: &[(&str, &str)] = &[];

/// The heading of docs/CLI.md, above every CLI table.
const SECTION: &str = "# Command line reference";

/// The paragraph that starts the `gen-stats` table; rows above it document
/// the renderer.
const GEN_STATS_MARKER: &str = "**`lithium gen-stats`**";

/// The paragraph that starts the `gen-stages` table, after the
/// `gen-stats` one.
const GEN_STAGES_MARKER: &str = "**`lithium gen-stages`**";

/// The workspace README, or the copy `cargo package` puts in the crate.
fn readme() -> String {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir.join("../../README.md");
    let path = if workspace.is_file() {
        workspace
    } else {
        crate_dir.join("README.md")
    };
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// docs/CLI.md from the workspace; `None` in a packaged crate, which does
/// not carry the docs.
fn cli_reference() -> Option<String> {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = crate_dir.join("../../docs/CLI.md");
    path.is_file().then(|| {
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
    })
}

/// The first cell of a table row (`\|` is an escaped pipe inside a cell).
fn first_cell(row: &str) -> Option<&str> {
    let rest = row.strip_prefix('|')?;
    let mut escaped = false;
    for (i, c) in rest.char_indices() {
        match c {
            '|' if !escaped => return Some(&rest[..i]),
            _ => escaped = c == '\\',
        }
    }
    None
}

/// Long flags named in the first cell of the table rows in `text`: each
/// backticked span starting with `--` (a cell may hold several, as in
/// "`--sun AZ,EL` or `--sun X,Y,Z`").
fn documented_flags(text: &str) -> BTreeSet<String> {
    let mut flags = BTreeSet::new();
    for cell in text.lines().filter_map(first_cell) {
        for span in cell.split('`').skip(1).step_by(2) {
            if let Some(name) = span.strip_prefix("--") {
                let name: String = name
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                    .collect();
                flags.insert(name);
            }
        }
    }
    flags
}

/// Long flags `cmd` accepts, less the allow-listed ones of `name`.
fn accepted_flags(cmd: &clap::Command, name: &str) -> BTreeSet<String> {
    cmd.get_arguments()
        .filter_map(|a| a.get_long())
        .filter(|long| !UNDOCUMENTED.contains(&(name, long)))
        .map(str::to_owned)
        .collect()
}

fn assert_in_sync(name: &str, accepted: &BTreeSet<String>, documented: &BTreeSet<String>) {
    let missing: Vec<_> = accepted.difference(documented).collect();
    let stale: Vec<_> = documented.difference(accepted).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "docs/CLI.md's `{name}` tables drift from the clap definitions:\n  \
         accepted but not in docs/CLI.md: {missing:?}\n  \
         in docs/CLI.md but not accepted: {stale:?}\n\
         Document the flag in docs/CLI.md (or allow-list it in UNDOCUMENTED with a reason)."
    );
}

#[test]
fn cli_reference_tables_match_clap() {
    let Some(reference) = cli_reference() else {
        return;
    };
    let start = reference
        .find(SECTION)
        .unwrap_or_else(|| panic!("docs/CLI.md has no {SECTION:?} heading"));
    let section = &reference[start + SECTION.len()..];
    let section = &section[..section.find("\n## ").unwrap_or(section.len())];
    let split = section
        .find(GEN_STATS_MARKER)
        .unwrap_or_else(|| panic!("docs/CLI.md has no {GEN_STATS_MARKER:?} table"));
    let (render_text, rest) = section.split_at(split);
    let split = rest
        .find(GEN_STAGES_MARKER)
        .unwrap_or_else(|| panic!("docs/CLI.md has no {GEN_STAGES_MARKER:?} table"));
    let (gen_stats_text, gen_stages_text) = rest.split_at(split);

    let cli = Cli::command();
    assert_in_sync(
        "lithium",
        &accepted_flags(&cli, "lithium"),
        &documented_flags(render_text),
    );
    let gen_stats = cli
        .find_subcommand("gen-stats")
        .expect("the gen-stats subcommand exists");
    assert_in_sync(
        "gen-stats",
        &accepted_flags(gen_stats, "gen-stats"),
        &documented_flags(gen_stats_text),
    );
    let gen_stages = cli
        .find_subcommand("gen-stages")
        .expect("the gen-stages subcommand exists");
    assert_in_sync(
        "gen-stages",
        &accepted_flags(gen_stages, "gen-stages"),
        &documented_flags(gen_stages_text),
    );
}

#[test]
fn table_parsing() {
    let text = "| Flag | Default |\n|---|---|\n\
                | `--a-b N` | 1 |\n\
                | `--c on\\|off` or `--d X` | `--not-a-flag` |\n\
                prose `--e` outside a table\n";
    let got: Vec<_> = documented_flags(text).into_iter().collect();
    assert_eq!(got, ["a-b", "c", "d"]);
}

/// The README's "Controls" table lists the keys of `controls::CONTROLS`
/// (the F1 overlay's Controls pane) in the same order.
#[test]
fn readme_controls_match_the_controls_pane() {
    let readme = readme();
    let start = readme
        .find("## Controls")
        .expect("README.md has a Controls section");
    let section = &readme[start..];
    let section = &section[..section[3..].find("\n## ").map_or(section.len(), |e| e + 3)];
    let keys: Vec<&str> = section
        .lines()
        .skip_while(|l| !l.starts_with("|---"))
        .skip(1)
        .filter_map(first_cell)
        .map(str::trim)
        .collect();
    let pane: Vec<&str> = crate::controls::CONTROLS.iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, pane, "README Controls and controls.rs differ");
}
