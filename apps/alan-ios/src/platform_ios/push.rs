//! APNs callbacks come from NSH's existing application and notification delegates.

use std::sync::OnceLock;

use tokio::sync::watch;

type TokenSlot = watch::Sender<Option<String>>;

fn token_slot() -> &'static TokenSlot {
    static TOKEN: OnceLock<TokenSlot> = OnceLock::new();
    TOKEN.get_or_init(|| watch::channel(None).0)
}

/// Record the latest native callback even when no registration is currently waiting.
pub fn record_registered_apns_token(raw_token_bytes: &[u8]) -> anyhow::Result<String> {
    let token = super::validate_apns_token(&hex::encode(raw_token_bytes));
    token_slot().send_replace(token.as_ref().ok().cloned());
    token
}

/// Return the latest device token. This alone does not indicate notification consent.
pub fn current_registered_apns_token() -> Option<String> {
    token_slot().borrow().clone()
}

#[cfg(any(target_os = "ios", test))]
async fn register(
    tokens: &TokenSlot,
    request: impl FnOnce(),
    timeout: std::time::Duration,
    authorize: impl AsyncFnOnce() -> bool,
) -> Option<String> {
    // Subscribe first so an immediate callback cannot be lost. Never reuse an old
    // value after registration fails, even if a previous launch was authorized.
    let mut result = tokens.subscribe();
    request();
    tokio::time::timeout(timeout, result.changed())
        .await
        .ok()?
        .ok()?;
    result.borrow().as_ref()?;
    if !authorize().await {
        return None;
    }
    // The token may have rotated, or registration failed, while the sheet was up.
    result.borrow().clone()
}

#[cfg(target_os = "ios")]
pub use native::{
    await_apns_registration, install_apns_observer, install_wake_notification_handler,
};

#[cfg(target_os = "ios")]
mod native {
    use std::time::Duration;

    use block2::RcBlock;
    use nsh_platform_apple::notifications::{
        self, ForeignNotification, ForeignNotificationHandler,
    };
    use nsh_platform_ios::ApplicationEvent;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::NSError;

    /// Install before NSH selects the UIApplicationDelegate class in run_app.
    pub fn install_apns_observer() {
        nsh_platform_ios::on_application_event(|event| match event {
            ApplicationEvent::RegisteredForRemoteNotifications { device_token, .. } => {
                let _ = super::record_registered_apns_token(device_token);
            }
            ApplicationEvent::FailedToRegisterForRemoteNotifications { .. } => {
                super::token_slot().send_replace(None);
            }
            _ => {}
        });
    }

    struct WakeHandler;

    impl ForeignNotificationHandler for WakeHandler {
        fn pressed(&self, notification: &ForeignNotification) {
            let raw = notification.user_info.to_string();
            if super::super::parse_apns_user_info(&raw).is_ok() {
                crate::dispatch_wake_notification(raw);
            }
        }
    }

    /// Install after registering the app dispatcher. NSH immediately drains
    /// presses queued while the app was starting, including cold launches.
    pub fn install_wake_notification_handler() {
        on_main(|| notifications::set_foreign_handler(WakeHandler));
    }

    /// Missing entitlements, temporary APNs failures and denied alerts must
    /// leave ordinary pairing available, without sharing a device token.
    pub async fn await_apns_registration() -> Option<String> {
        super::register(
            super::token_slot(),
            || on_main(request_token),
            Duration::from_secs(6),
            authorize_notifications,
        )
        .await
    }

    fn request_token() {
        let Some(app) = AnyClass::get(c"UIApplication") else {
            return;
        };
        // SAFETY: Called on the main queue; both selectors are UIKit APIs.
        unsafe {
            let shared: *mut AnyObject = msg_send![app, sharedApplication];
            if !shared.is_null() {
                let _: () = msg_send![shared, registerForRemoteNotifications];
            }
        }
    }

    async fn authorize_notifications() -> bool {
        // Only ask after registration succeeded, so builds without aps-environment
        // never prompt for push access they cannot use.
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        on_main(move || {
            let Some(class) = AnyClass::get(c"UNUserNotificationCenter") else {
                return;
            };
            let tx = tx.clone();
            let done = RcBlock::new(move |granted: Bool, error: *mut NSError| {
                let _ = tx.try_send(granted.as_bool() && error.is_null());
            });
            const BADGE_SOUND_ALERT: usize = 1 | 2 | 4;
            // SAFETY: NSH loads UserNotifications at launch. The completion block
            // has the documented (BOOL, NSError *) signature and is copied by iOS.
            unsafe {
                let center: *mut AnyObject = msg_send![class, currentNotificationCenter];
                if !center.is_null() {
                    let _: () = msg_send![center,
                        requestAuthorizationWithOptions: BADGE_SOUND_ALERT,
                        completionHandler: &*done
                    ];
                }
            }
        });
        matches!(
            tokio::time::timeout(Duration::from_secs(30), rx.recv()).await,
            Ok(Some(true))
        )
    }

    fn on_main(action: impl Fn() + Send + 'static) {
        objc2::rc::autoreleasepool(|_| {
            let Some(queue) = AnyClass::get(c"NSOperationQueue") else {
                return;
            };
            let block = RcBlock::new(action);
            // SAFETY: Both are thread-safe Foundation APIs. The main queue copies
            // the block before returning, and the closure owns its captures.
            unsafe {
                let main: *mut AnyObject = msg_send![queue, mainQueue];
                if !main.is_null() {
                    let _: () = msg_send![main, addOperationWithBlock: &*block];
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn waits_for_a_delayed_native_callback_before_authorizing() {
        let tokens = watch::channel(None).0;
        let result = register(&tokens, || {}, Duration::from_secs(1), async || true);
        let callback = async {
            tokio::task::yield_now().await;
            tokens.send_replace(Some("delayed".into()));
        };
        let (received, ()) = tokio::join!(result, callback);
        assert_eq!(received.as_deref(), Some("delayed"));
    }

    #[tokio::test]
    async fn immediate_callback_and_rotation_during_permission_are_observed() {
        let tokens = watch::channel(None).0;
        let result = register(
            &tokens,
            || {
                tokens.send_replace(Some("first".into()));
            },
            Duration::from_secs(1),
            async || {
                tokens.send_replace(Some("rotated".into()));
                true
            },
        )
        .await;
        assert_eq!(result.as_deref(), Some("rotated"));
    }

    #[tokio::test]
    async fn failure_or_timeout_never_prompts_or_reuses_cached_token() {
        let tokens = watch::channel(Some("stale".into())).0;
        let no_prompt = async || panic!("registration did not succeed");
        assert_eq!(
            register(&tokens, || {}, Duration::ZERO, no_prompt).await,
            None
        );
        let result = register(
            &tokens,
            || {
                tokens.send_replace(None);
            },
            Duration::from_secs(1),
            no_prompt,
        )
        .await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn denied_notifications_do_not_share_a_registered_token() {
        let tokens = watch::channel(None).0;
        let result = register(
            &tokens,
            || {
                tokens.send_replace(Some("registered".into()));
            },
            Duration::from_secs(1),
            async || false,
        )
        .await;
        assert_eq!(result, None);
    }
}
