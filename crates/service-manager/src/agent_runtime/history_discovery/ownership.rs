//! A writer-locked rollout stays readable but is not a restore source.
use super::*;

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id == id.trim()
        && id.chars().count() <= 200
        && !id.contains(['/', '\\'])
        && !id.chars().any(char::is_control)
}

pub(super) fn live_writer(file: &fs::File) -> Option<bool> {
    #[cfg(unix)]
    match file.try_lock_shared() {
        Ok(()) => Some(false),
        Err(fs::TryLockError::WouldBlock) => Some(true),
        Err(fs::TryLockError::Error(_)) => None,
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        None
    }
}

pub(super) fn open_regular(path: &Path) -> Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    ensure!(file.metadata()?.is_file(), "rollout is not a regular file");
    Ok(file)
}

impl RolloutHistoryEntry {
    pub(super) fn require_inactive(&self) -> Result<()> {
        match self.live {
            Some(false) => Ok(()),
            Some(true) => bail!("rollout has a live owner. Focus the running Agent instead"),
            None => bail!("cannot establish rollout ownership"),
        }
    }
}

pub(super) fn read_rollout_id_header(path: &Path) -> Option<String> {
    let file = open_regular(path).ok()?;
    let mut reader = BufReader::new(file);
    for _ in 0..8 {
        let Ok(Some(bytes)) = read_bounded_line(&mut reader, MAX_SCAN_LINE_BYTES) else {
            break;
        };
        let Ok(line) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if let Ok(RolloutItem::AgentMachineMeta(meta)) =
            serde_json::from_str::<RolloutItem>(line.trim())
        {
            return Some(meta.rollout_id);
        }
    }
    path.file_stem().map(|s| s.to_string_lossy().to_string())
}

/// Hold the recorder's read lock through startup, including Machine replay.
pub(crate) fn lock_session_source(path: &Path, id: &str) -> Result<fs::File> {
    let file = open_regular(path)?;
    ensure!(
        live_writer(&file) == Some(false),
        "source already active or unavailable"
    );
    ensure!(
        read_rollout_id_header(path).as_deref() == Some(id),
        "source changed"
    );
    Ok(file)
}

// Scoped recordings outlive eviction from the bounded shared Root index.
// A directory name by itself is never evidence of project membership.
pub(crate) fn record_session_scope(path: &Path, fingerprint: &str) -> Result<()> {
    let dir = path.parent().context("missing session directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut tmp, fingerprint.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path.with_extension("scope"))?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) fn session_scope(path: &Path) -> Option<String> {
    let dir = path.parent()?;
    if dir.parent()?.file_name()? != "sessions" {
        return None;
    }
    let mut value = String::new();
    open_regular(&path.with_extension("scope"))
        .ok()?
        .take(128)
        .read_to_string(&mut value)
        .ok()?;
    (value == dir.file_name()?.to_str()? && value.starts_with("bound-")).then_some(value)
}
