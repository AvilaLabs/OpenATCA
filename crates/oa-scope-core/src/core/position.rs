//! The position profile file and the startup check of a frame against the text sizes it gives
//! (**core**, B1, B2): plain text in, plain values out, nothing read here. The session and the
//! scope replay both take the same file (OA-DSP-127).

use oa_display::core::profile::{
    block_style, brightness_new, profile_new, text_sizes, TextSizes, PITCH_UM_MAX, PITCH_UM_MIN,
};
use oa_display::core::status_strip::RegionalStripProfile;
use oa_display::core::traffic::{TrafficStyle, MAX_BLOCK_PX};

/// Most bytes and lines a position profile file may hold; it has three keys.
pub const MAX_POSITION_PROFILE_BYTES: usize = 512;
pub const MAX_POSITION_PROFILE_LINES: usize = 16;

/// What a position profile file says: pixel pitch (micrometres), viewing distance (millimetres)
/// and, when given, brightness (percent). A7.2: cold struct, one per run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionSettings {
    pub pitch_um: u16,
    pub distance_mm: u16,
    pub brightness_pct: Option<u8>,
}

/// Parses the file: lines of `key value`, with blank lines and lines starting with `#` ignored.
/// The keys are `pitch_um`, `distance_mm` (both required) and `brightness_pct`. A key that is not
/// one of these, a repeated key, a value that is not a plain decimal number of its type, and a
/// file over [`MAX_POSITION_PROFILE_BYTES`] or [`MAX_POSITION_PROFILE_LINES`] are refused, with
/// the line number. The numbers' own ranges are checked by [`position_sizes`].
pub fn parse_position_profile(text: &str) -> Result<PositionSettings, String> {
    if text.len() > MAX_POSITION_PROFILE_BYTES {
        return Err(format!(
            "position profile is {} bytes; the limit is {MAX_POSITION_PROFILE_BYTES}",
            text.len()
        ));
    }
    let (mut pitch, mut distance, mut brightness) = (None, None, None);
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if number > MAX_POSITION_PROFILE_LINES {
            return Err(format!(
                "position profile line {number}: more than {MAX_POSITION_PROFILE_LINES} lines"
            ));
        }
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(' ') else {
            return Err(format!(
                "position profile line {number}: expected `key value`"
            ));
        };
        let bad = || format!("position profile line {number}: bad value for {key}");
        let repeated = || format!("position profile line {number}: {key} repeated");
        match key {
            "pitch_um" => put(&mut pitch, value, repeated, bad)?,
            "distance_mm" => put(&mut distance, value, repeated, bad)?,
            "brightness_pct" => put(&mut brightness, value, repeated, bad)?,
            _ => return Err(format!("position profile line {number}: unknown key {key}")),
        }
    }
    Ok(PositionSettings {
        pitch_um: pitch.ok_or("position profile: pitch_um missing")?,
        distance_mm: distance.ok_or("position profile: distance_mm missing")?,
        brightness_pct: brightness,
    })
}

fn put<T: core::str::FromStr>(
    slot: &mut Option<T>,
    value: &str,
    repeated: impl Fn() -> String,
    bad: impl Fn() -> String,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(repeated());
    }
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    *slot = Some(value.parse().map_err(|_| bad())?);
    Ok(())
}

/// The text sizes of `settings`, with the ranges of pitch, distance and brightness checked, each
/// refusal naming its value.
pub fn position_sizes(settings: &PositionSettings) -> Result<TextSizes, String> {
    let profile = profile_new(settings.pitch_um, settings.distance_mm).map_err(|e| {
        format!("position profile refused: {e:?} (pitch {PITCH_UM_MIN} to {PITCH_UM_MAX} um)")
    })?;
    if let Some(percent) = settings.brightness_pct {
        brightness_new(percent).map_err(|e| format!("brightness refused: {e:?}"))?;
    }
    text_sizes(Some(&profile)).map_err(|e| format!("position profile refused: {e:?}"))
}

/// `base` with the data block text size the profile needs.
pub fn position_style(
    settings: &PositionSettings,
    base: TrafficStyle,
) -> Result<TrafficStyle, String> {
    let profile = profile_new(settings.pitch_um, settings.distance_mm)
        .map_err(|e| format!("position profile refused: {e:?}"))?;
    block_style(&profile, base).map_err(|e| {
        format!("position profile refused: {e:?} (data blocks hold up to {MAX_BLOCK_PX} px)")
    })
}

/// Every size of `sizes` held to at most `cap`, none below `floor`'s.
fn capped(sizes: &TextSizes, floor: &TextSizes, cap: u8) -> TextSizes {
    let c = |size: u8, base: u8| size.min(cap).max(base);
    TextSizes {
        block: c(sizes.block, floor.block),
        traffic_notice: c(sizes.traffic_notice, floor.traffic_notice),
        banner: c(sizes.banner, floor.banner),
        safety_label: c(sizes.safety_label, floor.safety_label),
        note: c(sizes.note, floor.note),
        strip_note: c(sizes.strip_note, floor.strip_note),
        surveillance_lost: c(sizes.surveillance_lost, floor.surveillance_lost),
        ca_status: c(sizes.ca_status, floor.ca_status),
        map_label: c(sizes.map_label, floor.map_label),
        legend: c(sizes.legend, floor.legend),
        hidden_legend: c(sizes.hidden_legend, floor.hidden_legend),
        ownership: c(sizes.ownership, floor.ownership),
        status_area: c(sizes.status_area, floor.status_area),
        strip_mode: c(sizes.strip_mode, floor.strip_mode),
        strip_alert: c(sizes.strip_alert, floor.strip_alert),
        strip_safety: c(sizes.strip_safety, floor.strip_safety),
        strip_notice: c(sizes.strip_notice, floor.strip_notice),
        alert_list: c(sizes.alert_list, floor.alert_list),
        pair_label: c(sizes.pair_label, floor.pair_label),
        coast_list: c(sizes.coast_list, floor.coast_list),
    }
}

/// `Ok` when a frame of `width` by `height` holds every row at `sizes`. Otherwise the refusal
/// names the first row that does not fit with what it needs and what the frame has, and the
/// largest data block text size, with every other size held to it, at which the frame would fit
/// (or says that not even today's sizes fit). At most 255 checks, once at startup.
pub fn check_position_fit(
    sizes: &TextSizes,
    strip: RegionalStripProfile,
    width: u32,
    height: u32,
) -> Result<(), String> {
    use oa_display::core::fit::first_row_that_does_not_fit;
    use oa_display::core::profile::TEXT_SIZES_TODAY;
    let first = |s: &TextSizes| {
        first_row_that_does_not_fit(s, strip, width, height)
            .map_err(|e| format!("frame check refused: {e:?}"))
    };
    let Some(row) = first(sizes)? else {
        return Ok(());
    };
    let mut largest = None;
    for cap in TEXT_SIZES_TODAY.block..sizes.block {
        if first(&capped(sizes, &TEXT_SIZES_TODAY, cap))?.is_none() {
            largest = Some(cap);
        } else {
            break;
        }
    }
    let advice = match largest {
        Some(px) => format!("the largest data block size that fits is {px} px"),
        None => "not even today's sizes fit this frame".to_owned(),
    };
    Err(format!(
        "position profile does not fit the frame: the {} needs {} x {} px and the frame is {} x {} px; {advice}",
        row.row, row.needed_width_px, row.needed_height_px, row.given_width_px, row.given_height_px
    ))
}
