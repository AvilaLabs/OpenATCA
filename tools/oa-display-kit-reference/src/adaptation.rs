//! The adaptation the kit's scenarios were recorded on: the session's synthetic dense scene. The
//! reference display takes it as bytes and a description of the scope, so the display itself
//! links nothing of the session; this is where the session's part ends.

use oa_reference_adapter::{Adaptation, ReferenceDisplay};
use oa_regional_session::scale_load::LoadVariant;
use oa_regional_session::scale_run::{centre_for, profile_for, synthetic_snapshot};

/// The synthetic adaptation and the scope view of the dense scene.
pub fn synthetic_adaptation() -> Result<Adaptation, String> {
    let view = centre_for(LoadVariant::Dense);
    let profile = profile_for(true);
    Ok(Adaptation {
        snapshot: synthetic_snapshot()?,
        view: view.view(),
        profile: profile.surveillance.scope(),
        msaw_marker_budget: 0,
    })
}

/// The reference display on the synthetic adaptation.
pub fn reference_display() -> Result<ReferenceDisplay, String> {
    ReferenceDisplay::new(&synthetic_adaptation()?)
}
