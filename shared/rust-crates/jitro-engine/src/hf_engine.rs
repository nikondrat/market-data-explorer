use std::collections::VecDeque;

struct RawTick {
    pub volume: f64,
    pub side: i8,
    pub timestamp_ms: u64,
}

pub struct HFEngine {
    buffer_size: usize,
    ticks: VecDeque<RawTick>,
}

impl HFEngine {
    pub fn new(buffer_size: usize) -> Self {
        HFEngine {
            buffer_size,
            ticks: VecDeque::with_capacity(buffer_size),
        }
    }

    /// Добавить новый тик напрямую параметрами (без аллокации объекта)
    pub fn push(&mut self, _price: f64, volume: f64, side: i8, timestamp_ms: u64) {
        if self.ticks.len() >= self.buffer_size {
            self.ticks.pop_front();
        }
        self.ticks.push_back(RawTick { volume, side, timestamp_ms });
    }

    /// Получить "Пульс" как кортеж (velocity, aggression, avg_volume, count)
    pub fn get_pulse(&self) -> (f64, f64, f64, usize) {
        if self.ticks.len() < 2 {
            return (0.0, 0.5, 0.0, self.ticks.len());
        }

        let first = self.ticks.front().unwrap();
        let last = self.ticks.back().unwrap();

        let duration_sec = (last.timestamp_ms - first.timestamp_ms) as f64 / 1000.0;

        let velocity = if duration_sec > 0.0 {
            self.ticks.len() as f64 / duration_sec
        } else {
            0.0
        };

        let mut buy_vol = 0.0;
        let mut total_vol = 0.0;
        for t in &self.ticks {
            if t.side > 0 {
                buy_vol += t.volume;
            }
            total_vol += t.volume;
        }

        let aggression = if total_vol > 0.0 {
            buy_vol / total_vol
        } else {
            0.5
        };

        let avg_volume = total_vol / self.ticks.len() as f64;

        (velocity, aggression, avg_volume, self.ticks.len())
    }

    /// Получить Order Flow Imbalance (OFI) за последние N секунд
    pub fn get_ofi(&self, window_ms: u64) -> f64 {
        if self.ticks.is_empty() {
            return 0.0;
        }

        let last_ts = self.ticks.back().unwrap().timestamp_ms;
        let start_ts = if last_ts > window_ms {
            last_ts - window_ms
        } else {
            0
        };

        let mut ofi = 0.0;
        for t in self.ticks.iter().rev() {
            if t.timestamp_ms < start_ts {
                break;
            }
            ofi += (t.side as f64) * t.volume;
        }
        ofi
    }

    /// Получить Volume Absorption Pace (VAP)
    pub fn get_absorption_score(&self, window_ms: u64) -> (f64, f64) {
        if self.ticks.is_empty() {
            return (0.0, 0.0);
        }

        let last_ts = self.ticks.back().unwrap().timestamp_ms;
        let start_ts = if last_ts > window_ms { last_ts - window_ms } else { 0 };

        let mut buy_absorption = 0.0;
        let mut sell_absorption = 0.0;

        for t in self.ticks.iter().rev() {
            if t.timestamp_ms < start_ts { break; }
            if t.side > 0 {
                buy_absorption += t.volume;
            } else {
                sell_absorption += t.volume;
            }
        }

        (buy_absorption, sell_absorption)
    }

    pub fn clear(&mut self) {
        self.ticks.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hf_engine_pulse() {
        let mut engine = HFEngine::new(10);
        engine.push(100.0, 10.0, 1, 1000);
        engine.push(101.0, 20.0, -1, 2000);
        
        let (vel, agg, avg_vol, count) = engine.get_pulse();
        assert_eq!(count, 2);
        assert_eq!(vel, 2.0 / 1.0); 
        assert!((agg - 0.333).abs() < 0.01);
        assert_eq!(avg_vol, 15.0);
    }
}
