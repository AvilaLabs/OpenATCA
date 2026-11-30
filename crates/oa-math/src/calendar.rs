//! Proleptic Gregorian calendar arithmetic shared by portable consumers.

/// Whether `year` is a leap year in the proleptic Gregorian calendar.
// Protocol contracts: OA-FIXM-021, OA-TBFM-025, OA-TFMS-030, OA-NOTAM-025, OA-AWC-024
pub const fn is_leap_year(year: i64) -> bool {
    i64::rem_euclid(year, 4) == 0
        && (i64::rem_euclid(year, 100) != 0 || i64::rem_euclid(year, 400) == 0)
}

/// Gregorian month length for `month`; `None` unless it is in `1..=12`.
// Protocol contracts: OA-FIXM-021, OA-TBFM-025, OA-TFMS-030, OA-NOTAM-025, OA-AWC-024
pub fn days_in_month(year: i64, month: i64) -> Option<i64> {
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => return None,
    })
}

/// Days since 1970-01-01 for a valid proleptic Gregorian date in `0..=9999`.
// Protocol contracts: OA-FIXM-021, OA-TBFM-025, OA-TFMS-030, OA-NOTAM-025, OA-AWC-024, OA-ASP-078
pub fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(0..=9999).contains(&year) || day < 1 || day > days_in_month(year, month)? {
        return None;
    }
    let year = year - i64::from(month <= 2);
    let era = i64::div_euclid(year, 400);
    let year_of_era = year - era * 400;
    let month_prime = i64::rem_euclid(month + 9, 12);
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}
