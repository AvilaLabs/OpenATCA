//! Host shell for the controller web demo (row w6-11). This crate supports native 64-bit workspace
//! checks and the wasm32 browser target; the scalar ABI exists only for the browser target.

#![deny(unsafe_code)]

#[cfg(not(any(
    target_pointer_width = "64",
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
)))]
compile_error!("oa-web-demo supports only 64-bit native hosts and wasm32-unknown-unknown");

// The native workspace builds the shell package without browser exports. The scalar ABI
// embeds the pinned public traffic cut and exists only for the exact browser target, and in the crate's own tests,
// which call the exports as functions.
#[cfg(any(
    test,
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
))]
mod abi;
