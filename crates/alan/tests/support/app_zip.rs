// Shared by updater and receipt tests. Add an invalid entry only in the archive.
pub fn archive(stage: &std::path::Path, extra: Option<&str>) -> Vec<u8> {
    use std::os::unix::fs::PermissionsExt;
    for binary in [
        "Alan.app/Contents/MacOS/Alan",
        "Alan.app/Contents/Resources/bin/alan",
    ] {
        std::fs::set_permissions(stage.join(binary), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let mut zip = std::process::Command::new("zip");
    zip.current_dir(stage)
        .args(["-q", "-r", "-D", "-", "Alan.app"]);
    let marker = extra.map(|name| "Z".repeat(name.len()));
    if let Some(name) = marker.as_ref() {
        std::fs::write(stage.join(name), b"evil").unwrap();
        zip.arg(name);
    }
    let output = zip.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut data = output.stdout;
    if let (Some(raw), Some(name)) = (marker, extra) {
        let offsets: Vec<_> = data
            .windows(raw.len())
            .enumerate()
            .filter_map(|(i, bytes)| (bytes == raw.as_bytes()).then_some(i))
            .collect();
        assert_eq!(offsets.len(), 2);
        for i in offsets {
            data[i..i + name.len()].copy_from_slice(name.as_bytes());
        }
    }
    data
}
