use crate::guard::{Folder, Node};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_RECEIPT: u64 = 1024 * 1024;

fn backup(path: &Path) -> Result<Folder> {
    ensure!(path.is_absolute(), "Choose a local backup folder.");
    let root = Folder::open(path)?;
    let id = root
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("Rusty Fork backup "))
        .context("Choose a Rusty Fork backup folder.")?;
    Uuid::parse_str(id).context("Invalid backup folder name.")?;
    Ok(root)
}

pub fn receipt(path: &Path) -> Result<Value> {
    let root = backup(path)?;
    let review = Node::open(&root.path.join("Review.txt"), false)?;
    ensure!(!review.directory, "The backup has no review receipt.");
    let mut bytes = vec![];
    review.file.take(MAX_RECEIPT + 1).read_to_end(&mut bytes)?;
    let truncated = bytes.len() > MAX_RECEIPT as usize;
    bytes.truncate(MAX_RECEIPT as usize);
    let text = String::from_utf8_lossy(&bytes);
    ensure!(
        text.starts_with("Rusty Fork  ·  "),
        "Not a recognized Fork review receipt."
    );
    Ok(json!({"path":root.path,"text":text,"truncated":truncated}))
}

pub fn section(path: &Path, section: &str) -> Result<PathBuf> {
    let root = backup(path)?;
    match section {
        "" => Ok(root.path),
        "previous" | "folders" | "staged" => {
            let child = Folder::open(&root.path.join(section))?;
            ensure!(child.inside(&root), "The backup path changed.");
            Ok(child.path)
        }
        _ => bail!("Choose one of the backup locations."),
    }
}
