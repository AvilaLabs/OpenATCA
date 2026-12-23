//! The position profile (**core**, B1, B2): how big the screen's pixels are and how far the
//! controller sits, and what follows from them: the text size each style needs to meet its
//! minimum visual angle (FAA-HF-STD-010A 5.6.3), and the brightness steps the position may set
//! without dropping safety text below 3:1 contrast. Integer arithmetic throughout.

use crate::core::palette::{PALETTE, PALETTE_LEN};
use crate::core::raster::{check_frame, FrameSpec, RenderError};
use crate::core::traffic::{TrafficStyle, BLOCK_SIZE, MAX_BLOCK_PX};

/// Pixel pitch bounds, micrometres: 50 (about 500 pixels per inch) to 1000 (25 per inch).
pub const PITCH_UM_MIN: u16 = 50;
pub const PITCH_UM_MAX: u16 = 1000;
/// Viewing distance bounds, millimetres.
pub const DISTANCE_MM_MIN: u16 = 300;
pub const DISTANCE_MM_MAX: u16 = 2000;

/// Twice the tangent of half the minimum angle, in parts per million, rounded up to a multiple
/// of 100: 24 arc minutes (5.6.3.2, short text read quickly) is 6981.3 ppm, so 7000 (24.06').
pub const QUICK_PPM: u32 = 7000;
/// The same for 16 arc minutes (5.6.3.1, other text): 4654.2 ppm, so 4700 (16.18').
pub const OTHER_PPM: u32 = 4700;

/// Which minimum a text style is held to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextClass {
    /// Short text read quickly: data blocks and alert rows. 24 arc minutes.
    ReadQuickly,
    /// All other text. 16 arc minutes.
    Other,
}

/// Pixel pitch and viewing distance of one position. A validated value (A1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per position.
pub struct PositionProfile {
    pitch_um: u16,
    distance_mm: u16,
}

/// Why a profile or a size was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold, errors are rare.
pub enum ProfileError {
    PitchOutOfRange(u16),
    /// A text scale outside 100 to 250 percent.
    TextPercentOutOfRange(u16),
    DistanceOutOfRange(u16),
    /// The size that meets the minimum does not fit a text size (1 to 255 pixels).
    TextTooLarge {
        needed_px: u32,
    },
}

/// The reference profile: 350 um at 500 mm, at which the scope's existing sizes already meet
/// their minimums (10 px is 24.07 arc minutes, 7 px is 16.8). The safety row of the status strip was
/// 8 px until it was raised to 10 to meet the quick minimum (OA-DIF-030). No real display is claimed.
pub const DEFAULT_PROFILE: PositionProfile = PositionProfile {
    pitch_um: 350,
    distance_mm: 500,
};

/// A checked profile.
pub fn profile_new(pitch_um: u16, distance_mm: u16) -> Result<PositionProfile, ProfileError> {
    if !(PITCH_UM_MIN..=PITCH_UM_MAX).contains(&pitch_um) {
        return Err(ProfileError::PitchOutOfRange(pitch_um));
    }
    if !(DISTANCE_MM_MIN..=DISTANCE_MM_MAX).contains(&distance_mm) {
        return Err(ProfileError::DistanceOutOfRange(distance_mm));
    }
    Ok(PositionProfile {
        pitch_um,
        distance_mm,
    })
}

pub fn profile_pitch_um(p: &PositionProfile) -> u16 {
    p.pitch_um
}

pub fn profile_distance_mm(p: &PositionProfile) -> u16 {
    p.distance_mm
}

/// The fewest pixels of cap height that subtend the class's minimum angle: the ceiling of
/// `distance * ppm / 1e6 / pitch`.
pub fn required_px(p: &PositionProfile, class: TextClass) -> u32 {
    let ppm = match class {
        TextClass::ReadQuickly => QUICK_PPM,
        TextClass::Other => OTHER_PPM,
    };
    // distance_mm * ppm / 1000 is the height in micrometres times 1000/1000; scale by 1000 to
    // keep it exact: height_um * 1000 = distance_mm * ppm.
    let num = u32::from(p.distance_mm) * ppm;
    let den = u32::from(p.pitch_um) * 1000;
    num.div_ceil(den)
}

/// The size a style of today's size `base` draws at on this profile: `base`, or the size the
/// class needs when that is larger. Refused when it needs more than 255 pixels.
pub fn text_px(p: &PositionProfile, class: TextClass, base: u8) -> Result<u8, ProfileError> {
    let need = required_px(p, class);
    let Ok(need8) = u8::try_from(need) else {
        return Err(ProfileError::TextTooLarge { needed_px: need });
    };
    // The larger of the two.
    Ok(base.saturating_add(need8.saturating_sub(base)))
}

/// `base` with the data block's text size raised to what the profile needs (data blocks and the
/// alert rows above them are read quickly). Refused when that is above [`MAX_BLOCK_PX`].
pub fn block_style(p: &PositionProfile, base: TrafficStyle) -> Result<TrafficStyle, ProfileError> {
    let px = text_px(p, TextClass::ReadQuickly, BLOCK_SIZE)?;
    if px > MAX_BLOCK_PX {
        return Err(ProfileError::TextTooLarge {
            needed_px: u32::from(px),
        });
    }
    Ok(TrafficStyle {
        block_px: px,
        ..base
    })
}

/// Every text size the scope draws, pixels, made once from an optional profile. With no profile
/// each is today's constant, in the module that draws it. With one, each is [`text_px`] of that
/// constant at the style's class. A7.2: cold struct, one per session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSizes {
    /// Data blocks and their alert tag row ([`BLOCK_SIZE`]); read quickly.
    pub block: u8,
    /// The traffic notices ([`traffic::NOTICE_SIZE`]).
    pub traffic_notice: u8,
    /// Safety banner lines; read quickly.
    pub banner: u8,
    /// Safety labels beside markers.
    pub safety_label: u8,
    /// The not-provided and data-age notes, and their strip forms.
    pub note: u8,
    pub strip_note: u8,
    /// The surveillance-lost word; read quickly.
    pub surveillance_lost: u8,
    /// The conflict-alert status line; read quickly.
    pub ca_status: u8,
    /// Map labels, the legend and its hidden form.
    pub map_label: u8,
    pub legend: u8,
    pub hidden_legend: u8,
    /// The ownership line and the status area.
    pub ownership: u8,
    pub status_area: u8,
    /// The regional strip rows: mode, alert headings, safety rows (read quickly) and notices.
    pub strip_mode: u8,
    pub strip_alert: u8,
    pub strip_safety: u8,
    pub strip_notice: u8,
    /// The rows and headings of the conflict-alert and terrain-alert lists; read quickly.
    pub alert_list: u8,
    /// The `CA` label of a conflict pair on the scope; read quickly.
    pub pair_label: u8,
    /// The rows of the coast list; read quickly.
    pub coast_list: u8,
}

impl TextSizes {
    /// The smallest size, pixels, among the styles held to `class`: the classes of [`text_sizes`].
    pub fn smallest(&self, class: TextClass) -> u8 {
        let quick = [
            self.block,
            self.banner,
            self.surveillance_lost,
            self.ca_status,
            self.strip_safety,
            self.alert_list,
            self.pair_label,
            self.coast_list,
        ];
        let other = [
            self.traffic_notice,
            self.safety_label,
            self.note,
            self.strip_note,
            self.map_label,
            self.legend,
            self.hidden_legend,
            self.ownership,
            self.status_area,
            self.strip_mode,
            self.strip_alert,
            self.strip_notice,
        ];
        let sizes: &[u8] = match class {
            TextClass::ReadQuickly => &quick,
            TextClass::Other => &other,
        };
        sizes.iter().copied().min().unwrap_or(0)
    }
}

/// Arc minutes times ten per part per million of twice the tangent of half the angle: 3,437.747
/// arc minutes to the radian, over 1e6, times ten, rounded to 0.034377.
const TENTHS_PER_PPM_E6: u64 = 34_377;

/// The angle a glyph of `px` pixels subtends at the profile's viewing distance, in tenths of an
/// arc minute, rounded to the nearest (the most a profile and a byte give is 29,220, so it fits). The same small-angle step as
/// [`QUICK_PPM`] and [`OTHER_PPM`] (twice the tangent of half the angle taken as the angle), which
/// at the 16 to 24 minutes the minimums are is exact to a millionth.
pub fn angle_tenths(p: &PositionProfile, px: u8) -> u16 {
    // height_um * 1000 / distance_mm is the same ppm the minimums are given in.
    let ppm = u64::from(px) * u64::from(p.pitch_um) * 1000 / u64::from(p.distance_mm);
    let tenths = (ppm * TENTHS_PER_PPM_E6 + 500_000) / 1_000_000;
    u16::try_from(tenths).unwrap_or(u16::MAX)
}

/// A pitch or an anchor offset that follows its text size: `base + (size - base_size) * 7 / 6`
/// whole pixels, the line pitch of the 14 px row at size 10 grown by 7/6 px per size step. It is
/// `base` at `base_size`, and a size under `base_size` never shrinks it. `None` on overflow.
pub fn follow_size(base: u32, base_size: u8, size: u8) -> Option<u32> {
    let steps = u32::from(size.saturating_sub(base_size));
    base.checked_add(steps.checked_mul(7)? / 6)
}

/// Today's sizes: each constant, in the module that draws it. What `text_sizes(None)` returns.
pub const TEXT_SIZES_TODAY: TextSizes = TextSizes {
    block: crate::core::traffic::BLOCK_SIZE,
    traffic_notice: crate::core::traffic::NOTICE_SIZE,
    banner: crate::core::safety::BANNER_SIZE,
    safety_label: crate::core::safety::LABEL_SIZE,
    note: crate::core::safety::NOTE_SIZE,
    strip_note: crate::core::safety::STRIP_NOTE_SIZE,
    surveillance_lost: crate::core::safety::SURVEILLANCE_LOST_SIZE,
    ca_status: crate::core::safety::CA_STATUS_SIZE,
    map_label: crate::core::scene::LABEL_SIZE,
    legend: crate::core::scene::LEGEND_SIZE,
    hidden_legend: crate::core::scene::HIDDEN_LEGEND_SIZE,
    ownership: crate::core::ownership::STATUS_SIZE,
    status_area: crate::core::status_area::SIZE,
    strip_mode: crate::core::status_strip::MODE_ROW_SIZE,
    strip_alert: crate::core::status_strip::ALERT_ROW_SIZE,
    strip_safety: crate::core::status_strip::SAFETY_ROW_SIZE,
    strip_notice: crate::core::status_strip::DATA_BLOCK_NOTICE_SIZE,
    alert_list: crate::core::alert_list::SIZE,
    pair_label: crate::core::alert_list::PAIR_LABEL_SIZE,
    coast_list: crate::core::coast_list::COAST_LIST_SIZE,
};

/// The sizes for `profile`; today's sizes for `None`. Refused when a size does not fit a byte.
pub fn text_sizes(profile: Option<&PositionProfile>) -> Result<TextSizes, ProfileError> {
    use crate::core::{ownership, safety, scene, status_area, status_strip, traffic};
    let size = |class, base| match profile {
        None => Ok(base),
        Some(p) => text_px(p, class, base),
    };
    let (q, o) = (TextClass::ReadQuickly, TextClass::Other);
    Ok(TextSizes {
        block: size(q, traffic::BLOCK_SIZE)?,
        traffic_notice: size(o, traffic::NOTICE_SIZE)?,
        banner: size(q, safety::BANNER_SIZE)?,
        safety_label: size(o, safety::LABEL_SIZE)?,
        note: size(o, safety::NOTE_SIZE)?,
        strip_note: size(o, safety::STRIP_NOTE_SIZE)?,
        surveillance_lost: size(q, safety::SURVEILLANCE_LOST_SIZE)?,
        ca_status: size(q, safety::CA_STATUS_SIZE)?,
        map_label: size(o, scene::LABEL_SIZE)?,
        legend: size(o, scene::LEGEND_SIZE)?,
        hidden_legend: size(o, scene::HIDDEN_LEGEND_SIZE)?,
        ownership: size(o, ownership::STATUS_SIZE)?,
        status_area: size(o, status_area::SIZE)?,
        strip_mode: size(o, status_strip::MODE_ROW_SIZE)?,
        strip_alert: size(o, status_strip::ALERT_ROW_SIZE)?,
        strip_safety: size(q, status_strip::SAFETY_ROW_SIZE)?,
        strip_notice: size(o, status_strip::DATA_BLOCK_NOTICE_SIZE)?,
        alert_list: size(q, crate::core::alert_list::SIZE)?,
        pair_label: size(q, crate::core::alert_list::PAIR_LABEL_SIZE)?,
        coast_list: size(q, crate::core::coast_list::COAST_LIST_SIZE)?,
    })
}

/// Lowest and highest text scale [`text_sizes_scaled`] accepts, percent.
pub const TEXT_PERCENT_MIN: u16 = 100;
pub const TEXT_PERCENT_MAX: u16 = 250;

/// `base` pixels scaled by `percent / 100`, rounded to the nearest pixel and never below `base`.
/// Refused when the result does not fit a byte.
pub fn scaled_px(percent: u16, base: u8) -> Result<u8, ProfileError> {
    let scaled = (u32::from(base) * u32::from(percent) + 50) / 100;
    let px = scaled.max(u32::from(base));
    u8::try_from(px).map_err(|_| ProfileError::TextTooLarge { needed_px: px })
}

/// Every size of [`TEXT_SIZES_TODAY`] scaled by `percent / 100`, rounded to the nearest pixel and
/// never below today's size. Refused for a percent outside 100 to 250, and for a size that does
/// not fit a byte (255 pixels).
pub fn text_sizes_scaled(percent: u16) -> Result<TextSizes, ProfileError> {
    if !(TEXT_PERCENT_MIN..=TEXT_PERCENT_MAX).contains(&percent) {
        return Err(ProfileError::TextPercentOutOfRange(percent));
    }
    let t = TEXT_SIZES_TODAY;
    let scale = |base: u8| scaled_px(percent, base);
    Ok(TextSizes {
        block: scale(t.block)?,
        traffic_notice: scale(t.traffic_notice)?,
        banner: scale(t.banner)?,
        safety_label: scale(t.safety_label)?,
        note: scale(t.note)?,
        strip_note: scale(t.strip_note)?,
        surveillance_lost: scale(t.surveillance_lost)?,
        ca_status: scale(t.ca_status)?,
        map_label: scale(t.map_label)?,
        legend: scale(t.legend)?,
        hidden_legend: scale(t.hidden_legend)?,
        ownership: scale(t.ownership)?,
        status_area: scale(t.status_area)?,
        strip_mode: scale(t.strip_mode)?,
        strip_alert: scale(t.strip_alert)?,
        strip_safety: scale(t.strip_safety)?,
        strip_notice: scale(t.strip_notice)?,
        alert_list: scale(t.alert_list)?,
        pair_label: scale(t.pair_label)?,
        coast_list: scale(t.coast_list)?,
    })
}

/// A brightness setting, percent. Only the multiples of [`BRIGHTNESS_STEP`] from
/// [`BRIGHTNESS_FLOOR`] to 100 exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per position.
pub struct Brightness(u8);

/// Lowest setting: the weakest safety text (dim text, 5.5:1 at full) keeps 3.15:1 against the
/// dimmed background; at 65 it falls to 2.84:1.
pub const BRIGHTNESS_FLOOR: u8 = 70;
pub const BRIGHTNESS_STEP: u8 = 5;
pub const BRIGHTNESS_FULL: Brightness = Brightness(100);

/// Why a brightness was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold, errors are rare.
pub enum BrightnessError {
    BelowFloor(u8),
    AboveFull(u8),
    NotAStep(u8),
}

/// A checked brightness.
pub fn brightness_new(percent: u8) -> Result<Brightness, BrightnessError> {
    if percent < BRIGHTNESS_FLOOR {
        return Err(BrightnessError::BelowFloor(percent));
    }
    if percent > 100 {
        return Err(BrightnessError::AboveFull(percent));
    }
    if percent % BRIGHTNESS_STEP != 0 {
        return Err(BrightnessError::NotAStep(percent));
    }
    Ok(Brightness(percent))
}

pub fn brightness_percent(b: Brightness) -> u8 {
    b.0
}

/// Each channel of an XRGB colour scaled by `percent`, rounded down.
pub fn dim_colour(xrgb: u32, percent: u8) -> u32 {
    let ch = |shift: u32| {
        let v = (xrgb >> shift) & 255;
        (v * u32::from(percent) / 100) << shift
    };
    // The channels never share a bit at 100 percent or less.
    ch(16) + ch(8) + ch(0)
}

/// The palette at `b`.
pub fn dimmed_palette(b: Brightness) -> [u32; PALETTE_LEN] {
    PALETTE.map(|c| dim_colour(c, b.0))
}

/// [`apply_brightness`] on the pixel rows `lo..=hi` only (clipped to the frame).
pub fn apply_brightness_rows(
    spec: &FrameSpec,
    buf: &mut [u8],
    b: Brightness,
    lo: usize,
    hi: usize,
) -> Result<(), RenderError> {
    check_frame(spec, buf.len())?;
    if b == BRIGHTNESS_FULL || lo > hi {
        return Ok(());
    }
    let (width, stride, height) = (
        spec.width as usize,
        spec.stride as usize,
        spec.height as usize,
    );
    let rows = hi.min(height.saturating_sub(1)) + 1 - lo.min(height);
    for row in buf.chunks_exact_mut(stride).skip(lo).take(rows) {
        if let Some(visible) = row.get_mut(..width * 4) {
            for p in visible.as_chunks_mut::<4>().0 {
                let c = dim_colour(u32::from_le_bytes(*p), b.0);
                *p = u32::to_le_bytes(c);
            }
        }
    }
    Ok(())
}

/// Draws the brightness into a rasterized frame: every visible pixel is a palette colour, and
/// each becomes its dimmed colour. Full brightness leaves the frame byte for byte as it was.
pub fn apply_brightness(
    spec: &FrameSpec,
    buf: &mut [u8],
    b: Brightness,
) -> Result<(), RenderError> {
    check_frame(spec, buf.len())?;
    if b == BRIGHTNESS_FULL {
        return Ok(());
    }
    let (width, stride, height) = (
        spec.width as usize,
        spec.stride as usize,
        spec.height as usize,
    );
    for row in buf.chunks_exact_mut(stride).take(height) {
        if let Some(visible) = row.get_mut(..width * 4) {
            for p in visible.as_chunks_mut::<4>().0 {
                let c = dim_colour(u32::from_le_bytes(*p), b.0);
                *p = u32::to_le_bytes(c);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-DSP-123
    #[test]
    fn brightness_is_refused_by_its_reason_below_the_floor_above_100_and_off_a_step() {
        for p in 0u8..=255 {
            let r = brightness_new(p);
            if p < BRIGHTNESS_FLOOR {
                assert_eq!(r, Err(BrightnessError::BelowFloor(p)), "{p}");
            } else if p > 100 {
                assert_eq!(r, Err(BrightnessError::AboveFull(p)), "{p}");
            } else if p % BRIGHTNESS_STEP != 0 {
                assert_eq!(r, Err(BrightnessError::NotAStep(p)), "{p}");
            } else {
                assert_eq!(r.map(brightness_percent), Ok(p), "{p}");
            }
        }
    }
}
