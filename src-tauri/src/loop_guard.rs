use std::collections::hash_map::DefaultHasher;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

const MAX_HISTORY: usize = 12;
const REPEAT_LIMIT: usize = 3;

/// Detects stuck tool-call loops:
/// - Identical single calls: `A, A, A`
/// - Repeating 2-step cycles: `A, B, A, B, A, B`
/// - Repeating 3-step cycles: `A, B, C, A, B, C`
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

    /// Records a tool call and returns a warning message if a single-call or multi-step cycle loop is detected.
    pub fn check_and_record(&mut self, name: &str, args: &serde_json::Value) -> Option<String> {
        let mut hasher = DefaultHasher::new();
        name.hash(&mut hasher);
        args.to_string().hash(&mut hasher);
        let sig = hasher.finish();

        if self.recent.len() >= MAX_HISTORY {
            self.recent.pop_front();
        }
        self.recent.push_back((name.to_string(), sig));

        // 1. Consecutive identical calls: A, A, A
        let consecutive = self
            .recent
            .iter()
            .rev()
            .take_while(|(_, s)| *s == sig)
            .count();
        if consecutive >= REPEAT_LIMIT {
            return Some(format!(
                "Loop detected: '{name}' was called {consecutive}x in a row with identical args. Stop repeating and switch strategy (e.g. set_window_state, click_id, hotkey, or ask the user)."
            ));
        }

        // 2. Repeating 2-step or 3-step cycle: A,B,A,B or A,B,C,A,B,C
        let len = self.recent.len();
        for period in [2usize, 3usize] {
            if len >= period * 2 {
                let tail_matches = (0..period).all(|i| {
                    self.recent[len - 1 - i].1 == self.recent[len - 1 - i - period].1
                });
                if tail_matches {
                    return Some(format!(
                        "Cycle loop detected: repeating {period}-step tool sequence ending in '{name}'. Stop retrying this pattern and switch to a native API tool (like set_window_state / open_url) or explain the blocker once."
                    ));
                }
            }
        }

        None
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
    fn detects_three_step_cycle_loop() {
        let mut guard = LoopGuard::new();
        let a = json!({ "hwnd": 1 });
        let b = json!({ "keys": ["alt", "space"] });
        let c = json!({ "key": "n" });
        assert_eq!(guard.check_and_record("focus_window", &a), None);
        assert_eq!(guard.check_and_record("hotkey", &b), None);
        assert_eq!(guard.check_and_record("press_key", &c), None);
        assert_eq!(guard.check_and_record("focus_window", &a), None);
        assert_eq!(guard.check_and_record("hotkey", &b), None);
        assert!(guard.check_and_record("press_key", &c).is_some());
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
