//! ai_guard — "signed models only" for the AI tab (aiSigned-20261217).
//!
//! Off unless the user turns it on (`model signed on`, or `SIGIL_AI_SIGNED_ONLY=1`). When it is on, the AI
//! tab talks only to a model whose NAME is on SIGIL's signed AI list: the same `sigil-ai-latest.json` that
//! setup already fetches, signed by the release key this program was built with. Setup keeps the list and its
//! signature in sigil-top's own folder, and BOTH are checked again every time the question is asked, so
//! editing the saved copy does not put a model on the list.
//!
//! What it is not, said plainly:
//! * Not a lock on the user's computer. It stops THIS program from using a model that is not on the list;
//!   whoever owns the machine can run anything outside it, or turn the switch off.
//! * Not a fingerprint check. The list names models and carries no fingerprints yet, so a different file
//!   given an approved name would pass. `flux-guardian` can pin fingerprints the day the list carries them.
//!
//! The checking is `flux-guardian`'s (signature, list, verdict); this file is only where sigil-top keeps the
//! switch and the copy, and where the refusals get their words.

use flux_guardian::{ApprovedList, Verdict};
use std::path::Path;

const SWITCH_FILE: &str = "ai-signed-only";
const LIST_FILE: &str = "ai-signed-list.json";
const LIST_SIG_FILE: &str = "ai-signed-list.json.sig2";
const SWITCH_ENV: &str = "SIGIL_AI_SIGNED_ONLY";

fn switch_word(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// Pure: is the switch on? The environment variable wins when it says something clear, then the saved
/// choice; with neither it is off.
pub(crate) fn switch_from(env: Option<&str>, saved: Option<&str>) -> bool {
    env.and_then(switch_word).or_else(|| saved.and_then(switch_word)).unwrap_or(false)
}

fn saved_switch_in(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(SWITCH_FILE)).ok()
}

fn env_switch() -> Option<String> {
    std::env::var(SWITCH_ENV).ok()
}

/// Write a small file whole or not at all: a temporary file first, then a rename.
fn write_whole(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
    let (tmp, path) = (dir.join(format!("{name}.tmp")), dir.join(name));
    std::fs::write(&tmp, text).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("could not write {}: {e}", path.display()))
}

fn set_switch_in(dir: &Path, on: bool) -> Result<(), String> {
    write_whole(dir, SWITCH_FILE, if on { "on\n" } else { "off\n" })
}

/// Keep the list setup just fetched and checked, byte for byte, with its signature. If the two files ever
/// disagree (a crash between the two writes), the check below refuses, which is the safe way to be wrong.
pub(crate) fn remember_list_in(dir: &Path, body: &str, sig_hex: &str) -> Result<(), String> {
    write_whole(dir, LIST_FILE, body)?;
    write_whole(dir, LIST_SIG_FILE, sig_hex.trim())
}

/// Setup calls this after its own signature check passed. Not being able to save is not a reason to fail
/// setup: the switch then says there is no list yet.
pub(crate) fn remember_list(body: &str, sig_hex: &str) {
    let _ = remember_list_in(&crate::flux_moe::top_home_dir(), body, sig_hex);
}

/// A model name the way the list and ollama agree on it: lower case, and `name:latest` is `name`.
pub(crate) fn norm_tag(tag: &str) -> String {
    let t = tag.trim().to_ascii_lowercase();
    match t.strip_suffix(":latest") {
        Some(bare) => bare.to_string(),
        None => t,
    }
}

/// Pure: check `body` against its signature with `key_hex`, then read the approved model names out of it:
/// the list's ladder (`models`, then the default, fallback and small model) and its `approved` names.
pub(crate) fn approved_from(body: &str, sig_hex: &str, key_hex: &str) -> Result<ApprovedList, String> {
    flux_guardian::verify_ed25519(body.as_bytes(), sig_hex, key_hex)
        .map_err(|e| format!("the saved AI list does not pass its signature check ({e})."))?;
    let manifest = crate::ai_setup::parse_manifest(body)?;
    let mut names: Vec<String> = crate::ai_setup::ladder(&manifest).iter().map(|t| norm_tag(t)).collect();
    // plus the models the list approves without putting them on the ladder (allowed to choose, never auto-picked)
    names.extend(manifest.approved.iter().map(|t| norm_tag(t)));
    Ok(ApprovedList::from_names("SIGIL", "ai-model", names))
}

fn approved_in(dir: &Path, key_hex: &str) -> Result<ApprovedList, String> {
    let missing = |_| "there is no signed AI list on this machine yet. Type `setup` once while online: it fetches the list and checks its signature.".to_string();
    let body = std::fs::read_to_string(dir.join(LIST_FILE)).map_err(missing)?;
    let sig = std::fs::read_to_string(dir.join(LIST_SIG_FILE)).map_err(missing)?;
    approved_from(&body, &sig, key_hex)
}

fn names_text(list: &ApprovedList) -> String {
    list.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// Pure: may `tag` be used, given the list? The refusal names what IS on the list and both ways out.
pub(crate) fn allowed_by(list: &ApprovedList, tag: &str) -> Result<(), String> {
    match list.check(&norm_tag(tag), None) {
        Verdict::Approved { .. } => Ok(()),
        _ => Err(format!(
            "🔏 Signed models only is on, and `{tag}` is not on SIGIL's signed list. On the list: {}. \
             Type `model auto` to use one of them, or `model signed off` to allow any model.",
            names_text(list)
        )),
    }
}

/// Everything injected (folder, key, environment), so it can be tested without touching the real ones.
fn check_model_with(dir: &Path, key_hex: &str, env: Option<&str>, tag: &str) -> Result<(), String> {
    if !switch_from(env, saved_switch_in(dir).as_deref()) {
        return Ok(());
    }
    let list = approved_in(dir, key_hex).map_err(|e| format!("🔏 Signed models only is on, but {e}"))?;
    allowed_by(&list, tag)
}

/// The one question every door asks before a model is used. `Ok` when the switch is off.
pub(crate) fn check_model(tag: &str) -> Result<(), String> {
    check_model_with(&crate::flux_moe::top_home_dir(), crate::release::release_pubkey_hex(), env_switch().as_deref(), tag)
}

fn signed_command_with(dir: &Path, key_hex: &str, env: Option<&str>, want: Option<bool>, current: Option<&str>) -> String {
    if let Some(on) = want {
        if let Some(e) = env.filter(|e| switch_word(e).is_some()) {
            return format!("{SWITCH_ENV}={} is set in this program's environment and wins. Remove it to choose here.", e.trim());
        }
        if let Err(e) = set_switch_in(dir, on) {
            return format!("⚠ {e}");
        }
    }
    if !switch_from(env, saved_switch_in(dir).as_deref()) {
        return "Signed models only is OFF: the AI tab uses any model you choose. `model signed on` allows only the models on SIGIL's signed list.".to_string();
    }
    match approved_in(dir, key_hex) {
        Err(e) => format!("🔏 Signed models only is ON, but {e} Until then the AI tab answers nothing."),
        Ok(list) => {
            let mut out = format!(
                "🔏 Signed models only is ON. The AI tab now uses only the models named on the list SIGIL's release key signed: {}. \
                 Anything else is refused here, also mythos and Claude. It goes by the model's NAME; the list carries no fingerprints yet. \
                 `model signed off` turns it off.",
                names_text(&list)
            );
            if let Some(c) = current.filter(|c| allowed_by(&list, c).is_err()) {
                out.push_str(&format!("\nThe model in use now, `{c}`, is not on the list: type `model auto` to switch to one that is."));
            }
            out
        }
    }
}

/// `model signed`, `model signed on`, `model signed off`: set it when asked, and always say how things stand.
pub(crate) fn signed_command(want: Option<bool>, current: Option<&str>) -> String {
    signed_command_with(&crate::flux_moe::top_home_dir(), crate::release::release_pubkey_hex(), env_switch().as_deref(), want, current)
}

/// What a hint says to someone whose model cannot use the SIGIL tools. Normally it names the ordinary
/// Qwen 3.5 9B. While the switch is on and that model is not on the signed list, naming it would send
/// people to a model this program then refuses, so the hint names `model auto` instead.
fn tools_hint_with(dir: &Path, key_hex: &str, env: Option<&str>) -> String {
    let model = crate::flux_moe::TOOLS_HINT_MODEL;
    let named = format!("`model {model}` can use the tools");
    if !switch_from(env, saved_switch_in(dir).as_deref()) {
        return named;
    }
    match approved_in(dir, key_hex) {
        Ok(list) if allowed_by(&list, model).is_ok() => named,
        _ => "`model auto` picks one from the signed list, because signed models only is on".to_string(),
    }
}

pub(crate) fn tools_hint() -> String {
    tools_hint_with(&crate::flux_moe::top_home_dir(), crate::release::release_pubkey_hex(), env_switch().as_deref())
}

/// What the `model` list shows about the switch: one mark per row while it is on, and a closing line always.
pub(crate) struct ListView {
    on: bool,
    list: Result<ApprovedList, String>,
}

impl ListView {
    fn with(dir: &Path, key_hex: &str, env: Option<&str>) -> Self {
        let on = switch_from(env, saved_switch_in(dir).as_deref());
        ListView { on, list: if on { approved_in(dir, key_hex) } else { Err(String::new()) } }
    }

    pub(crate) fn now() -> Self {
        Self::with(&crate::flux_moe::top_home_dir(), crate::release::release_pubkey_hex(), env_switch().as_deref())
    }

    pub(crate) fn row_mark(&self, tag: &str) -> &'static str {
        match (&self.list, self.on) {
            (Ok(list), true) if allowed_by(list, tag).is_ok() => " · signed ✓",
            (Ok(_), true) => " · not on the signed list",
            _ => "",
        }
    }

    pub(crate) fn footer(&self) -> String {
        match (&self.list, self.on) {
            (_, false) => "🔏 signed models only: off (`model signed on` allows only the models on SIGIL's signed list)".to_string(),
            (Ok(_), true) => "🔏 signed models only: ON. Rows marked `signed ✓` can be used; `model signed off` allows any model.".to_string(),
            (Err(e), true) => format!("🔏 signed models only: ON, but {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway key for these tests. The real release seed is never needed here and never read.
    const TEST_SEED: [u8; 32] = [23u8; 32];
    const BODY: &str = r#"{"version":"t","ollama_version":"0.40.22","default_model":"qwen3:8b","fallback_model":"qwen3:4b","models":["qwen3.5:9b","QWEN3:8B"]}"#;

    fn test_key() -> String {
        flux_guardian::ed25519_public_hex(&TEST_SEED)
    }

    fn sig_of(body: &str) -> String {
        flux_guardian::sign_ed25519(&TEST_SEED, body.as_bytes()).sig_hex
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("sigil-ai-guard-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_switch_is_off_until_someone_turns_it_on() {
        assert!(!switch_from(None, None));
        assert!(switch_from(None, Some("on\n")) && !switch_from(None, Some("off\n")));
        assert!(switch_from(Some("1"), Some("off")), "the environment wins");
        assert!(!switch_from(Some("0"), Some("on")), "the environment wins both ways");
        assert!(switch_from(Some("maybe"), Some("on")), "an unclear word in the environment decides nothing");
        assert!(!switch_from(Some(""), None) && !switch_from(None, Some("garbage")));
    }

    #[test]
    fn with_the_switch_off_every_model_passes_and_no_list_is_needed() {
        let d = dir("off");
        for tag in ["qwythos-9b:flux", "claude-opus-5-5", "anything:at-all"] {
            assert_eq!(check_model_with(&d, &test_key(), None, tag), Ok(()));
        }
    }

    #[test]
    fn switched_on_only_names_on_the_signed_list_pass() {
        let d = dir("on");
        remember_list_in(&d, BODY, &sig_of(BODY)).unwrap();
        set_switch_in(&d, true).unwrap();
        for ok in ["qwen3.5:9b", "qwen3:8b", "Qwen3:8B", "qwen3:4b", " qwen3:4b "] {
            assert_eq!(check_model_with(&d, &test_key(), None, ok), Ok(()), "{ok}");
        }
        for refused in ["qwythos-9b:flux", "medgemma2:e4b", "claude-opus-5-5", "qwen3:8", "qwen3.5:9b-custom", ""] {
            let why = check_model_with(&d, &test_key(), None, refused).unwrap_err();
            assert!(why.contains("not on SIGIL's signed list") && why.contains("qwen3.5:9b, qwen3:8b, qwen3:4b"), "{refused}: {why}");
            assert!(why.contains("`model auto`") && why.contains("`model signed off`"), "both ways out are named: {why}");
        }
        set_switch_in(&d, false).unwrap();
        assert_eq!(check_model_with(&d, &test_key(), None, "qwythos-9b:flux"), Ok(()), "off again: anything goes");
        assert!(check_model_with(&d, &test_key(), Some("1"), "qwythos-9b:flux").is_err(), "the environment turns it on over a saved off");
    }

    #[test]
    fn a_name_and_its_latest_alias_are_one_model() {
        assert_eq!(norm_tag("Qwen3:Latest"), "qwen3");
        assert_eq!(norm_tag(" qwen3.5:9b "), "qwen3.5:9b");
        let list = ApprovedList::from_names("SIGIL", "ai-model", ["llama3"]);
        assert!(allowed_by(&list, "llama3:latest").is_ok() && allowed_by(&list, "llama3").is_ok());
        assert!(allowed_by(&list, "llama3:8b").is_err(), "another size is another model");
    }

    #[test]
    fn a_saved_list_someone_edited_adds_nothing() {
        let d = dir("edited");
        remember_list_in(&d, BODY, &sig_of(BODY)).unwrap();
        set_switch_in(&d, true).unwrap();
        // someone adds their own model to the saved copy; the signature is over the old bytes
        let edited = BODY.replace("\"qwen3.5:9b\"", "\"qwen3.5:9b\",\"qwythos-9b:flux\"");
        assert_ne!(edited, BODY);
        std::fs::write(d.join(LIST_FILE), &edited).unwrap();
        for tag in ["qwythos-9b:flux", "qwen3:8b"] {
            let why = check_model_with(&d, &test_key(), None, tag).unwrap_err();
            assert!(why.contains("does not pass its signature check"), "{tag}: with a list that fails its check NOTHING is allowed: {why}");
        }
    }

    #[test]
    fn a_list_signed_by_another_key_is_refused() {
        let d = dir("otherkey");
        let stranger = flux_guardian::sign_ed25519(&[24u8; 32], BODY.as_bytes());
        remember_list_in(&d, BODY, &stranger.sig_hex).unwrap();
        set_switch_in(&d, true).unwrap();
        assert!(check_model_with(&d, &test_key(), None, "qwen3:8b").unwrap_err().contains("signature check"));
        assert_eq!(check_model_with(&d, &stranger.key_hex, None, "qwen3:8b"), Ok(()), "control: under its own key the same files pass");
    }

    #[test]
    fn switched_on_with_no_list_yet_says_how_to_get_one() {
        let d = dir("nolist");
        set_switch_in(&d, true).unwrap();
        let why = check_model_with(&d, &test_key(), None, "qwen3:8b").unwrap_err();
        assert!(why.contains("no signed AI list on this machine yet") && why.contains("`setup`"), "{why}");
    }

    #[test]
    fn the_command_sets_the_switch_and_says_how_things_stand() {
        let d = dir("command");
        remember_list_in(&d, BODY, &sig_of(BODY)).unwrap();
        assert!(signed_command_with(&d, &test_key(), None, None, None).contains("is OFF"));
        let on = signed_command_with(&d, &test_key(), None, Some(true), Some("qwythos-9b:flux"));
        assert!(on.contains("is ON") && on.contains("qwen3.5:9b, qwen3:8b, qwen3:4b") && on.contains("NAME"), "{on}");
        assert!(on.contains("`qwythos-9b:flux`, is not on the list"), "the model in use is named when it is not allowed: {on}");
        assert!(!signed_command_with(&d, &test_key(), None, None, Some("qwen3:8b")).contains("is not on the list"));
        assert!(signed_command_with(&d, &test_key(), None, Some(false), None).contains("is OFF"));
        assert_eq!(check_model_with(&d, &test_key(), None, "qwythos-9b:flux"), Ok(()));
        // an environment variable that already decides cannot be overruled from the chat box, and nothing is written
        let blocked = signed_command_with(&d, &test_key(), Some("1"), Some(false), None);
        assert!(blocked.contains("SIGIL_AI_SIGNED_ONLY=1") && blocked.contains("wins"), "{blocked}");
        assert!(!switch_from(None, saved_switch_in(&d).as_deref()), "the saved choice is still the earlier off");
    }

    #[test]
    fn the_model_list_marks_rows_only_while_the_switch_is_on() {
        let d = dir("view");
        remember_list_in(&d, BODY, &sig_of(BODY)).unwrap();
        let off = ListView::with(&d, &test_key(), None);
        assert_eq!(off.row_mark("qwen3:8b"), "");
        assert!(off.footer().contains("signed models only: off"));
        let on = ListView::with(&d, &test_key(), Some("on"));
        assert_eq!(on.row_mark("qwen3:8b"), " · signed ✓");
        assert_eq!(on.row_mark("qwythos-9b:flux"), " · not on the signed list");
        assert!(on.footer().contains("ON"));
        let broken = ListView::with(&dir("view-nolist"), &test_key(), Some("on"));
        assert_eq!(broken.row_mark("qwen3:8b"), "");
        assert!(broken.footer().contains("ON, but there is no signed AI list"));
    }

    #[test]
    fn a_model_can_be_approved_without_becoming_anyones_automatic_choice() {
        let body = BODY.replace("\"models\":", "\"approved\":[\"medgemma2:e4b\",\"Qwen3:4b\"],\"models\":");
        assert_ne!(body, BODY);
        let list = approved_from(&body, &sig_of(&body), &test_key()).unwrap();
        assert!(allowed_by(&list, "medgemma2:e4b").is_ok());
        assert_eq!(names_text(&list), "qwen3.5:9b, qwen3:8b, qwen3:4b, medgemma2:e4b", "approved names follow the ladder, repeats kept once");
        let manifest = crate::ai_setup::parse_manifest(&body).unwrap();
        assert!(!crate::ai_setup::ladder(&manifest).iter().any(|t| t.contains("medgemma")), "auto-setup reads the ladder, so it never picks an approved-only model");
        // a list without the field (every list published before today) still reads, and approves nothing extra
        assert!(crate::ai_setup::parse_manifest(BODY).unwrap().approved.is_empty());
        let plain = approved_from(BODY, &sig_of(BODY), &test_key()).unwrap();
        assert!(allowed_by(&plain, "medgemma2:e4b").is_err());
    }

    #[test]
    fn the_tools_hint_never_names_a_model_the_switch_would_refuse() {
        let d = dir("hint");
        assert_eq!(tools_hint_with(&d, &test_key(), None), "`model qwen3.5:9b` can use the tools");
        // BODY's list names qwen3.5:9b: switched on, the hint may still name it
        remember_list_in(&d, BODY, &sig_of(BODY)).unwrap();
        assert_eq!(tools_hint_with(&d, &test_key(), Some("on")), "`model qwen3.5:9b` can use the tools");
        // a list without it (the one published on 2026-12-17 is like that): the hint names `model auto`
        let without = BODY.replace("\"qwen3.5:9b\",", "");
        assert!(!without.contains("qwen3.5"));
        remember_list_in(&d, &without, &sig_of(&without)).unwrap();
        let hint = tools_hint_with(&d, &test_key(), Some("on"));
        assert!(hint.starts_with("`model auto`") && !hint.contains("qwen3.5"), "{hint}");
        // with the switch off again the same folder names the model as before
        assert_eq!(tools_hint_with(&d, &test_key(), Some("off")), "`model qwen3.5:9b` can use the tools");
        // and switched on with no list at all it does not name a model either
        assert!(tools_hint_with(&dir("hint-nolist"), &test_key(), Some("on")).starts_with("`model auto`"));
    }

    /// The real thing: the list as published on sigilgraph.org on 2026-12-17 and its `.sig2`, checked with
    /// the release key this program is built with. It names three models and nothing else.
    #[test]
    fn the_list_published_on_2026_12_17_passes_under_the_pinned_release_key() {
        let body = include_str!("../tests/data/sigil-ai-latest-20261217.json");
        let sig = include_str!("../tests/data/sigil-ai-latest-20261217.json.sig2");
        let list = approved_from(body, sig, crate::release::release_pubkey_hex()).expect("the published list verifies");
        assert_eq!(names_text(&list), "qwen3:8b, qwen3:4b, qwen3:1.7b");
        assert!(allowed_by(&list, "qwen3:8b").is_ok() && allowed_by(&list, "qwythos-9b:flux").is_err() && allowed_by(&list, "qwen3.5:9b").is_err());
        let retired_key_1 = "150fb84d4b2c83e6e81a27f629e60686acf8663be5ce73f46208cce4f5686402";
        assert!(approved_from(body, sig, retired_key_1).is_err(), "the retired key does not vouch for it");
        assert!(approved_from(&body.replace("qwen3:8b", "qwen3:9b"), sig, crate::release::release_pubkey_hex()).is_err());
    }
}
