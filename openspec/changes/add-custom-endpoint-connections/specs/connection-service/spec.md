## ADDED Requirements

### Requirement: Connection Service stores non-secret custom endpoint settings and forbids auth headers
Connection Service SHALL persist non-secret custom endpoint settings (`base_url`,
`model`, optional `auth_mode = "none"`, and optional `custom_headers` JSON map)
in `ConnectionProfile.settings`, allowing `credential_id: None` for loopback or
`auth_mode = "none"` profiles. Validation SHALL reject invalid HTTP headers and
MUST forbid auth headers (`Authorization`, `Proxy-Authorization`, `x-api-key`,
`x-goog-api-key`, `Cookie`).

#### Scenario: Custom headers persist in profile metadata without secrets
- **WHEN** an operator configures a custom endpoint profile with non-secret
  extra headers such as `X-Org-Id: acme`
- **THEN** Connection Service validates the header names and values and stores
  `custom_headers` as a JSON object in `<system-store>/connections/accounts/<id>.toml`
- **AND** any API key remains stored only in Host `SecretStore` behind an opaque
  `credential_id`

#### Scenario: Auth headers in custom_headers are rejected
- **WHEN** a profile configuration includes `Authorization`,
  `Proxy-Authorization`, `x-api-key`, `x-goog-api-key`, or `Cookie` (in any
  letter casing) inside `custom_headers`
- **THEN** Connection Service rejects the profile with a validation error
- **AND** no profile containing credential headers is persisted to System Store

#### Scenario: Local no-auth endpoint persists without credential_id
- **WHEN** an operator configures an `openai_chat` or `openai_responses` custom
  endpoint targeting a loopback host (`localhost`, `127.0.0.1`, `::1`) or
  setting `auth_mode = "none"` without an API key
- **THEN** Connection Service persists the account with `credential_id: None`
- **AND** no placeholder secret is required in Host `SecretStore`
