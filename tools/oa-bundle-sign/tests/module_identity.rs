//! The library the tool is linked with is the FIPS build, at the version the notice names. It is
//! the notice, not a validation: see README.md.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_bundle_sign::{version_text, BUILD_NOTICE};

// Derivation: the build is in FIPS mode and reports AWS-LC 4.2.0, which is what BUILD_NOTICE says it
// was built from; a change of either fails here so the notice cannot go stale.
// REQ: OA-REG-091
#[test]
fn the_linked_library_is_the_fips_build_the_notice_names() {
    assert_eq!(aws_lc_rs::try_fips_mode(), Ok(()));
    assert_eq!(aws_lc_rs::awslc_version(), "4.2.0");
    assert!(
        BUILD_NOTICE.starts_with("Built from AWS-LC FIPS 4.2.0 through aws-lc-fips-sys 0.14.2.")
    );
    assert!(BUILD_NOTICE.ends_with("so this binary is not the validated module."));
    let text = version_text();
    assert!(text.starts_with("AWS-LC 4.2.0 (FIPS mode on)\n"), "{text}");
    println!("{text}");
}
