//! Routing CLI argument types and handlers (`alan account|pool|role`, ADR-0065).

use anyhow::Result;
use clap::Subcommand;

use super::account;

/// Routing account subcommands (ADR-0065).
#[derive(Subcommand)]
pub enum AccountAction {
    /// List configured routing accounts
    List {
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Fetch a live ChatGPT or OpenRouter account catalog as JSON without generating text
    Models { account_id: Option<String> },
    /// Show one routing account, quota, and cooldown
    Show {
        account_id: String,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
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
        /// `custom` or `jev`: read the API key from the first line of stdin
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
    /// Inspect or refresh account quotas and local usage
    Quota {
        account_id: Option<String>,
        /// Refresh quota before showing the snapshot (forces refresh unless --stale-secs is also set)
        #[arg(long)]
        refresh: bool,
        /// Refresh only accounts missing a snapshot or older than N seconds (SWR)
        #[arg(long = "stale-secs")]
        stale_secs: Option<u64>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Store an optional read-only Admin billing key for an OpenAI or official Anthropic account
    SetBillingKey {
        account_id: String,
        /// Read the billing key from the first line of stdin
        #[arg(long = "api-key-stdin")]
        api_key_stdin: bool,
    },
    /// Remove an account's optional read-only Admin billing key
    ClearBillingKey { account_id: String },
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
    List {
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Show one routing pool and its candidates
    Show {
        pool_id: String,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Show one pool and its recorded affinity
    Status {
        pool_id: String,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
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
    List {
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Show one runtime role binding
    Show {
        role: String,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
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
        AccountAction::List { json } => account::run_account_list(json).await?,
        AccountAction::Show { account_id, json } => {
            account::run_account_show(&account_id, json).await?
        }
        AccountAction::Models { account_id } => {
            let (_stores, connections) = super::connection::load_connections().await?;
            let account = account_id
                .or_else(|| connections.default_profile.clone())
                .ok_or_else(|| anyhow::anyhow!("choose an account first"))?;
            let catalog = alan_os_host::account_models(&connections, &account).await?;
            println!("{}", serde_json::to_string(&catalog)?);
        }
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
            if api_key_stdin
                && (provider.eq_ignore_ascii_case("jev")
                    || provider.eq_ignore_ascii_case("typesafe"))
            {
                anyhow::ensure!(
                    !default
                        && label.is_none()
                        && settings.is_empty()
                        && protocol.is_none()
                        && base_url.is_none()
                        && model.is_none()
                        && headers.is_empty()
                        && !no_auth,
                    "Jev accepts only --account and --api-key-stdin. Choose the decision model separately."
                );
                let key = super::custom_endpoint::read_stdin_secret()?;
                anyhow::ensure!(!key.is_empty(), "Enter a TypeSafe Jev API key.");
                let (id, _) = super::login_providers::save_typesafe_login(
                    account.as_deref(),
                    false,
                    &key,
                    Some(false),
                )
                .await?;
                account::billing::best_effort_post_login_quota_probe(&id).await;
                println!("Saved Jev account {id}. Role bindings are unchanged.");
            } else if provider.eq_ignore_ascii_case("custom") {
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
            stale_secs,
            json,
        } => account::run_account_quota(account_id, refresh, stale_secs, json).await?,
        AccountAction::SetBillingKey {
            account_id,
            api_key_stdin,
        } => account::run_account_set_billing_key(&account_id, api_key_stdin).await?,
        AccountAction::ClearBillingKey { account_id } => {
            account::run_account_clear_billing_key(&account_id).await?
        }
        AccountAction::Cooldown { account_id, clear } => {
            account::run_account_cooldown(account_id, clear)?;
        }
    }
    Ok(())
}

/// Execute `alan pool ...`.
pub fn dispatch_pool(action: PoolAction) -> Result<()> {
    match action {
        PoolAction::List { json } => account::run_pool_list(json)?,
        PoolAction::Show { pool_id, json } | PoolAction::Status { pool_id, json } => {
            account::run_pool_show(&pool_id, json)?;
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
        RoleAction::List { json } => account::run_role_list(json)?,
        RoleAction::Show { role, json } => account::run_role_show(&role, json)?,
        RoleAction::Set {
            role,
            target,
            effort,
        } => account::run_role_set(&role, &target, effort)?,
        RoleAction::Clear { role } => account::run_role_clear(&role)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::dispatch::{ConnectionAction, HostMountAction};
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(subcommand)]
        cmd: TestCmd,
    }

    #[derive(Subcommand)]
    enum TestCmd {
        Account {
            #[command(subcommand)]
            action: AccountAction,
        },
        Pool {
            #[command(subcommand)]
            action: PoolAction,
        },
        Role {
            #[command(subcommand)]
            action: RoleAction,
        },
        Connection {
            #[command(subcommand)]
            action: ConnectionAction,
        },
        Mount {
            #[command(subcommand)]
            action: HostMountAction,
        },
    }

    #[test]
    fn management_list_and_show_subcommands_accept_json_flag() {
        for argv in [
            vec!["alan", "account", "list", "--json"],
            vec!["alan", "account", "show", "openai", "--json"],
            vec!["alan", "account", "quota", "--json"],
            vec!["alan", "account", "quota", "openai", "--refresh", "--json"],
            vec![
                "alan",
                "account",
                "quota",
                "--refresh",
                "--stale-secs",
                "120",
                "--json",
            ],
            vec!["alan", "account", "quota", "--stale-secs", "120"],
            vec![
                "alan",
                "account",
                "set-billing-key",
                "openai",
                "--api-key-stdin",
            ],
            vec!["alan", "account", "clear-billing-key", "openai"],
            vec!["alan", "pool", "list", "--json"],
            vec!["alan", "pool", "show", "default", "--json"],
            vec!["alan", "pool", "status", "default", "--json"],
            vec!["alan", "role", "list", "--json"],
            vec!["alan", "role", "show", "default", "--json"],
            vec!["alan", "connection", "list", "--json"],
            vec!["alan", "connection", "show", "openai", "--json"],
            vec!["alan", "connection", "current", "--json"],
            vec!["alan", "mount", "list", "--json"],
            vec!["alan", "mount", "approve-secret-read", "req-1"],
        ] {
            assert!(
                TestCli::try_parse_from(&argv).is_ok(),
                "expected `--json` to parse for {argv:?}"
            );
        }
    }
}
