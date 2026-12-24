//! Files that survive a crash.

use std::fs::File;
use std::path::Path;

/// Writes a file so that a crash leaves either the old or the new one.
pub fn replace(folder: &Path, name: &str, content: &[u8]) -> std::io::Result<()> {
    let partial = folder.join(format!("{name}.partial"));
    std::fs::write(&partial, content)?;
    File::open(&partial)?.sync_all()?;
    std::fs::rename(&partial, folder.join(name))?;
    File::open(folder)?.sync_all()
}

pub const PLAIN: &str =
    "Names may use up to 80 letters, digits, spaces, dots, dashes and underscores.";

/// Whether people may call a file this. Names only, never paths.
pub fn is_plain(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || " -_.".contains(c);
    (1..=80).contains(&name.len()) && !name.starts_with('.') && name.chars().all(plain)
}
