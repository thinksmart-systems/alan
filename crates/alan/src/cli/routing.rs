//! Routing CLI argument types and handlers (`alan account|pool|role`, ADR-0065).

use anyhow::Result;
use clap::Subcommand;

use super::account;

/// Routing account subcommands (ADR-0065).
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
        /// `custom`: wire protocol (openai_chat, openai_responses, anthropic_messages, gemini_generate_content)
        #[arg(long)]
        protocol: Option<String>,
        /// `custom`: endpoint base URL
        #[arg(long = "base-url")]
        base_url: Option<String>,
        /// `custom`: default model id
        #[arg(long)]
        model: Option<String>,
        /// `custom`: extra HTTP header `Key:Value` (repeatable; auth headers are rejected)
        #[arg(long = "header")]
        headers: Vec<String>,
        /// `custom`: read the API key from the first line of stdin
        #[arg(long = "api-key-stdin")]
        api_key_stdin: bool,
        /// `custom`: no API key (local OpenAI-compatible servers)
        #[arg(long = "no-auth", conflicts_with = "api_key_stdin")]
        no_auth: bool,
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
        /// Refresh quota before showing the recorded snapshot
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

/// Routing pool subcommands (ADR-0065).
#[derive(Subcommand)]
pub enum PoolAction {
    /// List configured routing pools
    List,
    /// Show one routing pool and its candidates
    Show { pool_id: String },
    /// Show one pool and its recorded affinity
    Status { pool_id: String },
    /// Create a routing pool
    Create {
        pool_id: String,
        #[arg(long, value_parser = ["ordered", "quota_aware", "calibrated_first"])]
        strategy: String,
        /// Candidate in `<account>/<model>[@<effort>]` form. Repeat for multiple candidates.
        #[arg(long = "candidate", required = true, value_parser = parse_candidate)]
        candidates: Vec<alan_service_manager::PoolCandidate>,
        #[arg(long)]
        cross_model_fallback: bool,
    },
    /// Update the supplied routing pool settings
    Edit {
        pool_id: String,
        #[arg(long, value_parser = ["ordered", "quota_aware", "calibrated_first"])]
        strategy: Option<String>,
        /// Replace candidates with this ordered list (`<account>/<model>[@<effort>]`)
        #[arg(long = "candidate", value_parser = parse_candidate)]
        candidates: Vec<alan_service_manager::PoolCandidate>,
        #[arg(long, conflicts_with = "no_cross_model_fallback")]
        cross_model_fallback: bool,
        #[arg(long)]
        no_cross_model_fallback: bool,
    },
    /// Remove a pool that has no role binding
    Remove { pool_id: String },
    /// Pin a pool to a candidate account
    Pin { pool_id: String, account: String },
    /// Remove an explicit pin while keeping sticky affinity
    Unpin { pool_id: String },
    /// Clear sticky affinity and any pin
    ClearAffinity { pool_id: String },
}

fn parse_candidate(raw: &str) -> Result<alan_service_manager::PoolCandidate> {
    let (account, model_raw) = raw
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("candidate must be `<account>/<model>[@<effort>]`"))?;
    let (model, reasoning_effort) = match model_raw.rsplit_once('@') {
        Some((prefix, suffix))
            if !prefix.trim().is_empty()
                && let Ok(effort) = suffix.parse::<alan_agent_protocol::ReasoningEffort>() =>
        {
            (prefix, Some(effort))
        }
        _ => (model_raw, None),
    };
    anyhow::ensure!(!model.trim().is_empty(), "candidate requires a model");
    Ok(alan_service_manager::PoolCandidate {
        account: super::connection::validated_profile_id(account)?,
        model: model.to_string(),
        reasoning_effort,
    })
}

/// Runtime role binding subcommands (ADR-0065 §4).
#[derive(Subcommand)]
pub enum RoleAction {
    /// List runtime role bindings
    List,
    /// Show one runtime role binding
    Show { role: String },
    /// Bind a role to `accounts/<account>/call/<model>` or `pools/<pool>`
    Set {
        role: String,
        target: String,
        /// Optional default reasoning effort (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra`)
        #[arg(long)]
        effort: Option<alan_agent_protocol::ReasoningEffort>,
    },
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
            protocol,
            base_url,
            model,
            headers,
            api_key_stdin,
            no_auth,
        } => {
            if provider.eq_ignore_ascii_case("custom") {
                super::custom_endpoint::run_account_add_custom(
                    super::custom_endpoint::AccountAddCustom {
                        protocol,
                        base_url,
                        model,
                        account,
                        label,
                        headers,
                        api_key_stdin,
                        no_auth,
                        make_default: default,
                    },
                )
                .await?;
            } else {
                account::run_account_add(&provider, account, label, &settings, default).await?;
            }
        }
        AccountAction::Remove { account_id } => account::run_account_remove(&account_id)?,
        AccountAction::Login {
            account_id,
            no_browser,
        } => account::run_account_login(&account_id, !no_browser).await?,
        AccountAction::Logout { account_id } => account::run_account_logout(&account_id).await?,
        AccountAction::Quota {
            account_id,
            refresh,
        } => account::run_account_quota(account_id, refresh).await?,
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
        PoolAction::Create {
            pool_id,
            strategy,
            candidates,
            cross_model_fallback,
        } => account::run_pool_create(&pool_id, strategy, candidates, cross_model_fallback)?,
        PoolAction::Edit {
            pool_id,
            strategy,
            candidates,
            cross_model_fallback,
            no_cross_model_fallback,
        } => account::run_pool_edit(
            &pool_id,
            strategy,
            candidates,
            (cross_model_fallback || no_cross_model_fallback).then_some(cross_model_fallback),
        )?,
        PoolAction::Remove { pool_id } => account::run_pool_remove(&pool_id)?,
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
        RoleAction::Set {
            role,
            target,
            effort,
        } => account::run_role_set(&role, &target, effort)?,
        RoleAction::Clear { role } => account::run_role_clear(&role)?,
    }
    Ok(())
}
