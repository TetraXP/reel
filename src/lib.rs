use serde::Serialize;
use std::path::PathBuf;

pub mod archive;
pub mod preview;
pub mod store;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub hash: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Release {
    pub id: i64,
    pub site: String,
    pub label: String,
    pub created: i64,
    pub hash: String,
    pub files: u64,
    pub bytes: u64,
    pub pinned: bool,
    pub live: bool,
}

#[derive(Debug, Serialize)]
pub struct State {
    pub releases: Vec<Release>,
    pub stored: u64,
    pub logical: u64,
    pub budget: u64,
}

pub fn blob(root: &std::path::Path, hash: &str) -> PathBuf {
    root.join("objects").join(&hash[..2]).join(hash)
}

pub fn valid_site(site: &str) -> bool {
    !site.is_empty()
        && site.len() <= 80
        && site.as_bytes()[0].is_ascii_alphanumeric()
        && site
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
