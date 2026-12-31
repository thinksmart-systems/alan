#![deny(unsafe_code)]

pub mod browser;
mod chatgpt;
pub mod commandcode;
pub mod google;
pub mod opencode;
pub mod openrouter;
mod pkce;
mod storage;
#[cfg(test)]
mod test_http;
mod token_data;

pub use chatgpt::{
    BrowserLoginCompletion, BrowserLoginOptions, ChatgptAuthConfig, ChatgptAuthError,
    ChatgptAuthErrorKind, ChatgptAuthManager, ChatgptAuthSnapshot, ChatgptLoginSuccess,
    ChatgptRequestAuth, ChatgptTransientRefreshKind, ImportedChatgptTokenBundle,
    PendingBrowserLogin, new_chatgpt_session_id, parse_manual_browser_callback,
};
pub use storage::{
    ACCESS_TOKEN_REFRESH_WINDOW_SECS, AUTH_STORE_VERSION, AuthStorage, AuthStore,
    DEFAULT_CHATGPT_CREDENTIAL_ID, DEFAULT_GOOGLE_CREDENTIAL_ID, StoredChatgptAuth,
    StoredGoogleAuth, StoredOpencodeAuth,
};
pub use token_data::{
    ChatgptIdTokenInfo, ChatgptTokenData, parse_chatgpt_jwt_claims, parse_jwt_expiration,
};
