//! Routing CLI argument types and handlers (`alan account|pool|role`, ADR-0064).

use anyhow::Result;
use clap::Subcommand;

use super::account;

/// Routing account subcommands (ADR-0064).
#[derive(Subcommand)]
pub enum AccountAction {
    /// List configured routing accounts
    List,
    /// Show one routing account, quota, and cooldown
    Show { account_id: String },
    /// Create a multi-account connection profile
    Add {
        /// Provider id or preset (chatgpt, openai, openrouter, vertex, ...)
        provider: String,
        /// Account/profile id (defaults to the provider's first-party default)
        #[arg(long = "account")]
        account: Option<String>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long = "setting")]
        settings: Vec<String>,
        /// Make this the default generation account
        #[arg(long)]
        default: bool,
    },
    /// Remove an account and any unshared credential
    Remove { account_id: String },
    /// Authenticate an account (OAuth browser flow or API key)
    Login {
        account_id: String,
        #[arg(long = "no-browser")]
        no_browser: bool,
    },
    /// Remove stored credentials for an account
    Logout { account_id: String },
    /// Inspect recorded quota snapshots
    Quota {
        account_id: Option<String>,
        /// Request a live `/mnt/llm` quota refresh when mounted
        #[arg(long)]
        refresh: bool,
    },
    /// Inspect or clear recorded cooldowns
    Cooldown {
        account_id: Option<String>,
        /// Clear one account's cooldown (or every recorded cooldown)
        #[arg(long)]
        clear: bool,
    },
}

/// Routing pool subcommands (ADR-0064).
#[derive(Subcommand)]
pub enum PoolAction {
    /// List configured routing pools
    List,
    /// Show one routing pool and its candidates
    Show { pool_id: String },
    /// Show one pool's live status and affinity when mounted
    Status { pool_id: String },
    /// Pin a pool to a candidate account
    Pin { pool_id: String, account: String },
    /// Remove an explicit pin while keeping sticky affinity
    Unpin { pool_id: String },
    /// Clear sticky affinity and any pin
    ClearAffinity { pool_id: String },
}

/// Runtime role binding subcommands (ADR-0064 §4).
#[derive(Subcommand)]
pub enum RoleAction {
    /// List runtime role bindings
    List,
    /// Show one runtime role binding
    Show { role: String },
    /// Bind a role to `accounts/<account>/call/<model>` or `pools/<pool>`
    Set { role: String, target: String },
    /// Withhold a role capability by clearing its bind
    Clear { role: String },
}

/// Execute `alan account ...`.
pub async fn dispatch_account(action: AccountAction) -> Result<()> {
    match action {
        AccountAction::List => account::run_account_list().await?,
        AccountAction::Show { account_id } => account::run_account_show(&account_id).await?,
        AccountAction::Add {
            provider,
            account,
            label,
            settings,
            default,
        } => {
            account::run_account_add(&provider, account, label, &settings, default).await?;
        }
        AccountAction::Remove { account_id } => account::run_account_remove(&account_id).await?,
        AccountAction::Login {
            account_id,
            no_browser,
        } => account::run_account_login(&account_id, !no_browser).await?,
        AccountAction::Logout { account_id } => account::run_account_logout(&account_id).await?,
        AccountAction::Quota {
            account_id,
            refresh,
        } => account::run_account_quota(account_id, refresh)?,
        AccountAction::Cooldown { account_id, clear } => {
            account::run_account_cooldown(account_id, clear)?;
        }
    }
    Ok(())
}

/// Execute `alan pool ...`.
pub fn dispatch_pool(action: PoolAction) -> Result<()> {
    match action {
        PoolAction::List => account::run_pool_list()?,
        PoolAction::Show { pool_id } | PoolAction::Status { pool_id } => {
            account::run_pool_show(&pool_id)?;
        }
        PoolAction::Pin { pool_id, account } => account::run_pool_pin(&pool_id, &account)?,
        PoolAction::Unpin { pool_id } => account::run_pool_unpin(&pool_id)?,
        PoolAction::ClearAffinity { pool_id } => account::run_pool_clear_affinity(&pool_id)?,
    }
    Ok(())
}

/// Execute `alan role ...`.
pub fn dispatch_role(action: RoleAction) -> Result<()> {
    match action {
        RoleAction::List => account::run_role_list()?,
        RoleAction::Show { role } => account::run_role_show(&role)?,
        RoleAction::Set { role, target } => account::run_role_set(&role, &target)?,
        RoleAction::Clear { role } => account::run_role_clear(&role)?,
    }
    Ok(())
}
