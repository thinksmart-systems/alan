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

/// RAII guard that releases the macOS `IOPMAssertion` when dropped.
pub struct SleepAssertionGuard {
    status: SleepAssertionStatus,
    #[cfg(target_os = "macos")]
    assertion_id: Option<u32>,
}

impl std::fmt::Debug for SleepAssertionGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SleepAssertionGuard")
            .field("status", &self.status)
            .finish()
    }
}

impl SleepAssertionGuard {
    /// Acquire a sleep-prevention assertion if enabled, on macOS, and on AC power.
    pub fn acquire_for_remote_reachability(enabled: bool, reason: &str) -> Self {
        if !enabled {
            return Self {
                status: SleepAssertionStatus::Disabled,
                #[cfg(target_os = "macos")]
                assertion_id: None,
            };
        }

        #[cfg(target_os = "macos")]
        {
            if !macos_iokit::is_on_ac_power() {
                return Self {
                    status: SleepAssertionStatus::SkippedOnBattery,
                    assertion_id: None,
                };
            }
            match macos_iokit::create_prevent_idle_sleep_assertion(reason) {
                Ok(id) => Self {
                    status: SleepAssertionStatus::Active,
                    assertion_id: Some(id),
                },
                Err(error) => {
                    tracing::warn!(%error, "failed to acquire macOS IOPMAssertion for remote reachability");
                    Self {
                        status: SleepAssertionStatus::Disabled,
                        assertion_id: None,
                    }
                }
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = reason;
            Self {
                status: SleepAssertionStatus::UnsupportedPlatform,
            }
        }
    }

    /// Return the current sleep-assertion status.
    pub fn status(&self) -> SleepAssertionStatus {
        self.status.clone()
    }
}

impl Drop for SleepAssertionGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(id) = self.assertion_id.take() {
            macos_iokit::release_assertion(id);
        }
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
