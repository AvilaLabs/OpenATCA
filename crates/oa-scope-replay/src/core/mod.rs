//! The core of this crate lives in `oa-scope-core`, which holds no tracker or decoder type (D3) so
//! that a display can link it alone; the modules are re-exported here under their old paths.

pub use oa_scope_core::core::{frame, position, raw, rows};
