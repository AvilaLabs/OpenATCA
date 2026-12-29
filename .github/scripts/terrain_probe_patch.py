#!/usr/bin/env python3
"""Times the terrain lookups and the whole terrain warning cycle of the scale load in a checkout.

For the measurement job only; nothing it writes is committed. The same two spans are put into every
commit measured. A commit whose load cannot read terrain yet is also given the `--terrain` option:
the synthetic terrain warning over the tiles, within the session's own limits.
"""
from __future__ import annotations

from pathlib import Path
import sys

SESSION = Path('tools/oa-regional-session/src')

PROBE = '''
/// Spans of the terrain warning, for the measurement job.
pub mod probe {
    use std::sync::Mutex;
    use std::time::Instant;

    static SPANS: [Mutex<Vec<u64>>; 2] = [Mutex::new(Vec::new()), Mutex::new(Vec::new())];
    static POINTS: Mutex<(u64, u64)> = Mutex::new((0, 0));

    pub struct Span(usize, Instant);

    impl Span {
        pub fn new(which: usize) -> Self {
            Self(which, Instant::now())
        }
    }

    impl Drop for Span {
        fn drop(&mut self) {
            let ns = u64::try_from(self.1.elapsed().as_nanos()).unwrap_or(u64::MAX);
            SPANS[self.0].lock().unwrap().push(ns);
        }
    }

    pub fn points(samples: &[crate::msaw_provider::floors::FloorSample]) {
        let mut held = POINTS.lock().unwrap();
        held.0 += samples.len() as u64;
        held.1 += samples.iter().filter(|s| s.terrain_ft != oa_msaw::FLOOR_NONE).count() as u64;
    }

    pub fn print(window: usize) {
        for (which, name) in ["lookups", "msaw_whole"].iter().enumerate() {
            let all = std::mem::take(&mut *SPANS[which].lock().unwrap());
            let mut v = all[all.len().saturating_sub(window)..].to_vec();
            v.sort_unstable();
            let at = |p: usize| {
                let rank = (v.len() * p).div_ceil(100).max(1);
                v.get(rank - 1).map_or(0.0, |ns| *ns as f64 / 1.0e6)
            };
            println!(
                "probe {name} cycles {} p50 {:.3} p95 {:.3} p99 {:.3} ms",
                v.len(),
                at(50),
                at(95),
                at(99)
            );
        }
        let (all, ground) = std::mem::take(&mut *POINTS.lock().unwrap());
        println!("probe points {all} with_terrain {ground}");
    }
}
'''

OLD_ATTACH = '''
pub(crate) fn probe_msaw_over_terrain(
    dir: &std::path::Path,
    max_rows: usize,
    max_cycles: usize,
) -> Result<RegionalMsaw, String> {
    let mut service = regional_msaw_synthetic_for_profile(max_rows, max_cycles)?;
    let mut floors = Floors::new(Some(dir.to_path_buf()), None, None);
    let limits = crate::msaw_provider::regional::RegionalDataLimits::default();
    floors.set_terrain_limits(crate::msaw_provider::floors::TerrainServiceLimits {
        max_tiles: limits.max_terrain_tiles,
        max_file_bytes: limits.max_terrain_file_bytes,
        max_grid_bytes: limits.max_terrain_grid_bytes,
        max_working_bytes: limits.max_terrain_working_bytes,
        max_resident_bytes: limits.max_terrain_resident_bytes,
        max_query_cells: limits.max_terrain_query_cells,
    });
    floors.set_corridors(&service.settings.msaw);
    service.floors = Some(floors);
    service.synthetic = false;
    Ok(service)
}
'''

OLD_RUNTIME = '''
pub(crate) fn probe_enable_msaw_over_terrain(
    runtime: &mut RegionalRuntime,
    dir: &std::path::Path,
) -> Result<(), String> {
    let service = crate::msaw_bridge::probe_msaw_over_terrain(
        dir,
        runtime.profile.surveillance.max_tracks,
        runtime.profile.surveillance.max_frames,
    )?;
    regional_attach_msaw(runtime, service)
}
'''

OLD_OPTION = '''
static TERRAIN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub fn set_terrain_dir(dir: std::path::PathBuf) {
    let _ = TERRAIN.set(dir);
}
'''


def change(path: Path, anchor: str, new: str, append: str = '') -> None:
    text = path.read_text(encoding='utf-8')
    found = text.count(anchor)
    if found != 1:
        raise SystemExit(f'{path}: {found} places read {anchor!r}, not one')
    path.write_text(text.replace(anchor, new) + append, encoding='utf-8')


def main() -> int:
    bridge = SESSION / 'msaw_bridge.rs'
    run = SESSION / 'scale_run.rs'
    old = 'fn set_terrain_dir' not in run.read_text(encoding='utf-8')
    start = '    for point in points {\n' if old else '    real_ground::floor_samples(\n'
    change(bridge, start, '    let lookups = crate::scale_run::probe::Span::new(0);\n' + start)
    end = '    let cycle = msaw_evaluate(\n'
    change(bridge, end, '    drop(lookups);\n'
           '    crate::scale_run::probe::points(&service.samples);\n' + end)
    whole = ') -> Result<RegionalMsawFrame, String> {\n'
    change(bridge, whole, whole + '    let _whole = crate::scale_run::probe::Span::new(1);\n',
           OLD_ATTACH if old else '')
    report = 'pub fn report(result: &RunResult) -> String {\n'
    change(run, report, report + '    probe::print(result.config.seconds as usize);\n', PROBE)
    if old:
        attach = 'regional_enable_synthetic_msaw(&mut runtime)?;\n'
        change(run, attach,
               'match TERRAIN.get() {\n'
               '            Some(dir) => crate::runtime::probe_enable_msaw_over_terrain(&mut runtime, dir)?,\n'
               '            None => regional_enable_synthetic_msaw(&mut runtime)?,\n'
               '        }\n', OLD_OPTION)
        runtime = SESSION / 'runtime.rs'
        runtime.write_text(runtime.read_text(encoding='utf-8') + OLD_RUNTIME, encoding='utf-8')
        option = '"--msaw" => out.msaw = true,\n'
        change(SESSION / 'bin/regional-scale-load.rs', option,
               option + '            "--terrain" => oa_regional_session::scale_run::set_terrain_dir(\n'
               '                args.next().ok_or_else(|| USAGE.to_string())?.into(),\n'
               '            ),\n')
    print('patched', 'with --terrain carried back' if old else 'spans only')
    return 0


if __name__ == '__main__':
    sys.exit(main())
