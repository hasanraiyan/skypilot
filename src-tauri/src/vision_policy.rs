use std::time::{Duration, Instant};

pub const THUMB_W: usize = 16;
pub const THUMB_H: usize = 10;
pub const THUMB_LEN: usize = THUMB_W * THUMB_H;

/// Backoff curve during an active task after a tool action runs.
/// Fast right after an action (to see the immediate UI result), then slows down.
#[allow(dead_code)]
const SETTLE_DELAY: Duration = Duration::from_millis(380);
#[allow(dead_code)]
const BACKOFF_STEPS: &[Duration] = &[
    Duration::from_millis(1000),
    Duration::from_millis(2000),
    Duration::from_millis(3000),
];
/// Hard safety cap: if no prompt/speech/tool happened for this long, drop back to 0 FPS.
#[allow(dead_code)]
const TASK_HARD_TIMEOUT: Duration = Duration::from_secs(20);
/// Perceptual grayscale diff threshold (0..=255 scale) ignoring clock ticks / cursor blinks.
#[allow(dead_code)]
const PERCEPTUAL_DIFF_THRESHOLD: f32 = 3.5;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionState {
    /// 0 FPS: session is waiting quietly. Nothing transmitted automatically.
    Idle,
    /// Task just started (text prompt, voice VAD, or capture_screen). Wants 1 fresh frame ASAP.
    TaskStarted,
    /// Tool executed recently: wait for UI settle, send frame if meaningfully changed, then back off.
    ActionSettling,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendReason {
    TaskStartSnapshot,
    PostActionSettle,
    MeaningfulUiChange,
}

/// Computes mean absolute difference between two 16×10 grayscale thumbnails (0.0..=255.0).
pub fn thumbnail_diff(a: &[u8; THUMB_LEN], b: &[u8; THUMB_LEN]) -> f32 {
    let sum: u32 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y) as u32)
        .sum();
    sum as f32 / THUMB_LEN as f32
}

/// Provider-neutral Adaptive Vision Controller.
/// Replaces dumb continuous 1 FPS streaming with task-scoped, diff-gated, backoff-paced vision.
#[allow(dead_code)]
pub struct AdaptiveVisionController {
    state: VisionState,
    last_activity: Instant,
    next_send_at: Option<Instant>,
    backoff_idx: usize,
    last_sent_thumb: Option<[u8; THUMB_LEN]>,
    pending_forced: bool,
    frames_sent_in_task: u32,
}

#[allow(dead_code)]
impl AdaptiveVisionController {
    pub fn new() -> Self {
        Self {
            state: VisionState::Idle,
            last_activity: Instant::now(),
            next_send_at: None,
            backoff_idx: 0,
            last_sent_thumb: None,
            pending_forced: false,
            frames_sent_in_task: 0,
        }
    }

    #[cfg(test)]
    pub fn state(&self) -> VisionState {
        self.state
    }

    pub fn is_armed(&self) -> bool {
        self.state != VisionState::Idle
    }

    /// Call when the user submits a text command, finishes speaking (VAD), or model asks to see screen.
    pub fn on_task_trigger(&mut self, now: Instant) {
        self.state = VisionState::TaskStarted;
        self.last_activity = now;
        self.next_send_at = Some(now);
        self.backoff_idx = 0;
        self.pending_forced = true;
    }

    /// Call immediately after a mutating/navigation tool finishes executing.
    pub fn on_tool_finished(&mut self, now: Instant) {
        self.state = VisionState::ActionSettling;
        self.last_activity = now;
        self.next_send_at = Some(now + SETTLE_DELAY);
        self.backoff_idx = 0;
        self.pending_forced = true;
    }

    /// Call on `turnComplete` when no tool call is in flight: immediately drop back to 0 FPS!
    pub fn on_turn_complete(&mut self) {
        self.state = VisionState::Idle;
        self.next_send_at = None;
        self.backoff_idx = 0;
        self.pending_forced = false;
        self.frames_sent_in_task = 0;
    }

    /// Checks whether the controller wants the capture worker to encode a frame right now.
    pub fn wants_capture(&mut self, now: Instant) -> bool {
        if self.state == VisionState::Idle {
            return false;
        }
        if now.duration_since(self.last_activity) >= TASK_HARD_TIMEOUT {
            self.on_turn_complete();
            return false;
        }
        self.next_send_at.map(|t| now >= t).unwrap_or(false)
    }

    /// Decides whether to transmit the latest frame (based on state, timing, speaking flag, and perceptual diff).
    pub fn should_send(
        &mut self,
        now: Instant,
        ai_speaking: bool,
        thumb: &[u8; THUMB_LEN],
    ) -> Option<SendReason> {
        if self.state == VisionState::Idle || ai_speaking {
            return None;
        }
        if now.duration_since(self.last_activity) >= TASK_HARD_TIMEOUT {
            self.on_turn_complete();
            return None;
        }
        if let Some(due) = self.next_send_at {
            if now < due {
                return None;
            }
        } else {
            return None;
        }

        let diff = self
            .last_sent_thumb
            .as_ref()
            .map(|prev| thumbnail_diff(prev, thumb))
            .unwrap_or(255.0);

        let reason = if self.pending_forced {
            self.pending_forced = false;
            match self.state {
                VisionState::TaskStarted => SendReason::TaskStartSnapshot,
                _ => SendReason::PostActionSettle,
            }
        } else if diff >= PERCEPTUAL_DIFF_THRESHOLD {
            SendReason::MeaningfulUiChange
        } else {
            // Screen did not meaningfully change — back off without poking the model!
            let step = BACKOFF_STEPS[self.backoff_idx.min(BACKOFF_STEPS.len() - 1)];
            self.backoff_idx = (self.backoff_idx + 1).min(BACKOFF_STEPS.len() - 1);
            self.next_send_at = Some(now + step);
            return None;
        };

        self.last_sent_thumb = Some(*thumb);
        self.frames_sent_in_task += 1;

        // After sending a snapshot, transition to adaptive backoff monitoring until turnComplete.
        self.state = VisionState::ActionSettling;
        let next_delay = BACKOFF_STEPS[self.backoff_idx.min(BACKOFF_STEPS.len() - 1)];
        self.backoff_idx = (self.backoff_idx + 1).min(BACKOFF_STEPS.len() - 1);
        self.next_send_at = Some(now + next_delay);

        Some(reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_never_sends() {
        let mut ctrl = AdaptiveVisionController::new();
        let now = Instant::now();
        let thumb = [10u8; THUMB_LEN];
        assert!(!ctrl.is_armed());
        assert!(!ctrl.wants_capture(now));
        assert_eq!(ctrl.should_send(now, false, &thumb), None);
    }

    #[test]
    fn task_trigger_sends_once_then_skips_unchanged_and_stops_on_turn_complete() {
        let mut ctrl = AdaptiveVisionController::new();
        let t0 = Instant::now();
        let frame_a = [20u8; THUMB_LEN];
        let mut frame_minor = [20u8; THUMB_LEN];
        frame_minor[0] = 22; // tiny clock tick change

        ctrl.on_task_trigger(t0);
        assert_eq!(
            ctrl.should_send(t0, false, &frame_a),
            Some(SendReason::TaskStartSnapshot)
        );
        // Too soon for next frame
        assert_eq!(
            ctrl.should_send(t0 + Duration::from_millis(500), false, &frame_a),
            None
        );
        // After backoff, tiny diff is ignored
        assert_eq!(
            ctrl.should_send(t0 + Duration::from_millis(1200), false, &frame_minor),
            None
        );

        // Big UI change IS sent
        let frame_b = [100u8; THUMB_LEN];
        assert_eq!(
            ctrl.should_send(t0 + Duration::from_millis(3500), false, &frame_b),
            Some(SendReason::MeaningfulUiChange)
        );

        // turnComplete drops straight back to 0 FPS
        ctrl.on_turn_complete();
        assert!(!ctrl.is_armed());
        assert_eq!(
            ctrl.should_send(t0 + Duration::from_millis(10000), false, &[200u8; THUMB_LEN]),
            None
        );
    }

    #[test]
    fn never_sends_while_ai_speaking() {
        let mut ctrl = AdaptiveVisionController::new();
        let t0 = Instant::now();
        ctrl.on_task_trigger(t0);
        assert_eq!(ctrl.should_send(t0, true, &[50u8; THUMB_LEN]), None);
    }

    #[test]
    fn tool_finish_waits_for_settle_then_sends() {
        let mut ctrl = AdaptiveVisionController::new();
        let t0 = Instant::now();
        ctrl.on_tool_finished(t0);
        assert_eq!(ctrl.should_send(t0 + Duration::from_millis(100), false, &[10u8; THUMB_LEN]), None);
        assert_eq!(
            ctrl.should_send(t0 + Duration::from_millis(420), false, &[10u8; THUMB_LEN]),
            Some(SendReason::PostActionSettle)
        );
    }

    #[test]
    fn hard_timeout_disarms_vision() {
        let mut ctrl = AdaptiveVisionController::new();
        let t0 = Instant::now();
        ctrl.on_task_trigger(t0);
        assert!(!ctrl.wants_capture(t0 + Duration::from_secs(21)));
        assert_eq!(ctrl.state(), VisionState::Idle);
    }
}
