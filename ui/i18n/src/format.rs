//! Locale-sensitive display formatting, independent of UI framework and OS discovery.

use std::time::{Duration, SystemTime};

use jiff::{Timestamp, tz::TimeZone};
use octarium_domain::settings::locale::SupportedLocale;

use super::{
    catalog::Catalog,
    message::{MessageId, UiValue},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeZoneError;

pub trait TimeZoneSource {
    fn local_timezone(&self) -> Result<TimeZone, TimeZoneError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemTimeZone;

impl TimeZoneSource for SystemTimeZone {
    fn local_timezone(&self) -> Result<TimeZone, TimeZoneError> {
        TimeZone::try_system().map_err(|_| TimeZoneError)
    }
}

/// An authoritative wall-clock send instant, never an elapsed activity clock.
/// Parsing requires an explicit UTC offset; date-only/local/invalid values fail closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SentAt(Timestamp);

impl SentAt {
    pub fn parse(value: &str) -> Option<Self> {
        value.parse::<Timestamp>().ok().map(Self)
    }

    /// Producer-reported Unix epoch milliseconds. Values outside `i64` or the
    /// representable timestamp range fail closed rather than wrapping.
    pub fn from_millis(milliseconds: u64) -> Option<Self> {
        i64::try_from(milliseconds)
            .ok()
            .and_then(|milliseconds| Timestamp::from_millisecond(milliseconds).ok())
            .map(Self)
    }

    /// User-local 24-hour time, without date, seconds or AM/PM. If the local
    /// timezone cannot be discovered, omit rather than silently display UTC.
    pub fn local_hhmm(self, zone: &impl TimeZoneSource) -> Option<String> {
        let timezone = zone.local_timezone().ok()?;
        Some(
            self.0
                .to_zoned_datetime(timezone)
                .strftime("%H:%M")
                .to_string(),
        )
    }
}

pub fn format_absolute(
    catalog: &mut Catalog,
    locale: SupportedLocale,
    instant: SystemTime,
    zone: &impl TimeZoneSource,
) -> String {
    let Ok(timestamp) = Timestamp::try_from(instant) else {
        return catalog.tr(locale, MessageId::TimeUnavailable, &[]);
    };
    let (timezone, utc_fallback) = match zone.local_timezone() {
        Ok(zone) => (zone, false),
        Err(TimeZoneError) => {
            catalog.record_timezone_fallback(locale);
            (TimeZone::UTC, true)
        }
    };
    let pattern = match locale {
        SupportedLocale::EnUs => "%m/%d/%Y, %-I:%M %p",
        SupportedLocale::ZhCn => "%Y/%m/%d %H:%M",
    };
    let value = timestamp
        .to_zoned_datetime(timezone)
        .strftime(pattern)
        .to_string();
    catalog.tr(
        locale,
        if utc_fallback {
            MessageId::TimeAbsoluteUtc
        } else {
            MessageId::TimeAbsolute
        },
        &[("value", UiValue::Text(value))],
    )
}

pub fn format_relative(
    catalog: &mut Catalog,
    locale: SupportedLocale,
    instant: SystemTime,
    now: SystemTime,
    zone: &impl TimeZoneSource,
) -> String {
    let (future, seconds) = match instant.duration_since(now) {
        Ok(duration) => (true, duration.as_secs()),
        Err(_) => (
            false,
            now.duration_since(instant)
                .map_or(0, |duration| duration.as_secs()),
        ),
    };
    let (past, upcoming, count) = match seconds {
        0..=9 => return catalog.tr(locale, MessageId::TimeJustNow, &[]),
        10..=59 => (
            MessageId::TimeSecondsPast,
            MessageId::TimeSecondsFuture,
            seconds,
        ),
        60..=3_599 => (
            MessageId::TimeMinutesPast,
            MessageId::TimeMinutesFuture,
            seconds / 60,
        ),
        3_600..=86_399 => (
            MessageId::TimeHoursPast,
            MessageId::TimeHoursFuture,
            seconds / 3_600,
        ),
        86_400..=604_799 => (
            MessageId::TimeDaysPast,
            MessageId::TimeDaysFuture,
            seconds / 86_400,
        ),
        _ => return format_absolute(catalog, locale, instant, zone),
    };
    catalog.tr(
        locale,
        if future { upcoming } else { past },
        &[("count", UiValue::Unsigned(count))],
    )
}

pub fn format_count(catalog: &mut Catalog, locale: SupportedLocale, count: u64) -> String {
    catalog.tr(
        locale,
        MessageId::CountQueuedMessages,
        &[("count", UiValue::Unsigned(count))],
    )
}

pub fn format_countdown(
    catalog: &mut Catalog,
    locale: SupportedLocale,
    remaining: Duration,
) -> String {
    let seconds = remaining
        .as_secs()
        .saturating_add(u64::from(remaining.subsec_nanos() > 0));
    catalog.tr(
        locale,
        MessageId::CountdownRemaining,
        &[("count", UiValue::Unsigned(seconds))],
    )
}

pub fn format_bytes(catalog: &mut Catalog, locale: SupportedLocale, bytes: u64) -> String {
    let (id, divisor): (MessageId, u64) = match bytes {
        0..=1_023 => (MessageId::SizeBytes, 1),
        1_024..=1_048_575 => (MessageId::SizeKib, 1_024),
        1_048_576..=1_073_741_823 => (MessageId::SizeMib, 1_048_576),
        _ => (MessageId::SizeGib, 1_073_741_824),
    };
    let number = if divisor == 1 {
        grouped(bytes as u128)
    } else {
        let divisor = u128::from(divisor);
        let tenths = (u128::from(bytes) * 10 + divisor / 2) / divisor;
        let whole = grouped(tenths / 10);
        if tenths % 10 == 0 {
            whole
        } else {
            format!("{whole}.{}", tenths % 10)
        }
    };
    catalog.tr(locale, id, &[("value", UiValue::Text(number))])
}

fn grouped(number: u128) -> String {
    let digits = number.to_string();
    let mut value = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index).is_multiple_of(3) {
            value.push(',');
        }
        value.push(digit);
    }
    value
}

#[cfg(test)]
mod tests {
    //! Locale-sensitive display formatting cases.

    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use jiff::tz::TimeZone;
    use octarium_domain::settings::locale::SupportedLocale::{EnUs, ZhCn};

    use crate::{
        catalog::Catalog,
        format::{
            TimeZoneError, TimeZoneSource, format_absolute, format_bytes, format_count,
            format_countdown, format_relative,
        },
    };

    #[test]
    fn sent_at_uses_user_zone_24h_cross_midnight_and_dst_without_fabrication() {
        use crate::format::SentAt;
        struct Zone(&'static str);
        impl TimeZoneSource for Zone {
            fn local_timezone(&self) -> Result<TimeZone, TimeZoneError> {
                TimeZone::get(self.0).map_err(|_| TimeZoneError)
            }
        }
        for (instant, zone, expected) in [
            ("2026-11-12T23:05:59Z", "Asia/Shanghai", "07:05"),
            ("2026-11-12T01:05:00Z", "America/Los_Angeles", "17:05"),
            ("2026-03-08T09:59:00Z", "America/Los_Angeles", "01:59"),
            ("2026-03-08T10:00:00Z", "America/Los_Angeles", "03:00"),
            ("2026-11-01T08:30:00Z", "America/Los_Angeles", "01:30"),
            ("2026-11-01T09:30:00Z", "America/Los_Angeles", "01:30"),
            ("2026-11-13T07:05:00+08:00", "UTC", "23:05"),
        ] {
            assert_eq!(
                SentAt::parse(instant)
                    .unwrap()
                    .local_hhmm(&Zone(zone))
                    .as_deref(),
                Some(expected)
            );
        }
        for invalid in [
            "",
            "now",
            "2026-11-12",
            "2026-11-12T23:05:00",
            "2026-19-99T99:99:00Z",
        ] {
            assert!(SentAt::parse(invalid).is_none(), "{invalid}");
        }
        assert!(
            SentAt::parse("2026-11-12T23:05:00Z")
                .unwrap()
                .local_hhmm(&Unavailable)
                .is_none()
        );
    }

    struct Utc;
    impl TimeZoneSource for Utc {
        fn local_timezone(&self) -> Result<TimeZone, TimeZoneError> {
            Ok(TimeZone::UTC)
        }
    }
    struct Unavailable;
    impl TimeZoneSource for Unavailable {
        fn local_timezone(&self) -> Result<TimeZone, TimeZoneError> {
            Err(TimeZoneError)
        }
    }

    #[test]
    fn relative_thresholds_and_direction() {
        let mut catalog = Catalog::new();
        let now = UNIX_EPOCH + Duration::from_secs(2_000_000);
        for (seconds, expected) in [
            (9, "Just now"),
            (10, "10 seconds ago"),
            (59, "59 seconds ago"),
            (60, "1 minute ago"),
            (3_599, "59 minutes ago"),
            (3_600, "1 hour ago"),
            (86_399, "23 hours ago"),
            (86_400, "1 day ago"),
            (604_799, "6 days ago"),
        ] {
            assert_eq!(
                format_relative(
                    &mut catalog,
                    EnUs,
                    now - Duration::from_secs(seconds),
                    now,
                    &Utc
                ),
                expected
            );
        }
        assert_eq!(
            format_relative(&mut catalog, EnUs, now + Duration::from_secs(10), now, &Utc),
            "In 10 seconds"
        );
        assert_eq!(
            format_relative(&mut catalog, ZhCn, now - Duration::from_secs(60), now, &Utc),
            "1 分钟前"
        );
        let seven_days_ago = now - Duration::from_secs(604_800);
        let absolute = format_absolute(&mut catalog, EnUs, seven_days_ago, &Unavailable);
        assert_eq!(
            format_relative(&mut catalog, EnUs, seven_days_ago, now, &Unavailable),
            absolute
        );
    }

    #[test]
    fn utc_wrappers_and_unavailable() {
        let mut catalog = Catalog::new();
        let time: SystemTime =
            SystemTime::try_from("2026-09-21T16:30:00Z".parse::<jiff::Timestamp>().unwrap())
                .unwrap();
        assert_eq!(
            format_absolute(&mut catalog, EnUs, time, &Unavailable),
            "09/21/2026, 4:30 PM (UTC)"
        );
        assert_eq!(
            format_absolute(&mut catalog, ZhCn, time, &Unavailable),
            "2026/09/21 16:30（UTC）"
        );
        assert_eq!(
            format_absolute(&mut catalog, EnUs, time, &Utc),
            "09/21/2026, 4:30 PM"
        );
        assert_eq!(
            catalog
                .diagnostics()
                .iter()
                .filter(|d| d.key == "time-absolute")
                .count(),
            2
        );
        let beyond_jiff = UNIX_EPOCH + Duration::from_secs(253_402_300_800);
        assert_eq!(
            format_absolute(&mut catalog, EnUs, beyond_jiff, &Utc),
            "Date unavailable"
        );
    }

    #[test]
    fn byte_rounding_count_plural_and_countdown() {
        let mut catalog = Catalog::new();
        for (bytes, expected) in [
            (1_023, "1,023 B"),
            (1_024, "1 KiB"),
            (1_279, "1.2 KiB"),
            (1_280, "1.3 KiB"),
            (1_536, "1.5 KiB"),
            (1_048_576, "1 MiB"),
        ] {
            assert_eq!(format_bytes(&mut catalog, EnUs, bytes), expected);
        }
        assert!(format_bytes(&mut catalog, EnUs, u64::MAX).ends_with(" GiB"));
        assert_eq!(format_count(&mut catalog, EnUs, 1), "1 queued message");
        assert_eq!(format_count(&mut catalog, EnUs, 2), "2 queued messages");
        assert_eq!(
            format_countdown(&mut catalog, EnUs, Duration::from_millis(1)),
            "1 second remaining"
        );
        assert_eq!(
            format_countdown(&mut catalog, EnUs, Duration::from_millis(1_001)),
            "2 seconds remaining"
        );
        assert_eq!(
            format_countdown(&mut catalog, ZhCn, Duration::ZERO),
            "还剩 0 秒"
        );
    }

    #[test]
    fn sent_at_accepts_producer_epoch_milliseconds_and_fails_closed() {
        use crate::format::SentAt;
        let sent_at = SentAt::from_millis(1_794_644_039_383).expect("a representable epoch");
        assert_eq!(sent_at.local_hhmm(&Utc).as_deref(), Some("08:13"));
        assert_eq!(
            SentAt::from_millis(0)
                .expect("the epoch itself")
                .local_hhmm(&Utc)
                .as_deref(),
            Some("00:00")
        );
        assert!(SentAt::from_millis(u64::MAX).is_none());
    }
}
