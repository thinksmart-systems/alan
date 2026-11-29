# Spec Delta

## MODIFIED Requirements

### Requirement: OpenRouter provider identity
alan SHALL expose the SDK-backed OpenRouter adapter under the canonical
`ProviderPreset` id `openrouter` across runtime configuration, account
metadata, direct CLI (`alan account` / `alan pool` / `alan role`), and `/mnt/llm`
projections.

#### Scenario: Agent Process uses an OpenRouter profile
- **WHEN** an account is configured with preset `openrouter` and bound as a
  role or pool candidate
- **THEN** the resolved preset identity is `openrouter`
- **AND** preset selection requires no background API catalog

### Requirement: OpenRouter connection settings
The OpenRouter preset descriptor SHALL expose its supported account settings
through the direct CLI and owning Connection Service metadata surfaces. Settings
SHALL include model and supported endpoint/provider options without exposing
secrets.

#### Scenario: Operator lists OpenRouter settings
- **WHEN** an operator runs the direct account/preset listing command
- **THEN** the OpenRouter descriptor reports supported non-secret settings and
  requires an opaque `credential_id` backed by `SecretStore`
- **AND** no secret value is persisted in `<system-store>/connections/`

## ADDED Requirements

### Requirement: OpenRouter credit quota probe
The `openrouter` preset SHALL implement `QuotaProbe` via `GET /api/v1/credits`
using the account's Host-resolved credential, populating `BalanceInfo` when
available and preserving `None`/`Unknown` when unavailable.

#### Scenario: OpenRouter credits endpoint succeeds
- **WHEN** `QuotaRefresher` or `/mnt/llm/accounts/<acc>/ctl` (`refresh-quota`)
  probes an `openrouter` account and `GET /api/v1/credits` returns credit data
- **THEN** `/mnt/llm/accounts/<acc>/quota` reflects the updated `BalanceInfo`
- **AND** `PoolRouter` (`quota_aware`) can use that snapshot during candidate
  selection

#### Scenario: OpenRouter credits probe fails
- **WHEN** `GET /api/v1/credits` returns an HTTP or network error
- **THEN** `AccountQuotaSnapshot` preserves `Unknown` without inventing a zero
  balance or exposing the API key
