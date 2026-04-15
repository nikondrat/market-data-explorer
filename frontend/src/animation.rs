use crate::models::OrderBookLevels;
use std::rc::Rc;

const MAX_ANIMATION_FRAMES: u32 = 1000;
const DEFAULT_DURATION_MS: f32 = 300.0;

#[derive(Debug, Clone)]
pub struct AnimationState {
    prev: Rc<OrderBookLevels>,
    target: Rc<OrderBookLevels>,
    deltas: Vec<f64>,
    progress: f32,
    duration_ms: f32,
    is_animating: bool,
    frame_count: u32,
}

impl AnimationState {
    /// Create new animation state with initial orderbook
    pub fn new(initial: Rc<OrderBookLevels>) -> Self {
        let deltas = vec![0.0; initial.bids.len() + initial.asks.len()];
        Self {
            prev: initial.clone(),
            target: initial,
            deltas,
            progress: 0.0,
            duration_ms: DEFAULT_DURATION_MS,
            is_animating: false,
            frame_count: 0,
        }
    }

    /// Start animation to target orderbook, handling mid-animation transitions smoothly
    pub fn start(&mut self, target: Rc<OrderBookLevels>) {
        // If mid-animation, use lerp_current as new "prev" for smooth transition
        if self.is_animating {
            let current_lerped = self.lerp_current();
            self.prev = Rc::new(current_lerped);
        }

        self.target = target;
        self.deltas = self.calculate_deltas();
        self.progress = 0.0;
        self.is_animating = true;
        self.frame_count = 0;
    }

    /// Pre-calculate deltas for fast lerp interpolation
    fn calculate_deltas(&self) -> Vec<f64> {
        let mut deltas = Vec::new();

        // Deltas for bids
        let max_len = self.prev.bids.len().max(self.target.bids.len());
        for i in 0..max_len {
            let prev_qty = self.prev.bids.get(i).map(|&(_, q)| q).unwrap_or(0.0);
            let target_qty = self.target.bids.get(i).map(|&(_, q)| q).unwrap_or(0.0);
            deltas.push(target_qty - prev_qty);
        }

        // Deltas for asks
        let max_len = self.prev.asks.len().max(self.target.asks.len());
        for i in 0..max_len {
            let prev_qty = self.prev.asks.get(i).map(|&(_, q)| q).unwrap_or(0.0);
            let target_qty = self.target.asks.get(i).map(|&(_, q)| q).unwrap_or(0.0);
            deltas.push(target_qty - prev_qty);
        }

        deltas
    }

    /// Get current interpolated orderbook using pre-calculated deltas
    pub fn lerp_current(&self) -> OrderBookLevels {
        let mut bids = Vec::new();
        let mut asks = Vec::new();

        let bid_len = self.prev.bids.len().max(self.target.bids.len());
        let ask_len = self.prev.asks.len().max(self.target.asks.len());

        // Lerp bids
        for i in 0..bid_len {
            let prev_level = self.prev.bids.get(i);
            let target_level = self.target.bids.get(i);

            let price = target_level.or(prev_level).map(|&(p, _)| p).unwrap_or(0.0);
            let prev_qty = prev_level.map(|&(_, q)| q).unwrap_or(0.0);
            let delta = self.deltas.get(i).copied().unwrap_or(0.0);
            let qty = prev_qty + delta * self.progress as f64;

            if qty > 0.0 {
                bids.push((price, qty));
            }
        }

        // Lerp asks
        for i in 0..ask_len {
            let prev_level = self.prev.asks.get(i);
            let target_level = self.target.asks.get(i);

            let price = target_level.or(prev_level).map(|&(p, _)| p).unwrap_or(0.0);
            let prev_qty = prev_level.map(|&(_, q)| q).unwrap_or(0.0);
            let delta = self.deltas.get(bid_len + i).copied().unwrap_or(0.0);
            let qty = prev_qty + delta * self.progress as f64;

            if qty > 0.0 {
                asks.push((price, qty));
            }
        }

        OrderBookLevels { bids, asks }
    }

    /// Update animation progress, returns true if still animating
    pub fn update(&mut self, delta_time_ms: f32) -> bool {
        if !self.is_animating {
            return false;
        }

        // Safety timeout: prevent stuck animations
        self.frame_count += 1;
        if self.frame_count >= MAX_ANIMATION_FRAMES {
            self.complete();
            return false;
        }

        self.progress += delta_time_ms / self.duration_ms;

        if self.progress >= 1.0 {
            self.complete();
            return false;
        }

        true
    }

    /// Complete animation and snap to target
    fn complete(&mut self) {
        self.progress = 1.0;
        self.is_animating = false;
        self.prev = self.target.clone();
        self.frame_count = 0;
    }

    /// Check if animation is currently running
    pub fn is_animating(&self) -> bool {
        self.is_animating
    }

    /// Get current animation progress (0.0 to 1.0)
    pub fn progress(&self) -> f32 {
        self.progress
    }

    /// Get current target orderbook (useful for rendering during animation)
    pub fn target(&self) -> &OrderBookLevels {
        &self.target
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_orderbook(quantities: Vec<f64>) -> OrderBookLevels {
        OrderBookLevels {
            bids: quantities.iter().map(|&q| (100.0, q)).collect(),
            asks: quantities.iter().map(|&q| (101.0, q)).collect(),
        }
    }

    #[test]
    fn test_animation_start() {
        let prev = Rc::new(create_test_orderbook(vec![100.0, 80.0, 60.0]));
        let target = Rc::new(create_test_orderbook(vec![150.0, 120.0, 90.0]));

        let mut state = AnimationState::new(prev);
        state.start(target);

        assert_eq!(state.progress, 0.0);
        assert!(state.is_animating);
        assert_eq!(state.deltas[0], 50.0); // 150 - 100
    }

    #[test]
    fn test_lerp_interpolation() {
        let prev = Rc::new(create_test_orderbook(vec![100.0, 80.0]));
        let target = Rc::new(create_test_orderbook(vec![200.0, 120.0]));

        let mut state = AnimationState::new(prev);
        state.start(target);

        // At 50% progress
        state.progress = 0.5;
        let lerped = state.lerp_current();

        assert_eq!(lerped.bids[0].1, 150.0); // 100 + (200-100)*0.5
        assert_eq!(lerped.bids[1].1, 100.0); // 80 + (120-80)*0.5
    }

    #[test]
    fn test_animation_update() {
        let prev = Rc::new(create_test_orderbook(vec![100.0]));
        let target = Rc::new(create_test_orderbook(vec![200.0]));

        let mut state = AnimationState::new(prev);
        state.start(target);

        // Simulate 150ms of 300ms animation
        let still_animating = state.update(150.0);
        assert!(still_animating);
        assert!(state.progress > 0.0 && state.progress < 1.0);

        // Complete the animation
        state.update(150.0);
        assert_eq!(state.progress, 1.0);
        assert!(!state.is_animating());
    }

    #[test]
    fn test_mid_animation_transition() {
        let initial = Rc::new(create_test_orderbook(vec![100.0]));
        let second = Rc::new(create_test_orderbook(vec![200.0]));
        let third = Rc::new(create_test_orderbook(vec![300.0]));

        let mut state = AnimationState::new(initial);
        state.start(second.clone());

        // Halfway to second target
        state.progress = 0.5;
        let mid_value = state.lerp_current().bids[0].1;
        assert_eq!(mid_value, 150.0); // 100 + (200-100)*0.5

        // Start new animation while still animating
        state.start(third);

        // Should start from current lerped value (150), not from original (100)
        assert_eq!(state.progress, 0.0);
        assert!(state.is_animating);
        // New delta should be from 150 to 300 = 150
        assert_eq!(state.deltas[0], 150.0);
    }

    #[test]
    fn test_timeout_safety() {
        let prev = Rc::new(create_test_orderbook(vec![100.0]));
        let target = Rc::new(create_test_orderbook(vec![200.0]));

        let mut state = AnimationState::new(prev);
        state.start(target);

        // Simulate many frames
        for _ in 0..1001 {
            if !state.update(1.0) {
                break;
            }
        }

        // Should have stopped due to timeout
        assert!(!state.is_animating());
        assert_eq!(state.progress, 1.0);
    }

    #[test]
    fn test_fast_scrubbing() {
        let mut state = AnimationState::new(Rc::new(create_test_orderbook(vec![100.0])));
        state.start(Rc::new(create_test_orderbook(vec![200.0])));

        state.progress = 0.3; // Simulate mid-animation

        let new_target = Rc::new(create_test_orderbook(vec![300.0]));
        state.start(new_target);

        // Should continue from lerped value, not jump
        let expected_prev = 100.0 + (200.0 - 100.0) * 0.3;
        let actual_prev = state.prev.bids[0].1;
        assert!((actual_prev - expected_prev).abs() < 1.0);
    }

    #[test]
    fn test_timeout_safety_edge_case() {
        let mut state = AnimationState::new(Rc::new(create_test_orderbook(vec![100.0])));
        state.start(Rc::new(create_test_orderbook(vec![200.0])));

        state.frame_count = MAX_ANIMATION_FRAMES + 1;
        state.update(0.016);

        assert!(!state.is_animating());
        assert_eq!(state.progress, 1.0);
    }
}
