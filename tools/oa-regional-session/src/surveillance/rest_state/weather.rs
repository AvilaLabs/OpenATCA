//! What only a session that draws weather holds (OA-REG-155): the feed, its held and waiting files
//! themselves, and the last frame's layer, which a redraw of the controls publishes again.

use super::*;
use crate::weather::WeatherState;

/// Appends whether the session draws weather and, with it, that state. `Err` names what is over
/// its bound.
pub(super) fn weather_encode(s: &Surveillance, enc: &mut Enc) -> Result<(), &'static str> {
    let weather = s.weather.as_deref();
    enc.bool(weather.is_some());
    if let Some(WeatherState { feed, layer }) = weather {
        feed.state_encode(enc)?;
        enc.bool(layer.is_some());
        if let Some(layer) = layer {
            layer.state_encode(enc)?;
        }
    }
    Ok(())
}

/// Reads what [`weather_encode`] wrote into a surveillance of the same weather setup, or none.
pub(super) fn weather_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    refuse_unless(dec.bool()? == s.weather.is_some(), "weather")?;
    if let Some(weather) = s.weather.as_deref_mut() {
        weather.feed.state_decode(dec)?;
        weather.layer = if dec.bool()? {
            Some(oa_wx::Layer::state_decode(dec)?)
        } else {
            None
        };
    }
    Ok(())
}

/// The files the feed has passed over, for a test.
#[cfg(test)]
pub(crate) fn test_passed_over(s: &Surveillance) -> Option<u32> {
    s.weather
        .as_deref()
        .map(|weather| weather.feed.passed_over())
}
