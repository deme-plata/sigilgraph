//! The Android panel: the SIGIL wallet app for phones, shown beside the window.
//!
//! It reads the release channel's signed manifest (`sigil-wallet-latest.json`) and its key-2
//! signature (`.sig2`), checks the signature exactly as sigil-top's updater checks its own
//! manifest (ed25519 over the EXACT bytes, 128-hex, pinned key 2), and draws the APK's link
//! as a QR code a phone camera can open.
//!
//! The rule that matters: the QR code is drawn ONLY when the signature verifies. A manifest
//! that does not verify, or one whose signature cannot be fetched, is shown as a problem and
//! gives nothing to scan — a QR code is an instruction to install software, and Glass will not
//! hand one out on the strength of an unsigned answer.
//!
//! Glass still only looks: it downloads no APK and installs nothing. The phone downloads from
//! the link, and Android itself checks the app's signing certificate on every update.

use std::time::Duration;

use serde::Deserialize;

/// SIGIL release signing key 2 (ed25519), in use since 2026-10-23. The same 32 bytes as
/// `RELEASE_SIGN_PUBKEY_HEX` in sigil-top's `release.rs` and the key the phone app trusts.
pub const RELEASE_KEY2_HEX: &str = "a78061cfb9e2b2cdd5e876da5d737ba0edce6ef77ba3b91e83acb892741225ae";

/// Where the release channel lives. `SIGIL_GLASS_RELEASES` points elsewhere (tests only).
pub const DEFAULT_RELEASES: &str = "https://sigilgraph.org/downloads";

const MANIFEST: &str = "sigil-wallet-latest.json";

/// What the manifest says about the phone app (only the fields the panel shows).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct AndroidRelease {
    pub version: String,
    #[serde(rename = "versionCode", default)]
    pub version_code: u64,
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(rename = "minSdk", default)]
    pub min_sdk: u32,
    #[serde(default)]
    pub notes: String,
}

/// What one look at the release channel found.
#[derive(Debug, Clone, PartialEq)]
pub enum Look {
    /// The manifest verifies against key 2: safe to show, QR included.
    Verified(AndroidRelease),
    /// Something is wrong; the sentence says what, for the person reading the panel.
    Problem(String),
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    hexn::<32>(s)
}

fn hexn<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.trim();
    if s.len() != N * 2 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Does `sig_hex` (128 hex) sign exactly `body` under release key 2? Pure, so tests can pin it
/// with the real published manifest and signature.
pub fn signature_ok(body: &[u8], sig_hex: &str) -> bool {
    let (Some(pk), Some(sig)) = (hex32(RELEASE_KEY2_HEX), hexn::<64>(sig_hex)) else {
        return false;
    };
    match ed25519_dalek::VerifyingKey::from_bytes(&pk) {
        Ok(vk) => {
            use ed25519_dalek::Verifier;
            vk.verify(body, &ed25519_dalek::Signature::from_bytes(&sig)).is_ok()
        }
        Err(_) => false,
    }
}

/// Judge one manifest + signature pair (no network): the whole decision, testable.
pub fn judge(body: &[u8], sig_hex: Option<&str>) -> Look {
    let Some(sig) = sig_hex else {
        return Look::Problem("The release channel did not give its signature, so this cannot be checked. No QR code is shown.".into());
    };
    if !signature_ok(body, sig) {
        return Look::Problem("The app's release notice does NOT carry a valid SIGIL signature. Do not install from it. No QR code is shown.".into());
    }
    let rel: AndroidRelease = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => return Look::Problem(format!("The signed release notice could not be read ({e}).")),
    };
    // A signed notice still has to point somewhere a phone can safely fetch from.
    if !rel.url.starts_with("https://") || !rel.url.to_lowercase().ends_with(".apk") {
        return Look::Problem("The signed release notice does not point at an https:// .apk link. No QR code is shown.".into());
    }
    Look::Verified(rel)
}

/// Ask the release channel (blocking; call it off the UI thread).
pub fn look() -> Look {
    let base = std::env::var("SIGIL_GLASS_RELEASES").unwrap_or_else(|_| DEFAULT_RELEASES.to_string());
    let base = base.trim_end_matches('/');
    let http = match reqwest::blocking::Client::builder()
        .user_agent(concat!("sigil-glass/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(h) => h,
        Err(e) => return Look::Problem(format!("Could not start a connection ({e}).")),
    };
    let get = |url: String| -> Result<Vec<u8>, String> {
        let r = http.get(&url).send().map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status().as_u16()));
        }
        r.bytes().map(|b| b.to_vec()).map_err(|e| e.to_string())
    };
    let body = match get(format!("{base}/{MANIFEST}")) {
        Ok(b) => b,
        Err(e) => return Look::Problem(format!("Could not reach the release channel ({e}). Try again when online.")),
    };
    let sig = get(format!("{base}/{MANIFEST}.sig2")).ok().map(|b| String::from_utf8_lossy(&b).trim().to_string());
    judge(&body, sig.as_deref())
}

/// "Android 8.0 or newer" for the manifest's minimum SDK level.
pub fn needs(min_sdk: u32) -> String {
    let v = match min_sdk {
        0 => return "any Android version".into(),
        21 => "5.0",
        22 => "5.1",
        23 => "6",
        24 => "7.0",
        25 => "7.1",
        26 => "8.0",
        27 => "8.1",
        28 => "9",
        29 => "10",
        30 => "11",
        31 => "12",
        32 => "12L",
        33 => "13",
        34 => "14",
        35 => "15",
        36 => "16",
        n => return format!("Android API level {n} or newer"),
    };
    format!("Android {v} or newer")
}

/// "24.7 MB" (decimal megabytes, as phones and browsers show sizes).
pub fn size(bytes: u64) -> String {
    if bytes == 0 {
        return "—".into();
    }
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// The QR code for `text` as black modules on white, with the standard 4-module quiet zone,
/// `scale` pixels per module. Error correction M (15 %), enough for a screen photographed
/// at an angle.
pub fn qr_pixels(text: &str, scale: u32) -> Option<(u32, Vec<u8>)> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).ok()?;
    let n = code.width() as u32;
    let quiet = 4u32;
    let side = (n + 2 * quiet) * scale;
    let colors = code.to_colors();
    let mut rgba = vec![255u8; (side * side * 4) as usize];
    for my in 0..n {
        for mx in 0..n {
            if colors[(my * n + mx) as usize] == qrcode::Color::Dark {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = (mx + quiet) * scale + dx;
                        let y = (my + quiet) * scale + dy;
                        let i = ((y * side + x) * 4) as usize;
                        rgba[i..i + 3].copy_from_slice(&[0, 0, 0]);
                    }
                }
            }
        }
    }
    Some((side, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The real channel files as published for Android 1.13.8 (copied 2026-12-04 from
    // sigilgraph.org/downloads), so the key and the format are pinned by real signatures.
    const LIVE: &[u8] = include_bytes!("../tests/fixtures/android/sigil-wallet-latest.json");
    const LIVE_SIG2: &str = include_str!("../tests/fixtures/android/sigil-wallet-latest.json.sig2");
    const LIVE_SIG1: &str = include_str!("../tests/fixtures/android/sigil-wallet-latest.json.sig");

    #[test]
    fn the_published_manifest_verifies_under_key_2() {
        match judge(LIVE, Some(LIVE_SIG2)) {
            Look::Verified(r) => {
                assert_eq!(r.version, "1.13.8");
                assert_eq!(r.version_code, 80);
                assert!(r.url.starts_with("https://sigilgraph.org/downloads/") && r.url.ends_with(".apk"));
                assert_eq!(r.sha256.len(), 64);
            }
            other => panic!("the real manifest must verify: {other:?}"),
        }
    }

    #[test]
    fn one_changed_byte_is_refused_and_gives_no_qr() {
        let mut body = LIVE.to_vec();
        let i = body.windows(6).position(|w| w == b"1.13.8").expect("version in manifest");
        body[i + 5] = b'9'; // "1.13.9": a newer-looking version nobody signed
        assert!(matches!(judge(&body, Some(LIVE_SIG2)), Look::Problem(_)));
    }

    #[test]
    fn the_retired_key_1_signature_is_not_accepted() {
        // .sig is key 1's signature over the same bytes; key 1 is retired, so it must not pass.
        assert!(!signature_ok(LIVE, LIVE_SIG1));
        assert!(matches!(judge(LIVE, Some(LIVE_SIG1)), Look::Problem(_)));
    }

    #[test]
    fn a_missing_or_malformed_signature_is_a_problem() {
        assert!(matches!(judge(LIVE, None), Look::Problem(_)));
        assert!(matches!(judge(LIVE, Some("zz")), Look::Problem(_)));
        assert!(matches!(judge(LIVE, Some(&"0".repeat(128))), Look::Problem(_)));
    }

    #[test]
    fn the_qr_code_has_its_quiet_zone_and_dark_modules() {
        let url = "https://sigilgraph.org/downloads/sigil-wallet-v1.13.8.apk";
        let (side, px) = qr_pixels(url, 6).expect("qr");
        assert_eq!(px.len(), (side * side * 4) as usize);
        // the 4-module quiet zone (24 px) around the code is white
        for y in 0..24 {
            for x in 0..side {
                assert_eq!(px[((y * side + x) * 4) as usize], 255, "quiet zone at {x},{y}");
            }
        }
        // the top-left finder pattern starts with a dark module right after the quiet zone
        assert_eq!(px[((24 * side + 24) * 4) as usize], 0);
        let dark = px.chunks(4).filter(|p| p[0] == 0).count();
        assert!(dark > px.len() / 4 / 5, "a real code is at least ~20 % dark");
    }

    #[test]
    fn plain_words_for_sizes_and_android_versions() {
        assert_eq!(size(24_728_854), "24.7 MB");
        assert_eq!(needs(26), "Android 8.0 or newer");
        assert_eq!(needs(99), "Android API level 99 or newer");
    }
}
