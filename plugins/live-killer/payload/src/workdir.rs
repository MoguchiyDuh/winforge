use std::path::{Path, PathBuf};

pub struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    pub fn create() -> Result<Self, String> {
        let base = match std::env::var("SystemRoot") {
            Ok(root) => PathBuf::from(root).join("Temp"),
            Err(_) => std::env::temp_dir(),
        };
        let path = base.join(format!("winforge-live-killer-{}", std::process::id()));
        if path.exists() {
            let _ = std::fs::remove_dir_all(&path);
        }
        std::fs::create_dir_all(&path)
            .map_err(|err| format!("create work dir {} failed: {err}", path.display()))?;
        return Ok(Self { path });
    }

    pub fn path(&self) -> &Path {
        return &self.path;
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
