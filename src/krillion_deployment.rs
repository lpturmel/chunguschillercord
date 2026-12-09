//! Supported topology: one selected Fly machine, one Krillion process on its DB volume.
//! No remote lease, extra credentials, standby startup delay, or active-active claim.
use crate::error::{Error, Result};
use std::{
    fs::{File, OpenOptions},
    path::Path,
    sync::Arc,
};
fn selected(expected: &str, actual: Option<&str>) -> bool {
    actual == Some(expected)
}
fn lock(path: &Path) -> std::io::Result<Option<Arc<File>>> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Arc::new(file))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}
pub(crate) fn guard() -> Result<Option<Arc<File>>> {
    if !crate::krillion::configured()? {
        return Ok(None);
    }
    let expected = std::env::var("KRILLION_ALLOWED_MACHINE_ID").map_err(|_| {
        Error::Config(
            "Set KRILLION_ALLOWED_MACHINE_ID to the existing single Fly machine ID".into(),
        )
    })?;
    if expected.is_empty()
        || expected.len() > 64
        || !expected.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(Error::Config("Invalid KRILLION_ALLOWED_MACHINE_ID".into()));
    }
    let actual = std::env::var("FLY_MACHINE_ID").ok();
    if !selected(&expected, actual.as_deref()) {
        tracing::warn!(
            "Krillion disabled here: this is not the selected Fly machine; other bot services continue"
        );
        return Ok(None);
    }
    let db = std::env::var("CHUNGUSCHILLERCORD_DATABASE_PATH")
        .unwrap_or_else(|_| "/tmp/chunguschillercord.db".into());
    let path = Path::new(&db).with_extension("krillion-writer.lock");
    match lock(&path) {
        Ok(Some(file)) => Ok(Some(file)),
        _ => {
            tracing::warn!(
                "Krillion disabled here: volume writer lock unavailable; other bot services continue"
            );
            Ok(None)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_selected_machine_runs_game_and_local_normal_bot_is_excluded() {
        assert!(selected("existing", Some("existing")));
        assert!(!selected("existing", None));
        assert!(!selected("existing", Some("another")));
    }
    #[test]
    fn volume_lock_excludes_duplicate_process_handle_and_releases_on_drop() {
        let path =
            std::env::temp_dir().join(format!("krillion-writer-lock-{}.lock", std::process::id()));
        let first = lock(&path).unwrap().unwrap();
        assert!(lock(&path).unwrap().is_none());
        drop(first);
        let next = lock(&path).unwrap().unwrap();
        drop(next);
        let _ = std::fs::remove_file(path);
    }
}
