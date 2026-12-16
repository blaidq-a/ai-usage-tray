//! Rate-limit reset credits: reading how many a provider offers and redeeming one.
//!
//! Claude: `cedar_ember` in the OAuth usage response; redeem with
//! `POST /api/organizations/{org}/reset_rate_limits`.
//! Codex: `GET /backend-api/wham/rate-limit-reset-credits`; redeem through `codex app-server`
//! (`account/rateLimitResetCredit/consume`), the documented path.

use crate::i18n;
use crate::models::ResetCredits;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::hash::{BuildHasher, Hasher};

#[derive(Clone, Debug, PartialEq)]
pub enum RedeemOutcome {
    Reset,
    NothingToReset,
    NoCredit,
    AlreadyUsed,
    Cooldown,
    Unavailable,
    Failed(String),
}

impl RedeemOutcome {
    pub fn message(&self) -> String {
        match self {
            Self::Reset => i18n::pick("Reset applied. Limits cleared.", "Sıfırlandı. Limitler temizlendi.").into(),
            Self::NothingToReset => i18n::pick("Nothing to reset right now.", "Şu an sıfırlanacak bir şey yok.").into(),
            Self::NoCredit => i18n::pick("No reset credit left.", "Hak kalmadı.").into(),
            Self::AlreadyUsed => i18n::pick("That credit was already used.", "Bu hak zaten kullanılmış.").into(),
            Self::Cooldown => i18n::pick("Cooling down, try again later.", "Bekleme süresinde, sonra dene.").into(),
            Self::Unavailable => i18n::pick("Reset could not be confirmed.", "Sıfırlama doğrulanamadı.").into(),
            Self::Failed(why) => format!("{}: {why}", i18n::pick("Reset failed", "Sıfırlama yapılamadı")),
        }
    }
}

fn future(at: Option<&str>, now: DateTime<Utc>) -> Option<Option<DateTime<Utc>>> {
    match at {
        None => Some(None),
        Some(s) => {
            let t = DateTime::parse_from_rfc3339(s).ok()?.with_timezone(&Utc);
            (t > now).then_some(Some(t))
        }
    }
}

/// From Claude's usage JSON (`cedar_ember`): usable grants are not paused, `usable_now`, and not
/// expired; the count is their `resets_left`. None when not eligible or nothing is usable.
pub fn parse_claude(usage: &Value, now: DateTime<Utc>) -> Option<ResetCredits> {
    let ce = usage.get("cedar_ember")?;
    if !ce.get("eligible").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let next_id = ce.get("next_grant_id").and_then(Value::as_str);
    let mut available = 0u32;
    let mut next = None;
    for g in ce.get("grants").and_then(Value::as_array).into_iter().flatten() {
        let usable = !g.get("paused").and_then(Value::as_bool).unwrap_or(false)
            && g.get("usable_now").and_then(Value::as_bool).unwrap_or(false);
        let Some(ends) = future(g.get("ends_at").and_then(Value::as_str), now) else { continue };
        let Some(id) = g.get("id").and_then(Value::as_str) else { continue };
        if !usable {
            continue;
        }
        available += g.get("resets_left").and_then(Value::as_u64).unwrap_or(0) as u32;
        if Some(id) == next_id {
            next = Some((id.to_string(), ends));
        }
    }
    let (id, ends) = next?;
    (available > 0).then(|| ResetCredits { available, next_id: Some(id), next_expires_utc: ends })
}

/// From Codex's credit list: available `codex_rate_limits` credits that have not expired,
/// soonest expiry first.
pub fn parse_codex(list: &Value, now: DateTime<Utc>) -> Option<ResetCredits> {
    let mut credits: Vec<(String, Option<DateTime<Utc>>)> = list
        .get("credits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| c.get("reset_type").and_then(Value::as_str) == Some("codex_rate_limits"))
        .filter(|c| c.get("status").and_then(Value::as_str) == Some("available"))
        .filter_map(|c| {
            let ends = future(c.get("expires_at").and_then(Value::as_str), now)?;
            Some((c.get("id")?.as_str()?.to_string(), ends))
        })
        .collect();
    credits.sort_by_key(|(_, ends)| ends.unwrap_or(DateTime::<Utc>::MAX_UTC));
    let (id, ends) = credits.first()?.clone();
    Some(ResetCredits { available: credits.len() as u32, next_id: Some(id), next_expires_utc: ends })
}

pub fn claude_outcome(result: &str) -> RedeemOutcome {
    match result {
        "reset" => RedeemOutcome::Reset,
        "not_limited" => RedeemOutcome::NothingToReset,
        "already_used" => RedeemOutcome::AlreadyUsed,
        "ineligible" => RedeemOutcome::NoCredit,
        "cooldown" => RedeemOutcome::Cooldown,
        "unavailable" => RedeemOutcome::Unavailable,
        other => RedeemOutcome::Failed(other.to_string()),
    }
}

pub fn codex_outcome(outcome: &str) -> RedeemOutcome {
    match outcome {
        "reset" => RedeemOutcome::Reset,
        "nothing_to_reset" | "nothingToReset" => RedeemOutcome::NothingToReset,
        "no_credit" | "noCredit" => RedeemOutcome::NoCredit,
        "already_redeemed" | "alreadyRedeemed" => RedeemOutcome::AlreadyUsed,
        other => RedeemOutcome::Failed(other.to_string()),
    }
}

/// Random v4 UUID for request/idempotency ids (std's per-instance random hasher keys).
pub fn uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    for half in bytes.chunks_mut(8) {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        half.copy_from_slice(&h.finish().to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Redeems `credit_id` for `provider_id` ("claude" or "codex"). Only call after the user confirmed.
pub fn redeem(provider_id: &str, credit_id: &str) -> RedeemOutcome {
    match provider_id {
        "claude" => crate::providers::redeem_claude_credit(credit_id, &uuid_v4()),
        "codex" => crate::providers::redeem_codex_credit(&uuid_v4()),
        _ => RedeemOutcome::Failed(i18n::pick("not supported", "desteklenmiyor").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_credits_parse_usable_grants() {
        let now = Utc::now();
        let later = (now + chrono::Duration::days(3)).to_rfc3339();
        let past = (now - chrono::Duration::days(1)).to_rfc3339();
        let v = json!({"cedar_ember": {"eligible": true, "next_grant_id": "g1", "grants": [
            {"id": "g1", "resets_left": 2, "ends_at": later, "usable_now": true},
            {"id": "g2", "resets_left": 1, "usable_now": true, "paused": true},
            {"id": "g3", "resets_left": 5, "ends_at": past, "usable_now": true},
            {"id": "g4", "resets_left": 1, "usable_now": true}
        ]}});
        let c = parse_claude(&v, now).unwrap();
        assert_eq!(c.available, 3);
        assert_eq!(c.next_id.as_deref(), Some("g1"));
        assert!(c.next_expires_utc.is_some());
    }

    #[test]
    fn claude_credits_absent_when_not_eligible_or_missing() {
        let now = Utc::now();
        assert_eq!(parse_claude(&json!({}), now), None);
        assert_eq!(parse_claude(&json!({"cedar_ember": null}), now), None);
        assert_eq!(parse_claude(&json!({"cedar_ember": {"eligible": false, "grants": []}}), now), None);
        let no_next = json!({"cedar_ember": {"eligible": true, "next_grant_id": "x",
            "grants": [{"id": "g1", "resets_left": 1, "usable_now": true}]}});
        assert_eq!(parse_claude(&no_next, now), None);
    }

    #[test]
    fn codex_credits_filter_and_sort() {
        let now = Utc::now();
        let d = |days: i64| (now + chrono::Duration::days(days)).to_rfc3339();
        let v = json!({"credits": [
            {"id": "late", "reset_type": "codex_rate_limits", "status": "available", "expires_at": d(9)},
            {"id": "soon", "reset_type": "codex_rate_limits", "status": "available", "expires_at": d(2)},
            {"id": "used", "reset_type": "codex_rate_limits", "status": "redeemed", "expires_at": d(2)},
            {"id": "old", "reset_type": "codex_rate_limits", "status": "available", "expires_at": d(-1)},
            {"id": "other", "reset_type": "something_else", "status": "available", "expires_at": d(1)}
        ]});
        let c = parse_codex(&v, now).unwrap();
        assert_eq!(c.available, 2);
        assert_eq!(c.next_id.as_deref(), Some("soon"));
        assert_eq!(parse_codex(&json!({"credits": []}), now), None);
    }

    #[test]
    fn outcome_mapping() {
        assert_eq!(claude_outcome("reset"), RedeemOutcome::Reset);
        assert_eq!(claude_outcome("not_limited"), RedeemOutcome::NothingToReset);
        assert_eq!(claude_outcome("already_used"), RedeemOutcome::AlreadyUsed);
        assert_eq!(claude_outcome("ineligible"), RedeemOutcome::NoCredit);
        assert_eq!(claude_outcome("cooldown"), RedeemOutcome::Cooldown);
        assert_eq!(claude_outcome("unavailable"), RedeemOutcome::Unavailable);
        assert_eq!(codex_outcome("reset"), RedeemOutcome::Reset);
        assert_eq!(codex_outcome("nothing_to_reset"), RedeemOutcome::NothingToReset);
        assert_eq!(codex_outcome("noCredit"), RedeemOutcome::NoCredit);
        assert_eq!(codex_outcome("already_redeemed"), RedeemOutcome::AlreadyUsed);
        assert!(matches!(codex_outcome("weird"), RedeemOutcome::Failed(_)));
    }

    #[test]
    fn uuid_is_v4_shaped_and_unique() {
        let a = uuid_v4();
        let b = uuid_v4();
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(&a[14..15], "4");
        assert!("89ab".contains(&a[19..20]));
    }
}
