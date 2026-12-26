//! Dữ liệu và logic thuần Rust, không phụ thuộc Android nên test được trên máy tính.

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub battery_percent: Option<u8>,
    pub charging: bool,
    pub battery_temp_c: Option<f32>,
    pub ram_total: u64,
    pub ram_available: u64,
    pub low_memory: bool,
    /// Mức nhiệt của Android: 0 (bình thường) đến 6 (sắp tắt máy). Cần Android 10+.
    pub thermal_status: Option<i32>,
    pub power_save: bool,
    pub refresh_rate: Option<f32>,
}

impl Stats {
    pub fn ram_used_ratio(&self) -> f32 {
        if self.ram_total == 0 {
            return 0.0;
        }
        let used = self.ram_total.saturating_sub(self.ram_available);
        used as f32 / self.ram_total as f32
    }
}

pub fn battery_percent(level: i32, scale: i32) -> Option<u8> {
    if level < 0 || scale <= 0 {
        return None;
    }
    Some((i64::from(level) * 100 / i64::from(scale)).min(100) as u8)
}

pub fn thermal_label(status: i32) -> &'static str {
    match status {
        0 => "Bình thường",
        1 => "Hơi ấm",
        2 => "Nóng vừa",
        3 => "Nóng",
        4..=6 => "Quá nóng",
        _ => "Không rõ",
    }
}

/// Lời khuyên trước khi chơi game, dựa trên thông số hiện tại.
pub fn advice(s: &Stats) -> Vec<&'static str> {
    let mut tips = Vec::new();
    if s.power_save {
        tips.push("Tắt tiết kiệm pin để máy không giảm hiệu năng.");
    }
    if s.thermal_status.is_some_and(|t| t >= 2) || s.battery_temp_c.is_some_and(|t| t >= 42.0) {
        tips.push("Máy đang nóng: nghỉ vài phút, tháo ốp, tránh vừa sạc vừa chơi.");
    }
    if s.low_memory || s.ram_used_ratio() > 0.85 {
        tips.push("RAM sắp đầy: đóng bớt ứng dụng đang mở.");
    }
    if !s.charging && s.battery_percent.is_some_and(|p| p <= 20) {
        tips.push("Pin yếu: nên sạc trước khi chơi.");
    }
    tips
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery() {
        assert_eq!(battery_percent(50, 100), Some(50));
        assert_eq!(battery_percent(128, 255), Some(50));
        assert_eq!(battery_percent(-1, 100), None);
        assert_eq!(battery_percent(1, 0), None);
    }

    #[test]
    fn ram_ratio() {
        let mut s = Stats::default();
        assert_eq!(s.ram_used_ratio(), 0.0);
        s.ram_total = 8;
        s.ram_available = 2;
        assert_eq!(s.ram_used_ratio(), 0.75);
    }

    #[test]
    fn advice_rules() {
        assert!(advice(&Stats::default()).is_empty());
        let bad = Stats {
            battery_percent: Some(10),
            battery_temp_c: Some(45.0),
            low_memory: true,
            power_save: true,
            ..Stats::default()
        };
        assert_eq!(advice(&bad).len(), 4);
    }
}
