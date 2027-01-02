use anyhow::{Result, ensure};
use similar::{ChangeTag, TextDiff};
use std::collections::HashSet;
use std::path::Path;

/// Where the first line ends. In very old Mac files a carriage return alone
/// ends a line.
fn line_end(bytes: &[u8]) -> Option<usize> {
    let at = bytes.iter().position(|b| matches!(b, b'\n' | b'\r'))?;
    Some(at + usize::from(bytes[at..].starts_with(b"\r\n")))
}

const BOM: &[u8] = b"\xef\xbb\xbf";

/// What has to stand before everything else in a script.
fn script_start(line: &[u8]) -> bool {
    line.starts_with(b"#!")
        || line
            .get(..5)
            .is_some_and(|start| start.eq_ignore_ascii_case(b"<?php"))
            && !line.windows(2).any(|pair| pair == b"?>")
}

fn without_ending(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Where the line starts and ends that can hold the message.
fn message_range(bytes: &[u8]) -> std::ops::Range<usize> {
    let mut start = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
    loop {
        let end = line_end(&bytes[start..]).map_or(bytes.len(), |i| start + i + 1);
        if start == bytes.len() || !script_start(without_ending(&bytes[start..end])) {
            return start..end;
        }
        start = end;
    }
}

/// Return only the permitted message line. A normal file never reads line two.
pub fn message_line(bytes: &[u8]) -> &[u8] {
    without_ending(&bytes[message_range(bytes)])
}

/// Scala's build tool reads `//> using ...` as real instructions.
fn scala(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            ["scala", "sc", "java"]
                .iter()
                .any(|kind| value.eq_ignore_ascii_case(kind))
        })
}

/// A note must be a comment in its kind of file. Elsewhere the same characters
/// are real content, such as `--> file:3` in a text file, and have to stay.
fn comment_style(path: &Path, opening: &str) -> bool {
    comment_styles(path).contains(&opening)
}

fn comment_styles(path: &Path) -> &'static [&'static str] {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "json" | "log" | "csv" | "tsv" | "patch" | "diff" | "hs" | "lhs" => &[],
        "txt" | "text" | "rst" | "adoc" | "org" => &["//>"],
        "html" | "htm" | "xhtml" | "md" | "markdown" | "mdx" | "xml" | "svg" | "xaml" => &["<!-->"],
        "sql" | "psql" | "mysql" | "pgsql" | "ddl" => &["--", "/*>"],
        "lua" | "elm" | "ada" | "adb" | "ads" | "vhd" | "vhdl" | "applescript" => &["--"],
        "tex" | "sty" | "cls" | "bib" | "erl" | "hrl" | "m" | "pro" => &["%>", "//>", "/*>"],
        "lisp" | "lsp" | "cl" | "el" | "clj" | "cljs" | "cljc" | "edn" | "scm" | "ss" | "rkt"
        | "fnl" | "ahk" => &[";>"],
        "ini" | "cfg" | "conf" | "asm" | "s" | "nasm" | "inc" | "reg" => {
            &[";>", "#>", "//>", "/*>"]
        }
        "py" | "pyi" | "rb" | "sh" | "bash" | "zsh" | "fish" | "pl" | "pm" | "r" | "yml"
        | "yaml" | "toml" | "ex" | "exs" | "jl" | "ps1" | "tcl" | "cmake" | "mk" | "env" => &["#>"],
        "css" => &["/*>"],
        _ => &["//>", "#>", "/*>", "<!-->"],
    }
}

/// A first line that was surely meant as a note, but is none in this kind of
/// file: how it was written, and how a note is written there.
pub fn misplaced(path: &Path, bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    let line = message_line(bytes);
    let used = ["//>", "#>"]
        .into_iter()
        .find(|opening| line.starts_with(opening.as_bytes()))?;
    let said = &line[used.len()..];
    let right = comment_styles(path);
    if right.is_empty()
        || right.contains(&used)
        || !said.first()?.is_ascii_whitespace()
        || said.trim_ascii().is_empty()
        || used == "//>" && scala(path) && said.trim_ascii_start().starts_with(b"using ")
    {
        return None;
    }
    Some((used, right_form(path)?))
}

/// Shared grammar for capture and the staged-content stripper added in M4.
/// A closing delimiter must end the permitted line; executable tails are not markers.
pub fn marker<'a>(path: &Path, bytes: &'a [u8]) -> Option<&'a str> {
    let line = std::str::from_utf8(message_line(bytes)).ok()?;
    for (opening, closing) in [("/*>", "*/"), ("<!-->", "-->")] {
        if let Some(rest) = line.strip_prefix(opening) {
            if !comment_style(path, opening) {
                return None;
            }
            let value = rest.trim_end().strip_suffix(closing)?.trim();
            return (!value.contains(closing)).then_some(value);
        }
    }
    let (opening, value) = if let Some(rest) = line.strip_prefix("--") {
        ("--", rest.trim_start().strip_prefix('>')?)
    } else {
        ["//>", "#>", ";>", "%>"]
            .iter()
            .find_map(|p| line.strip_prefix(p).map(|rest| (*p, rest)))?
    };
    let value = value.trim_start();
    let directive = opening == "//>" && scala(path) && value.starts_with("using ");
    (comment_style(path, opening) && !directive && !content(path, opening, value)).then_some(value)
}

pub fn label(path: &Path, current: &[u8], previous: &[u8]) -> (String, bool) {
    if message_line(current) != message_line(previous)
        && let line = String::from_utf8_lossy(message_line(current))
        && let Some(value) = marker(path, line.as_bytes())
        && !value.is_empty()
    {
        return (value.into(), false);
    }
    let old = String::from_utf8_lossy(previous);
    let new = String::from_utf8_lossy(current);
    // Only a label: an exact count of a huge change is not worth the wait.
    let diff = TextDiff::configure()
        .timeout(std::time::Duration::from_millis(100))
        .diff_lines(old.as_ref(), new.as_ref());
    let (mut added, mut removed) = (0, 0);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    (format!("+{added} -{removed}"), true)
}

/// Byte range of the complete permitted marker line, including its newline.
pub fn marker_range(path: &Path, bytes: &[u8]) -> Option<std::ops::Range<usize>> {
    let range = message_range(bytes);
    is_note(path, without_ending(&bytes[range.clone()])).then_some(range)
}

/// Without any text it is no note, just characters that look like one.
fn is_note(path: &Path, line: &[u8]) -> bool {
    // A note can be in an older text encoding. It is private all the same.
    let line = String::from_utf8_lossy(line);
    marker(path, line.as_bytes()).is_some_and(|text| !text.trim().is_empty())
}

/// Lines of other programs that only look like notes: output in R, the
/// separator of Drizzle's migrations, documentation in MATLAB.
fn content(path: &Path, opening: &str, text: &str) -> bool {
    let r = path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            ["r", "rmd", "qmd"]
                .iter()
                .any(|kind| value.eq_ignore_ascii_case(kind))
        });
    match opening {
        "#>" if r => text.strip_prefix('[').is_some_and(|rest| {
            rest.split_once(']')
                .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        }),
        "--" => text.trim_end() == "statement-breakpoint",
        "%>" => text.starts_with('@'),
        _ => false,
    }
}

/// Probably meant as a note, but not at the top, or in the wrong form.
fn suspicious(path: &Path, line: &[u8]) -> bool {
    let line = String::from_utf8_lossy(line);
    let line = line.trim_start();
    if let Some(rest) = line.strip_prefix("//>") {
        let rest = rest.trim_start();
        return !rest.is_empty() && !(scala(path) && rest.starts_with("using "));
    }
    let styles = comment_styles(path);
    let kind = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let form = ["/*>", "<!-->", "#>", ";>", "%>", "-->"]
        .into_iter()
        .find(|form| line.starts_with(form));
    let usual = match form {
        Some("/*>" | "<!-->") => true,
        // Shown output and prompts look like this in these.
        Some("#>") => {
            styles.contains(&"#>") && !matches!(&*kind, "r" | "rmd" | "qmd" | "rs" | "ts" | "js")
        }
        Some("-->") => matches!(&*kind, "sql" | "psql" | "mysql" | "pgsql" | "ddl"),
        Some(other) => styles.contains(&other),
        None => false,
    };
    usual
        && form.is_some_and(|form| {
            let rest = &line[form.len()..];
            rest.starts_with(char::is_whitespace)
                && rest.trim_start().starts_with(char::is_alphabetic)
                && !content(
                    path,
                    if form == "-->" { "--" } else { form },
                    rest.trim_start(),
                )
        })
}

const LONGEST: usize = 65_536;

/// All notes at the top of a file: the first one, and older ones below it, also
/// behind empty lines. `complete` is false when more follows after `bytes`.
pub fn notes(
    path: &Path,
    bytes: &[u8],
    complete: bool,
    before: &HashSet<Vec<u8>>,
) -> Result<Vec<std::ops::Range<usize>>> {
    let mut at = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
    let mut found = Vec::new();
    while at < bytes.len() {
        let end = line_end(&bytes[at..]).map(|i| at + i + 1);
        let whole = end.is_some() || complete;
        let range = at..end.unwrap_or(bytes.len());
        let line = without_ending(&bytes[range.clone()]);
        if !whole || range.len() > LONGEST {
            let possible = [
                b"//>".as_slice(),
                b"#>",
                b"--",
                b";>",
                b"%>",
                b"/*>",
                b"<!-->",
                b"#!",
            ]
            .iter()
            .any(|form| line.starts_with(form));
            ensure!(
                !possible,
                "message line exceeds 64 KiB; shorten it before committing"
            );
            break;
        }
        at = range.end;
        if script_start(line) {
            continue;
        }
        let below = !found.is_empty();
        // Below a note an indented one counts too. Only whole comment lines go.
        let text = if below { line.trim_ascii_start() } else { line };
        if is_note(path, text) {
            // What a version in Git already has is not private.
            if before.contains(line) {
                break;
            }
            found.push(range);
        } else if !(below
            && (line.trim_ascii().is_empty()
                || marker(path, String::from_utf8_lossy(line).as_bytes()).is_some()))
        {
            break;
        }
    }
    Ok(found)
}

/// The lines near the start of a version in Git.
pub fn first_lines(bytes: &[u8]) -> HashSet<Vec<u8>> {
    let bytes = &bytes[..bytes.len().min(LONGEST)];
    let mut at = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
    let mut lines = HashSet::new();
    while at < bytes.len() {
        let end = line_end(&bytes[at..]).map_or(bytes.len(), |i| at + i + 1);
        lines.insert(without_ending(&bytes[at..end]).to_vec());
        at = end;
    }
    lines
}

/// Lines near the start that look like notes and were not taken out, with
/// their numbers. At the top every note counts, below it only the usual forms.
pub fn leftovers(path: &Path, bytes: &[u8]) -> Vec<(usize, String)> {
    const LOOKED_AT: usize = 20;
    // Windows editors can write two bytes for each character.
    let wide = match bytes {
        [0xff, 0xfe, rest @ ..] => Some((rest, u16::from_le_bytes as fn([u8; 2]) -> u16)),
        [0xfe, 0xff, rest @ ..] => Some((rest, u16::from_be_bytes as fn([u8; 2]) -> u16)),
        _ => None,
    }
    .map(|(rest, unit)| {
        let units: Vec<_> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .take(8192)
            .map(|pair| unit(*pair))
            .collect();
        String::from_utf16_lossy(&units).into_bytes()
    });
    let bytes = wide.as_deref().unwrap_or(bytes);
    let message = message_range(bytes).start;
    let mut at = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
    let mut found = Vec::new();
    let mut top = true;
    for number in 1..=LOOKED_AT {
        if at >= bytes.len() {
            break;
        }
        let end = line_end(&bytes[at..]).map_or(bytes.len(), |i| at + i + 1);
        let line = without_ending(&bytes[at..end]);
        let text = line.trim_ascii();
        top &= text.is_empty()
            || script_start(line)
            || ["//>", "#>", "--", ";>", "%>", "/*>", "<!-->"]
                .iter()
                .any(|form| text.starts_with(form.as_bytes()));
        if suspicious(path, line)
            || top && is_note(path, text)
            || at == message
                && (is_note(path, line)
                    || misplaced(path, line).is_some()
                    || comment_styles(path).is_empty() && suspicious(Path::new("a.py"), line))
        {
            found.push((number, String::from_utf8_lossy(line).trim().to_owned()));
        }
        at = end;
    }
    found
}

/// How a note is written in this kind of file, if it can hold one.
pub fn right_form(path: &Path) -> Option<&'static str> {
    Some(match *comment_styles(path).first()? {
        "--" => "-->",
        "/*>" => "/*> ... */",
        "<!-->" => "<!--> ... -->",
        other => other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn permitted_lines_and_stale_messages() {
        for (prefix, file) in [
            ("//>", "file.ts"),
            ("#>", "file.py"),
            ("-->", "file.sql"),
            (";>", "file.ini"),
            ("%>", "file.tex"),
        ] {
            let text = format!("{prefix}   fix ü\r\nbody\n");
            assert_eq!(
                label(Path::new(file), text.as_bytes(), b"old"),
                ("fix ü".into(), false)
            );
            let changed = format!("{prefix}   fix ü\r\nchanged\n");
            assert!(label(Path::new(file), changed.as_bytes(), text.as_bytes()).1);
        }
        for first in ["#!/bin/sh", "<?php"] {
            assert_eq!(
                message_line(format!("{first}\r\n#> second\r\n#> third").as_bytes()),
                b"#> second"
            );
        }
        assert!(label(Path::new("file.json"), b"//> no", b"").1);
        assert_eq!(message_line(b""), b"");
        assert_eq!(message_line(b"#!/bin/sh"), b"");
        assert_eq!(message_line(b"normal\n//> ignored"), b"normal");
        assert_eq!(message_line(&vec![b'x'; 1_000_000]).len(), 1_000_000);
    }

    #[test]
    fn closed_markers_and_spaced_sql_preserve_message_boundaries() {
        for (path, line) in [
            ("file.css", "/*> fix ü */"),
            ("file.scss", "/*> fix ü */"),
            ("file.ts", "/*> fix ü */"),
            ("file.less", "/*> fix ü */"),
            ("file.html", "<!--> fix ü -->"),
            ("file.md", "<!--> fix ü -->"),
            ("file.vue", "<!--> fix ü -->"),
            ("file.svelte", "<!--> fix ü -->"),
            ("file.xml", "<!--> fix ü -->"),
            ("file.sql", "-- > fix ü"),
            ("file.sql", "--> fix ü"),
        ] {
            let bytes = format!("{line}\r\nbody\r\n");
            assert_eq!(marker(Path::new(path), bytes.as_bytes()), Some("fix ü"));
            assert_eq!(
                label(Path::new(path), bytes.as_bytes(), b"old"),
                ("fix ü".into(), false)
            );
            let next = format!("{line}\r\nchanged\r\n");
            assert!(label(Path::new(path), next.as_bytes(), bytes.as_bytes()).1);
            for first in ["#!/bin/sh", "<?php"] {
                let bytes = format!("{first}\r\n{line}\r\nthird\n");
                assert_eq!(marker(Path::new(path), bytes.as_bytes()), Some("fix ü"));
            }
        }
        for line in [
            "/*> missing",
            "<!--> missing",
            "/*> msg */ code()",
            "<!--> msg --> <code>",
            "/*> one */ two */",
        ] {
            assert_eq!(marker(Path::new("file.css"), line.as_bytes()), None);
        }
        assert_eq!(marker(Path::new("file.css"), b"/*> */"), Some(""));
        assert!(label(Path::new("file.css"), b"/*> */", b"old").1);
        assert_eq!(marker(Path::new("file.JSON"), b"/*> no */"), None);
        assert_eq!(
            marker(Path::new("file.html"), b"ordinary\n<!--> ignored -->"),
            None
        );
    }

    #[test]
    fn real_code_that_looks_like_a_note_stays() {
        for (path, text) in [
            ("p.scala", "//> using scala 3.3.1\nobject A\n"),
            ("doc.hs", "-- > import Foo\n"),
            ("error.txt", "--> src/main.rs:3\n"),
            ("list.ts", "--> x\n"),
            ("page.erb", "%> text\n"),
            ("a.java", "//> using dep x\n"),
            ("a.ts", "//>\ncode\n"),
            ("quote.md", "#> text\n"),
        ] {
            assert_eq!(
                marker_range(Path::new(path), text.as_bytes()),
                None,
                "{path}"
            );
        }
        assert!(marker(Path::new("a.ts"), b"//> using the old key").is_some());
        for (path, text) in [
            ("out.R", "#> [1] 3"),
            ("a.sql", "--> statement-breakpoint"),
            ("a.m", "%> @file a.m"),
        ] {
            assert_eq!(marker(Path::new(path), text.as_bytes()), None, "{path}");
        }
        let text = "\u{feff}//> note\ncode\n".as_bytes();
        assert_eq!(marker_range(Path::new("a.ts"), text), Some(3..12));
    }

    proptest! {
        #[test]
        fn parser_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..10000)) {
            let _ = message_line(&bytes);
            let _ = marker(Path::new("file.css"), &bytes);
            let _ = marker(Path::new("file.html"), &bytes);
        }
        #[test]
        fn all_marker_forms_read_only_permitted_lines(message in "[a-zA-Z0-9 ü]{0,200}", tail in ".*") {
            for (opening,closing) in [("//>",""),("#>",""),("-->",""),("-- >",""),(";>",""),("%>",""),("/*>","*/"),("<!-->","-->")] {
                let line = format!("{opening} {message} {closing}");
                let one = format!("{line}\r\n{tail}");
                let two = format!("#!/bin/sh\r\n{line}\r\n{tail}");
                prop_assert_eq!(marker(Path::new("file.txt"),one.as_bytes()),marker(Path::new("file.txt"),line.as_bytes()));
                prop_assert_eq!(marker(Path::new("file.txt"),two.as_bytes()),marker(Path::new("file.txt"),line.as_bytes()));
            }
        }
        #[test]
        fn later_lines_cannot_supply_messages(first in "[^\r\n]{0,300}", tail in ".*") {
            prop_assume!(!first.starts_with(['#', '\u{feff}']) && first != "<?php");
            let bytes = format!("{first}\n{tail}");
            prop_assert_eq!(message_line(bytes.as_bytes()), first.as_bytes());
        }
    }
}
