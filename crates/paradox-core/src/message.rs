use similar::{ChangeTag, TextDiff};
use std::path::Path;

/// Where the first line ends. In very old Mac files a carriage return alone
/// ends a line.
fn line_end(bytes: &[u8]) -> Option<usize> {
    let at = bytes.iter().position(|b| matches!(b, b'\n' | b'\r'))?;
    Some(at + usize::from(bytes[at..].starts_with(b"\r\n")))
}

const BOM: &[u8] = b"\xef\xbb\xbf";

/// Return only the permitted message line. A normal file never reads line two.
pub fn message_line(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_prefix(BOM).unwrap_or(bytes);
    let end = line_end(bytes).unwrap_or(bytes.len());
    let first = bytes[..end].strip_suffix(b"\r").unwrap_or(&bytes[..end]);
    if first.starts_with(b"#!") || first == b"<?php" {
        let rest = bytes.get(end + 1..).unwrap_or_default();
        let end = line_end(rest).unwrap_or(rest.len());
        rest[..end].strip_suffix(b"\r").unwrap_or(&rest[..end])
    } else {
        first
    }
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
        || used == "//>" && said.trim_ascii_start().starts_with(b"using ")
    {
        return None;
    }
    let right = match right[0] {
        "--" => "-->",
        "/*>" => "/*> ... */",
        "<!-->" => "<!--> ... -->",
        other => other,
    };
    Some((used, right))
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
    // Scala's build tool reads `//> using ...` as real instructions.
    let directive = opening == "//>" && value.starts_with("using ");
    (comment_style(path, opening) && !directive).then_some(value)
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
    // Without any text it is no note, just characters that look like one.
    // A note can be in an older text encoding. It is private all the same.
    let line = String::from_utf8_lossy(message_line(bytes));
    if marker(path, line.as_bytes())?.trim().is_empty() {
        return None;
    }
    let bom = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
    let first_end = line_end(bytes).map_or(bytes.len(), |i| i + 1);
    let first = bytes[bom..first_end]
        .strip_suffix(b"\n")
        .unwrap_or(&bytes[bom..first_end]);
    let first = first.strip_suffix(b"\r").unwrap_or(first);
    let start = if first.starts_with(b"#!") || first == b"<?php" {
        first_end
    } else {
        bom
    };
    let end = line_end(&bytes[start..]).map_or(bytes.len(), |i| start + i + 1);
    Some(start..end)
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
            ("a.ts", "//>\ncode\n"),
            ("quote.md", "#> text\n"),
        ] {
            assert_eq!(
                marker_range(Path::new(path), text.as_bytes()),
                None,
                "{path}"
            );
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
