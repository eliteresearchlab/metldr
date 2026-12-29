//! Safe relative names for project files and ZIP entries.
//! Paths are relative forward-slash file paths; folders are implicit in their parts.
use unicode_normalization::UnicodeNormalization;

fn reserved(component: &str) -> bool {
    let base = component.split_once('.').map_or(component, |(base, _)| base);
    let upper = base.trim_end_matches(' ').to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"].contains(&upper.as_str()) {
        return true;
    }
    let Some(rest) = upper.strip_prefix("COM").or_else(|| upper.strip_prefix("LPT")) else {
        return false;
    };
    matches!(rest, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
}

/// Compare normalized names without changing the names written to the archive.
pub(crate) fn validate_paths<I, S>(paths: I) -> Result<(), &'static str>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let paths = paths.into_iter();
    let mut files = Vec::with_capacity(paths.size_hint().0);
    for path in paths {
        let path = path.as_ref();
        if path.len() > u16::MAX as usize { return Err("This file path is too long for a ZIP."); }
        if path.is_empty()
            || path.starts_with('/')
            || path.starts_with('\\')
            || path.as_bytes().get(1) == Some(&b':')
        {
            return Err("Use a relative file path.");
        }
        if path.contains('\\') {
            return Err("Use forward slashes in file paths.");
        }
        for component in path.split('/') {
            if component.len() > 255 { return Err("Shorten the file or folder name."); }
            if component.is_empty() || component == "." || component == ".." {
                return Err("Use a relative file path without empty or dot folders.");
            }
            if component.chars().any(char::is_control) {
                return Err("Remove control characters from the file path.");
            }
            if component.ends_with(' ') || component.ends_with('.') {
                return Err("A file or folder name cannot end with a dot or space.");
            }
            if component.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')) {
                return Err("A file or folder name has a character another system rejects.");
            }
            if reserved(component) {
                return Err("A file or folder name is reserved on another system.");
            }
        }
        let name = if path.is_ascii() {
            path.to_ascii_uppercase()
        } else {
            let folded = path.nfc().flat_map(char::to_lowercase).flat_map(char::to_uppercase);
            folded.nfc().collect()
        };
        files.push(name);
    }
    // Sort by component so a file precedes its descendants even when e.g. "a.txt" exists.
    files.sort_unstable_by(|a, b| a.split('/').cmp(b.split('/')));
    for pair in files.windows(2) {
        if pair[1].strip_prefix(&pair[0]).is_some_and(|s| s.is_empty() || s.starts_with('/')) {
            return Err("Two files or folders have conflicting names.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_safe_paths_and_rejects_unsafe_or_colliding_ones() {
        assert!(validate_paths(["notes/Readme.md", "notes/a.txt", "😀/file.txt"]).is_ok());
        assert!(validate_paths(["a", "a.txt", "a/b"]).is_err());
        assert!(validate_paths(["é.md", "E\u{301}.md"]).is_err());
        assert!(validate_paths(["straße.txt", "STRASSE.TXT"]).is_err());
        for bad in [
            "", "/a", "../a", "a/../b", "a//b", "a/", "a\\b", "C:/a", "CON", "notes/aux.txt",
            "COM¹", "lpt².txt", "COM³.txt", "a\u{0}b", "a/b.", "a/b ", "a:b",
        ] {
            assert!(validate_paths([bad]).is_err(), "{bad:?}");
        }
        for bad in [["Foo/a", "foo/A"], ["a", "a/b"], ["a/b", "a"], ["a", "A"]] {
            assert!(validate_paths(bad).is_err());
        }
    }
}
