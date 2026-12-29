//! Embeds the build revision (Git commit SHA) without shelling out or needing network access.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=OPRY_BUILD_REV");
    if let Ok(explicit) = env::var("OPRY_BUILD_REV") {
        let rev = explicit.trim();
        if !rev.is_empty() {
            println!("cargo:rustc-env=OPRY_BUILD_REV={rev}");
            return;
        }
    }
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_owned()));
    let rev = read_git_revision(&manifest_dir).unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=OPRY_BUILD_REV={rev}");
}

fn read_git_revision(root: &Path) -> Option<String> {
    let git_dir = resolve_git_dir(&root.join(".git"))?;
    let head_path = git_dir.join("HEAD");
    println!("cargo:rerun-if-changed={}", head_path.display());
    let head = fs::read_to_string(&head_path).ok()?;
    let head = head.trim();
    let sha = if let Some(rel_ref) = head.strip_prefix("ref:") {
        let rel_ref = rel_ref.trim();
        let ref_path = resolve_ref_path(&git_dir, rel_ref);
        if let Some(path) = &ref_path {
            println!("cargo:rerun-if-changed={}", path.display());
            fs::read_to_string(path).ok()?.trim().to_owned()
        } else {
            read_packed_ref(&git_dir, rel_ref)?
        }
    } else {
        head.to_owned()
    };
    short_hex(&sha)
}

fn resolve_git_dir(dot_git: &Path) -> Option<PathBuf> {
    if dot_git.is_dir() {
        return Some(dot_git.to_path_buf());
    }
    let text = fs::read_to_string(dot_git).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    let path = PathBuf::from(target);
    Some(if path.is_absolute() { path } else { dot_git.parent()?.join(path) })
}

fn resolve_ref_path(git_dir: &Path, rel_ref: &str) -> Option<PathBuf> {
    let direct = git_dir.join(rel_ref);
    if direct.is_file() {
        return Some(direct);
    }
    let commondir = fs::read_to_string(git_dir.join("commondir")).ok()?;
    let common = git_dir.join(commondir.trim()).join(rel_ref);
    common.is_file().then_some(common)
}

fn read_packed_ref(git_dir: &Path, rel_ref: &str) -> Option<String> {
    let mut candidates = vec![git_dir.join("packed-refs")];
    if let Ok(commondir) = fs::read_to_string(git_dir.join("commondir")) {
        candidates.push(git_dir.join(commondir.trim()).join("packed-refs"));
    }
    for path in candidates {
        if let Ok(contents) = fs::read_to_string(&path) {
            println!("cargo:rerun-if-changed={}", path.display());
            for line in contents.lines() {
                if line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                if let Some((sha, name)) = line.split_once(' ')
                    && name.trim() == rel_ref
                {
                    return Some(sha.trim().to_owned());
                }
            }
        }
    }
    None
}

fn short_hex(raw: &str) -> Option<String> {
    if raw.len() >= 7 && raw.bytes().all(|b| b.is_ascii_hexdigit()) { Some(raw.chars().take(12).collect()) } else { None }
}
