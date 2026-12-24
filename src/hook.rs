//! The quiet agent hook, for Claude Code and Codex. It never blocks. At session start it says in a few lines what
//! waterline checks, and reads in the background what the other active worktrees change. Before the agent first edits a
//! file in a session it says which other worktrees change that file's code, use it, or change code it uses; and for a
//! screen's file, what the screen is made of. Before `git commit` it speaks only when the change is broad or adds a
//! dependency the feature map does not allow. Before the agent reports done (Claude Code) it gives a short summary
//! once. It says nothing when there is nothing new. The full report of the last check is kept in
//! `.git/waterline/report.json`.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use waterline_core::Impact;
use serde_json::{Value, json};

use crate::HookAction;
use crate::report::{Changed, Report, Skipped};
use crate::texts::Apart;

pub const SETTINGS: &str = ".claude/settings.local.json";

pub fn read_input() -> Value {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).ok();
    serde_json::from_str(&input).unwrap_or(Value::Null)
}

pub fn say(event: &str, text: &str) {
    println!(
        "{}",
        json!({ "hookSpecificOutput": { "hookEventName": event, "additionalContext": text } })
    );
}

/// The files an Edit or Write tool call (Claude Code), or an `apply_patch` (Codex), is about to change, repo-relative:
/// every file a patch adds or updates, each once, in the order the patch names them.
pub fn edited_files(root: &Path, input: &Value) -> Vec<String> {
    let paths: Vec<&str> = match input["tool_input"]["file_path"].as_str() {
        Some(p) => vec![p],
        None => input["tool_input"]["command"].as_str().map_or_else(Vec::new, |p| {
            p.lines().filter_map(|l| l.strip_prefix("*** Update File: ").or_else(|| l.strip_prefix("*** Add File: "))).collect()
        }),
    };
    let cwd = input["cwd"].as_str().map_or_else(|| root.to_path_buf(), PathBuf::from);
    let mut files: Vec<String> = Vec::new();
    for path in paths {
        let path = cwd.join(path.trim());
        // A file about to be created does not exist yet: resolve its directory instead.
        let path = path.canonicalize().ok().or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))).unwrap_or(path);
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        if !files.contains(&rel) {
            files.push(rel);
        }
    }
    files
}

/// The file of what was said in this session (the session id from the hook's input): one line each. One file per
/// session, so sessions in one worktree never overwrite each other; lines are appended, so two hooks of one session
/// at once lose none.
fn said_file(root: &Path, input: &Value) -> Result<PathBuf> {
    let dir = state_dir(root)?.join(SAID);
    std::fs::create_dir_all(&dir)?;
    let session = input["session_id"].as_str().unwrap_or("");
    Ok(dir.join(crate::cache::key(&[session.as_bytes()])))
}

fn was_said(file: &Path, what: &str) -> bool {
    std::fs::read_to_string(file).is_ok_and(|t| t.lines().any(|l| l == what))
}

fn mark_said(file: &Path, what: &str) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    f.write_all(format!("{}\n", what.replace('\n', " ")).as_bytes())?;
    Ok(())
}

/// True the first time `what` is met in this session.
fn first_time(root: &Path, input: &Value, what: &str) -> Result<bool> {
    let file = said_file(root, input)?;
    if was_said(&file, what) {
        return Ok(false);
    }
    mark_said(&file, what)?;
    Ok(true)
}

/// Before an edit: when the file is a screen's route file, the screen's composition, once per session.
pub fn before_edit(root: &Path, rep: &Report, input: &Value, rel: &str) -> Result<Option<String>> {
    let Some(si) = rep.screen_of_file(rel) else {
        return Ok(None);
    };
    if !first_time(root, input, &rep.built.graph.screens[si as usize].id)? {
        return Ok(None);
    }
    let counts = rep.engine.node_counts();
    Ok(Some(format!("Waterline: what this screen is made of.\n{}", rep.screen_text(si, &counts, false))))
}

/// What waterline checks, said once at session start. The hook does the checks; this says how to read them.
pub const GUIDE: &str = "Waterline (advisory, never blocks) checks this repo for you: before your first edit of a file it \
says which other active worktrees change that file's code or code it uses; before `git commit` it warns when the \
change reaches many screens or, when a feature map is configured, adds a dependency the map does not allow. Claude \
Code also gets a summary of the screens your change reaches before you finish; in Codex, run \
`waterline --review --diff` before reporting done. Act on what it says: coordinate or wait when another worktree changes the same \
code, and check the screens it names. To dig in: `waterline FILE:SYMBOL` (what a declaration reaches), \
`waterline --review --diff` (what to check), `waterline --test-plan` (before writing tests), \
`waterline --conflicts --set NAME=FILE:SYMBOL` (before splitting work). \
Verify findings against the source; never delete code only because waterline calls it unused.";

/// What the other active worktrees change (as seen from this one), the lock held while it is read, and the directory
/// of what each session was told.
const OTHERS: &str = "others.json";
const WARMING: &str = "warming";
const SAID: &str = "said";
/// The other worktrees are read again after this many seconds. A read costs one `git status` per worktree whose
/// summary is kept, and a graph only for a worktree that changed.
const FRESH: u64 = 60;

/// `others.json`: the other worktrees read so far, and whether the read finished.
#[derive(serde::Deserialize)]
struct Kept {
    complete: bool,
    others: Vec<crate::conflicts::Other>,
}

fn age(path: &Path) -> Option<u64> {
    let m = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    std::time::SystemTime::now().duration_since(m).ok().map(|d| d.as_secs())
}

/// Start `waterline hook warm` in the background, unless one is running: its lock was touched less than
/// `cache::STALE` ago (a read touches it after each worktree, so a killed one stops blocking soon).
pub fn spawn_warm(root: &Path, config: Option<&Path>) -> Result<()> {
    let state = state_dir(root)?;
    if age(&state.join(WARMING)).is_some_and(|a| a < crate::cache::STALE.as_secs()) {
        return Ok(());
    }
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.args(["hook", "warm", "--repo"]).arg(root);
    if let Some(c) = config {
        cmd.arg("--config").arg(c);
    }
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    // The lock is taken here, so a second hook a moment later does not start another read.
    std::fs::create_dir_all(&state)?;
    std::fs::write(state.join(WARMING), "")?;
    cmd.spawn()?;
    Ok(())
}

/// Read what the other worktrees active in the last day change, and keep it for the edit hook. The list is written
/// after each worktree (most recently active first), so an edit meanwhile already sees the first ones.
pub fn warm(root: &Path, config: Option<&Path>) -> Result<()> {
    let state = state_dir(root)?;
    std::fs::create_dir_all(&state)?;
    let lock = state.join(WARMING);
    std::fs::write(&lock, "")?;
    // Written whole, then renamed, so the edit hook never reads half a file.
    let tmp = state.join(format!("{OTHERS}.{}", std::process::id()));
    let keep = |list: &[&crate::conflicts::Other], complete: bool| -> Result<()> {
        std::fs::write(&tmp, serde_json::to_string(&json!({ "complete": complete, "others": list }))?)?;
        std::fs::rename(&tmp, state.join(OTHERS))?;
        // Still alive: the lock stays fresh.
        std::fs::write(&lock, "")?;
        Ok(())
    };
    let done = crate::conflicts::others(root, config, crate::conflicts::DAY, |list, complete| {
        let _ = keep(list, complete);
    })
    .and_then(|o| keep(&o.iter().collect::<Vec<_>>(), true));
    let _ = std::fs::remove_file(&lock);
    // What sessions were told: kept two days.
    for e in std::fs::read_dir(state.join(SAID)).into_iter().flatten().flatten() {
        if age(&e.path()).is_some_and(|a| a > 2 * crate::conflicts::DAY) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    done
}

/// Before an edit of `rel`: which other active worktrees change its code, build on it, or change code it uses, each
/// said once per session. At most three lines. Reads the kept summaries only; when they are old or the read did not
/// finish, starts a fresh read. A finding the kept list does not hold yet (the read is still going, or the other
/// worktree changed since) is not marked as said: it goes out on a later edit of the file.
pub fn others_text(root: &Path, config: Option<&Path>, input: &Value, files: &[String]) -> Result<Vec<String>> {
    let path = state_dir(root)?.join(OTHERS);
    let kept: Option<Kept> = std::fs::read(&path).ok().and_then(|t| serde_json::from_slice(&t).ok());
    if age(&path).is_none_or(|a| a > FRESH) || kept.as_ref().is_some_and(|k| !k.complete) {
        spawn_warm(root, config)?;
    }
    let Some(Kept { others, .. }) = kept else { return Ok(Vec::new()) };
    let said = said_file(root, input)?;
    let mut out = Vec::new();
    for rel in files {
        if let Some(text) = others_on(&others, &said, rel, files.len() > 1)? {
            out.push(text);
        }
    }
    Ok(out)
}

/// The name in an id, `file:name`: `Cart::total` holds colons of its own.
fn name_in(id: &str) -> &str {
    match id.split_once(".rs:") {
        Some((_, name)) => name,
        None => id.rsplit(':').next().unwrap_or(id),
    }
}

/// What the other worktrees in `others` do to `rel`, not yet said in this session. `named`: say which file, when
/// one edit changes several.
fn others_on(others: &[crate::conflicts::Other], said: &Path, rel: &str, named: bool) -> Result<Option<String>> {
    let prefix = format!("{rel}:");
    let short = |ids: Vec<&String>| {
        let names: Vec<&str> = ids.iter().map(|i| name_in(i)).collect();
        if names.len() > 3 { format!("{} and {} more", names[..3].join(", "), names.len() - 3) } else { names.join(", ") }
    };
    let mut lines = Vec::new();
    for o in others {
        let same: Vec<&String> = o.changed.iter().filter(|i| i.starts_with(&prefix)).collect();
        let used: Vec<&String> = o.uses.iter().filter(|i| i.starts_with(&prefix)).collect();
        let line = if !same.is_empty() {
            format!("{} also changes {}", o.name, short(same))
        } else if !used.is_empty() {
            format!("{}'s change uses {} from this file", o.name, short(used))
        } else if o.dependents.iter().any(|f| f == rel) {
            format!("{} changes code this file uses ({})", o.name, short(o.changed.iter().take(4).collect()))
        } else {
            continue;
        };
        lines.push(line);
    }
    lines.retain(|l| !was_said(said, &format!("{rel}\t{l}")));
    if lines.is_empty() {
        return Ok(None);
    }
    let more = lines.len().saturating_sub(3);
    lines.truncate(3);
    for l in &lines {
        mark_said(said, &format!("{rel}\t{l}"))?;
    }
    if more > 0 {
        lines.push(format!("(+{more} more worktrees; `waterline --conflicts` for detail)"));
    }
    let what = if named { rel } else { "this file" };
    Ok(Some(format!("Waterline: other active worktrees touch {what}.\n  {}", lines.join("\n  "))))
}

/// The most parts one edit hook says: a patch that changes many files gets the first few and a line for the rest.
pub const MOST_SAID: usize = 4;

/// The parts said before one edit, joined, at most [`MOST_SAID`] of them.
pub fn batch(mut said: Vec<String>) -> String {
    let more = said.len().saturating_sub(MOST_SAID);
    said.truncate(MOST_SAID);
    if more > 0 {
        said.push(format!("(+{more} more not shown: this patch changes many files; `waterline FILE...` for its full impact)"));
    }
    said.join("\n")
}

/// Run by the hook at commit or stop: the event and the message to give the agent, if any.
pub fn speak(
    root: &Path,
    action: HookAction,
    input: &Value,
    rep: &Report,
    changed: &[Changed],
    skipped: &[Skipped],
    impact: &Impact,
    // The same change with its dictionaries counted apart: what is said.
    apart: &Apart,
    base: &str,
) -> Result<Option<(&'static str, String)>> {
    if input["stop_hook_active"] == true {
        return Ok(None); // the agent is already continuing because of a stop hook
    }
    let state = state_dir(root)?;
    std::fs::create_dir_all(&state)?;
    let report = state.join("report.json");
    std::fs::write(
        &report,
        serde_json::to_string_pretty(&rep.impact_value(changed, skipped, impact))?,
    )?;
    let last = state.join("last");
    let Some((brief, broad)) = rep.brief_text(apart, Some(base)) else {
        let _ = std::fs::remove_file(&last); // the next result is new again
        return Ok(None);
    };
    let event = match action {
        HookAction::Commit if broad => "PreToolUse",
        HookAction::Stop => "Stop",
        _ => return Ok(None),
    };
    // The same summary for the same changed files: said already.
    let key = changed.iter().map(|c| c.file.as_str()).collect::<Vec<_>>().join("\n") + "\n" + &brief;
    if std::fs::read_to_string(&last).is_ok_and(|l| l == key) {
        return Ok(None);
    }
    std::fs::write(&last, &key)?;
    let hint = match &apart.hint {
        Some(h) if first_time(root, input, h)? => format!("\n{h}"),
        _ => String::new(),
    };
    Ok(Some((event, format!("{brief}{hint}\nFull report: {}", report.display()))))
}

/// Said once: false when `text` is what `name` said last time.
pub fn new_text(root: &Path, name: &str, text: &str) -> Result<bool> {
    let path = state_dir(root)?.join(name);
    if std::fs::read_to_string(&path).is_ok_and(|l| l == text) {
        return Ok(false);
    }
    std::fs::create_dir_all(state_dir(root)?)?;
    std::fs::write(&path, text)?;
    Ok(true)
}

pub fn state_dir(root: &Path) -> Result<PathBuf> {
    Ok(crate::diff::git_dir(root)?.join("waterline"))
}

/// What `configure` adds, for people and agents to see.
pub const ENTRIES: [&str; 4] = [
    "SessionStart: `waterline hook start` (what waterline checks, in a few lines; reads the other active worktrees in the background)",
    "PreToolUse on edits: `waterline hook edit` (other worktrees on this file, and what a screen is made of, once each)",
    "PreToolUse on `git commit`: `waterline hook commit` (only when a change is broad or the feature map gains a violation)",
    "Stop, Claude Code only: `waterline hook stop` (a short impact summary before the agent reports done)",
];

pub const CODEX: &str = ".codex/hooks.json";

/// The names Codex shows for the session start, edit and commit hooks.
pub const CODEX_NAMES: [&str; 3] = ["Waterline · Start session", "Waterline · Check edit impact", "Waterline · Check commit impact"];

use crate::diff::common_dir;

/// True when `root` is a worktree of the repo whose git common directory is `within`.
pub fn is_within(root: &Path, within: &Path) -> bool {
    common_dir(root).is_ok_and(|d| within.canonicalize().is_ok_and(|w| w == d))
}

/// Add the hook to (or remove it from) the Claude Code and Codex settings, leaving every other setting as it is:
/// this checkout's (`.claude/settings.local.json`, `.codex/hooks.json`) or, with `global`, the user's, limited to
/// this repo's worktrees. `config`: a config file outside the default place, passed on to the hook's commands.
/// Returns the files written.
pub fn configure(root: &Path, install: bool, config: Option<&Path>, global: bool) -> Result<Vec<PathBuf>> {
    let home = PathBuf::from(std::env::var("HOME").context("HOME is not set")?);
    let (claude, codex) = if global {
        (home.join(".claude/settings.json"), home.join(".codex/hooks.json"))
    } else {
        (root.join(SETTINGS), root.join(CODEX))
    };
    let exe = std::env::current_exe()?.canonicalize()?;
    let mut with = match config {
        Some(c) => format!(" --config \"{}\"", c.canonicalize()?.display()),
        None => String::new(),
    };
    if global {
        with += &format!(" --within \"{}\"", common_dir(root)?.display());
    }
    let cmd = |a: &str| format!("\"{}\" hook {a}{with}", exe.display());
    let start = json!({ "hooks": [{ "type": "command", "command": cmd("start"), "timeout": 10 }] });
    // On every shell command, not only `git commit *`: a commit can also be `git -C DIR commit` or follow a `cd`.
    // The hook itself returns at once for any other command.
    let commit = json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": cmd("commit"), "timeout": 60 }] });
    let edit = |m: &str| json!({ "matcher": m, "hooks": [{ "type": "command", "command": cmd("edit"), "timeout": 30 }] });
    let claude_entries = vec![
        ("SessionStart", start.clone()),
        ("PreToolUse", edit("Edit|MultiEdit|Write")),
        ("PreToolUse", commit.clone()),
        ("Stop", json!({ "hooks": [{ "type": "command", "command": cmd("stop"), "timeout": 60 }] })),
    ];
    // Codex's Stop can only answer by making the agent go on, so the summary stays a Claude Code hook.
    // Codex's `/hooks` titles each handler with its `statusMessage`, "Unnamed hook" without one.
    let named = |mut entry: Value, name: &str| {
        entry["hooks"][0]["statusMessage"] = json!(name);
        entry
    };
    let codex_entries = vec![
        ("SessionStart", named(start, CODEX_NAMES[0])),
        ("PreToolUse", named(edit("apply_patch|Edit|Write"), CODEX_NAMES[1])),
        ("PreToolUse", named(commit, CODEX_NAMES[2])),
    ];
    write_hooks(&claude, install, &claude_entries)?;
    write_hooks(&codex, install, &codex_entries)?;
    Ok(vec![claude, codex])
}

fn write_hooks(path: &Path, install: bool, entries: &[(&str, Value)]) -> Result<()> {
    let mut settings: Value = match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))?,
        Err(_) => json!({}),
    };
    remove_ours(&mut settings);
    if install {
        let hooks = settings
            .as_object_mut()
            .context("settings is not a JSON object")?
            .entry("hooks")
            .or_insert_with(|| json!({}));
        for (event, entry) in entries {
            push(hooks, event, entry.clone())?;
        }
    }
    if let Some(h) = settings.get("hooks").and_then(Value::as_object)
        && h.is_empty()
    {
        settings.as_object_mut().unwrap().remove("hooks");
    }
    // Nothing left: remove the file rather than leave an empty one behind.
    if settings.as_object().is_some_and(|o| o.is_empty()) {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(&settings)? + "\n")?;
    Ok(())
}

fn push(hooks: &mut Value, event: &str, entry: Value) -> Result<()> {
    hooks
        .as_object_mut()
        .context("`hooks` in the settings is not a JSON object")?
        .entry(event)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .with_context(|| format!("`hooks.{event}` in the settings is not a list"))?
        .push(entry);
    Ok(())
}

fn is_ours(entry: &Value) -> bool {
    entry["hooks"].as_array().is_some_and(|hs| {
        hs.iter().any(|h| {
            h["command"]
                .as_str()
                .is_some_and(|c| c.contains("waterline") && c.split_whitespace().skip_while(|w| *w != "hook").nth(1).is_some_and(|a| ["start", "edit", "commit", "stop"].contains(&a)))
        })
    })
}

/// Drop the entries this command added, and any event list it leaves empty.
fn remove_ours(settings: &mut Value) {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    let mut emptied = Vec::new();
    for (event, list) in hooks.iter_mut() {
        if let Some(l) = list.as_array_mut() {
            let before = l.len();
            l.retain(|e| !is_ours(e));
            if l.is_empty() && before > 0 {
                emptied.push(event.clone());
            }
        }
    }
    for event in emptied {
        hooks.remove(&event);
    }
    if hooks.is_empty() {
        settings.as_object_mut().map(|s| s.remove("hooks"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_keeps_other_hooks() {
        let mut s = json!({
            "model": "x",
            "hooks": {
                "Stop": [
                    { "hooks": [{ "type": "command", "command": "\"/bin/waterline\" hook stop" }] },
                    { "hooks": [{ "type": "command", "command": "notify" }] }
                ],
                "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "\"/bin/waterline\" hook commit" }] }]
            }
        });
        remove_ours(&mut s);
        assert_eq!(s, json!({
            "model": "x",
            "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "notify" }] }] }
        }));
    }
}

/// Whether a shell command runs `git commit`, and in which directory: `Some(None)` for the current one,
/// `Some(Some(dir))` for `git -C DIR commit` or after `cd DIR &&`. Quotes are honoured; `$()` and escapes are not.
pub fn commit_dir(command: &str) -> Option<Option<String>> {
    // Split into simple commands (at `;`, `&`, `|`, newlines and parentheses outside quotes), each into words.
    let mut parts: Vec<Vec<String>> = vec![Vec::new()];
    let (mut word, mut quote, mut open) = (String::new(), None::<char>, false);
    for c in command.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => (quote, open) = (Some(c), true),
            (None, c) if c.is_whitespace() || ";&|()".contains(c) => {
                if open || !word.is_empty() {
                    parts.last_mut().unwrap().push(std::mem::take(&mut word));
                    open = false;
                }
                if c != ' ' && c != '\t' {
                    parts.push(Vec::new());
                }
            }
            (None, c) => word.push(c),
        }
    }
    if open || !word.is_empty() {
        parts.last_mut().unwrap().push(word);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let join = |prev: Option<String>, d: &str| -> Option<String> {
        let d = match d.strip_prefix('~') {
            Some(rest) => format!("{home}{rest}"),
            None => d.to_string(),
        };
        Some(match prev {
            Some(p) if !d.starts_with('/') => format!("{p}/{d}"),
            _ => d,
        })
    };
    let mut dir: Option<String> = None;
    for words in &parts {
        // Skip what may come before the command itself: `then`, `!`, `env`, variable assignments.
        let words: Vec<&str> = words
            .iter()
            .map(String::as_str)
            .skip_while(|w| ["then", "do", "else", "!", "{", "env", "command"].contains(w) || (w.contains('=') && !w.starts_with('-')))
            .collect();
        let Some((&first, rest)) = words.split_first() else { continue };
        if first == "cd" {
            match rest.first() {
                Some(&"-") | None => dir = None,
                Some(d) => dir = join(dir, d),
            }
            continue;
        }
        if first != "git" {
            continue;
        }
        let mut at = dir.clone();
        let mut i = 0;
        while i < rest.len() {
            match rest[i] {
                "-C" => {
                    if let Some(d) = rest.get(i + 1) {
                        at = join(at, d);
                    }
                    i += 2;
                }
                "-c" => i += 2,
                w if w.starts_with('-') => i += 1,
                "commit" => return Some(at),
                _ => break,
            }
        }
    }
    None
}

#[cfg(test)]
mod commit_tests {
    use super::commit_dir;
    #[test]
    fn finds_the_commit_and_its_directory() {
        assert_eq!(commit_dir("git commit -m x"), Some(None));
        assert_eq!(commit_dir("git -C ../wt commit -qm 'a b'"), Some(Some("../wt".into())));
        assert_eq!(commit_dir("cd /tmp/wt && git add -A && git commit -m x"), Some(Some("/tmp/wt".into())));
        assert_eq!(commit_dir("cd a && git -C b commit"), Some(Some("a/b".into())));
        assert_eq!(commit_dir("git -c user.name=x commit"), Some(None));
        assert_eq!(commit_dir("ls; git status"), None);
        assert_eq!(commit_dir("echo git commit"), None);
        assert_eq!(commit_dir("git log --grep commit"), None);
        assert_eq!(commit_dir("git -C \"a b\" commit"), Some(Some("a b".into())));
        assert_eq!(commit_dir("if x; then git commit -m 'y'; fi"), Some(None));
        assert_eq!(commit_dir("GIT_AUTHOR_NAME=x git commit"), Some(None));
        assert_eq!(commit_dir("(cd sub && git commit)"), Some(Some("sub".into())));
        assert_eq!(commit_dir("git commit-tree x"), None);
        assert_eq!(commit_dir("echo 'git commit'"), None);
        assert!(commit_dir("cd ~/wt && git commit").unwrap().unwrap().ends_with("/wt"));
    }
}
