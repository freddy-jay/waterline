//! `--conflicts --prs`: the open pull requests of the repo the checkout came from, as change sets. The only part of
//! waterline that uses the network: it lists them over GitHub's REST API (`gh api`, else `curl`), then fetches their
//! commits with git. It adds no branch, ref or registered worktree: a commit is read from a private checkout that is
//! removed once its graph is built. Anything it cannot list or fetch is an error, never "no conflicts".

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::diff;

pub struct Pr {
    pub number: u64,
    /// The branch it comes from; `None` when it was named, not listed.
    pub branch: Option<String>,
    pub head: String,
    pub url: Option<String>,
    pub draft: Option<bool>,
}

pub struct Prs {
    /// `owner/repo`, or the remote's name when the pull requests were named.
    pub repo: String,
    /// The base branch, just fetched (`origin/main`).
    pub base: String,
    pub list: Vec<Pr>,
    /// Open ones left out by `--since`.
    pub older: usize,
}

/// Lists (all the open ones, or only `named`) and fetches them, with the base branch and its history: `base`, else
/// the remote's default. `since`: only those updated in this many seconds.
pub fn fetch(root: &Path, named: &[u64], since: Option<u64>, base: Option<&str>) -> Result<Prs> {
    let remote = remote(root)?;
    let (repo, mut list, older) = if named.is_empty() {
        let repo = Repo::of(root, &remote)?;
        let (list, older) = repo.open(since).with_context(|| {
            format!(
                "could not list the open pull requests of {}, so nothing was compared (sign in with `gh auth login`, \
                 set GH_TOKEN, or name them: --prs 12,15)",
                repo.name
            )
        })?;
        (repo.name, list, older)
    } else {
        let mut ns = named.to_vec();
        ns.sort_unstable();
        ns.dedup();
        let pr = |number| Pr { number, branch: None, head: String::new(), url: None, draft: None };
        (remote.clone(), ns.into_iter().map(pr).collect(), 0)
    };
    let failed = |what: &str| format!("could not {what} the pull requests from {remote}, so nothing was compared");
    let base = base.map(|b| b.strip_prefix(&format!("{remote}/")).unwrap_or(b));
    // The heads as they are now, and the base branch: one call, which needs no API.
    let mut args = vec!["ls-remote".to_string(), "--symref".into(), remote.clone(), "HEAD".into()];
    args.extend(list.iter().map(|p| format!("refs/pull/{}/head", p.number)));
    args.extend(base.map(|b| format!("refs/heads/{b}")));
    let refs = net_git(root, &args).with_context(|| failed("read"))?;
    let sha_of = |name: &str| refs.lines().find_map(|l| l.split_once('\t').filter(|(_, r)| *r == name)).map(|(sha, _)| sha);
    let branch = match base {
        Some(b) if sha_of(&format!("refs/heads/{b}")).is_none() => bail!("{remote} has no branch {b} (`base` in waterline.toml)"),
        Some(b) => b,
        None => refs
            .lines()
            .find_map(|l| l.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD"))
            .ok_or_else(|| anyhow!("{remote} names no default branch: set `base` in waterline.toml"))?,
    };
    for p in &mut list {
        let sha = sha_of(&format!("refs/pull/{}/head", p.number));
        p.head = sha.ok_or_else(|| anyhow!("{remote} has no pull request #{}", p.number))?.to_string();
    }
    let base = format!("{remote}/{branch}");
    let mut args: Vec<String> =
        ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules"].map(String::from).into();
    // Without the full history, git finds no fork point, or a wrong one.
    if diff::common_dir(root)?.join("shallow").exists() {
        eprintln!("waterline: this clone is shallow: fetching its full history, once");
        args.push("--unshallow".into());
    }
    args.extend([remote.clone(), format!("+refs/heads/{branch}:refs/remotes/{base}")]);
    args.extend(list.iter().map(|p| p.head.clone()));
    net_git(root, &args).with_context(|| failed("fetch"))?;
    Ok(Prs { repo, base, list, older })
}

/// Git over the network: never asks for a password, as nobody may be there to answer.
fn net_git(root: &Path, args: &[String]) -> Result<String> {
    let mut c = Command::new("git");
    c.args(args).current_dir(root).env("GIT_TERMINAL_PROMPT", "0");
    output(c, None)
}

fn output(mut c: Command, input: Option<&str>) -> Result<String> {
    let name = c.get_program().to_string_lossy().into_owned();
    c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().with_context(|| format!("running {name}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        // It can exit before it reads: its own error says why.
        let _ = stdin.write_all(text.as_bytes());
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("{name}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The remote whose pull requests are meant: the one `gh repo set-default` chose, else `upstream` (in a fork's clone,
/// `origin` is the fork), else `origin`, else the only one.
fn remote(root: &Path) -> Result<String> {
    if let Ok(set) = diff::git(root, &["config", "--get-regexp", r"^remote\..*\.gh-resolved$"])
        && let Some(r) = set.lines().find_map(|l| l.strip_prefix("remote.")?.strip_suffix(".gh-resolved base"))
    {
        return Ok(r.to_string());
    }
    let text = diff::git(root, &["remote"])?;
    let all: Vec<&str> = text.lines().collect();
    ["upstream", "origin"]
        .into_iter()
        .find(|r| all.contains(r))
        .or(if let [one] = all[..] { Some(one) } else { None })
        .map(String::from)
        .ok_or_else(|| anyhow!("--prs: no remote to read pull requests from (`git remote add origin URL`)"))
}

/// A repo on GitHub (or GitHub Enterprise).
struct Repo {
    host: String,
    /// `owner/repo`.
    name: String,
}

impl Repo {
    /// From `GH_REPO` (`[HOST/]OWNER/REPO`, as `gh` reads it), else the remote's URL.
    fn of(root: &Path, remote: &str) -> Result<Repo> {
        if let Some(r) = std::env::var("GH_REPO").ok().filter(|r| !r.is_empty()) {
            let full = if r.matches('/').count() == 1 { format!("github.com/{r}") } else { r.clone() };
            return Repo::parse(&format!("https://{full}")).ok_or_else(|| anyhow!("GH_REPO={r}: write OWNER/REPO"));
        }
        let url = diff::git(root, &["config", "--get", &format!("remote.{remote}.url")])?;
        Repo::parse(&url).ok_or_else(|| {
            anyhow!("--prs: the URL of the remote {remote} is not a GitHub repo; set GH_REPO=OWNER/REPO, or name them: --prs 12,15")
        })
    }

    /// `https://host/owner/repo.git`, `ssh://git@host:22/owner/repo` or `git@host:owner/repo.git`.
    fn parse(url: &str) -> Option<Repo> {
        let (host, path) = match url.split_once("://") {
            Some(("file", _)) => return None,
            Some((_, rest)) => rest.split_once('/')?,
            None => url.split_once(':')?,
        };
        let host = host.rsplit('@').next()?.split(':').next()?;
        let path = path.trim_matches('/');
        let (owner, repo) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
        // They go into an API path.
        let plain = |s: &str| !s.is_empty() && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
        (plain(host) && plain(owner) && plain(repo))
            .then(|| Repo { host: host.to_ascii_lowercase(), name: format!("{owner}/{repo}") })
    }

    /// The open pull requests, by number, and how many `since` left out.
    fn open(&self, since: Option<u64>) -> Result<(Vec<Pr>, usize)> {
        const PAGE: usize = 100;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
        let from = since.map(|s| iso(now.saturating_sub(s)));
        let (mut out, mut older) = (Vec::new(), 0);
        for page in 1.. {
            let path = format!("repos/{}/pulls?state=open&per_page={PAGE}&page={page}", self.name);
            let v: Value = serde_json::from_str(&self.get(&path)?).context("GitHub's answer is not JSON")?;
            let items = v.as_array().ok_or_else(|| anyhow!("GitHub's answer is not a list"))?;
            for p in items {
                let number = p["number"].as_u64().ok_or_else(|| anyhow!("a pull request without a number"))?;
                // Both are UTC as `2026-01-02T03:04:05Z`: text order is time order.
                if from.as_deref().is_some_and(|f| p["updated_at"].as_str().is_some_and(|u| u < f)) {
                    older += 1;
                    continue;
                }
                out.push(Pr {
                    number,
                    branch: p["head"]["ref"].as_str().map(String::from),
                    head: String::new(),
                    url: p["html_url"].as_str().map(String::from),
                    draft: p["draft"].as_bool(),
                });
            }
            if items.len() < PAGE {
                break;
            }
        }
        // One that moved between pages is listed twice.
        out.sort_by_key(|p| p.number);
        out.dedup_by_key(|p| p.number);
        Ok((out, older))
    }

    /// One API read: through `gh`, which knows the user's sign-in, else `curl` with a token from the environment, or
    /// none (enough for a public repo).
    fn get(&self, path: &str) -> Result<String> {
        let mut gh = Command::new("gh");
        gh.args(["api", "--hostname", &self.host, path]);
        let by_gh = match output(gh, None) {
            Ok(text) => return Ok(text),
            Err(e) => e,
        };
        let public = self.host == "github.com";
        let api = if public { "https://api.github.com".into() } else { format!("https://{}/api/v3", self.host) };
        // As `gh` does: a github.com token is never sent to another host.
        let vars = if public { ["GH_TOKEN", "GITHUB_TOKEN"] } else { ["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"] };
        let token = vars.iter().find_map(|v| std::env::var(v).ok().filter(|t| !t.is_empty() && !t.contains(['"', '\\', '\n'])));
        // Through stdin: arguments are visible to every process.
        let auth = token.map(|t| format!("header = \"Authorization: Bearer {t}\"\n")).unwrap_or_default();
        let mut curl = Command::new("curl");
        curl.args(["-sS", "--fail", "--max-time", "30", "-A", "waterline", "-H", "Accept: application/vnd.github+json"]);
        curl.args(["--config", "-", &format!("{api}/{path}")]);
        output(curl, Some(&auth)).map_err(|e| anyhow!("{by_gh:#}; {e:#}"))
    }
}

/// Seconds since 1970 as `YYYY-MM-DDThh:mm:ssZ` (Howard Hinnant's `civil_from_days`, for dates after 1970).
fn iso(secs: u64) -> String {
    let (days, s) = (secs / 86_400 + 719_468, secs % 86_400);
    let (era, doe) = (days / 146_097, days % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + u64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// A commit's files, checked out where `git worktree list`, the hook and other runs do not see them; removed when
/// dropped. Its own `HEAD` and index sit next to them, and the rest is the repo's own git directory.
pub struct Tree {
    dir: PathBuf,
}

impl Tree {
    pub fn checkout(common: &Path, head: &str) -> Result<Tree> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let all = common.join("waterline").join("prs");
        std::fs::create_dir_all(&all)?;
        let dir = all.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        // One a killed run with this process id left.
        let _ = std::fs::remove_dir_all(&dir);
        let tree = Tree { dir };
        let git = tree.dir.join("git");
        std::fs::create_dir_all(&git)?;
        std::fs::create_dir_all(tree.files())?;
        std::fs::write(git.join("HEAD"), format!("{head}\n"))?;
        std::fs::write(git.join("commondir"), format!("{}\n", common.display()))?;
        std::fs::write(tree.files().join(".git"), format!("gitdir: {}\n", git.display()))?;
        let mut c = Command::new("git");
        // `reset` runs no checkout hook. Large files are not read, so they are not downloaded.
        c.args(["-c", "core.fsmonitor=false", "reset", "--hard", "--quiet"]).current_dir(tree.files()).env("GIT_LFS_SKIP_SMUDGE", "1");
        output(c, None)?;
        Ok(tree)
    }

    pub fn files(&self) -> PathBuf {
        self.dir.join("files")
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Removes checkouts that a killed run left more than a day ago.
pub fn prune(common: &Path) {
    for e in std::fs::read_dir(common.join("waterline").join("prs")).into_iter().flatten().flatten() {
        let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if age.is_some_and(|a| a.as_secs() > super::DAY) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_from_a_remote_url() {
        let of = |u: &str| Repo::parse(u).map(|r| format!("{} {}", r.host, r.name));
        for u in [
            "https://github.com/acme/app.git",
            "https://user:token@github.com/acme/app",
            "git@github.com:acme/app.git",
            "ssh://git@github.com:22/acme/app.git/",
        ] {
            assert_eq!(of(u).as_deref(), Some("github.com acme/app"), "{u}");
        }
        assert_eq!(of("https://git.acme.dev/web/app.js").as_deref(), Some("git.acme.dev web/app.js"));
        for u in ["/srv/app.git", "../app", "file:///srv/acme/app", "https://github.com/acme/app/extra", "https://github.com/acme/a?b"] {
            assert_eq!(of(u), None, "{u}");
        }
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso(1_798_761_599), "2026-12-31T23:59:59Z");
    }
}
