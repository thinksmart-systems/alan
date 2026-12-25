//! Owner-authored goals. A successful turn is never evidence of artifact correctness.
mod checks;

use super::rpc::{handler::read_bounded_ap_file, protocol::validate_ns_path};
use super::workflow::{atomic_write_file, ensure_real_dir, reject_if_symlink};
use alan_os_host::{SavedProjectGrantStore, SystemStorePaths};
use alan_shell::Shell;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use std::io::Read;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(clap::Args, Debug)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand, Debug)]
enum Command {
    /// Read an objective and artifact requirements as JSON from stdin
    Create { grant: String },
    /// Replace the requirements from stdin and invalidate all prior evidence
    Revise { id: Uuid, revision: u64 },
    /// Read the stored objective and historical evidence without running anything
    Show { id: Uuid },
    /// Re-read artifacts and record a point-in-time verdict for this revision
    Check { id: Uuid, revision: u64 },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Requirements {
    objective: String,
    artifacts: Vec<Artifact>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    path: String,
    #[serde(default)]
    checks: Vec<checks::Check>,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Goal {
    id: Uuid,
    revision: u64,
    grant: String,
    grant_revision: u64,
    requirements: Requirements,
    last_check: Option<Receipt>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Receipt {
    revision: u64,
    accepted: bool,
    artifacts: Vec<Evidence>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Evidence {
    path: String,
    sha256: Option<String>,
    violations: Vec<String>,
}

impl Requirements {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.objective.trim().is_empty() && self.objective.len() <= 4096,
            "objective must contain 1..4096 bytes"
        );
        ensure!(
            (1..=8).contains(&self.artifacts.len()),
            "expected 1..8 artifacts"
        );
        let mut paths = std::collections::HashSet::new();
        for a in &self.artifacts {
            let full = format!("/{}", a.path);
            ensure!(
                a.path.len() <= 512
                    && !a.path.split('/').any(str::is_empty)
                    && validate_ns_path(&full)? == full
                    && paths.insert(&a.path),
                "use unique grant-relative artifact paths"
            );
            if let Some(hash) = &a.sha256 {
                ensure!(
                    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                    "expected a SHA-256 digest"
                );
            }
            if a.sha256.is_none() || !a.checks.is_empty() {
                checks::validate(&a.checks)?;
            }
        }
        Ok(())
    }

    fn read() -> Result<Self> {
        let mut buf = Vec::new();
        std::io::stdin().take(32769).read_to_end(&mut buf)?;
        ensure!(buf.len() <= 32768, "goal input exceeds 32 KiB");
        let spec: Self = serde_json::from_value(checks::parse(&buf)?)?;
        spec.validate()?;
        Ok(spec)
    }
}

fn location(id: Uuid) -> Result<PathBuf> {
    Ok(SystemStorePaths::detect()?
        .service("goals")?
        .join(format!("{id}.json")))
}

impl Goal {
    fn load(path: &Path, id: Uuid) -> Result<Self> {
        reject_if_symlink(path)?;
        let g: Self = serde_json::from_reader(std::fs::File::open(path)?.take(131072))?;
        ensure!(g.id == id, "goal identity mismatch");
        g.requirements.validate()?;
        Ok(g)
    }

    fn require_current(&self, revision: u64) -> Result<()> {
        ensure!(
            revision == self.revision,
            "STALE_GOAL: read the current goal before continuing"
        );
        let grant = SavedProjectGrantStore::system()?.revalidate_grant(&self.grant)?;
        ensure!(
            grant.revision == self.grant_revision,
            "STALE_GRANT: create a new goal"
        );
        Ok(())
    }

    async fn check(&self) -> Result<Receipt> {
        let tree = SavedProjectGrantStore::system()?
            .read_only_tree_at_revision(&self.grant, self.grant_revision)?;
        let shell = Shell::new(tree);
        let mut artifacts = vec![];
        for a in &self.requirements.artifacts {
            let mut result = Evidence {
                path: a.path.clone(),
                sha256: None,
                violations: vec![],
            };
            match read_bounded_ap_file(&shell, &format!("/{}", a.path), 0, 512 * 1024).await {
                Ok(file)
                    if !file.truncated
                        && file.kind == alan_ap::FileKind::File
                        && file.bytes.len() as u64 == file.total_bytes =>
                {
                    let hash = super::update::sha256_bytes(&file.bytes);
                    if a.sha256
                        .as_ref()
                        .is_some_and(|want| !want.eq_ignore_ascii_case(&hash))
                    {
                        result.violations.push("digest_mismatch".into());
                    }
                    result.sha256 = Some(hash);
                    if !a.checks.is_empty() {
                        result
                            .violations
                            .extend(checks::violations(&a.checks, &file.bytes));
                    }
                }
                _ => result
                    .violations
                    .push("missing_unreadable_or_oversized".into()),
            }
            artifacts.push(result);
        }
        self.require_current(self.revision)?;
        Ok(Receipt {
            revision: self.revision,
            accepted: artifacts.iter().all(|a| a.violations.is_empty()),
            artifacts,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reference {
    pub id: Uuid,
    pub revision: u64,
}

impl Reference {
    pub(crate) fn attach(&self, grants: &[(String, u64)], prompt: &str) -> Result<String> {
        let goal = Goal::load(&location(self.id)?, self.id)?;
        ensure!(
            grants
                .iter()
                .any(|(id, rev)| *id == goal.grant && *rev == goal.grant_revision),
            "GOAL_SCOPE: use the same saved project grant"
        );
        goal.require_current(self.revision)?;
        // Only the owner-supplied objective is public to the model. Artifact
        // assertions, observed bytes, storage paths and receipts stay local.
        Ok(format!(
            "Standing objective (reference only, no new authority, do not replay): {}\nCurrent request:\n{prompt}",
            serde_json::to_string(&goal.requirements.objective)?
        ))
    }
}

pub async fn run(args: Args) -> Result<()> {
    println!("{}", serde_json::to_string(&execute(args.command).await?)?);
    Ok(())
}

impl Reference {
    pub(crate) async fn assess(&self) -> serde_json::Value {
        let result = execute(Command::Check {
            id: self.id,
            revision: self.revision,
        })
        .await;
        match result.ok().and_then(|g| g.last_check) {
            Some(receipt) => serde_json::json!({
                "id": self.id, "revision": self.revision, "accepted": receipt.accepted,
                "violations": receipt.artifacts.into_iter().map(|a| a.violations).collect::<Vec<_>>()
            }),
            None => serde_json::json!({
                "id":self.id,"revision":self.revision,"accepted":false,
                "error_code":"GOAL_CHECK_UNAVAILABLE",
                "remediation":"Inspect goal revision and saved grant. Recheck the artifact without resubmitting."
            }),
        }
    }
}

async fn execute(command: Command) -> Result<Goal> {
    let goals_dir = SystemStorePaths::detect()?.service("goals")?;
    execute_in_dir(command, &goals_dir).await
}

async fn execute_in_dir(command: Command, goals_dir: &Path) -> Result<Goal> {
    if let Command::Show { id } = command {
        return Goal::load(&goals_dir.join(format!("{id}.json")), id);
    }
    let id = match &command {
        Command::Create { .. } => Uuid::new_v4(),
        Command::Revise { id, .. } | Command::Check { id, .. } => *id,
        Command::Show { .. } => unreachable!("handled above"),
    };
    let path = goals_dir.join(format!("{id}.json"));
    let parent = path.parent().context("missing goal directory")?;
    ensure_real_dir(parent)?;
    // Lock a stable sibling: atomic replacement changes the goal inode.
    let lock_path = path.with_extension("lock");
    reject_if_symlink(&lock_path)?;
    let lock = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.try_lock().context("goal busy, retry this operation")?;
    let goal = match command {
        Command::Create { grant } => {
            ensure!(!path.try_exists()?, "goal already exists");
            let binding = SavedProjectGrantStore::system()?.revalidate_grant(&grant)?;
            Goal {
                id,
                revision: 1,
                grant,
                grant_revision: binding.revision,
                requirements: Requirements::read()?,
                last_check: None,
            }
        }
        Command::Revise { revision, .. } => {
            let mut goal = Goal::load(&path, id)?;
            goal.require_current(revision)?;
            goal.requirements = Requirements::read()?;
            goal.revision = revision.checked_add(1).context("revision exhausted")?;
            goal.last_check = None;
            goal
        }
        Command::Show { .. } => unreachable!("handled above"),
        Command::Check { revision, .. } => {
            let mut goal = Goal::load(&path, id)?;
            goal.require_current(revision)?;
            goal.last_check = Some(goal.check().await?);
            goal
        }
    };
    atomic_write_file(&path, &serde_json::to_vec(&goal)?)?;
    std::fs::File::open(parent)?.sync_all()?;
    Ok(goal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn goal_show_does_not_create_stray_lock_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing_id = Uuid::new_v4();
        assert!(
            execute_in_dir(Command::Show { id: missing_id }, dir.path())
                .await
                .is_err()
        );
        assert!(
            !dir.path().join(format!("{missing_id}.lock")).exists(),
            "show on missing goal must not leave a stray .lock file"
        );

        let existing_id = Uuid::new_v4();
        let goal = Goal {
            id: existing_id,
            revision: 1,
            grant: "proj-grant".to_string(),
            grant_revision: 1,
            requirements: Requirements {
                objective: "Verify artifact integrity".to_string(),
                artifacts: vec![Artifact {
                    path: "out.json".to_string(),
                    checks: Vec::new(),
                    sha256: Some("a".repeat(64)),
                }],
            },
            last_check: None,
        };
        std::fs::write(
            dir.path().join(format!("{existing_id}.json")),
            serde_json::to_vec(&goal).expect("serialize goal"),
        )
        .expect("write goal");

        let loaded = execute_in_dir(Command::Show { id: existing_id }, dir.path())
            .await
            .expect("show existing goal");
        assert_eq!(loaded.id, existing_id);
        assert_eq!(loaded.revision, 1);
        assert!(
            !dir.path().join(format!("{existing_id}.lock")).exists(),
            "show on existing goal must not create a .lock file"
        );
    }
}
