//! The closed list of the explanations of a difference.

/// The closed list of explanations. About the input data and the known limits of the session,
/// never about its results (FRESH_DAY.md, "Differences that are not differences").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Coasting,
    ReferenceSpeedOff,
    ReferenceTrackOff,
    NoMeasure,
    NoneAssigned,
    Ground,
    NoAdsb,
    InputGap,
    VfrCode,
    OutsideCover,
    OtherCentre,
    NotInCapture,
    OutOfOrder,
    FieldMalformed,
    NoOfferPublished,
    NoAddressInFeed,
    FormNotCompared,
    OfferInOtherCopy,
    EndedOnFirstSight,
    EndedBeforeHeld,
    AfterLastUpdate,
    OfferReplaced,
    OfferWithdrawn,
    OfferTaken,
    DoneInLag,
    ControlTakenInLag,
    NoUnitPublished,
    UnitChangeNear,
    EramKeepsCentre,
    EramNamesTerminal,
    NoReportYet,
    Unconfirmed,
    OwnTimes,
    NoIcaoAddress,
    OursCoasting,
    StarsOtherTimes,
    StarsNever,
    PublishedLater,
    FeedAddressOther,
    StarsAltitudeEarlier,
    StarsAltitudeLater,
    StarsAltitudeOwn,
    NoneAssignedYet,
    OwnerUnknown,
    ReferenceVelocityDisproved,
    AnotherAircraft,
    ReferenceVelocityEarlier,
    UnitJustNamed,
    OursCoastedTurn,
    OursTurnAcrossGap,
    OursSpeedFromMiss,
    ReportsFollowed,
    ReportsPlaced,
    Unexplained,
}

impl Class {
    /// Whether the cause is a fault of ours: named, and still counted against us.
    pub fn ours(self) -> bool {
        matches!(
            self,
            Class::OursCoastedTurn | Class::OursTurnAcrossGap | Class::OursSpeedFromMiss
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            Class::Coasting => "reference track coasting, position not measured",
            Class::NoneAssigned => "STARS assigned altitude zero, none assigned",
            Class::ReferenceSpeedOff => {
                "reference speed more than 20 kt from the aircraft's own ADS-B ground speed"
            }
            Class::ReferenceTrackOff => {
                "reference track angle more than 15 degrees from the aircraft's own ADS-B track"
            }
            Class::NoMeasure => {
                "reference record of a track starting or ending, zero velocity and altitude"
            }
            Class::Ground => "ground",
            Class::NoAdsb => "no ADS-B",
            Class::InputGap => "input gap",
            Class::VfrCode => "VFR code 1200, not tracked by STARS",
            Class::OutsideCover => "outside radar cover (cell and altitude band)",
            Class::OtherCentre => "flight of another centre, not kept by design",
            Class::NotInCapture => "callsign not in the SFDPS capture",
            Class::OutOfOrder => "feed message out of order",
            Class::FieldMalformed => "field malformed in the feed",
            Class::NoOfferPublished => "no offer naming the unit was published",
            Class::NoAddressInFeed => "plan carries no Mode S address in the feed",
            Class::FormNotCompared => "altitude form not compared",
            Class::OfferInOtherCopy => {
                "the offer is in another centre's copy of the flight, not kept by design"
            }
            Class::EndedOnFirstSight => {
                "plan completed, cancelled or dropped on first sight, no plan to end"
            }
            Class::EndedBeforeHeld => {
                "every message of the plan until then ended it, and the session held it only later"
            }
            Class::AfterLastUpdate => "received after the last update of the run",
            Class::OfferReplaced => {
                "replaced within 1.5 s by another offer or update, which the record shows"
            }
            Class::OfferWithdrawn => {
                "retracted within a second of the offer, between two reads of the record"
            }
            Class::OfferTaken => {
                "another unit took the flight within a second of the offer, between two reads"
            }
            Class::DoneInLag => {
                "the offer was shown and completed before the record was read, 5 s after it"
            }
            Class::ControlTakenInLag => {
                "the unit we show took control before the record was read, 5 s after the message"
            }
            Class::NoUnitPublished => "ERAM has named no controlling unit for the flight",
            Class::UnitChangeNear => {
                "ERAM names the holder STARS shows within 60 s before or after the sample"
            }
            Class::EramKeepsCentre => {
                "ERAM names a centre, which we show, while a terminal position holds the track"
            }
            Class::EramNamesTerminal => {
                "ERAM names a terminal unit, which we show, while STARS has the centre holding"
            }
            Class::NoReportYet => "no report of the aircraft in the 60 s before the record",
            Class::Unconfirmed => {
                "fewer than two reports of the aircraft in the 60 s to a second before (OA-TRK-011)"
            }
            Class::OwnTimes => {
                "each speed and track is one the aircraft itself reported within 15 s: two times"
            }
            Class::NoIcaoAddress => "our track has no ICAO address, STARS cannot carry it",
            Class::OursCoasting => "our track coasting, no report of the aircraft within 10 s",
            Class::StarsOtherTimes => {
                "the aircraft reports here, and STARS records it at other times of the hour only"
            }
            Class::StarsNever => {
                "the aircraft reports here, and STARS records it at no time of the hour"
            }
            Class::PublishedLater => {
                "the centre had published nothing of the flight 5 s before the record"
            }
            Class::FeedAddressOther => {
                "ERAM publishes an address the aircraft of this name does not use; ours is ERAM's"
            }
            Class::StarsAltitudeEarlier => {
                "STARS holds an altitude ERAM has since replaced; ours is ERAM's newest"
            }
            Class::StarsAltitudeLater => {
                "ERAM publishes STARS's altitude only later; ours is ERAM's newest"
            }
            Class::StarsAltitudeOwn => {
                "ERAM publishes STARS's altitude at no time of the hour; ours is ERAM's newest"
            }
            Class::NoneAssignedYet => "ERAM had published no assigned altitude for the flight",
            Class::OwnerUnknown => {
                "ERAM's newest controlling unit is `???`: the owner is kept, in doubt (OA-FLT-018)"
            }
            Class::ReferenceVelocityDisproved => {
                "STARS velocity disproved by its own positions and the aircraft's report, ours agrees with both"
            }
            Class::AnotherAircraft => {
                "another aircraft: another beacon code, or our address stands elsewhere"
            }
            Class::ReferenceVelocityEarlier => {
                "STARS velocity is one the aircraft itself reported up to 30 s before; it reports ours now"
            }
            Class::UnitJustNamed => {
                "ERAM first named a controlling unit less than 5 s before the sample; we had none"
            }
            Class::OursCoastedTurn => {
                "ours: a turn rate carried on after a gap"
            }
            Class::OursTurnAcrossGap => {
                "ours: a turn read across a gap in the reports, carried past the report after it"
            }
            Class::OursSpeedFromMiss => "ours: a report far off after a gap moved the speed",
            Class::ReportsFollowed => {
                "our velocity is the aircraft's own before and after the record, STARS's is not: our filter follows the reports"
            }
            Class::ReportsPlaced => {
                "our position is the aircraft's own around the record, STARS's is over 1 NM from it"
            }
            Class::Unexplained => "unexplained",
        }
    }
}
