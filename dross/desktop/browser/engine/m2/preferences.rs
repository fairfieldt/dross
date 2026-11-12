//! Explicit per-launch preferences; absent flags retain Servo's defaults.
use std::any::type_name;

use crate::{PrefValue, Preferences, Url};

/// Seed the engine's standard proxy preferences from the shared launch contract.
/// Explicit `--pref` assignments are applied afterwards.
pub(crate) fn proxy(
    preferences: &mut Option<Preferences>,
    endpoint: Option<&str>,
) -> Result<(), String> {
    let Some(endpoint) = endpoint else {
        return Ok(());
    };
    let uri = format!("socks5h://{endpoint}");
    let parsed = Url::parse(&uri).map_err(|_| "proxy must be HOST:PORT".to_owned())?;
    if endpoint.chars().any(char::is_whitespace)
        || parsed.host_str().is_none()
        || parsed.port().is_none_or(|port| port == 0)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !parsed.path().is_empty()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("proxy must be HOST:PORT".to_owned());
    }
    let preferences = preferences.get_or_insert_with(Preferences::default);
    preferences.network_http_proxy_uri = uri.clone();
    preferences.network_https_proxy_uri = uri;
    Ok(())
}

/// Apply the NAME=VALUE part of `--pref=NAME=VALUE`.
///
/// Servo's generated setter panics on unknown names and failed conversions.
/// Validate through its public scalar conversions before changing any state.
pub(crate) fn apply(
    preferences: &mut Option<Preferences>,
    assignment: &str,
) -> Result<(), String> {
    let (name, text) = assignment
        .split_once('=')
        .ok_or_else(|| "preference must be NAME=VALUE".to_owned())?;
    if name.is_empty() {
        return Err("preference name is empty".to_owned());
    }
    if !Preferences::exists(name) {
        return Err(format!("unknown preference: {name}"));
    }

    // Match the maintained Servoshell CLI's scalar spelling and conversions.
    // In particular, true/false are booleans and numeric-looking strings are
    // numbers, rather than destination-dependent coercions.
    let value = PrefValue::from_booleanish_str(text);
    let expected = Preferences::type_of(name);
    let converted = if expected == type_name::<bool>() {
        bool::try_from(value.clone()).map(|_| ())
    } else if expected == type_name::<i64>() {
        i64::try_from(value.clone()).map(|_| ())
    } else if expected == type_name::<u64>() {
        u64::try_from(value.clone()).map(|_| ())
    } else if expected == type_name::<f64>() {
        f64::try_from(value.clone()).map(|_| ())
    } else if expected == type_name::<String>() {
        String::try_from(value.clone()).map(|_| ())
    } else {
        // The upstream booleanish parser has no array spelling. Future field
        // types must also gain explicit validation before reaching set_value.
        return Err(format!("preference {name} cannot be set with --pref"));
    };
    converted.map_err(|_| format!("preference {name} requires {expected}"))?;

    preferences
        .get_or_insert_with(Preferences::default)
        .set_value(name, value);
    Ok(())
}
