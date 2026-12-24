//! The append of one row to the association-forensics sidecar, every column or none. Shell (B1).

use super::{AssocForensics, ForensicRow};

/// Appends `row`; false when the record is full or a column would grow.
pub(super) fn forensic_log_push(
    l: &mut AssocForensics,
    row: ForensicRow,
    physical_sensor_id: u16,
) -> bool {
    let n = l.t_ns.len();
    if n >= l.max_rows
        || l.ordinal.len() != n
        || l.plot_range_m.len() != n
        || l.plot_az_deg.len() != n
        || l.plot_alt_ft.len() != n
        || l.plot_addr.len() != n
        || l.label.len() != n
        || l.plot_mode_a.len() != n
        || l.radar.len() != n
        || l.physical_sensor_id.len() != n
        || l.action.len() != n
        || l.selected_key.len() != n
        || l.selected_cost.len() != n
        || l.alternate_key.len() != n
        || l.alternate_cost.len() != n
        || l.ambiguous.len() != n
        || l.hold_run.len() != n
        || l.held.len() != n
        || l.forced.len() != n
        || l.component_size.len() != n
        || l.solver_path.len() != n
        || l.exclusion_regret.len() != n
        || l.regret_status.len() != n
        || l.incomplete.len() != n
        || l.capped.len() != n
        || l.t_ns.capacity() < l.max_rows
        || l.ordinal.capacity() < l.max_rows
        || l.plot_range_m.capacity() < l.max_rows
        || l.plot_az_deg.capacity() < l.max_rows
        || l.plot_alt_ft.capacity() < l.max_rows
        || l.plot_addr.capacity() < l.max_rows
        || l.label.capacity() < l.max_rows
        || l.plot_mode_a.capacity() < l.max_rows
        || l.radar.capacity() < l.max_rows
        || l.physical_sensor_id.capacity() < l.max_rows
        || l.action.capacity() < l.max_rows
        || l.selected_key.capacity() < l.max_rows
        || l.selected_cost.capacity() < l.max_rows
        || l.alternate_key.capacity() < l.max_rows
        || l.alternate_cost.capacity() < l.max_rows
        || l.ambiguous.capacity() < l.max_rows
        || l.hold_run.capacity() < l.max_rows
        || l.held.capacity() < l.max_rows
        || l.forced.capacity() < l.max_rows
        || l.component_size.capacity() < l.max_rows
        || l.solver_path.capacity() < l.max_rows
        || l.exclusion_regret.capacity() < l.max_rows
        || l.regret_status.capacity() < l.max_rows
        || l.incomplete.capacity() < l.max_rows
        || l.capped.capacity() < l.max_rows
    {
        return false;
    }
    l.t_ns.push(row.t_ns);
    l.ordinal.push(row.ordinal);
    l.plot_range_m.push(row.range_m);
    l.plot_az_deg.push(row.az_deg);
    l.plot_alt_ft.push(row.alt_ft);
    l.plot_addr.push(row.plot_addr);
    l.label.push(row.label);
    l.plot_mode_a.push(row.mode_a);
    l.radar.push(row.radar);
    l.physical_sensor_id.push(physical_sensor_id);
    l.action.push(row.action);
    l.selected_key.push(row.selected_key);
    l.selected_cost.push(row.selected_cost);
    l.alternate_key.push(row.alternate_key);
    l.alternate_cost.push(row.alternate_cost);
    l.ambiguous.push(row.ambiguous);
    l.hold_run.push(row.hold_run);
    l.held.push(row.held);
    l.forced.push(row.forced);
    l.component_size.push(row.component_size);
    l.solver_path.push(row.solver_path);
    l.exclusion_regret.push(row.exclusion_regret);
    l.regret_status.push(row.regret_status);
    l.incomplete.push(row.incomplete);
    l.capped.push(row.capped);
    true
}
