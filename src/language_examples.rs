//! Every example in the language reference parses.
//!
//! `docs/language.md` marks a code fence by its info string: ```` ```satz ```` is a
//! complete piece of Satz — a file, or statements that stand alone — and
//! ```` ```satz-fragment ```` is an excerpt that needs its surroundings (the inside of a
//! body, a line of a statement). The first kind is parsed here with satz-core's parser,
//! the one `satz transpile` reads an estate with; a fence that does not parse fails the
//! test at the line of the fence. A fence with no info string fails too, so an example
//! is never left out by being left unmarked.

/// One fenced block: the line of its opening fence, its info string, its text with the
/// fence's own indent taken off.
struct Fence {
    line: usize,
    info: String,
    body: String,
}

fn fences(doc: &str) -> Vec<Fence> {
    let mut out = Vec::new();
    let mut open: Option<(Fence, usize)> = None;
    for (n, line) in doc.lines().enumerate() {
        let text = line.trim_start();
        let indent = line.len() - text.len();
        match &mut open {
            None => {
                if let Some(info) = text.strip_prefix("```") {
                    open = Some((Fence { line: n + 1, info: info.trim().to_string(), body: String::new() }, indent));
                }
            }
            Some((fence, fence_indent)) => {
                if text.trim_end() == "```" {
                    out.push(open.take().expect("an open fence").0);
                } else {
                    let cut = indent.min(*fence_indent);
                    fence.body.push_str(&line[cut..]);
                    fence.body.push('\n');
                }
            }
        }
    }
    assert!(open.is_none(), "docs/language.md:{}: the fence is never closed", open.map(|(f, _)| f.line).unwrap_or(0));
    out
}

/// The info strings the reference uses. `satz` is parsed; the rest say what the block is.
const INFO: &[&str] = &["satz", "satz-fragment", "text", "ebnf", "hcl", "bash", "python", "yaml", "toml", "json"];

#[test]
fn every_fence_in_the_language_reference_says_what_it_holds() {
    let doc = include_str!("../docs/language.md");
    let unmarked: Vec<String> = fences(doc)
        .iter()
        .filter(|f| !INFO.contains(&f.info.as_str()))
        .map(|f| format!("docs/language.md:{}: ```{}", f.line, f.info))
        .collect();
    assert!(
        unmarked.is_empty(),
        "a code fence in the language reference carries one of {INFO:?} — `satz` for Satz that parses alone, \
         `satz-fragment` for an excerpt:\n{}",
        unmarked.join("\n")
    );
}

#[test]
fn every_example_in_the_language_reference_parses() {
    let doc = include_str!("../docs/language.md");
    let examples: Vec<Fence> = fences(doc).into_iter().filter(|f| f.info == "satz").collect();
    assert!(
        examples.len() >= 30,
        "only {} ```satz fences found in docs/language.md — the extractor is looking at the wrong thing",
        examples.len()
    );
    let failed: Vec<String> = examples
        .iter()
        .filter_map(|f| {
            let e = satz_core::satz::parse(&f.body).err()?;
            Some(format!(
                "docs/language.md:{}: the example does not parse — line {} of the fence (docs/language.md:{}): {}",
                f.line,
                e.line,
                f.line + e.line,
                e.msg
            ))
        })
        .collect();
    assert!(
        failed.is_empty(),
        "{}\nfix the example, or mark the fence ```satz-fragment when it is an excerpt that needs its surroundings",
        failed.join("\n")
    );
}
