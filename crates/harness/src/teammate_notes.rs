//! Explicit user edits to a closed teammate's local notes, never provider history.
use std::path::Path;

#[cfg(target_os = "macos")]
fn swap(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both strings are NUL-terminated and live through this synchronous call.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "macos"))]
fn swap(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other(
        "Atomic memory replacement requires macOS",
    ))
}

/// Rebuild rather than editing fixed-width records or retaining stale compressed
/// summaries. The engine holds the run gate until the replacement commits.
pub fn revise_bot_note(
    dir: &Path,
    expected: &str,
    replacement: Option<&str>,
) -> Result<(), String> {
    use keel_optmem::OptMemStore;
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("Missing memory directory".into());
    }
    let store = OptMemStore::open_existing(dir, Default::default()).map_err(|e| e.to_string())?;
    let end = store.log_len().map_err(|e| e.to_string())?;
    let mut entries = store.log_slice(0, end).map_err(|e| e.to_string())?;
    let index = entries
        .iter()
        .position(|e| e.format_line() == expected)
        .ok_or("Notes changed. Reopen teammate info.")?;
    if let Some(text) = replacement {
        if text.trim().is_empty() || text.contains(['\r', '\n']) {
            return Err("Write a single, nonempty line.".into());
        }
        entries[index].text = text.trim().to_owned();
    } else {
        entries.remove(index);
    }
    let temp = dir.with_file_name(format!("notes-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&temp).map_err(|e| e.to_string())?;
    let result = (|| {
        let config = dir.join("config");
        if config.try_exists().map_err(|e| e.to_string())? {
            if !config.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err("Invalid memory configuration".into());
            }
            std::fs::copy(config, temp.join("config")).map_err(|e| e.to_string())?;
        }
        let fresh =
            OptMemStore::open_or_init(&temp, store.config().clone()).map_err(|e| e.to_string())?;
        let rows = entries
            .iter()
            .map(|e| (e.date.as_str(), e.text.as_str()))
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            fresh.import_entries(&rows).map_err(|e| e.to_string())?;
        }
        if store.log_len().map_err(|e| e.to_string())? != end {
            return Err("Memory changed during editing. Reopen teammate info.".to_string());
        }
        swap(dir, &temp).map_err(|e| e.to_string())
    })();
    let cleanup = std::fs::remove_dir_all(&temp);
    result?;
    cleanup.map_err(|_| "Notes changed, but the old local copy could not be removed.".to_string())
}
