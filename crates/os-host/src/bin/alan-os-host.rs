fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    alan_os_host::krun::dispatch_child()?;
    #[cfg(feature = "codemode")]
    if alan_tools::codemode::maybe_run_worker()? {
        return Ok(());
    }
    run_alan()
}

#[tokio::main]
async fn run_alan() -> anyhow::Result<()> {
    alan_os_host::run_host_process().await
}
