//! A satz command line a pack embeds is one satz takes.
//!
//! A pack carries satz invocations as text: the `run` of a `notice` (`satz adopt <estate>
//! --execute --import`) and the `args` of a build step, a shell line that installs satz
//! and runs it (`… && satz --config . report-compliance {ci_framework} … --out -`). Nothing
//! runs that text when the pack is transpiled, so a flag satz renamed or a required
//! argument the line leaves out stays in the pack until the trigger runs it.
//!
//! This test reads every pack under `presets/` and `packs/`, takes each satz invocation
//! out of the string values of `run` and `args`, puts a word in the place of every
//! `{param}` and `<placeholder>`, and gives the line to the argument parser of the binary
//! (`Cli::try_parse_from`), which parses and runs nothing. A line the parser refuses — a
//! missing required argument, an unknown flag, an unknown command — fails the test at the
//! pack's file and line.

use clap::Parser;
use regex::Regex;
use std::path::{Path, PathBuf};

/// What stands where a pack writes `{param}` or `<estate>`.
const WORD: &str = "placeholder";

/// One satz invocation a pack embeds.
#[derive(Debug, PartialEq)]
struct Invocation {
    /// The line of the string that holds it, 1-based.
    line: usize,
    /// The command line as the pack writes it.
    text: String,
    /// What the parser is given: `satz`, then the words with every placeholder replaced.
    argv: Vec<String>,
}

/// The string literals of the `run` and `args` values in a pack's text, each with its line.
fn command_strings(pack: &str) -> Vec<(usize, String)> {
    let key = Regex::new(r"^\s*(run|args)\s*=(.*)$").expect("a pattern");
    let mut out = Vec::new();
    // inside an `args = [` list that has not closed yet
    let mut open_list = false;
    for (n, line) in pack.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let value = match key.captures(line) {
            Some(found) => found.get(2).expect("the value").as_str().to_string(),
            None if open_list => line.to_string(),
            None => continue,
        };
        let (literals, rest) = string_literals(&value);
        out.extend(literals.into_iter().map(|s| (n + 1, s)));
        let depth = rest.matches('[').count() as i64 - rest.matches(']').count() as i64;
        open_list = if key.is_match(line) { depth > 0 } else { depth >= 0 };
    }
    out
}

/// The double-quoted literals of one line, unescaped, and the line with them taken out.
fn string_literals(text: &str) -> (Vec<String>, String) {
    let (mut literals, mut rest) = (Vec::new(), String::new());
    let mut current: Option<String> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (&mut current, c) {
            (Some(lit), '\\') => lit.push(chars.next().unwrap_or('\\')),
            (Some(_), '"') => literals.push(current.take().expect("an open literal")),
            (Some(lit), _) => lit.push(c),
            (None, '"') => current = Some(String::new()),
            (None, _) => rest.push(c),
        }
    }
    (literals, rest)
}

/// The satz invocations in one shell line: the line is cut at `&&`, `||`, `;` and `|`, and
/// a piece whose first word is `satz`, or a path that ends in `/satz`, is one.
fn invocations_in(line: usize, shell: &str) -> Vec<Invocation> {
    let cut = Regex::new(r"&&|\|\||[;|]").expect("a pattern");
    let placeholder = Regex::new(r"\{[A-Za-z_][A-Za-z0-9_.]*\}|<[a-z][a-z0-9 _-]*>").expect("a pattern");
    cut.split(shell)
        .filter_map(|piece| {
            let piece = piece.trim();
            // `<estate>` holds no space once it is a word, so the words are cut afterwards
            let replaced = placeholder.replace_all(piece, WORD);
            let mut words = replaced.split_whitespace();
            let first = words.next()?;
            if first != "satz" && !first.ends_with("/satz") {
                return None;
            }
            let argv = std::iter::once("satz".to_string()).chain(words.map(str::to_string)).collect();
            Some(Invocation { line, text: piece.to_string(), argv })
        })
        .collect()
}

fn invocations(pack: &str) -> Vec<Invocation> {
    command_strings(pack).into_iter().flat_map(|(line, s)| invocations_in(line, &s)).collect()
}

/// Why satz does not take the command line, or `None` when it does. The line is parsed
/// and never run.
fn refusal(argv: &[String]) -> Option<String> {
    match crate::Cli::try_parse_from(argv) {
        Ok(cli) if cli.command.is_none() => Some("it names no command".to_string()),
        Ok(_) => None,
        Err(e) => {
            let text = e.to_string();
            // clap's first paragraph is the refusal; the usage and the hint follow it
            Some(text.split("\n\n").next().unwrap_or(&text).trim().replace('\n', " "))
        }
    }
}

fn satz_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.expect("a directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            satz_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "satz") {
            out.push(path);
        }
    }
}

#[test]
fn every_satz_command_line_a_pack_embeds_is_one_satz_takes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["presets", "packs"] {
        satz_files(&root.join(dir), &mut files);
    }
    let (mut read, mut refused) = (Vec::new(), Vec::new());
    for path in &files {
        let name = path.strip_prefix(root).expect("under the repository").to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{name}: {e}"));
        for found in invocations(&text) {
            if let Some(why) = refusal(&found.argv) {
                refused.push(format!("{name}:{}: `{}` is not a command line satz takes — {why}", found.line, found.text));
            }
            read.push((name.clone(), found.argv.join(" ")));
        }
    }
    // the two forms a pack embeds a command in, each by one line the library holds
    for (pack, command) in [("presets/ci/verification-runner.satz", "report-compliance"), ("presets/cis/cmek.satz", "adopt")] {
        assert!(
            read.iter().any(|(name, argv)| name == pack && argv.split(' ').any(|w| w == command)),
            "no `satz {command}` line was read out of {pack} — the reader is looking at the wrong thing; read: {read:?}"
        );
    }
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

#[cfg(test)]
mod reads {
    use super::*;

    const PACK: &str = r#"pack sample version "1.0"

// run = "satz no-such-command"
notice sample_adopted {
  text     = "Run satz adopt once the pack is on."
  run      = "satz adopt <estate> --execute --import"
  severity = error
}

notice sample_console {
  text = "Switch the export on."
  run  = "https://console.cloud.google.com/billing — the billing account"
}

google_cloudbuild_trigger {
  nightly {
    build {
      step {
        name = "debian"
        args = ["-c", "curl -fsSL https://example.com/satz-installer.sh | sh && $HOME/.local/bin/satz --config . update-schema && satz --config . report-compliance {ci_framework} {ci_estate_file} --format json --fail-on {ci_fail_on}"]
      }
      step {
        args = [
          "-c",
          "satz transpile {ci_estate_file} --no-such-flag",
        ]
        name = "satz transpile after the list"
      }
    }
  }
}
"#;

    fn words(argv: &[&str]) -> Vec<String> {
        argv.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn the_invocations_are_read_from_run_and_args_with_their_lines() {
        let found = invocations(PACK);
        let lines: Vec<(usize, &str)> = found.iter().map(|i| (i.line, i.argv[1].as_str())).collect();
        assert_eq!(lines, [(6, "adopt"), (20, "--config"), (20, "--config"), (25, "transpile")], "{found:?}");
        assert_eq!(found[0].argv, words(&["satz", "adopt", WORD, "--execute", "--import"]));
        assert_eq!(found[0].text, "satz adopt <estate> --execute --import");
        assert_eq!(found[1].argv, words(&["satz", "--config", ".", "update-schema"]));
        assert_eq!(found[2].argv[..6], words(&["satz", "--config", ".", "report-compliance", WORD, WORD]));
    }

    #[test]
    fn a_line_satz_takes_is_not_refused() {
        assert_eq!(refusal(&words(&["satz", "adopt", WORD, "--execute", "--import"])), None);
    }

    #[test]
    fn a_missing_required_argument_is_refused() {
        let found = invocations(PACK);
        let why = refusal(&found[2].argv).expect("report-compliance without --out is refused");
        assert!(why.contains("--out"), "{why}");
    }

    #[test]
    fn an_unknown_flag_and_an_unknown_command_are_refused() {
        let found = invocations(PACK);
        let why = refusal(&found[3].argv).expect("an unknown flag is refused");
        assert!(why.contains("--no-such-flag"), "{why}");
        let why = refusal(&words(&["satz", "no-such-command"])).expect("an unknown command is refused");
        assert!(why.contains("no-such-command"), "{why}");
        assert_eq!(refusal(&words(&["satz", "--verbose"])).as_deref(), Some("it names no command"));
    }
}
