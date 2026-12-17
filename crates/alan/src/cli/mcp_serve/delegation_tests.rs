use alan_os_host::HostEndpointPaths;

pub(super) async fn grant(path: &std::path::Path) {
    let paths = HostEndpointPaths::from_runtime_dir(path).unwrap();
    let owner = alan_os_host::LocalAttachment::new(paths)
        .connect()
        .await
        .unwrap();
    let shell = alan_shell::Shell::new(owner.root);
    let grant =
        String::from_utf8(shell.cat("/agent/root/machine/delegation").await.unwrap()).unwrap();
    let rev = grant.strip_prefix("waiting ").unwrap();
    shell
        .write("/agent/root/machine/ctl", format!("grant {rev}").as_bytes())
        .await
        .unwrap();
}
