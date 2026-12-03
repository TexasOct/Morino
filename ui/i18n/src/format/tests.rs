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
        SystemTime::try_from("2026-09-21T16:30:00Z".parse::<jiff::Timestamp>().unwrap()).unwrap();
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
