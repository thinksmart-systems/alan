//! Control-file command parsing for `/mnt/llm/ctl`, `accounts/<a>/ctl`, and
//! `pools/<p>/ctl` (ADR-0065 §3).
//!
//! Commands are newline-terminated plain text so an operator can drive them with
//! `echo … > ctl`. Parsing is pure and total: an unknown command is a
//! `BadRequest`, never a silent no-op.

use alan_ap::ErrorCode;

/// Default SWR staleness window in seconds when omitted on `refresh-*-stale` ctl commands.
pub(crate) const DEFAULT_STALE_SECS: u64 = 120;

/// A command written to `/mnt/llm/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RootCommand {
    /// Re-read account/pool configuration.
    Reload,
    /// Refresh every account's quota snapshot.
    RefreshAllQuotas,
    /// Refresh every stale account's quota snapshot (`stale_secs` TTL).
    RefreshStaleQuotas(u64),
}

/// A command written to `accounts/<account>/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AccountCommand {
    RefreshQuota,
    RefreshQuotaIfStale(u64),
    ClearCooldown,
    Disable,
    Enable,
}

/// A command written to `pools/<pool>/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PoolCommand {
    ClearAffinity,
    Pin(String),
    Unpin,
}

fn normalize(data: &[u8]) -> Result<&str, ErrorCode> {
    let text = std::str::from_utf8(data).map_err(|_| ErrorCode::BadRequest)?;
    Ok(text.trim())
}

/// Parse a `/mnt/llm/ctl` command.
pub(crate) fn parse_root(data: &[u8]) -> Result<RootCommand, ErrorCode> {
    let text = normalize(data)?;
    match text {
        "reload" => Ok(RootCommand::Reload),
        "refresh-all-quotas" => Ok(RootCommand::RefreshAllQuotas),
        "refresh-stale-quotas" => Ok(RootCommand::RefreshStaleQuotas(DEFAULT_STALE_SECS)),
        _ => {
            if let Some(rest) = text.strip_prefix("refresh-stale-quotas ") {
                return parse_stale_secs(rest).map(RootCommand::RefreshStaleQuotas);
            }
            Err(ErrorCode::BadRequest)
        }
    }
}

/// Parse an `accounts/<account>/ctl` command.
pub(crate) fn parse_account(data: &[u8]) -> Result<AccountCommand, ErrorCode> {
    let text = normalize(data)?;
    match text {
        "refresh-quota" => Ok(AccountCommand::RefreshQuota),
        "refresh-quota-if-stale" => Ok(AccountCommand::RefreshQuotaIfStale(DEFAULT_STALE_SECS)),
        "clear-cooldown" => Ok(AccountCommand::ClearCooldown),
        "disable" => Ok(AccountCommand::Disable),
        "enable" => Ok(AccountCommand::Enable),
        _ => {
            if let Some(rest) = text.strip_prefix("refresh-quota-if-stale ") {
                return parse_stale_secs(rest).map(AccountCommand::RefreshQuotaIfStale);
            }
            Err(ErrorCode::BadRequest)
        }
    }
}

fn parse_stale_secs(raw: &str) -> Result<u64, ErrorCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return Err(ErrorCode::BadRequest);
    }
    trimmed.parse::<u64>().map_err(|_| ErrorCode::BadRequest)
}

/// Parse a `pools/<pool>/ctl` command.
pub(crate) fn parse_pool(data: &[u8]) -> Result<PoolCommand, ErrorCode> {
    let text = normalize(data)?;
    if text == "clear-affinity" {
        return Ok(PoolCommand::ClearAffinity);
    }
    if text == "unpin" {
        return Ok(PoolCommand::Unpin);
    }
    if let Some(account) = text.strip_prefix("pin ") {
        let account = account.trim();
        if account.is_empty() {
            return Err(ErrorCode::BadRequest);
        }
        return Ok(PoolCommand::Pin(account.to_string()));
    }
    Err(ErrorCode::BadRequest)
}

/// Work submitted by the administrative LLM tree to the Connection Service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCommand {
    Reload,
    RefreshAllQuotas,
    RefreshQuota(String),
    RefreshStaleQuotas {
        account: Option<String>,
        stale_secs: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_commands_accept_trailing_newline() {
        assert_eq!(parse_root(b"reload\n"), Ok(RootCommand::Reload));
        assert_eq!(
            parse_root(b"refresh-all-quotas"),
            Ok(RootCommand::RefreshAllQuotas)
        );
        assert_eq!(
            parse_root(b"refresh-stale-quotas\n"),
            Ok(RootCommand::RefreshStaleQuotas(DEFAULT_STALE_SECS))
        );
        assert_eq!(
            parse_root(b"refresh-stale-quotas 45\n"),
            Ok(RootCommand::RefreshStaleQuotas(45))
        );
        assert_eq!(
            parse_root(b"refresh-stale-quotas 0"),
            Ok(RootCommand::RefreshStaleQuotas(0))
        );
        assert_eq!(
            parse_root(b"refresh-stale-quotas bad"),
            Err(ErrorCode::BadRequest)
        );
        assert_eq!(
            parse_root(b"refresh-stale-quotas 10 20"),
            Err(ErrorCode::BadRequest)
        );
        assert_eq!(parse_root(b"bogus"), Err(ErrorCode::BadRequest));
    }

    #[test]
    fn account_commands_parse() {
        assert_eq!(
            parse_account(b"refresh-quota\n"),
            Ok(AccountCommand::RefreshQuota)
        );
        assert_eq!(
            parse_account(b"refresh-quota-if-stale"),
            Ok(AccountCommand::RefreshQuotaIfStale(DEFAULT_STALE_SECS))
        );
        assert_eq!(
            parse_account(b"refresh-quota-if-stale 90\n"),
            Ok(AccountCommand::RefreshQuotaIfStale(90))
        );
        assert_eq!(
            parse_account(b"refresh-quota-if-stale nope"),
            Err(ErrorCode::BadRequest)
        );
        assert_eq!(
            parse_account(b"clear-cooldown"),
            Ok(AccountCommand::ClearCooldown)
        );
        assert_eq!(parse_account(b"disable"), Ok(AccountCommand::Disable));
        assert_eq!(parse_account(b"enable"), Ok(AccountCommand::Enable));
        assert_eq!(parse_account(b"nope"), Err(ErrorCode::BadRequest));
    }

    #[test]
    fn pool_commands_parse_pin_with_account() {
        assert_eq!(
            parse_pool(b"clear-affinity"),
            Ok(PoolCommand::ClearAffinity)
        );
        assert_eq!(parse_pool(b"unpin\n"), Ok(PoolCommand::Unpin));
        assert_eq!(
            parse_pool(b"pin acc1\n"),
            Ok(PoolCommand::Pin("acc1".to_string()))
        );
        assert_eq!(parse_pool(b"pin "), Err(ErrorCode::BadRequest));
        assert_eq!(parse_pool(b"pin"), Err(ErrorCode::BadRequest));
    }

    #[test]
    fn invalid_utf8_is_bad_request() {
        assert_eq!(parse_root(&[0xff, 0xfe]), Err(ErrorCode::BadRequest));
    }
}
