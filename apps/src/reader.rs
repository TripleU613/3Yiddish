//! Keep the complete transcript independent of the reader's animation cursor.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Reader {
    pub text: String,
    cursor: usize,
    holds: VecDeque<Option<u64>>,
    due: Option<Instant>,
    settle: Option<Instant>,
    pub travel_ms: i32,
}

impl Reader {
    // Already visible captions belong on the page, not in the animation queue.
    pub fn settled(text: String) -> Self {
        Self {
            cursor: text.len(),
            text,
            ..Self::default()
        }
    }

    // A rolling preview replaces its predecessor. Keep the already displayed
    // common prefix and animate only new or corrected words.
    pub fn revise(&mut self, text: String, source: &serde_json::Value) {
        if self.text == text {
            // A final result can confirm the preview but add word timings.
            self.update_timings(source);
            return;
        }
        let common = self
            .text
            .split_whitespace()
            .zip(text.split_whitespace())
            .take_while(|(a, b)| a == b)
            .count();
        let shown = common.min(self.text[..self.cursor].split_whitespace().count());
        let count = text.split_whitespace().count();
        self.cursor = text
            .split_whitespace()
            .nth(shown)
            .map_or(text.len(), |word| {
                word.as_ptr() as usize - text.as_ptr() as usize
            });
        self.holds.truncate(common.saturating_sub(shown));
        self.holds.resize(count - shown, None);
        if self.holds.is_empty() {
            self.settle = Some(Instant::now());
        }
        self.text = text;
        self.update_timings(source);
    }

    fn update_timings(&mut self, source: &serde_json::Value) {
        if !self.holds.is_empty()
            && let Some(chunk) = source["text"].as_str().map(str::trim)
            && !chunk.is_empty()
            && let Some(prefix) = self.text.trim_end().strip_suffix(chunk)
            && (prefix.is_empty() || prefix.ends_with(char::is_whitespace))
            && let Ok(words) = three_yiddish_client::export::timed_words(chunk, source)
        {
            for (i, hold) in self.holds.iter_mut().rev().take(words.len()).enumerate() {
                let k = words.len() - 1 - i;
                let (_, start, end) = words[k];
                let next = words.get(k + 1).map_or(end, |w| w.1);
                *hold = Some((next - start).clamp(150, 1200));
            }
        }
    }

    pub fn advance(&mut self, now: Instant) -> Option<(&str, &str)> {
        if self.due.is_some_and(|due| now < due) {
            return None;
        }
        if self.holds.is_empty() {
            if self.settle.is_some_and(|due| now >= due) {
                self.settle = None;
                self.due = Some(now + Duration::from_millis(285));
                self.travel_ms = 285;
                return Some((self.text.trim_end(), ""));
            }
            return None;
        }
        let rest = self.text[self.cursor..].trim_start();
        let start = self.text.len() - rest.len();
        let word = rest.split_whitespace().next()?;
        self.cursor = start + word.len();
        let count = self.holds.len();
        let (hold, travel) = match count {
            1..=3 => (260, 210),
            4..=10 => (190, 165),
            _ => (145, 130),
        };
        let extra = word.chars().count().saturating_sub(6).min(8) as u64 * 12;
        let pause = if word.ends_with(['.', '!', '?', '׃']) {
            90
        } else {
            0
        };
        let estimated = hold + travel + extra + pause;
        let ms = match self.holds.pop_front()? {
            Some(hold) if count <= 16 => hold,
            Some(hold) => hold.min(estimated),
            None => estimated,
        };
        self.travel_ms = travel.min((ms * 2 / 3).min(ms.saturating_sub(40))).max(100) as i32;
        self.settle =
            Some(now + Duration::from_millis(1150 + self.travel_ms as u64 + extra + pause));
        self.due = Some(now + Duration::from_millis(ms));
        Some((self.text[..start].trim_end(), word))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switching_to_reader_does_not_replay_existing_captions() {
        let mut r = Reader::settled("שלום עליכם".into());
        r.revise("שלום עליכם יעצט".into(), &serde_json::Value::Null);
        assert_eq!(r.advance(Instant::now()), Some(("שלום עליכם", "יעצט")));
    }

    #[test]
    fn rolling_hypotheses_revise_only_the_unstable_suffix() {
        let mut r = Reader::default();
        let now = Instant::now();
        r.revise("איין צוויי".into(), &serde_json::Value::Null);
        assert_eq!(r.advance(now), Some(("", "איין")));
        r.revise("איין איין דריי".into(), &serde_json::Value::Null);
        assert_eq!(
            r.advance(now + Duration::from_secs(1)),
            Some(("איין", "איין"))
        );
        r.revise("איין צוויי דריי".into(), &serde_json::Value::Null);
        assert_eq!(
            r.advance(now + Duration::from_secs(2)),
            Some(("איין", "צוויי"))
        );
        assert_eq!(
            r.advance(now + Duration::from_secs(3)),
            Some(("איין צוויי", "דריי"))
        );
    }
    #[test]
    fn confirmed_preview_updates_only_queued_whole_words() {
        let mut r = Reader::default();
        let now = Instant::now();
        let text = "א גוטן טאג";
        r.revise(text.into(), &serde_json::Value::Null);
        assert_eq!(r.advance(now), Some(("", "א")));
        let source = serde_json::json!({"text":text, "words":[
            {"word":"א","start":0.0,"end":0.1},
            {"word":"גוטן","start":0.1,"end":0.3},
            {"word":"טאג","start":0.9,"end":1.1}
        ]});
        r.revise(text.into(), &source);
        // A suffix inside a word must not override the last word's duration.
        r.revise(
            text.into(),
            &serde_json::json!({
                "text":"אג", "words":[{"word":"אג","start":0.0,"end":1.0}]
            }),
        );
        assert_eq!(r.holds, [Some(800), Some(200)]);
        let next = now + Duration::from_millis(470);
        assert_eq!(r.advance(next), Some(("א", "גוטן")));
        assert!(r.advance(next + Duration::from_millis(799)).is_none());
        assert_eq!(
            r.advance(next + Duration::from_millis(800)),
            Some(("א גוטן", "טאג"))
        );
    }

    #[test]
    fn follows_onsets_and_falls_back_for_mismatched_text() {
        let mut r = Reader::default();
        let now = Instant::now();
        let mut source = serde_json::json!({"text":"א גוטן!","segments":[{"words":[
            {"word":"א","start":0.1,"end":0.3},
            {"word":"גוטן","start":0.9,"end":1.1}
        ]}]});
        r.revise("א גוטן!".into(), &source);
        source["text"] = "צוויי דריי".into();
        r.revise("א גוטן! צוויי דריי".into(), &source);
        let mut at = |ms| {
            r.advance(now + Duration::from_millis(ms))
                .map(|(_, w)| w.to_owned())
        };
        assert_eq!(at(0).as_deref(), Some("א"));
        assert!(at(799).is_none());
        assert_eq!(at(800).as_deref(), Some("גוטן!"));
        assert_eq!(at(1000).as_deref(), Some("צוויי"));
        assert_eq!(at(1470).as_deref(), Some("דריי"));
    }

    #[test]
    fn preserves_paragraphs_repeats_and_unshown_tail() {
        let mut r = Reader::default();
        let now = Instant::now();
        r.revise("איין איין\n\nצוויי".into(), &serde_json::Value::Null);
        assert_eq!(r.advance(now), Some(("", "איין")));
        assert!(r.advance(now).is_none());
        r.revise(r.text.clone(), &serde_json::Value::Null);
        r.revise(
            "איין איין\n\nצוויי דריי\n\nפיר".into(),
            &serde_json::Value::Null,
        );
        assert_eq!(r.text, "איין איין\n\nצוויי דריי\n\nפיר");
        let mut words = vec![];
        for i in 1..=4 {
            if let Some((_, word)) = r.advance(now + Duration::from_secs(i)) {
                words.push(word.to_owned());
            }
        }
        let full = r.text.clone();
        assert_eq!(
            r.advance(now + Duration::from_secs(6)),
            Some((full.as_str(), ""))
        );
        assert!(r.advance(now + Duration::from_secs(7)).is_none());
        assert_eq!(words, ["איין", "צוויי", "דריי", "פיר"]);
    }

    #[test]
    fn revise_never_interrupts_active_flight_before_due() {
        let mut r = Reader::default();
        let now = Instant::now();
        r.revise("שלום עליכם".into(), &serde_json::Value::Null);
        assert_eq!(r.advance(now), Some(("", "שלום")));
        // A rolling revision trims the trailing word mid-flight; settle must wait for `due`.
        r.revise("שלום".into(), &serde_json::Value::Null);
        assert!(r.advance(now + Duration::from_millis(100)).is_none());
        assert!(r.advance(now + Duration::from_millis(469)).is_none());
        assert_eq!(r.advance(now + Duration::from_millis(470)), Some(("שלום", "")));
    }
}
