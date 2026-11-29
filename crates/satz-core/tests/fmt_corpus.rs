//! The formatter against every Satz file in the repository: formatting is
//! idempotent and changes nothing the compiler sees. `check-presets` compares the
//! canonical form of the parsed file, so canonical equality is the exact
//! guarantee that a reformatted pack is not drift.

use satz_core::fmt::format;
use satz_core::satz::{canonical, canonical_measures, canonical_notices, canonical_offers, canonical_questions, parse};
use std::path::{Path, PathBuf};

/// The repository's Satz files are the TRACKED ones: the smoke matrix writes
/// `.satz` files of its own under `tests/smoke/` (imports, skeletons), and those
/// are its business, not this test's.
fn tracked_satz_files(root: &Path) -> Vec<PathBuf> {
    let out = std::process::Command::new("git")
        .args(["ls-files", "-z", "--", "presets", "packs", "tests", "examples"])
        .current_dir(root)
        .output()
        .expect("git ls-files: the corpus is defined as the tracked files, so git must run");
    assert!(out.status.success(), "git ls-files failed: {}", String::from_utf8_lossy(&out.stderr));
    let mut files: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|f| f.ends_with(".satz") && !f.ends_with(".diff.satz"))
        .map(|f| root.join(f))
        .collect();
    files.sort();
    files
}

#[test]
fn every_corpus_file_formats_idempotently_and_keeps_its_meaning() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let files = tracked_satz_files(&root);
    assert!(files.len() > 50, "the corpus went missing: {} files", files.len());

    let mut unformatted = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap();
        let name = f.strip_prefix(&root).unwrap().display().to_string();
        let once = format(&src).unwrap_or_else(|e| panic!("{name}: {e}"));
        let twice = format(&once).unwrap_or_else(|e| panic!("{name} (second pass): {e}"));
        assert_eq!(once, twice, "{name}: formatting is not idempotent");
        let before = parse(&src).unwrap();
        let after = parse(&once).unwrap_or_else(|e| panic!("{name}: formatted output does not parse: {e}"));
        assert_eq!(canonical(&before), canonical(&after), "{name}: formatting changed the canonical form");
        assert_eq!(canonical_questions(&before), canonical_questions(&after), "{name}: formatting changed the questions");
        assert_eq!(canonical_offers(&before), canonical_offers(&after), "{name}: formatting changed the offered packs");
        assert_eq!(canonical_notices(&before), canonical_notices(&after), "{name}: formatting changed the notices");
        assert_eq!(canonical_measures(&before), canonical_measures(&after), "{name}: formatting changed the measure texts");
        if once != src {
            unformatted.push(name);
        }
    }
    // Every file in the repository is formatted; `satz fmt --check` in the smoke
    // matrix says the same from the outside.
    assert!(unformatted.is_empty(), "not formatted (run `satz fmt` on them): {unformatted:#?}");
}

/// A Windows checkout with CRLF line endings is the same Satz: the same canonical form,
/// the same questions, the same formatted text, and formatted exactly when its LF twin
/// is. For every tracked file.
#[test]
fn every_corpus_file_reads_the_same_with_crlf_line_endings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    for f in tracked_satz_files(&root) {
        let src = std::fs::read_to_string(&f).unwrap();
        let crlf = src.replace('\n', "\r\n");
        let name = f.strip_prefix(&root).unwrap().display().to_string();
        let (a, b) = (parse(&src).unwrap(), parse(&crlf).unwrap_or_else(|e| panic!("{name} with CRLF: {e}")));
        assert_eq!(canonical(&a), canonical(&b), "{name}: CRLF changed the canonical form");
        assert_eq!(canonical_questions(&a), canonical_questions(&b), "{name}: CRLF changed the questions");
        assert_eq!(canonical_offers(&a), canonical_offers(&b), "{name}: CRLF changed the offered packs");
        assert_eq!(canonical_notices(&a), canonical_notices(&b), "{name}: CRLF changed the notices");
        assert_eq!(canonical_measures(&a), canonical_measures(&b), "{name}: CRLF changed the measure texts");
        assert_eq!(format(&src).unwrap(), format(&crlf).unwrap(), "{name}: CRLF formats differently");
        assert_eq!(
            satz_core::fmt::is_formatted(&src).unwrap(),
            satz_core::fmt::is_formatted(&crlf).unwrap(),
            "{name}: CRLF changed whether the file counts as formatted"
        );
    }
}

/// The two places a `\r` used to survive into the emission.
#[test]
fn a_crlf_heredoc_and_hcl_body_carry_no_carriage_return() {
    let lf = "estate e\n\nparams {\n  note = \"\"\"\n    one\n    two\n  \"\"\"\n}\n\nhcl trust \"reviewed\" {\n  output \"x\" {\n    value = 1\n  }\n}\n";
    let crlf = lf.replace('\n', "\r\n");
    let (a, b) = (parse(lf).unwrap(), parse(&crlf).unwrap());
    assert_eq!(canonical(&a), canonical(&b));
    assert!(!canonical(&b).contains('\r'), "{}", canonical(&b));
}

/// What a file writes beyond its canonical form's resources: the description of each input.
fn input_descriptions(src: &str) -> Vec<(String, Option<String>)> {
    parse(src).unwrap_or_else(|e| panic!("{e}\n{src}")).inputs.into_iter().map(|i| (i.name, i.description)).collect()
}

mod perturbed_layouts {
    use super::*;
    use proptest::prelude::*;

    /// What may stand between two tokens: nothing the language reads.
    fn gap() -> impl Strategy<Value = &'static str> {
        prop_oneof![Just(" "), Just("\n"), Just("\n\n"), Just("  \n\t"), Just("\n    "), Just(" \n \n ")]
    }

    /// The end of a line comment: a line end, with or without a blank line after it.
    fn line_end() -> impl Strategy<Value = &'static str> {
        prop_oneof![Just("\n"), Just("\n  "), Just("\n\n"), Just("\n\n  ")]
    }

    fn comment() -> impl Strategy<Value = String> {
        (prop_oneof![Just("//"), Just("#"), Just("// "), Just("#  ")], "[a-z]{1,6}( [a-z]{1,4})?").prop_map(|(m, t)| format!("{m}{t}"))
    }

    /// One input in some layout: comments before it, each ending its line, the name, `=`,
    /// the value, and perhaps a comment after the value.
    fn input(n: usize) -> impl Strategy<Value = String> {
        (
            proptest::collection::vec((gap(), comment(), line_end()), 0..3),
            gap(),
            gap(),
            gap(),
            prop_oneof![Just("\"shop\""), Just("1"), Just("true"), Just("[1, 2]"), Just("[\n\"a\"\n]")],
            proptest::option::of((prop_oneof![Just(" "), Just("")], comment(), line_end())),
        )
            .prop_map(move |(comments, before, g1, g2, value, trailing)| {
                let mut out = String::new();
                for (g, c, end) in comments {
                    out.push_str(g);
                    out.push_str(&c);
                    out.push_str(end);
                }
                out.push_str(before);
                out.push_str(&format!("in{n}{g1}={g2}{value}"));
                if let Some((s, c, end)) = trailing {
                    out.push_str(s);
                    out.push_str(&c);
                    out.push_str(end);
                }
                out
            })
    }

    fn file() -> impl Strategy<Value = String> {
        (
            proptest::collection::vec((comment(), line_end()), 0..2),
            gap(),
            proptest::option::of((comment(), line_end())),
            (input(1), input(2), input(3)),
            gap(),
        )
            .prop_map(|(head, g, after_brace, (a, b, c), last)| {
                let mut out = String::from("estate e\n");
                for (c, end) in head {
                    out.push_str(&c);
                    out.push_str(end);
                }
                out.push_str(&format!("inputs{g}{{"));
                if let Some((c, end)) = after_brace {
                    out.push(' ');
                    out.push_str(&c);
                    out.push_str(end);
                }
                out.push_str(&format!("{a} {b} {c}{last}}}\n"));
                out
            })
    }

    proptest! {
        /// Formatting moves tokens between lines; it never moves a description onto or off
        /// an input, and never changes the canonical form.
        #[test]
        fn formatting_keeps_every_input_description(src in file()) {
            let once = format(&src).unwrap_or_else(|e| panic!("{e}\n{src}"));
            prop_assert_eq!(input_descriptions(&src), input_descriptions(&once), "\n--- written\n{}\n--- formatted\n{}", src, once);
            prop_assert_eq!(canonical(&parse(&src).unwrap()), canonical(&parse(&once).unwrap()));
            prop_assert_eq!(&format(&once).unwrap(), &once, "formatting is not idempotent");
        }
    }

    /// The layout the formatter used to change the emission for: the comment stands before
    /// `inputs`, and the first input shares the line of the `{`.
    #[test]
    fn a_comment_above_the_block_describes_no_input_before_or_after_formatting() {
        let src = "estate e\n// the workload served\ninputs { workload = \"shop\"\n}\n";
        let once = format(src).unwrap();
        assert_eq!(once, "estate e\n// the workload served\ninputs {\n  workload = \"shop\"\n}\n");
        assert_eq!(input_descriptions(src), vec![("workload".to_string(), None)]);
        assert_eq!(input_descriptions(&once), input_descriptions(src));
    }
}
