//! Defense-in-depth filtering for caller-supplied custom provider headers.
//!
//! Each provider client owns its credential header. Connection-profile
//! validation already rejects credential-bearing custom headers; this module
//! makes sure a caller that bypasses validation can still never append a
//! second credential next to, or instead of, the client's real auth header.

use std::collections::HashMap;
use tracing::warn;

/// Header names that carry credentials and are owned by the provider client.
const FORBIDDEN_CUSTOM_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-goog-api-key",
    "cookie",
];

/// Whether `name` is a credential header custom headers may never set.
pub(crate) fn is_forbidden_custom_header(name: &str) -> bool {
    let name = name.trim();
    FORBIDDEN_CUSTOM_HEADERS
        .iter()
        .any(|forbidden| name.eq_ignore_ascii_case(forbidden))
}

/// Drop forbidden credential headers, warning by name only (never the value).
pub(crate) fn allowed_custom_headers(
    headers: HashMap<String, String>,
) -> impl Iterator<Item = (String, String)> {
    headers.into_iter().filter(|(name, _)| {
        let forbidden = is_forbidden_custom_header(name);
        if forbidden {
            warn!(header = %name, "Skipping forbidden credential custom header");
        }
        !forbidden
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_headers_are_dropped_case_insensitively() {
        let headers = HashMap::from([
            ("Authorization".to_string(), "Bearer smuggled".to_string()),
            ("PROXY-AUTHORIZATION".to_string(), "x".to_string()),
            ("x-api-key".to_string(), "x".to_string()),
            (" X-Goog-Api-Key ".to_string(), "x".to_string()),
            ("Cookie".to_string(), "x".to_string()),
            ("X-Gateway-Tenant".to_string(), "tenant-42".to_string()),
        ]);
        let kept: Vec<_> = allowed_custom_headers(headers).collect();
        assert_eq!(
            kept,
            vec![("X-Gateway-Tenant".to_string(), "tenant-42".to_string())]
        );
    }

    #[cfg(feature = "provider-openai")]
    #[tokio::test]
    async fn openai_http_requests_keep_single_owned_bearer() {
        let client =
            crate::openai_chat_completions::OpenAiChatCompletionsClient::official_with_params(
                "sk-real",
                "http://127.0.0.1:1/v1",
                "gpt-5.4",
            )
            .with_headers(HashMap::from([
                ("Authorization".to_string(), "Bearer smuggled".to_string()),
                ("Cookie".to_string(), "session=leak".to_string()),
                ("X-Gateway-Tenant".to_string(), "tenant-42".to_string()),
            ]));
        let request = client
            .authorize(reqwest::Client::new().get("http://127.0.0.1:1/v1/models"))
            .await
            .unwrap()
            .build()
            .unwrap();
        let auth: Vec<_> = request.headers().get_all("authorization").iter().collect();
        assert_eq!(auth, vec!["Bearer sk-real"]);
        assert!(request.headers().get("cookie").is_none());
        assert_eq!(
            request.headers().get("x-gateway-tenant").unwrap(),
            "tenant-42"
        );
    }
}
