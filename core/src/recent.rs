//! Recently opened projects and videos: `$XDG_STATE_HOME/hasami/recent.json`, newest first.

use std::path::{Path, PathBuf};

const MAX: usize = 12;

pub fn path() -> PathBuf {
    crate::paths::state_dir().join("recent.json")
}

pub fn load_from(file: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(file).ok().and_then(|s| serde_json::from_str::<Vec<PathBuf>>(&s).ok()).unwrap_or_default()
}

/// The list, without files that are gone.
pub fn load() -> Vec<PathBuf> {
    load_from(&path()).into_iter().filter(|p| p.exists()).collect()
}

/// `list` with `item` moved (or added) to the front, capped.
pub fn pushed(mut list: Vec<PathBuf>, item: &Path) -> Vec<PathBuf> {
    list.retain(|p| p != item);
    list.insert(0, item.to_path_buf());
    list.truncate(MAX);
    list
}

/// Notes `item` as just opened. Errors are not interesting: the list is a convenience.
pub fn push(item: &Path) {
    let file = path();
    let list = pushed(load_from(&file), item);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let _ = std::fs::write(file, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_no_duplicates_capped() {
        let mut l = Vec::new();
        for i in 0..20 {
            l = pushed(l, Path::new(&format!("/v/{i}.mp4")));
        }
        assert_eq!(l.len(), MAX);
        assert_eq!(l[0], PathBuf::from("/v/19.mp4"));
        let l = pushed(l, Path::new("/v/15.mp4"));
        assert_eq!((l.len(), l[0].clone(), l[1].clone()), (MAX, PathBuf::from("/v/15.mp4"), PathBuf::from("/v/19.mp4")));
        assert_eq!(l.iter().filter(|p| p.ends_with("15.mp4")).count(), 1);
    }
}
