//! Git history for a worker's governed *document* surfaces — the cas side
//! of the engine (docs/plans/persistence-architecture.md, GOVERNED).
//!
//! One bare repo per (worker, surface), each versioning a single document:
//! the task partition and the worker's config today. Adding a surface is a
//! `Surface` constant, not new machinery — the first step of collapsing the
//! per-surface implementations into one engine.
//!
//! Stage A: the partition file stays the live document and every existing
//! write path is unchanged; each committed state is *also* recorded as a
//! commit on `main` in a host-owned bare repo. That buys the properties the
//! design wants from a governed document surface — attested history
//! ("which run changed the plan, when, and why"), point-in-time recovery,
//! and a commit id that a later stage can promote into the check-and-set
//! precondition in place of the integer version.
//!
//! Every mutation lands here — the worker's `set_tasks` and `file_task`,
//! AND the host's own lifecycle writes (claim, finish, recurrence spawn,
//! requeue) — because the single `save` choke point in tms.rs calls it. The
//! host is just another writer of this surface, which is exactly the test
//! the engine design has to pass.
//!
//! No worktree and no temp clone: plumbing commands (hash-object, mktree,
//! commit-tree, update-ref) write straight into the bare repo, so a commit
//! costs four short git invocations and nothing lands outside the repo.

use crate::paths;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A governed document surface: where its canonical lives under the
/// worker's data dir, and the name the document carries in the tree.
#[derive(Clone, Copy)]
pub struct Surface {
    pub dir: &'static str,
    pub file: &'static str,
}

/// The task partition (work/tms.rs) — written by the worker's set_tasks and
/// file_task AND by the host's lifecycle passes.
pub const SCHEDULE: Surface = Surface {
    dir: "schedule",
    file: "schedule.json",
};

/// The worker's own config (`workers/<name>/worker.toml`), edited through
/// the file_update action.
pub const CONFIG: Surface = Surface {
    dir: "config",
    file: "worker.toml",
};

pub fn repo_path(worker: &str, surface: Surface) -> PathBuf {
    paths::worker_data_dir(worker)
        .join(surface.dir)
        .join("repo.git")
}

/// Record `text` as the new state of the worker's schedule. Returns the new
/// commit id. Callers treat failure as non-fatal: the live document has
/// already been written atomically, and a missed commit costs history for
/// that revision, never state.
pub fn commit(
    worker: &str,
    surface: Surface,
    text: &str,
    reason: &str,
    run_id: Option<&str>,
) -> Result<String, String> {
    let repo = ensure_repo(worker, surface)?;
    let blob = hash_object(&repo, text)?;
    let tree = mktree(&repo, &blob, surface.file)?;
    let parent = head(&repo);
    // An unchanged tree is not a revision — lifecycle passes that touch
    // nothing shouldn't pad the history.
    if let Some(parent) = &parent {
        if tree_of(&repo, parent).as_deref() == Some(tree.as_str()) {
            return Ok(parent.clone());
        }
    }
    let message = match run_id {
        Some(run) if !run.is_empty() => format!("{reason}\n\nrun: {run}\n"),
        _ => format!("{reason}\n"),
    };
    let commit = commit_tree(&repo, &tree, parent.as_deref(), &message)?;
    update_ref(&repo, &commit, parent.as_deref())?;
    Ok(commit)
}

/// The current head of `main`, if the repo exists and has one. This is the
/// commit id that a later stage promotes into the cas precondition.
#[allow(dead_code)] // read side landed ahead of the cas precondition that calls it
pub fn head_commit(worker: &str, surface: Surface) -> Option<String> {
    let repo = repo_path(worker, surface);
    repo.is_dir().then(|| head(&repo)).flatten()
}

/// The schedule as of a commit — point-in-time recovery, and how an
/// operator answers "what did the plan look like before that run".
#[allow(dead_code)] // read side landed ahead of the CLI that exposes it
pub fn read_at(worker: &str, surface: Surface, commit: &str) -> Result<String, String> {
    let repo = repo_path(worker, surface);
    if !repo.is_dir() {
        return Err(format!("no {} history for {worker}", surface.dir));
    }
    if !commit
        .bytes()
        .all(|b| b.is_ascii_hexdigit() || b == b'^' || b == b'~' || b.is_ascii_digit())
    {
        return Err(format!("not a commit id: {commit}"));
    }
    git(&repo, &["show", &format!("{commit}:{}", surface.file)])
}

fn ensure_repo(worker: &str, surface: Surface) -> Result<PathBuf, String> {
    let repo = repo_path(worker, surface);
    if repo.join("refs").is_dir() || repo.join("HEAD").is_file() {
        return Ok(repo);
    }
    if let Some(parent) = repo.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    git(
        Path::new("."),
        &[
            "init",
            "--bare",
            "--quiet",
            "--initial-branch=main",
            &repo.display().to_string(),
        ],
    )?;
    // Concurrent readers vs auto-gc repacks don't mix; the host gc's
    // explicitly if it ever needs to.
    git_dir(&repo, &["config", "gc.auto", "0"])?;
    Ok(repo)
}

fn hash_object(repo: &Path, text: &str) -> Result<String, String> {
    let mut child = Command::new("git")
        .arg(format!("--git-dir={}", repo.display()))
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run git hash-object: {e}"))?;
    child
        .stdin
        .as_mut()
        .ok_or("no stdin for git hash-object")?
        .write_all(text.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "git hash-object failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn mktree(repo: &Path, blob: &str, file: &str) -> Result<String, String> {
    let mut child = Command::new("git")
        .arg(format!("--git-dir={}", repo.display()))
        .arg("mktree")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run git mktree: {e}"))?;
    child
        .stdin
        .as_mut()
        .ok_or("no stdin for git mktree")?
        .write_all(format!("100644 blob {blob}\t{file}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "git mktree failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn commit_tree(
    repo: &Path,
    tree: &str,
    parent: Option<&str>,
    message: &str,
) -> Result<String, String> {
    let mut args: Vec<String> = vec!["commit-tree".into(), tree.into()];
    if let Some(parent) = parent {
        args.push("-p".into());
        args.push(parent.into());
    }
    args.push("-m".into());
    args.push(message.into());
    let out = Command::new("git")
        .arg(format!("--git-dir={}", repo.display()))
        .args(&args)
        // The host authors these commits — the worker's own attribution is
        // the run id in the message, not the git author.
        .env("GIT_AUTHOR_NAME", "Roster")
        .env("GIT_AUTHOR_EMAIL", "roster@roster.local")
        .env("GIT_COMMITTER_NAME", "Roster")
        .env("GIT_COMMITTER_EMAIL", "roster@roster.local")
        .output()
        .map_err(|e| format!("could not run git commit-tree: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git commit-tree failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Compare-and-swap on main: refuses if the ref moved since we read it.
fn update_ref(repo: &Path, commit: &str, parent: Option<&str>) -> Result<(), String> {
    let mut args: Vec<&str> = vec!["update-ref", "refs/heads/main", commit];
    if let Some(parent) = parent {
        args.push(parent);
    } else {
        args.push("");
    }
    git_dir(repo, &args).map(|_| ())
}

fn head(repo: &Path) -> Option<String> {
    git_dir(repo, &["rev-parse", "refs/heads/main"])
        .ok()
        .filter(|s| !s.is_empty())
}

fn tree_of(repo: &Path, commit: &str) -> Option<String> {
    git_dir(repo, &["rev-parse", &format!("{commit}^{{tree}}")]).ok()
}

fn git_dir(repo: &Path, args: &[&str]) -> Result<String, String> {
    let mut owned: Vec<String> = vec![format!("--git-dir={}", repo.display())];
    owned.extend(args.iter().map(|a| (*a).to_string()));
    run(Path::new("."), owned)
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    run(cwd, args.iter().map(|a| (*a).to_string()).collect())
}

fn run(cwd: &Path, args: Vec<String>) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(&args)
        .output()
        .map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_root<T>(f: impl FnOnce() -> T) -> T {
        let guard = crate::statefile::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("ROSTER_ROOT", dir.path());
        let out = f();
        drop(guard);
        out
    }

    #[test]
    fn commits_build_history_and_skip_no_ops() {
        with_root(|| {
            let first = commit(
                "dobby",
                SCHEDULE,
                "{\"version\":1}\n",
                "file_task",
                Some("run-1"),
            )
            .unwrap();
            let second = commit(
                "dobby",
                SCHEDULE,
                "{\"version\":2}\n",
                "set_tasks",
                Some("run-2"),
            )
            .unwrap();
            assert_ne!(first, second);
            assert_eq!(
                head_commit("dobby", SCHEDULE).as_deref(),
                Some(second.as_str())
            );

            // Same content again: no new revision, head unmoved.
            let repeat = commit(
                "dobby",
                SCHEDULE,
                "{\"version\":2}\n",
                "claim",
                Some("run-3"),
            )
            .unwrap();
            assert_eq!(repeat, second);

            // Point-in-time recovery reads the earlier state back.
            assert_eq!(
                read_at("dobby", SCHEDULE, &first).unwrap(),
                "{\"version\":1}"
            );

            // The message carries reason and run for attribution.
            let log = git_dir(
                &repo_path("dobby", SCHEDULE),
                &["log", "--format=%s %b", "-2"],
            )
            .unwrap();
            assert!(log.contains("set_tasks"), "{log}");
            assert!(log.contains("run: run-2"), "{log}");
            let count = git_dir(
                &repo_path("dobby", SCHEDULE),
                &["rev-list", "--count", "main"],
            )
            .unwrap();
            assert_eq!(count, "2");
        });
    }
}
