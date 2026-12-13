//! Preset drift detection: the `check-presets` command.
//!
//! Presets are read-only — all per-organization values belong in the estate's
//! `params { … }` block (overridable defaults, first definition wins). Historically each
//! customer organization edited its preset copies instead, which makes preset updates painful.
//! This module compares the local preset library against the pristine upstream one,
//! classifies every drifted file, and for the mechanically fixable class (changed
//! variable defaults) prints the exact override block to paste into the estate.
//!
//! The classification layer is pure and unit-tested; downloading and directory walking
//! are the only IO.

// schemars comes through rmcp: one version in the tree, no second dependency to pin
use rmcp::schemars;
use satz_core::pack_graph::PackGraph;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};


type BoxErr = Box<dyn std::error::Error>;

/// The pristine upstream copy to compare against: an explicit `--pristine-dir`, the
/// folder `[preset_library]` names, or the library on GitHub at the commit its branch or
/// tag points at now.
///
/// All three preset commands come through here. Every call that reads GitHub asks for
/// that commit — one API request — and a download happens once per commit and process
/// ([`Downloads`]): a second caller costs the one request while the library has not
/// moved, and a library that moved is fetched again. That quota is 60 requests/hour
/// unauthenticated and shared with `self-update`, which is why every request is worth
/// counting.
///
/// A source that holds no pack is an error, never an empty comparison: against
/// nothing, every command would report "nothing to do" and exit 0.
async fn pristine_source(pristine_dir: Option<PathBuf>, runtime: &crate::settings::ToolConfig) -> Result<PathBuf, BoxErr> {
    if let Some(dir) = pristine_dir {
        if !holds_a_pack(&dir) {
            return Err(format!("--pristine-dir {}: holds no .satz pack — pass the presets/ directory of a satz checkout", dir.display()).into());
        }
        return Ok(dir);
    }
    let repo = match crate::pack_sources::library(runtime)? {
        crate::pack_sources::Library::Satz => crate::github::Repo::satz(),
        crate::pack_sources::Library::Github { repo, git_ref } => crate::github::Repo::configured(&repo, git_ref.as_deref()),
        crate::pack_sources::Library::Dir(written) => {
            let dir = crate::pack_sources::folder(runtime, &written).join("presets");
            if !holds_a_pack(&dir) {
                return Err(format!("[preset_library] dir = \"{written}\": {} holds no .satz pack — the library is the presets/ folder of the folder config.toml names", dir.display()).into());
            }
            return Ok(dir);
        }
    };
    let dir = DOWNLOADED
        .fetch(&repo.name, || crate::github::presets_commit(&repo), |commit, dest| {
            let repo = repo.clone();
            async move { crate::github::download_presets(&repo, &commit, &dest).await }
        })
        .await?;
    Ok(dir)
}

/// The downloads of a preset library this process holds: one folder per repository and
/// commit, under `root`.
///
/// The key is the COMMIT, never the branch or tag: `satz mcp` lives for days, and a
/// download kept under `main` would answer `satz_check_presets` from the library as it
/// was at the first call. A folder is complete from the moment it is in `held` — a
/// download is written into a folder of its own, created under a name nothing else has,
/// and moved to its place when the last file is there — so two calls that start together
/// each write their own and neither deletes the other's.
struct Downloads {
    root: PathBuf,
    /// `<owner>/<repository>@<commit>` to the folder that holds that download
    held: std::sync::Mutex<std::collections::BTreeMap<String, PathBuf>>,
    /// numbers the folders this process downloads into
    next: std::sync::atomic::AtomicU64,
}

impl Downloads {
    fn under(root: PathBuf) -> Downloads {
        Downloads { root, held: std::sync::Mutex::new(std::collections::BTreeMap::new()), next: std::sync::atomic::AtomicU64::new(0) }
    }

    /// The folder holding the `presets/` of `repo` at the commit `resolve` answers:
    /// the one this process already downloaded for that commit, else what `download`
    /// writes into the folder it is handed.
    ///
    /// `resolve` is asked on every call, and its failure is the call's failure — offline
    /// or out of quota, nothing says whether an earlier download is still the library, so
    /// none is answered from.
    async fn fetch<R, RF, D, DF>(&self, repo: &str, resolve: R, download: D) -> Result<PathBuf, String>
    where
        R: FnOnce() -> RF,
        RF: std::future::Future<Output = Result<String, String>>,
        D: FnOnce(String, PathBuf) -> DF,
        DF: std::future::Future<Output = Result<u32, String>>,
    {
        let commit = resolve().await?;
        let key = format!("{repo}@{commit}");
        if let Some(dir) = self.held.lock().expect("the download cache lock is never poisoned").get(&key).filter(|dir| holds_a_pack(dir)) {
            return Ok(dir.clone());
        }
        let own = self.new_folder()?;
        // a download that failed leaves nothing behind; its own error is the one reported
        let discard = |dir: &Path| {
            let _ = std::fs::remove_dir_all(dir);
        };
        let n = match download(commit, own.clone()).await {
            Ok(n) => n,
            Err(e) => {
                discard(&own);
                return Err(e);
            }
        };
        if !holds_a_pack(&own) {
            discard(&own);
            return Err(format!(
                "fetched {n} upstream file(s) from github.com/{repo} and not one .satz pack — nothing to compare against{}",
                crate::github::PRISTINE_HINT
            ));
        }
        // stderr: `satz_check_presets` reaches this, and over MCP stdout is the protocol
        eprintln!("Fetched {n} upstream preset file(s).");
        let mut held = self.held.lock().expect("the download cache lock is never poisoned");
        // a call that started beside this one and finished first: its folder is the one
        // callers already read, so this download is the one dropped
        if let Some(theirs) = held.get(&key).filter(|dir| holds_a_pack(dir)) {
            discard(&own);
            return Ok(theirs.clone());
        }
        let place = self.root.join(format!("satz-pristine-{}-{}", std::process::id(), key.replace(['/', '@'], "-")));
        // nothing in `held` names it, so what is there is not this process's download:
        // an earlier process that had this pid left it, or the system emptied it
        if place.exists() {
            crate::fsx::remove_dir_all(&place).map_err(|e| e.to_string())?;
        }
        crate::fsx::rename(&own, &place).map_err(|e| e.to_string())?;
        held.insert(key, place.clone());
        Ok(place)
    }

    /// A new, empty folder under `root` that nothing else holds: the next number this
    /// process has not used, created by the operating system or refused when a folder of
    /// that name exists, in which case the next number is tried.
    fn new_folder(&self) -> Result<PathBuf, String> {
        loop {
            let n = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = self.root.join(format!("satz-pristine-{}-download-{n}", std::process::id()));
            match crate::fsx::create_dir_new(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

/// Whether a directory tree holds at least one `.satz` file.
fn holds_a_pack(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "satz") {
                return true;
            }
        }
    }
    false
}

/// The downloads of this process, in the system's temporary folder.
static DOWNLOADED: std::sync::LazyLock<Downloads> = std::sync::LazyLock::new(|| Downloads::under(std::env::temp_dir()));

#[cfg(test)]
mod pristine_source_tests {
    use super::*;

    #[tokio::test]
    async fn a_pristine_dir_without_a_pack_is_refused() {
        let dir = std::env::temp_dir().join(format!("satz-empty-pristine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs/README.md"), "no packs here").unwrap();
        let config = crate::settings::parse_tool_config(&dir.join("config.toml")).unwrap();
        let err = pristine_source(Some(dir.clone()), &config).await.unwrap_err().to_string();
        assert!(err.contains("holds no .satz pack"), "{err}");
        std::fs::write(dir.join("x.satz"), "pack x version \"1.0\"\n").unwrap();
        assert_eq!(pristine_source(Some(dir.clone()), &config).await.unwrap(), dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `[preset_library] dir = …` is read instead of satz's library: the `presets/` of
    /// that folder, relative to config.toml, and `--pristine-dir` still wins for one run.
    #[tokio::test]
    async fn a_preset_library_folder_replaces_satzs() {
        let dir = std::env::temp_dir().join(format!("satz-library-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("estate")).unwrap();
        std::fs::create_dir_all(dir.join("lib/presets")).unwrap();
        std::fs::write(dir.join("estate/config.toml"), "[preset_library]\ndir = \"../lib\"\n").unwrap();
        let load = || {
            let c = crate::settings::parse_tool_config(&dir.join("estate/config.toml")).unwrap();
            crate::settings::resolved_config(&c, &dir.join("estate"))
        };
        let err = pristine_source(None, &load()).await.unwrap_err().to_string();
        assert!(err.contains("[preset_library] dir = \"../lib\"") && err.contains("holds no .satz pack"), "{err}");
        std::fs::write(dir.join("lib/presets/x.satz"), "pack x version \"1.0\"\n").unwrap();
        assert_eq!(pristine_source(None, &load()).await.unwrap(), dir.join("estate/../lib/presets"));
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::write(dir.join("other/y.satz"), "pack y version \"1.0\"\n").unwrap();
        assert_eq!(pristine_source(Some(dir.join("other")), &load()).await.unwrap(), dir.join("other"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    const REPO: &str = "acme/presets";
    const FIRST: &str = "1111111111111111111111111111111111111111";
    const SECOND: &str = "2222222111111111111111111111111111111111";

    fn downloads(name: &str) -> Downloads {
        let root = std::env::temp_dir().join(format!("satz-downloads-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Downloads::under(root)
    }

    /// Stands in for GitHub: the commit a branch is at, and a library whose one pack
    /// says which commit it was downloaded at. `count` is the number of downloads made.
    async fn library_at(held: &Downloads, commit: &str, count: &std::sync::atomic::AtomicU32) -> Result<PathBuf, String> {
        let commit = commit.to_string();
        held.fetch(REPO, || async move { Ok(commit) }, |commit, dest| async move {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::create_dir_all(dest.join("cis")).unwrap();
            std::fs::write(dest.join("cis/first.satz"), format!("// {commit}\npack first version \"1.0\"\n")).unwrap();
            // the other call runs here, as it does while a real download waits for GitHub
            tokio::task::yield_now().await;
            std::fs::write(dest.join("last.satz"), "pack last version \"1.0\"\n").unwrap();
            Ok(2)
        })
        .await
    }

    fn folders(held: &Downloads) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&held.root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// The commit is the key: a branch that has not moved is answered from the download
    /// this process holds, and one that moved is downloaded again, into another folder,
    /// with the first one left as it is for a call still reading it.
    #[tokio::test]
    async fn a_library_is_downloaded_once_per_commit_and_again_when_its_branch_moved() {
        let held = downloads("per-commit");
        let count = std::sync::atomic::AtomicU32::new(0);
        let first = library_at(&held, FIRST, &count).await.unwrap();
        assert_eq!(library_at(&held, FIRST, &count).await.unwrap(), first);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1, "an unchanged library was downloaded twice");
        let second = library_at(&held, SECOND, &count).await.unwrap();
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2, "a library that moved was answered from the earlier download");
        assert_ne!(first, second);
        assert!(std::fs::read_to_string(first.join("cis/first.satz")).unwrap().contains(FIRST));
        assert!(std::fs::read_to_string(second.join("cis/first.satz")).unwrap().contains(SECOND));
        let pid = std::process::id();
        assert_eq!(folders(&held), [format!("satz-pristine-{pid}-acme-presets-{FIRST}"), format!("satz-pristine-{pid}-acme-presets-{SECOND}")]);
        let _ = std::fs::remove_dir_all(&held.root);
    }

    /// Offline or out of quota, the commit is not known, so nothing says the download
    /// this process holds is still the library: the call fails with the reason.
    #[tokio::test]
    async fn a_commit_that_cannot_be_resolved_fails_the_call_beside_a_held_download() {
        let held = downloads("unresolved");
        let count = std::sync::atomic::AtomicU32::new(0);
        library_at(&held, FIRST, &count).await.unwrap();
        let refused = held
            .fetch(REPO, || async { Err("GitHub API rate limit reached (60 requests/hour, unauthenticated). Retry in ~48 minutes.".to_string()) }, |_, _| async {
                panic!("nothing is downloaded at a commit nobody named")
            })
            .await
            .unwrap_err();
        assert!(refused.starts_with("GitHub API rate limit reached"), "{refused}");
        let _ = std::fs::remove_dir_all(&held.root);
    }

    /// Two calls that start together each write a folder of their own; both end with the
    /// same complete library, and the download that lost is gone.
    #[tokio::test]
    async fn two_first_calls_at_once_do_not_delete_each_others_download() {
        let held = downloads("at-once");
        let count = std::sync::atomic::AtomicU32::new(0);
        let (a, b) = tokio::join!(library_at(&held, FIRST, &count), library_at(&held, FIRST, &count));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2, "the two calls did not run beside each other");
        assert_eq!(a, b);
        assert!(a.join("cis/first.satz").is_file() && a.join("last.satz").is_file(), "the library both calls read is incomplete");
        assert_eq!(folders(&held), [format!("satz-pristine-{}-acme-presets-{FIRST}", std::process::id())]);
        let _ = std::fs::remove_dir_all(&held.root);
    }

    /// A download that fails, or one that brought no pack, is refused and leaves no
    /// folder; a folder an earlier process left at the cache place is replaced, and a
    /// held download whose folder the system emptied is fetched again.
    #[tokio::test]
    async fn a_failed_download_leaves_nothing_and_a_folder_nobody_holds_is_replaced() {
        let held = downloads("failed");
        let failed = held.fetch(REPO, || async { Ok(FIRST.to_string()) }, |_, dest| async move {
            std::fs::write(dest.join("half.satz"), "pack half version \"1.0\"\n").unwrap();
            Err("Failed to download presets/x.satz: connection reset".to_string())
        });
        assert_eq!(failed.await.unwrap_err(), "Failed to download presets/x.satz: connection reset");
        let empty = held.fetch(REPO, || async { Ok(FIRST.to_string()) }, |_, dest| async move {
            std::fs::write(dest.join("README.md"), "no pack").unwrap();
            Ok(1)
        });
        let e = empty.await.unwrap_err();
        assert!(e.starts_with("fetched 1 upstream file(s) from github.com/acme/presets and not one .satz pack"), "{e}");
        assert_eq!(folders(&held), Vec::<String>::new());

        let place = held.root.join(format!("satz-pristine-{}-acme-presets-{FIRST}", std::process::id()));
        std::fs::create_dir_all(&place).unwrap();
        std::fs::write(place.join("stale.satz"), "pack stale version \"1.0\"\n").unwrap();
        let count = std::sync::atomic::AtomicU32::new(0);
        assert_eq!(library_at(&held, FIRST, &count).await.unwrap(), place);
        assert!(!place.join("stale.satz").exists(), "a folder left by another process was read as the library");

        std::fs::remove_dir_all(&place).unwrap();
        assert_eq!(library_at(&held, FIRST, &count).await.unwrap(), place);
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2, "a download the system emptied was answered from");
        assert!(place.join("last.satz").is_file());
        let _ = std::fs::remove_dir_all(&held.root);
    }
}

// ---------------------------------------------------------------------------
// Pure layer
// ---------------------------------------------------------------------------

/// One changed param default: its name and the canonical value text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VarEntry {
    pub value: String,
}

/// The version a Satz pack declares in-file: `pack <name> version "2.1"`.
///
/// Filenames carry only the framework version, so this line is the ONLY place a
/// pack states which release it is. It is also the only staleness signal that
/// does not depend on the content comparison being complete, which is why
/// `check-presets` reports it rather than inferring "current" from "clean".
pub(crate) fn pack_version(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim_start).find(|l| l.starts_with("pack "))?;
    let after = &line[line.find(" version ")? + " version ".len()..];
    let rest = after.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// How a local preset relates to its pristine upstream version.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Drift {
    /// Byte-identical, or only comments/blank lines/formatting differ.
    Clean,
    /// Same resources, same variable set — only default values changed.
    /// The pairs are (anchor, local value); these become main-file overrides.
    VariablesOnly(Vec<(String, VarEntry)>),
    /// Resource bodies or the variable set itself differ — not mechanically migratable.
    Structural { summary: String },
    /// Only the pack's QUESTIONS differ. Reported loudly and never forked: what a
    /// pack writes is byte-identical, so treating this as an emission change would
    /// auto-fork every estate using it over a prompt typo — and call it "resource
    /// lines differ", which is a lie. Leaving it invisible would be worse: a
    /// `reversal: recreate → edit` downgrade is a governance fact. The map's
    /// `offers` entries are judged the same way: they write nothing either.
    QuestionsOnly { summary: String },
}

// ---------------------------------------------------------------------------
// IO layer
// ---------------------------------------------------------------------------

/// Every pack SOURCE under `dir`: the `.satz` files. (`.yaml` files in a presets
/// dir — catalogs, `import-config.yaml` — are data refreshed as artifacts,
/// not packs to classify.)
fn walk_preset_sources(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> Result<(), BoxErr> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            walk_preset_sources(&path, base, out)?;
            continue;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        if name.ends_with(".satz") {
            out.push(path.strip_prefix(base)?.to_path_buf());
        }
    }
    Ok(())
}

/// Which preset files does this estate actually use, relative to `presets_dir`?
///
/// A `.satz` estate declares `use "presets/…"`.
/// The old code only knew the second, so for a Satz estate the "included" set came
/// back EMPTY and every drift was reported against nothing.
///
/// Note: `use … when <param>` is followed unconditionally here. That can mark a
/// conditionally-disabled pack as included — deliberately the safe direction, since
/// over-reporting drift is recoverable and under-reporting it is exactly the bug
/// this function exists to fix.
fn used_preset_files(
    input: &Path,
    presets_dir: &str,
    include_dirs: &[String],
) -> Result<BTreeSet<PathBuf>, BoxErr> {
    let canon_presets = crate::fsx::canonicalize(presets_dir)
        .unwrap_or_else(|_| PathBuf::from(presets_dir));
    let mut used = BTreeSet::new();

    if input.extension().and_then(|e| e.to_str()) != Some("satz") {
        return Err(format!("{}: not a Satz estate — YAML estates are converted with `satz import <file>.yaml`, not checked", input.display()).into());
    }

    // Walk the `use` graph the same way the compiler resolves it: relative to the
    // using file first, then the configured include dirs.
    let mut queue = vec![input.to_path_buf()];
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    while let Some(path) = queue.pop() {
        let canon = crate::fsx::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canon.clone()) {
            continue;
        }
        if let Ok(rel) = canon.strip_prefix(&canon_presets) {
            used.insert(rel.to_path_buf());
        }
        // a file on the `use` graph that cannot be read or parsed leaves the
        // "used" set incomplete — and an incomplete set disarms the guard
        // (drift would read [unused], merge would overwrite a used pack)
        let src = crate::fsx::read_to_string(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
        let file = satz_core::satz::parse(&src).map_err(|e| format!("{}:{}: {}", path.display(), e.line, e.msg))?;
        let parent = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        for dep in satz_core::satz::use_paths(&file) {
            let mut candidates = vec![parent.join(&dep)];
            candidates.extend(include_dirs.iter().map(|d| Path::new(d).join(&dep)));
            if let Some(found) = candidates.into_iter().find(|c| c.exists()) {
                queue.push(found);
            }
        }
    }
    Ok(used)
}

/// Semantic drift between two preset sources, in their canonical form.
///
/// `.satz` packs are compared as parsed: `satz::canonical_parts` prints the AST
/// without comments, formatting or the pack version, split into params
/// (the "variables" half) and everything else (the "structural" half) —
/// exactly the distinction the report needs. This is the SAME canonical
/// comparison `merge-presets` makes, so the two commands cannot disagree about
/// whether a pack drifted.
fn classify_source(local: &str, pristine: &str) -> Drift {
    if local == pristine {
        return Drift::Clean;
    }
    let (lf, pf) = match (satz_core::satz::parse(local), satz_core::satz::parse(pristine)) {
        (Ok(l), Ok(p)) => (l, p),
        // A pack that no longer parses is drift the operator must see, not a skip.
        _ => return Drift::Structural { summary: "differs from upstream and does not parse".into() },
    };
    let questions_differ = satz_core::satz::canonical_questions(&lf) != satz_core::satz::canonical_questions(&pf);
    let offers_differ = satz_core::satz::canonical_offers(&lf) != satz_core::satz::canonical_offers(&pf);
    let notices_differ = satz_core::satz::canonical_notices(&lf) != satz_core::satz::canonical_notices(&pf);
    let measures_differ = satz_core::satz::canonical_measures(&lf) != satz_core::satz::canonical_measures(&pf);
    let (l, p) = (satz_core::satz::canonical_parts(&lf), satz_core::satz::canonical_parts(&pf));
    if l.body != p.body {
        let lb: BTreeSet<&str> = l.body.lines().collect();
        let pb: BTreeSet<&str> = p.body.lines().collect();
        let changed = lb.symmetric_difference(&pb).count();
        return Drift::Structural { summary: format!("{} resource line(s) differ from upstream", changed) };
    }
    let l_names: BTreeSet<&str> = l.params.iter().map(|(n, _)| n.as_str()).collect();
    let p_names: BTreeSet<&str> = p.params.iter().map(|(n, _)| n.as_str()).collect();
    if l_names != p_names {
        let only_local: Vec<_> = l_names.difference(&p_names).cloned().collect();
        let only_upstream: Vec<_> = p_names.difference(&l_names).cloned().collect();
        return Drift::Structural {
            summary: format!(
                "param set differs (local-only: [{}], upstream-only: [{}])",
                only_local.join(", "),
                only_upstream.join(", ")
            ),
        };
    }
    let pristine_vals: std::collections::BTreeMap<&str, &str> =
        p.params.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
    let changed: Vec<(String, VarEntry)> = l
        .params
        .iter()
        .filter(|(n, v)| pristine_vals.get(n.as_str()) != Some(&v.as_str()))
        .map(|(n, v)| (n.clone(), VarEntry { value: v.clone() }))
        .collect();
    if changed.is_empty() {
        if questions_differ {
            let (lq, pq) = (lf.questions.len(), pf.questions.len());
            return Drift::QuestionsOnly {
                summary: if lq == pq {
                    format!("{} question(s), wording or costs differ", lq)
                } else {
                    format!("questions differ: {} here, {} upstream", lq, pq)
                },
            };
        }
        if offers_differ {
            return Drift::QuestionsOnly {
                summary: format!("the offered packs differ: {} here, {} upstream", lf.offers.len(), pf.offers.len()),
            };
        }
        if notices_differ {
            return Drift::QuestionsOnly {
                summary: format!("the notices differ: {} here, {} upstream", lf.notices.len(), pf.notices.len()),
            };
        }
        if measures_differ {
            return Drift::QuestionsOnly { summary: "the claims' gcloud routes or risks differ".into() };
        }
        Drift::Clean
    } else {
        Drift::VariablesOnly(changed)
    }
}

/// The `X.local.<ext>` name beside a pristine `X.<ext>`.
pub(crate) fn fork_sibling(rel: &Path) -> PathBuf {
    let name = rel.file_name().unwrap_or_default().to_string_lossy();
    match name.rsplit_once('.') {
        Some((stem, ext)) => rel.with_file_name(format!("{stem}.local.{ext}")),
        None => rel.to_path_buf(),
    }
}

/// Render a variable's value for the report. A default written as a list spans
/// several lines; printing it inline turns the remedy into an unreadable blob.
fn indented(value: &str) -> String {
    if value.contains('\n') {
        let mut out = String::new();
        for line in value.lines() {
            out.push('\n');
            out.push_str("        ");
            out.push_str(line.trim());
        }
        out
    } else {
        format!(" {value}")
    }
}

/// The per-file detail of a drift verdict, shared by the STALE and EDITED arms
/// so a version gap and a local edit are described the same way — only the
/// headline and the remedy differ.
/// One default whose value differs from upstream.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct ChangedDefault {
    pub name: String,
    pub value: String,
    /// The estate already pins this one, so the local edit changes nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub overridden_in_estate: bool,
}

/// One preset file's verdict, as data. Every sentence the renderer prints is
/// derived from these fields — it reaches nothing else, so the text cannot say
/// anything the JSON omits.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct PresetRow {
    pub file: String,
    /// in the estate's `use` graph
    pub included: bool,
    /// clean | stale | edited | questions-changed | fork | dropped | foreign | missing-locally
    pub status: &'static str,
    /// for `edited`: "variables only" | "structural"
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub local_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub upstream_version: Option<String>,
    /// for a `.local` fork: the pristine stem it forked from
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fork_of: Option<String>,
    /// for a `.local` fork: the preset library no longer carries its original
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub fork_original_dropped: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub changed_defaults: Vec<ChangedDefault>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub structural_summary: Option<String>,
    /// set when ONLY the questions differ — reported, never forked
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub questions_summary: Option<String>,
    /// a stale pristine copy whose `.local` fork exists: leave it, it is the
    /// branch point the eventual merge needs
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub baseline_for_fork: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub same_version_different_content: bool,
    /// stale, but the transpiled form is identical — comment or format churn
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub semantics_unchanged: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct CheckPresetsSummary {
    pub clean: usize,
    pub stale: usize,
    /// files the preset library no longer carries: `merge-presets` removes or forks them
    pub dropped: usize,
    /// files that are not the preset library's, a fork or an adoption delta
    pub foreign: usize,
    pub drift_in_use: bool,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct CheckPresetsReport {
    pub presets_dir: String,
    pub packs: Vec<PresetRow>,
    pub summary: CheckPresetsSummary,
}

/// The per-file detail of a drift verdict, shared by the STALE and EDITED arms
/// so a version gap and a local edit are described the same way — only the
/// headline and the remedy differ.
fn render_drift_detail(row: &PresetRow, out: &mut String) {
    if let Some(summary) = &row.structural_summary {
        out.push_str(&format!("    {summary} — not mechanically migratable, review by hand\n"));
        return;
    }
    if row.changed_defaults.is_empty() {
        return;
    }
    // A STALE pack's local values are the OLD defaults. Telling the operator
    // to pin them in the estate would freeze exactly what they are trying to
    // move off, so name what moved and stop there — the remedy is adoption.
    if row.status == "stale" {
        let names: Vec<&str> = row.changed_defaults.iter().map(|c| c.name.as_str()).collect();
        out.push_str(&format!("    default(s) changed upstream: {}\n", names.join(", ")));
        return;
    }
    let mut to_add = Vec::new();
    for c in &row.changed_defaults {
        if c.overridden_in_estate {
            out.push_str(&format!(
                "    {} ={}\n      — already overridden in the estate's params; the local edit is redundant\n",
                c.name,
                indented(&c.value)
            ));
        } else {
            to_add.push(c);
        }
    }
    if !to_add.is_empty() {
        // Pin the value in the estate so the pack stays pristine.
        out.push_str("    override in the estate's `params { … }` block, then restore the preset with `get-presets`:\n");
        for c in to_add {
            out.push_str(&format!("      {} ={}\n", c.name, indented(&c.value)));
        }
    }
}

/// Render the drift report for a terminal. Takes the report and NOTHING else.
pub(crate) fn render_check_presets(r: &CheckPresetsReport) -> String {
    let mut out = format!("\ncheck-presets: comparing {} against upstream\n\n", r.presets_dir);
    for row in &r.packs {
        let tag = if row.included { " [included]" } else { "" };
        let vtag = match (&row.local_version, &row.upstream_version) {
            (Some(l), Some(u)) if l != u => format!(" — local v{l}, upstream v{u}"),
            (Some(l), _) => format!(" — v{l}"),
            _ => String::new(),
        };
        match row.status {
            // a clean, current preset is counted, not printed
            "clean" => {}
            "fork" if row.fork_original_dropped => {
                let original = Path::new(&row.file).with_file_name(format!("{}.satz", row.fork_of.clone().unwrap_or_default()));
                out.push_str(&format!("  fork{}: {} ({})\n", tag, row.file, fork_kept_text(&original)));
            }
            "fork" => {
                let stem = row.fork_of.clone().unwrap_or_default();
                out.push_str(&format!(
                    "  fork{}: {} (deliberate fork of {} — updates to the upstream file accumulate in {}.diff.satz)\n",
                    tag, row.file, stem, stem
                ));
            }
            "dropped" if row.file.ends_with(".diff.satz") => {
                out.push_str(&format!(
                    "  dropped: {} — the preset library no longer carries its original; `merge-presets` removes it\n",
                    row.file
                ));
            }
            "dropped" if row.included => {
                out.push_str(&format!(
                    "  DROPPED{}: {} — the preset library no longer carries it; `merge-presets` forks it to {} and repoints the estate\n",
                    tag,
                    row.file,
                    fork_sibling(Path::new(&row.file)).display()
                ));
            }
            "dropped" => {
                out.push_str(&format!(
                    "  dropped: {} — the preset library no longer carries it and the estate does not use it; `merge-presets` removes it\n",
                    row.file
                ));
            }
            "foreign" => {
                out.push_str(&format!("  WARNING {}: {}\n", row.file, foreign_text(&r.presets_dir)));
            }
            "missing-locally" => {
                out.push_str(&format!(
                    "  missing locally: {} (new upstream preset — `get-presets` fetches it)\n",
                    row.file
                ));
            }
            "questions-changed" => {
                out.push_str(&format!(
                    "  questions{}: {}{} — {}\n",
                    tag,
                    row.file,
                    vtag,
                    row.questions_summary.as_deref().unwrap_or("")
                ));
                out.push_str("    the pack writes the same HCL, so this is not drift to adopt or fork —\n");
                out.push_str("    but what a customer is ASKED, or what an answer costs, has changed.\n");
            }
            "stale" if row.semantics_unchanged => {
                out.push_str(&format!(
                    "  STALE{}: {}{} — no semantic change; adopting costs nothing\n",
                    tag, row.file, vtag
                ));
            }
            "stale" => {
                out.push_str(&format!("  STALE{}: {}{}\n", tag, row.file, vtag));
                render_drift_detail(row, &mut out);
                if row.baseline_for_fork {
                    let fork = fork_sibling(std::path::Path::new(&row.file));
                    out.push_str(&format!("    the estate runs {} — this pristine copy is that fork's\n", fork.display()));
                    out.push_str("    baseline. Leave it; `merge-presets` refreshes it and rewrites the .diff.\n");
                } else {
                    out.push_str("    a newer release exists — the differences above are the version gap.\n");
                    out.push_str("    Adopt it (copy the pristine file in), or `merge-presets` if this copy may\n");
                    out.push_str("    ALSO have been edited. See docs/workflows.md.\n");
                }
            }
            _ => {
                out.push_str(&format!(
                    "  EDITED ({}){}: {}{}\n",
                    row.kind.unwrap_or("structural"),
                    tag,
                    row.file,
                    vtag
                ));
                render_drift_detail(row, &mut out);
                if row.same_version_different_content {
                    out.push_str("    same version as upstream, different content — a local edit (or an\n");
                    out.push_str("    upstream release that changed without a version bump).\n");
                }
            }
        }
    }

    out.push_str(&format!(
        "\n{} preset(s) clean, {} behind upstream.\n",
        r.summary.clean, r.summary.stale
    ));
    if r.summary.stale > 0 {
        out.push_str("`clean` means unedited, not current — the version line is the staleness signal.\n");
    }
    if r.summary.dropped > 0 {
        out.push_str(&format!(
            "{} file(s) the preset library no longer carries — `merge-presets` removes or forks them.\n",
            r.summary.dropped
        ));
    }
    if r.summary.foreign > 0 {
        out.push_str(&format!("{} file(s) in {} that do not belong there — move them out.\n", r.summary.foreign, r.presets_dir));
    }
    if r.summary.drift_in_use {
        out.push_str("Drift detected in included preset(s) — exit code 1.\n");
    } else {
        out.push_str("No drift in included presets.\n");
    }
    out
}

/// Compare the local preset library against pristine upstream. Downloads the
/// pristine copy, then computes — no printing, so the same verdicts serve the
/// terminal, `--format json` and (later) an MCP tool.
pub(crate) async fn check_presets_report(
    input: &Path,
    runtime: &crate::settings::ToolConfig,
    pristine_dir: Option<PathBuf>,
) -> Result<CheckPresetsReport, BoxErr> {
    let presets_dir = runtime.presets_dir.as_str();
    let include_dirs = runtime.include_dirs.as_slice();
    let local_base = PathBuf::from(presets_dir);
    if !local_base.is_dir() {
        return Err(format!(
            "presets directory {} not found — run `satz get-presets` first",
            local_base.display()
        )
        .into());
    }

    // Pristine copy: an explicit directory, or one download for the process.
    let pristine_base = pristine_source(pristine_dir, runtime).await?;

    // Which packs does the estate actually use? Its `use` graph.
    let included = used_preset_files(input, presets_dir, include_dirs)?;

    // The params the estate itself declares — an edited pack default that the
    // estate already overrides is redundant, not a remedy to print.
    let estate_params: BTreeSet<String> = satz_core::satz::parse(&crate::fsx::read_to_string(input)?)
        .map(|f| f.params.iter().map(|(n, _, _)| n.clone()).collect())
        .unwrap_or_default();

    let mut local_files = Vec::new();
    walk_preset_sources(&local_base, &local_base, &mut local_files)?;
    let mut pristine_files = Vec::new();
    walk_preset_sources(&pristine_base, &pristine_base, &mut pristine_files)?;
    let local_set: BTreeSet<_> = local_files.into_iter().collect();
    let pristine_set: BTreeSet<_> = pristine_files.into_iter().collect();
    // every file of the library, whatever its kind, and what it no longer carries
    let carried: BTreeSet<PathBuf> = library_files(&pristine_base)?.into_iter().collect();
    let dropped = dropped_files(&pristine_base, &carried)?;

    let mut summary = CheckPresetsSummary::default();
    let mut packs = Vec::new();
    let new_row = |rel: &Path, included: bool, status: &'static str| PresetRow {
        file: rel.display().to_string(),
        included,
        status,
        kind: None,
        local_version: None,
        upstream_version: None,
        fork_of: None,
        fork_original_dropped: false,
        changed_defaults: Vec::new(),
        structural_summary: None,
        questions_summary: None,
        baseline_for_fork: false,
        same_version_different_content: false,
        semantics_unchanged: false,
    };

    for rel in local_set.union(&pristine_set) {
        let in_use = included.contains(rel);
        let mut row = new_row(rel, in_use, "clean");

        match (local_set.contains(rel), pristine_set.contains(rel)) {
            (true, false) => match classify_stray(rel, &dropped) {
                Stray::Fork => {
                    let name = rel.file_name().unwrap_or_default().to_string_lossy();
                    let stem = name.strip_suffix(".local.satz").unwrap_or_default().to_string();
                    row.status = "fork";
                    row.fork_original_dropped = dropped.contains(&rel.with_file_name(format!("{stem}.satz")));
                    row.fork_of = Some(stem);
                }
                // an adoption delta is merge-presets' artifact, not a preset
                Stray::Delta => continue,
                Stray::DroppedDelta(_) => {
                    row.status = "dropped";
                    row.included = false;
                    summary.dropped += 1;
                }
                Stray::Dropped => {
                    row.status = "dropped";
                    summary.dropped += 1;
                    if in_use {
                        summary.drift_in_use = true;
                    }
                }
                Stray::Foreign => {
                    row.status = "foreign";
                    summary.foreign += 1;
                }
            },
            (false, true) => row.status = "missing-locally",
            (true, true) => {
                let local_text = crate::fsx::read_to_string(local_base.join(rel))?;
                let pristine_text = crate::fsx::read_to_string(pristine_base.join(rel))?;
                let drift = classify_source(&local_text, &pristine_text);
                // Two independent axes, and conflating them is what made the old
                // report unhelpful: the VERSION line says whether a newer release
                // exists, the content comparison says whether anyone edited this
                // copy. Behind + differing = simply old (adopt). Same version +
                // differing = a local edit (merge, so the edit is preserved).
                let lv = pack_version(&local_text);
                let uv = pack_version(&pristine_text);
                let behind = match (&lv, &uv) {
                    (Some(l), Some(u)) => l != u,
                    _ => false,
                };
                row.local_version = lv.clone();
                row.upstream_version = uv.clone();
                match &drift {
                    Drift::VariablesOnly(changed) => {
                        row.changed_defaults = changed
                            .iter()
                            .map(|(name, entry)| ChangedDefault {
                                name: name.clone(),
                                value: entry.value.clone(),
                                overridden_in_estate: estate_params.contains(name),
                            })
                            .collect();
                    }
                    Drift::Structural { summary } => row.structural_summary = Some(summary.clone()),
                    Drift::QuestionsOnly { summary } => row.questions_summary = Some(summary.clone()),
                    Drift::Clean => {}
                }
                match (&drift, behind) {
                    (Drift::Clean, false) => {
                        summary.clean += 1;
                        row.status = "clean";
                    }
                    // Loud, but never a fork: the pack writes the same HCL.
                    (Drift::QuestionsOnly { .. }, false) => {
                        summary.clean += 1;
                        row.status = "questions-changed";
                    }
                    // Version moved, semantics did not: comment or formatting
                    // churn upstream. Nothing to decide, nothing to fail.
                    (Drift::Clean, true) => {
                        summary.stale += 1;
                        row.status = "stale";
                        row.semantics_unchanged = true;
                    }
                    (_, true) => {
                        summary.stale += 1;
                        row.status = "stale";
                        if in_use {
                            summary.drift_in_use = true;
                        }
                        // A pristine file whose `.local` fork exists is not a
                        // candidate for adoption: the estate runs the fork, so
                        // overwriting this copy changes nothing it writes AND
                        // destroys the branch point the eventual merge needs.
                        row.baseline_for_fork = local_set.contains(&fork_sibling(rel));
                    }
                    (Drift::VariablesOnly(_) | Drift::Structural { .. }, false) => {
                        if in_use {
                            summary.drift_in_use = true;
                        }
                        row.status = "edited";
                        row.kind = Some(match &drift {
                            Drift::VariablesOnly(_) => "variables only",
                            _ => "structural",
                        });
                        row.same_version_different_content = lv.is_some() && lv == uv;
                    }
                }
            }
            (false, false) => unreachable!(),
        }
        packs.push(row);
    }

    // The files beside the packs — docs, data, scripts — the library does not carry:
    // the packs are judged above, these only by whether they belong in the folder.
    for rel in library_files(&local_base)? {
        if carried.contains(&rel) || rel.extension().is_some_and(|x| x == "satz") {
            continue;
        }
        match classify_stray(&rel, &dropped) {
            Stray::Dropped => {
                summary.dropped += 1;
                packs.push(new_row(&rel, false, "dropped"));
            }
            Stray::Foreign => {
                summary.foreign += 1;
                packs.push(new_row(&rel, false, "foreign"));
            }
            Stray::Fork | Stray::Delta | Stray::DroppedDelta(_) => {}
        }
    }

    Ok(CheckPresetsReport {
        presets_dir: local_base.display().to_string(),
        packs,
        summary,
    })
}

// ---------------------------------------------------------------------------
// get-presets: populate and refresh, without ever changing a live organization by accident
// ---------------------------------------------------------------------------

/// Write an upstream file into the local library. A `.sh` that a pack binds as an
/// `action` is executed directly (`Command::new`), so it has to arrive executable
/// — installed without the bit, the action fails with a permission error naming a
/// file that is right there.
/// Whether a file or folder of a library is part of it: everything but what a machine
/// leaves beside the files — a hidden entry (`.DS_Store`, `.git`) and Python's
/// `__pycache__` — so a library folder named by `[preset_library]` or `--pristine-dir`
/// gives what its repository holds.
fn library_entry(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    !name.starts_with('.') && name != "__pycache__"
}

/// Every file of a library folder, or of an estate's `presets/` folder, relative to it:
/// what [`library_entry`] admits, whatever its kind, sorted.
fn library_files(dir: &Path) -> Result<Vec<PathBuf>, BoxErr> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in crate::fsx::read_dir_entries(&d).map_err(|e| format!("{}: {}", d.display(), e))? {
            let p = e.path();
            if !library_entry(&p) {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            out.push(p.strip_prefix(dir)?.to_path_buf());
        }
    }
    out.sort();
    Ok(out)
}

/// The file of the preset library that lists the files it carried and carries no more,
/// one path per line under `presets/` (ADR 0103).
pub(crate) const DROPPED_FILES: &str = "dropped-files.txt";

/// The files the preset library at `library` no longer carries, read from its
/// [`DROPPED_FILES`]. `carried` is every file the library holds.
///
/// It is what tells a file the library dropped from a file that never was one, so a
/// library without the list is refused rather than read as having dropped nothing. A
/// line that names a file the library carries, or a path that leaves the folder, is
/// refused too: the list decides what `merge-presets` deletes.
fn dropped_files(library: &Path, carried: &BTreeSet<PathBuf>) -> Result<BTreeSet<PathBuf>, BoxErr> {
    let path = library.join(DROPPED_FILES);
    let text = crate::fsx::read_to_string(&path).map_err(|e| {
        format!(
            "{}: {} — the preset library lists the files it no longer carries in {}, which is how satz tells a file the library dropped from one it never had. \
             The library of a satz release carries it; a library folder (`[preset_library] dir`, `--pristine-dir`) adds it, empty when it never dropped a file",
            path.display(),
            e,
            DROPPED_FILES
        )
    })?;
    let mut out = BTreeSet::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let rel = PathBuf::from(line);
        if !rel.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
            return Err(format!("{}:{}: `{}` is not a path under presets/ — a line names one file of the library, relative to its folder", path.display(), n + 1, line).into());
        }
        if carried.contains(&rel) {
            return Err(format!("{}:{}: the preset library carries {} and lists it as dropped — remove the line", path.display(), n + 1, line).into());
        }
        out.insert(rel);
    }
    Ok(out)
}

/// What a file in an estate's `presets/` folder is when the preset library does not
/// carry it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stray {
    /// a file the library dropped
    Dropped,
    /// `X.diff.satz` of an `X.satz` the library dropped: nothing left to compare against
    DroppedDelta(PathBuf),
    /// `X.local.satz`, the estate's own fork
    Fork,
    /// `X.diff.satz` of a pack the library carries, or of a fork with no original
    Delta,
    /// none of these: the folder is satz's, and this file does not belong in it
    Foreign,
}

pub(crate) fn classify_stray(rel: &Path, dropped: &BTreeSet<PathBuf>) -> Stray {
    let name = rel.file_name().unwrap_or_default().to_string_lossy();
    if let Some(stem) = name.strip_suffix(".diff.satz") {
        let original = rel.with_file_name(format!("{stem}.satz"));
        return if dropped.contains(&original) { Stray::DroppedDelta(original) } else { Stray::Delta };
    }
    if name.ends_with(".local.satz") {
        return Stray::Fork;
    }
    if dropped.contains(rel) { Stray::Dropped } else { Stray::Foreign }
}

/// What `merge-presets` and `check-presets` say about a [`Stray::Foreign`] file.
pub(crate) fn foreign_text(presets_dir: &str) -> String {
    format!(
        "not a file of the preset library, a fork (`.local.satz`) or an adoption delta (`.diff.satz`) — {} is satz's folder, and only forks and adoption deltas belong there beside the preset library. Move this file out; satz does not delete it",
        presets_dir
    )
}

/// The text of a fork whose original the preset library dropped.
fn fork_kept_text(original: &Path) -> String {
    format!(
        "the preset library no longer carries {}, so the fork is the estate's own file from now on",
        original.display()
    )
}

/// Remove the folders above `rel` that removing it left empty, up to `base`.
fn remove_emptied_dirs(base: &Path, rel: &Path) -> Result<(), BoxErr> {
    let mut dir = rel.parent();
    while let Some(d) = dir.filter(|d| !d.as_os_str().is_empty()) {
        let full = base.join(d);
        if !crate::fsx::read_dir_entries(&full)?.is_empty() {
            break;
        }
        std::fs::remove_dir(&full).map_err(|e| format!("{}: {}", full.display(), e))?;
        dir = d.parent();
    }
    Ok(())
}

fn install(path: &Path, contents: &str) -> Result<(), BoxErr> {
    crate::fsx::write_verbatim(path, contents.as_bytes())?;
    #[cfg(unix)]
    if path.extension().is_some_and(|e| e == "sh") {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Fetch the upstream library into `presets_dir`.
///
/// This used to overwrite every pristine-named file unconditionally, with no
/// idea what the estate uses. On a live estate that silently retires whatever
/// upstream retired, and the first sign is a destroy in a `tofu plan` nobody
/// asked for. It is a BOOTSTRAP command, so it now behaves like one:
///
/// - missing locally -> installed
/// - identical -> skipped
/// - differs, NOT used by the estate -> refreshed (git history keeps it if tracked)
/// - differs, USED by the estate -> REFUSED, with the two commands that are
///   actually appropriate; `--force` overrides, after listing what it will change
///
/// `X.local.*` files have no upstream counterpart, so nothing here can touch them.
pub(crate) async fn get_presets(
    presets_dir: &str,
    runtime_config: &crate::settings::ToolConfig,
    force: bool,
    pristine_dir: Option<PathBuf>,
) -> Result<GetPresetsReport, BoxErr> {
    let mut report = GetPresetsReport::default();
    let local_base = PathBuf::from(presets_dir);
    crate::fsx::create_dir_all(&local_base)?;

    // `--pristine-dir` is the same escape its two siblings already had, and the
    // only way to work while the unauthenticated GitHub quota (60/hour, shared
    // with `self-update`) is exhausted.
    let tmp = pristine_source(pristine_dir, runtime_config).await?;

    // Which pack stems does the estate actually use? No estate (a fresh repo) =
    // nothing to protect, which is exactly the bootstrap case.
    let estate = find_estate(&runtime_config.yaml_dir);
    let mut used_stems: BTreeSet<PathBuf> = BTreeSet::new();
    match &estate {
        Some(est) => {
            for rel in used_preset_files(est, presets_dir, &runtime_config.include_dirs)? {
                if let Some(stem) = pack_stem(&rel) {
                    used_stems.insert(stem);
                }
            }
        }
        None => report.no_estate = true,
    }

    let mut files = Vec::new();
    walk_preset_sources(&tmp, &tmp, &mut files)?;
    let mut extra = Vec::new();
    let mut stack = vec![tmp.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if !library_entry(&p) { continue; }
            if p.is_dir() { stack.push(p); continue; }
            // the library is more than packs: docs, the import config and catalogs, the
            // lists, the pack graph — and the scripts a pack binds as an `action`, shell
            // or Python, without which that pack is an action that cannot find what it
            // runs. Every file is taken; the packs come from the walk above.
            if !p.to_string_lossy().ends_with(".satz") {
                extra.push(p.strip_prefix(&tmp)?.to_path_buf());
            }
        }
    }
    files.extend(extra);
    files.sort();
    files.dedup();

    for rel in &files {
        let up = crate::fsx::read_to_string(tmp.join(rel))?;
        let lo_path = local_base.join(rel);
        if !lo_path.exists() {
            if let Some(parent) = lo_path.parent() { crate::fsx::create_dir_all(parent)?; }
            install(&lo_path, &up)?;
            report.installed.push(rel.display().to_string());
            continue;
        }
        let lo = crate::fsx::read_to_string(&lo_path)?;
        if lo == up { report.current += 1; continue; }

        let stem = pack_stem(rel).unwrap_or_else(|| rel.clone());
        let changed = InUsePreset {
            file: rel.display().to_string(),
            stem: stem.file_name().unwrap_or_default().to_string_lossy().to_string(),
            local_version: pack_version(&lo),
            upstream_version: pack_version(&up),
        };
        let in_use = used_stems.contains(&stem);
        if in_use && !force {
            report.refused.push(changed);
            continue;
        }
        if in_use {
            report.forced.push(changed);
        }
        install(&lo_path, &up)?;
        report.refreshed.push(rel.display().to_string());
    }

    Ok(report)
}

/// What `get-presets` did to the library.
#[derive(Debug, Default, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct GetPresetsReport {
    /// No estate was found beside the config: nothing to protect, everything refreshed.
    pub no_estate: bool,
    /// Files that were missing locally.
    pub installed: Vec<String>,
    /// Files identical to upstream.
    pub current: usize,
    /// Files that differed and the estate does not use (or `force`), overwritten.
    pub refreshed: Vec<String>,
    /// Packs the estate uses that upstream changed: left alone. `merge-presets`
    /// forks them, `merge-presets --adopt <stem>` upgrades them in place.
    pub refused: Vec<InUsePreset>,
    /// Packs the estate uses, overwritten because `force` was given: re-transpile
    /// and read the plan.
    pub forced: Vec<InUsePreset>,
}

/// A pack the estate uses that upstream changed.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct InUsePreset {
    pub file: String,
    pub stem: String,
    pub local_version: Option<String>,
    pub upstream_version: Option<String>,
}

/// `get-presets`: fetch the upstream library and say what changed.
pub(crate) async fn run_get_presets(
    presets_dir: &str,
    runtime_config: &crate::settings::ToolConfig,
    force: bool,
    pristine_dir: Option<PathBuf>,
) -> Result<(), BoxErr> {
    let r = get_presets(presets_dir, runtime_config, force, pristine_dir).await?;
    if r.no_estate {
        println!("note: no estate found in '{}' — nothing to protect, refreshing everything", runtime_config.yaml_dir);
    }
    for p in &r.refused {
        println!("  REFUSED {}: the estate uses it and upstream moved {}", p.file, version_arrow(&p.local_version, &p.upstream_version));
        println!("    `merge-presets` (forks it, keeps your content) or");
        println!("    `merge-presets --adopt {}` (upgrades it in place), or --force to overwrite anyway.", p.stem);
    }
    for p in &r.forced {
        println!("  --force overwrote IN-USE {} ({}) — re-transpile and read the plan", p.file, version_arrow(&p.local_version, &p.upstream_version));
    }
    println!(
        "\nget-presets: {} installed, {} already current, {} refreshed, {} refused.",
        r.installed.len(),
        r.current,
        r.refreshed.len(),
        r.refused.len()
    );
    if !r.refused.is_empty() {
        println!("Refused files are packs this estate uses — changing them changes the organization.");
    }
    if r.no_estate {
        println!("next: `satz init` — an estate that uses the library, with its packs as commented `use` lines");
    } else {
        println!("next: `satz merge-presets` — brings the estate's packs up to the library, writes a `use` line for each pack it gained, and adds the prerequisites they need");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// merge-presets: the reconciling update flow (fork + ledger, base-aware)
// ---------------------------------------------------------------------------

/// What a merge run did to one pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum MergeAction {
    /// the library did not have it
    Installed,
    /// byte-identical to upstream
    Current,
    /// docs and data upstream owns — nothing to fork
    ArtifactUpdated,
    /// same canonical form: comments or formatting only
    DocOnly,
    /// changed, and the estate does not use it
    UnusedOverwritten,
    /// `--adopt`: upstream taken in place, the estate keeps the pristine name
    AdoptedInPlace,
    /// changed and used: forked to `X.local.satz`, the estate repointed
    ForkedAndRepointed,
    /// a fork was already there: pristine re-tracked, the delta refreshed
    ForkDiffRefreshed,
    /// needs a fork+repoint, which cannot share a run with `--adopt`
    Deferred,
    /// left untouched, with a reason
    Refused,
    /// `--adopt all` met a local EDIT at the same version, not staleness
    SkippedEdited,
    /// the preset library no longer carries it, and the estate does not use it — or an
    /// adoption delta whose original the library no longer carries: removed
    DroppedRemoved,
    /// the preset library no longer carries it, and the estate uses it: forked to
    /// `X.local.satz`, the estate repointed, the pristine copy removed
    DroppedForked,
    /// a fork whose original the preset library no longer carries, and whose pristine
    /// copy or adoption delta this run removed: kept, the estate's own file
    ForkKept,
}

/// One line of a merge run, in the walk's own order. The CLI renders these; the
/// MCP tool returns them. One source, so what an agent reads and what a human
/// reads cannot drift apart.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum MergeEvent {
    Pack {
        /// path under presets_dir
        file: String,
        action: MergeAction,
        /// the fork this outcome names, where it names one
        #[serde(skip_serializing_if = "Option::is_none")]
        fork: Option<String>,
        /// the adoption delta this outcome names, where it names one
        #[serde(skip_serializing_if = "Option::is_none")]
        diff: Option<String>,
        /// `2.7 -> 2.8`, where both versions are known
        #[serde(skip_serializing_if = "Option::is_none")]
        versions: Option<String>,
        /// why, for a refusal
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// upstream changed a pack's content without moving its version
    Warning { file: String, text: String },
    /// something the run had to say that is not about one pack
    Note { text: String },
    /// what an adoption changes in the emission
    EmissionDelta { lines: Vec<String> },
    /// the roles and APIs the estate's resource types need and it did not declare:
    /// what an adopted pack brings, or what the estate lacked before the run
    Prerequisites {
        /// one line per declaration written into the estate
        wrote: Vec<String>,
        /// what is still missing — a refusal, or a `--report-only` run's list
        missing: Vec<String>,
        /// why nothing was written, when something stopped it
        #[serde(skip_serializing_if = "Option::is_none")]
        refused: Option<String>,
    },
}

/// The legacy → managed constraint pairing Google publishes, as data:
/// `presets/managed-constraint-equivalents.txt`, refreshed by
/// `scripts/update_constraint_equivalents.py` and never by hand. One form of a
/// constraint, never two — a pack that enforces a legacy constraint its managed
/// replacement covers sets it from two places on an organization.
pub(crate) fn constraint_pairs(presets_dir: &Path) -> std::collections::BTreeMap<String, String> {
    let path = presets_dir.join("managed-constraint-equivalents.txt");
    let Ok(text) = std::fs::read_to_string(path) else { return Default::default() };
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let mut f = l.split('\t');
            match (f.next(), f.next()) {
                (Some(legacy), Some(managed)) if !legacy.is_empty() && !managed.is_empty() => {
                    Some((legacy.to_string(), managed.to_string()))
                }
                _ => None,
            }
        })
        .collect()
}

/// How many packs each outcome took, in both modes: a `--report-only` run counts
/// what it WOULD do, so its summary matches the lines above it.
#[derive(Debug, Clone, Default, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct MergeCounts {
    pub installed: usize,
    pub current: usize,
    pub artifacts_updated: usize,
    pub doc_only: usize,
    pub unused_overwritten: usize,
    pub adopted_in_place: usize,
    pub forked_and_repointed: usize,
    pub fork_diffs_refreshed: usize,
    pub deferred: usize,
    pub refused: usize,
    pub skipped_edited: usize,
    pub dropped_removed: usize,
    pub dropped_forked: usize,
    pub forks_kept: usize,
}

/// A merge run as a value.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct MergeReport {
    /// nothing was written
    pub report_only: bool,
    pub events: Vec<MergeEvent>,
    pub counts: MergeCounts,
    /// something here needs a human: `merge-presets` exits non-zero
    pub attention: bool,
    /// the notices this merge opened — a pack it brought in, or a notice a pack the
    /// estate uses gained: the command each names, to run now
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub notices: Vec<crate::notices::NoticeRow>,
    /// what the run did to the transpiled output, for the preview a `--report-only` run
    /// makes by running the merge in a copy: its events already say it
    #[serde(skip)]
    #[schemars(skip)]
    emission: Option<Emission>,
}

/// What a merge does to the estate's transpiled output, compared with the output before it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Emission {
    Unchanged,
    /// the lines of [`emission_delta`]
    Changed(Vec<String>),
    /// the estate no longer transpiles after the merge
    Broken(String),
    /// a `--report-only` run could not make its copy: why
    Unpreviewed(String),
}

impl MergeReport {
    fn counted(events: Vec<MergeEvent>, report_only: bool, attention: bool) -> Self {
        let mut counts = MergeCounts::default();
        for e in &events {
            if let MergeEvent::Pack { action, .. } = e {
                let n = match action {
                    MergeAction::Installed => &mut counts.installed,
                    MergeAction::Current => &mut counts.current,
                    MergeAction::ArtifactUpdated => &mut counts.artifacts_updated,
                    MergeAction::DocOnly => &mut counts.doc_only,
                    MergeAction::UnusedOverwritten => &mut counts.unused_overwritten,
                    MergeAction::AdoptedInPlace => &mut counts.adopted_in_place,
                    MergeAction::ForkedAndRepointed => &mut counts.forked_and_repointed,
                    MergeAction::ForkDiffRefreshed => &mut counts.fork_diffs_refreshed,
                    MergeAction::Deferred => &mut counts.deferred,
                    MergeAction::Refused => &mut counts.refused,
                    MergeAction::SkippedEdited => &mut counts.skipped_edited,
                    MergeAction::DroppedRemoved => &mut counts.dropped_removed,
                    MergeAction::DroppedForked => &mut counts.dropped_forked,
                    MergeAction::ForkKept => &mut counts.forks_kept,
                };
                *n += 1;
            }
        }
        Self { report_only, events, counts, attention, notices: Vec::new(), emission: None }
    }
}

/// The run as a human reads it — what the walk used to print as it went.
pub(crate) fn render_merge(r: &MergeReport) -> String {
    let mut out = String::new();
    let dry = r.report_only;
    for e in &r.events {
        match e {
            MergeEvent::Note { text } => out.push_str(&format!("{}\n", text)),
            MergeEvent::Warning { file, text } => out.push_str(&format!("  WARNING {}: {}\n", file, text)),
            MergeEvent::Prerequisites { wrote, missing, refused } => {
                // What the estate's packs oblige it to declare and it did not. A
                // `--report-only` run says what it would write; a refusal says why it
                // could not, and both set `attention`.
                for w in wrote {
                    out.push_str(&format!("  prerequisite written: {}\n", w));
                }
                if let Some(why) = refused {
                    out.push_str(&format!("  prerequisites NOT written: {}\n", why));
                }
                for m in missing {
                    out.push_str(&format!("  {} {}\n", if dry { "would declare" } else { "still missing:" }, m));
                }
            }
            MergeEvent::EmissionDelta { lines } => {
                out.push_str(if dry {
                    "\n  what this merge would change in the transpiled output:\n"
                } else {
                    "\n  what this merge changed in the transpiled output:\n"
                });
                for l in lines {
                    out.push_str(&format!("{}\n", l));
                }
                if !dry {
                    out.push_str("  hcl/ on disk is NOT regenerated by this command — run `satz transpile`,\n");
                    out.push_str("  read `git diff hcl/main.tf`, then `tofu plan` before applying.\n");
                }
            }
            MergeEvent::Pack { file, action, fork, diff, versions, reason } => {
                let arrow = versions.clone().unwrap_or_default();
                let line = match (action, dry) {
                    (MergeAction::Installed, true) => Some(format!("  would install {}", file)),
                    (MergeAction::ArtifactUpdated, true) => Some(format!("  would update artifact {}", file)),
                    (MergeAction::DocOnly, true) => Some(format!("  would update {} (doc/format only)", file)),
                    (MergeAction::Installed | MergeAction::ArtifactUpdated | MergeAction::DocOnly | MergeAction::Current, _) => None,
                    (MergeAction::UnusedOverwritten, true) => {
                        Some(format!("  would overwrite unused {} (differs; git history keeps it if tracked)", file))
                    }
                    (MergeAction::UnusedOverwritten, false) => {
                        Some(format!("  overwrote unused {} (differed; git history keeps it if tracked)", file))
                    }
                    (MergeAction::ForkDiffRefreshed, true) => {
                        Some(format!("  would update {} (fork {} present)", file, fork.clone().unwrap_or_default()))
                    }
                    (MergeAction::ForkDiffRefreshed, false) => Some(format!(
                        "  fork {}: upstream moved {} — review {}",
                        pack_stem(std::path::Path::new(file)).unwrap_or_else(|| PathBuf::from(file)).display(),
                        arrow,
                        diff.clone().unwrap_or_default()
                    )),
                    (MergeAction::AdoptedInPlace, true) => Some(format!("  would adopt {} in place ({})", file, arrow)),
                    (MergeAction::AdoptedInPlace, false) => {
                        Some(format!("  adopted {} in place ({}) — the estate keeps using the pristine name", file, arrow))
                    }
                    (MergeAction::ForkedAndRepointed, true) => Some(format!(
                        "  would fork {} -> {} and repoint the estate (upstream {})",
                        file,
                        fork.clone().unwrap_or_default(),
                        arrow
                    )),
                    (MergeAction::ForkedAndRepointed, false) => Some(format!(
                        "  forked {} -> {} (upstream {}); estate repointed — adoption delta in {}",
                        file,
                        fork.clone().unwrap_or_default(),
                        arrow,
                        diff.clone().unwrap_or_default()
                    )),
                    (MergeAction::Deferred, _) => Some(format!(
                        "  DEFERRED {}: needs a fork+repoint, which cannot share a run with --adopt (the repoint proves itself by transpile identity). Re-run `merge-presets` without --adopt.",
                        file
                    )),
                    (MergeAction::SkippedEdited, _) => Some(format!(
                        "  --adopt all SKIPPED {}: same version as upstream but different content — that is a local EDIT, not staleness. Name it explicitly to overwrite it.",
                        file
                    )),
                    (MergeAction::Refused, _) => {
                        Some(format!("  REFUSED {}: {}", file, reason.clone().unwrap_or_default()))
                    }
                    (MergeAction::DroppedRemoved, _) => Some(format!(
                        "  {} {}: {}",
                        if dry { "would remove" } else { "removed" },
                        file,
                        reason.clone().unwrap_or_default()
                    )),
                    (MergeAction::DroppedForked, true) => Some(format!(
                        "  would fork {} -> {} and repoint the estate: {}",
                        file,
                        fork.clone().unwrap_or_default(),
                        reason.clone().unwrap_or_default()
                    )),
                    (MergeAction::DroppedForked, false) => Some(format!(
                        "  forked {} -> {}; estate repointed: {}",
                        file,
                        fork.clone().unwrap_or_default(),
                        reason.clone().unwrap_or_default()
                    )),
                    (MergeAction::ForkKept, _) => Some(format!(
                        "  {} {}: {}",
                        if dry { "would keep" } else { "kept" },
                        file,
                        reason.clone().unwrap_or_default()
                    )),
                };
                if let Some(l) = line {
                    out.push_str(&l);
                    out.push('\n');
                }
            }
        }
    }
    let c = &r.counts;
    out.push_str(&format!(
        "\nmerge-presets: {} installed, {} current, {} artifacts updated, {} doc-only, {} unused overwritten, \
         {} adopted in place, {} forked+repointed, {} fork diffs refreshed, {} dropped and removed, {} dropped and forked, \
         {} forks kept, {} deferred, {} refused, {} skipped (local edits).\n",
        c.installed,
        c.current,
        c.artifacts_updated,
        c.doc_only,
        c.unused_overwritten,
        c.adopted_in_place,
        c.forked_and_repointed,
        c.fork_diffs_refreshed,
        c.dropped_removed,
        c.dropped_forked,
        c.forks_kept,
        c.deferred,
        c.refused,
        c.skipped_edited
    ));
    out.push_str(&crate::notices::render(&r.notices));
    out
}

/// The reconciling update — provenance by suffix, no snapshots:
///
/// Pristine names belong to upstream and are always overwritable. A preset that
/// is USED by the estate never changes silently: if upstream moved semantically,
/// the current content is preserved as `X.local.satz`, the estate's `use` is
/// repointed to it (verified by transpile identity — guaranteed, the fork IS the
/// old content), and `X.diff.satz` is written with the CURRENT adoption delta
/// (refreshed on every update, not an accumulating ledger — git is the history).
/// Adoption = point the estate back at the pristine name and delete fork + diff.
///
/// Semantic change = the transpiled canonical form differs (comments/formatting
/// don't fork anything). Version fields cross-check: same version + different
/// semantics warns (upstream release-hygiene bug).
///
/// What the run does to the transpiled output is a WARNING, never a refusal (ADR 0115): a
/// new library may change what the estate writes — an artifact, a pack the estate did not
/// seem to use, an adoption — and the run says which resources move. Only the repoint is
/// held to identity, because a repoint that changes the output is satz's own error. A
/// `--report-only` run says the same before anything is written: it runs the merge in a
/// copy of the estate's folder and reports the difference.
pub(crate) async fn run_merge_presets(
    presets_dir: &str,
    pristine_dir: Option<PathBuf>,
    estate_arg: Option<PathBuf>,
    tool_config: &crate::settings::ToolConfig,
    runtime_config: &crate::settings::ToolConfig,
    report_only: bool,
    adopt: &[String],
) -> Result<MergeReport, BoxErr> {
    let pristine = pristine_source(pristine_dir, runtime_config).await?;
    merge_from(&pristine, presets_dir, estate_arg, tool_config, runtime_config, report_only, adopt, Undo::Git)
}

/// What stands behind a run's writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Undo {
    /// the estate's repository: the run refuses a repoint into uncommitted changes
    Git,
    /// a throwaway copy the preview runs in: nothing to protect, and no repository
    Copy,
}

/// A write the walk decided and makes after the repoint is proven: a library file that
/// is not part of a repoint. Held back so the identity proof compares the repoint alone.
enum Later {
    Install(PathBuf, String),
    Remove { path: PathBuf, rel: PathBuf },
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn merge_from(
    pristine: &Path,
    presets_dir: &str,
    estate_arg: Option<PathBuf>,
    tool_config: &crate::settings::ToolConfig,
    runtime_config: &crate::settings::ToolConfig,
    report_only: bool,
    adopt: &[String],
    undo: Undo,
) -> Result<MergeReport, BoxErr> {
    let mut events: Vec<MergeEvent> = Vec::new();
    let local_base = PathBuf::from(presets_dir);
    crate::fsx::create_dir_all(&local_base)?;
    // Adoption and auto-forking cannot share a run. The fork+repoint proves
    // itself by transpile identity, and an adoption legitimately CHANGES the
    // transpiled output — running both would make that proof meaningless (or,
    // worse, roll a good repoint back). One run, one kind of operation.
    let adopting = !adopt.is_empty();
    let pristine = pristine.to_path_buf();
    // The pack lines come from the graph that arrived with these packs.
    let graph = crate::pack_graph::read(&pristine)?;
    if graph.is_none() && !report_only {
        events.push(MergeEvent::Note {
            text: format!(
                "note: {} is not there — no pack line is written; the packs themselves are merged",
                pristine.join(crate::pack_graph::GRAPH_FILE).display()
            ),
        });
    }

    // ---- estate context: which pack stems are actually included -------------
    let estate = match estate_arg {
        Some(e) => Some(e),
        None => find_estate(&runtime_config.yaml_dir),
    };
    let mut used_stems: BTreeSet<PathBuf> = BTreeSet::new();
    let mut used_files: BTreeSet<PathBuf> = BTreeSet::new();
    if let Some(est) = &estate {
        // The same `use`-graph walk `check-presets` makes — no include manifest,
        // so a satz estate is read as satz rather than through a generated twin.
        for rel in used_preset_files(est, presets_dir, &runtime_config.include_dirs)? {
            if let Some(stem) = pack_stem(&rel) {
                used_stems.insert(stem);
            }
            used_files.insert(rel);
        }
    } else {
        events.push(MergeEvent::Note {
            text: format!(
                "note: no estate found in '{}' — used-preset protection inactive; changed presets are reported, not forked",
                runtime_config.yaml_dir
            ),
        });
    }

    // baseline for the self-verifying estate edit. It must be taken BEFORE the first
    // pack is written — the fork+repoint proof and the adoption delta compare against
    // it — so an estate whose own pack copies no longer transpile cannot be merged: the
    // commonest way there is an estate param renamed while a pack copy still binds the
    // old name. `get-presets --force` refreshes the pristine copies without transpiling,
    // which is the way through; say it rather than stop at the transpile error.
    //
    // Every transpile in this run is quiet about missing prerequisites: the last step
    // writes them, and at validation level `error` a transpile that reported them would
    // refuse before that step ran — here, after an adoption, or in the step itself.
    let findings_once = if undo == Undo::Git { crate::FindingsOutput::Stderr } else { crate::FindingsOutput::Silent };
    let baseline = match (&estate, report_only) {
        // the estate's messages print once, here, and never from the preview's copy
        (Some(est), false) => Some(crate::transpile_sorted_b(est, tool_config, runtime_config, crate::PrerequisiteFindings::Quiet, findings_once).map_err(|e| {
            format!(
                "{} does not transpile, so merge-presets changed nothing.\n\
                 merge-presets transpiles the estate before it changes anything, and it does not transpile:\n  {}\n\
                 If a pack copy under {} is what fails — a param the estate renamed that the copy still binds —\n\
                 `satz get-presets --force` refreshes the packs the estate uses without transpiling (it lists them first);\n\
                 then run merge-presets again. A `.local.satz` fork is the estate's own file: edit it by hand.",
                est.display(),
                e,
                presets_dir
            )
        })?),
        _ => None,
    };
    let estate_dirty = match (estate.as_deref(), undo) {
        (Some(e), Undo::Git) => is_git_dirty(e)?,
        _ => false,
    };
    // what is open before a pack is written, so the run shows what it opens
    let notices_before = match (&estate, report_only, undo) {
        (Some(est), false, Undo::Git) => Some(crate::notices::open(est, runtime_config)?),
        _ => None,
    };

    // ---- upstream inventory --------------------------------------------------
    let mut upstream_files = Vec::new();
    let mut stack = vec![pristine.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if !library_entry(&p) { continue; }
            if p.is_dir() { stack.push(p); continue; }
            let name = p.to_string_lossy();
            // a fork or a delta in the UPSTREAM tree would make pack_stem
            // collapse it onto the user's own `.local.satz` and overwrite it
            if name.ends_with(".local.satz") || name.ends_with(".diff.satz") {
                return Err(format!("merge-presets: {} is a local fork/delta inside the pristine dir — upstream carries pristine packs only", p.display()).into());
            }
            upstream_files.push(p.strip_prefix(&pristine)?.to_path_buf());
        }
    }
    upstream_files.sort();
    upstream_files.dedup();
    let library: BTreeSet<PathBuf> = upstream_files.iter().cloned().collect();
    let dropped = dropped_files(&pristine, &library)?;
    let mut needs_attention = false;
    // one place builds a pack's event, so an outcome cannot be recorded with one
    // spelling here and another there
    let pack = |action: MergeAction, rel: &Path| MergeEvent::Pack {
        file: rel.display().to_string(),
        action,
        fork: None,
        diff: None,
        versions: None,
        reason: None,
    };
    // rollback journal for the estate edit: (path, previous content) + created files
    let mut journal: Vec<(PathBuf, String)> = Vec::new();
    let mut created: Vec<PathBuf> = Vec::new();
    let mut estate_edited = false;
    let mut later: Vec<Later> = Vec::new();

    for rel in &upstream_files {
        let up_path = pristine.join(rel);
        let lo_path = local_base.join(rel);
        let up = crate::fsx::read_to_string(&up_path)?;

        if !lo_path.exists() {
            events.push(pack(MergeAction::Installed, rel));
            if report_only { continue; }
            later.push(Later::Install(lo_path, up));
            continue;
        }
        let lo = crate::fsx::read_to_string(&lo_path)?;
        if lo == up {
            events.push(pack(MergeAction::Current, rel));
            continue;
        }

        let fname = rel.file_name().unwrap_or_default().to_string_lossy().to_string();
        // every file of the library that is not a pack is an artifact — docs, data
        // (catalogs, import-config, the pack graph, the `.txt` lists) and the scripts a
        // pack's action runs: upstream owns it, it is never parsed, nothing is forked
        let is_artifact = !fname.ends_with(".satz");
        if is_artifact {
            events.push(pack(MergeAction::ArtifactUpdated, rel));
            if report_only { continue; }
            later.push(Later::Install(lo_path, up));
            continue;
        }

        // semantic comparison in the canonical form (the parsed AST, printed
        // without comments/formatting/version — same as check-presets)
        let sem_equal = match (satz_core::satz::parse(&lo), satz_core::satz::parse(&up)) {
            (Ok(a), Ok(b)) => satz_core::satz::canonical(&a) == satz_core::satz::canonical(&b),
            _ => false,
        };
        if sem_equal {
            events.push(pack(MergeAction::DocOnly, rel));
            if report_only { continue; }
            later.push(Later::Install(lo_path, up));
            continue;
        }

        // version hygiene cross-check (packs carry in-file versions)
        let (v_lo, v_up) = (
            satz_version(&lo_path.display().to_string(), &lo)?,
            satz_version(&format!("upstream {}", lo_path.display()), &up)?,
        );
        if v_lo.is_some() && v_lo == v_up {
            events.push(MergeEvent::Warning {
                file: rel.display().to_string(),
                text: "content changed semantically but the pack version did not — upstream release-hygiene bug".to_string(),
            });
            needs_attention = true;
        }

        let stem = pack_stem(rel).unwrap_or_else(|| rel.clone());
        let fork_rel = PathBuf::from(format!("{}.local.satz", stem.display()));
        let fork_path = local_base.join(&fork_rel);
        let diff_path = local_base.join(format!("{}.diff.satz", stem.display()));
        let used = used_stems.contains(&stem);

        if fork_path.exists() {
            // existing fork: pristine tracks upstream, diff refreshed below
            events.push(MergeEvent::Pack {
                file: rel.display().to_string(),
                action: MergeAction::ForkDiffRefreshed,
                fork: Some(fork_rel.display().to_string()),
                diff: Some(diff_path.display().to_string()),
                versions: Some(version_arrow(&v_lo, &v_up)),
                reason: None,
            });
            needs_attention = true;
            let stem_name = stem.file_name().unwrap_or_default().to_string_lossy().to_string();
            if let Some(text) = adopt_names_a_fork(adopt, &stem_name, &stem, rel, &fork_rel, &diff_path) {
                events.push(MergeEvent::Note { text });
            }
            if report_only { continue; }
            later.push(Later::Install(lo_path, up));
            continue;
        }

        if !used {
            events.push(pack(MergeAction::UnusedOverwritten, rel));
            if report_only { continue; }
            later.push(Later::Install(lo_path, up));
            continue;
        }

        // USED + semantically changed. `--adopt` turns this into the deliberate
        // in-place upgrade: overwrite the pristine name, leave the estate's `use`
        // alone, and show the EMISSION delta — which is what the operator is
        // actually deciding about, not the preset diff.
        let stem_name = stem.file_name().unwrap_or_default().to_string_lossy().to_string();
        let behind = v_lo.is_some() && v_up.is_some() && v_lo != v_up;
        let choice = adopt_choice(adopt, &stem_name, &stem, behind);
        if choice == AdoptChoice::SkipEdited {
            events.push(pack(MergeAction::SkippedEdited, rel));
            needs_attention = true;
            continue;
        }
        if choice == AdoptChoice::Adopt {
            events.push(MergeEvent::Pack {
                file: rel.display().to_string(),
                action: MergeAction::AdoptedInPlace,
                fork: None,
                diff: None,
                versions: Some(version_arrow(&v_lo, &v_up)),
                reason: None,
            });
            needs_attention = true;
            if report_only { continue; }
            later.push(Later::Install(lo_path, up));
            continue;
        }
        if adopting {
            events.push(pack(MergeAction::Deferred, rel));
            needs_attention = true;
            continue;
        }

        // USED + semantically changed + no fork -> auto-fork + repoint
        if report_only {
            events.push(MergeEvent::Pack {
                file: rel.display().to_string(),
                action: MergeAction::ForkedAndRepointed,
                fork: Some(fork_rel.display().to_string()),
                diff: Some(diff_path.display().to_string()),
                versions: Some(version_arrow(&v_lo, &v_up)),
                reason: None,
            });
            needs_attention = true;
            continue;
        }
        if estate_dirty {
            events.push(MergeEvent::Pack {
                file: rel.display().to_string(),
                action: MergeAction::Refused,
                fork: None,
                diff: None,
                versions: None,
                reason: Some(
                    "estate file has uncommitted changes — commit/stash it so the repoint stays an isolated edit (pack left untouched)"
                        .to_string(),
                ),
            });
            needs_attention = true;
            continue; // pristine NOT updated either: the estate still creates the old content
        }
        let est = estate.clone().expect("used_stems nonempty implies estate");
        let est_text = crate::fsx::read_to_string(&est)?;
        match rewrite_estate_uses(&est_text, &est, &runtime_config.include_dirs, &lo_path, &fork_rel) {
            Some(new_text) => {
                if journal.iter().all(|(p, _)| p != &est) {
                    journal.push((est.clone(), est_text.clone()));
                }
                crate::fsx::write_verbatim(&fork_path, lo.as_bytes())?;
                created.push(fork_path.clone());
                journal.push((lo_path.clone(), lo.clone()));
                install(&lo_path, &up)?;
                crate::fsx::write_edited_satz(&est, &est_text, &new_text)?;
                estate_edited = true;
                events.push(MergeEvent::Pack {
                    file: rel.display().to_string(),
                    action: MergeAction::ForkedAndRepointed,
                    fork: Some(fork_rel.display().to_string()),
                    diff: Some(diff_path.display().to_string()),
                    versions: Some(version_arrow(&v_lo, &v_up)),
                    reason: None,
                });
                needs_attention = true;
            }
            None => {
                events.push(MergeEvent::Pack {
                    file: rel.display().to_string(),
                    action: MergeAction::Refused,
                    fork: None,
                    diff: None,
                    versions: None,
                    reason: Some(
                        "could not locate the estate `use` for this pack (used via another pack?) — fork it by hand".to_string(),
                    ),
                });
                needs_attention = true;
            }
        }
    }

    // ---- what the folder holds beside the library (ADR 0103) ------------------
    // A file the library dropped is removed, or forked when the estate uses it; the
    // adoption delta of a dropped pack goes, its fork stays; anything else that is not
    // the library's, a fork or a delta is named and left where it is.
    let mut kept_forks: BTreeSet<PathBuf> = BTreeSet::new();
    for rel in library_files(&local_base)? {
        if library.contains(&rel) {
            continue;
        }
        let file = rel.display().to_string();
        let event = |action: MergeAction, fork: Option<String>, reason: String| MergeEvent::Pack {
            file: file.clone(),
            action,
            fork,
            diff: None,
            versions: None,
            reason: Some(reason),
        };
        match classify_stray(&rel, &dropped) {
            Stray::Fork | Stray::Delta => {}
            Stray::Foreign => events.push(MergeEvent::Warning { file: file.clone(), text: foreign_text(presets_dir) }),
            Stray::DroppedDelta(original) => {
                events.push(event(
                    MergeAction::DroppedRemoved,
                    None,
                    format!("the preset library no longer carries {}, so there is nothing to compare its fork against", original.display()),
                ));
                kept_forks.insert(original);
                if report_only { continue; }
                later.push(Later::Remove { path: local_base.join(&rel), rel });
            }
            Stray::Dropped if !used_files.contains(&rel) => {
                events.push(event(
                    MergeAction::DroppedRemoved,
                    None,
                    "the preset library no longer carries it, and the estate does not use it".to_string(),
                ));
                kept_forks.insert(rel.clone());
                if report_only { continue; }
                later.push(Later::Remove { path: local_base.join(&rel), rel });
            }
            // USED, and the library no longer carries it: the fork a changed pack gets,
            // with nothing left upstream to compare it with
            Stray::Dropped => {
                let fork_rel = fork_sibling(&rel);
                let fork_path = local_base.join(&fork_rel);
                let lo_path = local_base.join(&rel);
                needs_attention = true;
                if fork_path.exists() {
                    events.push(event(
                        MergeAction::Refused,
                        None,
                        format!(
                            "the estate uses it, the preset library no longer carries it, and {} exists already — point the estate's `use` at that fork, or move the fork aside, and run merge-presets again",
                            fork_rel.display()
                        ),
                    ));
                    continue;
                }
                if adopting {
                    events.push(pack(MergeAction::Deferred, &rel));
                    continue;
                }
                if report_only {
                    events.push(event(MergeAction::DroppedForked, Some(fork_rel.display().to_string()), fork_kept_text(&rel)));
                    continue;
                }
                if estate_dirty {
                    events.push(event(
                        MergeAction::Refused,
                        None,
                        "estate file has uncommitted changes — commit/stash it so the repoint stays an isolated edit (pack left untouched)".to_string(),
                    ));
                    continue;
                }
                let est = estate.clone().expect("a used file implies an estate");
                let est_text = crate::fsx::read_to_string(&est)?;
                let lo = crate::fsx::read_to_string(&lo_path)?;
                match rewrite_estate_uses(&est_text, &est, &runtime_config.include_dirs, &lo_path, &fork_rel) {
                    Some(new_text) => {
                        if journal.iter().all(|(p, _)| p != &est) {
                            journal.push((est.clone(), est_text.clone()));
                        }
                        crate::fsx::write_verbatim(&fork_path, lo.as_bytes())?;
                        created.push(fork_path.clone());
                        journal.push((lo_path.clone(), lo));
                        crate::fsx::remove_file(&lo_path)?;
                        crate::fsx::write_edited_satz(&est, &est_text, &new_text)?;
                        estate_edited = true;
                        events.push(event(MergeAction::DroppedForked, Some(fork_rel.display().to_string()), fork_kept_text(&rel)));
                    }
                    None => events.push(event(
                        MergeAction::Refused,
                        None,
                        "could not locate the estate `use` for this pack (used via another pack?) — fork it by hand".to_string(),
                    )),
                }
            }
        }
    }
    for original in kept_forks {
        let fork = fork_sibling(&original);
        if local_base.join(&fork).exists() {
            events.push(MergeEvent::Pack {
                file: fork.display().to_string(),
                action: MergeAction::ForkKept,
                fork: None,
                diff: None,
                versions: None,
                reason: Some(fork_kept_text(&original)),
            });
        }
    }

    // The repoint proves itself, and alone: every other write of this run is still held
    // back, so the comparison is the estate with its forks against the estate before them.
    // A difference here is a `use` the walk did not repoint — a file the estate uses still
    // reads the pristine name — and the estate is never left edited that way.
    if estate_edited {
        let est = estate.clone().unwrap();
        let rollback = |journal: &Vec<(PathBuf, String)>, created: &Vec<PathBuf>| -> Result<(), BoxErr> {
            for p in created { let _ = std::fs::remove_file(p); }
            for (p, content) in journal.iter().rev() { crate::fsx::write_verbatim(p, content.as_bytes())?; }
            Ok(())
        };
        // a repoint that does not even transpile is rolled back the same way
        // as one that transpiles differently — the estate is never left edited
        let after = match crate::transpile_sorted_b(&est, tool_config, runtime_config, crate::PrerequisiteFindings::Quiet, crate::FindingsOutput::Silent) {
            Ok(a) => a,
            Err(e) => {
                rollback(&journal, &created)?;
                return Err(format!("merge-presets: the edited estate does not transpile ({}) — rolled back everything", e).into());
            }
        };
        if baseline.as_deref() != Some(after.as_str()) {
            rollback(&journal, &created)?;
            return Err(format!(
                "merge-presets: the fork repoint changed the transpiled output — rolled back everything, nothing was written. \
                 A file the estate uses still reads a forked pack under its pristine name (a `use` in another pack); \
                 fork it by hand. What changed:\n{}",
                emission_delta(baseline.as_deref().unwrap_or_default(), &after)
            )
            .into());
        }
        events.push(MergeEvent::Note { text: "  estate edit verified: transpiled output identical.".to_string() });
    }

    // the library's other files, now that the repoint stands
    for w in later {
        match w {
            Later::Install(path, content) => {
                if let Some(parent) = path.parent() {
                    crate::fsx::create_dir_all(parent)?;
                }
                install(&path, &content)?;
            }
            Later::Remove { path, rel } => {
                crate::fsx::remove_file(&path)?;
                remove_emptied_dirs(&local_base, &rel)?;
            }
        }
    }

    // The line for a pack the library has and this estate does not. A pack shipped after an
    // estate was written has no `use` line there, so its question is inert — this is what
    // closes that, and it writes every line the same way, which a person does not.
    if !report_only {
        let lines = match (estate.as_deref(), &graph) {
            (Some(est), Some(g)) => adopt_pack_lines(est, g),
            _ => Ok(Vec::new()),
        };
        match lines {
            Ok(added) => {
                for (path, phase) in &added {
                    events.push(MergeEvent::Note {
                        text: format!("  wrote a commented `use` line for {} ({})", path, phase),
                    });
                }
                if !added.is_empty() {
                    events.push(MergeEvent::Note {
                        text: format!(
                            "  {} pack line(s) added, commented — uncomment one, or answer its question, to use it",
                            added.len()
                        ),
                    });
                }
            }
            Err(e) => events.push(MergeEvent::Note { text: format!("  could not write the new pack lines: {}", e) }),
        }
    }

    // refresh every fork's adoption delta (idempotent)
    if !report_only {
        for removed in refresh_adoption_diffs(&local_base)? {
            events.push(MergeEvent::Note { text: format!("  removed orphaned {} (fork adopted)", removed.display()) });
        }
    }

    // What the run did to the output: a warning with the resources that move, never a
    // refusal. A new library may change what the estate writes, and that is the operator's
    // to read and plan, not the run's to undo.
    let mut emission = None;
    if let (false, Some(est), Some(before)) = (report_only, &estate, &baseline) {
        let e = match crate::transpile_sorted_b(est, tool_config, runtime_config, crate::PrerequisiteFindings::Quiet, crate::FindingsOutput::Silent) {
            Ok(after) if &after == before => Emission::Unchanged,
            Ok(after) => Emission::Changed(emission_delta(before, &after).lines().map(str::to_string).collect()),
            Err(e) => Emission::Broken(e.to_string()),
        };
        needs_attention |= emission_events(&mut events, est, &e, false);
        emission = Some(e);
    }
    // A walk that would write nothing cannot move the output: no copy is made for it.
    let writes = events.iter().any(|e| {
        matches!(e, MergeEvent::Pack { action, .. } if !matches!(
            action,
            MergeAction::Current | MergeAction::Deferred | MergeAction::Refused | MergeAction::SkippedEdited | MergeAction::ForkKept
        ))
    });
    if let (true, true, Some(est), Undo::Git) = (report_only, writes, &estate, undo) {
        let e = match preview_emission(&pristine, est, tool_config, runtime_config, adopt) {
            Ok(e) => e,
            Err(e) => Emission::Unpreviewed(e.to_string()),
        };
        needs_attention |= emission_events(&mut events, est, &e, true);
    }

    // Last, and after the repoint proof: a pack the estate gained may write a type
    // whose role or API the estate does not declare yet, and the pickup is exactly
    // when that becomes true. It runs here rather than earlier because a
    // prerequisite write legitimately changes the emission, and the proof above
    // compares the estate with itself. Its transpiles are quiet about the gap, as
    // `update-prerequisites`' are: the report is this step's output.
    if let (Some(est), Undo::Git) = (&estate, undo) {
        match crate::prerequisites_report(est, tool_config, runtime_config, crate::PrerequisiteFindings::Quiet) {
            Ok(report) => {
                let missing: Vec<String> = crate::prerequisites::describe(&report.write)
                    .into_iter()
                    .chain(report.missing_apis.iter().map(|a| format!("{} on {}", a.api, a.project)))
                    .collect();
                if missing.is_empty() {
                    // nothing to say: the estate already declares what its packs need
                } else if report_only {
                    events.push(MergeEvent::Prerequisites { wrote: Vec::new(), missing, refused: None });
                    needs_attention = true;
                } else {
                    match crate::prerequisites_write(est, &report, tool_config, runtime_config, crate::PrerequisiteFindings::Quiet) {
                        Ok((wrote, _)) => events.push(MergeEvent::Prerequisites { wrote, missing: Vec::new(), refused: None }),
                        Err(e) => {
                            events.push(MergeEvent::Prerequisites {
                                wrote: Vec::new(),
                                missing,
                                refused: Some(e.to_string()),
                            });
                            needs_attention = true;
                        }
                    }
                }
            }
            // an estate that cannot be transpiled or names no estate account has a
            // louder problem than this step; the packs are already written either way
            Err(e) => events.push(MergeEvent::Note {
                text: format!(
                    "  prerequisites not checked for {}: {}",
                    est.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default(),
                    e.to_string().rsplit(": ").next().unwrap_or("")
                ),
            }),
        }
    }

    let mut report = MergeReport::counted(events, report_only, needs_attention);
    report.emission = emission;
    if let (Some(est), Some(before)) = (&estate, notices_before) {
        report.notices = crate::notices::opened(&before, &crate::notices::open(est, runtime_config)?);
    }
    Ok(report)
}

/// The events that say what a merge does to the output; true when that needs a human — an
/// estate that no longer transpiles. A change alone is a warning: it needs reading, not
/// fixing.
fn emission_events(events: &mut Vec<MergeEvent>, estate: &Path, e: &Emission, dry: bool) -> bool {
    let file = estate.display().to_string();
    match e {
        Emission::Unchanged => false,
        Emission::Changed(lines) => {
            events.push(MergeEvent::Warning {
                file,
                text: if dry {
                    "this merge would change what the estate writes — see below; `tofu plan` shows the change once it is merged and transpiled".to_string()
                } else {
                    "this merge changed what the estate writes — see below; transpile and read `tofu plan` before applying, `git checkout` undoes the merge".to_string()
                },
            });
            events.push(MergeEvent::EmissionDelta { lines: lines.clone() });
            false
        }
        Emission::Broken(why) => {
            events.push(MergeEvent::Warning {
                file,
                text: if dry {
                    format!("after this merge the estate would not transpile: {why}")
                } else {
                    format!("after this merge the estate does not transpile: {why} — `git checkout` undoes the merge")
                },
            });
            true
        }
        Emission::Unpreviewed(why) => {
            events.push(MergeEvent::Warning {
                file,
                text: format!("what this merge would change in the output is not known — the preview could not run: {why}"),
            });
            true
        }
    }
}

/// What a merge would do to the estate's output, found by making it: the estate's folder is
/// copied — without `.git`, the HCL folder and the schemas, which the merge does not change
/// and the copy reads in place — the merge runs in the copy against the same library, and
/// the copy's output is compared with the estate's. The copy is removed afterwards. What
/// the merge reads or writes must lie inside the folder; a path outside it would be
/// written in place, so it is refused.
fn preview_emission(
    pristine: &Path,
    estate: &Path,
    tool_config: &crate::settings::ToolConfig,
    runtime_config: &crate::settings::ToolConfig,
    adopt: &[String],
) -> Result<Emission, BoxErr> {
    let copy = PreviewCopy::make(runtime_config, estate)?;
    // what the copy says names the estate's own folder, not the copy's
    let root = crate::fsx::canonicalize(runtime_config.dir.as_deref().unwrap_or(Path::new(".")))?;
    let here = |text: String| text.replace(&copy.dir.to_string_lossy().into_owned(), &root.to_string_lossy());
    let report = match merge_from(
        pristine,
        &copy.runtime.presets_dir,
        Some(copy.estate.clone()),
        tool_config,
        &copy.runtime,
        false,
        adopt,
        Undo::Copy,
    ) {
        Ok(r) => r,
        // a refusal in the copy is the refusal the real run would meet
        Err(e) => return Ok(Emission::Broken(here(format!("the merge would be refused: {e}")))),
    };
    match report.emission {
        Some(Emission::Broken(why)) => Ok(Emission::Broken(here(why))),
        Some(e) => Ok(e),
        None => Err("the preview made no transpile — no baseline in the copy".into()),
    }
}

/// The copy of an estate's folder a preview merges in, removed when dropped.
struct PreviewCopy {
    dir: PathBuf,
    runtime: crate::settings::ToolConfig,
    estate: PathBuf,
}

impl PreviewCopy {
    fn make(runtime: &crate::settings::ToolConfig, estate: &Path) -> Result<Self, BoxErr> {
        let root = runtime
            .dir
            .as_deref()
            .ok_or("the estate has no config.toml folder to copy for the preview")?;
        let root = crate::fsx::canonicalize(root)?;
        let canon = |p: &str| canonical_lenient(Path::new(p));
        // not copied: the repository, and what the merge never changes — read in place
        let skip: Vec<PathBuf> = [&runtime.hcl_dir, &runtime.schema_dir].iter().map(|d| canon(d)).collect();
        let dir = std::env::temp_dir().join(format!("satz-merge-preview-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        // the guard first, so a failure below still removes the copy
        let mut copy = Self { dir: dir.clone(), runtime: runtime.clone(), estate: PathBuf::new() };
        copy_estate_tree(&root, &dir, &skip, true)?;
        let inside = |field: &str, p: &str| -> Result<String, BoxErr> {
            let c = canon(p);
            let rel = c.strip_prefix(&root).map_err(|_| {
                format!(
                    "{field} = {} lies outside the estate's folder {} — the preview merges in a copy of that folder, and would read or write this path in place",
                    p,
                    root.display()
                )
            })?;
            Ok(dir.join(rel).to_string_lossy().into_owned())
        };
        let mut rc = runtime.clone();
        rc.dir = Some(dir.clone());
        rc.yaml_dir = inside("yaml_dir", &runtime.yaml_dir)?;
        rc.presets_dir = inside("presets_dir", &runtime.presets_dir)?;
        rc.packs_dir = inside("packs_dir", &runtime.packs_dir)?;
        rc.interfaces_dir = inside("interfaces_dir", &runtime.interfaces_dir)?;
        rc.include_dirs = runtime.include_dirs.iter().map(|d| inside("include_dirs", d)).collect::<Result<_, _>>()?;
        copy.estate = PathBuf::from(inside("the estate", &estate.to_string_lossy())?);
        copy.runtime = rc;
        Ok(copy)
    }
}

impl Drop for PreviewCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A path's canonical form, for one that need not exist yet (a `packs_dir` nobody made): the
/// nearest existing ancestor canonicalized, the rest appended.
fn canonical_lenient(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf())
    };
    let mut rest = Vec::new();
    let mut at = abs.as_path();
    loop {
        if let Ok(c) = crate::fsx::canonicalize(at) {
            return rest.iter().rev().fold(c, |acc: PathBuf, part| acc.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                at = parent;
            }
            _ => return abs,
        }
    }
}

/// Copy `from` into `to`, leaving out `skip` and, at the top, every hidden entry (`.git`).
fn copy_estate_tree(from: &Path, to: &Path, skip: &[PathBuf], top: bool) -> std::io::Result<()> {
    crate::fsx::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        if top && entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if skip.iter().any(|s| s == &path) {
            continue;
        }
        let target = to.join(entry.file_name());
        if std::fs::metadata(&path)?.is_dir() {
            copy_estate_tree(&path, &target, skip, false)?;
        } else {
            crate::fsx::copy_file(&path, &target)?;
        }
    }
    Ok(())
}

/// What `--adopt` says about one pack.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AdoptChoice {
    /// Overwrite the pristine name in place, leave the estate's `use` alone.
    Adopt,
    /// `--adopt all` met a pack that differs at the SAME version. That is an
    /// EDIT, not staleness, and blanket-overwriting it would throw away a
    /// customer's change without anyone naming it. Blanket means "everything
    /// merely behind", never "everything".
    SkipEdited,
    /// Not selected — the normal fork path applies.
    No,
}

/// `--adopt <stem>` naming a pack the estate runs as its fork: the fork is the estate's own and
/// `merge-presets` never changes it or the `use` line that reads it, so the adoption is an edit
/// the operator makes. Says which: the line, from the fork to the library's file, after reading
/// the adoption delta. `None` when `--adopt` does not name the pack (`all` included: a fork is
/// never adopted wholesale).
fn adopt_names_a_fork(adopt: &[String], stem_name: &str, stem: &Path, rel: &Path, fork_rel: &Path, diff: &Path) -> Option<String> {
    let named = adopt.iter().any(|a| a == stem_name || Path::new(a) == stem);
    named.then(|| {
        format!(
            "  --adopt {}: the estate uses the fork {}, which merge-presets never changes — the library's {} was updated beside it. To adopt it, read {} and change the estate's `use` line from {} to {}, then transpile and read the plan",
            stem_name,
            fork_rel.display(),
            rel.display(),
            diff.display(),
            fork_rel.display(),
            rel.display()
        )
    })
}

pub(crate) fn adopt_choice(adopt: &[String], stem_name: &str, stem: &Path, behind: bool) -> AdoptChoice {
    let named = adopt.iter().any(|a| a == stem_name || Path::new(a) == stem);
    if named {
        return AdoptChoice::Adopt;
    }
    if adopt.iter().any(|a| a == "all") {
        return if behind { AdoptChoice::Adopt } else { AdoptChoice::SkipEdited };
    }
    AdoptChoice::No
}

/// Summarize what an adoption does to the transpiled HCL code, from two *sorted*
/// transpiler outputs. Sorted text cannot attribute a changed attribute to its
/// resource, so resources are named and everything else is counted — enough to
/// tell "one policy disappears" from "one attribute moves", which is the whole
/// question before a `tofu plan`.
fn emission_delta(before: &str, after: &str) -> String {
    fn addresses(s: &str) -> BTreeSet<String> {
        s.lines()
            .filter_map(|l| {
                let t = l.trim();
                let rest = t.strip_prefix("resource ")?;
                Some(rest.trim_end_matches(" {").replace('"', "").replace(' ', "."))
            })
            .collect()
    }
    let (a, b) = (addresses(before), addresses(after));
    let mut out = String::new();
    for gone in a.difference(&b) {
        out.push_str(&format!("    - {gone}  (REMOVED)\n"));
    }
    for new in b.difference(&a) {
        out.push_str(&format!("    + {new}  (added)\n"));
    }
    let before_lines: Vec<&str> = before.lines().collect();
    let after_lines: Vec<&str> = after.lines().collect();
    let changed = before_lines.iter().filter(|l| !after_lines.contains(*l)).count()
        + after_lines.iter().filter(|l| !before_lines.contains(*l)).count();
    let resource_lines = a.symmetric_difference(&b).count();
    let attr = changed.saturating_sub(resource_lines);
    if attr > 0 {
        out.push_str(&format!(
            "    ~ {attr} other line(s) differ — attribute changes, plus the bodies of any resource named above\n"
        ));
    }
    if out.is_empty() {
        out.push_str("    (none — the estate overrides everything that moved)\n");
    }
    out
}

/// The single estate file: a `.satz` in yaml_dir whose header declares `estate`.
fn find_estate(yaml_dir: &str) -> Option<PathBuf> {
    let mut found = Vec::new();
    for e in std::fs::read_dir(yaml_dir).ok()?.flatten() {
        let p = e.path();
        let name = p.to_string_lossy().to_string();
        if name.contains(".local.") || p.extension().and_then(|x| x.to_str()) != Some("satz") {
            continue;
        }
        if let Ok(src) = std::fs::read_to_string(&p) {
            if let Ok(f) = satz_core::satz::parse(&src) {
                if f.estate.is_some() && !f.is_pack {
                    found.push(p);
                }
            }
        }
    }
    if found.len() == 1 { found.pop() } else { None }
}

/// rel path -> pack stem: strip the `.satz` suffix and a `.local` marker.
fn pack_stem(rel: &Path) -> Option<PathBuf> {
    let s = rel.to_string_lossy();
    let stem = s.strip_suffix(".satz")?;
    let stem = stem.strip_suffix(".local").unwrap_or(stem);
    Some(PathBuf::from(stem))
}

/// The `version` a pack states, or the parse error. A pack that does not parse
/// has no version to compare, and "content changed" would hide that.
fn satz_version(what: &str, src: &str) -> Result<Option<String>, String> {
    satz_core::satz::parse(src).map(|f| f.version).map_err(|e| format!("{}:{}: {}", what, e.line, e.msg))
}

fn version_arrow(a: &Option<String>, b: &Option<String>) -> String {
    match (a, b) {
        (Some(x), Some(y)) => format!("{} -> {}", x, y),
        _ => "content changed".to_string(),
    }
}

/// "clean" is an answer git gave, never a fallback: outside a repository or
/// without git the estate edit has no undo, so the question is an error.
fn is_git_dirty(path: &Path) -> Result<bool, String> {
    let dir = path.parent().ok_or_else(|| format!("{}: no parent directory", path.display()))?;
    let out = std::process::Command::new("git")
        .arg("-C").arg(dir)
        .args(["status", "--porcelain", "--"])
        .arg(path)
        .output()
        .map_err(|e| format!("git status on {}: {} — merge-presets edits the estate and needs git for the undo", path.display(), e))?;
    if !out.status.success() {
        return Err(format!(
            "git status on {} failed: {} — merge-presets edits the estate and needs a repository for the undo",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(!out.stdout.is_empty())
}

/// Write a commented `use` line for every pack `graph` offers that the estate has no line
/// for — active or commented, under its pristine name or its `.local` fork — each where the
/// graph's order puts it (`crate::preset_lines::place_line`): after the pack before it in the same
/// place, inside the block the graph names, never at the end of a file whose blocks read
/// a param the line's pack declares.
///
/// It prints nothing: `merge-presets` is also the `satz_merge_presets` tool, whose stdout
/// is the MCP stream, so everything it has to say goes back to the caller.
fn adopt_pack_lines(estate: &Path, graph: &PackGraph) -> Result<Vec<(String, String)>, BoxErr> {
    let src = crate::fsx::read_to_string(estate)?;
    let mut added: Vec<(String, String)> = Vec::new();
    let has_line = |text: &str, path: &str| {
        crate::preset_lines::scan(text).uses.iter().any(|l| {
            let fork = crate::fsx::slash(&fork_sibling(Path::new(path)));
            l.written == path || l.written == fork
        })
    };
    // An estate with no pack line at all — `init` wrote it without a graph — gets the whole
    // menu where the skeleton puts it, so it ends as the file `init` writes with one.
    if graph.lines().iter().all(|n| !has_line(&src, &n.path)) {
        if let Some(out) = crate::template::with_menu(&src, graph) {
            crate::fsx::write_edited_satz(estate, &src, &out)?;
            return Ok(graph
                .lines()
                .iter()
                .map(|n| {
                    let summary = n.phase.as_deref().and_then(|p| p.lines().next()).unwrap_or("with the group above").trim();
                    (n.path.clone(), summary.to_string())
                })
                .collect());
        }
    }
    let mut out = src.clone();
    for n in graph.lines() {
        let path = n.path.as_str();
        if has_line(&out, path) {
            continue;
        }
        // the first line of the phase is the summary
        let summary = n.phase.as_deref().and_then(|p| p.lines().next()).unwrap_or("").trim().to_string();
        let summary = if summary.is_empty() { "with the group above".to_string() } else { summary };
        let (next, _) = crate::preset_lines::place_line(&out, graph, n, true);
        out = next;
        let summary = match crate::template::place(n) {
            crate::template::Place::Block(at) => format!("{} (in `{}`)", summary, at),
            crate::template::Place::Menu => summary,
        };
        added.push((path.to_string(), summary));
    }
    if added.is_empty() {
        return Ok(added);
    }
    crate::fsx::write_edited_satz(estate, &src, &out)?;
    Ok(added)
}

/// Repoint every estate `use "..."` that resolves to `target` at `fork_rel`
/// (written with the same path prefix style the estate already uses).
fn rewrite_estate_uses(
    text: &str,
    estate: &Path,
    include_dirs: &[String],
    target: &Path,
    fork_rel: &Path,
) -> Option<String> {
    let est_dir = estate.parent().unwrap_or(Path::new("."));
    let canon_target = crate::fsx::canonicalize(target).ok()?;
    let fork_name = fork_rel.file_name()?.to_string_lossy().to_string();
    let mut out = String::with_capacity(text.len());
    let mut hit = false;
    for line in text.lines() {
        let mut newline = line.to_string();
        if let Some(a) = line.find("use \"") {
            if let Some(b) = line[a + 5..].find('"') {
                let written = &line[a + 5..a + 5 + b];
                let mut candidates = vec![est_dir.join(written)];
                candidates.extend(include_dirs.iter().map(|d| Path::new(d).join(written)));
                if candidates.iter().any(|c| {
                    crate::fsx::canonicalize(c).map(|cc| cc == canon_target).unwrap_or(false)
                }) {
                    let new_written = match written.rfind('/') {
                        Some(i) => format!("{}/{}", &written[..i], fork_name),
                        None => fork_name.clone(),
                    };
                    newline = line.replace(written, &new_written);
                    hit = true;
                }
            }
        }
        out.push_str(&newline);
        out.push('\n');
    }
    if hit { Some(out) } else { None }
}

/// Every `X.local.*` gets `X.diff.satz` = the CURRENT adoption delta against the
/// pristine file. Idempotent; rewritten (not appended) on every run.
fn refresh_adoption_diffs(local_base: &Path) -> Result<Vec<PathBuf>, BoxErr> {
    let mut removed = Vec::new();
    let mut stack = vec![local_base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            // orphaned delta: the fork was adopted/deleted -> the diff goes too
            if let Some(stem_name) = name.strip_suffix(".diff.satz") {
                let has_fork = p.with_file_name(format!("{}.local.satz", stem_name)).exists();
                if !has_fork {
                    let _ = std::fs::remove_file(&p);
                    removed.push(p.clone());
                }
                continue;
            }
            let Some(stem_name) = name.strip_suffix(".local.satz") else { continue };
            let pristine = p.with_file_name(format!("{}.satz", stem_name));
            if !pristine.exists() { continue; }
            let fork_text = crate::fsx::read_to_string(&p)?;
            let pris_text = crate::fsx::read_to_string(&pristine)?;
            let (v_l, v_u) = (
                satz_version(&p.display().to_string(), &fork_text)?,
                satz_version(&pristine.display().to_string(), &pris_text)?,
            );
            let diff_path = p.with_file_name(format!("{}.diff.satz", stem_name));
            let body = text_diff(&fork_text, &pris_text);
            let content = format!(
                "// {}: adoption delta, fork {} (generated by merge-presets — what adopting\n// the pristine preset would change; refreshed on every update, never edited by hand)\n\n{}",
                stem_name, version_arrow(&v_l, &v_u), body
            );
            let prev = diff_path.exists().then(|| crate::fsx::read_to_string(&diff_path)).transpose()?;
            if prev.as_deref() != Some(content.as_str()) {
                crate::fsx::write(&diff_path, content.as_bytes())?;
            }
        }
    }
    Ok(removed)
}

/// Unified diff via git (battle-tested); falls back to a full old/new dump.
pub(crate) fn text_diff(old: &str, new: &str) -> String {
    let tmp = std::env::temp_dir();
    let (fo, fn_) = (tmp.join(format!("mp_old_{}", std::process::id())), tmp.join(format!("mp_new_{}", std::process::id())));
    if crate::fsx::write(&fo, old).is_ok() && crate::fsx::write(&fn_, new).is_ok() {
        if let Ok(out) = std::process::Command::new("git")
            .args(["diff", "--no-index", "--no-color", "--unified=3"])
            .arg(&fo).arg(&fn_)
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let body: String = text.lines()
                .skip_while(|l| !l.starts_with("@@"))
                .map(|l| format!("{}\n", l))
                .collect();
            if !body.is_empty() { return body; }
        }
    }
    format!("// --- local fork ---\n{}\n// --- pristine ---\n{}\n", old, new)
}

// ---------------------------------------------------------------------------
// Tests (pure layer only — no network, no filesystem)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::{ChangedDefault, CheckPresetsReport, CheckPresetsSummary, PresetRow, render_check_presets};

    /// merge-presets repoints `use "<path>"` lines; a `use interface "<name>"` is no path,
    /// so a fork of a pack whose file shares the interface's name leaves it alone, and
    /// the walk over the `use` graph never reads it.
    #[test]
    fn a_use_interface_line_is_neither_repointed_nor_walked() {
        let dir = std::env::temp_dir().join(format!("satz-use-interface-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("network"), "not a pack").unwrap();
        std::fs::write(dir.join("p.satz"), "pack p version \"1.0\"\n").unwrap();
        let text = "estate e\n\nuse \"p.satz\"\n\ninterface \"team-a\" {\n  use interface \"network\"\n}\n";
        let estate = dir.join("e.satz");
        std::fs::write(&estate, text).unwrap();
        let out = super::rewrite_estate_uses(text, &estate, &[], &dir.join("network"), std::path::Path::new("network.local.satz"));
        assert_eq!(out, None, "the interface name was repointed");
        let out = super::rewrite_estate_uses(text, &estate, &[], &dir.join("p.satz"), std::path::Path::new("p.local.satz")).unwrap();
        assert!(out.contains("use \"p.local.satz\"") && out.contains("use interface \"network\""), "{}", out);
        let used = super::used_preset_files(&estate, dir.to_str().unwrap(), &[]).unwrap();
        assert!(used.contains(std::path::Path::new("p.satz")) && !used.iter().any(|u| u.ends_with("network")), "{:?}", used);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A line that points a named use at a fork keeps its name and its gate: the use's
    /// params, bound as `<name>.<param>`, and its addresses stay the use's (ADR 0109).
    #[test]
    fn a_named_line_repointed_at_a_fork_keeps_its_name() {
        let dir = std::env::temp_dir().join(format!("satz-named-fork-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("vm.satz"), "pack vm version \"1.0\" multiple\n").unwrap();
        let text = "estate e\n\nuse \"vm.satz\" named web\nuse \"vm.satz\" named db when want_db\nuse \"vm.satz\"\n";
        let estate = dir.join("e.satz");
        std::fs::write(&estate, text).unwrap();
        let out = super::rewrite_estate_uses(text, &estate, &[], &dir.join("vm.satz"), std::path::Path::new("vm.local.satz")).unwrap();
        assert_eq!(out, "estate e\n\nuse \"vm.local.satz\" named web\nuse \"vm.local.satz\" named db when want_db\nuse \"vm.local.satz\"\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn prow(file: &str, status: &'static str) -> PresetRow {
        PresetRow {
            file: file.into(),
            included: true,
            status,
            kind: None,
            local_version: None,
            upstream_version: None,
            fork_of: None,
            fork_original_dropped: false,
            changed_defaults: Vec::new(),
            structural_summary: None,
            questions_summary: None,
            baseline_for_fork: false,
            same_version_different_content: false,
            semantics_unchanged: false,
        }
    }

    fn report(packs: Vec<PresetRow>, summary: CheckPresetsSummary) -> CheckPresetsReport {
        CheckPresetsReport { presets_dir: "presets".into(), packs, summary }
    }

    /// The estate's smoke fixture is all-clean, so these arms would otherwise
    /// only ever run against a customer's library. One line per verdict, pinned.
    #[test]
    fn every_verdict_renders_its_own_shape() {
        let mut stale = prow("a.satz", "stale");
        stale.local_version = Some("1.0".into());
        stale.upstream_version = Some("1.1".into());
        stale.changed_defaults = vec![ChangedDefault {
            name: "region".into(),
            value: "\"eu\"".into(),
            overridden_in_estate: false,
        }];

        let mut churn = prow("b.satz", "stale");
        churn.local_version = Some("2.0".into());
        churn.upstream_version = Some("2.1".into());
        churn.semantics_unchanged = true;

        let mut baseline = prow("c.satz", "stale");
        baseline.baseline_for_fork = true;

        let mut edited = prow("d.satz", "edited");
        edited.kind = Some("variables only");
        edited.local_version = Some("1.0".into());
        edited.upstream_version = Some("1.0".into());
        edited.same_version_different_content = true;
        edited.changed_defaults = vec![
            ChangedDefault { name: "kept".into(), value: "\"x\"".into(), overridden_in_estate: false },
            ChangedDefault { name: "pinned".into(), value: "\"y\"".into(), overridden_in_estate: true },
        ];

        let mut structural = prow("e.satz", "edited");
        structural.kind = Some("structural");
        structural.structural_summary = Some("2 resource(s) differ".into());

        let mut fork = prow("f.local.satz", "fork");
        fork.fork_of = Some("f".into());

        let out = render_check_presets(&report(
            vec![
                prow("clean.satz", "clean"),
                stale,
                churn,
                baseline,
                edited,
                structural,
                fork,
                prow("h.satz", "missing-locally"),
            ],
            CheckPresetsSummary { clean: 1, stale: 3, dropped: 0, foreign: 0, drift_in_use: true },
        ));

        // a clean, current preset is counted and NOT printed
        assert!(!out.contains("clean.satz"), "{out}");
        assert!(out.contains("STALE [included]: a.satz — local v1.0, upstream v1.1"), "{out}");
        // a stale pack's local values are the OLD defaults: name what moved, do not
        // tell the operator to pin them
        assert!(out.contains("default(s) changed upstream: region"), "{out}");
        assert!(!out.contains("override in the estate's `params { … }` block, then restore the preset with `get-presets`:\n      region"), "{out}");
        assert!(out.contains("no semantic change; adopting costs nothing"), "{out}");
        assert!(out.contains("this pristine copy is that fork's"), "{out}");
        assert!(out.contains("EDITED (variables only) [included]: d.satz — v1.0"), "{out}");
        assert!(out.contains("already overridden in the estate's params"), "{out}");
        assert!(out.contains("same version as upstream, different content"), "{out}");
        assert!(out.contains("2 resource(s) differ — not mechanically migratable"), "{out}");
        assert!(out.contains("fork [included]: f.local.satz (deliberate fork of f"), "{out}");
        assert!(out.contains("missing locally: h.satz"), "{out}");
        assert!(out.contains("1 preset(s) clean, 3 behind upstream."), "{out}");
        assert!(out.contains("Drift detected in included preset(s) — exit code 1."), "{out}");
    }

    /// Drift outside the estate's `use` graph is reported but must not fail CI —
    /// a customer's library carries packs they do not run.
    #[test]
    fn drift_outside_the_use_graph_does_not_fail() {
        let out = render_check_presets(&report(
            vec![prow("x.satz", "edited")],
            CheckPresetsSummary { clean: 0, stale: 0, dropped: 0, foreign: 0, drift_in_use: false },
        ));
        assert!(out.contains("No drift in included presets."), "{out}");
        assert!(!out.contains("exit code 1"), "{out}");
    }

    /// What the preset library dropped, a fork whose original it dropped, and a file that
    /// does not belong in the folder: each named, with what `merge-presets` does about it.
    #[test]
    fn dropped_and_foreign_files_are_named() {
        let used = prow("project-workload.satz", "dropped");
        let mut unused = prow("folder-workload.satz", "dropped");
        unused.included = false;
        let mut delta = prow("old.diff.satz", "dropped");
        delta.included = false;
        let mut fork = prow("old.local.satz", "fork");
        fork.fork_of = Some("old".into());
        fork.fork_original_dropped = true;
        let mut foreign = prow("notes.md", "foreign");
        foreign.included = false;
        let out = render_check_presets(&report(
            vec![used, unused, delta, fork, foreign],
            CheckPresetsSummary { clean: 0, stale: 0, dropped: 3, foreign: 1, drift_in_use: true },
        ));
        assert!(out.contains("DROPPED [included]: project-workload.satz — the preset library no longer carries it; `merge-presets` forks it to project-workload.local.satz"), "{out}");
        assert!(out.contains("dropped: folder-workload.satz — the preset library no longer carries it and the estate does not use it; `merge-presets` removes it"), "{out}");
        assert!(out.contains("dropped: old.diff.satz — the preset library no longer carries its original"), "{out}");
        assert!(out.contains("fork [included]: old.local.satz (the preset library no longer carries old.satz, so the fork is the estate's own file from now on)"), "{out}");
        assert!(out.contains("WARNING notes.md: not a file of the preset library, a fork (`.local.satz`) or an adoption delta (`.diff.satz`) — presets is satz's folder"), "{out}");
        assert!(out.contains("3 file(s) the preset library no longer carries"), "{out}");
        assert!(out.contains("1 file(s) in presets that do not belong there"), "{out}");
    }

    /// A file of `presets/` the library does not carry is a fork, an adoption delta, a
    /// file the library dropped, the delta of one, or foreign — by its name and the list.
    #[test]
    fn a_file_the_library_does_not_carry_is_classified_by_name_and_list() {
        let dropped: BTreeSet<PathBuf> =
            ["project-workload.satz", "cis-extensions/cmek.satz", "docs/project-workload.md"].iter().map(PathBuf::from).collect();
        let at = |p: &str| classify_stray(Path::new(p), &dropped);
        assert_eq!(at("project-workload.satz"), Stray::Dropped);
        assert_eq!(at("docs/project-workload.md"), Stray::Dropped);
        assert_eq!(at("cis-extensions/cmek.diff.satz"), Stray::DroppedDelta(PathBuf::from("cis-extensions/cmek.satz")));
        assert_eq!(at("project-workload.local.satz"), Stray::Fork);
        assert_eq!(at("logs.diff.satz"), Stray::Delta);
        assert_eq!(at("logs.local.satz"), Stray::Fork);
        assert_eq!(at("notes.md"), Stray::Foreign);
        assert_eq!(at("own.satz"), Stray::Foreign);
        assert_eq!(at("cis-extensions/other.satz"), Stray::Foreign);
    }

    /// The list decides what `merge-presets` deletes, so a library without it, a line that
    /// names a file the library carries, and a path that leaves the folder are refused.
    #[test]
    fn the_dropped_list_is_required_and_checked() {
        let dir = std::env::temp_dir().join(format!("satz-dropped-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let carried: BTreeSet<PathBuf> = [PathBuf::from("logs.satz")].into_iter().collect();
        let err = dropped_files(&dir, &carried).unwrap_err().to_string();
        assert!(err.contains("dropped-files.txt") && err.contains("empty when it never dropped a file"), "{err}");
        std::fs::write(dir.join("dropped-files.txt"), "# comment\n\nold.satz\ndocs/old.md\n").unwrap();
        let got = dropped_files(&dir, &carried).unwrap();
        assert!(got.contains(Path::new("old.satz")) && got.contains(Path::new("docs/old.md")) && got.len() == 2, "{got:?}");
        std::fs::write(dir.join("dropped-files.txt"), "logs.satz\n").unwrap();
        let err = dropped_files(&dir, &carried).unwrap_err().to_string();
        assert!(err.contains("carries logs.satz and lists it as dropped"), "{err}");
        for bad in ["../outside.satz", "/etc/x.satz", "a/../b.satz"] {
            std::fs::write(dir.join("dropped-files.txt"), format!("{bad}\n")).unwrap();
            let err = dropped_files(&dir, &carried).unwrap_err().to_string();
            assert!(err.contains("is not a path under presets/"), "{bad}: {err}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The repository's own library carries the list, and every line of it parses.
    #[test]
    fn the_librarys_dropped_list_parses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("presets");
        let carried: BTreeSet<PathBuf> = super::library_files(&root).unwrap().into_iter().collect();
        let dropped = super::dropped_files(&root, &carried).unwrap();
        assert!(dropped.contains(Path::new("project-workload.satz")) && dropped.contains(Path::new("folder-workload.satz")), "{dropped:?}");
    }

    use super::*;

    const PACK: &str = r#"pack demo version "1.0"

params {
  bucket_name = "demo-audit"
}

"policy" {
  name = "compute.managed.requireOsLogin"
  spec {
    rules = [
      {
        enforce = "TRUE"
      },
    ]
  }
}
"#;

    /// P2. `--adopt all` means "everything merely BEHIND", never "everything".
    /// A pack that differs at the SAME version is an edit somebody made, and
    /// blanket-overwriting it would discard that without anyone naming it.
    #[test]
    fn adopt_all_upgrades_stale_packs_but_never_edited_ones() {
        let all = vec!["all".to_string()];
        let stem = Path::new("CIS-GCP-Foundation-4.0");
        assert_eq!(adopt_choice(&all, "CIS-GCP-Foundation-4.0", stem, true), AdoptChoice::Adopt);
        assert_eq!(adopt_choice(&all, "CIS-GCP-Foundation-4.0", stem, false), AdoptChoice::SkipEdited);
    }

    /// Naming a pack is the deliberate act, so it wins even for an edited pack —
    /// that is how a customer discards their own fork on purpose.
    #[test]
    fn adopt_naming_a_forked_pack_says_the_edit_it_leaves_to_the_operator() {
        let (stem, rel, fork, diff) = (Path::new("delegation"), Path::new("delegation.satz"), Path::new("delegation.local.satz"), Path::new("presets/delegation.diff.satz"));
        let text = adopt_names_a_fork(&["delegation".to_string()], "delegation", stem, rel, fork, diff).expect("a named fork is reported");
        assert!(text.contains("the estate uses the fork delegation.local.satz"), "{text}");
        assert!(text.contains("change the estate's `use` line from delegation.local.satz to delegation.satz"), "{text}");
        assert!(text.contains("presets/delegation.diff.satz"), "{text}");
        assert_eq!(adopt_names_a_fork(&["all".to_string()], "delegation", stem, rel, fork, diff), None);
        assert_eq!(adopt_names_a_fork(&["estate-core".to_string()], "delegation", stem, rel, fork, diff), None);
    }

    #[test]
    fn naming_a_pack_adopts_it_even_when_it_was_edited() {
        let named = vec!["CIS-GCP-Foundation-4.0".to_string()];
        let stem = Path::new("CIS-GCP-Foundation-4.0");
        assert_eq!(adopt_choice(&named, "CIS-GCP-Foundation-4.0", stem, false), AdoptChoice::Adopt);
        assert_eq!(adopt_choice(&named, "essential-contacts", Path::new("essential-contacts"), true), AdoptChoice::No);
        assert_eq!(adopt_choice(&[], "CIS-GCP-Foundation-4.0", stem, true), AdoptChoice::No);
    }

    /// The delta an operator reads before `tofu plan`: which resources appear or
    /// disappear, by address, and how much else moved.
    #[test]
    fn emission_delta_names_resources_and_counts_the_rest() {
        let before = "resource \"google_org_policy_policy\" \"legacy\" {\n  enforce = \"TRUE\"\n";
        let after = "  enforce = \"FALSE\"\n";
        let d = emission_delta(before, after);
        assert!(d.contains("google_org_policy_policy.legacy"), "{d}");
        assert!(d.contains("REMOVED"), "{d}");
        assert!(d.contains("other line(s) differ"), "{d}");
        assert!(emission_delta("x\n", "x\n").contains("none"));
    }

    /// P1. The version line is the staleness signal — the only one that does not
    /// depend on the content comparison being complete.
    #[test]
    fn pack_version_is_read_from_the_pack_line() {
        assert_eq!(pack_version(PACK).as_deref(), Some("1.0"));
        assert_eq!(pack_version("pack demo\n").as_deref(), None);
        assert_eq!(pack_version("variables:\n  a: &a 1\n").as_deref(), None);
        assert_eq!(
            pack_version("// leading comment\npack CIS_X version \"2.1\"\n").as_deref(),
            Some("2.1")
        );
    }

    /// The R6 regression. `check-presets` compared only `.yaml`, so a `.satz`
    /// pack was never collected, never compared, and "nothing compared" printed
    /// as "clean" — it reported no drift for an estate whose CIS pack had stopped
    /// enforcing OS Login. Classification of a pack goes through its canonical
    /// transpiled form, the same comparison `merge-presets` makes.
    #[test]
    fn satz_pack_drift_is_detected_structurally() {
        let drifted = PACK.replace(r#"enforce = "TRUE""#, r#"enforce = "FALSE""#);
        assert_ne!(drifted, PACK, "the fixture must actually change");
        match classify_source(&drifted, PACK) {
            Drift::Structural { .. } => {}
            other => panic!("expected Structural drift for a satz pack, got {:?}", other),
        }
    }

    /// A pack `params` default is the "variables" half of the canonical form,
    /// so the variables-only remedy (pin it in the estate, keep the pack
    /// pristine) applies to Satz packs — under the param's own name.
    #[test]
    fn satz_param_drift_is_variables_only() {
        let drifted = PACK.replace(r#""demo-audit""#, r#""customer-audit""#);
        match classify_source(&drifted, PACK) {
            Drift::VariablesOnly(changed) => {
                assert_eq!(changed.len(), 1);
                assert_eq!(changed[0].0, "bucket_name");
                assert_eq!(changed[0].1.value, "\"customer-audit\"");
            }
            other => panic!("expected VariablesOnly, got {:?}", other),
        }
    }

    /// A version bump with no content change is not drift — the staleness
    /// check reports the version separately, and `merge-presets` upgrades it
    /// silently as comment-only.
    #[test]
    fn satz_version_bump_alone_is_clean() {
        let bumped = PACK.replacen("version \"", "version \"9", 1);
        assert_ne!(bumped, PACK);
        assert_eq!(classify_source(&bumped, PACK), Drift::Clean);
    }

    /// Comment and formatting churn upgrades silently — same rule `merge-presets`
    /// applies, so the two commands agree.
    #[test]
    fn satz_comment_churn_is_clean() {
        let commented = format!("// a local note
{}", PACK);
        assert_eq!(classify_source(&commented, PACK), Drift::Clean);
    }

}

#[cfg(test)]
mod merge_report_tests {
    //! The run is a value now: the CLI renders it and the MCP tool returns it.
    //! These hold the rendering to what the walk used to print, and the counts to
    //! the events — a `--report-only` run used to summarize zeros beside its own
    //! "would …" lines, and an `--adopt all` skip was counted nowhere at all.
    use super::*;

    fn pack(file: &str, action: MergeAction) -> MergeEvent {
        MergeEvent::Pack { file: file.into(), action, fork: None, diff: None, versions: None, reason: None }
    }

    #[test]
    fn a_report_only_run_counts_what_it_would_do() {
        let events = vec![
            pack("a.satz", MergeAction::Installed),
            pack("b.md", MergeAction::ArtifactUpdated),
            pack("c.satz", MergeAction::DocOnly),
            pack("d.satz", MergeAction::SkippedEdited),
        ];
        let r = MergeReport::counted(events, true, true);
        assert_eq!((r.counts.installed, r.counts.artifacts_updated, r.counts.doc_only), (1, 1, 1));
        assert_eq!(r.counts.skipped_edited, 1, "a skipped local edit is in the summary");
        let out = render_merge(&r);
        assert!(out.contains("  would install a.satz\n"), "{out}");
        assert!(out.contains("  would update artifact b.md\n"), "{out}");
        assert!(out.contains("  would update c.satz (doc/format only)\n"), "{out}");
        assert!(out.contains("1 installed, 0 current, 1 artifacts updated, 1 doc-only"), "{out}");
        assert!(out.contains("1 skipped (local edits)."), "{out}");
    }

    #[test]
    fn a_real_run_says_what_it_did_and_stays_quiet_about_the_rest() {
        let events = vec![
            pack("a.satz", MergeAction::Installed),
            pack("b.satz", MergeAction::Current),
            MergeEvent::Pack {
                file: "c.satz".into(),
                action: MergeAction::ForkedAndRepointed,
                fork: Some("c.local.satz".into()),
                diff: Some("c.diff.satz".into()),
                versions: Some("1.0 -> 2.0".into()),
                reason: None,
            },
            MergeEvent::Pack {
                file: "d.satz".into(),
                action: MergeAction::Refused,
                fork: None,
                diff: None,
                versions: None,
                reason: Some("estate file has uncommitted changes".into()),
            },
        ];
        let out = render_merge(&MergeReport::counted(events, false, true));
        // an install and a current pack print nothing on the real path, as before
        assert!(!out.contains("a.satz"), "{out}");
        assert!(!out.contains("b.satz"), "{out}");
        assert!(out.contains("  forked c.satz -> c.local.satz (upstream 1.0 -> 2.0); estate repointed — adoption delta in c.diff.satz\n"), "{out}");
        assert!(out.contains("  REFUSED d.satz: estate file has uncommitted changes\n"), "{out}");
        assert!(out.contains("1 installed, 1 current"), "{out}");
    }

    #[test]
    fn the_notes_and_the_delta_keep_their_place() {
        let events = vec![
            MergeEvent::Note { text: "note: no estate found in 'yaml'".into() },
            MergeEvent::Warning { file: "p.satz".into(), text: "content changed semantically but the pack version did not".into() },
            MergeEvent::EmissionDelta { lines: vec!["    + google_x.y  (added)".into()] },
        ];
        let out = render_merge(&MergeReport::counted(events, false, true));
        assert!(out.starts_with("note: no estate found in 'yaml'\n"), "{out}");
        assert!(out.contains("  WARNING p.satz: content changed semantically but the pack version did not\n"), "{out}");
        assert!(out.contains("\n  what this merge changed in the transpiled output:\n    + google_x.y  (added)\n"), "{out}");
        assert!(out.contains("  hcl/ on disk is NOT regenerated by this command"), "{out}");
        // a report-only run says what it would change, and nothing about hcl/ it did not touch
        let events = vec![MergeEvent::EmissionDelta { lines: vec!["    + google_x.y  (added)".into()] }];
        let out = render_merge(&MergeReport::counted(events, true, false));
        assert!(out.contains("\n  what this merge would change in the transpiled output:\n    + google_x.y  (added)\n"), "{out}");
        assert!(!out.contains("hcl/ on disk"), "{out}");
    }

    #[test]
    fn a_change_in_the_output_is_a_warning_and_a_broken_estate_needs_a_human() {
        let est = Path::new("e.satz");
        let mut events = Vec::new();
        assert!(!emission_events(&mut events, est, &Emission::Unchanged, false));
        assert!(events.is_empty());
        assert!(!emission_events(&mut events, est, &Emission::Changed(vec!["    + a.b  (added)".into()]), false));
        assert!(matches!(&events[0], MergeEvent::Warning { text, .. } if text.contains("changed what the estate writes")));
        assert!(matches!(&events[1], MergeEvent::EmissionDelta { lines } if lines.len() == 1));
        let mut events = Vec::new();
        assert!(emission_events(&mut events, est, &Emission::Broken("x".into()), true));
        assert!(matches!(&events[0], MergeEvent::Warning { text, .. } if text.contains("would not transpile")));
        let mut events = Vec::new();
        assert!(emission_events(&mut events, est, &Emission::Unpreviewed("y".into()), true));
        assert!(matches!(&events[0], MergeEvent::Warning { text, .. } if text.contains("preview could not run")));
    }

    #[test]
    fn a_path_that_does_not_exist_yet_resolves_through_its_nearest_ancestor() {
        let base = crate::fsx::canonicalize(std::env::temp_dir()).unwrap();
        let p = canonical_lenient(&std::env::temp_dir().join("satz-no-such-dir-a").join("b"));
        assert_eq!(p, base.join("satz-no-such-dir-a").join("b"));
    }

    /// A file the preset library dropped: removed, or forked when the estate uses it; the
    /// delta beside it removed, its fork kept — each line says why, and each is counted.
    #[test]
    fn what_the_library_dropped_is_said_and_counted() {
        let ev = |file: &str, action: MergeAction, fork: Option<&str>, reason: String| MergeEvent::Pack {
            file: file.into(),
            action,
            fork: fork.map(str::to_string),
            diff: None,
            versions: None,
            reason: Some(reason),
        };
        let events = vec![
            ev("folder-workload.satz", MergeAction::DroppedRemoved, None, "the preset library no longer carries it, and the estate does not use it".into()),
            ev("project-workload.satz", MergeAction::DroppedForked, Some("project-workload.local.satz"), fork_kept_text(Path::new("project-workload.satz"))),
            ev("old.diff.satz", MergeAction::DroppedRemoved, None, "the preset library no longer carries old.satz, so there is nothing to compare its fork against".into()),
            ev("old.local.satz", MergeAction::ForkKept, None, fork_kept_text(Path::new("old.satz"))),
            MergeEvent::Warning { file: "notes.md".into(), text: foreign_text("presets") },
        ];
        let real = MergeReport::counted(events.clone(), false, true);
        assert_eq!((real.counts.dropped_removed, real.counts.dropped_forked, real.counts.forks_kept), (2, 1, 1));
        let out = render_merge(&real);
        assert!(out.contains("  removed folder-workload.satz: the preset library no longer carries it, and the estate does not use it\n"), "{out}");
        assert!(out.contains("  forked project-workload.satz -> project-workload.local.satz; estate repointed: the preset library no longer carries project-workload.satz, so the fork is the estate's own file from now on\n"), "{out}");
        assert!(out.contains("  removed old.diff.satz: the preset library no longer carries old.satz, so there is nothing to compare its fork against\n"), "{out}");
        assert!(out.contains("  kept old.local.satz: the preset library no longer carries old.satz, so the fork is the estate's own file from now on\n"), "{out}");
        assert!(out.contains("  WARNING notes.md: not a file of the preset library"), "{out}");
        assert!(out.contains("2 dropped and removed, 1 dropped and forked, 1 forks kept"), "{out}");
        let dry = render_merge(&MergeReport::counted(events, true, true));
        assert!(dry.contains("  would remove folder-workload.satz:"), "{dry}");
        assert!(dry.contains("  would fork project-workload.satz -> project-workload.local.satz and repoint the estate:"), "{dry}");
        assert!(dry.contains("  would keep old.local.satz:"), "{dry}");
    }
}


#[cfg(test)]
mod pack_version_tests {
    //! A pack that does not parse has no version, and the drift report says so
    //! rather than "content changed".
    use super::*;

    #[test]
    fn a_pack_that_does_not_parse_is_an_error_not_a_missing_version() {
        let err = satz_version("x.satz", "pack broken version \"1.0\"\n{{{\n").expect_err("a parse error must surface");
        assert!(err.starts_with("x.satz:"), "{err}");
        assert_eq!(satz_version("ok.satz", "pack ok version \"1.2\"\n").unwrap(), Some("1.2".into()));
    }
}

#[cfg(test)]
mod release_version_tests {
    //! A pack whose meaning changed since the last release carries a new version.
    //! `merge-presets` trusts that version: a pack that changed under the same one is
    //! reported to every estate as an upstream release-hygiene bug, and forked. This
    //! holds the rule where the change is made — every pack on disk against its text
    //! at the newest release tag reachable from HEAD (`SATZ_PACK_BASE` names another
    //! ref), judged by `classify_source`, the comparison `check-presets` and
    //! `merge-presets` make, so anything but a comment or a format change counts.
    use super::*;

    fn git(root: &Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .expect("git: the last release is read from the repository, so git must run")
    }

    fn last_release(root: &Path) -> String {
        match std::env::var("SATZ_PACK_BASE") {
            Ok(b) => b,
            Err(_) => {
                let out = git(root, &["describe", "--tags", "--abbrev=0", "--match", "v[0-9]*"]);
                assert!(
                    out.status.success(),
                    "no release tag is reachable from HEAD ({}) — fetch the history and the tags (`git fetch --tags --unshallow`), or name a ref in SATZ_PACK_BASE",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                String::from_utf8_lossy(&out.stdout).trim().to_string()
            }
        }
    }

    /// A file the last release's library carried and presets/ does not is on
    /// `presets/dropped-files.txt`, so `merge-presets` removes it from every estate rather
    /// than warn about it there forever (ADR 0103).
    #[test]
    fn a_file_the_last_release_carried_and_presets_does_not_is_listed_as_dropped() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let base = last_release(root);
        let out = git(root, &["ls-tree", "-r", "-z", "--name-only", &base, "--", "presets"]);
        assert!(out.status.success(), "git ls-tree {base} failed: {}", String::from_utf8_lossy(&out.stderr));
        let presets = root.join("presets");
        let carried: BTreeSet<PathBuf> = library_files(&presets).unwrap().into_iter().collect();
        let dropped = dropped_files(&presets, &carried).unwrap_or_else(|e| panic!("{e}"));
        let missing: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .split('\0')
            .filter_map(|f| f.strip_prefix("presets/"))
            .map(PathBuf::from)
            .filter(|rel| library_entry(rel) && !carried.contains(rel) && !dropped.contains(rel))
            .map(|rel| format!("  {}", rel.display()))
            .collect();
        assert!(
            missing.is_empty(),
            "{base} carried these files and presets/ does not — add each to presets/{DROPPED_FILES}:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn a_pack_whose_meaning_changed_since_the_last_release_carries_a_new_version() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let base = last_release(root);
        let out = git(root, &["ls-files", "-z", "--", "presets", "packs"]);
        assert!(out.status.success(), "git ls-files failed: {}", String::from_utf8_lossy(&out.stderr));
        let files: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .split('\0')
            .filter(|f| f.ends_with(".satz") && !f.ends_with(".local.satz") && !f.ends_with(".diff.satz"))
            .map(str::to_string)
            .collect();
        assert!(files.len() > 20, "the packs went missing: {} files", files.len());

        let mut stale = Vec::new();
        for rel in &files {
            let now = std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
            let then = git(root, &["show", &format!("{base}:{rel}")]);
            if !then.status.success() {
                continue; // a pack the release did not have: its first version
            }
            let then = String::from_utf8(then.stdout).unwrap_or_else(|e| panic!("{base}:{rel}: {e}"));
            let v_now = satz_version(rel, &now).unwrap_or_else(|e| panic!("{e}"));
            let v_then = satz_version(&format!("{base}:{rel}"), &then).ok().flatten();
            if v_now.is_none() || v_now != v_then {
                continue;
            }
            let drift = classify_source(&now, &then);
            if drift != Drift::Clean {
                stale.push(format!("  {rel} (version {}): {drift:?}", v_now.unwrap_or_default()));
            }
        }
        assert!(
            stale.is_empty(),
            "these packs changed in meaning since {base} but kept their version — bump `pack … version` and add the row to presets/CHANGELOG.md:\n{}",
            stale.join("\n")
        );
    }
}
