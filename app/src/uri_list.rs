//! `text/uri-list` and what file managers and browsers put in its place: a pasted or dropped
//! list of files and links, and the answer of the Linux file dialog (`pick`).

use std::path::PathBuf;

/// What a `text/uri-list` holds: local files (percent-decoded) and other links (https…).
/// Comment lines (`#`) and blank lines are skipped.
pub fn parse_uri_list(text: &str) -> (Vec<PathBuf>, Vec<String>) {
    let mut files = Vec::new();
    let mut links = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(rest) = line.strip_prefix("file://") {
            // `file:///a/b` or `file://localhost/a/b`; another host is not a local file.
            let path = if rest.starts_with('/') {
                rest
            } else if let Some(p) = rest.strip_prefix("localhost") {
                p
            } else {
                continue;
            };
            if let Some(p) = percent_decode(path) {
                files.push(PathBuf::from(p));
            }
        } else if line.starts_with('/') {
            // Some apps put bare paths in their text drops.
            files.push(PathBuf::from(line));
        } else if line.contains("://") {
            links.push(line.to_string());
        }
    }
    (files, links)
}

/// `%20` → space. `None` for a bad escape or bytes that are not a path on this system.
fn percent_decode(s: &str) -> Option<std::ffi::OsString> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(std::ffi::OsString::from_vec(out))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(out).ok().map(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_lists_become_files_and_links() {
        let text = "# from Dolphin\r\nfile:///tmp/My%20Videos/a%C3%A9.mp4\r\nfile://localhost/tmp/b.mkv\r\nfile://otherhost/c.mp4\r\n\r\nhttps://example.com/v/1\r\n/tmp/plain path.webm\n";
        let (files, links) = parse_uri_list(text);
        assert_eq!(files, vec![PathBuf::from("/tmp/My Videos/aé.mp4"), PathBuf::from("/tmp/b.mkv"), PathBuf::from("/tmp/plain path.webm")]);
        assert_eq!(links, vec!["https://example.com/v/1".to_string()]);
        // A broken escape is left out, not guessed.
        assert!(parse_uri_list("file:///tmp/a%2").0.is_empty());
    }
}
