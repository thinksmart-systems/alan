//! Standalone `codemode` worker binary used by integration tests.

fn main() -> anyhow::Result<()> {
    alan_tools::codemode::run_worker_stdio()
}
