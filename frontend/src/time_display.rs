//! Форматирование времени для отображения по глобальному режиму (Local / UTC / Custom TZ).
//!
//! Режим **Local** в этом приложении — часовой пояс MOEX (`Europe/Moscow`), а не системный
//! `chrono::Local`, чтобы время на графике совпадало с ожидаемым «локальным» для рынка.

use chrono::{DateTime, TimeZone, Utc};
use chrono_tz::Europe::Moscow;
use chrono_tz::Tz;

/// Режим отображения времени.
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayTimezone {
    Local,
    Utc,
    Custom(String), // IANA name, e.g. "Europe/Moscow"
}

impl Default for DisplayTimezone {
    fn default() -> Self {
        Self::Local
    }
}

/// Парсит строку из конфига в DisplayTimezone.
/// "UTC" -> Utc, "Europe/Moscow" -> Custom("Europe/Moscow"), пусто/None -> Local (отображение как MSK).
pub fn display_timezone_from_config(s: Option<&str>) -> DisplayTimezone {
    match s.map(str::trim) {
        None | Some("") => DisplayTimezone::Local,
        Some("UTC") => DisplayTimezone::Utc,
        Some(name) => DisplayTimezone::Custom(name.to_string()),
    }
}

/// Returns true if the string is a valid IANA timezone name (for Custom mode).
pub fn is_valid_timezone_name(s: &str) -> bool {
    s.trim().parse::<Tz>().is_ok()
}

/// Парсит UTC-строку в DateTime<Utc>. Поддерживает RFC3339 и "YYYY-MM-DD HH:MM:SS".
pub fn parse_utc(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(Utc.from_utc_datetime(&naive));
    }
    None
}

/// Форматирует UTC-строку для отображения согласно режиму.
/// Формат вывода: "%Y-%m-%d %H:%M:%S".
pub fn format_display_time(utc_str: &str, mode: &DisplayTimezone) -> String {
    let utc_dt = match parse_utc(utc_str) {
        Some(d) => d,
        None => return utc_str.to_string(),
    };
    match mode {
        DisplayTimezone::Local => utc_dt
            .with_timezone(&Moscow)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
        DisplayTimezone::Utc => utc_dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        DisplayTimezone::Custom(tz_name) => {
            let tz: Tz = match tz_name.parse() {
                Ok(t) => t,
                Err(_) => return utc_dt.format("%Y-%m-%d %H:%M:%S").to_string(),
            };
            utc_dt
                .with_timezone(&tz)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        }
    }
}

/// Только время для тултипа/компактного отображения: "HH:MM:SS".
pub fn format_display_time_short(utc_str: &str, mode: &DisplayTimezone) -> String {
    let utc_dt = match parse_utc(utc_str) {
        Some(d) => d,
        None => return utc_str.get(11..19).unwrap_or(utc_str).to_string(),
    };
    match mode {
        DisplayTimezone::Local => utc_dt.with_timezone(&Moscow).format("%H:%M:%S").to_string(),
        DisplayTimezone::Utc => utc_dt.format("%H:%M:%S").to_string(),
        DisplayTimezone::Custom(tz_name) => {
            let tz: Tz = match tz_name.parse() {
                Ok(t) => t,
                Err(_) => return utc_dt.format("%H:%M:%S").to_string(),
            };
            utc_dt.with_timezone(&tz).format("%H:%M:%S").to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_mode_uses_moscow_not_system_local() {
        let utc_str = "2025-01-15T15:30:00+00:00";
        let short = format_display_time_short(utc_str, &DisplayTimezone::Local);
        assert_eq!(short, "18:30:00");
        let full = format_display_time(utc_str, &DisplayTimezone::Local);
        assert_eq!(full, "2025-01-15 18:30:00");
    }
}
