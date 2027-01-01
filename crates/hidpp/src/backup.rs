//! Safety copies of a profile taken before it is overwritten.

use std::path::PathBuf;

/// Directory holding the safety copies (`$XDG_STATE_HOME/gctl`).
pub fn state_dir() -> Option<PathBuf> {
    // The library's own tests drive simulated mice; they must not leave
    // files in, or overwrite, the user's real safety copies.
    if cfg!(test) {
        return None;
    }
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("gctl"))
}

/// Save `raw` under `name` in the state directory, replacing any earlier
/// file of that name. Failure is not an error: this is a convenience copy.
pub fn save_named_copy(name: &str, raw: &[u8]) -> Option<PathBuf> {
    let dir = state_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(name);
    std::fs::write(&path, raw).ok()?;
    Some(path)
}

/// Keep a copy of the profile about to be replaced. The very first copy is
/// kept forever as `original-profile.bin`; `previous-profile.bin` is
/// replaced each time. Returns the path of the latter.
pub fn save_safety_copy(raw: &[u8]) -> Option<PathBuf> {
    let dir = state_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let original = dir.join("original-profile.bin");
    if !original.exists() {
        std::fs::write(&original, raw).ok()?;
    }
    let previous = dir.join("previous-profile.bin");
    std::fs::write(&previous, raw).ok()?;
    Some(previous)
}
