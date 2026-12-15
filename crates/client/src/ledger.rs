//! The Worker owns balances, daily caps and the order of entries.
use serde::Deserialize;

// A login-only Worker can provide the current balance, but it cannot
// establish whether activity exists or what daily cap applies.
pub enum History {
    BalanceOnly(String, i64),
    Available(Ledger),
}

impl History {
    pub fn preferences(&self) -> Option<super::privacy::Preferences> {
        match self {
            History::Available(l) => l.preferences,
            History::BalanceOnly(..) => None,
        }
    }
    pub fn summary(self) -> (String, i64, Option<super::privacy::Preferences>) {
        match self {
            History::Available(l) => (l.jtech_username, l.balance_credits, l.preferences),
            History::BalanceOnly(user, amount) => (user, amount, None),
        }
    }
}

#[derive(Deserialize)]
pub struct Ledger {
    pub jtech_username: String,
    pub balance_credits: i64,
    pub daily_audio_limit_min: u32,
    #[serde(default)]
    pub unread_notifications: u64,
    #[serde(default)]
    pub pending_submissions: u64,
    #[serde(default)]
    pub earning_frozen: bool,
    pub entries: Vec<Entry>,
    pub preferences: Option<super::privacy::Preferences>,
}

#[derive(Deserialize)]
pub struct Entry {
    pub delta: i64,
    pub balance_after: i64,
    reason: String,
    created_at: i64,
}

pub(crate) fn date(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|date| date.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "Unknown date".into())
}

/// Exact display value for account and history views on both clients.
pub fn format_credits(amount: i64) -> String {
    let digits = amount.unsigned_abs().to_string();
    let mut result = String::new();
    if amount < 0 {
        result.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(ch);
    }
    result
}

impl Entry {
    pub fn change(&self) -> String {
        let sign = if self.delta < 0 { "" } else { "+" };
        format!("{sign}{}", format_credits(self.delta))
    }

    pub fn balance_label(&self) -> String {
        format!("Balance {}", format_credits(self.balance_after))
    }

    pub fn date(&self) -> String {
        date(self.created_at)
    }
    pub fn label(&self) -> &'static str {
        match self.reason.as_str() {
            "starter_grant" => "Welcome credits",
            "translate_spend" => "Translation",
            "translate_refund" => "Translation refund",
            "live_stt_spend" => "Live transcription",
            "live_speech_en_spend" => "Live speech to English",
            "stt_hold" => "Transcription hold",
            "speech_en_hold" => "Speech to English hold",
            "stt_refund" => "Transcription refund",
            "speech_en_refund" => "Speech to English refund",
            "correction_reward" => "Transcript correction",
            "clip_review_bonus" => "Clip review bonus",
            "zip_reward" => "Archive approved",
            "sharing_cashback" => "Sharing cashback",
            "dispute_refund" => "Dispute refund",
            "admin_adjust" => "Balance adjustment",
            _ => "Other activity",
        }
    }
}

#[test]
fn groups_credit_amounts_without_rounding() {
    assert_eq!(format_credits(0), "0");
    assert_eq!(format_credits(10_000), "10,000");
    assert_eq!(format_credits(-1_234_567), "-1,234,567");
    assert_eq!(format_credits(i64::MIN), "-9,223,372,036,854,775,808");
    let mut entry = Entry {
        delta: 10_000,
        balance_after: 12_345,
        reason: "admin_adjust".into(),
        created_at: 0,
    };
    assert_eq!(entry.change(), "+10,000");
    assert_eq!(entry.balance_label(), "Balance 12,345");
    entry.delta = -1_234;
    assert_eq!(entry.change(), "-1,234");
}

#[test]
fn maps_ledger_reasons_to_human_labels() {
    for (reason, expected) in [
        ("live_stt_spend", "Live transcription"),
        ("live_speech_en_spend", "Live speech to English"),
        ("translate_refund", "Translation refund"),
        ("clip_review_bonus", "Clip review bonus"),
        ("unknown_future_reason", "Other activity"),
    ] {
        let entry = Entry {
            delta: 0,
            balance_after: 0,
            reason: reason.into(),
            created_at: 0,
        };
        assert_eq!(entry.label(), expected);
    }
}
