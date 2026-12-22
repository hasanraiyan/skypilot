use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

const MAX_HISTORY: usize = 6;
const REPEAT_LIMIT: usize = 3;

/// Detects stuck tool-call loops (e.g. calling `click_at(500,300)` or `inspect_uia`
/// with identical args 3× in a row without changing strategy).
pub struct LoopGuard {
    recent: VecDeque<(String, u64)>,
}

impl LoopGuard {
    pub fn new() -> Self {
        Self {
            recent: VecDeque::with_capacity(MAX_HISTORY),
        }
    }

    pub fn reset(&mut self) {
        self.recent.clear();
    }

    /// Records a tool call and returns a warning message if the exact same
    /// `(tool_name, args)` has now been called `REPEAT_LIMIT` times in a row.
    pub fn check_and_record(&mut self, name: &str, args: &serde_json::Value) -> Option<String> {
        let mut hasher = DefaultHasher::new();
        name.hash(&mut hasher);
        args.to_string().hash(&mut hasher);
        let sig = hasher.finish();

        if self.recent.len() >= MAX_HISTORY {
            self.recent.pop_front();
        }
        self.recent.push_back((name.to_string(), sig));

        let consecutive = self
            .recent
            .iter()
            .rev()
            .take_while(|(_, s)| *s == sig)
            .count();

        if consecutive >= REPEAT_LIMIT {
            Some(format!(
                "Loop detected: '{name}' was called {consecutive}x in a row with identical arguments. Stop repeating it and switch strategy (e.g. inspect_uia + click_id, capture_screen, hotkey, or open_url)."
            ))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detects_three_identical_calls_in_a_row() {
        let mut guard = LoopGuard::new();
        let args = json!({ "x": 100, "y": 200 });
        assert_eq!(guard.check_and_record("click_at", &args), None);
        assert_eq!(guard.check_and_record("click_at", &args), None);
        assert!(guard.check_and_record("click_at", &args).is_some());
    }

    #[test]
    fn different_args_or_reset_clears_loop() {
        let mut guard = LoopGuard::new();
        assert_eq!(guard.check_and_record("click_at", &json!({ "x": 1 })), None);
        assert_eq!(guard.check_and_record("click_at", &json!({ "x": 1 })), None);
        assert_eq!(guard.check_and_record("click_at", &json!({ "x": 2 })), None);
        guard.reset();
        assert_eq!(guard.check_and_record("click_at", &json!({ "x": 1 })), None);
    }
}
