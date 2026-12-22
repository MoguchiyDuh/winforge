use std::fs;
use std::path::{Path, PathBuf};

pub fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map_or_else(
        || path.as_os_str().to_os_string(),
        std::ffi::OsStr::to_os_string,
    );
    name.push(".tmp");
    return path.with_file_name(name);
}

pub fn save_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            format!(
                "cannot create journal directory {}: {err}",
                parent.display()
            )
        })?;
    }
    let temp = temp_path(path);
    fs::write(&temp, bytes)
        .map_err(|err| format!("cannot write journal {}: {err}", temp.display()))?;
    fs::rename(&temp, path)
        .map_err(|err| format!("cannot replace journal {}: {err}", path.display()))?;
    return Ok(());
}
