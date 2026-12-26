//! The CLI owns the install. Only its final stdout report decides success.
use super::{ReleaseChannel, UpdateReport, UpdateState};
use crate::{
    cli_bridge::finish_alan_output, host_runner::resolve_alan_bin, workstation::format_bytes,
};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use tokio::sync::watch;

#[derive(Clone, Deserialize)]
#[serde(tag = "update_stage", rename_all = "lowercase")]
pub(super) enum Progress {
    Check,
    Download { bytes: u64, total: Option<u64> },
    Verify,
    Install,
}

impl Progress {
    pub(super) fn apply(&self, state: &mut UpdateState) {
        state.progress_percent = None;
        state.progress_stage = Some(match *self {
            Self::Check => "Checking release…".into(),
            Self::Download { bytes, total } => {
                let size = format_bytes(bytes);
                if let Some(limit) = total.filter(|&t| t > 0 && t >= bytes) {
                    state.progress_percent =
                        Some((u128::from(bytes) * 100 / u128::from(limit)) as u8);
                    format!("{size} / {}", format_bytes(limit))
                } else {
                    format!("{size} downloaded")
                }
            }
            Self::Verify => "Verifying update…".into(),
            Self::Install => "Installing update…".into(),
        });
    }
}

fn read_progress(
    reader: impl BufRead,
    tx: watch::Sender<Option<Progress>>,
) -> std::io::Result<Vec<u8>> {
    let mut diagnostics = Vec::new();
    for line in reader.split(b'\n') {
        let line = line?;
        if let Ok(event) = serde_json::from_slice::<Progress>(&line) {
            tx.send_replace(Some(event));
        } else {
            diagnostics.extend_from_slice(&line);
            diagnostics.push(b'\n');
        }
    }
    Ok(diagnostics)
}

pub(super) fn install(
    channel: ReleaseChannel,
    tx: watch::Sender<Option<Progress>>,
) -> Result<UpdateReport> {
    let bin = resolve_alan_bin().context("Could not locate the Alan CLI")?;
    let args = ["update", "--channel", channel.as_str(), "--json"];
    let mut child = Command::new(bin)
        .args(args)
        .env("ALAN_UPDATE_PROGRESS", "jsonl")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Start Alan update")?;
    let stderr = child
        .stderr
        .take()
        .context("Missing update progress pipe")?;
    // Drain both pipes concurrently, including during verbose errors.
    let output = std::thread::scope(|scope| -> Result<_> {
        let reader = scope.spawn(move || read_progress(BufReader::new(stderr), tx));
        let mut output = child.wait_with_output()?;
        output.stderr = reader
            .join()
            .map_err(|_| anyhow::anyhow!("Update progress reader failed"))??;
        Ok(output)
    })?;
    serde_json::from_str(&finish_alan_output(&args, output)?).context("decode Alan update report")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_download_does_not_imply_successful_installation() {
        let mut st = UpdateState {
            applying: true,
            ..Default::default()
        };
        Progress::Download {
            bytes: 200,
            total: Some(200),
        }
        .apply(&mut st);
        assert_eq!(st.progress_percent, Some(100));
        assert!(st.applied_version.is_none());
        let (_, ok) = st.apply_install_outcome(Err("verification failed".into()));
        assert!(!ok);
        assert_eq!(st.last_error.as_deref(), Some("verification failed"));
        assert!(st.progress_percent.is_none() && st.progress_stage.is_none());
        assert!(!st.applying && st.applied_version.is_none());
    }

    #[test]
    fn bytes_drive_progress_until_the_next_stage_and_errors_survive() {
        let (tx, rx) = watch::channel(None);
        let mut state = UpdateState::default();
        for (record, percent, label) in [
            (
                r#"{"update_stage":"download","bytes":0,"total":1024}"#,
                Some(0),
                "0 B / 1.0 KiB",
            ),
            (
                r#"{"update_stage":"download","bytes":512,"total":1024}"#,
                Some(50),
                "512 B / 1.0 KiB",
            ),
            (
                r#"{"update_stage":"download","bytes":600,"total":null}"#,
                None,
                "600 B downloaded",
            ),
            (
                r#"{"update_stage":"download","bytes":1024,"total":1024}"#,
                Some(100),
                "1.0 KiB / 1.0 KiB",
            ),
            (r#"{"update_stage":"verify"}"#, None, "Verifying update…"),
            (r#"{"update_stage":"install"}"#, None, "Installing update…"),
        ] {
            let input = format!("{record}\nnetwork error\n");
            assert_eq!(
                read_progress(input.as_bytes(), tx.clone()).unwrap(),
                b"network error\n"
            );
            rx.borrow().as_ref().unwrap().apply(&mut state);
            assert_eq!(state.progress_percent, percent);
            assert_eq!(state.progress_stage.as_deref(), Some(label));
        }
    }
}
