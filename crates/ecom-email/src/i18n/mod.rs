//! Internationalization (i18n) for transactional email templates.
//!
//! Provides a static message catalog ([`MESSAGES`]) keyed by locale then
//! translation key, plus three lookup APIs:
//!
//! 1. [`lookup`] — raw `locale + key → String` with the fallback chain
//!    `requested locale → "en" → "[key]"`. Returns a string that has not been
//!    HTML-escaped (callers are responsible for context-appropriate escaping;
//!    in the email-body use case, Tera's auto-escape handles it).
//! 2. [`t_function`] — a Tera function exposed in templates as
//!    `{{ t(key="...", lang=global.locale, name1=val1, ...) }}`. Performs the
//!    lookup, substitutes `{name}` placeholders with the named args, and
//!    returns the resulting string. Tera's auto-escape then escapes the
//!    final string (XSS-safe for plain text translations).
//! 3. [`subject`] — a Rust helper for the worker/route call sites that need
//!    a translated subject line but don't have a Tera context. Same lookup
//!    + substitution chain as the Tera function.
//!
//! # Adding a new locale
//!
//! 1. Add the locale code to the top-level keys of `messages.json`.
//! 2. Translate every key under `"en"` (the English source of truth).
//!    Missing keys fall back to English at render time, so partial
//!    translations are tolerated; missing English keys fall back to
//!    `[key_name]` and emit a `tracing::warn!` in dev builds.
//! 3. No Rust changes are required — the catalog is loaded at startup.
//!
//! # HTML in translations
//!
//! Translations should be plain text. If a translation must contain HTML
//! (rare in v1), the template must use the `| safe` filter, AND the
//! Rust caller must pre-escape any user-supplied substitution values to
//! avoid XSS — because `| safe` bypasses Tera's auto-escape for the
//! whole function result. Most templates avoid this by keeping markup
//! in the template and putting only the visible text in the catalog.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::LazyLock;

use serde_json::Value;

/// Type alias for the catalog: `locale -> key -> translated string`.
/// `String` values use `{name}` placeholders for substitution.
pub type Catalog = HashMap<String, HashMap<String, String>>;

/// Static message catalog, loaded once at startup from `messages.json`.
///
/// Parsing the JSON into a nested `HashMap` is cheap (~tens of KB), so we
/// keep the whole thing in memory rather than lazy-loading per locale.
///
/// Keys prefixed with `_` (e.g. `_comment`) are stripped at load time so
/// the file can carry human-readable section headers without polluting the
/// runtime catalog or the translation-fallback chain.
pub static MESSAGES: LazyLock<Catalog> = LazyLock::new(|| {
    let raw = include_str!("messages.json");
    let mut catalog: Catalog = serde_json::from_str(raw)
        .expect("Failed to parse i18n messages.json — check the JSON syntax");
    // Drop documentation-only keys (`_comment` section headers, etc.) so
    // they never surface via `lookup`, `subject`, or the parity tests.
    for messages in catalog.values_mut() {
        messages.retain(|key, _| !key.starts_with('_'));
    }
    catalog
});

/// Look up a translation with the fallback chain: `locale → "en" → "[{key}]"`.
///
/// The fallback to `"[key]"` is intentional: it makes missing translations
/// visible during development without crashing a customer-facing email send.
/// When the requested locale lacks the key, a `tracing::warn!` is emitted so
/// ops can spot gaps via standard log aggregation.
#[must_use]
pub fn lookup(locale: &str, key: &str) -> String {
    // Fast path: requested locale has the key.
    if let Some(value) = MESSAGES.get(locale).and_then(|m| m.get(key)) {
        return value.clone();
    }
    // Fallback to English — warn so the gap is visible.
    if let Some(value) = MESSAGES.get("en").and_then(|m| m.get(key)) {
        tracing::warn!(
            locale = locale,
            key = key,
            "Translation missing for locale; fell back to English"
        );
        return value.clone();
    }
    // Fallback to key placeholder — also warn.
    tracing::warn!(
        locale = locale,
        key = key,
        "Translation missing in both requested locale and English"
    );
    format!("[{key}]")
}

/// Substitute `{name}` placeholders in `template` with values from `args`.
///
/// Values that are strings, numbers, or booleans are converted to their
/// display form. Nested objects/arrays are skipped (they shouldn't appear
/// in user-facing translations). The reserved keys `key` and `lang` are
/// skipped — they're used to pass lookup parameters to the Tera function
/// and aren't substitution placeholders.
#[allow(clippy::implicit_hasher)] // accepted by callers; no need to thread a hasher here
#[must_use]
pub fn substitute_template<S: BuildHasher>(
    template: &str,
    args: &HashMap<String, Value, S>,
) -> String {
    let mut result = template.to_string();
    for (k, v) in args {
        if k == "key" || k == "lang" {
            continue;
        }
        let value_str = match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        result = result.replace(&format!("{{{k}}}"), &value_str);
    }
    result
}

/// Tera function that performs i18n lookup and `{name}` substitution.
///
/// In a template:
/// ```text
/// {{ t(key="greeting", lang=global.locale, first_name=first_name) }}
/// ```
///
/// The returned string is HTML-escaped by Tera's default auto-escape. To
/// use translations that contain HTML, pipe the result through `| safe`
/// — but in that case the Rust caller must pre-escape any
/// user-controlled substitution values to prevent XSS (see the module docs).
#[allow(clippy::implicit_hasher)] // callback signature is dictated by `tera::Function`
pub fn t_function() -> impl tera::Function {
    |args: &HashMap<String, Value>| -> tera::Result<Value> {
        let key = args
            .get("key")
            .and_then(tera::Value::as_str)
            .ok_or_else(|| tera::Error::msg("t() requires a `key` argument"))?;
        let lang = args
            .get("lang")
            .and_then(tera::Value::as_str)
            .unwrap_or("en");
        let template = lookup(lang, key);
        let result = substitute_template(&template, args);
        Ok(Value::String(result))
    }
}

/// Build a translated subject line with `{name}` substitution.
///
/// Used by Rust call sites (workers, routes) that don't have a Tera context.
/// Same fallback chain as the Tera function.
#[must_use]
pub fn subject(locale: &str, key: &str, args: &[(&str, &str)]) -> String {
    let template = lookup(locale, key);
    let mut result = template;
    for (k, v) in args {
        result = result.replace(&format!("{{{k}}}"), v);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_returns_english_for_known_locale() {
        let result = lookup("en", "greeting");
        assert!(result.starts_with("Hi"), "got: {result}");
    }

    #[test]
    fn lookup_falls_back_to_english_for_unknown_locale() {
        // No translations for "tlh" — should still return English.
        let result = lookup("tlh", "greeting");
        assert!(result.starts_with("Hi"), "got: {result}");
    }

    #[test]
    fn lookup_falls_back_to_key_string_when_missing_in_both() {
        let result = lookup("en", "totally_made_up_key");
        assert_eq!(result, "[totally_made_up_key]");
    }

    #[test]
    fn substitute_replaces_named_placeholders() {
        let mut args = HashMap::new();
        args.insert("first_name".to_string(), Value::String("Alice".to_string()));
        args.insert("count".to_string(), Value::from(3));
        let result = substitute_template("Hi {first_name}, you have {count} items", &args);
        assert_eq!(result, "Hi Alice, you have 3 items");
    }

    #[test]
    fn substitute_skips_reserved_key_and_lang() {
        let mut args = HashMap::new();
        args.insert("key".to_string(), Value::String("IGNORED".to_string()));
        args.insert("lang".to_string(), Value::String("IGNORED".to_string()));
        args.insert("name".to_string(), Value::String("Bob".to_string()));
        let result = substitute_template("Hi {name}", &args);
        assert_eq!(result, "Hi Bob");
    }

    #[test]
    fn substitute_skips_objects_and_arrays() {
        let mut args = HashMap::new();
        args.insert("obj".to_string(), Value::Object(serde_json::Map::new()));
        args.insert("name".to_string(), Value::String("Bob".to_string()));
        let result = substitute_template("Hi {name}", &args);
        assert_eq!(result, "Hi Bob");
    }

    #[test]
    fn subject_helper_substitutes_args() {
        let result = subject(
            "en",
            "subject_order_confirmation",
            &[("order_number", "KP-001")],
        );
        assert!(result.contains("KP-001"), "got: {result}");
    }

    #[test]
    fn subject_helper_falls_back_to_english() {
        let result = subject(
            "tlh",
            "subject_order_confirmation",
            &[("order_number", "KP-001")],
        );
        assert!(result.contains("KP-001"), "got: {result}");
    }

    #[test]
    fn catalog_has_english_for_all_required_keys() {
        // Smoke check: every key we use in templates should be present.
        let english = MESSAGES
            .get("en")
            .expect("English must be present in catalog");
        let required = [
            "subject_order_confirmation",
            "greeting",
            "label_order",
            "button_view_order",
            "order_confirmation_thanks",
        ];
        for k in required {
            assert!(
                english.contains_key(k),
                "English catalog missing required key: {k}"
            );
        }
    }

    #[test]
    fn catalog_strips_underscore_prefixed_documentation_keys() {
        // The `_comment_*` section headers in messages.json are documentation
        // only and must NOT appear in the runtime catalog. If this test
        // fails, the load-time filter in `MESSAGES` was removed or bypassed,
        // and `_comment_*` values would leak into `lookup` / `subject`.
        for (locale, messages) in MESSAGES.iter() {
            for key in messages.keys() {
                assert!(
                    !key.starts_with('_'),
                    "Locale `{locale}` still contains documentation key `{key}` \
                     — the `_`-prefix filter in MESSAGES is missing"
                );
            }
        }
    }
}
