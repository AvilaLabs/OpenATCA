//! What the scorer of the two-aircraft tag reads of the radars-split detector
//! ([`crate::radar_split`]) and sets in it. Shell (B1). For measurement: no session calls any of
//! it and no decision reads what it returns.

use super::Fusion;
use crate::radar_split::{PairCal, SplitCals, TrackSplit};

/// The statistic the detector's threshold is compared with for the track `key` (the least pair
/// statistic of the last observations, [`TrackSplit::stat_run`]), or `None` when the detector is
/// off or the track has no record. For measurement; no decision reads it.
pub fn fusion_split_stat(f: &Fusion, key: u32) -> Option<f64> {
    f.split.as_ref()?.table.get(&key).map(TrackSplit::stat_run)
}

/// Calls `each` with every track the detector holds a record of and that record, and with the
/// calibrations. For measurement (the scorer of the two-aircraft tag reads what each pair of
/// radars was judged on); nothing is changed and no decision reads it.
pub fn fusion_split_each(f: &Fusion, each: &mut dyn FnMut(u32, &TrackSplit, &SplitCals)) {
    let Some(s) = f.split.as_ref() else {
        return;
    };
    for (key, t) in s.table.slots.iter().flatten() {
        each(*key, t, &f.split_cals);
    }
}

/// Sets the detector's threshold for a pair near both its radars
/// ([`crate::radar_split::SPLIT_RAISE_NEAR_CHI2`] unless set), for measurement:
/// [`crate::radar_split::SPLIT_RAISE_CHI2`] makes one threshold of the two. It lasts until the
/// detector's table starts again.
pub fn fusion_set_split_near_chi2(f: &mut Fusion, chi2: f64) {
    f.split_cals.set_near_chi2(chi2);
}

/// The calibration the detector holds for the radars `x` and `y` (ordinals in the site list, in
/// either order), or `None` when it has none. For measurement; no decision reads it here.
pub fn fusion_split_cal(f: &Fusion, x: usize, y: usize) -> Option<PairCal> {
    let (x, y) = (u16::try_from(x).ok()?, u16::try_from(y).ok()?);
    f.split.as_ref()?;
    f.split_cals.pair(x, y).copied()
}

/// The detector's calibrations as they stand.
pub fn fusion_split_cals(f: &Fusion) -> &SplitCals {
    &f.split_cals
}

/// Puts `cals` in place of the detector's calibrations: every pair of radars is judged on them
/// from the next plot on, and what this fusion's own tracks had taught is gone. A run with planted
/// pairs is so judged on what the recording alone teaches.
pub fn fusion_set_split_cals(f: &mut Fusion, cals: &SplitCals) {
    f.split_cals.clone_from(cals);
}
