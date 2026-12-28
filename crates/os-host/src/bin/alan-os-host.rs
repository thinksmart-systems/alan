fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    alan_os_host::krun::dispatch_child()?;
    run_alan()
}

#[tokio::main]
async fn run_alan() -> anyhow::Result<()> {
    alan_os_host::run_host_process().await
}
