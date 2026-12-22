use super::*;
use crate::cli::skills::run_validate_skill_package;
use tempfile::TempDir;

fn write_skill(root: &Path, frontmatter: &str) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("SKILL.md"), frontmatter).unwrap();
}

#[test]
fn validate_package_reports_ambiguous_delegate_shape() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("skill-creator");
    write_skill(
        &package_root,
        r#"---
name: Skill Creator
description: Create skills
---

Body
"#,
    );
    fs::create_dir_all(package_root.join("agents/creator/persona")).unwrap();
    fs::create_dir_all(package_root.join("agents/grader/persona")).unwrap();

    let report = validate_skill_package(&package_root);

    assert_eq!(report.status(), SkillValidationStatus::Invalid);
    assert_eq!(
        report.execution.as_deref(),
        Some("unresolved(ambiguous_package_shape)")
    );
}

#[test]
fn init_delegate_template_validates_cleanly() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("repo-review");
    let result = init_skill_package(
        &package_root,
        SkillTemplateKind::Delegate,
        Some("Repo Review"),
        Some("Review repositories when asked."),
        Some("Review repositories"),
        false,
    )
    .unwrap();

    assert_eq!(result.validation.status(), SkillValidationStatus::Valid);
    assert_eq!(
        result.validation.execution.as_deref(),
        Some("delegate(target=repo-review, source=same_name_skill_and_child_agent)")
    );
}

#[test]
fn eval_without_hook_returns_no_hook_status() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("lint");
    write_skill(
        &package_root,
        r#"---
name: Lint
description: Run lint tasks
---

Body
"#,
    );

    let result = eval_skill_package(&package_root, None, None, false).unwrap();

    assert_eq!(result.status, SkillEvalStatus::NoHook);
    assert!(result.validation.is_valid());
}

#[test]
fn validate_package_rejects_missing_bundled_script_references() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("ledger-audit");
    write_skill(
        &package_root,
        r#"---
name: Ledger Audit
description: Verify ledger totals before reporting results.
metadata:
  short-description: Verify ledger totals
capabilities:
  disclosure:
    level3:
      scripts:
        - check_totals.py
---

Run `python3 scripts/check_totals.py` and [verify](./scripts/verify.sh "Verification helper") before finishing.
Also mention `scripts/` as a directory and `https://example.com/scripts/ignored.py`.
"#,
    );

    let report = validate_skill_package(&package_root);

    assert_eq!(report.status(), SkillValidationStatus::Invalid);
    assert!(!report.is_valid());
    assert!(!report.passes(false));
    assert!(!report.passes(true));

    let missing_errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|diag| {
            diag.severity == SkillDiagnosticSeverity::Error
                && diag.code == "missing_script_reference"
        })
        .collect();
    assert_eq!(missing_errors.len(), 2, "{:?}", report.diagnostics);
    assert!(
        missing_errors[0]
            .message
            .contains("scripts/check_totals.py")
    );
    assert!(missing_errors[1].message.contains("scripts/verify.sh"));
}

#[test]
fn validate_package_allows_workspace_script_commands_when_not_package_local() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("repo-workflow");
    write_skill(
        &package_root,
        r#"---
name: Repo Workflow
description: Run repository verification gates in the active worktree.
metadata:
  short-description: Run repo verification gates
---

Run the target repository gates inside the isolated worktree:
```sh
./scripts/check-rust-source-size.sh
python3 scripts/verify_workspace.py
```
"#,
    );

    let report = validate_skill_package(&package_root);

    assert_eq!(
        report.status(),
        SkillValidationStatus::Valid,
        "{:?}",
        report.diagnostics
    );
    assert!(report.passes(false));
    assert!(report.passes(true));
}

#[test]
fn validate_package_rejects_missing_script_when_package_ships_scripts_dir() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("ledger-audit");
    fs::create_dir_all(package_root.join("scripts")).unwrap();
    write_skill(
        &package_root,
        r#"---
name: Ledger Audit
description: Verify ledger totals before reporting results.
metadata:
  short-description: Verify ledger totals
---

Run `python3 scripts/check_totals.py` before finishing.
"#,
    );

    let report = validate_skill_package(&package_root);

    assert_eq!(report.status(), SkillValidationStatus::Invalid);
    assert!(report.diagnostics.iter().any(|diag| {
        diag.severity == SkillDiagnosticSeverity::Error
            && diag.code == "missing_script_reference"
            && diag.message.contains("scripts/check_totals.py")
    }));
}

#[test]
fn validate_package_rejects_path_escaping_script_references() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("escape-check");
    fs::write(temp.path().join("outside.sh"), "#!/bin/sh\necho outside\n").unwrap();
    write_skill(
        &package_root,
        r#"---
name: Escape Check
description: Check path escape rejection for script references.
metadata:
  short-description: Check path escapes
---

Run `sh scripts/../outside.sh` or `./scripts/../../etc/passwd`.
"#,
    );

    let report = validate_skill_package(&package_root);

    assert_eq!(report.status(), SkillValidationStatus::Invalid);
    assert!(!report.passes(true));

    let escape_errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|diag| {
            diag.severity == SkillDiagnosticSeverity::Error
                && diag.code == "escaping_script_reference"
        })
        .collect();
    assert_eq!(escape_errors.len(), 2, "{:?}", report.diagnostics);
    assert!(
        escape_errors
            .iter()
            .any(|diag| diag.message.contains("scripts/../outside.sh"))
    );
    assert!(
        escape_errors
            .iter()
            .any(|diag| diag.message.contains("scripts/../../etc/passwd"))
    );
}

#[cfg(unix)]
#[test]
fn validate_package_rejects_symlink_escaping_scripts_dir() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let outside_script = temp.path().join("outside.py");
    fs::write(&outside_script, "print('outside')\n").unwrap();

    let package_root = temp.path().join("symlink-escape");
    fs::create_dir_all(package_root.join("scripts")).unwrap();
    symlink(&outside_script, package_root.join("scripts/escape.py")).unwrap();
    write_skill(
        &package_root,
        r#"---
name: Symlink Escape
description: Validate that symlinked helper scripts stay inside scripts/.
metadata:
  short-description: Symlink escape check
---

Run `python3 scripts/escape.py`.
"#,
    );

    let report = validate_skill_package(&package_root);

    assert_eq!(report.status(), SkillValidationStatus::Invalid);
    assert!(report.diagnostics.iter().any(|diag| {
        diag.severity == SkillDiagnosticSeverity::Error
            && diag.code == "escaping_script_reference"
            && diag.message.contains("scripts/escape.py")
    }));
}

#[cfg(unix)]
#[test]
fn validate_package_rejects_symlinked_scripts_directory_outside_package() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let external_scripts = temp.path().join("external-scripts");
    fs::create_dir_all(&external_scripts).unwrap();
    fs::write(external_scripts.join("check.py"), "print('external')\n").unwrap();

    let package_root = temp.path().join("symlink-scripts-dir");
    fs::create_dir_all(&package_root).unwrap();
    symlink(&external_scripts, package_root.join("scripts")).unwrap();
    write_skill(
        &package_root,
        r#"---
name: Symlink Scripts Dir
description: Validate that a symlinked scripts/ directory cannot escape the package root.
metadata:
  short-description: Symlink scripts dir check
---

Run `python3 scripts/check.py`.
"#,
    );

    let report = validate_skill_package(&package_root);

    assert_eq!(report.status(), SkillValidationStatus::Invalid);
    assert!(report.diagnostics.iter().any(|diag| {
        diag.severity == SkillDiagnosticSeverity::Error
            && diag.code == "escaping_script_reference"
            && diag.message.contains("scripts/check.py")
    }));
}

#[test]
fn validate_package_accepts_valid_bundled_scripts() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("ledger-audit");
    fs::create_dir_all(package_root.join("scripts/sub")).unwrap();
    fs::write(
        package_root.join("scripts/check_totals.py"),
        "print('ok')\n",
    )
    .unwrap();
    fs::write(
        package_root.join("scripts/sub/verify.sh"),
        "#!/bin/sh\nexit 0\n",
    )
    .unwrap();
    write_skill(
        &package_root,
        r#"---
name: Ledger Audit
description: Verify ledger totals using bundled deterministic helpers.
metadata:
  short-description: Verify ledger totals
---

Run `python3 scripts/check_totals.py`, [check totals](scripts/check_totals.py#L10), and [verify](./scripts/sub/verify.sh#L1-L2).
Ignore placeholders like `scripts/*.py` or `scripts/<file>` and bare `scripts/`.
"#,
    );

    let report = validate_skill_package(&package_root);

    assert_eq!(
        report.status(),
        SkillValidationStatus::Valid,
        "{:?}",
        report.diagnostics
    );
    assert!(report.passes(false));
    assert!(report.passes(true));
}

#[test]
fn validate_package_reports_always_on_hygiene_and_fails_strict_mode() {
    let temp = TempDir::new().unwrap();
    let package_root = temp.path().join("bloated-skill");
    let long_description = "Always-on prompt metadata ".repeat(60);
    write_skill(
        &package_root,
        &format!(
            r#"---
name: Different Slug Name
description: "{long_description}"
metadata:
  short-description: Concise summary
---

Body
"#
        ),
    );

    let report = validate_skill_package(&package_root);

    assert_eq!(report.status(), SkillValidationStatus::ValidWithWarnings);
    assert!(report.passes(false));
    assert!(!report.passes(true));
    assert!(report.diagnostics.iter().any(|diag| {
        diag.severity == SkillDiagnosticSeverity::Warning
            && diag.code == "excessive_description_length"
    }));
    assert!(report.diagnostics.iter().any(|diag| {
        diag.severity == SkillDiagnosticSeverity::Warning
            && diag.code == "excessive_always_on_metadata"
    }));
    assert!(report.diagnostics.iter().any(|diag| {
        diag.severity == SkillDiagnosticSeverity::Warning && diag.code == "skill_name_slug_mismatch"
    }));

    // Strict CLI validation runner returns false (which maps to non-zero exit).
    let non_strict_passed =
        run_validate_skill_package(Some(package_root.clone()), true, false).unwrap();
    let strict_passed = run_validate_skill_package(Some(package_root), true, true).unwrap();
    assert!(non_strict_passed);
    assert!(!strict_passed);
}

#[test]
fn validate_package_rejects_empty_description_and_warns_on_todo_placeholder() {
    let temp = TempDir::new().unwrap();

    let empty_root = temp.path().join("empty-desc");
    write_skill(
        &empty_root,
        r#"---
name: Empty Desc
description: "   "
---

Body
"#,
    );
    let empty_report = validate_skill_package(&empty_root);
    assert_eq!(empty_report.status(), SkillValidationStatus::Invalid);
    assert!(!empty_report.passes(false));
    assert!(!empty_report.passes(true));

    let todo_root = temp.path().join("todo-desc");
    write_skill(
        &todo_root,
        r#"---
name: Todo Desc
description: "TODO: describe when to use this skill"
metadata:
  short-description: Todo skill
---

Body
"#,
    );
    let todo_report = validate_skill_package(&todo_root);
    assert_eq!(
        todo_report.status(),
        SkillValidationStatus::ValidWithWarnings
    );
    assert!(todo_report.diagnostics.iter().any(|diag| {
        diag.severity == SkillDiagnosticSeverity::Warning && diag.code == "placeholder_description"
    }));
    assert!(!todo_report.passes(true));
}
