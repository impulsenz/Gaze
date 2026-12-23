//! Dates and times: the computer's clock, in its own time zone or in UTC, and how GAZE writes and reads them.
//!
//! How far the local time is from UTC at a moment is asked of Windows (`zone_offset`), so GAZE always agrees with the
//! clock in the taskbar: Windows' time-zone updates count, and so does "Adjust for daylight saving time automatically"
//! being off. That is why this is not a library: chrono, used until 1.0.54, no longer has a maintainer, and the others
//! bring time-zone tables of their own. The names are chrono's, and what is written into files is the same.
//! Shared by GAZE and the watchdog (`#[path]`).

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};
use std::time::{Instant, SystemTime};

const DAY: i64 = 86_400;
const SECOND: i128 = 1_000_000_000;

/// A length of time, also a negative one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Duration(i128);

impl Duration {
    pub const fn zero() -> Self {
        Self(0)
    }
    pub const fn days(n: i64) -> Self {
        Self(n as i128 * DAY as i128 * SECOND)
    }
    pub const fn hours(n: i64) -> Self {
        Self(n as i128 * 3600 * SECOND)
    }
    pub const fn minutes(n: i64) -> Self {
        Self(n as i128 * 60 * SECOND)
    }
    pub const fn seconds(n: i64) -> Self {
        Self(n as i128 * SECOND)
    }
    pub const fn milliseconds(n: i64) -> Self {
        Self(n as i128 * 1_000_000)
    }
    // (Whole ones: what is left over is dropped, also for a negative length.)
    pub const fn num_days(&self) -> i64 {
        (self.0 / SECOND) as i64 / DAY
    }
    pub const fn num_hours(&self) -> i64 {
        (self.0 / SECOND) as i64 / 3600
    }
    pub const fn num_minutes(&self) -> i64 {
        (self.0 / SECOND) as i64 / 60
    }
    pub const fn num_seconds(&self) -> i64 {
        (self.0 / SECOND) as i64
    }
    pub const fn num_milliseconds(&self) -> i64 {
        (self.0 / 1_000_000) as i64
    }
    pub fn abs(&self) -> Self {
        Self(self.0.abs())
    }
    pub fn from_std(d: std::time::Duration) -> Result<Self, NotATime> {
        i128::try_from(d.as_nanos()).map(Self).map_err(|_| NotATime)
    }
    /// (An error for a negative length.)
    pub fn to_std(&self) -> Result<std::time::Duration, NotATime> {
        let (s, n) = (self.0 / SECOND, self.0 % SECOND);
        if self.0 < 0 { Err(NotATime) } else { u64::try_from(s).map(|s| std::time::Duration::new(s, n as u32)).map_err(|_| NotATime) }
    }
}

impl Add for Duration {
    type Output = Self;
    fn add(self, d: Self) -> Self {
        Self(self.0 + d.0)
    }
}
impl Sub for Duration {
    type Output = Self;
    fn sub(self, d: Self) -> Self {
        Self(self.0 - d.0)
    }
}
impl AddAssign for Duration {
    fn add_assign(&mut self, d: Self) {
        self.0 += d.0;
    }
}
impl Mul<i32> for Duration {
    type Output = Self;
    fn mul(self, n: i32) -> Self {
        Self(self.0 * n as i128)
    }
}
impl Div<i32> for Duration {
    type Output = Self;
    fn div(self, n: i32) -> Self {
        Self(self.0 / n as i128)
    }
}
impl Neg for Duration {
    type Output = Self;
    fn neg(self) -> Self {
        Self(-self.0)
    }
}

/// Seconds and nanoseconds, moved on by `d`.
fn moved(secs: i64, nanos: u32, d: Duration) -> (i64, u32) {
    let n = secs as i128 * SECOND + nanos as i128 + d.0;
    (n.div_euclid(SECOND) as i64, n.rem_euclid(SECOND) as u32)
}

/// Year, month and day of a day counted from 1 January 1970. (Years taken from March, so that the leap day comes last;
/// 400 years are 146,097 days. After Howard Hinnant's `civil_from_days`.)
fn civil(day: i64) -> (i64, u32, u32) {
    let z = day + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

/// The other way round.
fn day_of(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * ((m as i64 + 9) % 12) + 2) / 5 + d as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// A day, in no time zone.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NaiveDate(i64);

/// A time of day.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NaiveTime {
    secs: u32,
    nanos: u32,
}

/// A day and a time of day, in no time zone (what a clock shows).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NaiveDateTime {
    secs: i64,
    nanos: u32,
}

impl NaiveDate {
    /// `None` for a day that doesn't exist.
    pub fn from_ymd_opt(y: i32, m: u32, d: u32) -> Option<Self> {
        let day = day_of(y as i64, m, d);
        ((0..=9999).contains(&y) && (1..=12).contains(&m) && civil(day) == (y as i64, m, d)).then_some(Self(day))
    }
    pub fn parse_from_str(s: &str, pattern: &str) -> Result<Self, NotATime> {
        Ok(read(s, pattern)?.date())
    }
    pub fn and_time(&self, t: NaiveTime) -> NaiveDateTime {
        NaiveDateTime { secs: self.0 * DAY + t.secs as i64, nanos: t.nanos }
    }
    pub fn and_hms_opt(&self, h: u32, m: u32, s: u32) -> Option<NaiveDateTime> {
        Some(self.and_time(NaiveTime::from_hms_opt(h, m, s)?))
    }
    pub fn succ_opt(&self) -> Option<Self> {
        Some(Self(self.0 + 1))
    }
    pub fn pred_opt(&self) -> Option<Self> {
        Some(Self(self.0 - 1))
    }
    pub fn year(&self) -> i32 {
        civil(self.0).0 as i32
    }
    pub fn month(&self) -> u32 {
        civil(self.0).1
    }
    pub fn day(&self) -> u32 {
        civil(self.0).2
    }
    /// 0 = Monday.
    pub fn weekday(&self) -> Weekday {
        Weekday((self.0 + 3).rem_euclid(7) as u32)
    }
    pub fn format<'a>(&self, pattern: &'a str) -> Written<'a> {
        Written { t: self.and_time(NaiveTime::MIN), offset: 0, pattern }
    }
}

/// A day of the week.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Weekday(u32);

impl Weekday {
    pub fn num_days_from_monday(&self) -> u32 {
        self.0
    }
    pub fn num_days_from_sunday(&self) -> u32 {
        (self.0 + 1) % 7
    }
}

impl Add<Duration> for NaiveDate {
    type Output = Self;
    fn add(self, d: Duration) -> Self {
        Self(self.0 + d.num_days())
    }
}
impl Sub<Duration> for NaiveDate {
    type Output = Self;
    fn sub(self, d: Duration) -> Self {
        Self(self.0 - d.num_days())
    }
}
impl Sub for NaiveDate {
    type Output = Duration;
    fn sub(self, d: Self) -> Duration {
        Duration::days(self.0 - d.0)
    }
}

impl NaiveTime {
    pub const MIN: Self = Self { secs: 0, nanos: 0 };

    pub fn from_hms_opt(h: u32, m: u32, s: u32) -> Option<Self> {
        (h < 24 && m < 60 && s < 60).then(|| Self { secs: h * 3600 + m * 60 + s, nanos: 0 })
    }
    pub fn parse_from_str(s: &str, pattern: &str) -> Result<Self, NotATime> {
        Ok(read(s, pattern)?.time())
    }
    pub fn hour(&self) -> u32 {
        self.secs / 3600
    }
    pub fn minute(&self) -> u32 {
        self.secs / 60 % 60
    }
    pub fn second(&self) -> u32 {
        self.secs % 60
    }
    pub fn num_seconds_from_midnight(&self) -> u32 {
        self.secs
    }
    pub fn format<'a>(&self, pattern: &'a str) -> Written<'a> {
        Written { t: NaiveDate(0).and_time(*self), offset: 0, pattern }
    }
}

impl Sub for NaiveTime {
    type Output = Duration;
    fn sub(self, t: Self) -> Duration {
        Duration::seconds(self.secs as i64 - t.secs as i64) + Duration(self.nanos as i128 - t.nanos as i128)
    }
}

impl NaiveDateTime {
    pub fn parse_from_str(s: &str, pattern: &str) -> Result<Self, NotATime> {
        read(s, pattern)
    }
    pub fn date(&self) -> NaiveDate {
        NaiveDate(self.secs.div_euclid(DAY))
    }
    pub fn time(&self) -> NaiveTime {
        NaiveTime { secs: self.secs.rem_euclid(DAY) as u32, nanos: self.nanos }
    }
    /// This, as a time in UTC.
    pub fn and_utc(&self) -> DateTime<Utc> {
        DateTime::new(self.secs, self.nanos, &Utc)
    }
    pub fn format<'a>(&self, pattern: &'a str) -> Written<'a> {
        Written { t: *self, offset: 0, pattern }
    }
}

impl Add<Duration> for NaiveDateTime {
    type Output = Self;
    fn add(self, d: Duration) -> Self {
        let (secs, nanos) = moved(self.secs, self.nanos, d);
        Self { secs, nanos }
    }
}
impl Sub<Duration> for NaiveDateTime {
    type Output = Self;
    fn sub(self, d: Duration) -> Self {
        self + -d
    }
}
impl Sub for NaiveDateTime {
    type Output = Duration;
    fn sub(self, t: Self) -> Duration {
        self.and_utc() - t.and_utc()
    }
}

/// A place a moment's time can be told in.
pub trait TimeZone: Copy {
    /// Seconds ahead of UTC at a moment.
    fn offset_at(&self, utc: i64) -> i32;
    /// The zone of a moment that has this offset.
    fn with(offset: i32) -> Self;

    /// The moment a clock here shows `t`.
    fn from_local_datetime(&self, t: &NaiveDateTime) -> LocalResult<DateTime<Self>> {
        // With the offsets of a day before and a day after (clocks don't change twice in that time): each that is in use at
        // the moment it leads to.
        let at = |offset: i32| {
            let d = DateTime { secs: t.secs - offset as i64, nanos: t.nanos, offset, zone: PhantomData };
            (self.offset_at(d.secs) == offset).then_some(d)
        };
        let (before, after) = (self.offset_at(t.secs - DAY), self.offset_at(t.secs + DAY));
        match (at(before), at(after)) {
            (Some(a), Some(b)) if before != after => LocalResult::Ambiguous(a, b),
            (Some(a), _) | (_, Some(a)) => LocalResult::Single(a),
            // The first second that is skipped is the moment the clocks change: midnight, in some countries.
            _ if self.offset_at(t.secs - before as i64 - 1) == before => LocalResult::Single(DateTime::new(t.secs - before as i64, t.nanos, self)),
            _ => LocalResult::None,
        }
    }
    fn with_ymd_and_hms(&self, y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> LocalResult<DateTime<Self>> {
        match NaiveDate::from_ymd_opt(y, mo, d).and_then(|d| d.and_hms_opt(h, mi, s)) {
            Some(t) => self.from_local_datetime(&t),
            None => LocalResult::None,
        }
    }
    fn from_utc_datetime(&self, t: &NaiveDateTime) -> DateTime<Self> {
        DateTime::new(t.secs, t.nanos, self)
    }
    /// (`None` outside the years 1 to 9999.)
    fn timestamp_opt(&self, secs: i64, nanos: u32) -> LocalResult<DateTime<Self>> {
        if (-62_135_596_800..253_402_300_800).contains(&secs) && nanos < 1_000_000_000 { LocalResult::Single(DateTime::new(secs, nanos, self)) } else { LocalResult::None }
    }
    fn timestamp_millis_opt(&self, ms: i64) -> LocalResult<DateTime<Self>> {
        self.timestamp_opt(ms.div_euclid(1000), ms.rem_euclid(1000) as u32 * 1_000_000)
    }
}

/// What a time on the clock can mean: no moment (in the hour that is skipped in spring), one, or two (in the hour that
/// comes twice in autumn).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LocalResult<T> {
    None,
    Single(T),
    Ambiguous(T, T),
}

impl<T> LocalResult<T> {
    pub fn single(self) -> Option<T> {
        match self {
            LocalResult::Single(t) => Some(t),
            _ => None,
        }
    }
    pub fn earliest(self) -> Option<T> {
        match self {
            LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => Some(t),
            LocalResult::None => None,
        }
    }
    pub fn latest(self) -> Option<T> {
        match self {
            LocalResult::Single(t) | LocalResult::Ambiguous(_, t) => Some(t),
            LocalResult::None => None,
        }
    }
    #[track_caller]
    pub fn unwrap(self) -> T {
        self.single().expect("this time on the clock isn't one moment")
    }
}

/// The computer's time zone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Local;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Utc;

/// The offset a time was written with ("+02:00"), in seconds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FixedOffset(i32);

impl TimeZone for Local {
    fn offset_at(&self, utc: i64) -> i32 {
        zone_offset(utc)
    }
    fn with(_: i32) -> Self {
        Self
    }
}
impl TimeZone for Utc {
    fn offset_at(&self, _: i64) -> i32 {
        0
    }
    fn with(_: i32) -> Self {
        Self
    }
}
impl TimeZone for FixedOffset {
    fn offset_at(&self, _: i64) -> i32 {
        self.0
    }
    fn with(offset: i32) -> Self {
        Self(offset)
    }
}

impl Local {
    pub fn now() -> DateTime<Local> {
        SystemTime::now().into()
    }
}
impl Utc {
    pub fn now() -> DateTime<Utc> {
        SystemTime::now().into()
    }
}

/// How far the computer's time zone is ahead of UTC at a moment, in seconds. Windows is asked once in ten seconds for each
/// day (a list of recordings needs it for every file), except on the days the clocks change.
fn zone_offset(utc: i64) -> i32 {
    const KEPT: usize = 512;
    /// A day, its offset if it is the same all day, and when that was asked.
    type Day = Option<(i64, Option<i32>, Instant)>;
    thread_local! {
        static SEEN: RefCell<[Day; KEPT]> = const { RefCell::new([None; KEPT]) };
    }
    let ask = |utc| ask_zone(utc).unwrap_or(0);
    let day = utc.div_euclid(DAY);
    let all_day = SEEN.with_borrow_mut(|seen| {
        let kept = &mut seen[day.rem_euclid(KEPT as i64) as usize];
        match kept {
            Some((d, offset, at)) if *d == day && at.elapsed().as_secs() < 10 => *offset,
            _ => {
                let start = ask(day * DAY);
                let offset = (ask((day + 1) * DAY) == start).then_some(start);
                *kept = Some((day, offset, Instant::now()));
                offset
            }
        }
    });
    all_day.unwrap_or_else(|| ask(utc))
}

#[cfg(windows)]
fn ask_zone(utc: i64) -> Option<i32> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTimeEx;
    let t = NaiveDateTime { secs: utc, nanos: 0 };
    let (y, m, d) = civil(t.date().0);
    let u = SYSTEMTIME {
        wYear: u16::try_from(y).ok()?,
        wMonth: m as u16,
        wDayOfWeek: 0,
        wDay: d as u16,
        wHour: t.time().hour() as u16,
        wMinute: t.time().minute() as u16,
        wSecond: t.time().second() as u16,
        wMilliseconds: 0,
    };
    let mut l = SYSTEMTIME::default();
    // SAFETY: both structures live across the call; no zone given means the computer's own, as set now.
    if unsafe { SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &u, &mut l) } == 0 {
        return None;
    }
    let local = day_of(l.wYear as i64, l.wMonth as u32, l.wDay as u32) * DAY + l.wHour as i64 * 3600 + l.wMinute as i64 * 60 + l.wSecond as i64;
    Some((local - utc) as i32)
}

/// (For development and the tests: GAZE runs on Windows.)
#[cfg(not(windows))]
fn ask_zone(utc: i64) -> Option<i32> {
    // SAFETY: the C library fills in the structure it is given.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (!libc::localtime_r(&utc, &mut tm).is_null()).then_some(tm.tm_gmtoff as i32)
    }
}

/// A moment, told in the computer's time zone (`Local`), in UTC, or with the offset it was written with.
/// Moments are compared as moments, whatever they are told in.
#[derive(Clone, Copy)]
pub struct DateTime<Z> {
    secs: i64,
    nanos: u32,
    offset: i32,
    zone: PhantomData<Z>,
}

impl<Z: TimeZone> DateTime<Z> {
    fn new(secs: i64, nanos: u32, zone: &Z) -> Self {
        Self { secs, nanos, offset: zone.offset_at(secs), zone: PhantomData }
    }
    pub fn with_timezone<Y: TimeZone>(&self, zone: &Y) -> DateTime<Y> {
        DateTime::new(self.secs, self.nanos, zone)
    }
    pub fn fixed_offset(&self) -> DateTime<FixedOffset> {
        self.with_timezone(&FixedOffset(self.offset))
    }
    /// What a clock there shows.
    pub fn naive_local(&self) -> NaiveDateTime {
        NaiveDateTime { secs: self.secs + self.offset as i64, nanos: self.nanos }
    }
    pub fn naive_utc(&self) -> NaiveDateTime {
        NaiveDateTime { secs: self.secs, nanos: self.nanos }
    }
    pub fn date_naive(&self) -> NaiveDate {
        self.naive_local().date()
    }
    pub fn time(&self) -> NaiveTime {
        self.naive_local().time()
    }
    /// Seconds since 1970.
    pub fn timestamp(&self) -> i64 {
        self.secs
    }
    pub fn timestamp_millis(&self) -> i64 {
        self.secs * 1000 + (self.nanos / 1_000_000) as i64
    }
    pub fn year(&self) -> i32 {
        self.date_naive().year()
    }
    pub fn month(&self) -> u32 {
        self.date_naive().month()
    }
    pub fn day(&self) -> u32 {
        self.date_naive().day()
    }
    pub fn weekday(&self) -> Weekday {
        self.date_naive().weekday()
    }
    pub fn hour(&self) -> u32 {
        self.time().hour()
    }
    pub fn minute(&self) -> u32 {
        self.time().minute()
    }
    pub fn second(&self) -> u32 {
        self.time().second()
    }
    pub fn signed_duration_since<Y>(&self, t: DateTime<Y>) -> Duration {
        Duration((self.secs - t.secs) as i128 * SECOND + self.nanos as i128 - t.nanos as i128)
    }
    pub fn format<'a>(&self, pattern: &'a str) -> Written<'a> {
        Written { t: self.naive_local(), offset: self.offset, pattern }
    }
    /// "2026-12-23T14:05:09.250+01:00"
    pub fn to_rfc3339(&self) -> String {
        Rfc3339(self.naive_local(), self.offset, false).to_string()
    }
}

impl DateTime<Utc> {
    pub fn from_timestamp(secs: i64, nanos: u32) -> Option<Self> {
        Utc.timestamp_opt(secs, nanos).single()
    }
    pub fn from_timestamp_millis(ms: i64) -> Option<Self> {
        Utc.timestamp_millis_opt(ms).single()
    }
}

impl DateTime<FixedOffset> {
    pub fn parse_from_rfc3339(s: &str) -> Result<Self, NotATime> {
        s.parse()
    }
}

impl<Z: TimeZone> From<SystemTime> for DateTime<Z>
where
    Z: Default,
{
    fn from(t: SystemTime) -> Self {
        let d = match t.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(d) => Duration(d.as_nanos() as i128),
            Err(before) => Duration(-(before.duration().as_nanos() as i128)),
        };
        let (secs, nanos) = moved(0, 0, d);
        Self::new(secs, nanos, &Z::default())
    }
}
impl Default for Local {
    fn default() -> Self {
        Self
    }
}
impl Default for Utc {
    fn default() -> Self {
        Self
    }
}
impl<Z> From<DateTime<Z>> for SystemTime {
    fn from(t: DateTime<Z>) -> Self {
        let whole = std::time::Duration::from_secs(t.secs.unsigned_abs());
        (if t.secs < 0 { SystemTime::UNIX_EPOCH - whole } else { SystemTime::UNIX_EPOCH + whole }) + std::time::Duration::from_nanos(t.nanos as u64)
    }
}

impl<Z: TimeZone> Add<Duration> for DateTime<Z> {
    type Output = Self;
    fn add(self, d: Duration) -> Self {
        let (secs, nanos) = moved(self.secs, self.nanos, d);
        // (The clocks may have changed on the way.)
        Self::new(secs, nanos, &Z::with(self.offset))
    }
}
impl<Z: TimeZone> Sub<Duration> for DateTime<Z> {
    type Output = Self;
    fn sub(self, d: Duration) -> Self {
        self + -d
    }
}
impl<Z: TimeZone> AddAssign<Duration> for DateTime<Z> {
    fn add_assign(&mut self, d: Duration) {
        *self = *self + d;
    }
}
impl<Z: TimeZone> SubAssign<Duration> for DateTime<Z> {
    fn sub_assign(&mut self, d: Duration) {
        *self = *self - d;
    }
}
impl<Z: TimeZone, Y> Sub<DateTime<Y>> for DateTime<Z> {
    type Output = Duration;
    fn sub(self, t: DateTime<Y>) -> Duration {
        self.signed_duration_since(t)
    }
}

impl<Z, Y> PartialEq<DateTime<Y>> for DateTime<Z> {
    fn eq(&self, t: &DateTime<Y>) -> bool {
        (self.secs, self.nanos) == (t.secs, t.nanos)
    }
}
impl<Z> Eq for DateTime<Z> {}
impl<Z, Y> PartialOrd<DateTime<Y>> for DateTime<Z> {
    fn partial_cmp(&self, t: &DateTime<Y>) -> Option<Ordering> {
        Some((self.secs, self.nanos).cmp(&(t.secs, t.nanos)))
    }
}
impl<Z> Ord for DateTime<Z> {
    fn cmp(&self, t: &Self) -> Ordering {
        (self.secs, self.nanos).cmp(&(t.secs, t.nanos))
    }
}
impl<Z> Hash for DateTime<Z> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        (self.secs, self.nanos).hash(h);
    }
}

/// The text isn't a date or time in that form (or a length of time doesn't fit).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NotATime;

impl fmt::Display for NotATime {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("not a valid date or time")
    }
}
impl std::error::Error for NotATime {}

/// A date or time in a pattern (the parts of `strftime` GAZE uses), written where it is shown.
pub struct Written<'a> {
    t: NaiveDateTime,
    offset: i32,
    pattern: &'a str,
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// The parts of a pattern: fixed text, or the letters after a `%`.
fn parts(pattern: &str) -> impl Iterator<Item = (bool, &str)> {
    let mut rest = pattern;
    std::iter::from_fn(move || {
        let (part, after, code) = match rest.strip_prefix('%') {
            Some(r) => {
                // (Also "-d", "3f", ".3f", ":z".)
                let n = r.find(|c: char| c.is_ascii_alphabetic()).map_or(r.len(), |i| i + 1);
                (&r[..n], &r[n..], true)
            }
            None => {
                let n = rest.find('%').unwrap_or(rest.len());
                (&rest[..n], &rest[n..], false)
            }
        };
        rest = after;
        (!part.is_empty()).then_some((code, part))
    })
}

impl fmt::Display for Written<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (date, time) = (self.t.date(), self.t.time());
        let (y, m, d) = civil(date.0);
        for (code, part) in parts(self.pattern) {
            match part {
                _ if !code => f.write_str(part)?,
                "Y" => write!(f, "{y:04}")?,
                "m" => write!(f, "{m:02}")?,
                "d" => write!(f, "{d:02}")?,
                "-d" => write!(f, "{d}")?,
                "H" => write!(f, "{:02}", time.hour())?,
                "M" => write!(f, "{:02}", time.minute())?,
                "S" => write!(f, "{:02}", time.second())?,
                "3f" => write!(f, "{:03}", self.t.nanos / 1_000_000)?,
                ".3f" => write!(f, ".{:03}", self.t.nanos / 1_000_000)?,
                "b" => f.write_str(MONTHS[m as usize - 1])?,
                "a" => f.write_str(DAYS[date.weekday().0 as usize])?,
                ":z" => write_offset(f, self.offset)?,
                // (The tests go through every pattern in GAZE.)
                _ => return Err(fmt::Error),
            }
        }
        Ok(())
    }
}

fn write_offset(f: &mut fmt::Formatter, offset: i32) -> fmt::Result {
    let m = offset.abs() / 60;
    write!(f, "{}{:02}:{:02}", if offset < 0 { '-' } else { '+' }, m / 60, m % 60)
}

/// A number of at most `most` digits at the start of `s`, which moves on.
fn number(s: &mut &str, most: usize) -> Result<u32, NotATime> {
    let n = s.bytes().take(most).take_while(u8::is_ascii_digit).count();
    let v = s[..n].parse().map_err(|_| NotATime)?;
    *s = &s[n..];
    Ok(v)
}

/// The text in the pattern, read back (what the pattern hasn't is 0:00:00, or 1 January 1970).
fn read(mut s: &str, pattern: &str) -> Result<NaiveDateTime, NotATime> {
    let (mut y, mut mo, mut d, mut h, mut mi, mut sec, mut nanos) = (1970, 1, 1, 0, 0, 0, 0);
    for (code, part) in parts(pattern) {
        match part {
            _ if !code => s = s.strip_prefix(part).ok_or(NotATime)?,
            "Y" => y = number(&mut s, 4)?,
            "m" => mo = number(&mut s, 2)?,
            "d" => d = number(&mut s, 2)?,
            "H" => h = number(&mut s, 2)?,
            "M" => mi = number(&mut s, 2)?,
            "S" => sec = number(&mut s, 2)?,
            "3f" => nanos = s.get(..3).filter(|_| s.len() >= 3).ok_or(NotATime).and_then(|_| number(&mut s, 3))? * 1_000_000,
            _ => return Err(NotATime),
        }
    }
    let t = NaiveDate::from_ymd_opt(y as i32, mo, d).and_then(|d| d.and_hms_opt(h, mi, sec)).ok_or(NotATime)?;
    if s.is_empty() { Ok(NaiveDateTime { nanos, ..t }) } else { Err(NotATime) }
}

/// "2026-12-23T14:05:09.250+01:00"; with `z`, "Z" instead of "+00:00".
struct Rfc3339(NaiveDateTime, i32, bool);

impl fmt::Display for Rfc3339 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self(t, offset, z) = *self;
        write!(f, "{}", t.format("%Y-%m-%dT%H:%M:%S"))?;
        match t.nanos {
            0 => {}
            n if n % 1_000_000 == 0 => write!(f, ".{:03}", n / 1_000_000)?,
            n if n % 1_000 == 0 => write!(f, ".{:06}", n / 1_000)?,
            n => write!(f, ".{n:09}")?,
        }
        if z && offset == 0 { f.write_str("Z") } else { write_offset(f, offset) }
    }
}

/// Reads what `Rfc3339` writes; also a space for the T, one digit for two, and an offset without its colon.
impl std::str::FromStr for DateTime<FixedOffset> {
    type Err = NotATime;
    fn from_str(s: &str) -> Result<Self, NotATime> {
        let mut s = s.trim();
        let after = |s: &mut &str, most: usize, end: &[char]| -> Result<u32, NotATime> {
            let n = number(s, most)?;
            if !end.is_empty() {
                *s = s.strip_prefix(end).ok_or(NotATime)?;
            }
            Ok(n)
        };
        let (y, mo, d) = (after(&mut s, 4, &['-'])?, after(&mut s, 2, &['-'])?, after(&mut s, 2, &['T', 't', ' '])?);
        let (h, mi, mut sec) = (after(&mut s, 2, &[':'])?, after(&mut s, 2, &[':'])?, after(&mut s, 2, &[])?);
        // (A leap second is the next one.)
        let leap = sec == 60;
        sec -= u32::from(leap);
        let mut nanos = 0;
        if let Some(r) = s.strip_prefix('.') {
            let n = r.bytes().take_while(u8::is_ascii_digit).count();
            let first = &r[..n.min(9)];
            nanos = first.parse::<u32>().map_err(|_| NotATime)? * 10u32.pow(9 - first.len() as u32);
            s = &r[n..];
        }
        let offset = match s.chars().next() {
            Some('Z' | 'z') => {
                s = &s[1..];
                0
            }
            Some(sign @ ('+' | '-')) => {
                s = &s[1..];
                let h = if s.len() >= 4 { number(&mut s, 2)? } else { return Err(NotATime) };
                s = s.strip_prefix(':').unwrap_or(s);
                let m = if s.len() == 2 { number(&mut s, 2)? } else { return Err(NotATime) };
                if h > 23 || m > 59 {
                    return Err(NotATime);
                }
                (h * 3600 + m * 60) as i32 * if sign == '-' { -1 } else { 1 }
            }
            _ => return Err(NotATime),
        };
        let t = NaiveDate::from_ymd_opt(y as i32, mo, d).and_then(|d| d.and_hms_opt(h, mi, sec)).ok_or(NotATime)?;
        if !s.is_empty() {
            return Err(NotATime);
        }
        Ok(DateTime::new(t.secs + i64::from(leap) - offset as i64, nanos, &FixedOffset(offset)))
    }
}

impl<Z: TimeZone> Serialize for DateTime<Z> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&Rfc3339(self.naive_local(), self.offset, true))
    }
}

impl<'de, Z: TimeZone> Deserialize<'de> for DateTime<Z> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Text;
        impl de::Visitor<'_> for Text {
            type Value = DateTime<FixedOffset>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a date and time like 2026-12-23T14:05:09+01:00")
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
                s.parse().map_err(E::custom)
            }
        }
        let t = d.deserialize_str(Text)?;
        Ok(t.with_timezone(&Z::with(t.offset)))
    }
}

impl<Z: TimeZone> fmt::Debug for DateTime<Z> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", Rfc3339(self.naive_local(), self.offset, true))
    }
}
impl fmt::Debug for NaiveDateTime {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.format("%Y-%m-%dT%H:%M:%S%.3f"))
    }
}
impl fmt::Display for NaiveDate {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.format("%Y-%m-%d"))
    }
}
impl fmt::Debug for NaiveDate {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self}")
    }
}
impl fmt::Debug for NaiveTime {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.format("%H:%M:%S%.3f"))
    }
}
