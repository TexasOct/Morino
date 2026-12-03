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
mod tests;
