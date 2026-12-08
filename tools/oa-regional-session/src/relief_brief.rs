//! The position relief briefing (OA-FLT-067). The code is `oa-relief` (core), read by the web demo too; this
//! module is the console's name for it.

pub use oa_relief::brief::{
    build, clock, pages, FeedLine, HoldBrief, OwnedFlight, PointOutFact, ReliefBrief, ReliefFacts,
    LINE_CUT, MAX_BRIEF_BYTES, MAX_IDENTS, MAX_LINE_BYTES, SOURCE, UNAVAILABLE_ITEMS,
    UNAVAILABLE_TRAFFIC,
};
