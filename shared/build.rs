use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn emit_git_rerun_hints(repo_dir: &Path) {
    let Some(git_dir_str) = git(repo_dir, &["rev-parse", "--git-dir"]) else {
        return;
    };
    let git_dir = {
        let p = PathBuf::from(&git_dir_str);
        if p.is_absolute() {
            p
        } else {
            repo_dir.join(p)
        }
    };

    let head = git_dir.join("HEAD");
    if head.exists() {
        println!("cargo:rerun-if-changed={}", head.display());
        if let Ok(contents) = std::fs::read_to_string(&head) {
            if let Some(ref_path) = contents.trim().strip_prefix("ref: ") {
                let target = git_dir.join(ref_path.trim());
                if target.exists() {
                    println!("cargo:rerun-if-changed={}", target.display());
                }
            }
        }
    }
    let packed = git_dir.join("packed-refs");
    if packed.exists() {
        println!("cargo:rerun-if-changed={}", packed.display());
    }
    let index = git_dir.join("index");
    if index.exists() {
        println!("cargo:rerun-if-changed={}", index.display());
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let repo_dir = manifest_dir.parent().unwrap_or(&manifest_dir);

    emit_git_rerun_hints(repo_dir);

    let short_hash =
        git(repo_dir, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let full_hash = git(repo_dir, &["rev-parse", "HEAD"]).unwrap_or_else(|| short_hash.clone());
    let dirty = Command::new("git")
        .args(["diff-index", "--quiet", "HEAD", "--"])
        .current_dir(repo_dir)
        .status()
        .is_ok_and(|s| !s.success());

    let display_hash = if dirty && short_hash != "unknown" {
        format!("{short_hash}-dirty")
    } else {
        short_hash
    };
    let display_full = if dirty && full_hash != "unknown" {
        format!("{full_hash}-dirty")
    } else {
        full_hash
    };

    println!("cargo:rustc-env=STARPRESS_GIT_HASH={display_hash}");
    println!("cargo:rustc-env=STARPRESS_GIT_FULL={display_full}");
}
