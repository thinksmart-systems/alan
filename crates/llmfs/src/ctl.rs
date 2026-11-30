//! Control-file command parsing for `/mnt/llm/ctl`, `accounts/<a>/ctl`, and
//! `pools/<p>/ctl` (ADR-0065 §3).
//!
//! Commands are newline-terminated plain text so an operator can drive them with
//! `echo … > ctl`. Parsing is pure and total: an unknown command is a
//! `BadRequest`, never a silent no-op.

use alan_ap::ErrorCode;

/// A command written to `/mnt/llm/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RootCommand {
    /// Re-read account/pool configuration.
    Reload,
    /// Refresh every account's quota snapshot.
    RefreshAllQuotas,
}

/// A command written to `accounts/<account>/ctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AccountCommand {
    RefreshQuota,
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
    match normalize(data)? {
        "reload" => Ok(RootCommand::Reload),
        "refresh-all-quotas" => Ok(RootCommand::RefreshAllQuotas),
        _ => Err(ErrorCode::BadRequest),
    }
}

/// Parse an `accounts/<account>/ctl` command.
pub(crate) fn parse_account(data: &[u8]) -> Result<AccountCommand, ErrorCode> {
    match normalize(data)? {
        "refresh-quota" => Ok(AccountCommand::RefreshQuota),
        "clear-cooldown" => Ok(AccountCommand::ClearCooldown),
        "disable" => Ok(AccountCommand::Disable),
        "enable" => Ok(AccountCommand::Enable),
        _ => Err(ErrorCode::BadRequest),
    }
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
        assert_eq!(parse_root(b"bogus"), Err(ErrorCode::BadRequest));
    }

    #[test]
    fn account_commands_parse() {
        assert_eq!(
            parse_account(b"refresh-quota\n"),
            Ok(AccountCommand::RefreshQuota)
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

/// Work submitted by the administrative LLM tree to the Connection Service.
#[derive(Debug)]
pub enum RuntimeCommand {
    Reload,
    RefreshAllQuotas,
    RefreshQuota(String),
}
