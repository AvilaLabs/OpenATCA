"""Focused source-layout and evidence tests for the allocator acceptance oracle."""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location(
    "allocator_validation", Path(__file__).with_name("allocator_validation.py"))
gate = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gate)


def result(injected=False):
    return {
        "status": "FAIL_M3_ALLOCATION" if injected else "PASS_M3_EXERCISED",
        "injection_requested": injected,
        "fixture_ids": [
            "tracker_update_ooo_refusal_capacity_advance_flush",
            "tracker_default_4096_capacity_recovery",
            "tracker_output_log_overflow_reuse",
            "tracker_clock_hold_stepback_recovery",
            "fusion_bucket_plot_cap_refusal_recovery",
            "fusion_adsb_pending_queue_capacity_recovery",
            "fusion_plot_pending_queue_capacity_recovery",
            "fusion_adsb_hard_assoc_registration",
            "fusion_anonymous_init_and_assoc",
            "nam_session_activate_traffic_retry_full_deactivate",
            "display_rows_traffic_frame_refusal",
            "display_raw_fallback_draw_capacity_invalid_refusal",
            "display_controller_interaction_queue",
            "safety_state_inhibit_display",
            "airspace_route_direct_airway_procedure_atomic_refusal",
            "ca_cycle_shared_probe_degraded_overload",
            "sua_probe_schedule_and_capacity_refusal",
            "runway_final_monitor_arv_degraded_capacity",
            "radar_cat048_plots_refusals_malformed",
        ],
        "route_ids": [
            'safety_banner_clamp', 'safety_banner_draw', 'safety_build_error',
            'safety_events_take', 'safety_inhibit_create', 'safety_inhibit_draw',
            'safety_inhibit_expire', 'safety_inhibit_refusal', 'safety_inhibit_remove',
            'safety_net_status', 'safety_state_backdated', 'safety_state_future_refusal',
            'safety_state_report', 'safety_suppress_log', 'safety_suppressed_overflow',
            'safety_table_full',
            'fusion_adsb_ingest',
            'fusion_adsb_pending_drain',
            'fusion_adsb_pending_overflow',
            'fusion_adsb_pending_recovery',
            'fusion_advance',
            'fusion_anonymous_initiation',
            'fusion_bucket_capacity_recovery',
            'fusion_bucket_known_match',
            'fusion_bucket_plot_cap',
            'fusion_bucket_unknown_identity',
            'fusion_finish',
            'fusion_local_association',
            'fusion_plot_ingest',
            'fusion_plot_pending_bucket_cap',
            'fusion_plot_pending_overflow',
            'fusion_plot_pending_recovery',
            'fusion_registration',
            'display_rows_to_targets',
            'display_track_end',
            'display_traffic_draw',
            'display_uncertain_radius',
            'display_callsign_conflict',
            'display_altitude_marker',
            'display_set_refusal',
            'display_malformed_target',
            'display_frame_chain',
            'display_map_scene',
            'display_invalid_position',
            'display_unprojectable',
            'display_history_dot_dropped',
            'display_time_overflow',
            'display_unplaced_history_dot',
            'display_stamp_clipped',
            'display_frame_digest',
            'display_frame_refusal',
            'display_raw_frame_draw',
            'display_raw_capacity_refusal',
            'display_raw_invalid_refusal',
            'display_interaction_selection',
            'display_interaction_retry_refusal',
            'display_interaction_enqueue',
            'display_interaction_preflight',
            'display_interaction_completion',
            'display_interaction_presentation',
            'display_interaction_rasterization',
            'display_msaw_markers',
            'display_msaw_refusal',
            'display_msaw_rasterization',
            'nam_session_activation',
            'nam_session_traffic',
            'nam_session_resend',
            'nam_session_timeout',
            'nam_session_deliver',
            'nam_session_response',
            'nam_session_keepalive',
            'nam_session_peer_silent',
            'nam_session_pending_full',
            'nam_session_discard',
            'nam_session_abandon',
            'nam_session_deactivation',
            'tracker_advance',
            'tracker_capacity_recovery',
            'tracker_capacity_refusal',
            'tracker_clock_backstep',
            'tracker_clock_forward_recovery',
            'tracker_clock_hold',
            'tracker_clock_recovery',
            'tracker_default_capacity',
            'tracker_default_confirmed_capacity',
            'tracker_flush',
            'tracker_history_retention_refusal',
            'tracker_history_wrap_refilter',
            'tracker_history_wrap_replay',
            'tracker_invalid_input_refusal',
            'tracker_log_overflow',
            'tracker_out_of_order_refilter',
            'tracker_output_overflow',
            'tracker_output_payload_stability',
            'tracker_output_reuse',
            'tracker_prediction',
            'tracker_update',
            'route_direct_fix_identity',
            'route_airway_expansion',
            'route_procedure_transition',
            'route_atomic_refusal',
            'ca_cycle', 'ca_shared_probe', 'sua_probe', 'final_monitor_update', 'arv_evaluate', 'radar_cat048_walk', 'radar_cat048_plots', 'radar_cat048_record',
        ],
        "controls": {"alloc": 2, "zeroed": 1, "realloc": 1, "overflow": False},
        "tracker": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0,
            "overflow": False,
            "applied": 7, "refiltered": 2, "refused": 1, "capacity_refused": 1,
            "full_capacity": 8,
            "recovery_applied": 1,
            "predictions": 4, "advance_rows": 3, "flush_rows": 2, "ended": 1, "rows": 8,
        },
        "default_capacity": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "occupied": 4096, "confirmed": 4096, "refused": 1, "recovered": 1,
            "history_refiltered": 1, "history_replayed": 1, "late_ring": 1,
        },
        "output_log": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "output_overflow": 1, "output_rows_after_reuse": 1, "output_aligned": True,
            "output_preserved_addr": True, "output_payload_unchanged": True,
            "log_overflow": 1, "log_rows": 1,
            "log_aligned": True,
        },
        "clock_gate": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "held": 2, "held_applied": 2, "step_forward": 1, "late": 5,
            "step_back": 1, "future_dropped": 3, "recovered": 1,
        },
        "bucket_capacity": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "plots_offered": 16_386, "bucket_plot_overflow": 1,
            "known_hard_applied": 1, "unmatched_hard_no_track": 16_383,
            "recovery_applied": 1,
        },
        "adsb_pending": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "offered": 1_048_577, "pending_overflow": 1, "drained": 1_048_576,
            "bucket_plot_overflow": 0, "recovery_applied": 2,
            "tracker_applied": 1, "tracker_duplicates": 1_048_575,
            "tracker_refused": 0, "tracker_capacity_refused": 0,
            "tracker_late_window": 0, "tracker_late_ring": 0,
            "tracker_jump_rejected": 0, "tracker_numerical_refused": 0,
            "hard_extra": 0, "hard_mismatch": 0,
        },
        "plot_pending": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "offered": 1_048_577, "pending_overflow": 1, "drained": 1_048_576,
            "bucket_plot_overflow": 1_032_192, "recovery_applied": 1,
            "tracker_applied": 1, "tracker_duplicates": 0,
            "tracker_refused": 0, "tracker_capacity_refused": 0,
            "tracker_late_window": 0, "tracker_late_ring": 0,
            "tracker_jump_rejected": 0, "tracker_numerical_refused": 0,
            "hard_extra": 16_383, "hard_mismatch": 0,
        },
        "fusion": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0,
            "overflow": False,
            "plots": 40, "hard_applied": 2, "candidates_confirmed": 3, "refused": 1,
            "rows": 20, "radar_tracks": 4, "registration_used": 1,
            "registration_history": 3, "anon_applied": 2, "local_rows": 5,
            "init_visits": 3, "init_tests": 2, "coast_rows": 4, "quiet_advance_rows": 3,
        },
        "nam_session": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "irq_sent": 4, "atm_sent": 132, "resent": 2, "timed_out": 2, "delivered": 2,
            "responses": 2, "asm_sent": 1, "peer_silent": 1, "lrm_sent": 1, "trq_sent": 1,
            "abandoned": 128, "peak_pending": 128, "pending_full": 1, "discards": 3,
            "dropped": 0, "script_errors": 0, "final_inactive": True,
        },
        "display_frame": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "convert_added": 1080, "convert_ended": 1300, "traffic_drawn": 64, "uncertain": 631,
            "cs_conflict": 20, "r95_unknown": 269, "refused": 100, "alt_clamped": 4,
            "malformed": 20, "frame_drawn": 2718, "scene_items": 140, "refusing_refused": 2574,
            "convert_invalid_position": 18, "convert_unprojectable": 18,
            "convert_trail_dropped": 63, "convert_time_overflow": 2718,
            "draw_trail_dropped": 20, "stamp_clipped": 5, "digests": 20,
            "raw_drawn": 20, "raw_capacity_refused": 40, "raw_invalid_refused": 20,
            "interaction_selected": 20, "interaction_refused": 20, "interaction_queued": 20,
            "interaction_preflighted": 20, "interaction_completed": 20,
            "interaction_presented": 20, "interaction_rasterized": 20,
            "msaw_presented": 20, "msaw_refused": 40, "msaw_rasterized": 20,
        },
        "safety": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "state_reports": 4, "stale_unavailable": 4, "created": 3, "refused": 3,
            "refused_full": 1, "suppressed_logged": 4096, "suppressed_overflow": 3,
            "removed": 1, "expired": 63, "events": 128, "banner_lines": 160,
            "inhibitions_drawn": 20, "inhibitions_unplaced": 20, "state_backdated": 1,
            "state_future_refused": 1, "banner_hidden": 140, "error_builds": 20,
        },
        "route_conversion": {
            "alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0, "overflow": False,
            "iterations": 10, "direct_points": 2, "airway_points": 2, "procedure_points": 2,
            "connected_links": 4, "refusals": 1, "atomic_empty": True, "recoveries": 1,
            "work_used": 100, "work_limit": 1_048_576, "injection_check_passed": True,
        },
        "ca_cycle_probe": {"alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0,
                           "overflow": False, "normal": 2, "degraded": 1, "overload": 1, "injected": injected},
        "sua_probe": {"alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0,
                      "overflow": False, "normal": 1, "degraded": 1, "overload": 1, "injected": injected},
        "runway_final_arv": {"alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0,
                             "overflow": False, "normal": 2, "degraded": 1, "overload": 1, "injected": injected},
        "radar_cat048": {"alloc": 1 if injected else 0, "zeroed": 0, "realloc": 0,
                         "overflow": False, "calls": 11, "plots": 19, "refused": 50,
                         "output_full": 1, "malformed_blocks": 1, "other_category_records": 10,
                         "codes_dropped": 18, "injected": injected},
    }


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def layout_tree(root):
    write(root / "Cargo.toml", '''
[workspace]
members = ["crates/oa-track"]
exclude = ["fuzz", "validation/oa-alloc-check"]
[workspace.lints.rust]
unsafe_code = "forbid"
[workspace.lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
panic = "deny"
indexing_slicing = "deny"
[workspace.package]
version = "0.1.0"
edition = "2021"
license = "MIT"
rust-version = "1.89"
authors = ["OpenATCA"]
''')
    write(root / "crates/oa-track/Cargo.toml", '''
[package]
name = "oa-track"
version = "0.1.0"
edition = "2021"
[lints]
workspace = true
''')
    write(root / "validation/oa-alloc-check/Cargo.toml", '''
[package]
name = "oa-alloc-check"
version = "0.1.0"
edition = "2021"
publish = false
[workspace]
[lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
panic = "deny"
indexing_slicing = "deny"
[dependencies]
oa-track = { path = "../../crates/oa-track" }
oa-nam = { path = "../../crates/oa-nam" }
oa-display = { path = "../../crates/oa-display" }
oa-scope-replay = { path = "../../crates/oa-scope-replay" }
oa-airspace = { path = "../../crates/oa-airspace" }
oa-geo = { path = "../../crates/oa-geo" }
oa-safety = { path = "../../crates/oa-safety" }
oa-ca = { path = "../../crates/oa-ca" }
oa-runway = { path = "../../crates/oa-runway" }
''')
    write(root / "validation/oa-alloc-check/src/main.rs", '''
#![deny(unsafe_code)]
fn main() {}
''')
    write(root / "validation/oa-alloc-check/src/allocator.rs", '''
#![allow(unsafe_code)]
#[global_allocator]
static A: System = System;
unsafe impl GlobalAlloc for A {}
''')


def add_presentation_exception(root, *, relative="crates/oa-display-present",
                               name="oa-display-present", class_name="shell"):
    manifest = root / "Cargo.toml"
    manifest.write_text(manifest.read_text(encoding="utf-8").replace(
        'members = ["crates/oa-track"]',
        f'members = ["crates/oa-track", "{relative}"]'), encoding="utf-8")
    crate = root / relative
    write(crate / "Cargo.toml", f'''
[package]
name = "{name}"
version.workspace = true
edition.workspace = true
license.workspace = true
rust-version.workspace = true
authors.workspace = true
[package.metadata.openatca]
class = "{class_name}"
[lib]
path = "src/lib.rs"
[lints.rust]
unsafe_code = "deny"
[lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
panic = "deny"
indexing_slicing = "deny"
''')
    write(crate / "src/lib.rs", "#![deny(unsafe_code)]\nmod linux;\n")
    write(crate / "src/linux.rs", "#![allow(unsafe_code)]\nfn os_shell() {}\n")


SHA_NI_LIB = "#![deny(unsafe_code)]\n#[allow(unsafe_code)]\nmod shani;\n"


def add_sha_ni_exception(root, *, workspace_lints=False, unsafe_lint="deny", extra_source=False,
                         lib_source=SHA_NI_LIB,
                         dependencies='oa-sha256 = { path = "../oa-sha256" }'):
    manifest = root / "Cargo.toml"
    manifest.write_text(manifest.read_text(encoding="utf-8").replace(
        'members = ["crates/oa-track"]',
        'members = ["crates/oa-track", "crates/oa-sha256-ni"]'), encoding="utf-8")
    crate = root / "crates/oa-sha256-ni"
    write(root / "crates/oa-sha256/Cargo.toml", '[package]\nname = "oa-sha256"\n')
    lints = ("[lints]\nworkspace = true\n" if workspace_lints else
             f'[lints.rust]\nunsafe_code = "{unsafe_lint}"\n[lints.clippy]\nunwrap_used = "deny"\n'
             'expect_used = "deny"\npanic = "deny"\nindexing_slicing = "deny"\n')
    write(crate / "Cargo.toml", f'''
[package]
name = "oa-sha256-ni"
version.workspace = true
edition.workspace = true
license.workspace = true
rust-version.workspace = true
authors.workspace = true
[package.metadata.openatca]
class = "shell"
[dependencies]
{dependencies}
{lints}''')
    write(crate / "src/lib.rs", lib_source)
    write(crate / "src/shani.rs", "fn rounds() {}\n")
    if extra_source:
        write(crate / "src/other.rs", "fn other() {}\n")


MALLOC_TUNE_LIB = "#![deny(unsafe_code)]\n#[allow(unsafe_code)]\nmod glibc;\n"


def add_malloc_tune_exception(root, *, workspace_lints=False, unsafe_lint="deny", extra_source=False,
                              lib_source=MALLOC_TUNE_LIB, dependencies=""):
    manifest = root / "Cargo.toml"
    manifest.write_text(manifest.read_text(encoding="utf-8").replace(
        'members = ["crates/oa-track"]',
        'members = ["crates/oa-track", "crates/oa-malloc-tune"]'), encoding="utf-8")
    crate = root / "crates/oa-malloc-tune"
    lints = ("[lints]\nworkspace = true\n" if workspace_lints else
             f'[lints.rust]\nunsafe_code = "{unsafe_lint}"\n[lints.clippy]\nunwrap_used = "deny"\n'
             'expect_used = "deny"\npanic = "deny"\nindexing_slicing = "deny"\n')
    write(crate / "Cargo.toml", f'''
[package]
name = "oa-malloc-tune"
version.workspace = true
edition.workspace = true
license.workspace = true
rust-version.workspace = true
authors.workspace = true
[package.metadata.openatca]
class = "shell"
[dependencies]
{dependencies}
{lints}''')
    write(crate / "src/lib.rs", lib_source)
    write(crate / "src/glibc.rs", "fn set() {}\n")
    if extra_source:
        write(crate / "src/other.rs", "fn other() {}\n")


def add_core_ffi_exception(root, *, relative="crates/openatca-core-ffi",
                           name="openatca-core-ffi", unsafe_lint="deny",
                           clippy_lint="deny", workspace_lints=False,
                           class_name="shell"):
    manifest = root / "Cargo.toml"
    manifest.write_text(manifest.read_text(encoding="utf-8").replace(
        'members = ["crates/oa-track"]',
        f'members = ["crates/oa-track", "{relative}"]'), encoding="utf-8")
    crate = root / relative
    write(crate / "Cargo.toml", f'''
[package]
name = "{name}"
version.workspace = true
edition.workspace = true
license.workspace = true
rust-version.workspace = true
authors.workspace = true
[package.metadata.openatca]
class = "{class_name}"
[lib]
crate-type = ["cdylib", "staticlib", "rlib"]
[dependencies]
oa-geo = {{ path = "../oa-geo" }}
oa-ieee = {{ path = "../oa-ieee" }}
oa-math = {{ path = "../oa-math" }}
oa-sha256 = {{ path = "../oa-sha256" }}
oa-csv = {{ path = "../oa-csv" }}
oa-json = {{ path = "../oa-json" }}
oa-xml = {{ path = "../oa-xml" }}
oa-zip = {{ path = "../oa-zip" }}
oa-deflate = {{ path = "../oa-deflate" }}
oa-tar = {{ path = "../oa-tar" }}
oa-asterix = {{ path = "../oa-asterix" }}
oa-grib2 = {{ path = "../oa-grib2" }}
[lints.rust]
unsafe_code = "{unsafe_lint}"
[lints.clippy]
unwrap_used = "{clippy_lint}"
expect_used = "deny"
panic = "deny"
indexing_slicing = "deny"
''')
    if workspace_lints:
        with (crate / "Cargo.toml").open("a", encoding="utf-8") as stream:
            stream.write("\n[lints]\nworkspace = true\n")
    write(crate / "src/lib.rs", "#![deny(unsafe_code)]\nmod ffi;\nmod formats;\nmod text;\n")
    write(crate / "src/ffi.rs", "#![allow(unsafe_code)]\nfn boundary() {}\n")
    write(crate / "src/text.rs", "#![forbid(unsafe_code)]\n")
    write(crate / "src/formats/mod.rs",
          "#![forbid(unsafe_code)]\npub(crate) mod asterix;\npub(crate) mod grib2;\npub(crate) mod zip;\n")
    write(crate / "src/formats/asterix.rs", "#![forbid(unsafe_code)]\n")
    write(crate / "src/formats/grib2.rs", "#![forbid(unsafe_code)]\n")
    write(crate / "src/formats/zip.rs", "#![forbid(unsafe_code)]\n")
    for dep in ("oa-geo", "oa-ieee", "oa-math", "oa-sha256", "oa-csv", "oa-json", "oa-xml", "oa-zip", "oa-deflate", "oa-tar", "oa-asterix", "oa-grib2"):
        write(root / "crates" / dep / "Cargo.toml", f'[package]\nname = "{dep}"\nversion = "0.1.0"\n')


def add_wasm_abi_exception(root, *, relative="tools/oa-demo-wasm",
                           name="oa-demo-wasm", class_name="shell",
                           rust_lint="deny", clippy_lint="deny"):
    manifest = root / "Cargo.toml"
    manifest.write_text(manifest.read_text(encoding="utf-8").replace(
        'members = ["crates/oa-track"]',
        f'members = ["crates/oa-track", "{relative}"]'), encoding="utf-8")
    write(root / relative / "Cargo.toml", f'''
[package]
name = "{name}"
version.workspace = true
edition.workspace = true
license.workspace = true
rust-version.workspace = true
authors.workspace = true
[package.metadata.openatca]
class = "{class_name}"
[lints.rust]
unsafe_code = "{rust_lint}"
[lints.clippy]
unwrap_used = "{clippy_lint}"
expect_used = "{clippy_lint}"
panic = "{clippy_lint}"
indexing_slicing = "{clippy_lint}"
''')


class AllocatorResultTests(unittest.TestCase):
    # REQ: OA-RTE-005
    def test_route_budget_rejects_stale_limit_and_excess_work(self):
        value = result()
        value["route_conversion"]["work_limit"] = 16_384
        self.assertTrue(any("route_conversion.work_limit" in error for error in
                            gate.evaluate_allocator_result(json.dumps(value))))
        value = result()
        value["route_conversion"]["work_used"] = 1_048_577
        self.assertTrue(any("route_conversion.work_used exceeds work_limit" in error for error in
                            gate.evaluate_allocator_result(json.dumps(value))))

    # REQ: OA-TRK-337
    def test_exercised_and_injected_results_pass(self):
        self.assertEqual(gate.evaluate_allocator_result(json.dumps(result())), [])
        self.assertEqual(gate.evaluate_allocator_result(json.dumps(result(True)), True), [])

    def test_normal_mode_cannot_claim_allocation_injection(self):
        value = result()
        value["sua_probe"]["injected"] = True
        self.assertTrue(any("sua_probe.injected must match injection_requested" in error
                            for error in gate.evaluate_allocator_result(json.dumps(value))))

        value = result()
        value["route_conversion"]["injected"] = True
        self.assertTrue(any("route_conversion must contain exactly" in error
                            for error in gate.evaluate_allocator_result(json.dumps(value))))

    def test_injected_mode_needs_alloc_activity_and_matching_status(self):
        value = result(True)
        value["tracker"]["alloc"] = 0
        self.assertTrue(any("tracker.alloc" in e for e in gate.evaluate_allocator_result(json.dumps(value), True)))
        value["tracker"]["alloc"] = 1
        value["status"] = "PASS_M3_EXERCISED"
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value), True))

    def test_missing_empty_wrong_class_and_duplicate_fixtures_fail_closed(self):
        self.assertTrue(gate.evaluate_allocator_result("{}"))
        self.assertTrue(gate.evaluate_allocator_result(""))
        value = result()
        value["fixture_ids"] = []
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))
        value["fixture_ids"] = ["tracker_update_ooo_refusal_capacity_advance_flush"] * 3
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))

    def test_bool_negative_missing_and_zero_coverage_are_not_integers_or_passes(self):
        value = result()
        value["controls"]["realloc"] = True
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))
        value = result()
        value["tracker"].pop("rows")
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))
        value = result()
        value["fusion"]["plots"] = 0
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))

    # REQ: OA-TRK-337
    def test_pending_windows_require_exact_dispositions_for_all_admitted_work(self):
        value = result()
        value["adsb_pending"]["tracker_duplicates"] -= 1
        self.assertTrue(any("adsb_pending.tracker_duplicates" in error
                            for error in gate.evaluate_allocator_result(json.dumps(value))))
        value = result()
        value["plot_pending"]["hard_extra"] = 16_382
        self.assertTrue(any("plot_pending.hard_extra" in error
                            for error in gate.evaluate_allocator_result(json.dumps(value))))

    def test_overflow_partial_json_and_wrong_top_level_fail(self):
        value = result()
        value["overflow"] = True
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(result()) + " trailing"))
        self.assertTrue(gate.evaluate_allocator_result("[]"))
        value = result()
        value["output_log"] = []
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))


class AllocatorLayoutTests(unittest.TestCase):
    # REQ: OA-TRK-337
    def test_standalone_harness_requires_the_strict_runtime_lints(self):
        for lint in ("unwrap_used", "expect_used", "panic", "indexing_slicing"):
            with self.subTest(lint=lint), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                manifest = root / "validation/oa-alloc-check/Cargo.toml"
                manifest.write_text(manifest.read_text().replace(f'{lint} = "deny"',
                                                                f'{lint} = "allow"'))
                self.assertTrue(any("runtime lints" in error
                                    for error in gate.allocation_layout_errors(root)))

    def test_realistic_isolated_layout_is_accepted(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            self.assertEqual(gate.allocation_layout_errors(root), [])

    def test_exact_presentation_exception_is_accepted(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_presentation_exception(root)
            self.assertEqual(gate.allocation_layout_errors(root), [])

    def test_exact_core_ffi_exception_is_accepted(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_core_ffi_exception(root)
            self.assertEqual(gate.allocation_layout_errors(root), [])

    def test_core_ffi_exception_rejects_name_path_and_lint_bypasses(self):
        cases = (
            {"relative": "crates/openatca-core-ffi-copy"},
            {"name": "openatca-core-ffi-copy"},
            {"class_name": "core"},
            {"unsafe_lint": "allow"},
            {"clippy_lint": "allow"},
            {"workspace_lints": True},
        )
        for case in cases:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                add_core_ffi_exception(root, **case)
                self.assertTrue(gate.allocation_layout_errors(root))

    def test_core_ffi_exception_rejects_extra_dependency(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_core_ffi_exception(root)
            manifest = root / "crates/openatca-core-ffi/Cargo.toml"
            manifest.write_text(manifest.read_text(encoding="utf-8") +
                                '\n[dev-dependencies]\nextra = "1"\n', encoding="utf-8")
            self.assertTrue(gate.allocation_layout_errors(root))

    def test_exact_wasm_abi_lint_exception_is_accepted(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_wasm_abi_exception(root)
            self.assertEqual(gate.allocation_layout_errors(root), [])

    def test_wasm_abi_lint_exception_is_exact_and_keeps_unknown_local_exceptions_closed(self):
        cases = (
            {"relative": "tools/oa-demo-wasm-copy", "name": "oa-demo-wasm"},
            {"relative": "tools/oa-demo-wasm", "name": "oa-demo-wasm-copy"},
            {"relative": "tools/oa-demo-wasm", "class_name": "core"},
            {"relative": "tools/oa-demo-wasm", "rust_lint": "warn"},
            {"relative": "tools/oa-demo-wasm", "clippy_lint": "allow"},
        )
        for case in cases:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                add_wasm_abi_exception(root, **case)
                self.assertTrue(gate.allocation_layout_errors(root))

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_wasm_abi_exception(root, relative="tools/unreviewed-shell", name="unreviewed-shell")
            self.assertTrue(any("must inherit workspace lints" in error
                                for error in gate.allocation_layout_errors(root)))

    def test_sha_ni_exception_is_exact(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_sha_ni_exception(root)
            self.assertEqual(gate.allocation_layout_errors(root), [])
        cases = (
            {"workspace_lints": True},
            {"unsafe_lint": "warn"},
            {"extra_source": True},
            {"dependencies": 'oa-extra = { path = "../oa-extra" }'},
            # Planted violations: an unsafe block in lib.rs, a second allow, the allow on the wrong
            # item, and no allow at all.
            {"lib_source": SHA_NI_LIB + "fn f() { unsafe { } }\n"},
            {"lib_source": SHA_NI_LIB + "#[allow(unsafe_code)]\nmod other;\n"},
            {"lib_source": "#![deny(unsafe_code)]\n#[allow(unsafe_code)]\nmod other;\nmod shani;\n"},
            {"lib_source": "#![deny(unsafe_code)]\nmod shani;\n"},
        )
        for case in cases:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                add_sha_ni_exception(root, **case)
                self.assertTrue(gate.allocation_layout_errors(root))

    def test_malloc_tune_exception_is_exact(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_malloc_tune_exception(root)
            self.assertEqual(gate.allocation_layout_errors(root), [])
        cases = (
            {"workspace_lints": True},
            {"unsafe_lint": "warn"},
            {"extra_source": True},
            {"dependencies": 'oa-extra = { path = "../oa-extra" }'},
            {"lib_source": MALLOC_TUNE_LIB + "fn f() { unsafe { } }\n"},
            {"lib_source": MALLOC_TUNE_LIB + "#[allow(unsafe_code)]\nmod other;\n"},
            {"lib_source": "#![deny(unsafe_code)]\nmod glibc;\n"},
        )
        for case in cases:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                add_malloc_tune_exception(root, **case)
                self.assertTrue(gate.allocation_layout_errors(root))

    def test_core_ffi_exception_rejects_unreviewed_dependency_and_wrong_parser_path(self):
        mutations = (
            lambda manifest: manifest.write_text(
                manifest.read_text(encoding="utf-8") + '\n[dependencies.oa-extra]\npath = "../oa-extra"\n',
                encoding="utf-8"),
            lambda manifest: manifest.write_text(
                manifest.read_text(encoding="utf-8").replace(
                    'oa-json = { path = "../oa-json" }',
                    'oa-json = { path = "../oa-wrong" }'),
                encoding="utf-8"),
        )
        for mutate in mutations:
            with self.subTest(mutate=mutate), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                add_core_ffi_exception(root)
                mutate(root / "crates/openatca-core-ffi/Cargo.toml")
                self.assertTrue(gate.allocation_layout_errors(root))

    def test_core_ffi_grib2_adapter_and_module_set_are_exact(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_core_ffi_exception(root)
            write(root / "crates/openatca-core-ffi/src/formats/grib2.rs",
                  "#![forbid(unsafe_code)]\nfn adapter() { unsafe {} }\n")
            self.assertTrue(any("formats/grib2.rs must contain no unsafe, allocator, or ABI declarations" in error
                                for error in gate.allocation_layout_errors(root)))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_core_ffi_exception(root)
            write(root / "crates/openatca-core-ffi/src/formats/mod.rs",
                  "#![forbid(unsafe_code)]\npub(crate) mod asterix;\npub(crate) mod grib2;\npub(crate) mod zip;\npub(crate) mod unreviewed;\n")
            self.assertTrue(any("must declare exactly the reviewed ASTERIX, GRIB2, and ZIP adapters" in error
                                for error in gate.allocation_layout_errors(root)))

    def test_core_ffi_exception_rejects_unreviewed_crate_type_and_source(self):
        mutations = (
            lambda crate: (crate / "Cargo.toml").write_text(
                (crate / "Cargo.toml").read_text(encoding="utf-8").replace(
                    '"rlib"]', '"rlib", "dylib"]'), encoding="utf-8"),
            lambda crate: write(crate / "src/unreviewed.rs", "pub fn extra() {}\n"),
            lambda crate: (crate / "src/text.rs").unlink(),
        )
        for mutate in mutations:
            with self.subTest(mutate=mutate), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                add_core_ffi_exception(root)
                mutate(root / "crates/openatca-core-ffi")
                self.assertTrue(gate.allocation_layout_errors(root))

    def test_presentation_exception_rejects_sibling_path_name_and_class_spoofs(self):
        cases = (
            {"relative": "crates/oa-display-present-copy", "name": "oa-display-present"},
            {"relative": "crates/oa-display-present", "name": "oa-display-present-copy"},
            {"relative": "crates/oa-display-present", "name": "oa-display-present", "class_name": "core"},
        )
        for case in cases:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                add_presentation_exception(root, **case)
                self.assertTrue(gate.allocation_layout_errors(root))

    def test_presentation_exception_rejects_unsafe_escape_sources_and_include(self):
        mutations = (
            lambda crate: (crate / "src/lib.rs").write_text(
                (crate / "src/lib.rs").read_text(encoding="utf-8") + "unsafe fn escaped() {}\n", encoding="utf-8"),
            lambda crate: write(crate / "src/extra.rs", "unsafe fn escaped() {}\n"),
            lambda crate: (crate / "src/lib.rs").write_text(
                (crate / "src/lib.rs").read_text(encoding="utf-8") + 'include!("../../outside.rs");\n', encoding="utf-8"),
        )
        for mutate in mutations:
            with self.subTest(mutate=mutate), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                layout_tree(root)
                add_presentation_exception(root)
                mutate(root / "crates/oa-display-present")
                self.assertTrue(gate.allocation_layout_errors(root))

    def test_presentation_exception_rejects_softened_runtime_lint(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_presentation_exception(root)
            manifest = root / "crates/oa-display-present/Cargo.toml"
            manifest.write_text(manifest.read_text(encoding="utf-8").replace(
                'indexing_slicing = "deny"', 'indexing_slicing = "allow"'), encoding="utf-8")
            self.assertTrue(any("four strict workspace Clippy" in error
                                for error in gate.allocation_layout_errors(root)))

    def test_product_source_cannot_name_global_allocator(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            add_presentation_exception(root)
            write(root / "crates/oa-track/src/allocator.rs", "use std::alloc::GlobalAlloc;\n")
            self.assertTrue(any("GlobalAlloc" in error for error in gate.allocation_layout_errors(root)))

    def test_product_global_allocator_attribute_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            write(root / "crates/oa-track/src/allocator.rs", "#[global_allocator]\nstatic A: System = System;\n")
            self.assertTrue(any("GlobalAlloc" in error for error in gate.allocation_layout_errors(root)))

    # REQ: OA-TRK-337
    def test_route_ledger_requires_source_symbols_and_exact_runtime_route_set(self):
        self.assertEqual(set(gate.ROUTE_SYMBOLS), set(gate.ROUTE_LEDGER))
        value = result()
        value["route_ids"] = value["route_ids"][:-1]
        self.assertTrue(any("route_ids" in error for error in
                            gate.evaluate_allocator_result(json.dumps(value))))
        value = result()
        value["tracker"]["recovery_applied"] = 0
        self.assertTrue(any("tracker.recovery_applied" in error for error in
                            gate.evaluate_allocator_result(json.dumps(value))))
        value = result()
        value["default_capacity"]["confirmed"] = 4095
        self.assertTrue(any("default_capacity.confirmed" in error for error in
                            gate.evaluate_allocator_result(json.dumps(value))))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            symbols_by_file = {}
            for route_id, (relative, _) in gate.ROUTE_LEDGER.items():
                symbols_by_file.setdefault(relative, set()).add(gate.ROUTE_SYMBOLS[route_id])
            for relative, symbols in symbols_by_file.items():
                write(root / relative, " ".join(f"fn {symbol}() {{}}" for symbol in sorted(symbols)))
            tracker_core = root / "crates/oa-track-core/src/tracker.rs"
            tracker_calls = [f"t.{name}.capacity()" for name in gate.TRACKER_VECTOR_FIELDS]
            log_calls = [f"t.log.{name}.capacity()" for name in gate.TRACK_LOG_VECTOR_FIELDS]
            probe_calls = ", ".join(tracker_calls + log_calls)
            tracker_fields = "\n".join(f"    {name}: Vec<u8>," for name in gate.TRACKER_VECTOR_FIELDS)
            log_fields = "\n".join(f"    pub {name}: Vec<u8>," for name in gate.TRACK_LOG_VECTOR_FIELDS)
            tracker_core.write_text(
                tracker_core.read_text(encoding="utf-8")
                + f"\npub struct Tracker {{\n{tracker_fields}\n    log: TrackLog,\n}}\n"
                + f"#[cfg(test)] fn tracker_buffer_capacities(t: &Tracker) -> [usize; 37] {{\n    [{probe_calls}]\n}}\n"
                + "// REQ: OA-TRK-017\n#[test] fn all_tracker_buffer_capacities_stay_fixed_through_bounded_updates_and_flush() { let before = tracker_buffer_capacities(&t); tracker_advance(); tracker_flush(); capacity_refused(); assert_eq!(before, tracker_buffer_capacities(&t)); }\n// REQ: OA-TRK-355\n",
                encoding="utf-8",
            )
            types_source = root / "crates/oa-track-core/src/types.rs"
            types_source.write_text(
                types_source.read_text(encoding="utf-8")
                + f"\npub struct TrackLog {{\n{log_fields}\n}}\n",
                encoding="utf-8",
            )
            self.assertEqual(gate.allocation_route_ledger_errors(root), [])
            inventory_missing = tracker_core.read_text(encoding="utf-8").replace(
                "pub struct Tracker {", "pub struct Tracker {\n    unprobed: Vec<u8>,", 1
            )
            tracker_core.write_text(inventory_missing, encoding="utf-8")
            inventory_errors = gate.allocation_route_ledger_errors(root)
            self.assertTrue(any("every Tracker Vec field" in error for error in inventory_errors))
            tracker = root / "crates/oa-track-core/src/tracker.rs"
            tracker.write_text("fn tracker_predict() {}", encoding="utf-8")
            fusion = root / "crates/oa-track/src/shell/fusion.rs"
            fusion.write_text(fusion.read_text(encoding="utf-8") + " fn tracker_update() {}", encoding="utf-8")
            errors = gate.allocation_route_ledger_errors(root)
            self.assertTrue(any("tracker_update" in error for error in errors))

    def test_workspace_leak_and_harness_dependency_are_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            manifest = root / "Cargo.toml"
            manifest.write_text(manifest.read_text().replace('"crates/oa-track"', '"crates/oa-track", "validation/*"'), encoding="utf-8")
            self.assertTrue(any("workspace member" in e for e in gate.allocation_layout_errors(root)))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            write(root / "crates/oa-track/Cargo.toml", '''
[package]
name = "oa-track"
version = "0.1.0"
[lints]
workspace = true
[target.'cfg(unix)'.dependencies]
probe = { path = "../../validation/oa-alloc-check" }
''')
            self.assertTrue(any("points back" in e for e in gate.allocation_layout_errors(root)))

    def test_aliased_harness_dependency_and_outside_path_are_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            manifest = root / "validation/oa-alloc-check/Cargo.toml"
            manifest.write_text(manifest.read_text().replace('oa-track = {', 'track-alias = {'), encoding="utf-8")
            self.assertTrue(any("only its declared local crate" in e for e in gate.allocation_layout_errors(root)))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            external = root.parent / (root.name + "-external")
            # The oracle must identify an escape from the path spelling before it attempts to read it.
            manifest = root / "validation/oa-alloc-check/Cargo.toml"
            manifest.write_text(manifest.read_text().replace("../../crates/oa-track", "../../../" + external.name), encoding="utf-8")
            with patch.object(gate, "_read_toml", wraps=gate._read_toml) as reader:
                self.assertTrue(gate.allocation_layout_errors(root))
                self.assertTrue(all(Path(call.args[0]).resolve().is_relative_to(root.resolve())
                                    for call in reader.call_args_list))

    def test_product_alias_cannot_depend_on_harness(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            manifest = root / "crates/oa-track/Cargo.toml"
            manifest.write_text(manifest.read_text() + '\n[dependencies]\ninnocuous = { package = "oa-alloc-check", path = "../../validation/oa-alloc-check" }\n')
            self.assertTrue(any("allocator harness" in e for e in gate.allocation_layout_errors(root)))

    def test_hashed_raw_strings_cannot_hide_a_local_unsafe_allowance(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            main = root / "validation/oa-alloc-check/src/main.rs"
            main.write_text(
                '#![deny(unsafe_code)]\nmod allocator;\nfn main() {\n'
                'let _ = r#"""#;\n'
                '#[allow(unsafe_code)] unsafe fn marker() { unsafe { std::ptr::read_volatile(&0u8); } }\n'
                '#[allow(unsafe_code)] fn call() { unsafe { marker(); } }\n'
                'let _ = "close"; call();\n}\n')
            self.assertTrue(any("main.rs" in e for e in gate.allocation_layout_errors(root)))

    def test_raw_literal_contents_are_opaque_and_unterminated_literals_fail(self):
        for prefix in ("r", "br", "cr"):
            for hashes in ("", "#", "###"):
                text = f'{prefix}{hashes}"unsafe #[allow(unsafe_code)]"{hashes};'
                self.assertNotIn("unsafe", gate._rust_tokens(text))
        with self.assertRaises(ValueError):
            gate._rust_tokens('r##"never closed')

    def test_safe_pending_fixture_module_is_allowed_but_unsafe_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            helper = root / "validation/oa-alloc-check/src/pending_windows.rs"
            helper.write_text("#![forbid(unsafe_code)]\nfn fixture() {}\n")
            self.assertEqual(gate.allocation_layout_errors(root), [])
            helper.write_text("#![allow(unsafe_code)]\nunsafe fn fixture() {}\n")
            self.assertTrue(any("pending_windows.rs" in e for e in gate.allocation_layout_errors(root)))

    def test_nam_window_module_is_allowed_when_safe_and_rejected_when_unsafe(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            helper = root / "validation/oa-alloc-check/src/nam_window.rs"
            helper.write_text("#![forbid(unsafe_code)]\nfn fixture() {}\n")
            self.assertEqual(gate.allocation_layout_errors(root), [])
            helper.write_text("#![allow(unsafe_code)]\nunsafe fn fixture() {}\n")
            self.assertTrue(any("nam_window.rs" in e for e in gate.allocation_layout_errors(root)))

    def test_nam_session_evidence_must_be_exact(self):
        value = result()
        value["nam_session"]["peak_pending"] = 127
        self.assertTrue(any("nam_session.peak_pending" in e for e in
                            gate.evaluate_allocator_result(json.dumps(value))))
        value = result()
        value["nam_session"]["final_inactive"] = False
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))

    def test_display_window_module_is_allowed_when_safe_and_rejected_when_unsafe(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            helper = root / "validation/oa-alloc-check/src/display_window.rs"
            helper.write_text("#![forbid(unsafe_code)]\nfn fixture() {}\n")
            self.assertEqual(gate.allocation_layout_errors(root), [])
            helper.write_text("#![allow(unsafe_code)]\nunsafe fn fixture() {}\n")
            self.assertTrue(any("display_window.rs" in e for e in gate.allocation_layout_errors(root)))

    def test_display_frame_evidence_must_be_exact_and_exercised(self):
        value = result()
        value["display_frame"]["malformed"] = 0
        self.assertTrue(any("display_frame.malformed" in e for e in
                            gate.evaluate_allocator_result(json.dumps(value))))
        value = result()
        value["display_frame"]["scene_items"] = 0
        self.assertTrue(any("display_frame.scene_items" in e for e in
                            gate.evaluate_allocator_result(json.dumps(value))))
        value = result()
        value["display_frame"]["alloc"] = 1
        self.assertTrue(gate.evaluate_allocator_result(json.dumps(value)))
        value = result()
        value["display_frame"]["interaction_presented"] = 0
        self.assertTrue(any("display_frame.interaction_presented" in error
                            for error in gate.evaluate_allocator_result(json.dumps(value))))

    def test_repository_allocator_layout_is_valid(self):
        self.assertEqual(gate.allocation_layout_errors(Path(__file__).resolve().parents[1]), [])

    def test_guard_allows_allocator_unsafe_and_rejects_duplicate_attribute(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            layout_tree(root)
            write(root / "validation/oa-alloc-check/src/main.rs", '#![deny(unsafe_code)]\nfn main() { let _s = "unsafe { harmless }"; }\n')
            write(root / "validation/oa-alloc-check/src/allocator.rs", '#![allow(unsafe_code)]\n#[global_allocator]\nstatic A: System = System;\nunsafe impl GlobalAlloc for A { unsafe fn alloc(&self) { unsafe { work(); } } }\n')
            self.assertEqual(gate.allocation_layout_errors(root), [])
            write(root / "validation/oa-alloc-check/src/allocator.rs", '#![allow(unsafe_code)]\n#[global_allocator]\n#[global_allocator]\nstatic A: System = System;\nunsafe impl GlobalAlloc for A {}\n')
            self.assertTrue(any("exactly one global allocator" in e for e in gate.allocation_layout_errors(root)))




class SafetyWindowTests(unittest.TestCase):
    def test_safety_evidence_must_be_exact_and_exercised(self):
        self.assertEqual(gate.evaluate_allocator_result(json.dumps(result())), [])
        for name, bad in (("suppressed_overflow", 2), ("suppressed_logged", 4095),
                          ("error_builds", 0), ("state_future_refused", 0), ("created", 0)):
            value = result()
            value["safety"][name] = bad
            self.assertTrue(any(f"safety.{name}" in e for e in
                                gate.evaluate_allocator_result(json.dumps(value))), name)
        value = result()
        value["safety"]["alloc"] = 1
        self.assertTrue(any("normal safety.alloc" in e for e in
                            gate.evaluate_allocator_result(json.dumps(value))))
        value = result(injected=True)
        value["safety"]["alloc"] = 0
        self.assertTrue(any("injected safety.alloc" in e for e in
                            gate.evaluate_allocator_result(json.dumps(value), expect_injected=True)))


if __name__ == "__main__":
    unittest.main()
