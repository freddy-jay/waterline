//! waterline: which screens a change reaches, before you make it.

mod actions;
mod ahead;
mod architecture;
mod base;
mod branches;
mod built;
mod cache;
mod callers;
mod changes;
mod compare;
mod compiler;
mod comment_lines;
mod config;
mod conflicts;
mod contexts;
mod data_view;
mod default_branch;
mod deletions;
mod device_storage;
mod diff;
mod end_to_end;
mod entries;
mod erased;
mod graph;
mod guards;
mod hook;
mod html;
mod init;
mod lookalikes;
mod members;
mod moved;
mod parse;
mod passed;
mod plan;
mod play;
mod passed_text;
mod persisted;
mod playwright;
mod private;
mod props;
mod query_cache;
mod reads_source;
mod recent;
mod refresh;
mod report;
mod resolve;
mod review;
mod route_params;
mod routes;
mod rust;
mod same_code;
mod scenarios;
mod scope;
mod shared;
mod stacked;
mod states;
mod stored;
mod store_fills;
mod surfaces;
mod system;
mod test_plan;
mod test_setup;
mod test_reach;
mod texts;
mod top_level;
mod translations;
mod unchanged;
mod values;
mod versions;
mod watch;
mod whole;

use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use waterline_core::{Engine, INIT};

use crate::config::Config;
use crate::default_branch::Ask;
use crate::report::{Changed, Report, Skipped};

#[derive(Parser, Debug)]
#[command(
    name = "waterline",
    version,
    about = "Which screens a change reaches, and how. For React and React Native apps."
)]
#[command(args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Files or `file:symbol` (one top-level declaration) to check.
    targets: Vec<String>,
    /// Check the declarations changed since <BASE> (default: the repo's default branch), worktree included.
    #[arg(long, value_name = "BASE", num_args = 0..=1, default_missing_value = "")]
    diff: Option<String>,
    /// Show what one screen is built from and which screens open it. With --diff: only what changed behind it since
    /// BASE, the database included, each with its commits, or that nothing did.
    #[arg(long, value_name = "URL")]
    screen: Option<String>,
    /// List the popups and cards that are not routes (sheets, menus, modals, alerts, toasts, notices), each with the
    /// screens that show it. Rules in `[surfaces]` of waterline.toml. Works with --json.
    #[arg(long, conflicts_with_all = ["review", "compact", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture"])]
    surfaces: bool,
    /// One popup or card by its id (`sheet:FinishSheet`, `alert:Workout/Finish this workout?`): where it is defined
    /// and each screen that shows it, with the chain why. With --diff: only what changed behind it. Works with --json.
    #[arg(long, value_name = "ID", conflicts_with_all = ["review", "compact", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture", "surfaces"])]
    surface: Option<String>,
    /// With --screen or --surface: the words it shows instead, each with its key and value, the control or element, and
    /// file:line, under the popup that shows it. Reads the dictionaries and functions of `[translations]`. Works with --json.
    /// With --all: also those in code that only runs behind it, not known to show there.
    #[arg(long)]
    texts: bool,
    /// Check the main flows written in a journeys file (default `waterline.journeys.json`): each step must name a
    /// screen or popup, and an edge must lead to it from the step before. Exits 2 when one breaks. Works with --json.
    #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = surfaces::journeys::DEFAULT_FILE,
        conflicts_with_all = ["review", "compact", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture", "surfaces", "surface"])]
    journeys: Option<std::path::PathBuf>,
    /// Check a list that should be complete (drawings, manual test cases, help pages) against the app: which screens
    /// and popups the FILE neither covers nor skips, each with what opens it. With --diff: only the screens and popups
    /// that changed since BASE, and which entries to do again. Works with --json and --all.
    #[arg(long, value_name = "FILE",
        conflicts_with_all = ["review", "compact", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture", "surfaces", "surface", "journeys"])]
    covers: Option<PathBuf>,
    /// One piece of data and everything around it: who saves a table, a store or a key of the query cache, which control
    /// starts that save, and which screens show it. NAME: `orders`, `db:orders`, `useCart`, `FILE:useCart`, or a key as
    /// `--data` prints it; or a field of `[[private]]` in waterline.toml, to see where it leaves the device. Without a name: everything the app keeps, with how many save and read it. Works with --json and --all.
    #[arg(long, value_name = "NAME", num_args = 0..=1, default_missing_value = "",
        conflicts_with_all = ["targets", "diff", "review", "compact", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture", "surfaces", "surface", "journeys", "covers", "tests", "lookalikes", "impact", "scenarios", "test_plan", "fail_over"])]
    data: Option<String>,
    /// With --covers: exit with code 2 when a screen or popup is in neither list, or an entry names nothing. With
    /// --diff too: only when a changed one is in neither list.
    #[arg(long, requires = "covers")]
    fail_uncovered: bool,
    /// List the files (or declarations, with --by-declaration) the most screens draw from.
    #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "25")]
    top: Option<usize>,
    /// With --top: count declarations instead of files.
    #[arg(long)]
    by_declaration: bool,
    /// Print JSON instead of text (see README for the format).
    #[arg(long, global = true)]
    json: bool,
    /// Print a three-line summary for agents and hooks; nothing when no screen is reached.
    #[arg(long, conflicts_with = "json")]
    brief: bool,
    /// One compact report for review: per changed declaration, its reach and one chain that shows why; then the
    /// a small set of screens to open that cover every change. Works with --json.
    #[arg(long, conflicts_with_all = ["brief", "html", "screen", "top", "doctor"])]
    review: bool,
    /// With --review: compare two targets (files or file:symbol) by the screens that draw both and those that draw
    /// only one, over the whole graph and per platform. Asked before an edit; hooks never run it.
    #[arg(long, requires = "review", conflicts_with_all = ["diff", "compact", "tests"])]
    compare: bool,
    /// With --json: minified, no chains: per change its reach, the screens to check per platform, what is not
    /// covered, and ids (`file:name`) that `waterline <id>` takes to show the chains. For --review, --diff or files.
    /// With --impact: what the change reaches and uses directly, the tests to run, and a count for each part left out.
    #[arg(long, requires = "json", conflicts_with_all = ["brief", "html", "screen", "top", "doctor", "fail_over", "all"])]
    compact: bool,
    /// Compare change sets (one per agent): every git worktree with changes against the base (--diff BASE, default
    /// the repo's default branch), plus each --set. Lists where one set's change reaches another's, and an order.
    #[arg(long, conflicts_with_all = ["review", "compact", "html", "screen", "top", "doctor", "fail_over"])]
    conflicts: bool,
    /// One target of a planned change set, NAME=FILE[:SYMBOL]. Repeat it; the same NAME adds a target. Alone: how many
    /// screens each set draws on, its widest target, and the screens one target alone brings. Works with --json and
    /// --all. With --conflicts: compare the sets.
    #[arg(long = "set", value_name = "NAME=TARGET", conflicts_with_all = ["targets", "review", "compact", "html", "screen", "top", "doctor", "architecture", "tests", "lookalikes", "impact", "scenarios", "test_plan", "surfaces", "surface", "journeys", "covers", "built", "fail_over"])]
    sets: Vec<String>,
    /// Planned change sets kept in a file, `{ "NAME": ["FILE[:SYMBOL]", ...] }`: the same as a --set for each target.
    #[arg(long = "sets", value_name = "FILE", conflicts_with_all = ["targets", "review", "compact", "html", "screen", "top", "doctor", "architecture", "tests", "lookalikes", "impact", "scenarios", "test_plan", "surfaces", "surface", "journeys", "covers", "built", "fail_over"])]
    sets_file: Option<PathBuf>,
    /// With --conflicts: compare this worktree (a path or its branch). Repeat it.
    #[arg(long = "worktree", value_name = "PATH_OR_BRANCH", requires = "conflicts")]
    worktrees: Vec<String>,
    /// With --conflicts: compare this branch or commit, which needs no checkout. Repeat it, or separate names by commas.
    #[arg(long = "branch", value_name = "NAMES", value_delimiter = ',', requires = "conflicts")]
    branches: Vec<String>,
    /// With --conflicts: compare every registered worktree that has changes. Builds one graph each.
    #[arg(long, requires = "conflicts", conflicts_with = "worktrees")]
    all_worktrees: bool,
    /// With --conflicts: compare this worktree with the others active in --since (24h when not given), and only
    /// pairs with this worktree, not every pair.
    #[arg(long, requires = "conflicts", conflicts_with = "worktrees")]
    mine: bool,
    /// With --conflicts: compare only one planned change (the NAME of a --set) with the others, before its first
    /// edit. Alone, against every other worktree active in --since (24h when not given); this worktree is left out.
    #[arg(long, value_name = "NAME", requires = "conflicts", conflicts_with = "mine")]
    focus: Option<String>,
    /// With --conflicts: compare the open pull requests of this repo on GitHub, or only the ones named (--prs 12,15).
    /// Uses the network: lists them with `gh` or `curl`, and fetches their commits with git. Adds to the worktrees and
    /// sets picked; with --mine or --focus, only pairs with this worktree or plan are compared.
    #[arg(long, value_name = "NUMBERS", num_args = 0..=1, value_delimiter = ',', requires = "conflicts")]
    prs: Option<Vec<u64>>,
    /// With --conflicts: worktrees with git activity in this span (24h, 7d). Nothing picked: the list shown (24h when
    /// not given). With --all-worktrees: only those. With --prs: only pull requests updated in it.
    #[arg(long, value_name = "SPAN", value_parser = conflicts::parse_since, requires = "conflicts")]
    since: Option<u64>,
    /// With --conflicts: exit with code 2 on a conflict: `same` fails on a shared declaration, `builds-on` also on a
    /// builds-on that sets an order. A worktree that could not be read fails both.
    #[arg(long, value_enum, value_name = "LEVEL", requires = "conflicts")]
    fail_on: Option<conflicts::Level>,
    /// Write the interactive HTML map to this file.
    #[arg(long, value_name = "FILE")]
    html: Option<PathBuf>,
    /// Exit with code 2 when the change draws on more than N screens (a CI gate).
    #[arg(long, value_name = "N")]
    fail_over: Option<usize>,
    /// Check the setup: detected config, unresolved imports, files that failed to parse, hub suggestions.
    #[arg(long)]
    doctor: bool,
    /// List every screen in the data and types tiers, not only their count.
    /// With --review: every row of "What could change", with its chain.
    /// With --conflicts: every finding of a long list.
    #[arg(long)]
    all: bool,
    /// Report the graph through the feature map in `[features]`: dependencies between features, the ones the map
    /// does not allow, imports that go around a feature's entry files, unowned files and runtime import cycles. Report only. With --all: every edge and file.
    /// With --diff [BASE]: list only what is new against the base's merge base (the rest is counted).
    #[arg(long, conflicts_with_all = ["review", "compact", "brief", "html", "screen", "top", "doctor", "fail_over"])]
    architecture: bool,
    /// With --architecture: only the files below this directory and what connects them. Imports that cross the limit
    /// are counted.
    #[arg(long, value_name = "DIR", requires = "architecture")]
    within: Option<String>,
    /// List the test files that run the change, in three groups (direct, through other code, mocked), with a command
    /// that runs them. With files, --diff or --review; alone, it checks the branch as --diff does. Works with --json.
    #[arg(long, conflicts_with_all = ["brief", "html", "screen", "top", "doctor", "conflicts", "architecture"])]
    tests: bool,
    /// List components that may be their own version of a changed component: a name that ends in its name, and no
    /// use of it. Each with the reason, file:line and the screens it draws on. Works with files, --diff, --review,
    /// --tests and --json.
    #[arg(long, conflicts_with_all = ["brief", "html", "screen", "top", "doctor", "conflicts", "architecture"])]
    lookalikes: bool,
    /// For any change (files, file:symbol, db:NAME for a database function, table, column or job, entry:NAME for an
    /// endpoint, webhook or worker, or --diff): what could break, who would notice, how to verify it, and what it
    /// depends on, each marked confirmed, inferred or unknown. Reads the database and entry points in `[system]` of
    /// waterline.toml, or finds them itself when there is none (Supabase, Cloudflare Workers, Netlify). Works with --json and --all.
    #[arg(long, conflicts_with_all = ["review", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture", "tests", "lookalikes", "compare"])]
    impact: bool,
    /// Plan how to check a change: a short list of visits, each a screen, a window width where its layout switches, a
    /// language, a role, a state and extreme values to type, with the source line behind each. Starts nothing. With
    /// files, --diff, or alone (the branch). Set what the source cannot say in `[verify]`. Works with --json.
    #[arg(long, conflicts_with_all = ["review", "compact", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture", "tests", "lookalikes", "compare", "impact"])]
    scenarios: bool,
    /// What a test author needs to know about a change, by test level: the paths through each changed declaration and
    /// the lowest level that can take them, the test cases that use it now, where it meets shared state, a server or
    /// the database and whether a test runs that for real or mocks it, and the screens and specs. Evidence only: it
    /// writes no cases and no expected results. With files, file:symbol, --diff, or alone (the branch). Works with
    /// --json and --all.
    #[arg(long, conflicts_with_all = ["review", "compact", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture", "tests", "lookalikes", "compare", "impact", "scenarios", "surfaces", "surface", "journeys", "covers", "fail_over"])]
    test_plan: bool,
    /// With --test-plan: say which paths the tests took, from a coverage report: `coverage-final.json`, which Jest
    /// writes and Vitest with `--coverage.reporter=json`. Repeat it for several packages. A file changed after the
    /// report is not marked.
    #[arg(long, value_name = "FILE", requires = "test_plan")]
    coverage: Vec<PathBuf>,
    /// With --scenarios: check the change on this screen, not on the smallest set that shows it.
    #[arg(long, value_name = "URL", requires = "scenarios")]
    on: Option<String>,
    /// With --scenarios: write the web visits as a Playwright spec with layout checks to this directory. Runs nothing.
    #[arg(long, value_name = "DIR", requires = "scenarios")]
    playwright: Option<PathBuf>,
    /// With --scenarios: write the phone and tablet visits as Maestro flows to this directory. Runs nothing.
    #[arg(long, value_name = "DIR", requires = "scenarios")]
    maestro: Option<PathBuf>,
    /// Compare two folders a build of the site wrote, OLD and NEW: the pages whose text, title, address, images or markup
    /// changed, the same change on many pages once, a few pages to open that show them all, and the changed files the
    /// pages name. Reads only the folders: any site generator, no config. Works with --json and --all.
    #[arg(long, value_names = ["OLD", "NEW"], num_args = 2, conflicts_with_all = ["targets", "diff", "review", "compact", "brief", "html", "screen", "top", "doctor", "conflicts", "architecture", "tests", "lookalikes", "impact", "scenarios", "surfaces", "surface", "journeys", "covers", "fail_over"])]
    built: Option<Vec<PathBuf>>,
    /// The repo root (default: the git root of the current directory).
    #[arg(long, value_name = "DIR", global = true)]
    repo: Option<PathBuf>,
    /// Config file (default: waterline.toml at the repo root).
    #[arg(long, value_name = "FILE", global = true)]
    config: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Set waterline up in this repo in one step, for a person or an agent: write waterline.toml when there is none
    /// (detected settings, and the state directories as hubs), check the setup, and add the agent hook. Never asks;
    /// safe to run again. With --json, prints what it did. Fails, without adding the hook, when no screen is found.
    Init {
        /// Do not add the agent hook.
        #[arg(long)]
        no_hook: bool,
    },
    /// The base this worktree's branch is checked against (the hook, --brief, --review and --diff with no value):
    /// the repo's default branch, or a parent branch set here for a branch built on another one. With no REF, shows
    /// it. Kept per worktree, outside the repo's files.
    Base {
        /// The branch or commit to check this worktree against, e.g. `feature/cards`.
        #[arg(value_name = "REF")]
        rev: Option<String>,
        /// Go back to the repo's default branch.
        #[arg(long, conflicts_with = "rev")]
        clear: bool,
    },
    /// Run every Rust test once, each alone, in a copy of the last commit, and keep which functions each one ran.
    /// `--review` then lists the tests that ran the change, and reads the source only for what has changed since.
    /// Kept outside the repo's files; the build is kept in the target directory, under `waterline`. Works with --json.
    Record {
        /// How many tests run at the same time (default: one per core).
        #[arg(long, value_name = "N")]
        jobs: Option<usize>,
        /// Stop a test after this many seconds. It is then not in the record.
        #[arg(long, value_name = "SECONDS", default_value_t = 120)]
        limit: u64,
        /// More arguments for `cargo test`: `waterline record -- --features export`.
        #[arg(last = true, value_name = "CARGO_ARGS")]
        cargo: Vec<String>,
    },
    /// Run a command and list what it did for nothing, with the code behind it: the same read sent again, one request for
    /// each item of a list, and React components drawn again that show the same. Times taps in the pages Playwright opens. Tests, a server, a script: whatever
    /// starts Node. Changes no file, and exits as the command does. Works with --json.
    Watch {
        /// List everything found, not only the first ten of each kind.
        #[arg(long)]
        all: bool,
        /// Run the command this many times. The counts of the same app differ from run to run, so compare several.
        #[arg(long, value_name = "N", default_value_t = 1, value_parser = clap::value_parser!(u16).range(1..=100))]
        times: u16,
        /// Write the counts of these runs to a file, for --against.
        #[arg(long, value_name = "FILE")]
        save: Option<PathBuf>,
        /// List only what got worse since the runs in this file, beyond what differs from run to run.
        #[arg(long, value_name = "FILE")]
        against: Option<PathBuf>,
        /// With --against: the revision the change is on, to mark what the change does not reach. Without it that is the
        /// commit that ran before, so name it when two builds made earlier are compared.
        #[arg(long, value_name = "REV", requires = "against")]
        since: Option<String>,
        /// The command: `waterline watch -- npm test`.
        #[arg(last = true, required = true, value_name = "COMMAND")]
        command: Vec<String>,
    },
    /// List the components and hooks that React Compiler skips, with the line and the reason, those that the most screens
    /// use first. Runs the project's own babel-plugin-react-compiler in Node, over the whole app. Works with --json.
    Compiler {
        /// List them all, not only the first twenty.
        #[arg(long)]
        all: bool,
        /// Only what this screen is built from, its own parts first: `--screen /orders`. Faster than the whole app.
        #[arg(long, value_name = "URL")]
        screen: Option<String>,
    },
    /// Runs one test program for `record`: cargo starts it.
    #[command(hide = true)]
    RecordOne {
        done: PathBuf,
        jobs: usize,
        limit: u64,
        exe: PathBuf,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        rest: Vec<String>,
    },
    /// Runs cargo for `record`, and stops it when `record` is stopped.
    #[command(hide = true)]
    RecordGuard {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// The quiet agent hook, for Claude Code and Codex: `install` adds it to .claude/settings.local.json and
    /// .codex/hooks.json, `uninstall` removes it. `start`, `edit`, `commit` and `stop` are what the hook runs (`warm`
    /// is started by them); they never block and print nothing unless there is something to say.
    Hook {
        #[arg(value_enum)]
        action: HookAction,
        /// With install or uninstall: the user's settings (~/.claude/settings.json, ~/.codex/hooks.json), so the
        /// hook runs in every worktree of this repo, and only there.
        #[arg(long)]
        global: bool,
        /// Run only in a repo whose git common directory is this one (set by `install --global`).
        #[arg(long, hide = true)]
        within: Option<PathBuf>,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq)]
pub enum HookAction {
    Install,
    Uninstall,
    Start,
    Warm,
    Edit,
    Commit,
    Stop,
}

/// Reading an app makes millions of small strings on every core. The allocator of the static Linux builds (musl) puts one
/// lock around all of them, which made those builds several times slower than the others.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    // `waterline ... | head` closes stdout early: `println!` would panic. Leave quietly instead.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info.payload().downcast_ref::<String>().map(String::as_str).or_else(|| info.payload().downcast_ref::<&str>().copied());
        if msg.is_some_and(|m| m.contains("failed printing to stdout")) {
            std::process::exit(0);
        }
        default_hook(info)
    }));
    let cli = Cli::parse_from(command_first(std::env::args_os().collect()));
    let json = cli.json;
    let quiet = matches!(
        cli.cmd,
        Some(Cmd::Hook { action: HookAction::Start | HookAction::Warm | HookAction::Edit | HookAction::Commit | HookAction::Stop, .. })
    );
    let result = run(cli);
    cache::report_stats();
    match result {
        Ok(code) => code,
        // The agent hook is advisory: an error never gets in the agent's way.
        Err(_) if quiet => ExitCode::SUCCESS,
        Err(e) => {
            if json {
                let v = serde_json::json!({ "schema": report::SCHEMA, "waterline": report::VERSION, "build": report::BUILD, "error": format!("{e:#}") });
                println!("{}", serde_json::to_string_pretty(&v).unwrap());
            } else {
                eprintln!("waterline: {e:#}");
            }
            ExitCode::from(1)
        }
    }
}

/// `--config FILE compiler` as `compiler --config FILE`: clap takes a command only in front, and read this one as a file.
/// Only options that every command has are moved.
fn command_first(mut args: Vec<OsString>) -> Vec<OsString> {
    let mut at = 1;
    while let Some(a) = args.get(at).and_then(|a| a.to_str()) {
        match a {
            "--config" | "--repo" => at += 2,
            "--json" => at += 1,
            _ if a.starts_with("--config=") || a.starts_with("--repo=") => at += 1,
            _ => break,
        }
    }
    if at > 1 && args.get(at).and_then(|a| a.to_str()).is_some_and(|a| a == "help" || Cli::command().find_subcommand(a).is_some()) {
        args[1..=at].rotate_right(1);
    }
    args
}

fn repo_root(cli: &Cli) -> Result<PathBuf> {
    let dir = match &cli.repo {
        Some(r) => r.clone(),
        None => {
            let cwd = std::env::current_dir()?;
            diff::git(&cwd, &["rev-parse", "--show-toplevel"])
                .map(PathBuf::from)
                .unwrap_or(cwd)
        }
    };
    dir.canonicalize()
        .with_context(|| format!("no directory {}", dir.display()))
}

fn run(mut cli: Cli) -> Result<ExitCode> {
    // The base goes to git as a revision: one that starts with `-` would be read as an option.
    if let Some(d) = cli.diff.as_deref().filter(|d| d.starts_with('-')) {
        bail!("--diff {d}: not a revision");
    }
    if let Some([old, new]) = cli.built.as_deref() {
        let built = built::run(old, new)?;
        if cli.json { built.json(cli.all) } else { built.text(cli.all) }
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(Cmd::RecordOne { done, jobs, limit, exe, .. }) = &cli.cmd {
        rust::record_one(done, *jobs, *limit, exe)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(Cmd::RecordGuard { command }) = &cli.cmd {
        return rust::record_guard(command);
    }
    let mut root = repo_root(&cli)?;
    let hook = match cli.cmd {
        Some(Cmd::Hook { action: a @ (HookAction::Install | HookAction::Uninstall), global, .. }) => {
            let install = a == HookAction::Install;
            let files = hook::configure(&root, install, cli.config.as_deref(), global)?;
            println!(
                "{} the waterline hook {} {}.",
                if install { "Added" } else { "Removed" },
                if install { "to" } else { "from" },
                files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(" and ")
            );
            if install {
                println!("Codex runs a new hook only after you trust it: open /hooks in Codex once.");
            }
            return Ok(ExitCode::SUCCESS);
        }
        Some(Cmd::Hook { within: Some(w), .. }) if !hook::is_within(&root, &w) => return Ok(ExitCode::SUCCESS),
        Some(Cmd::Hook { action: HookAction::Start, .. }) => {
            let stacked = base::resolve(&root, cli.config.as_deref(), Ask::Spaced).ok().and_then(|(b, from)| stacked_on(&root, &b, from));
            let more = stacked.map(|s| format!("\nThis branch is built on another one. {}", s.text())).unwrap_or_default();
            hook::say("SessionStart", &format!("{}{more}", hook::GUIDE));
            hook::spawn_warm(&root, cli.config.as_deref())?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Cmd::Hook { action: HookAction::Warm, .. }) => {
            hook::warm(&root, cli.config.as_deref())?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Cmd::Base { rev, clear }) => {
            base::run(&root, cli.config.as_deref(), rev.as_deref(), clear)?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Cmd::Record { jobs, limit, cargo }) => {
            rust::record(&root, &rust::Recording { jobs, limit, cargo: &cargo, json: cli.json })?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Cmd::Compiler { all, screen }) => {
            compiler::run(&root, cli.config.as_deref(), screen.as_deref(), cli.json, all)?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Cmd::Watch { all, times, save, against, since, command }) => {
            let options = watch::Options {
                named: cli.repo.is_some(),
                config: cli.config.as_deref(),
                json: cli.json,
                all,
                times: times.into(),
                save: save.as_deref(),
                against: against.as_deref(),
                since: since.as_deref(),
            };
            return watch::watch(&root, &command, &options);
        }
        Some(Cmd::RecordOne { .. } | Cmd::RecordGuard { .. }) => return Ok(ExitCode::SUCCESS),
        Some(Cmd::Init { no_hook }) => {
            init::run(&root, cli.config.as_deref(), cli.json, !no_hook)?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Cmd::Hook { action, .. }) => Some(action),
        None => None,
    };
    if let Some(path) = &cli.sets_file {
        // As typed, from the current directory; else from the repo root.
        let path = if path.exists() { path.clone() } else { root.join(path) };
        let sets = plan::load(&path)?;
        if sets.is_empty() {
            bail!("{} plans no set", path.display());
        }
        cli.sets.extend(sets);
    }
    if !cli.sets.is_empty() && !cli.conflicts && (cli.diff.is_some() || cli.brief) {
        bail!("--set with {} needs --conflicts", if cli.brief { "--brief" } else { "--diff" });
    }
    let cli = cli;
    if cli.texts && cli.screen.is_none() && cli.surface.is_none() {
        bail!("--texts needs --screen URL or --surface ID");
    }
    if cli.texts && cli.diff.is_some() {
        bail!("--texts lists every text: it does not take --diff");
    }
    // `--screen`, `--surface` or `--covers` with --diff: only what changed.
    let behind = cli.diff.is_some() && (cli.screen.is_some() || cli.surface.is_some() || cli.covers.is_some());
    if cli.conflicts {
        if !cli.targets.is_empty() {
            bail!("--conflicts takes no files: name planned changes with --set NAME=FILE[:SYMBOL],...");
        }
        // A focused plan with no worktree picked is compared with the active ones, as --mine is.
        let active = cli.mine || (cli.focus.is_some() && cli.worktrees.is_empty() && cli.branches.is_empty() && !cli.all_worktrees);
        let since = if active { cli.since.or(Some(conflicts::DAY)) } else { cli.since };
        let pick = conflicts::Select {
            worktrees: &cli.worktrees,
            branches: &cli.branches,
            all: cli.all_worktrees || active,
            since,
            sets: &cli.sets,
            mine: cli.mine,
            focus: cli.focus.as_deref(),
            prs: cli.prs.as_deref(),
            prs_since: cli.since,
        };
        if pick.is_empty() {
            let d = conflicts::discover(&root, cli.since.unwrap_or(conflicts::DAY))?;
            if cli.json { d.json() } else if !cli.brief { d.text() }
            return Ok(ExitCode::SUCCESS);
        }
        let run = conflicts::run(&root, cli.config.as_deref(), cli.diff.as_deref(), &pick)?;
        if cli.json {
            run.json();
        } else if cli.brief {
            run.brief();
        } else {
            run.text(cli.all);
        }
        return Ok(match cli.fail_on {
            Some(level) if run.fails(level) => ExitCode::from(2),
            _ => ExitCode::SUCCESS,
        });
    }
    let input = if hook.is_some() { hook::read_input() } else { serde_json::Value::Null };
    // Codex runs the commit hook on every shell command; Claude Code only on `git commit`. The commit may be in
    // another repo or worktree (`git -C DIR commit`, `cd DIR && git commit`): check that one.
    if hook == Some(HookAction::Commit) {
        let Some(dir) = input["tool_input"]["command"].as_str().and_then(hook::commit_dir) else {
            return Ok(ExitCode::SUCCESS);
        };
        if let Some(dir) = dir {
            let cwd = input["cwd"].as_str().map(PathBuf::from).unwrap_or_else(|| root.clone());
            let Ok(top) = diff::git(&cwd.join(dir), &["rev-parse", "--show-toplevel"]) else { return Ok(ExitCode::SUCCESS) };
            root = PathBuf::from(top).canonicalize()?;
        }
    }
    let mut cfg = Config::load(&root, cli.config.as_deref())?;
    if hook.is_none() && asks_only_targets(&cli) && cli.targets.iter().all(|t| rust::is_target(t)) {
        rust::callers(&cfg, &cli.targets, cli.json, cli.all)?;
        return Ok(ExitCode::SUCCESS);
    }
    let rust_only = if cli.targets.is_empty() { rust::is_all(&cfg) } else { cli.targets.iter().all(|t| rust::is_target(t) || cli.review && rust::is_data_target(&cfg, t)) };
    let mut rust_beside = None;
    if (cli.review || cli.compact) && hook.is_none() && !cli.compare {
        if rust_only {
            if let Some(r) = rust_review(&cli, &root, &cfg, true)? {
                if cli.json { r.print_json(cli.compact)? } else { r.text(cli.all) }
                return Ok(ExitCode::SUCCESS);
            }
        } else if cli.targets.is_empty() {
            rust_beside = Some(cfg.clone());
        }
    }
    if (cli.tests || cli.impact || cli.test_plan) && hook.is_none() {
        cfg.with_tests();
    }
    if (cli.impact || cli.doctor || cli.test_plan || cli.data.is_some() || behind) && hook.is_none() {
        system::detect::apply(&mut cfg);
    }
    let cfg = cfg;
    // The edit hook runs before every edit: other worktrees first, from the kept summaries; the graph only when the
    // file is under the routes.
    let mut said: Vec<String> = Vec::new();
    let edit_files = if hook == Some(HookAction::Edit) {
        let files = hook::edited_files(&root, &input);
        if files.is_empty() {
            return Ok(ExitCode::SUCCESS);
        }
        said.extend(hook::others_text(&root, cli.config.as_deref(), &input, &files).unwrap_or_default());
        let routed: Vec<String> = files
            .into_iter()
            .filter(|f| cfg.adapter == "glob" || routes_dir(&cfg).is_empty() || f.starts_with(&format!("{}/", routes_dir(&cfg))))
            .collect();
        if routed.is_empty() {
            if !said.is_empty() {
                hook::say("PreToolUse", &hook::batch(said));
            }
            return Ok(ExitCode::SUCCESS);
        }
        Some(routed)
    } else {
        None
    };
    let adapter = routes::adapter(&cfg)?;
    let t0 = Instant::now();
    // What the branch changed: for the hooks against the worktree's base, else against --diff BASE.
    // `--brief` or `--review` alone checks the branch, as the hook does.
    let mut diff_arg = match (&cli.diff, (cli.brief || cli.review || cli.compact || cli.tests || cli.lookalikes || cli.scenarios || cli.test_plan) && cli.targets.is_empty()) {
        (None, true) => Some(String::new()),
        (d, _) => d.clone(),
    };
    let mut diff_dirs = cfg.sources.clone();
    if hook.is_some() {
        diff_arg = edit_files.is_none().then(String::new);
    } else if asks_no_change(&cli) {
        diff_arg = None;
    } else if let Some(sys) = &cfg.system {
        diff_dirs.extend(sys.dirs());
    }
    let ask = if hook.is_some() { Ask::Spaced } else { Ask::Always };
    let review = (cli.review || cli.compact) && hook.is_none();
    let git = ahead::Ahead { root: root.clone(), config: cli.config.clone(), base: diff_arg.clone(), ask, dirs: diff_dirs.clone(), review }.start();
    // These answers need the SQL whatever changed, or nearly always: it is read beside the code.
    let early = hook.is_none() && (cli.review || cli.impact || cli.test_plan || cli.data.is_some() || cli.doctor || cli.html.is_some());
    let sql = cfg.system.as_ref().filter(|_| early).map(|sys| system::Sql::start(&cfg.root, sys));
    // Never freed: the program ends with it.
    let mut built = std::mem::ManuallyDrop::new(graph::build_app(&cfg, adapter.as_ref())?);
    let mut ms = t0.elapsed().as_millis();
    let mut engine = Engine::new(&built.graph);
    // It panics only where the same question fails again here.
    let _ = git.join();
    let commit = diff::head(&root);
    let color = std::io::stdout().is_terminal();
    let top;
    let mut rep = Report { cfg: &cfg, built: &built, engine: &engine, top: &top_level::NONE, ms, commit: commit.clone(), color };

    if hook.is_none() && built.graph.screens.is_empty() && !((cli.impact || cli.test_plan) && cfg.system.is_some()) {
        diff_arg = None;
    }
    // Where the base came from; None when it was given with --diff.
    let mut base_from = None;
    let rust_part = match &rust_beside {
        Some(cfg) => rust_review(&cli, &root, cfg, false)?.filter(|r| !r.is_empty()),
        None => None,
    };
    let diff_arg = match diff_arg {
        Some(b) if b.is_empty() => {
            let (b, from) = match base::resolve(&root, cli.config.as_deref(), ask) {
                // Before the first commit there is no change to sum up.
                Err(e) if cli.brief && e.is::<default_branch::NoCommits>() => return Ok(ExitCode::SUCCESS),
                found => found?,
            };
            base_from = Some(from);
            Some(b)
        }
        given => given,
    };
    let stacked = || stacked_on(&root, diff_arg.as_deref()?, base_from?);
    // The commit the change is read against.
    let since = diff_arg.as_ref().map(|base| diff::merge_base(&root, base));
    // A second of Node, beside the rest.
    let compiler = since.as_ref().filter(|_| review && cfg.compiler.review).map(|mb| compiler::review::start(&cfg, mb));
    let diff::Diffed { mut touched, top: changed_top, mut left, added, text: diff_text } = match &since {
        Some(mb) => diff::read(&root, mb, &diff_dirs, &built)?,
        None => Default::default(),
    };
    top = changed_top;
    rep.top = &top;
    // Members added to an object reach nothing until something reads them. A test plan still lists them: they are new
    // code to test.
    let unread = if cli.test_plan { Default::default() } else { members::leave_out(&rep, added, &mut touched, |t| from_diff(&rep, t, &Default::default()).0) };
    // Code moved word for word, and a re-export that hands on the same declaration as before, are no change of their own.
    let same = match &since {
        Some(_) => unchanged::find(&rep, &diff_text, &touched, &from_diff(&rep, &touched, &Default::default()).0),
        None => Default::default(),
    };

    // A changed dictionary that nothing imports is loaded at run time: the review and the brief still match its keys.
    let loose = if hook.is_some() || cli.brief || cli.review || cli.compact || cli.scenarios || behind { translations::loose(&cfg, &built, &touched) } else { Vec::new() };
    if !loose.is_empty() {
        for f in loose {
            built.add_loose(f);
        }
        engine = Engine::new(&built.graph);
        rep = Report { cfg: &cfg, built: &built, engine: &engine, top: &top, ms, commit: commit.clone(), color };
    }

    // The SQL of `[system]` is read only when the answer depends on it.
    if built.is_unlinked() && needs_links(&cli, hook, &rep, edit_files.as_deref(), &touched, &same) {
        built.link_system(&cfg, sql);
        ms = t0.elapsed().as_millis();
        engine = Engine::new(&built.graph);
        rep = Report { cfg: &cfg, built: &built, engine: &engine, top: &top, ms, commit, color };
    }

    if let Some(files) = edit_files {
        for file in &files {
            said.extend(hook::before_edit(&root, &rep, &input, file)?);
        }
        if !said.is_empty() {
            hook::say("PreToolUse", &hook::batch(said));
        }
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(action) = hook {
        let base = diff_arg.clone().unwrap_or_default();
        let (starts, mut changed, skipped) = from_diff(&rep, &touched, &same);
        unread.note(&mut changed);
        let impact = engine.impact(&starts);
        let apart = texts::apart(&rep, &touched, &starts, &changed, since.as_deref());
        let mut event = None;
        if let Some((e, text)) = hook::speak(&root, action, &input, &rep, &changed, &skipped, &impact, &apart, &base)? {
            event = Some(e);
            said.push(text);
        }
        // Before a commit, with a feature map: what the branch adds that the map does not allow, once.
        if action == HookAction::Commit && !cfg.features.is_empty() {
            let mut arch = architecture::run(&rep, false, None)?;
            // No base to compare with: the impact summary still goes out.
            if arch_against(&root, cli.config.as_deref(), &mut arch, base, None).is_ok()
                && let Some(text) = arch.hook_text(&rep).filter(|t| hook::new_text(&root, "architecture", t).unwrap_or(true)) {
                event = Some("PreToolUse");
                said.push(text);
            }
        }
        if let Some(e) = event {
            said.extend(stacked().map(|s| s.text()));
            hook::say(e, &said.join("\n"));
        }
        return Ok(ExitCode::SUCCESS);
    }
    if cli.architecture {
        if !cli.targets.is_empty() {
            bail!("--architecture takes no targets; --within <DIR> keeps the report to one directory");
        }
        let within = cli.within.as_ref().map(|d| architecture::within_dir(&root, &built, d)).transpose()?;
        let mut arch = architecture::run(&rep, true, within.as_deref())?;
        if let Some(d) = &cli.diff {
            let rev = base::or_resolved(&root, d, cli.config.as_deref(), ask)?;
            arch_against(&root, cli.config.as_deref(), &mut arch, rev, within.as_deref())?;
        }
        if cli.json { arch.json(&rep, cli.all) } else { arch.text(&rep, cli.all) }
        return Ok(ExitCode::SUCCESS);
    }
    if cli.doctor {
        rep.doctor(cli.json);
        return Ok(ExitCode::SUCCESS);
    }
    // With no screens every answer is empty, which reads as "nothing affected": say so instead. The hooks stay quiet.
    // A server repo has entry points instead, which --impact answers for.
    let entries = built.system.as_ref().is_some_and(|s| !s.entries.is_empty());
    if built.graph.screens.is_empty() && !((cli.impact || cli.test_plan) && entries) {
        bail!("{}", report::no_screens_hint(&cfg));
    }
    if let Some(out) = &cli.html {
        rep.html(out)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(n) = cli.top {
        rep.top(n, cli.by_declaration, cli.json);
        return Ok(ExitCode::SUCCESS);
    }
    if let (true, Some(base), Some(since)) = (behind, &diff_arg, &since) {
        let (starts, changed, skipped) = from_diff(&rep, &touched, &same);
        let diff = changes::Diff { base, since, text: &diff_text, touched: &touched, starts: &starts, changed: &changed, skipped: &skipped };
        if let Some(path) = &cli.covers {
            let file = surfaces::covers::load(&covers_path(&root, path))?;
            let found = surfaces::find(&rep);
            let edges = surfaces::edges::resolve(&rep, &found);
            let covered = surfaces::covers::check(&rep, &found, &file);
            let since = surfaces::covers::since::Since::find(&rep, &found, &edges, &covered, &diff);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&since.json(&rep, &found, &diff)).unwrap());
            } else {
                since.text(&rep, &found, base, cli.all);
            }
            return Ok(if cli.fail_uncovered && !since.ok() { ExitCode::from(2) } else { ExitCode::SUCCESS });
        }
        changes::run(&rep, &diff, cli.screen.as_deref(), cli.surface.as_deref(), cli.json, cli.all)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(name) = &cli.data {
        data_view::run(&rep, name, cli.json, cli.all)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(path) = &cli.journeys {
        let file = surfaces::journeys::load(&rep.cfg.root.join(path))?;
        let found = surfaces::find(&rep);
        let edges = surfaces::edges::resolve(&rep, &found);
        let checked = surfaces::journeys::check(&rep, &found, &edges, &file);
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&surfaces::journeys::json(&rep, &found, &edges, &checked)).unwrap());
        } else {
            surfaces::journeys::text(&rep, &edges, &checked);
        }
        return Ok(if checked.iter().all(|c| c.ok()) { ExitCode::SUCCESS } else { ExitCode::from(2) });
    }
    if let Some(path) = &cli.covers {
        let file = surfaces::covers::load(&covers_path(&root, path))?;
        let found = surfaces::find(&rep);
        let edges = surfaces::edges::resolve(&rep, &found);
        let covered = surfaces::covers::check(&rep, &found, &file);
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&covered.json(&rep, &found, &edges)).unwrap());
        } else {
            covered.text(&rep, &found, &edges, cli.all);
        }
        return Ok(if cli.fail_uncovered && !covered.ok() { ExitCode::from(2) } else { ExitCode::SUCCESS });
    }
    if !cli.sets.is_empty() {
        let starts = |t: &str| Ok(from_targets(&root, &[t.to_string()], &built, &engine)?.0);
        let sets = plan::find(&rep, &plan::planned(&cli.sets)?, starts)?;
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&plan::json(&rep, &sets)).unwrap());
        } else {
            plan::text(&rep, &sets, cli.all);
        }
        return Ok(ExitCode::SUCCESS);
    }
    if cli.texts {
        let found = surfaces::find(&rep);
        let mut reader = surfaces::texts::Reader::new(&rep, &found);
        let print = |v| println!("{}", serde_json::to_string_pretty(&v).unwrap());
        if let Some(id) = &cli.surface {
            let Some(s) = found.get(id) else {
                bail!("no surface {id}: `waterline --surfaces` lists them");
            };
            let shown = reader.popup_texts(s);
            if cli.json {
                print(surfaces::texts::json("surface", shown.json(&rep)));
            } else {
                surfaces::texts::text(&rep, &reader, &[shown], cli.all);
            }
            return Ok(ExitCode::SUCCESS);
        }
        let url = cli.screen.as_deref().unwrap_or_default();
        let screens = rep.screens_at(url);
        if screens.is_empty() {
            bail!("no screen {url}: see `waterline --doctor` for the screens found");
        }
        let mut out = Vec::new();
        for si in screens {
            let shown = reader.screen(si);
            if cli.json {
                let mut v = rep.screen_json(si);
                v["shown"] = shown.iter().map(|s| s.json(&rep)).collect();
                out.push(v);
            } else {
                surfaces::texts::text(&rep, &reader, &shown, cli.all);
            }
        }
        if cli.json {
            print(surfaces::texts::json("screens", out.into()));
        }
        return Ok(ExitCode::SUCCESS);
    }
    if cli.surfaces || cli.surface.is_some() {
        let found = surfaces::find(&rep);
        let edges = surfaces::edges::resolve(&rep, &found);
        match &cli.surface {
            None if cli.json => println!("{}", serde_json::to_string_pretty(&found.json(&rep, &edges)).unwrap()),
            None => found.text(&rep, cli.all),
            Some(id) => {
                let Some(s) = found.get(id) else {
                    bail!("no surface {id}: `waterline --surfaces` lists them");
                };
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&found.one_json(&rep, s, &edges)).unwrap());
                } else {
                    found.one_text(&rep, s, &edges);
                }
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(url) = &cli.screen {
        let popups = surfaces::find(&rep);
        let edges = surfaces::edges::resolve(&rep, &popups);
        if !rep.screen(url, cli.json, cli.all, Some((&popups, &edges))) {
            bail!("no screen {url}: see `waterline --doctor` for the screens found");
        }
        return Ok(ExitCode::SUCCESS);
    }

    if cli.compare {
        let [a, b] = &cli.targets[..] else {
            bail!("--compare takes two targets: waterline --review --compare A B");
        };
        let side = |t: &String| -> Result<compare::Side> {
            if member_of(t).is_some() {
                bail!("{t}: --compare takes files and declarations, not one action of a store");
            }
            let (starts, changed) = from_targets(&root, std::slice::from_ref(t), &built, &engine)?;
            Ok(compare::Side::new(&rep, t, &starts, changed))
        };
        let (a, b) = (side(a)?, side(b)?);
        let c = compare::compare(&a, &b);
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&c.json(&rep, &a, &b)).unwrap());
        } else {
            c.text(&rep, &a, &b, cli.all);
        }
        return Ok(ExitCode::SUCCESS);
    }
    if cli.impact && cli.diff.is_none() && cli.targets.is_empty() {
        bail!("--impact needs something to check: files, file:symbol, db:NAME, entry:NAME or --diff");
    }
    // `db:` and `entry:` targets name the system's objects, not files.
    let mut sys_starts: Vec<u32> = Vec::new();
    let mut sys_changed: Vec<Changed> = Vec::new();
    let mut targets: Vec<String> = Vec::new();
    for t in &cli.targets {
        match system::impact::target(&rep, t) {
            Some(Ok(nodes)) => {
                sys_starts.extend(nodes);
                sys_changed.push(Changed { file: t.clone(), names: None, note: None });
            }
            Some(Err(e)) => bail!("{e}"),
            None => targets.push(t.clone()),
        }
    }
    let (starts, changed, skipped) = match &diff_arg {
        Some(_) => from_diff(&rep, &touched, &same),
        None if targets.is_empty() && !sys_starts.is_empty() => (Vec::new(), Vec::new(), Vec::new()),
        None => {
            if cli.targets.is_empty() {
                bail!(
                    "nothing to check: pass files, file:symbol, --diff, --screen, --top, --html or --doctor (see --help)"
                );
            }
            let (s, c) = from_targets(&root, &targets, &built, &engine)?;
            (s, c, Vec::new())
        }
    };
    let (starts, changed) = {
        let (mut s, mut c) = (starts, changed);
        s.extend(sys_starts);
        c.extend(sys_changed);
        unread.note(&mut c);
        (s, c)
    };
    let actions = if cli.brief { Default::default() } else { actions::find(&rep, &changed, &touched)? };
    // `[[guard]]` rules read changed lines, not declarations: files outside the graph and deleted files count too.
    let guards = if cli.tests || cli.impact || cli.test_plan {
        guards::find(&rep, since.as_deref(), &changed)?
    } else {
        guards::Guards::default()
    };
    if cli.impact {
        let is_test = |f: &str| config::is_test_file(f);
        let (changed_tests, starts): (Vec<u32>, Vec<u32>) = starts.into_iter().partition(|&n| is_test(&built.graph.files[built.graph.node_file[n as usize] as usize]));
        let label = if changed.is_empty() {
            "nothing changed".to_string()
        } else {
            let name = |n: &String| if n == INIT { "top-level code".to_string() } else { n.clone() };
            let list = |n: &[String]| n.iter().map(name).collect::<Vec<_>>().join(",");
            let mut shown: Vec<String> = changed.iter().take(4).map(|c| match &c.names {
                Some(n) if !n.is_empty() && n.len() <= 3 => format!("{}:{}", c.file, list(n)),
                Some(n) if !n.is_empty() => format!("{}:{},+{}", c.file, list(&n[..2]), n.len() - 2),
                _ => c.file.clone(),
            }).collect();
            if changed.len() > 4 {
                shown.push(format!("+{} more files", changed.len() - 4));
            }
            shown.join("  ")
        };
        let imp = system::impact::find(&rep, &starts, &changed_tests, guards);
        if cli.json {
            let changed = serde_json::json!(changed.iter().map(|c| serde_json::json!({ "file": c.file, "names": c.names, "note": c.note })).collect::<Vec<_>>());
            if cli.compact {
                println!("{}", system::impact::compact::json(&rep, &imp, changed, skipped.len()));
                return Ok(ExitCode::SUCCESS);
            }
            let mut v = system::impact::json(&rep, &imp);
            if let Some(a) = actions.json(&rep, false) {
                v["actions"] = a;
            }
            v["schema"] = serde_json::json!(report::SCHEMA);
            v["waterline"] = serde_json::json!(report::VERSION);
            v["changed"] = changed;
            v["skipped"] = serde_json::json!(skipped.iter().map(|s| s.file.clone()).collect::<Vec<_>>());
            println!("{}", serde_json::to_string_pretty(&v).unwrap());
        } else {
            system::impact::text(&rep, &label, &imp, cli.all, (&actions, &starts));
            actions.text(&rep, cli.all);
            rep.text_skipped(&skipped);
        }
        return Ok(ExitCode::SUCCESS);
    }
    if cli.test_plan {
        let mut plan = test_plan::find(&rep, &starts, &actions, since.is_some().then_some(&touched), since.as_deref().map(|s| (s, diff_text.as_str())), guards, cli.all);
        if !cli.coverage.is_empty() {
            plan.cover(&rep, &cli.coverage)?;
        }
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&plan.json(&rep, &changed, &skipped, cli.all)).unwrap());
        } else {
            plan.text(&rep, cli.all);
            top_level::text(&rep);
            rep.text_skipped(&skipped);
        }
        return Ok(ExitCode::SUCCESS);
    }
    // Which changed keys of a dictionary the screens ask for.
    let copy = if cli.review || cli.compact || cli.scenarios {
        let old = diff_arg.as_ref().map(|b| diff::merge_base(&root, b));
        translations::find(&rep, &touched, &changed, old.as_deref())
    } else {
        Default::default()
    };
    // Which screens pass the props an edit needs: only a diff says what was edited.
    let props = match &since {
        Some(mb) if cli.scenarios || cli.review || cli.compact => props::find(&rep, &starts, mb),
        _ => Default::default(),
    };
    if cli.scenarios {
        let (mut opens, uncovered) = rep.to_open(&starts, &changed, cli.on.as_deref(), &actions, &copy, &props);
        if let Some(url) = &cli.on {
            opens = scenarios::only(&rep, url, opens)?;
        }
        let plan = scenarios::plan(&rep, &opens);
        if let Some(dir) = &cli.playwright {
            let (wrote, n) = scenarios::playwright::write(&plan, &rep.cfg.verify, dir)?;
            // stdout stays the plan, so --json still parses.
            eprintln!("Wrote {n} Playwright {} to {}: {}", if n == 1 { "test" } else { "tests" }, dir.display(), wrote.join(", "));
        }
        if let Some(dir) = &cli.maestro {
            let scenarios::maestro::Written { flows: n, once, missing } = scenarios::maestro::write(&rep, &plan, dir)?;
            let yours = if once.is_empty() { String::new() } else { format!(". Yours to edit: {}", once.join(", ")) };
            eprintln!("Wrote {n} Maestro {} to {}{yours}", if n == 1 { "flow" } else { "flows" }, dir.display());
            for (setting, visits) in &missing {
                eprintln!("warning: {} of {n} cannot open the screen, set {setting}: {}", visits.len(), visits.join(", "));
            }
        }
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&plan.json(&rep, &changed, &skipped, &uncovered, &copy)).unwrap());
        } else {
            plan.text(&rep, &uncovered, &copy);
            rep.text_skipped(&skipped);
        }
        return Ok(ExitCode::SUCCESS);
    }
    // With --tests the graph holds test files: they get the tests section, not rows of their own.
    let tests = cli.tests.then(|| test_reach::find(&rep, &starts, guards));
    let (starts, changed) = if cli.tests {
        let is_test = |f: &str| config::is_test_file(f);
        let starts: Vec<u32> = starts.into_iter().filter(|&n| !is_test(&built.graph.files[built.graph.node_file[n as usize] as usize])).collect();
        let all = changed.len();
        let changed: Vec<Changed> = changed.into_iter().filter(|c| !is_test(&c.file)).collect();
        left.tests = all - changed.len();
        (starts, changed)
    } else {
        (starts, changed)
    };
    let extra = report::Extras {
        tests,
        lookalikes: cli.lookalikes.then(|| lookalikes::find(&rep, &starts)),
        refresh: (!cfg.refresh.is_empty()).then(|| refresh::find(&rep, &starts)),
        actions,
        same,
        stacked: if cli.review || cli.compact { stacked() } else { None },
        recent: since.as_ref().filter(|_| (cli.review || cli.compact) && changed.len() > recent::MANY).and_then(|s| recent::find(&root, s, &changed.iter().map(|c| c.file.as_str()).collect::<Vec<_>>())?.part(changed.iter().map(|c| &c.file))),
        rust: rust_part,
        compiler: compiler.and_then(|c| compiler::review::finish(&rep, c)),
    };
    if cli.review || cli.compact {
        let base = match &diff_arg {
            Some(b) => since.clone().map(|m| (b.clone(), m)),
            None => None,
        };
        rep.review(&starts, &changed, &skipped, left, base.as_ref().map(|(b, m)| (b.as_str(), m.as_str())), cli.json, cli.all, cli.compact, &copy, &props, &extra);
        return Ok(ExitCode::SUCCESS);
    }
    if cli.brief {
        if rep.brief(&texts::apart(&rep, &touched, &starts, &changed, since.as_deref()), diff_arg.as_deref())
            && let Some(s) = stacked()
        {
            println!("{}", s.text());
        }
        return Ok(ExitCode::SUCCESS);
    }
    let impact = if changed.is_empty() { waterline_core::Impact::default() } else { engine.impact(&starts) };
    if cli.json {
        let mut v = rep.impact_value(&changed, &skipped, &impact);
        extra.add_json(&rep, &mut v, cli.compact);
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    } else {
        if changed.is_empty() {
            println!("No app code changed.");
        } else {
            rep.text_impact(&changed, &impact, cli.all);
        }
        rep.text_skipped(&skipped);
        extra.text(&rep, cli.all);
    }
    if changed.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(n) = cli.fail_over {
        if impact.draws.len() > n {
            eprintln!(
                "waterline: this change draws on {} screens, over the limit of {n}",
                impact.draws.len()
            );
            return Ok(ExitCode::from(2));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The Rust part of a review; none when it has nothing to say. `only`: the review is about Rust alone. Else Rust is
/// beside an app, and reviewed when the branch changed it.
fn rust_review(cli: &Cli, root: &Path, cfg: &Config, only: bool) -> Result<Option<rust::Review>> {
    diff::keep();
    let mut from = None;
    let base = if cli.targets.is_empty() {
        let base = match cli.diff.as_deref().unwrap_or_default() {
            "" => {
                let (base, source) = base::resolve(root, cli.config.as_deref(), Ask::Always)?;
                from = Some(source);
                base
            }
            given => given.to_string(),
        };
        diff::start(root, &base).map(|since| Some((base, since)))
    } else {
        Ok(None)
    };
    match base {
        // An app's repo without a changed `.rs` file pays only for asking git.
        Ok(base) if only || rust::is_touched(root, base.as_ref().map_or("HEAD", |b| &b.1))? => std::thread::scope(|s| {
            // Beside an app, the app's review says it.
            let stacked = base.as_ref().map(|b| b.0.clone()).zip(from).filter(|_| only).map(|(b, from)| s.spawn(move || stacked_on(root, &b, from)));
            // A long change asks it later, and git keeps the answer.
            if let Some((_, since)) = base.clone() {
                s.spawn(move || recent::find(root, &since, &[]));
            }
            let review = rust::review(cfg, &cli.targets, base);
            let stacked = stacked.and_then(|t| t.join().ok().flatten());
            review.map(|r| r.map(|r| r.stacked_on(stacked)))
        }),
        Ok(_) => Ok(None),
        Err(e) if only => Err(e),
        Err(e) => {
            // The app's review still answers.
            if diff::git(root, &["ls-files", "--", "*.rs"]).is_ok_and(|t| !t.is_empty()) {
                eprintln!("waterline: Rust code not reviewed. {e}");
            }
            Ok(None)
        }
    }
}

/// The branch this one is built on, when nobody chose the base: one set with `waterline base` was meant.
fn stacked_on(root: &Path, base: &str, from: base::Source) -> Option<stacked::Stacked> {
    if from == base::Source::Worktree { None } else { stacked::find(root, base) }
}

/// `waterline TARGET...` with no option that asks for another report.
fn asks_only_targets(cli: &Cli) -> bool {
    let other = cli.diff.is_some() || cli.brief || cli.review || cli.compact || cli.tests || cli.lookalikes || cli.impact || cli.scenarios || cli.test_plan || cli.architecture || cli.html.is_some() || cli.fail_over.is_some() || cli.top.is_some() || cli.doctor;
    !cli.targets.is_empty() && !other
}

/// A `--covers` file as typed, from the current directory; else from the repo root, as a journeys file is.
fn covers_path(root: &Path, path: &Path) -> PathBuf {
    if path.exists() { path.to_path_buf() } else { root.join(path) }
}

/// The queries that check no change: their answer is about the app as it is.
fn asks_no_change(cli: &Cli) -> bool {
    cli.architecture
        || cli.doctor
        || cli.html.is_some()
        || cli.top.is_some()
        || cli.journeys.is_some()
        || cli.data.is_some()
        || cli.surfaces
        || cli.diff.is_none() && (cli.surface.is_some() || cli.screen.is_some() || cli.covers.is_some())
        || cli.compare
}

/// Whether the answer needs the database linked in (`system::need`). `rep` holds the graph without it.
fn needs_links(cli: &Cli, hook: Option<HookAction>, rep: &Report, edit_files: Option<&[String]>, touched: &diff::Touched, same: &unchanged::Unchanged) -> bool {
    use system::need;
    if let Some(files) = edit_files {
        return files.iter().filter_map(|f| rep.screen_of_file(f)).any(|si| need::screen(rep, si));
    }
    let sql_touched = || rep.cfg.system.as_ref().is_some_and(|sys| touched.keys().any(|f| sys.reads(f)));
    if let Some(action) = hook {
        // With a feature map, the commit hook reads the whole graph through it.
        return (action == HookAction::Commit && !rep.cfg.features.is_empty())
            || sql_touched()
            || need::impact(rep, &from_diff(rep, touched, same).0);
    }
    // The words of the app's own code: the links lead to the server's.
    if cli.texts {
        return false;
    }
    // These read the whole graph.
    if cli.impact || cli.test_plan || cli.data.is_some() || cli.architecture || cli.doctor || cli.html.is_some() || cli.top.is_some() || cli.lookalikes {
        return true;
    }
    if cli.diff.is_some() && (cli.screen.is_some() || cli.surface.is_some() || cli.covers.is_some()) {
        return sql_touched() || need::surfaces(rep) || need::impact(rep, &from_diff(rep, touched, same).0);
    }
    if cli.surfaces || cli.surface.is_some() || cli.journeys.is_some() || cli.covers.is_some() {
        return need::surfaces(rep);
    }
    if let Some(url) = &cli.screen {
        return cli.all || need::surfaces(rep) || rep.screens_at(url).into_iter().any(|si| need::screen(rep, si));
    }
    if cli.targets.iter().any(|t| need::by_name(t)) || sql_touched() {
        return true;
    }
    // Entries of `[[refresh]]` and `[[playwright]]` may name journeys, which go through popups.
    let journeys = rep.cfg.refresh.iter().any(|e| !e.journeys.is_empty())
        || (cli.tests && rep.cfg.playwright.iter().any(|m| !m.journeys.is_empty()));
    if journeys && need::surfaces(rep) {
        return true;
    }
    let mut starts = from_diff(rep, touched, same).0;
    if !cli.sets.is_empty() {
        let Ok(planned) = plan::planned(&cli.sets) else { return false };
        let targets: Vec<String> = planned.into_iter().flat_map(|(_, t)| t).collect();
        match from_targets(&rep.cfg.root, &targets, rep.built, rep.engine) {
            Ok((s, _)) => starts.extend(s),
            Err(_) => return false,
        }
    }
    if !cli.targets.is_empty() && cli.diff.is_none() {
        // A target that names nothing is reported where the answer is made.
        match from_targets(&rep.cfg.root, &cli.targets, rep.built, rep.engine) {
            Ok((s, _)) => starts.extend(s),
            Err(_) => return false,
        }
    }
    need::impact(rep, &starts) || cli.review && need::saves(rep, &starts)
}

/// Mark what `arch` adds against `rev`: the base is the merge base, read with the same config, so both sides use one
/// feature map.
fn arch_against(root: &Path, config: Option<&Path>, arch: &mut architecture::Arch, rev: String, within: Option<&str>) -> Result<()> {
    let mb = diff::git(root, &["merge-base", &rev, "HEAD"])?.trim().to_string();
    let snap = architecture::snapshot(root, &mb)?;
    let path = config.map(Path::to_path_buf).or_else(|| Some(root.join(config::CONFIG_FILE)).filter(|p| p.exists()));
    let bcfg = Config::load(&snap.0, path.as_deref())?;
    let badapter = routes::adapter(&bcfg)?;
    let bbuilt = graph::build(&bcfg, badapter.as_ref())?;
    let bengine = Engine::new(&bbuilt.graph);
    let brep = Report { cfg: &bcfg, built: &bbuilt, engine: &bengine, top: &top_level::NONE, ms: 0, commit: mb.clone(), color: false };
    let base = architecture::run(&brep, false, within)?;
    arch.against(&base, rev, mb);
    Ok(())
}

/// The directory that holds the routes: `routes` itself, or the directory of react-router's routes file.
fn routes_dir(cfg: &Config) -> &str {
    if Path::new(&cfg.routes).extension().is_some() {
        cfg.routes.rsplit_once('/').map_or("", |(d, _)| d)
    } else {
        cfg.routes.trim_end_matches('/')
    }
}

/// A path as given on the command line, relative to the cwd or to the repo root, as a graph file.
fn graph_file(root: &Path, built: &graph::Built, raw: &str) -> Option<String> {
    let abs = std::env::current_dir().ok()?.join(raw);
    let candidates = [
        abs.canonicalize().ok().and_then(|p| {
            p.strip_prefix(root)
                .ok()
                .map(|r| r.to_string_lossy().replace('\\', "/"))
        }),
        Some(raw.trim_start_matches("./").to_string()),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|f| built.file_index.contains_key(f))
}

/// `name`, or `store.action` with any number of keys.
fn is_symbol(s: &str) -> bool {
    s.split('.').all(|k| !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$'))
}

/// The symbol of a target that names an action of a store: `useBag.add` in `store.ts:useBag.add`.
fn member_of(target: &str) -> Option<&str> {
    target.rsplit_once(':').map(|(_, s)| s).filter(|s| s.contains('.') && is_symbol(s))
}

fn from_targets(
    root: &Path,
    targets: &[String],
    built: &graph::Built,
    engine: &Engine,
) -> Result<(Vec<u32>, Vec<Changed>)> {
    let mut starts = Vec::new();
    let mut changed = Vec::new();
    for raw in targets {
        let (path, sym) = match raw.rsplit_once(':') {
            Some((p, s)) if is_symbol(s) => (p, Some(s)),
            _ => (raw.as_str(), None),
        };
        // `useBag.add`: the store's declaration, and its action (`actions::find` reads it).
        let decl = sym.map(|s| s.split('.').next().unwrap_or(s));
        let Some(f) = graph_file(root, built, path) else {
            if rust::is_target(raw) {
                bail!("{}", rust::hint(Some(raw)));
            }
            bail!(
                "{raw} is not in the graph (not under a source root, ignored, or not a code file)"
            );
        };
        let fi = built.file_index[&f];
        let nodes: Vec<u32> = engine.file_nodes[fi as usize]
            .iter()
            .copied()
            .filter(|&nd| decl.is_none_or(|s| built.graph.node_name[nd as usize] == s))
            .collect();
        if nodes.is_empty() {
            bail!("no top-level declaration {} in {f}", decl.unwrap_or("?"));
        }
        for nd in nodes {
            if !starts.contains(&nd) {
                starts.push(nd);
            }
        }
        // Two targets in one file are one changed file: `a.tsx:Field a.tsx:useField` lists both names, and a bare
        // `a.tsx` among them makes it the whole file.
        match changed.iter_mut().find(|c: &&mut Changed| c.file == f) {
            Some(c) => match (&mut c.names, sym) {
                (Some(ns), Some(s)) => {
                    if !ns.iter().any(|n| n == s) {
                        ns.push(s.to_string());
                    }
                }
                (names, _) => *names = None,
            },
            None => changed.push(Changed {
                file: f,
                names: sym.map(|s| vec![s.to_string()]),
                note: None,
            }),
        }
    }
    Ok((starts, changed))
}

/// The declarations in the lines `diff::touched` gives, without those in `same`.
fn from_diff(rep: &Report, touched: &diff::Touched, same: &unchanged::Unchanged) -> (Vec<u32>, Vec<Changed>, Vec<Skipped>) {
    let (built, engine) = (rep.built, rep.engine);
    let g = &built.graph;
    let screen_nodes: rustc_hash::FxHashSet<u32> = g
        .screens
        .iter()
        .flat_map(|s| s.nodes.iter().copied())
        .collect();
    let mut starts = Vec::new();
    let mut changed = Vec::new();
    let mut skipped = Vec::new();
    for (f, lines) in touched {
        let (f, lines) = (f.clone(), lines.as_ref());
        let Some(&fi) = built.file_index.get(&f) else {
            skipped.push(Skipped::of(f));
            continue;
        };
        if !built.ranges.contains_key(&f) {
            // An asset an import loads (JSON, an image): any change is a change to all of it.
            starts.extend(engine.file_nodes[fi as usize].iter().copied());
            changed.push(Changed {
                file: f,
                names: None,
                note: Some(if built.loose.contains(&fi) { "dictionary that nothing imports" } else { "imported asset" }.into()),
            });
            continue;
        }
        // A test's body is top-level code (`it(...)`): any change to a test file runs the whole file.
        let is_test = built.tests.contains(&fi);
        let new = lines.is_none() && !is_test;
        if new && !engine.file_nodes[fi as usize].is_empty() {
            // Each declaration of a new file is its own change: a screen that draws one need not draw the others.
            let nodes: Vec<u32> = engine.file_nodes[fi as usize].iter().copied().filter(|&n| !same.has(n)).collect();
            starts.extend(nodes.iter().copied());
            changed.push(Changed {
                file: f,
                names: Some(nodes.iter().map(|&nd| g.node_name[nd as usize].clone()).collect()),
                note: Some(if nodes.is_empty() { same.note(&engine.file_nodes[fi as usize]) } else { "new file" }.into()),
            });
            continue;
        }
        let lines = if is_test { None } else { lines };
        let kept: Vec<u32> = engine.file_nodes[fi as usize].iter().copied().filter(|&n| same.has(n)).collect();
        let is_kept = |name: &str| kept.iter().any(|&n| g.node_name[n as usize] == name);
        let top = rep.top.get(&f).filter(|_| lines.is_some());
        let names: Option<Vec<String>> = lines.map(|lines| {
            built.ranges[&f]
                .iter()
                .filter(|(n, a, b)| !is_kept(n) && lines.iter().any(|l| l >= a && l <= b))
                .map(|(n, _, _)| n.clone())
                // It has no range of its own there. A file that lost all of it has no node for it.
                .chain((top.is_some() && engine.file_nodes[fi as usize].iter().any(|&n| g.node_name[n as usize] == INIT)).then(|| INIT.to_string()))
                .collect()
        });
        let gone = top.and_then(top_level::Top::gone_note);
        if names.as_ref().is_some_and(Vec::is_empty) {
            changed.push(Changed {
                file: f,
                names: Some(Vec::new()),
                note: Some(gone.unwrap_or_else(|| if kept.is_empty() { report::QUIET } else { same.note(&kept) }.into())),
            });
            continue;
        }
        for &nd in &engine.file_nodes[fi as usize] {
            let name = &g.node_name[nd as usize];
            let hit = match &names {
                None => true,
                Some(ns) => ns.contains(name) || (name == INIT && screen_nodes.contains(&nd)),
            };
            if hit {
                starts.push(nd);
            }
        }
        let note = if names.is_none() { Some("new or whole file".to_string()) } else { gone };
        changed.push(Changed {
            file: f,
            names,
            note,
        });
    }
    (starts, changed, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_can_come_before_the_command() {
        let first = |line: &str| command_first(line.split(' ').map(OsString::from).collect()).join(std::ffi::OsStr::new(" "));
        assert_eq!(first("waterline --config a.toml --json compiler --all"), "waterline compiler --config a.toml --json --all");
        assert_eq!(first("waterline --repo=. watch -- npm test"), "waterline watch --repo=. -- npm test");
        // A command in front, a file, and a file that is the value of an option stay where they are.
        for line in ["waterline compiler --config a.toml", "waterline --json src/a.ts", "waterline --config compiler src/a.ts", "waterline --diff main compiler"] {
            assert_eq!(first(line), line);
        }
    }
}
