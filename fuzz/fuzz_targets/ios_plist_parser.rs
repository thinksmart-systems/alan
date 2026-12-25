#![no_main]

use libfuzzer_sys::fuzz_target;

pub(crate) const APP_ID: &str = "systems.thinksmart.alan.ios";

#[allow(
    dead_code,
    reason = "fuzz target exercises the pure plist, semver, and URL parsers from apps/alan-ios/src/ota_update.rs"
)]
#[path = "../../apps/alan-ios/src/ota_update.rs"]
mod ota_update;

fuzz_target!(|data: &[u8]| {
    if data.len() > 16 * 1024 {
        return;
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };

    // 1. Direct raw XML / plist fuzzing.
    if let Ok(manifest) = ota_update::parse_manifest_plist(text) {
        assert_eq!(manifest.bundle_identifier, APP_ID);
        assert!(manifest.ipa_url.starts_with("https://"));
        assert!(!manifest.bundle_version.trim().is_empty());
    }

    // 2. Structured plist envelope to exercise entity unescaping and asset dict parsing deeply.
    let wrapped = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <plist version=\"1.0\"><dict><key>items</key><array><dict>\
         <key>assets</key><array><dict><key>kind</key><string>software-package</string>\
         <key>url</key><string>{text}</string></dict></array>\
         <key>metadata</key><dict><key>bundle-identifier</key><string>{APP_ID}</string>\
         <key>bundle-version</key><string>{text}</string>\
         <key>title</key><string>{text}</string></dict>\
         </dict></array></dict></plist>"
    );
    if let Ok(manifest) = ota_update::parse_manifest_plist(&wrapped) {
        assert_eq!(manifest.bundle_identifier, APP_ID);
        assert!(manifest.ipa_url.starts_with("https://"));
    }

    // 3. SemVer ordering invariants (irreflexivity + asymmetry).
    let (v1, v2) = match text.split_once('\n') {
        Some((a, b)) => (a, b),
        None => (text, "0.2.3"),
    };
    assert!(
        !ota_update::is_newer_version(v1, v1),
        "is_newer_version must be strictly irreflexive for `{v1}`"
    );
    if ota_update::is_newer_version(v1, v2) {
        assert!(
            !ota_update::is_newer_version(v2, v1),
            "is_newer_version must be asymmetric for `{v1}` vs `{v2}`"
        );
    }

    // 4. itms-services:// URL builder invariant.
    if let Ok(itms) = ota_update::build_itms_services_url(text) {
        assert!(
            itms.starts_with("itms-services://?action=download-manifest&url=https%3A%2F%2F"),
            "unexpected itms-services URL: {itms}"
        );
    }
});
