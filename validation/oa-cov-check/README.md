# oa-cov-check

Measures whether the tracker's stated uncertainty (position, velocity, altitude, vertical rate and
look-ahead covariance) matches its real error against exact synthetic truth. The test
`tests/calibration.rs` prints the table; it asserts only structure (data present, covariances
valid, values finite, no rows lost), not a calibration figure.

`tests/calibration/alert.rs` runs conflict alert on the tracker's own tracks of converging pairs and
on the true states, and fails if a violation is missed or warned of more than ten seconds later.

Run: `cargo test -p oa-cov-check -- --nocapture`.
