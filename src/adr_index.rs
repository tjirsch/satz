//! The index of the decision records says what the records say.
//!
//! `docs/adr/README.md` lists every record with what it decides and its status; the
//! record's own `**Status:**` line is the source. This test reads both and fails on a
//! record with no row, a row with no record, a row with fewer cells than the table's
//! header, a row whose status — its last cell — names other records or begins with another
//! word than the record's status line, and a relative link in any file of `docs/adr/` that
//! leads to no file. It is a test and not a script: `cargo test` runs on every platform CI builds on
//! and before every pull request, and the check needs no workflow step of its own.

use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn adr_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs").join("adr")
}

/// Every Markdown file of `docs/adr/`, by file name, with its text.
fn files() -> BTreeMap<String, String> {
    let dir = adr_dir();
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("a directory entry").path();
        if path.extension().is_some_and(|x| x == "md") {
            let name = path.file_name().expect("a file name").to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            out.insert(name, text);
        }
    }
    out
}

/// The cells of one table line: split at every `|` that no backslash escapes, the
/// empty piece before the first and after the last left out.
fn cells(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = line.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                out.last_mut().expect("a cell").push('|');
                chars.next();
            }
            '|' => out.push(String::new()),
            _ => out.last_mut().expect("a cell").push(c),
        }
    }
    let inner = out.len().saturating_sub(1).max(1);
    out[1..inner].iter().map(|c| c.trim().to_string()).collect()
}

/// A record's status: the text of its `**Status:**` list item, continuation lines
/// included.
fn status_of(record: &str) -> Option<(usize, String)> {
    let mut lines = record.lines().enumerate();
    let (n, first) = lines.find_map(|(n, l)| {
        let rest = l.trim_start().trim_start_matches("- ").strip_prefix("**Status:**")?;
        Some((n + 1, rest.trim().to_string()))
    })?;
    let mut status = first;
    for (_, l) in lines {
        if l.trim().is_empty() || !l.starts_with(' ') {
            break;
        }
        status.push(' ');
        status.push_str(l.trim());
    }
    Some((n, status))
}

/// The first word of a status — `accepted`, `superseded`, `proposed`, `rejected`.
fn first_word(status: &str) -> String {
    status.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase()
}

/// The records a status names: every four-digit number that begins with `0`, the
/// record's own left out. A year begins with another digit.
fn records_named(status: &str, own: &str) -> BTreeSet<String> {
    let number = Regex::new(r"(?:^|[^0-9.])(0[0-9]{3})(?:[^0-9]|$)").expect("a pattern");
    let mut out = BTreeSet::new();
    let mut at = 0;
    while let Some(found) = number.captures_at(status, at) {
        let m = found.get(1).expect("the number");
        if m.as_str() != own {
            out.insert(m.as_str().to_string());
        }
        at = m.end();
    }
    out
}

#[test]
fn the_index_lists_every_record_with_the_status_it_carries() {
    let files = files();
    let readme = files.get("README.md").expect("docs/adr/README.md");
    let record_name = Regex::new(r"^([0-9]{4})-.+\.md$").expect("a pattern");
    let row_link = Regex::new(r"^\[([0-9]{4})\]\(([^)]+)\)$").expect("a pattern");
    let mut problems: Vec<String> = Vec::new();

    let mut header: Option<usize> = None;
    // file name → (line of the row, its status cell)
    let mut rows: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for (n, line) in readme.lines().enumerate() {
        let n = n + 1;
        if !line.trim_start().starts_with('|') {
            continue;
        }
        let cells = cells(line);
        let Some(width) = header else {
            header = Some(cells.len());
            continue;
        };
        if cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')) {
            continue;
        }
        let Some(link) = cells.first().and_then(|c| row_link.captures(c)) else {
            problems.push(format!("docs/adr/README.md:{n}: the row does not begin with `[NNNN](NNNN-title.md)`"));
            continue;
        };
        let file = link[2].to_string();
        if !file.starts_with(&format!("{}-", &link[1])) {
            problems.push(format!("docs/adr/README.md:{n}: the row is numbered {} and links {file}", &link[1]));
        }
        if cells.len() < width {
            problems.push(format!(
                "docs/adr/README.md:{n}: the row of {file} has {} cells and the table's header has {width}",
                cells.len()
            ));
            continue;
        }
        if rows.insert(file.clone(), (n, cells.last().cloned().unwrap_or_default())).is_some() {
            problems.push(format!("docs/adr/README.md:{n}: a second row for {file}"));
        }
    }
    assert!(header.is_some() && !rows.is_empty(), "docs/adr/README.md holds no table of records");

    for file in rows.keys().filter(|f| !files.contains_key(*f)) {
        problems.push(format!("docs/adr/README.md:{}: the row links {file}, and docs/adr/ holds no such file", rows[file].0));
    }
    for (name, text) in files.iter().filter(|(name, _)| record_name.is_match(name)) {
        let own = &name[..4];
        let Some((line, status)) = status_of(text) else {
            problems.push(format!("docs/adr/{name}: the record has no `**Status:**` line"));
            continue;
        };
        let Some((row, cell)) = rows.get(name) else {
            problems.push(format!("docs/adr/{name}: the record has no row in docs/adr/README.md"));
            continue;
        };
        if first_word(cell) != first_word(&status) {
            problems.push(format!(
                "docs/adr/README.md:{row}: the row says `{}` and docs/adr/{name}:{line} says `{}`",
                first_word(cell),
                first_word(&status)
            ));
        }
        let (in_row, in_record) = (records_named(cell, own), records_named(&status, own));
        if in_row != in_record {
            let only = |a: &BTreeSet<String>, b: &BTreeSet<String>| a.difference(b).cloned().collect::<Vec<_>>().join(", ");
            problems.push(format!(
                "docs/adr/README.md:{row}: the status cell and the status line of docs/adr/{name}:{line} name different records — \
                 only the row: [{}]; only the record: [{}]",
                only(&in_row, &in_record),
                only(&in_record, &in_row)
            ));
        }
    }
    assert!(problems.is_empty(), "the index and the records disagree:\n{}", problems.join("\n"));
}

#[test]
fn every_relative_link_in_the_records_leads_to_a_file() {
    let link = Regex::new(r"\]\(([^)\s]+)\)").expect("a pattern");
    let code = Regex::new(r"`[^`]*`").expect("a pattern");
    let dir = adr_dir();
    let mut dead: Vec<String> = Vec::new();
    let mut read = 0;
    for (name, text) in files() {
        let mut fenced = false;
        for (n, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced {
                continue;
            }
            let prose = code.replace_all(line, "");
            for found in link.captures_iter(&prose) {
                let target = &found[1];
                if target.starts_with('#') || target.contains("://") || target.starts_with("mailto:") {
                    continue;
                }
                let path = target.split('#').next().expect("a path");
                read += 1;
                if !dir.join(path).exists() {
                    dead.push(format!("docs/adr/{name}:{}: the link to {target} leads to no file", n + 1));
                }
            }
        }
    }
    assert!(read > 0, "no relative link found in docs/adr/ — the reader is looking at the wrong thing");
    assert!(dead.is_empty(), "{}", dead.join("\n"));
}

#[cfg(test)]
mod reads {
    use super::*;

    #[test]
    fn a_table_line_is_its_cells() {
        assert_eq!(cells("| [0001](0001-a.md) | a \\| b | accepted |"), ["[0001](0001-a.md)", "a | b", "accepted"]);
        assert_eq!(cells("| | what it decides | status |"), ["", "what it decides", "status"]);
        assert_eq!(cells("| [0002](0002-b.md) | accepted |").len(), 2);
    }

    #[test]
    fn a_status_runs_over_its_continuation_lines() {
        let record = "# 0001 — a\n\n- **Status:** accepted; narrowed by\n  [ADR 0007](0007-b.md)\n- **Date:** 2026-09-09\n";
        let (line, status) = status_of(record).expect("a status");
        assert_eq!((line, status.as_str()), (3, "accepted; narrowed by [ADR 0007](0007-b.md)"));
        assert_eq!(first_word(&status), "accepted");
    }

    #[test]
    fn the_records_a_status_names_are_its_four_digit_numbers() {
        let named = records_named("accepted; amended 2026-10-15; extended by ADR-0075 and [ADR 0084](0084-x.md); 0071", "0071");
        assert_eq!(named.into_iter().collect::<Vec<_>>(), ["0075", "0084"]);
    }
}
