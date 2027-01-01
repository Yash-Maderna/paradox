//! Passwords inside remote addresses stay out of everything Paradox shows or
//! logs itself. The stored address, and the output of passed-on Git commands,
//! are never changed.
use serde::{Serialize, Serializer};

const HIDDEN: &str = "\u{2022}\u{2022}\u{2022}";

/// `https://name:password@host` becomes `https://•••@host`. On the web a name
/// alone is often an access key too; over SSH it is only a name and stays.
pub fn hide_passwords(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        shown.push_str(before);
        let scheme = before[..at]
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c)))
            .next()
            .unwrap_or_default();
        let end = after
            .find(|c: char| c.is_whitespace() || "/?#".contains(c))
            .unwrap_or(after.len());
        rest = after;
        if scheme.is_empty() {
            continue;
        }
        if let Some(host) = after[..end].rfind('@') {
            let person = &after[..host];
            if scheme.to_ascii_lowercase().contains("ssh") {
                let name = person.split(':').next().unwrap_or_default();
                shown.push_str(name);
                if name.len() < person.len() {
                    shown.push(':');
                    shown.push_str(HIDDEN);
                }
            } else {
                shown.push_str(HIDDEN);
            }
            rest = &after[host..];
        }
    }
    shown.push_str(rest);
    shown
}

pub(crate) fn one<S: Serializer>(text: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&hide_passwords(text))
}

pub(crate) fn many<S: Serializer>(texts: &[String], serializer: S) -> Result<S::Ok, S::Error> {
    texts
        .iter()
        .map(|text| hide_passwords(text))
        .collect::<Vec<_>>()
        .serialize(serializer)
}

#[cfg(test)]
mod tests {
    use super::hide_passwords;

    #[test]
    fn only_passwords_in_addresses_are_hidden() {
        for (text, shown) in [
            (
                "fatal: 'https://sam:example-password@example.com/shop.git' failed",
                "fatal: 'https://•••@example.com/shop.git' failed",
            ),
            (
                "https://example-key@example.com/a",
                "https://•••@example.com/a",
            ),
            (
                "https://sam:p@ss@example.com/a",
                "https://•••@example.com/a",
            ),
            (
                "'https://sam:pa'ss@example.com/a'",
                "'https://•••@example.com/a'",
            ),
            ("ssh://git@example.com/a", "ssh://git@example.com/a"),
            (
                "ssh://sam:word@example.com/a",
                "ssh://sam:•••@example.com/a",
            ),
            (
                "http://a:b@one/x http://c:d@two/y",
                "http://•••@one/x http://•••@two/y",
            ),
            ("https://example.com/@sam", "https://example.com/@sam"),
            ("git@example.com:shop.git", "git@example.com:shop.git"),
            ("plain :// text @ é", "plain :// text @ é"),
            ("", ""),
        ] {
            assert_eq!(hide_passwords(text), shown);
        }
    }
}
