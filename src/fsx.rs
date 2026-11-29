//! Filesystem helpers that always include the failing path and the OS reason in
//! their error messages.
//!
//! Plain `std::fs` returns an `io::Error` whose `Display` is just the OS reason
//! (e.g. `No such file or directory (os error 2)`) with no indication of *which*
//! path failed. These thin wrappers preserve the original `ErrorKind` and wrap the
//! message with the action and the path, so a failure reads like:
//!
//! ```text
//! failed to read file 'config.toml': No such file or directory (os error 2)
//! ```
//!
//! They return `io::Result<T>`, so they are drop-in replacements at call sites that
//! propagate into `Box<dyn std::error::Error>` via `?`.
//!
//! Satz text has three ways to disk and no fourth: [`write_generated_satz`] for a
//! file satz composes whole, [`write_edited_satz`] for a splice into a file its
//! author wrote, [`write_verbatim`] for bytes satz copies rather than composes.
//! [`write`] refuses a `.satz` path, so every Satz file satz writes is in the
//! canonical layout or deliberately not — never by accident. `clippy.toml`
//! disallows `std::fs::write`, `std::fs::copy`, `std::fs::rename`, `File::create` and
//! `OpenOptions::open` outside this module, so no non-test code writes a file except
//! through it.
//!
//! A write replaces the file in one step: the bytes go to a temporary file in the same
//! folder, which is renamed over the target (`write_bytes`). A write that fails leaves
//! the file that was there.

use std::fs::{DirEntry, Permissions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Wrap an `io::Error` with the attempted action and path while keeping its kind.
fn ctx(action: &str, path: &Path, e: io::Error) -> io::Error {
    io::Error::new(
        e.kind(),
        format!("failed to {action} '{}': {e}", path.display()),
    )
}

/// The canonical absolute path, without the `\\?\` verbatim prefix Windows puts on it —
/// that prefix reached output (`satz_open`), and inside a Satz string its `\C` of `C:\` is
/// an escape, so a `use` of it did not parse. Identical to `std::fs::canonicalize` elsewhere.
pub fn canonicalize<P: AsRef<Path>>(path: P) -> io::Result<std::path::PathBuf> {
    let p = std::fs::canonicalize(path.as_ref())?;
    Ok(std::path::PathBuf::from(without_verbatim_prefix(&p.to_string_lossy())))
}

/// `\\?\C:\x` → `C:\x`, `\\?\UNC\host\share` → `\\host\share`; anything else unchanged.
fn without_verbatim_prefix(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{}", rest);
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => s.to_string(),
    }
}

/// A path as Satz text writes it: `/` between path segments on every platform. A `\` in a
/// Satz string is an escape, and Windows accepts `/`. On Unix a `\` is part of a name
/// and stays.
pub fn slash(path: &Path) -> String {
    to_slash(&path.to_string_lossy(), cfg!(windows))
}

fn to_slash(s: &str, windows: bool) -> String {
    if windows {
        s.replace('\\', "/")
    } else {
        s.to_string()
    }
}

/// Read a file. Satz source comes back with LF line endings, whatever the checkout
/// wrote — every edit satz makes to it is computed on LF and written as LF, and a
/// comparison with an upstream pack compares text, not a checkout's line endings.
pub fn read_to_string<P: AsRef<Path>>(path: P) -> io::Result<String> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path).map_err(|e| ctx("read file", path, e))?;
    if is_satz_source(path) && text.contains('\r') {
        return Ok(text.replace("\r\n", "\n"));
    }
    Ok(text)
}

/// A Satz source file: `.satz` in any case — a filesystem that ignores case opens
/// `ESTATE.SATZ` as the same file — but not the `.diff.satz` a merge writes, which is
/// a unified diff.
fn is_satz_source(path: &Path) -> bool {
    let name = path.to_string_lossy().to_lowercase();
    name.ends_with(".satz") && !name.ends_with(".diff.satz")
}

/// How many links a path may pass through before the write is refused as a loop.
const MAX_LINK_HOPS: usize = 40;

/// Where a write of a path that names no file yet lands: the path itself, or, when it is
/// a symbolic link whose destination does not exist, that destination, followed to its
/// end — a relative link read from the folder that holds it. The link stays a link.
fn link_destination(path: &Path) -> io::Result<PathBuf> {
    let mut at = path.to_path_buf();
    for _ in 0..MAX_LINK_HOPS {
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => {
                let to = std::fs::read_link(&at).map_err(|e| ctx("read the link", &at, e))?;
                at = match at.parent() {
                    Some(parent) => parent.join(to),
                    None => to,
                };
            }
            _ => return Ok(at),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("failed to write file '{}': it is a symbolic link that leads through more than {} links", path.display(), MAX_LINK_HOPS),
    ))
}

/// Whether `file`, the metadata of what `target` names, is a file of the folder `target`
/// is in, so a temporary file beside it can be renamed over it. A name under `/dev` or
/// `/proc` is not — `/dev/fd/1` redirected into a file reads as a regular file and names
/// an open file that lives elsewhere — and neither is a file on another filesystem than
/// its folder, which is one mounted on its own.
#[cfg(unix)]
fn in_its_folder(target: &Path, file: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    if target.starts_with("/dev") || target.starts_with("/proc") {
        return false;
    }
    let folder = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let filesystem = MetadataExt::dev;
    std::fs::metadata(folder).is_ok_and(|f| filesystem(&f) == filesystem(file))
}

#[cfg(not(unix))]
fn in_its_folder(_target: &Path, _file: &std::fs::Metadata) -> bool {
    true
}

/// A name for the temporary file of one write, in the folder of `target`: hidden, unique
/// to this process and this write, and never ending in `.satz` — a `.satz` file in an
/// estate directory declares an estate.
fn temporary_beside(target: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    target.with_file_name(format!(".{}.satz-tmp-{}-{}", name, std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// Every write of content in non-test code: `clippy.toml` disallows `std::fs::write`,
/// `File::create` and `OpenOptions::open` everywhere else, so every file satz writes goes
/// through this module.
///
/// The bytes go to a temporary file beside the target, are flushed to the disk, and the
/// temporary file is renamed over the target: a reader, and a run that ends half way —
/// a crash, a full disk — finds the old file whole or the new one whole. A failure
/// removes the temporary file.
///
/// - An existing file keeps its permissions, unless `permissions` names others.
/// - A file without a write permission is refused, as a direct write refuses it.
/// - A symbolic link is written through: the file it names is replaced, in that file's
///   folder, and the link stays a link. A link to a file that does not exist creates it.
/// - A path that names no file of its folder — a terminal, a pipe, `/dev/stdout`, a file
///   mounted on its own — cannot be renamed over: the bytes are written into it, as
///   `std::fs::write` writes them.
fn write_bytes(path: &Path, contents: &[u8]) -> io::Result<()> {
    write_atomic(path, contents, None)
}

fn write_atomic(path: &Path, contents: &[u8], permissions: Option<Permissions>) -> io::Result<()> {
    let (target, existing) = match std::fs::metadata(path) {
        Ok(m) if !m.is_file() && !m.is_dir() => return write_into_stream(path, contents),
        Ok(m) => {
            // a path that is there and has no name of its own — `/dev/stdout` redirected
            // into a file — is an open file, not a file of a folder
            match std::fs::canonicalize(path) {
                Ok(target) if in_its_folder(&target, &m) => (target, Some(m.permissions())),
                _ => return write_into_stream(path, contents),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (link_destination(path)?, None),
        Err(e) => return Err(ctx("write file", path, e)),
    };
    if existing.as_ref().is_some_and(|p| p.readonly()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("failed to write file '{}': the file is read-only", path.display()),
        ));
    }
    let temporary = temporary_beside(&target);
    let written = write_then_rename(&temporary, &target, contents, permissions.or(existing));
    if written.is_err() {
        // the write's own error is the one to report; a temporary file that was never
        // created is not there to remove
        let _ = std::fs::remove_file(&temporary);
    }
    written.map_err(|e| ctx("write file", path, e))
}

#[allow(clippy::disallowed_methods)] // a stream is written into: there is no file to replace
fn write_into_stream(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut stream = std::fs::OpenOptions::new().write(true).truncate(true).open(path).map_err(|e| ctx("write to", path, e))?;
    stream.write_all(contents).and_then(|_| stream.flush()).map_err(|e| ctx("write to", path, e))
}

#[allow(clippy::disallowed_methods)] // the temporary file of the one atomic write, and its rename over the target
fn write_then_rename(temporary: &Path, target: &Path, contents: &[u8], permissions: Option<Permissions>) -> io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(temporary)?;
    file.write_all(contents)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.sync_all()?;
    drop(file);
    std::fs::rename(temporary, target)
}

/// Copy one file with its permissions, written as every other file is: whole or not at all.
pub fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let contents = std::fs::read(from).map_err(|e| ctx("read file", from, e))?;
    let permissions = std::fs::metadata(from).map_err(|e| ctx("read file", from, e))?.permissions();
    write_atomic(to, &contents, Some(permissions))
}

/// Move a file or a folder to another name on the same filesystem, in one step. `to` is
/// replaced when it is a file or an empty folder.
#[allow(clippy::disallowed_methods)] // a move, not a write of content
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to).map_err(|e| io::Error::new(e.kind(), format!("failed to move '{}' to '{}': {e}", from.display(), to.display())))
}

/// Write any file that is not Satz source. A `.satz` path is refused: Satz text
/// goes through `write_generated_satz`, `write_edited_satz` or `write_verbatim`,
/// each saying what it does to the layout.
pub fn write<P: AsRef<Path>, C: AsRef<[u8]>>(path: P, contents: C) -> io::Result<()> {
    let path = path.as_ref();
    if is_satz_source(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to write '{}' through fsx::write: Satz text is written with \
                 write_generated_satz (composed whole, formatted), write_edited_satz (a splice, \
                 the author's layout kept) or write_verbatim (bytes satz copies)",
                path.display()
            ),
        ));
    }
    write_bytes(path, contents.as_ref())
}

/// Write a file that must not exist yet, created and written in one step: an existing
/// file is never touched, and the error's kind is `AlreadyExists` — which a caller
/// taking the next free name reads, and two processes cannot both pass, because the
/// operating system creates the file or refuses it atomically. There is no file to keep
/// whole, so the bytes go to the new file itself; a write that fails removes it. A
/// `.satz` path is refused as `write` refuses it.
pub fn write_new<P: AsRef<Path>, C: AsRef<[u8]>>(path: P, contents: C) -> io::Result<()> {
    use std::io::Write;
    let path = path.as_ref();
    if is_satz_source(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to write '{}' through fsx::write_new: it writes no Satz text", path.display()),
        ));
    }
    #[allow(clippy::disallowed_methods)] // create-or-refuse is the operation; a rename would replace
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| ctx("create file", path, e))?;
    let written = file.write_all(contents.as_ref()).and_then(|_| file.sync_all());
    if written.is_err() {
        drop(file);
        let _ = std::fs::remove_file(path);
    }
    written.map_err(|e| ctx("write file", path, e))
}

/// A Satz file satz composes whole — `init`, a skeleton, `import`,
/// `export-organizational-policies`: written in the canonical layout, always.
/// Text the parser refuses is written as it is and the error returned: the file
/// is there to look at, and the generator that produced it is a defect, never
/// healed.
pub fn write_generated_satz<P: AsRef<Path>>(path: P, text: &str) -> Result<(), Box<dyn std::error::Error>> {
    let path = path.as_ref();
    match satz_core::fmt::format(text) {
        Ok(formatted) => Ok(write_bytes(path, formatted.as_bytes())?),
        Err(e) => {
            write_bytes(path, text.as_bytes())?;
            Err(format!("{}: satz wrote a file it cannot parse ({}) — a generator defect, the file is there to look at", path.display(), e).into())
        }
    }
}

/// A splice into a file its author wrote — an answer, an import-id, a role, a
/// `use` line. The author's layout stays; a file that was formatted before is
/// formatted after. Text the parser refuses is not written: the splice is the
/// defect, and the file the author had is still there.
pub fn write_edited_satz<P: AsRef<Path>>(path: P, before: &str, after: &str) -> Result<(), Box<dyn std::error::Error>> {
    let path = path.as_ref();
    let formatted = satz_core::fmt::format(after).map_err(|e| {
        format!("{}: the edit would leave a file satz cannot parse ({}) — nothing written", path.display(), e)
    })?;
    let was_formatted = satz_core::fmt::is_formatted(before)
        .map_err(|e| format!("{}: the file did not parse before the edit ({})", path.display(), e))?;
    let out = if was_formatted { formatted.as_bytes() } else { after.as_bytes() };
    Ok(write_bytes(path, out)?)
}

/// Bytes satz copies rather than composes — a pristine pack from upstream, the
/// fork that keeps an author's old file, a restore after a failed edit, what
/// `satz fmt` itself produces. Written as given, whatever the path.
pub fn write_verbatim<P: AsRef<Path>, C: AsRef<[u8]>>(path: P, contents: C) -> io::Result<()> {
    write_bytes(path.as_ref(), contents.as_ref())
}

pub fn create_dir_all<P: AsRef<Path>>(path: P) -> io::Result<()> {
    let path = path.as_ref();
    std::fs::create_dir_all(path).map_err(|e| ctx("create directory", path, e))
}

/// Create a directory that must not exist yet, in its existing parent: the directory
/// `write_new` is to a file. An existing one is never entered, and the error's kind is
/// `AlreadyExists` — the operating system creates it or refuses it atomically, so two
/// processes taking the next free name cannot both take one.
pub fn create_dir_new<P: AsRef<Path>>(path: P) -> io::Result<()> {
    let path = path.as_ref();
    std::fs::create_dir(path).map_err(|e| ctx("create directory", path, e))
}

pub fn remove_file<P: AsRef<Path>>(path: P) -> io::Result<()> {
    let path = path.as_ref();
    std::fs::remove_file(path).map_err(|e| ctx("delete file", path, e))
}

pub fn remove_dir_all<P: AsRef<Path>>(path: P) -> io::Result<()> {
    let path = path.as_ref();
    std::fs::remove_dir_all(path).map_err(|e| ctx("remove directory", path, e))
}

/// Unix only: every caller sets an executable bit, which Windows does not have.
#[cfg(unix)]
pub fn set_permissions<P: AsRef<Path>>(path: P, perm: Permissions) -> io::Result<()> {
    let path = path.as_ref();
    std::fs::set_permissions(path, perm).map_err(|e| ctx("set permissions on", path, e))
}

/// Read a directory and collect its entries, annotating both the `read_dir` call
/// and any per-entry error with the directory path.
pub fn read_dir_entries<P: AsRef<Path>>(path: P) -> io::Result<Vec<DirEntry>> {
    let path = path.as_ref();
    let entries = std::fs::read_dir(path).map_err(|e| ctx("read directory", path, e))?;
    let mut out = Vec::new();
    for entry in entries {
        out.push(entry.map_err(|e| ctx("read directory entry in", path, e))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("satz-fsx-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const MESSY: &str = "estate x\nparams {\na = 1\n  long_name=2\n}\n";
    const CANON: &str = "estate x\nparams {\n  a         = 1\n  long_name = 2\n}\n";

    /// A Windows checkout: satz edits and compares the text, not the line endings.
    #[test]
    fn satz_source_reads_with_lf_line_endings_and_other_files_as_they_are() {
        let dir = scratch("crlf");
        std::fs::write(dir.join("e.satz"), "estate x\r\nparams {\r\n}\r\n").unwrap();
        std::fs::write(dir.join("notes.md"), "a\r\nb\r\n").unwrap();
        assert_eq!(read_to_string(dir.join("e.satz")).unwrap(), "estate x\nparams {\n}\n");
        assert_eq!(read_to_string(dir.join("notes.md")).unwrap(), "a\r\nb\r\n");
    }

    #[test]
    fn a_windows_path_loses_its_verbatim_prefix_and_writes_slashes() {
        assert_eq!(without_verbatim_prefix(r"\\?\C:\estates\acme\pack.satz"), r"C:\estates\acme\pack.satz");
        assert_eq!(without_verbatim_prefix(r"\\?\UNC\files\share\pack.satz"), r"\\files\share\pack.satz");
        assert_eq!(without_verbatim_prefix("/home/op/pack.satz"), "/home/op/pack.satz");
        assert_eq!(to_slash(r"C:\estates\acme\pack.satz", true), "C:/estates/acme/pack.satz");
        assert_eq!(to_slash(r"odd\name.satz", false), r"odd\name.satz");
    }

    #[test]
    fn generated_satz_lands_formatted() {
        let p = scratch("gen").join("e.satz");
        write_generated_satz(&p, MESSY).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), CANON);
    }

    #[test]
    fn generated_satz_that_does_not_parse_is_written_and_reported() {
        let p = scratch("gen-bad").join("e.satz");
        let e = write_generated_satz(&p, "a = \"open\n").unwrap_err().to_string();
        assert!(e.contains("cannot parse") && e.contains("generator defect"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a = \"open\n");
    }

    #[test]
    fn an_edit_of_a_formatted_file_stays_formatted() {
        let p = scratch("edit-fmt").join("e.satz");
        let after = "estate x\nparams {\n  a         = 1\n  long_name = 2\n  customer_domain = \"example.com\"\n}\n";
        write_edited_satz(&p, CANON, after).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "estate x\nparams {\n  a               = 1\n  long_name       = 2\n  customer_domain = \"example.com\"\n}\n"
        );
    }

    #[test]
    fn an_edit_of_an_unformatted_file_keeps_its_layout() {
        let p = scratch("edit-raw").join("e.satz");
        let after = "estate x\nparams {\na = 1\n  long_name=2\n  b = 3\n}\n";
        write_edited_satz(&p, MESSY, after).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), after);
    }

    #[test]
    fn an_edit_that_breaks_the_file_writes_nothing() {
        let p = scratch("edit-bad").join("e.satz");
        std::fs::write(&p, CANON).unwrap();
        let e = write_edited_satz(&p, CANON, "estate x\nparams {\n  a = \"open\n}\n").unwrap_err().to_string();
        assert!(e.contains("nothing written"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), CANON);
    }

    #[test]
    fn write_refuses_satz_source_and_accepts_the_rest() {
        let dir = scratch("refuse");
        let e = write(dir.join("x.satz"), "estate x\n").unwrap_err().to_string();
        assert!(e.contains("write_generated_satz"), "{e}");
        write(dir.join("x.diff.satz"), "@@ -1 +1 @@\n").unwrap();
        write(dir.join("x.tf"), "resource {}\n").unwrap();
        write_verbatim(dir.join("y.satz"), "estate y\n").unwrap();
    }

    #[test]
    fn write_new_creates_and_never_replaces() {
        let dir = scratch("new");
        let p = dir.join("record.json");
        write_new(&p, "first").unwrap();
        let e = write_new(&p, "second").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e}");
        assert!(e.to_string().contains("record.json"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "first");
        assert!(write_new(dir.join("x.satz"), "estate x\n").is_err(), "a .satz path is refused");
    }

    #[test]
    fn create_dir_new_creates_and_never_enters_an_existing_one() {
        let dir = scratch("dir-new");
        let d = dir.join("plan");
        create_dir_new(&d).unwrap();
        write(d.join("meta.json"), "{}").unwrap();
        let e = create_dir_new(&d).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e}");
        assert!(e.to_string().contains("plan"), "{e}");
        assert_eq!(std::fs::read_to_string(d.join("meta.json")).unwrap(), "{}", "the existing folder was touched");
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_write_replaces_the_file_and_leaves_no_temporary_file() {
        let dir = scratch("atomic");
        let p = dir.join("config.toml");
        write(&p, "a = 1\n").unwrap();
        write(&p, "a = 2\n").unwrap();
        write_verbatim(dir.join("e.satz"), "estate x\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a = 2\n");
        assert_eq!(names(&dir), ["config.toml", "e.satz"]);
    }

    #[test]
    fn the_temporary_file_of_a_satz_file_is_no_satz_file() {
        let t = temporary_beside(Path::new("/estates/acme/estate.satz"));
        assert_eq!(t.parent(), Some(Path::new("/estates/acme")));
        assert!(!is_satz_source(&t), "{}", t.display());
        assert_ne!(t, temporary_beside(Path::new("/estates/acme/estate.satz")), "two writes share a temporary file");
    }

    #[test]
    fn a_write_that_fails_keeps_the_target_and_removes_the_temporary_file() {
        let dir = scratch("atomic-fail");
        // a folder with a file in it cannot be renamed over
        let p = dir.join("main.tf");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("kept"), "x").unwrap();
        let e = write(&p, "resource {}\n").unwrap_err().to_string();
        assert!(e.contains("failed to write file") && e.contains("main.tf"), "{e}");
        assert_eq!(names(&dir), ["main.tf"]);
        assert_eq!(std::fs::read_to_string(p.join("kept")).unwrap(), "x");
    }

    #[cfg(unix)]
    #[test]
    fn a_write_keeps_the_permissions_of_the_file_it_replaces() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("atomic-mode");
        let p = dir.join("settings.toml");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, Permissions::from_mode(0o600)).unwrap();
        write(&p, "new").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_file_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("atomic-readonly");
        let p = dir.join("settings.toml");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, Permissions::from_mode(0o444)).unwrap();
        let e = write(&p, "new").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        assert!(e.to_string().contains("read-only") && e.to_string().contains("settings.toml"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "old");
        assert_eq!(names(&dir), ["settings.toml"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_write_to_a_symbolic_link_lands_in_the_file_it_names_and_the_link_stays() {
        let dir = scratch("atomic-link");
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::create_dir_all(dir.join("checkout")).unwrap();
        let real = dir.join("notes/settings.toml");
        std::fs::write(&real, "old").unwrap();
        let link = dir.join("checkout/settings.toml");
        std::os::unix::fs::symlink("../notes/settings.toml", &link).unwrap();
        write(&link, "new").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link was replaced by a file");
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(names(&dir.join("checkout")), ["settings.toml"]);
        assert_eq!(names(&dir.join("notes")), ["settings.toml"]);

        // a link whose destination does not exist yet creates the destination
        let dangling = dir.join("checkout/new.toml");
        std::os::unix::fs::symlink("../notes/new.toml", &dangling).unwrap();
        write(&dangling, "made").unwrap();
        assert!(std::fs::symlink_metadata(&dangling).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(dir.join("notes/new.toml")).unwrap(), "made");
    }

    /// `--out /dev/stdout` and a terminal: written into, never replaced by a file.
    #[cfg(unix)]
    #[test]
    fn a_stream_is_written_into_and_stays_what_it_is() {
        use std::os::unix::fs::FileTypeExt;
        write(Path::new("/dev/null"), "a report\n").unwrap();
        assert!(std::fs::metadata("/dev/null").unwrap().file_type().is_char_device(), "/dev/null was replaced");
        assert!(!names(Path::new("/dev")).iter().any(|n| n.contains("satz-tmp")), "a temporary file was left in /dev");
    }

    /// `--out /dev/stdout > report.txt`: stdout is a regular file then, reached by a path
    /// that is no file of `/dev`. Run in a child process, whose stdout the test owns.
    #[cfg(unix)]
    #[test]
    fn dev_stdout_redirected_into_a_file_is_written_into() {
        let dir = scratch("stdout-file");
        let report = dir.join("report.txt");
        if std::env::var_os("SATZ_FSX_WRITES_STDOUT").is_some() {
            write(Path::new("/dev/stdout"), "a report\n").unwrap();
            return;
        }
        let out = std::fs::File::create(&report).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "fsx::tests::dev_stdout_redirected_into_a_file_is_written_into", "--nocapture"])
            .env("SATZ_FSX_WRITES_STDOUT", "1")
            .stdout(out)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(std::fs::read_to_string(&report).unwrap().contains("a report\n"));
        assert_eq!(names(&dir), ["report.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_names_itself_is_refused() {
        let dir = scratch("atomic-loop");
        let link = dir.join("loop.toml");
        std::os::unix::fs::symlink("loop.toml", &link).unwrap();
        let e = write(&link, "x").unwrap_err().to_string();
        assert!(e.contains("failed to write file") && e.contains("loop.toml"), "{e}");
        assert_eq!(names(&dir), ["loop.toml"]);
    }

    #[cfg(unix)]
    #[test]
    fn copy_file_copies_the_bytes_and_the_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("copy");
        let from = dir.join("hook.sh");
        std::fs::write(&from, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&from, Permissions::from_mode(0o755)).unwrap();
        copy_file(&from, &dir.join("copy.sh")).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("copy.sh")).unwrap(), "#!/bin/sh\n");
        assert_eq!(std::fs::metadata(dir.join("copy.sh")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(names(&dir), ["copy.sh", "hook.sh"]);
    }

    #[test]
    fn rename_names_both_paths_when_it_fails() {
        let dir = scratch("rename");
        let e = rename(&dir.join("absent"), &dir.join("there")).unwrap_err().to_string();
        assert!(e.contains("absent") && e.contains("there"), "{e}");
        std::fs::write(dir.join("a"), "x").unwrap();
        rename(&dir.join("a"), &dir.join("b")).unwrap();
        assert_eq!(names(&dir), ["b"]);
    }

    #[test]
    fn the_satz_extension_is_read_in_any_case() {
        assert!(is_satz_source(Path::new("ESTATE.SATZ")));
        assert!(is_satz_source(Path::new("estate.Satz")));
        assert!(!is_satz_source(Path::new("pack.DIFF.satz")));
        assert!(!is_satz_source(Path::new("main.tf")));
        let dir = scratch("case");
        assert!(write(dir.join("X.SATZ"), "estate x\n").is_err(), "an upper-case .SATZ went through fsx::write");
    }
}
