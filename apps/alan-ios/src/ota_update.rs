//! Lightweight in-app OTA update checker for `apps/alan-ios` (`itms-services://`).
//!
//! Fetches the explicitly configured HTTPS `manifest.plist`, validates
//! `bundle-identifier == crate::APP_ID` and the `software-package` asset URL,
//! compares `bundle-version` against the installed version, and constructs the
//! native iOS `itms-services://?action=download-manifest&url=...` URL so iOS
//! presents the overwrite-install prompt directly without requiring Safari.

use std::cmp::Ordering;
use std::sync::Once;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

static CRYPTO_PROVIDER_INIT: Once = Once::new();

/// Install `rustls`'s `ring` `CryptoProvider` as the process default once.
///
/// The app and Iroh share ring. Reqwest uses `rustls-no-provider`, so install
/// the process default before building any HTTPS client.
pub fn ensure_crypto_provider() {
    CRYPTO_PROVIDER_INIT.call_once(|| {
        #[allow(
            deprecated,
            reason = "iroh uses tls-ring; installing ring avoids linking aws-lc-rs on iOS cross-builds"
        )]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Environment variable configuring the HTTPS OTA `manifest.plist` URL.
pub const OTA_MANIFEST_URL_ENV: &str = "ALAN_IOS_OTA_MANIFEST_URL";

/// Optional `Info.plist` key written by `apps/alan-ios/scripts/ota-tailscale.sh`
/// when packaging an OTA build for a specific Tailscale Serve FQDN.
pub const OTA_MANIFEST_URL_INFO_KEY: &str = "AlanOtaManifestURL";

/// Running app version compiled into this binary (fallback when no iOS Info.plist bundle exists).
pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Return the installed app version: on iOS reads `CFBundleVersion` (or `CFBundleShortVersionString`)
/// from `NSBundle.mainBundle.infoDictionary` so `--version` packaging overrides are respected,
/// falling back to [`CURRENT_APP_VERSION`] on non-iOS hosts or when absent.
pub fn installed_app_version() -> String {
    #[cfg(target_os = "ios")]
    {
        if let Some(ver) =
            read_ios_info_plist_string(&["CFBundleVersion", "CFBundleShortVersionString"])
        {
            return ver;
        }
    }
    CURRENT_APP_VERSION.to_string()
}

#[cfg(target_os = "ios")]
fn read_ios_info_plist_string(keys: &[&str]) -> Option<String> {
    use objc2::msg_send;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::NSString;

    autoreleasepool(|_| {
        let bundle_cls = AnyClass::get(c"NSBundle")?;
        let ns_string_cls = AnyClass::get(c"NSString")?;
        // SAFETY: `NSBundle.mainBundle` and `infoDictionary` are standard Foundation APIs.
        let info: *mut AnyObject = unsafe {
            let main_bundle: *mut AnyObject = msg_send![bundle_cls, mainBundle];
            if main_bundle.is_null() {
                return None;
            }
            msg_send![main_bundle, infoDictionary]
        };
        if info.is_null() {
            return None;
        }
        for key in keys {
            let ns_key = NSString::from_str(key);
            // SAFETY: `info` is a non-null NSDictionary; `objectForKey:` returns nullable NSObject.
            let val: *mut AnyObject = unsafe { msg_send![info, objectForKey: &*ns_key] };
            if val.is_null() {
                continue;
            }
            // SAFETY: Verify `val` is an `NSString` before sending `UTF8String`.
            let is_ns_string: Bool = unsafe { msg_send![val, isKindOfClass: ns_string_cls] };
            if !is_ns_string.as_bool() {
                continue;
            }
            // SAFETY: Verified `val` is an `NSString`; `UTF8String` returns a NUL-terminated
            // UTF-8 C string valid for the enclosing autoreleasepool scope.
            let cstr_ptr: *const std::ffi::c_char = unsafe { msg_send![val, UTF8String] };
            if cstr_ptr.is_null() {
                continue;
            }
            // SAFETY: Non-null UTF8String pointer, still in its autorelease pool.
            if let Ok(raw) = unsafe { std::ffi::CStr::from_ptr(cstr_ptr) }.to_str() {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    })
}

/// Parsed fields from an Apple OTA `manifest.plist`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtaManifest {
    pub bundle_identifier: String,
    pub bundle_version: String,
    pub title: String,
    pub ipa_url: String,
}

/// UI-facing state for the in-app OTA update check flow.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    /// No in-app update source (for example, a TestFlight build).
    Unconfigured,
    #[default]
    Idle,
    Checking,
    UpToDate {
        current_version: String,
    },
    Available {
        latest_version: String,
        install_url: String,
    },
    Error(String),
}

/// Return the explicitly configured OTA manifest URL (`ALAN_IOS_OTA_MANIFEST_URL` env var
/// or `Info.plist` `AlanOtaManifestURL` on iOS), or `None` when unconfigured.
pub fn configured_manifest_url() -> Option<String> {
    if let Ok(value) = std::env::var(OTA_MANIFEST_URL_ENV) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    #[cfg(target_os = "ios")]
    {
        if let Some(value) = read_ios_info_plist_string(&[OTA_MANIFEST_URL_INFO_KEY]) {
            return Some(value);
        }
    }
    None
}

/// Parse an Apple OTA `manifest.plist` XML document into [`OtaManifest`].
pub fn parse_manifest_plist(xml: &str) -> Result<OtaManifest> {
    let bundle_identifier = extract_plist_string(xml, "bundle-identifier")
        .context("manifest.plist missing metadata.bundle-identifier")?;
    let bundle_version = extract_plist_string(xml, "bundle-version")
        .context("manifest.plist missing metadata.bundle-version")?;
    let title = extract_plist_string(xml, "title").unwrap_or_else(|| "Alan".to_string());
    let ipa_url = extract_software_package_url(xml)
        .context("manifest.plist missing software-package asset url")?;

    ensure!(
        bundle_identifier == crate::APP_ID,
        "manifest.plist bundle-identifier `{bundle_identifier}` does not match `{}`",
        crate::APP_ID
    );
    ensure!(
        !bundle_version.trim().is_empty(),
        "manifest.plist has empty bundle-version"
    );
    ensure!(
        ipa_url.starts_with("https://"),
        "manifest.plist software-package url must use https://"
    );

    Ok(OtaManifest {
        bundle_identifier,
        bundle_version,
        title,
        ipa_url,
    })
}

/// Return `true` when `candidate` is strictly newer than `current` using SemVer ordering.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let Ok(cur) = parse_semver(current) else {
        return false;
    };
    let Ok(cand) = parse_semver(candidate) else {
        return false;
    };
    compare_semver(&cand, &cur) == Ordering::Greater
}

/// Build an iOS `itms-services://?action=download-manifest&url=...` install URL
/// with a percent-encoded HTTPS manifest URL.
pub fn build_itms_services_url(manifest_url: &str) -> Result<String> {
    let trimmed = manifest_url.trim();
    ensure!(
        trimmed.starts_with("https://") && trimmed.len() > "https://".len(),
        "OTA manifest URL must be a valid https:// URL"
    );
    Ok(format!(
        "itms-services://?action=download-manifest&url={}",
        percent_encode_query_value(trimmed)
    ))
}

/// Fetch and parse the remote OTA `manifest.plist` over HTTPS.
pub async fn fetch_manifest(manifest_url: &str) -> Result<OtaManifest> {
    ensure_crypto_provider();
    let trimmed = manifest_url.trim();
    ensure!(
        trimmed.starts_with("https://"),
        "OTA manifest URL must start with https://"
    );
    let builder = reqwest::Client::builder();
    // Keep loopback OTA tests local even on hosts with a system HTTPS proxy.
    #[cfg(test)]
    let builder = builder.no_proxy();
    let client = builder
        .timeout(Duration::from_secs(15))
        .build()
        .context("build HTTPS client for OTA manifest check")?;
    let response = client
        .get(trimmed)
        .send()
        .await
        .context("Server unreachable.")?;
    let status = response.status();
    if !status.is_success() {
        bail!("OTA manifest request failed with HTTP {}", status.as_u16());
    }
    let body = response
        .text()
        .await
        .context("read OTA manifest response body")?;
    parse_manifest_plist(&body)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

fn parse_semver(raw: &str) -> Result<SemVer> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = cleaned.split('+').next().unwrap_or(cleaned);
    let (core, pre) = match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre.to_string())),
        _ => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts
        .next()
        .context("missing major version")?
        .parse::<u64>()
        .context("invalid major version")?;
    let minor = parts
        .next()
        .unwrap_or("0")
        .parse::<u64>()
        .context("invalid minor version")?;
    let patch = parts
        .next()
        .unwrap_or("0")
        .parse::<u64>()
        .context("invalid patch version")?;
    if parts.next().is_some() {
        bail!("too many version components in `{raw}`");
    }
    Ok(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_semver(a: &SemVer, b: &SemVer) -> Ordering {
    (a.major, a.minor, a.patch)
        .cmp(&(b.major, b.minor, b.patch))
        .then_with(|| match (&a.pre, &b.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(ap), Some(bp)) => compare_prerelease(ap, bp),
        })
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ai), Some(bi)) => {
                let ord = match (ai.parse::<u64>(), bi.parse::<u64>()) {
                    (Ok(an), Ok(bn)) => an.cmp(&bn),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => ai.cmp(bi),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn extract_software_package_url(xml: &str) -> Option<String> {
    let assets_key = "<key>assets</key>";
    let after_assets = &xml[xml.find(assets_key)? + assets_key.len()..];
    let array_open = after_assets.find("<array>")? + "<array>".len();
    let after_array = &after_assets[array_open..];
    let array_close = after_array.find("</array>")?;
    let assets_body = &after_array[..array_close];

    let mut cursor = assets_body;
    while let Some(dict_start) = cursor.find("<dict>") {
        let inner = &cursor[dict_start + "<dict>".len()..];
        let Some(dict_end) = inner.find("</dict>") else {
            break;
        };
        let dict_body = &inner[..dict_end];
        if extract_plist_string(dict_body, "kind").as_deref() == Some("software-package") {
            return extract_plist_string(dict_body, "url");
        }
        cursor = &inner[dict_end + "</dict>".len()..];
    }
    None
}

fn extract_plist_string(xml: &str, key: &str) -> Option<String> {
    let key_tag = format!("<key>{key}</key>");
    let start = xml.find(&key_tag)? + key_tag.len();
    let rest = &xml[start..];
    let str_open = rest.find("<string>")? + "<string>".len();
    let after_open = &rest[str_open..];
    let str_close = after_open.find("</string>")?;
    Some(xml_unescape(after_open[..str_close].trim()))
}

fn xml_unescape(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn percent_encode_query_value(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>items</key><array><dict>
<key>assets</key><array><dict><key>kind</key><string>software-package</string><key>url</key><string>https://ota.example.test/alan-ios.ipa</string></dict></array>
<key>metadata</key><dict><key>bundle-identifier</key><string>systems.thinksmart.alan.ios</string><key>bundle-version</key><string>0.2.0</string><key>kind</key><string>software</string><key>title</key><string>Alan &amp; &amp;lt;Friends&amp;gt;</string></dict>
</dict></array></dict></plist>"#;

    #[test]
    fn parses_manifest_plist_and_unescapes_entities_once() {
        let parsed = parse_manifest_plist(SAMPLE_MANIFEST).expect("valid manifest");
        assert_eq!(parsed.bundle_identifier, crate::APP_ID);
        assert_eq!(parsed.bundle_version, "0.2.0");
        assert_eq!(parsed.title, "Alan & &lt;Friends&gt;");
        assert_eq!(parsed.ipa_url, "https://ota.example.test/alan-ios.ipa");
    }

    #[test]
    fn rejects_manifest_with_mismatched_bundle_identifier() {
        let foreign = SAMPLE_MANIFEST.replace(crate::APP_ID, "com.attacker.spoofed");
        let err = parse_manifest_plist(&foreign).expect_err("wrong bundle id must fail");
        assert!(err.to_string().contains("bundle-identifier"), "{err}");
    }

    #[test]
    fn scopes_url_extraction_strictly_to_software_package_asset_dict() {
        let multi_asset = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>items</key><array><dict>
<key>assets</key><array>
  <dict><key>kind</key><string>display-image</string><key>url</key><string>https://ota.example.test/icon-57.png</string></dict>
  <dict><key>url</key><string>https://ota.example.test/real-alan.ipa</string><key>kind</key><string>software-package</string></dict>
</array>
<key>metadata</key><dict><key>bundle-identifier</key><string>systems.thinksmart.alan.ios</string><key>bundle-version</key><string>0.3.0</string><key>title</key><string>Alan</string></dict>
</dict></array></dict></plist>"#;
        let parsed = parse_manifest_plist(multi_asset).expect("multi-asset manifest");
        assert_eq!(parsed.ipa_url, "https://ota.example.test/real-alan.ipa");

        let icon_only = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>items</key><array><dict>
<key>assets</key><array>
  <dict><key>kind</key><string>display-image</string><key>url</key><string>https://ota.example.test/icon-57.png</string></dict>
</array>
<key>metadata</key><dict><key>bundle-identifier</key><string>systems.thinksmart.alan.ios</string><key>bundle-version</key><string>0.3.0</string><key>title</key><string>Alan</string></dict>
</dict></array></dict></plist>"#;
        assert!(
            parse_manifest_plist(icon_only).is_err(),
            "manifest without software-package dict must fail closed"
        );
    }

    #[test]
    fn rejects_manifest_with_non_https_ipa_url() {
        let insecure = SAMPLE_MANIFEST.replace("https://", "http://");
        assert!(parse_manifest_plist(&insecure).is_err());
    }

    #[test]
    fn configured_manifest_url_defaults_to_none_when_unset() {
        if std::env::var_os(OTA_MANIFEST_URL_ENV).is_none() {
            assert_eq!(configured_manifest_url(), None);
        }
    }

    #[test]
    fn compares_semver_versions_accurately() {
        assert!(is_newer_version("0.1.0", "0.1.1"));
        assert!(is_newer_version("0.1.1", "0.2.0"));
        assert!(is_newer_version("0.1.9", "0.1.10"));
        assert!(is_newer_version("0.2.0-rc1", "0.2.0"));
        assert!(is_newer_version("0.2.0-rc.9", "0.2.0-rc.10"));
        assert!(!is_newer_version("0.2.0-rc.10", "0.2.0-rc.9"));
        assert!(is_newer_version("0.2.0-alpha.1", "0.2.0-alpha.beta"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc1"));
        assert!(!is_newer_version("0.1.0", "not-a-version"));
    }

    #[test]
    fn builds_percent_encoded_itms_services_url() {
        let manifest_url = "https://ota.example.test/manifest.plist";
        let url = build_itms_services_url(manifest_url).expect("itms url");
        assert_eq!(
            url,
            "itms-services://?action=download-manifest&url=https%3A%2F%2Fota.example.test%2Fmanifest.plist"
        );
        assert!(build_itms_services_url("http://example.com/manifest.plist").is_err());
    }

    #[test]
    fn reqwest_client_builds_without_rustls_crypto_provider_panic() {
        ensure_crypto_provider();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build();
        assert!(
            client.is_ok(),
            "reqwest::Client::builder().build() must succeed after ensure_crypto_provider: {client:?}"
        );
    }
}
