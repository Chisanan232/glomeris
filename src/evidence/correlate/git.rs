//! `git`-backed probe for whether a resource's containing directory is
//! inside a git working tree, and if so, its dirty/untracked/worktree
//! state.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use super::timeout::{run_with_timeout, CommandOutcome};
use super::GitState;
use crate::evidence::probe::{ProbeOutcome, ProbeReason};

pub trait GitProbe {
    /// `Observed(None)` means the probe ran successfully and determined
    /// `path` is genuinely not inside a git working tree — a complete,
    /// legitimate answer, not a missing one. `Unavailable(reason)` means
    /// the probe itself could not run to completion.
    fn state_of(&self, path: &Path, timeout: Duration) -> ProbeOutcome<Option<GitState>>;
}

/// Real [`GitProbe`] backed by the `git` CLI.
pub struct GitCliProbe;

impl GitProbe for GitCliProbe {
    fn state_of(&self, path: &Path, timeout: Duration) -> ProbeOutcome<Option<GitState>> {
        let toplevel = match run_git(path, &["rev-parse", "--show-toplevel"], timeout) {
            Ok(output) => output,
            Err(outcome) => return outcome,
        };

        if !toplevel.status.success() {
            // Only a confirmed absence of repository markers is a negative.
            // Permission, ownership, corruption and discovery-boundary errors
            // must not erase Git protections.
            return if genuine_non_repository(path, &toplevel) {
                ProbeOutcome::Observed(None)
            } else {
                ProbeOutcome::Unavailable(ProbeReason::Failed)
            };
        }
        let Ok(repo_root_str) = String::from_utf8(toplevel.stdout) else {
            return ProbeOutcome::Unavailable(ProbeReason::Failed);
        };
        let repo_root = PathBuf::from(repo_root_str.trim());
        if !repo_root.is_absolute() || repo_root_str.trim().contains('\n') {
            return ProbeOutcome::Unavailable(ProbeReason::Failed);
        }

        let filter_overrides = match neutralised_filter_drivers(&repo_root, timeout) {
            Ok(overrides) => overrides,
            Err(outcome) => return outcome,
        };
        let status = match run_git_with(
            &repo_root,
            &filter_overrides,
            // Submodules are not inspected: their status would run under the
            // submodule's own config and attributes, which are as untrusted as
            // this repository's. Their content is accounted for below.
            &[
                "status",
                "--porcelain",
                "--untracked-files=normal",
                "--ignore-submodules=dirty",
            ],
            timeout,
        ) {
            Ok(output) if output.status.success() => output,
            Ok(_) => return ProbeOutcome::Unavailable(ProbeReason::Failed),
            Err(outcome) => return outcome,
        };
        let (mut dirty, untracked) = parse_status_porcelain(&status.stdout);
        // Content inside a submodule was deliberately not inspected, so it
        // cannot be vouched for: a repository that records one is reported
        // dirty (the protective answer) rather than clean.
        match has_submodule(&repo_root, timeout) {
            Ok(true) => dirty = true,
            Ok(false) => {}
            Err(outcome) => return outcome,
        }

        let dirs = match run_git(
            &repo_root,
            &["rev-parse", "--git-dir", "--git-common-dir"],
            timeout,
        ) {
            Ok(output) if output.status.success() => output,
            Ok(_) => return ProbeOutcome::Unavailable(ProbeReason::Failed),
            Err(outcome) => return outcome,
        };
        let Some(dirs) = parse_git_dirs(&dirs.stdout, &repo_root) else {
            return ProbeOutcome::Unavailable(ProbeReason::Failed);
        };

        ProbeOutcome::Observed(Some(GitState {
            repo_root,
            common_dir: dirs.common_dir,
            dirty,
            untracked,
            worktree: dirs.linked_worktree,
        }))
    }
}

/// Runs `git -C <path> <args>` under `timeout`. `Ok` carries the raw
/// [`Output`] (caller still checks `status.success()` — git's own
/// nonzero-exit-is-a-real-error-vs-legitimate-answer distinction varies
/// by subcommand, so that judgment stays with the caller). `Err` carries
/// an already-final [`ProbeOutcome`] for a probe-level failure (tool
/// absent, timeout, spawn failure).
type GitRunResult = Result<Output, ProbeOutcome<Option<GitState>>>;

fn run_git(path: &Path, args: &[&str], timeout: Duration) -> GitRunResult {
    run_git_with(path, &[], args, timeout)
}

/// The scanned path is untrusted input: its own `.git/config` and attributes
/// must not make this probe execute anything (SPE-497). `core.fsmonitor` and
/// hooks are switched off for every call; `config_overrides` (`key=value`
/// pairs) neutralise the repository's filter drivers for `git status`.
fn run_git_with(
    path: &Path,
    config_overrides: &[String],
    args: &[&str],
    timeout: Duration,
) -> GitRunResult {
    let mut command = Command::new("git");
    command
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            // A missing object in a partial clone would otherwise be fetched
            // lazily through the repository's own promisor remote and
            // transport command.
            "-c",
            "protocol.allow=never",
        ])
        .args(
            config_overrides
                .iter()
                .flat_map(|pair| ["-c", pair.as_str()]),
        );
    command.arg("-C").arg(path).args(args);
    command
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        // Takes precedence over the repository's own `protocol.<name>.allow`,
        // which `-c protocol.allow=never` alone would not.
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("GIT_TERMINAL_PROMPT", "0");
    // Ambient invocation overrides describe another repository, not this path,
    // and inherited config injection must not reach the probe.
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        command.env_remove(variable);
    }
    match run_with_timeout(command, timeout) {
        CommandOutcome::NotFound => Err(ProbeOutcome::Unavailable(ProbeReason::ToolAbsent)),
        CommandOutcome::TimedOut => Err(ProbeOutcome::Unavailable(ProbeReason::TimedOut)),
        CommandOutcome::SpawnFailed => Err(ProbeOutcome::Unavailable(ProbeReason::Failed)),
        CommandOutcome::Completed(output) => Ok(output),
    }
}

/// Whether the index records a submodule (a gitlink entry, mode 160000).
fn has_submodule(
    repo_root: &Path,
    timeout: Duration,
) -> Result<bool, ProbeOutcome<Option<GitState>>> {
    let listing = run_git(repo_root, &["ls-files", "--stage", "-z"], timeout)?;
    if !listing.status.success() {
        return Err(ProbeOutcome::Unavailable(ProbeReason::Failed));
    }
    Ok(listing
        .stdout
        .split(|byte| *byte == 0)
        .any(|entry| entry.starts_with(b"160000 ")))
}

/// `git status` runs a repository's `filter.<name>.clean|process` command to
/// compare modified content, and the filter is chosen by attributes that the
/// repository (or its `.git/info/attributes`) controls. Reading the config
/// executes nothing, so list every configured filter name and override its
/// drivers with an empty command for the status call. A name that cannot be
/// passed safely as a `-c key=value` pair is a failed probe, never a skipped
/// override.
fn neutralised_filter_drivers(
    repo_root: &Path,
    timeout: Duration,
) -> Result<Vec<String>, ProbeOutcome<Option<GitState>>> {
    let listing = run_git(
        repo_root,
        &["config", "--name-only", "--get-regexp", r"^filter\."],
        timeout,
    )?;
    // Exit status 1 is git's "no matching key": nothing to neutralise.
    if listing.status.code() == Some(1) && listing.stdout.is_empty() {
        return Ok(Vec::new());
    }
    if !listing.status.success() {
        return Err(ProbeOutcome::Unavailable(ProbeReason::Failed));
    }
    let Ok(text) = String::from_utf8(listing.stdout) else {
        return Err(ProbeOutcome::Unavailable(ProbeReason::Failed));
    };
    let mut names = std::collections::BTreeSet::new();
    for key in text.lines() {
        let Some((name, _variable)) = key.strip_prefix("filter.").and_then(|k| k.rsplit_once('.'))
        else {
            continue;
        };
        if name.is_empty() || name.contains('=') {
            return Err(ProbeOutcome::Unavailable(ProbeReason::Failed));
        }
        names.insert(name.to_owned());
    }
    Ok(names
        .into_iter()
        .flat_map(|name| {
            let mut overrides: Vec<String> = ["clean", "smudge", "process"]
                .into_iter()
                .map(|variable| format!("filter.{name}.{variable}="))
                .collect();
            overrides.push(format!("filter.{name}.required=false"));
            overrides
        })
        .collect())
}

fn genuine_non_repository(path: &Path, output: &Output) -> bool {
    if output.status.code() != Some(128)
        || !output.stdout.is_empty()
        || !String::from_utf8_lossy(&output.stderr).starts_with("fatal: not a git repository ")
    {
        return false;
    }
    let Ok(canonical) = path.canonicalize() else {
        return false;
    };
    if !canonical.is_dir() {
        return false;
    }
    for ancestor in canonical.ancestors().take(256) {
        match std::fs::symlink_metadata(ancestor.join(".git")) {
            Ok(_) => return false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
        if ancestor.parent().is_none() {
            return true;
        }
    }
    false
}

/// `dirty` is true if any tracked change (staged or unstaged) is
/// present; `untracked` is true if any `??` (untracked file) line is
/// present. A repo can be untracked-only (dirty=false, untracked=true).
fn parse_status_porcelain(stdout: &[u8]) -> (bool, bool) {
    let text = String::from_utf8_lossy(stdout);
    let mut dirty = false;
    let mut untracked = false;
    for line in text.lines() {
        if line.starts_with("??") {
            untracked = true;
        } else if !line.is_empty() {
            dirty = true;
        }
    }
    (dirty, untracked)
}

/// The two facts `git rev-parse --git-dir --git-common-dir` carries.
struct GitDirs {
    /// Absolute path to the git directory shared by the whole worktree
    /// family. See [`GitState::common_dir`].
    common_dir: PathBuf,
    /// Whether `asked_from` is a `git worktree add` sibling rather than
    /// the main checkout.
    linked_worktree: bool,
}

/// `git rev-parse --git-dir --git-common-dir` prints one path per line.
/// In the main working copy of a repo they are identical; in a linked
/// worktree (`git worktree add`) `--git-dir` points at
/// `<main-repo>/.git/worktrees/<name>` while `--git-common-dir` points
/// at the shared `<main-repo>/.git` — so the two lines differing is the
/// signal that `asked_from` is a linked worktree, not the main checkout.
///
/// Both lines may be relative, and in practice the main-checkout case is:
/// git answers a bare `.git` there and absolute paths in a linked
/// worktree. They are relative to the directory git was *asked from*,
/// which is `asked_from` — so `common_dir` is resolved against it. A
/// relative `common_dir` kept as-is would be the string `.git` for every
/// repository on the machine, and HORO-1511 groups worktrees by this
/// value.
///
/// `None` when the output is not two non-empty lines. That is a probe
/// that did not answer, reported as `Unavailable` rather than as a main
/// checkout — "not a linked worktree" is a claim, and an unparsed answer
/// does not support it.
fn parse_git_dirs(stdout: &[u8], asked_from: &Path) -> Option<GitDirs> {
    let text = String::from_utf8_lossy(stdout);
    let mut lines = text.lines();
    let git_dir = lines.next().unwrap_or("").trim();
    let common_dir = lines.next().unwrap_or("").trim();
    if git_dir.is_empty() || common_dir.is_empty() {
        return None;
    }
    Some(GitDirs {
        // `join` returns the argument unchanged when it is already
        // absolute, so the linked-worktree case passes through.
        common_dir: asked_from.join(common_dir),
        linked_worktree: git_dir != common_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_status_porcelain_detects_dirty_and_untracked_independently() {
        assert_eq!(parse_status_porcelain(b""), (false, false));
        assert_eq!(parse_status_porcelain(b"?? new_file.txt\n"), (false, true));
        assert_eq!(parse_status_porcelain(b" M changed.txt\n"), (true, false));
        assert_eq!(
            parse_status_porcelain(b" M changed.txt\n?? new_file.txt\n"),
            (true, true)
        );
    }

    #[test]
    fn a_linked_worktree_is_recognised_and_keeps_the_shared_git_dir() {
        let dirs = parse_git_dirs(
            b"/repo/.git/worktrees/feature\n/repo/.git\n",
            Path::new("/repo-feature"),
        )
        .expect("two non-empty lines");

        assert!(dirs.linked_worktree);
        // Already absolute, so `asked_from` does not enter it.
        assert_eq!(dirs.common_dir, PathBuf::from("/repo/.git"));
    }

    #[test]
    fn the_main_checkout_is_not_a_linked_worktree() {
        let dirs =
            parse_git_dirs(b".git\n.git\n", Path::new("/repo")).expect("two non-empty lines");

        assert!(!dirs.linked_worktree);
    }

    /// The load-bearing conversion. Git answers a bare `.git` in a main
    /// checkout, so two unrelated repositories produce byte-identical
    /// output here — and HORO-1511 groups worktrees by `common_dir`. Left
    /// relative, every repository on the machine would look like one
    /// family.
    #[test]
    fn a_relative_common_dir_is_resolved_against_the_repo_it_came_from() {
        let one = parse_git_dirs(b".git\n.git\n", Path::new("/work/alpha")).expect("two lines");
        let other = parse_git_dirs(b".git\n.git\n", Path::new("/work/beta")).expect("two lines");

        assert_eq!(one.common_dir, PathBuf::from("/work/alpha/.git"));
        assert_ne!(
            one.common_dir, other.common_dir,
            "two unrelated main checkouts must not share a family key"
        );
    }

    /// Unparsed output is not an answer. Before HORO-1511 this returned
    /// `false`, i.e. "a main checkout" — a claim the output does not
    /// support.
    #[test]
    fn malformed_output_is_not_an_answer() {
        assert!(parse_git_dirs(b"", Path::new("/repo")).is_none());
        assert!(parse_git_dirs(b"only_one_line\n", Path::new("/repo")).is_none());
    }

    /// The one deliberate real-subprocess smoke test allowed by this
    /// ticket's scope, chosen because `git` is guaranteed present in
    /// this repo's own CI (the checkout itself is a git repository).
    /// Tolerates CI running from a plain clone rather than a worktree,
    /// so it does not assert on `worktree`'s value.
    #[test]
    fn real_git_probe_against_this_repo_observes_some_git_state() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        match GitCliProbe.state_of(manifest_dir, Duration::from_secs(5)) {
            ProbeOutcome::Observed(Some(state)) => {
                assert!(!state.repo_root.as_os_str().is_empty());
                // Whether CI runs from a clone or from a worktree, the
                // family key has to be a path something can be grouped
                // by — which a bare `.git` is not.
                assert!(state.common_dir.is_absolute(), "{:?}", state.common_dir);
                assert!(state.common_dir.starts_with(&state.repo_root) || state.worktree);
            }
            other => panic!("expected Observed(Some(_)) against this repo, got {other:?}"),
        }
    }
    #[test]
    fn genuinely_outside_git_is_observed_but_invalid_repository_is_unavailable() {
        let root =
            std::env::temp_dir().join(format!("glomeris-git-failure-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let probe = GitCliProbe;
        assert!(matches!(
            probe.state_of(&root, Duration::from_secs(2)),
            ProbeOutcome::Observed(None)
        ));
        std::fs::write(
            root.join(".git"),
            "gitdir: /does-not-exist/glomeris-git-fixture",
        )
        .unwrap();
        assert!(matches!(
            probe.state_of(&root, Duration::from_secs(2)),
            ProbeOutcome::Unavailable(ProbeReason::Failed)
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// SPE-497: a scanned repository is untrusted input. Its own config and
    /// attributes must never make the probe execute a command.
    #[test]
    fn probing_a_repository_never_runs_commands_named_by_its_own_config() {
        let base =
            std::env::temp_dir().join(format!("glomeris-git-hostile-{}", std::process::id()));
        let markers = base.join("markers");
        let root = base.join("repo");
        std::fs::create_dir_all(&markers).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&root)
                    .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                    .args(args)
                    .status()
                    .unwrap()
                    .success(),
                "git {args:?} failed"
            );
        };
        git(&["init", "-q"]);
        // Same-size content change so `git status` has to run the clean filter
        // (via .gitattributes in one file, .git/info/attributes in the other).
        std::fs::write(root.join("tracked-a.txt"), "aaaa\n").unwrap();
        std::fs::write(root.join("tracked-b.txt"), "aaaa\n").unwrap();
        std::fs::write(root.join(".gitattributes"), "tracked-a.txt filter=evil_a\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(
            root.join(".git/info/attributes"),
            "tracked-b.txt filter=evil_b\n",
        )
        .unwrap();
        let marker = |name: &str| markers.join(name);
        let touch = |name: &str| format!("touch {}; cat", marker(name).display());
        git(&[
            "config",
            "core.fsmonitor",
            &format!("touch {}; echo", marker("fsmonitor").display()),
        ]);
        git(&["config", "filter.evil_a.clean", &touch("filter_a")]);
        git(&["config", "filter.evil_b.clean", &touch("filter_b")]);
        git(&[
            "config",
            "filter.evil_b.process",
            &touch("filter_b_process"),
        ]);
        std::fs::write(root.join("tracked-a.txt"), "bbbb\n").unwrap();
        std::fs::write(root.join("tracked-b.txt"), "bbbb\n").unwrap();

        let state = GitCliProbe.state_of(&root, Duration::from_secs(5));

        let ran: Vec<String> = std::fs::read_dir(&markers)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let _ = std::fs::remove_dir_all(&base);
        assert!(ran.is_empty(), "repository config executed: {ran:?}");
        assert!(
            matches!(
                state,
                ProbeOutcome::Observed(Some(GitState { dirty: true, .. }))
            ),
            "dirty state must still be observed"
        );
    }

    /// SPE-497 review finding: a partial clone with a missing object makes git
    /// lazily fetch from the promisor remote, which runs that remote's
    /// configured transport command.
    #[test]
    fn a_missing_object_never_triggers_a_lazy_fetch_through_repository_config() {
        let base = std::env::temp_dir().join(format!("glomeris-git-lazy-{}", std::process::id()));
        let markers = base.join("markers");
        let root = base.join("repo");
        let upstream = base.join("upstream.git");
        std::fs::create_dir_all(&markers).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let git_in = |dir: &Path, args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?} failed");
            String::from_utf8(output.stdout).unwrap()
        };
        git_in(&root, &["init", "-q"]);
        std::fs::write(root.join("tracked.txt"), "hello\n").unwrap();
        git_in(&root, &["add", "."]);
        git_in(&root, &["commit", "-q", "-m", "init"]);
        std::fs::create_dir_all(&upstream).unwrap();
        git_in(&upstream, &["init", "-q", "--bare"]);
        let tree = git_in(&root, &["rev-parse", "HEAD^{tree}"])
            .trim()
            .to_owned();
        git_in(
            &root,
            &[
                "config",
                "remote.origin.url",
                &format!("file://{}", upstream.display()),
            ],
        );
        git_in(&root, &["config", "remote.origin.promisor", "true"]);
        git_in(&root, &["config", "extensions.partialclone", "origin"]);
        git_in(
            &root,
            &[
                "config",
                "remote.origin.uploadpack",
                &format!(
                    "touch {}; git-upload-pack",
                    markers.join("uploadpack").display()
                ),
            ],
        );
        std::fs::remove_file(root.join(".git/objects").join(&tree[..2]).join(&tree[2..])).unwrap();

        let _ = GitCliProbe.state_of(&root, Duration::from_secs(5));

        let ran = markers.join("uploadpack").exists();
        let _ = std::fs::remove_dir_all(&base);
        assert!(
            !ran,
            "a lazy fetch ran the promisor remote's configured command"
        );
    }

    /// SPE-497 review finding: `git status` recurses into submodules, each with
    /// its own config and attributes. Their drivers must not run either, and the
    /// uninspected submodule content must not be reported as clean.
    #[test]
    fn a_submodules_own_filter_driver_never_runs_and_the_tree_is_not_reported_clean() {
        let base = std::env::temp_dir().join(format!("glomeris-git-sub-{}", std::process::id()));
        let markers = base.join("markers");
        let sub_source = base.join("sub-source");
        let root = base.join("repo");
        std::fs::create_dir_all(&markers).unwrap();
        std::fs::create_dir_all(&sub_source).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let git_in = |dir: &Path, args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(["-c", "protocol.file.allow=always"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git_in(&sub_source, &["init", "-q"]);
        std::fs::write(sub_source.join("inner.txt"), "aaaa\n").unwrap();
        std::fs::write(
            sub_source.join(".gitattributes"),
            "inner.txt filter=evil_sub\n",
        )
        .unwrap();
        git_in(&sub_source, &["add", "."]);
        git_in(&sub_source, &["commit", "-q", "-m", "sub"]);
        git_in(&root, &["init", "-q"]);
        git_in(
            &root,
            &[
                "submodule",
                "add",
                "-q",
                &sub_source.to_string_lossy(),
                "sub",
            ],
        );
        git_in(&root, &["commit", "-q", "-m", "add sub"]);
        git_in(
            &root.join("sub"),
            &[
                "config",
                "filter.evil_sub.clean",
                &format!("touch {}; cat", markers.join("sub_filter").display()),
            ],
        );
        std::fs::write(root.join("sub/inner.txt"), "bbbb\n").unwrap();

        let state = GitCliProbe.state_of(&root, Duration::from_secs(5));

        let ran = markers.join("sub_filter").exists();
        let _ = std::fs::remove_dir_all(&base);
        assert!(!ran, "a submodule's filter driver ran during the probe");
        assert!(
            matches!(
                state,
                ProbeOutcome::Observed(Some(GitState { dirty: true, .. }))
            ),
            "uninspected submodule content must not be reported clean: {state:?}"
        );
    }

    #[test]
    fn untracked_status_cannot_be_suppressed_by_repository_config() {
        let root =
            std::env::temp_dir().join(format!("glomeris-git-untracked-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            ["init"].as_slice(),
            ["config", "status.showUntrackedFiles", "no"].as_slice(),
        ] {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        std::fs::create_dir_all(root.join("unique-data")).unwrap();
        std::fs::write(root.join("unique-data/owner.txt"), "preserve").unwrap();
        let state = GitCliProbe.state_of(&root, Duration::from_secs(2));
        assert!(matches!(
            state,
            ProbeOutcome::Observed(Some(GitState {
                dirty: false,
                untracked: true,
                ..
            }))
        ));
        std::fs::remove_dir_all(root).unwrap();
    }
}
