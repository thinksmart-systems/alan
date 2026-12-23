//! macOS AC power idle-sleep prevention (`IOPMAssertion`) for Remote Reachability.
//!
//! When Remote Reachability is explicitly enabled on a host Mac on AC power,
//! acquires `PreventUserIdleSystemSleep` and releases it cleanly on `Drop`.

/// Observable status of the host's idle-sleep prevention assertion.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SleepAssertionStatus {
    /// macOS `IOPMAssertion` (`PreventUserIdleSystemSleep`) is actively held.
    Active,
    /// Skipped because the host is running on battery power (not AC).
    SkippedOnBattery,
    /// Skipped because caller disabled sleep assertion.
    Disabled,
    /// Platform does not support macOS `IOPMAssertion`.
    UnsupportedPlatform,
}

#[cfg(not(target_os = "macos"))]
use std::sync::Mutex;
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex};
#[cfg(target_os = "macos")]
use std::time::Duration;

#[cfg(target_os = "macos")]
const AC_POLL_INTERVAL: Duration = Duration::from_secs(15);

#[cfg(target_os = "macos")]
struct MacSleepState {
    status: SleepAssertionStatus,
    assertion_id: Option<u32>,
}

/// RAII guard that manages the macOS AC `IOPMAssertion`, rechecking power-source
/// transitions so plugging into AC acquires the assertion and unplugging releases it.
pub struct SleepAssertionGuard {
    #[cfg(not(target_os = "macos"))]
    status: Mutex<SleepAssertionStatus>,
    #[cfg(target_os = "macos")]
    state: Arc<Mutex<MacSleepState>>,
    #[cfg(target_os = "macos")]
    watcher: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl std::fmt::Debug for SleepAssertionGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SleepAssertionGuard")
            .field("status", &self.status())
            .finish()
    }
}

impl SleepAssertionGuard {
    /// Acquire a sleep-prevention assertion if enabled, on macOS, and on AC power.
    ///
    /// When enabled on macOS inside a Tokio runtime, observes power-source changes
    /// so transitioning from battery to AC acquires the assertion automatically.
    pub fn acquire_for_remote_reachability(enabled: bool, reason: &str) -> Self {
        if !enabled {
            return Self {
                #[cfg(not(target_os = "macos"))]
                status: Mutex::new(SleepAssertionStatus::Disabled),
                #[cfg(target_os = "macos")]
                state: Arc::new(Mutex::new(MacSleepState {
                    status: SleepAssertionStatus::Disabled,
                    assertion_id: None,
                })),
                #[cfg(target_os = "macos")]
                watcher: Mutex::new(None),
            };
        }

        #[cfg(target_os = "macos")]
        {
            let state = Arc::new(Mutex::new(MacSleepState {
                status: SleepAssertionStatus::SkippedOnBattery,
                assertion_id: None,
            }));
            reconcile_macos_assertion(&state, reason);

            let watcher = tokio::runtime::Handle::try_current().ok().map(|handle| {
                let state_bg = Arc::clone(&state);
                let reason_bg = reason.to_string();
                handle.spawn(async move {
                    let mut ticker = tokio::time::interval(AC_POLL_INTERVAL);
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    ticker.tick().await;
                    loop {
                        ticker.tick().await;
                        reconcile_macos_assertion(&state_bg, &reason_bg);
                    }
                })
            });

            Self {
                state,
                watcher: Mutex::new(watcher),
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = reason;
            Self {
                status: Mutex::new(SleepAssertionStatus::UnsupportedPlatform),
            }
        }
    }

    /// Return the current sleep-assertion status.
    pub fn status(&self) -> SleepAssertionStatus {
        #[cfg(target_os = "macos")]
        {
            self.state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .status
                .clone()
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.status
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        }
    }

    /// Immediately release any held power assertion and stop background AC polling.
    pub fn release(&self) {
        #[cfg(target_os = "macos")]
        {
            if let Some(handle) = self
                .watcher
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
            {
                handle.abort();
            }
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(id) = guard.assertion_id.take() {
                macos_iokit::release_assertion(id);
            }
            guard.status = SleepAssertionStatus::Disabled;
        }
        #[cfg(not(target_os = "macos"))]
        {
            *self.status.lock().unwrap_or_else(|p| p.into_inner()) = SleepAssertionStatus::Disabled;
        }
    }
}

impl Drop for SleepAssertionGuard {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(target_os = "macos")]
fn reconcile_macos_assertion(state: &Arc<Mutex<MacSleepState>>, reason: &str) {
    let on_ac = macos_iokit::is_on_ac_power();
    let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
    match (on_ac, guard.assertion_id) {
        (true, None) => match macos_iokit::create_prevent_idle_sleep_assertion(reason) {
            Ok(id) => {
                guard.assertion_id = Some(id);
                guard.status = SleepAssertionStatus::Active;
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "failed to acquire macOS IOPMAssertion for remote reachability"
                );
                guard.status = SleepAssertionStatus::Disabled;
            }
        },
        (false, Some(id)) => {
            macos_iokit::release_assertion(id);
            guard.assertion_id = None;
            guard.status = SleepAssertionStatus::SkippedOnBattery;
        }
        (false, None) => {
            guard.status = SleepAssertionStatus::SkippedOnBattery;
        }
        (true, Some(_)) => {}
    }
}

#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "macOS IOKit IOPMAssertionCreateWithName / IOPMAssertionRelease and power-source FFI"
)]
mod macos_iokit {
    use std::ffi::{CString, c_char, c_void};

    type CFStringRef = *const c_void;
    type CFTypeRef = *const c_void;
    type IOPMAssertionID = u32;
    type IOReturn = i32;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;
    const K_IO_RETURN_SUCCESS: IOReturn = 0;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFStringCompare(
            the_string1: CFStringRef,
            the_string2: CFStringRef,
            compare_options: usize,
        ) -> isize;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: CFStringRef,
            assertion_level: u32,
            assertion_name: CFStringRef,
            assertion_id: *mut IOPMAssertionID,
        ) -> IOReturn;
        fn IOPMAssertionRelease(assertion_id: IOPMAssertionID) -> IOReturn;
        fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
        fn IOPSGetProvidingPowerSourceType(snapshot: CFTypeRef) -> CFStringRef;
    }

    struct CfOwned(CFTypeRef);

    impl Drop for CfOwned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was created by a CoreFoundation Create/Copy function.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn make_cf_string(text: &str) -> anyhow::Result<CfOwned> {
        let cstr = CString::new(text).map_err(|_| anyhow::anyhow!("interior NUL in CFString"))?;
        // SAFETY: `cstr` is a valid NUL-terminated UTF-8 string.
        let ptr = unsafe {
            CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        };
        anyhow::ensure!(!ptr.is_null(), "CFStringCreateWithCString returned null");
        Ok(CfOwned(ptr))
    }

    pub fn is_on_ac_power() -> bool {
        // SAFETY: `IOPSCopyPowerSourcesInfo` returns a retained CFTypeRef or NULL (e.g. desktop Mac / headless).
        let snapshot = unsafe { IOPSCopyPowerSourcesInfo() };
        if snapshot.is_null() {
            // Desktop Macs without battery telemetry are AC-powered.
            return true;
        }
        let _guard = CfOwned(snapshot);
        // SAFETY: `snapshot` is non-null and valid until `_guard` drops.
        let source_type = unsafe { IOPSGetProvidingPowerSourceType(snapshot) };
        if source_type.is_null() {
            return true;
        }
        let Ok(ac_label) = make_cf_string("AC Power") else {
            return true;
        };
        // SAFETY: both `source_type` and `ac_label.0` are valid CFStringRef values.
        unsafe { CFStringCompare(source_type, ac_label.0, 0) == 0 }
    }

    pub fn create_prevent_idle_sleep_assertion(reason: &str) -> anyhow::Result<IOPMAssertionID> {
        let assertion_type = make_cf_string("PreventUserIdleSystemSleep")?;
        let assertion_name = make_cf_string(reason)?;
        let mut id: IOPMAssertionID = 0;
        // SAFETY: `assertion_type`, `assertion_name` are valid CFStringRefs and `id` is a valid out-pointer.
        let rc = unsafe {
            IOPMAssertionCreateWithName(
                assertion_type.0,
                K_IOPM_ASSERTION_LEVEL_ON,
                assertion_name.0,
                &mut id,
            )
        };
        anyhow::ensure!(
            rc == K_IO_RETURN_SUCCESS,
            "IOPMAssertionCreateWithName failed with IOReturn {rc}"
        );
        Ok(id)
    }

    pub fn release_assertion(id: IOPMAssertionID) {
        // SAFETY: `id` was obtained from a successful `IOPMAssertionCreateWithName` call.
        let _ = unsafe { IOPMAssertionRelease(id) };
    }
}
