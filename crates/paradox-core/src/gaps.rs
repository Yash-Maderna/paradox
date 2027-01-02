//! What is left out of the copies, in words. Nobody should find out too late.
use crate::{repo::Repo, store::LoopStore};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;

const INNER: &str = "files inside another project; run Paradox in there";

fn names(paths: &BTreeSet<String>) -> String {
    const SHOWN: usize = 3;
    let mut text = paths
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if paths.len() > SHOWN {
        text += &format!(" and {} more", paths.len() - SHOWN);
    }
    text
}

impl LoopStore {
    /// Changed files that get no copy, one line for each reason. `left` are the
    /// files a scan passed over; without it the whole project is looked at.
    pub fn gaps(&self, left: Option<&[String]>) -> Result<Vec<String>> {
        let mut odd = 0;
        let paths: BTreeSet<String> = match left {
            Some([]) => return Ok(Vec::new()),
            Some(left) => {
                let dirty = self.repo.dirty()?;
                left.iter()
                    .filter(|path| dirty.contains(*path) || self.repo.root.join(path).is_dir())
                    .cloned()
                    .collect()
            }
            None => {
                let (inner, unreadable) = self.repo.inner_projects()?;
                odd = unreadable;
                self.repo.dirty()?.into_iter().chain(inner).collect()
            }
        };
        let mut groups = BTreeMap::<String, BTreeSet<String>>::new();
        for path in paths {
            if let Some(reason) = self.left_out_because(&path) {
                groups.entry(reason).or_default().insert(path);
            }
        }
        let mut lines: Vec<_> = groups
            .iter()
            .map(|(reason, paths)| format!("not saved, {reason}: {}", names(paths)))
            .collect();
        if odd > 0 {
            lines.push(format!(
                "not saved, {odd} files whose names are not valid UTF-8"
            ));
        }
        Ok(lines)
    }

    fn left_out_because(&self, path: &str) -> Option<String> {
        let full = self.repo.root.join(path);
        let meta = fs::symlink_metadata(&full).ok()?;
        if meta.is_dir() {
            let inner = full.join(".git").exists()
                && !Repo::discover(&["-C".into(), full.into_os_string()])
                    .is_ok_and(|repo| repo.store.join("index.sqlite3").exists());
            return inner.then(|| INNER.to_owned());
        }
        if self.denied(path) {
            return Some("names that look like they hold passwords or keys".into());
        }
        match self.repo.regular_file(path) {
            Ok(None) => Some("links, or files behind a link".into()),
            Ok(Some(meta)) if meta.len() > self.config.size_limit_bytes => Some(format!(
                "larger than {} KB",
                self.config.size_limit_bytes / 1024
            )),
            Ok(Some(_)) => {
                let mut start = Vec::new();
                match File::open(&full).and_then(|file| file.take(8192).read_to_end(&mut start)) {
                    Ok(_) => start.contains(&0).then(|| "not text".into()),
                    Err(error) => Some(error.to_string()),
                }
            }
            Err(error) => Some(format!("{error:#}")),
        }
    }
}
