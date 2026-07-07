//! setting.toml 로더와 표시 타임존 관련 시간 유틸

use chrono::{NaiveDate, TimeZone};
use chrono_tz::Tz;
use serde::Deserialize;

/// 해당 타임존의 그 날짜 00:00을 UTC 유닉스 초로 변환
pub fn day_start_utc<T: TimeZone>(date: NaiveDate, tz: &T) -> Option<i64> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    Some(tz.from_local_datetime(&midnight).earliest()?.timestamp())
}

/// 기본 표시 타임존: KST
const DEFAULT_TZ: Tz = Tz::Asia__Seoul;

#[derive(Deserialize)]
pub struct Settings {
    /// 표시용 타임존 (IANA 이름, 예: "Asia/Seoul")
    #[serde(default = "default_tz")]
    pub timezone: Tz,
}

fn default_tz() -> Tz {
    DEFAULT_TZ
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            timezone: DEFAULT_TZ,
        }
    }
}

impl Settings {
    /// setting.toml을 읽음. 파일이 없으면 기본값(KST) 사용
    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Self, Box<dyn std::error::Error>> {
        match std::fs::read_to_string(path) {
            Ok(s) => Ok(toml::from_str(&s)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timezone_from_toml() {
        let s: Settings = toml::from_str(r#"timezone = "America/New_York""#).unwrap();
        assert_eq!(s.timezone, Tz::America__New_York);
    }

    #[test]
    fn default_is_kst() {
        let s: Settings = toml::from_str("").unwrap();
        assert_eq!(s.timezone, Tz::Asia__Seoul);
    }

    #[test]
    fn missing_file_is_kst() {
        let s = Settings::load("없는_파일.toml").unwrap();
        assert_eq!(s.timezone, Tz::Asia__Seoul);
    }
}
