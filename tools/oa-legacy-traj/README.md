# Legacy trajectory library

The retained `oa-legacy-traj` package exposes library APIs, including
[`core::arrival`](src/core/arrival.rs) and the
[shared trajectory baseline](SHARED_TRAJECTORY.md).
`forecast_latest_source_route` selects caller-supplied source-ordered route candidates;
`forecast`, `forecast_for_route` and `forecast_with_wind` accept explicit issue evidence.
These APIs do not ingest a facility feed or reconstruct the caller's cutoff snapshot.

There is no `oa-legacy-traj` executable in this release, including no runnable
`--arrival-meter-fix` route. The library's synthetic tests exercise its API contracts;
they do not establish a callable forecast-report CLI or a measured operational result.

Historical source only: the removed
[historical tools/oa-legacy-traj/src/main.rs](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L561)
is retrievable at the pinned public source manifest. The former capture/scoring commands
and report publication are historical tooling, with no current-code verification credit.
