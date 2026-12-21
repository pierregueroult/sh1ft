//! The page dialogs dismissed since the previous answer, kept small whatever the page does.

/// Messages kept until the next answer; the others are only counted.
const KEPT: usize = 16;
/// Bytes kept of one message, cut at a character boundary.
const MESSAGE_BYTES: usize = 1024;

/// The messages waiting for the next answer, and how many more were dropped. A page that opens
/// dialogs in a loop costs at most 16 short strings and a counter.
#[derive(Debug, Default)]
pub(crate) struct Dismissed {
    messages: Vec<String>,
    more: usize,
}

impl Dismissed {
    pub(crate) fn record(&mut self, message: &str) {
        if self.messages.len() >= KEPT {
            self.more = self.more.saturating_add(1);
            return;
        }
        self.messages.push(cut(message));
    }

    /// The messages and the count of the others; the list starts empty again.
    pub(crate) fn take(&mut self) -> (Vec<String>, usize) {
        let taken = std::mem::take(self);
        (taken.messages, taken.more)
    }
}

/// Copies only the kept part, never the whole message.
fn cut(message: &str) -> String {
    if message.len() <= MESSAGE_BYTES {
        return message.to_owned();
    }
    let end = (0..=MESSAGE_BYTES)
        .rev()
        .find(|&at| message.is_char_boundary(at))
        .unwrap_or_default();
    format!("{}...", &message[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twenty_long_dialogs_keep_sixteen_cut_messages() {
        let mut dismissed = Dismissed::default();
        for _ in 0..20 {
            dismissed.record(&"x".repeat(4096));
        }
        let (messages, more) = dismissed.take();
        assert_eq!(messages.len(), 16);
        assert_eq!(more, 4);
        for message in &messages {
            assert_eq!(message.len(), 1024 + "...".len());
            assert!(message.ends_with("..."));
        }
        assert_eq!(dismissed.take(), (Vec::new(), 0), "taken once");
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        let mut dismissed = Dismissed::default();
        // "ô" is two bytes: 1023 of them start the cut on a character's second byte.
        dismissed.record(&format!("x{}", "ô".repeat(1000)));
        dismissed.record("Hôtel Brumelonde");
        let (messages, more) = dismissed.take();
        assert_eq!(more, 0);
        assert_eq!(messages[0], format!("x{}...", "ô".repeat(511)));
        assert_eq!(
            messages[1], "Hôtel Brumelonde",
            "a short message stays whole"
        );
    }
}
