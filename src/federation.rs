//! Federation helpers: schema-version negotiation and signed-profile trust.

use crate::derived::profile_digest;
use serde_json::Value;
use std::collections::BTreeMap;

/// Result of evaluating a profile's signature metadata against a host trust
/// store. Cryptographic signature verification is out of scope of the data
/// model: the pinned [`profile_digest`] is the trust anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileTrust {
    Unsigned,
    Revoked,
    UnknownKey,
    DigestMismatch,
    Trusted,
}

impl ProfileTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            ProfileTrust::Unsigned => "unsigned",
            ProfileTrust::Revoked => "revoked",
            ProfileTrust::UnknownKey => "unknown_key",
            ProfileTrust::DigestMismatch => "digest_mismatch",
            ProfileTrust::Trusted => "trusted",
        }
    }
}

/// Parse a strict `MAJOR.MINOR.PATCH` version into its `(major, minor)` pair.
fn parse_version(version: &str) -> Option<(u64, u64)> {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut numbers = [0u64; 3];
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        numbers[index] = part.parse::<u64>().ok()?;
    }
    Some((numbers[0], numbers[1]))
}

/// Negotiate the highest common `MAJOR.MINOR` between a producer's offered
/// schema versions and a consumer's supported schema versions.
///
/// Entries that are not strict `MAJOR.MINOR.PATCH` strings are ignored.
/// Returns `None` when no `MAJOR.MINOR` overlaps.
pub fn negotiate_schema<O: AsRef<str>, S: AsRef<str>>(
    offered: &[O],
    supported: &[S],
) -> Option<String> {
    let offered: Vec<(u64, u64)> = offered
        .iter()
        .filter_map(|version| parse_version(version.as_ref()))
        .collect();
    let supported: Vec<(u64, u64)> = supported
        .iter()
        .filter_map(|version| parse_version(version.as_ref()))
        .collect();
    let best = offered
        .iter()
        .filter(|version| supported.contains(version))
        .max()
        .copied()?;
    Some(format!("{}.{}", best.0, best.1))
}

/// Evaluate a profile against pinned profile digests and a revoked-key list.
///
/// Precedence: no `signature` -> `unsigned`; signature `keyid` revoked ->
/// `revoked`; keyid absent from `trusted_keys` -> `unknown_key`;
/// `profile_digest(profile)` differs from `trusted_keys[keyid]`
/// (case-insensitive) -> `digest_mismatch`; otherwise `trusted`.
pub fn profile_trust(
    profile: &Value,
    trusted_keys: &BTreeMap<String, String>,
    revoked_keyids: &[String],
) -> ProfileTrust {
    let Some(signature) = profile.get("signature").and_then(Value::as_object) else {
        return ProfileTrust::Unsigned;
    };
    let keyid = signature.get("keyid").and_then(Value::as_str);
    if let Some(keyid) = keyid {
        if revoked_keyids.iter().any(|revoked| revoked == keyid) {
            return ProfileTrust::Revoked;
        }
    }
    let Some(keyid) = keyid else {
        return ProfileTrust::UnknownKey;
    };
    let Some(expected) = trusted_keys.get(keyid) else {
        return ProfileTrust::UnknownKey;
    };
    if profile_digest(profile).eq_ignore_ascii_case(expected) {
        ProfileTrust::Trusted
    } else {
        ProfileTrust::DigestMismatch
    }
}
