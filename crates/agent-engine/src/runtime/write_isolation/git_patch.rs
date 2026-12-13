//! Git fallback for an isolated workstream. Preserve the bytes of a single
//! preview, including binary additions, modes, deletions and unterminated lines.
use std::io::{Seek, Write};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

pub(super) struct Patch {
    pub paths: Vec<String>,
    bytes: Vec<u8>,
}

impl Patch {
    pub fn capture(tree: &Path, base: &str) -> Result<Self> {
        let diff = || {
            let mut git = Command::new("git");
            git.arg("-C").arg(tree).args([
                "diff",
                "--binary",
                // git apply expects context even when a user prefers -U0.
                "--unified=3",
                "--no-color",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ]);
            git
        };
        let tracked = diff()
            .args([
                "--raw",
                "-z",
                "--patch",
                "--ignore-submodules=none",
                "--submodule=short",
            ])
            .arg(base)
            .arg("--")
            .output()?;
        ensure!(tracked.status.success(), "cannot capture tracked changes");
        let mut bytes = tracked.stdout;
        if !bytes.is_empty() {
            // --raw -z --no-renames precedes the patch with pairs of
            // metadata and path, terminated by an extra NUL. Inspect both
            // modes in that same capture: worktree-only apply ignores gitlinks.
            let end = bytes
                .windows(2)
                .position(|w| w == [0, 0])
                .context("missing Git raw diff")?;
            let mut rows = bytes[..end].split(|b| *b == 0);
            while let Some(header) = rows.next() {
                let meta = header.strip_prefix(b":").context("invalid Git raw diff")?;
                let mut fields = meta.split(|b| *b == b' ');
                let old = fields.next().context("missing old Git mode")?;
                let new = fields.next().context("missing new Git mode")?;
                ensure!(
                    old != b"160000" && new != b"160000",
                    "submodule changes cannot be synced"
                );
                rows.next().context("missing Git raw path")?;
            }
            bytes.drain(..end + 2);
            ensure!(!bytes.is_empty(), "missing tracked patch");
        }
        let new = Command::new("git")
            .arg("-C")
            .arg(tree)
            .args(["ls-files", "-z", "--others", "--exclude-standard"])
            .output()?;
        ensure!(new.status.success(), "cannot list new files");
        for path in std::str::from_utf8(&new.stdout)?.split_terminator('\0') {
            // In --no-index mode a bare "-" reads stdin even after "--".
            // A directory (including an embedded repo) would recursively
            // capture names outside the selected untracked file list.
            ensure!(path != "-", "stage the file named '-' before preview");
            let kind = std::fs::symlink_metadata(tree.join(path))?.file_type();
            ensure!(
                kind.is_file() || kind.is_symlink(),
                "unsupported untracked entry"
            );
            let added = diff()
                .args(["--no-index", "--", "/dev/null", path])
                .output()?;
            ensure!(
                added.status.code() == Some(1) && !added.stdout.is_empty(),
                "cannot capture new file"
            );
            bytes.extend(added.stdout);
        }
        let mut patch = Self {
            paths: Vec::new(),
            bytes,
        };
        if !patch.bytes.is_empty() {
            // Derive the preflight paths from the patch itself, never a second scan.
            let stats = patch.git_apply(tree, &["--numstat", "-z"])?;
            for row in std::str::from_utf8(&stats)?.split_terminator('\0') {
                let name = row.splitn(3, '\t').nth(2).context("invalid patch path")?;
                patch.paths.push(name.into());
            }
            ensure!(!patch.paths.is_empty(), "missing patch paths");
        }
        Ok(patch)
    }

    pub fn evidence(
        &self,
        dir: &Path,
        workspace: &str,
        header: &str,
        verify_only: bool,
    ) -> Result<Option<String>> {
        if self.bytes.is_empty() {
            return Ok(None);
        }
        let mut file = header.as_bytes().to_vec();
        file.extend_from_slice(&self.bytes);
        let name = format!("{workspace}-{}.patch", hex::encode(Sha256::digest(&file)));
        let path = dir.join(&name);
        if verify_only {
            ensure!(std::fs::read(path)? == file, "handoff evidence changed");
        } else {
            std::fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&file)?;
            tmp.persist(&path)?;
        }
        Ok(Some(format!("evidence://patches/{name}")))
    }

    pub fn apply(&self, host: &Path) -> Result<()> {
        self.git_apply(host, &["--whitespace=nowarn"])?;
        Ok(())
    }

    fn git_apply(&self, repo: &Path, options: &[&str]) -> Result<Vec<u8>> {
        // Only feed Git the snapshot checked by the caller, even if a child
        // changes its working tree or a retained evidence file concurrently.
        let mut input = tempfile::tempfile()?;
        input.write_all(&self.bytes)?;
        input.rewind()?;
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .arg("apply")
            .args(options)
            .arg("-")
            .stdin(input)
            .output()?;
        ensure!(
            output.status.success(),
            "git could not process the approved patch"
        );
        Ok(output.stdout)
    }
}
