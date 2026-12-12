//! Route texts for the tests that build events from rows (tests and the `test-support` feature). A row parsed by
//! [`parse`] keeps its text in a store of the test's thread, and [`compact`] gives a batch its
//! own store of exactly the texts its events refer to, in event order (what the input log's
//! decode makes), with the events' references set to it.

#![allow(clippy::expect_used)]

use crate::input::{EventKind, InputError, NormalizedEvent, RouteTexts};
use std::cell::RefCell;

thread_local! {
    static TEXTS: RefCell<RouteTexts> = const { RefCell::new(RouteTexts::new()) };
}

/// [`crate::parse_event_line`] keeping a route row's text in this thread's store.
pub fn parse(line: &str) -> Result<NormalizedEvent, InputError> {
    TEXTS.with(|texts| crate::input::parse_event_line_into(line, &mut texts.borrow_mut()))
}

/// The store of a batch of `events` parsed by [`parse`]: their texts, in order, with each event's
/// reference rewritten to its place there. Events with no text are unchanged.
pub fn compact(events: &mut [NormalizedEvent]) -> RouteTexts {
    let mut own = RouteTexts::new();
    TEXTS.with(|texts| {
        let texts = texts.borrow();
        for event in events.iter_mut() {
            let place = match &mut event.kind {
                EventKind::FiledRoute { text, .. } => Some(text),
                EventKind::ActiveCursor { fix, .. } => Some(fix),
                _ => None,
            };
            if let Some(place) = place {
                let bytes = texts
                    .get(*place)
                    .expect("a test event's text is in its thread's store");
                *place = own.push(bytes).expect("a test text fits");
            }
        }
    });
    own
}

/// Every text this thread's [`parse`] kept: a batch that holds it can serve any event parsed here,
/// whatever order they were parsed in (the references stay valid).
pub fn all() -> RouteTexts {
    TEXTS.with(|texts| texts.borrow().clone())
}
