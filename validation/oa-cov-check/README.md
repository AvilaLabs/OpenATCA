# oa-cov-check

Measures whether the tracker's stated uncertainty (position, velocity, altitude, vertical rate and
look-ahead covariance) matches its real error against exact synthetic truth. The test
`tests/calibration.rs` prints the table; it asserts only structure (data present, covariances
valid, values finite, no rows lost), not a calibration figure.

Run: `cargo test -p oa-cov-check -- --nocapture`.
