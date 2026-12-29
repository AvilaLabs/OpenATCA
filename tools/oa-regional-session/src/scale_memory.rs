//! The per-structure memory report of the scale tool (performance track, Phase 1). Shell (B1, B3,
//! B7).
//!
//! After every frame the sampler reads each structure's reserved capacity and its use now: element
//! sizes come from `size_of`, capacities from the buffers themselves, lengths from the buffers (the
//! per-track tracker columns count the slots ever used, which never fall). The report keeps the
//! largest use seen at a frame's end. Reading is read only; nothing here enters a frame, a hash or
//! a decision, and a run without the sampler computes the same frames (a test pins that).
//!
//! What it cannot see is named in each row's note and in the report's trailer, never estimated:
//! buffers private to another crate with no accessor, hash and tree maps (their spare capacity and
//! node overhead are not exposed), and temporaries a step builds and drops inside itself.

use crate::runtime::{RegionalFrame, RegionalRuntime};
use crate::scale_heap::Span;
use crate::scale_resident::{status_kib, Pagemap};
use oa_airspace::core::model::{BitSet, Model};

/// Where a structure lives: inside the runtime (the step copies all of it) or in the frame a step
/// returns.
pub const RUNTIME: &str = "runtime";
pub const FRAME: &str = "frame";

/// One structure, or one group of the parallel columns of a structure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemRow {
    pub holder: &'static str,
    pub name: String,
    /// Buffers in the group.
    pub columns: usize,
    /// Bytes of one element: the sum over the group's buffers of `size_of` the element.
    pub elem_bytes: usize,
    /// The capacity every buffer of the group reserved, `None` when they differ.
    pub capacity: Option<usize>,
    /// Sum over the buffers of capacity times element size.
    pub reserved_bytes: u64,
    /// Sum over the buffers of elements in use times element size, at the last sample.
    pub used_bytes: u64,
    /// The largest `used_bytes` of any sample.
    pub peak_used_bytes: u64,
    /// Sum over the buffers of length times element size (what a clone copies), largest of any
    /// sample.
    pub len_bytes: u64,
    /// Resident bytes of the group's buffers at the peak frame (the sampled frame with the
    /// largest `VmRSS`), page granular, from `/proc/self/pagemap`.
    pub resident_bytes: u64,
    /// What the row does not show; empty when the row is exact.
    pub note: &'static str,
}

/// One buffer's element size, capacity, use, length and resident bytes.
#[derive(Clone, Copy, Debug)]
pub struct Buf {
    pub elem_bytes: usize,
    pub capacity: usize,
    pub used: usize,
    pub len: usize,
    pub resident: u64,
}

/// The rows of one sample.
#[derive(Default)]
pub struct Rows {
    rows: Vec<MemRow>,
    pages: Pagemap,
    /// Every buffer read, by address, for the attribution of the mappings (`--heap`).
    spans: Vec<Span>,
    /// List each value buffer of a map by address too (`--heap`); the per-frame report only sums
    /// them, because a map can hold a hundred thousand.
    deep: bool,
}

impl Rows {
    /// The rows read so far.
    pub fn rows(&self) -> &[MemRow] {
        &self.rows
    }

    /// The buffers read so far, by address.
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// Lists a buffer at `addr` of `bytes` reserved, `resident` of them present.
    fn span(&mut self, name: &str, addr: usize, bytes: u64, resident: u64) {
        if bytes > 0 {
            self.spans.push(Span {
                name: name.to_string(),
                addr,
                bytes,
                resident,
            });
        }
    }

    /// A buffer seen as a slice whose vector reserved `reserved` elements (a target set column:
    /// reserved for its capacity, filled as targets arrive).
    pub fn reserved_slice<T>(
        &mut self,
        holder: &'static str,
        name: &str,
        v: &[T],
        reserved: usize,
    ) {
        let elem_bytes = core::mem::size_of::<T>();
        let bytes = reserved.saturating_mul(elem_bytes);
        let resident = self.pages.resident_bytes(v.as_ptr() as usize, bytes);
        self.span(name, v.as_ptr() as usize, bytes as u64, resident);
        let buf = Buf {
            elem_bytes,
            capacity: reserved,
            used: v.len(),
            len: v.len(),
            resident,
        };
        self.add(holder, name, buf);
    }

    /// A hash map whose values are vectors: its table (see [`Rows::hash_table`]) and the value
    /// buffers, summed in the row `name (values)`; with `deep`, each buffer is listed by address.
    pub fn map_vecs<K, V, S>(
        &mut self,
        holder: &'static str,
        name: &str,
        map: &std::collections::HashMap<K, Vec<V>, S>,
    ) {
        self.hash_map(holder, &format!("{name} (table)"), map);
        let values = format!("{name} (values)");
        let size = core::mem::size_of::<V>();
        let (mut reserved, mut len) = (0usize, 0usize);
        for v in map.values() {
            reserved = reserved.saturating_add(v.capacity().saturating_mul(size));
            len = len.saturating_add(v.len().saturating_mul(size));
            if self.deep {
                let bytes = v.capacity().saturating_mul(size);
                let resident = self.pages.resident_bytes(v.as_ptr() as usize, bytes);
                self.span(&values, v.as_ptr() as usize, bytes as u64, resident);
            }
        }
        let buf = Buf {
            elem_bytes: 1,
            capacity: reserved,
            used: len,
            len,
            resident: 0,
        };
        self.add(holder, &values, buf);
        self.note(
            holder,
            &values,
            "summed over the values; resident bytes not read",
        );
    }

    /// A hash map's table (see [`Rows::hash_table`]); with `deep`, its address is taken from the
    /// lowest entry, which lies within a few entries of the start of the allocation.
    pub fn hash_map<K, V, S>(
        &mut self,
        holder: &'static str,
        name: &str,
        map: &std::collections::HashMap<K, V, S>,
    ) {
        let first = self.deep.then(|| {
            map.iter()
                .map(|(k, v)| (k as *const K as usize).min(v as *const V as usize))
                .min()
        });
        self.hash_table::<K, V>(holder, name, map.capacity(), map.len(), first.flatten());
    }

    /// A hash set's table (see [`Rows::hash_map`]).
    pub fn hash_set<K, S>(
        &mut self,
        holder: &'static str,
        name: &str,
        set: &std::collections::HashSet<K, S>,
    ) {
        let first = self
            .deep
            .then(|| set.iter().map(|k| k as *const K as usize).min());
        self.hash_table::<K, ()>(holder, name, set.capacity(), set.len(), first.flatten());
    }

    /// A hash table's reservation, an estimate: the table allocates a power-of-two number of
    /// buckets holding `capacity` at 7/8 load (below 8 buckets, one fewer), each the entry and one
    /// control byte, plus a group of control bytes. `first` is the address of its lowest entry
    /// when known (the table starts within a few entries below it); with it the table is listed
    /// by address and its resident bytes read, else neither.
    pub fn hash_table<K, V>(
        &mut self,
        holder: &'static str,
        name: &str,
        capacity: usize,
        len: usize,
        first: Option<usize>,
    ) {
        let entry = core::mem::size_of::<(K, V)>() + 1;
        let buckets = match capacity {
            0 => 0,
            1..=3 => 4,
            4..=7 => 8,
            c => (c.saturating_mul(8) / 7).next_power_of_two(),
        };
        let bytes = buckets.saturating_mul(entry);
        let resident = match first {
            Some(addr) => {
                let r = self.pages.resident_bytes(addr, bytes);
                self.span(name, addr, bytes as u64, r);
                r
            }
            None => 0,
        };
        let buf = Buf {
            elem_bytes: entry,
            capacity: buckets,
            used: len,
            len,
            resident,
        };
        self.add(holder, name, buf);
        self.note(
            holder,
            name,
            "hash table: estimate from capacity, buckets and entry size; the start is taken from the lowest entry",
        );
    }

    /// Adds one buffer to the group `name` of `holder`.
    pub fn add(&mut self, holder: &'static str, name: &str, b: Buf) {
        let reserved = (b.capacity as u64).saturating_mul(b.elem_bytes as u64);
        let in_use = (b.used as u64).saturating_mul(b.elem_bytes as u64);
        let len = (b.len as u64).saturating_mul(b.elem_bytes as u64);
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|r| r.holder == holder && r.name == name)
        {
            row.columns += 1;
            row.elem_bytes += b.elem_bytes;
            if row.capacity != Some(b.capacity) {
                row.capacity = None;
            }
            row.reserved_bytes += reserved;
            row.used_bytes += in_use;
            row.peak_used_bytes = row.used_bytes;
            row.len_bytes += len;
            row.resident_bytes += b.resident;
            return;
        }
        self.rows.push(MemRow {
            holder,
            name: name.to_string(),
            columns: 1,
            elem_bytes: b.elem_bytes,
            capacity: Some(b.capacity),
            reserved_bytes: reserved,
            used_bytes: in_use,
            peak_used_bytes: in_use,
            len_bytes: len,
            resident_bytes: b.resident,
            note: "",
        });
    }

    /// A vector with `used` of its elements in use.
    pub fn col<T>(&mut self, holder: &'static str, name: &str, v: &Vec<T>, used: usize) {
        let elem_bytes = core::mem::size_of::<T>();
        let reserved = v.capacity().saturating_mul(elem_bytes);
        let resident = self.pages.resident_bytes(v.as_ptr() as usize, reserved);
        self.span(name, v.as_ptr() as usize, reserved as u64, resident);
        self.add(
            holder,
            name,
            Buf {
                elem_bytes,
                capacity: v.capacity(),
                used,
                len: v.len(),
                resident,
            },
        );
    }

    /// A vector whose length is its use.
    pub fn vec<T>(&mut self, holder: &'static str, name: &str, v: &Vec<T>) {
        self.col(holder, name, v, v.len());
    }

    /// Raises the use of a one-buffer row to `count` elements when it is larger than the length
    /// the buffer showed: for a log the step drains into its frame before it returns, whose
    /// frame copy has the length the log had.
    pub fn raise(&mut self, holder: &'static str, name: &str, count: usize) {
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|r| r.holder == holder && r.name == name && r.columns == 1)
        {
            let bytes = (count as u64).saturating_mul(row.elem_bytes as u64);
            row.used_bytes = row.used_bytes.max(bytes);
            row.peak_used_bytes = row.used_bytes;
        }
    }

    /// A structure held inline or boxed, all reserved and all used.
    pub fn fixed<T>(&mut self, holder: &'static str, name: &str, value: &T) {
        let elem_bytes = core::mem::size_of::<T>();
        let resident = self
            .pages
            .resident_bytes(core::ptr::from_ref(value) as usize, elem_bytes);
        self.span(
            name,
            core::ptr::from_ref(value) as usize,
            elem_bytes as u64,
            resident,
        );
        self.add(
            holder,
            name,
            Buf {
                elem_bytes,
                capacity: 1,
                used: 1,
                len: 1,
                resident,
            },
        );
    }

    /// Sets the note of a row.
    pub fn note(&mut self, holder: &'static str, name: &str, note: &'static str) {
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|r| r.holder == holder && r.name == name)
        {
            row.note = note;
        }
    }

    /// A structure whose spare capacity is not visible: the bytes counted are those of its
    /// elements, a lower bound, and the row says so. Its resident bytes are not read.
    pub fn lower_bound(
        &mut self,
        holder: &'static str,
        name: &str,
        elem_bytes: usize,
        len: usize,
        note: &'static str,
    ) {
        let buf = Buf {
            elem_bytes,
            capacity: len,
            used: len,
            len,
            resident: 0,
        };
        self.add(holder, name, buf);
        self.note(holder, name, note);
    }

    /// A string's buffer. Its resident bytes are read only from one page up: a smaller string
    /// shares its page with others.
    pub fn string(&mut self, holder: &'static str, name: &str, s: &String) {
        let resident = if s.capacity() >= crate::scale_resident::PAGE_BYTES {
            self.pages.resident_bytes(s.as_ptr() as usize, s.capacity())
        } else {
            0
        };
        self.span(name, s.as_ptr() as usize, s.capacity() as u64, resident);
        let buf = Buf {
            elem_bytes: 1,
            capacity: s.capacity(),
            used: s.len(),
            len: s.len(),
            resident,
        };
        self.add(holder, name, buf);
    }

    /// Bytes counted by walking buffers elsewhere (the airspace model): not read for residence.
    pub fn counted(&mut self, holder: &'static str, name: &str, b: Bytes) {
        let buf = Buf {
            elem_bytes: 1,
            capacity: usize::try_from(b.reserved).unwrap_or(usize::MAX),
            used: usize::try_from(b.used).unwrap_or(usize::MAX),
            len: usize::try_from(b.used).unwrap_or(usize::MAX),
            resident: 0,
        };
        self.add(holder, name, buf);
        self.note(holder, name, "resident bytes not read");
    }
}

/// Reserved and used bytes of a set of buffers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bytes {
    pub reserved: u64,
    pub used: u64,
}

thread_local! {
    /// While a model's tables are walked for their addresses: the buffers met, `(address,
    /// reserved bytes)`. `None` otherwise, so the plain walk costs nothing.
    static MODEL_SINK: core::cell::RefCell<Option<Vec<(usize, u64)>>> =
        const { core::cell::RefCell::new(None) };
}

fn sink_push(addr: usize, bytes: u64) {
    MODEL_SINK.with(|s| {
        if let Some(list) = s.borrow_mut().as_mut() {
            if bytes > 0 {
                list.push((addr, bytes));
            }
        }
    });
}

impl Bytes {
    fn vec<T>(&mut self, v: &Vec<T>) {
        let size = core::mem::size_of::<T>() as u64;
        sink_push(v.as_ptr() as usize, (v.capacity() as u64) * size);
        self.reserved += (v.capacity() as u64) * size;
        self.used += (v.len() as u64) * size;
    }

    fn bits(&mut self, b: &BitSet) {
        self.vec(&b.words);
    }

    fn string(&mut self, s: &String) {
        sink_push(s.as_ptr() as usize, s.capacity() as u64);
        self.reserved += s.capacity() as u64;
        self.used += s.len() as u64;
    }
}

/// Adds every buffer of one table of the model. The pattern lists every field of the table, so a
/// field added to it without a line here stops the build.
macro_rules! table {
    ($out:expr, $name:literal, $value:expr, $ty:path {
        vecs: [$($v:ident),* $(,)?],
        bits: [$($b:ident),* $(,)?],
        other: [$($o:ident),* $(,)?] $(,)?
    }) => {{
        let $ty { $($v,)* $($b,)* $($o,)* } = $value;
        let mut bytes = Bytes::default();
        $( bytes.vec($v); )*
        $( bytes.bits($b); )*
        $( let _ = $o; )*
        $out.push(($name, bytes));
    }};
}

/// The airspace model's size by walking every vector it holds, table by table.
pub fn model_tables(model: &Model) -> Vec<(&'static str, Bytes)> {
    use oa_airspace::core::model as m;
    let mut out: Vec<(&'static str, Bytes)> = Vec::new();
    let Model {
        meta,
        strings,
        points,
        vertices,
        boundaries,
        segments,
        airways,
        airway_legs,
        procs,
        routes,
        legs,
        preferred_route_state,
        preferred_routes,
        preferred_route_segments,
        mora,
        unresolved,
        disagreements,
        cycle_override,
        terminal,
    } = model;
    let mut small = Bytes::default();
    let m::Meta {
        nasr_effective,
        cifp_cycle,
        artcc,
        buffer_m,
        nasr_sha256,
        cifp_sha256,
    } = meta;
    let _ = (
        nasr_effective,
        cifp_cycle,
        buffer_m,
        nasr_sha256,
        cifp_sha256,
    );
    small.string(artcc);
    let _ = preferred_route_state;
    if let Some(text) = cycle_override {
        small.string(text);
    }
    if let Some(terminal) = terminal {
        small.string(&terminal.facility);
        for parent in &terminal.parents {
            small.string(parent);
        }
        for unit in &terminal.units {
            small.string(&unit.center);
            small.string(&unit.unit);
        }
        small.vec(&terminal.parents);
        small.vec(&terminal.units);
        small.vec(&terminal.airports);
    }
    out.push(("meta and cycle text", small));
    let m::StrTable { text, offsets } = strings;
    let mut bytes = Bytes::default();
    bytes.string(text);
    bytes.vec(offsets);
    out.push(("strings", bytes));
    table!(
        out,
        "points",
        points,
        m::Points {
            vecs: [kind, lat, lon, elev_ft, ident, alt_ident, region, scope, name],
            bits: [src_nasr, src_cifp, in_area, cls_b, cls_c, cls_d, cls_e],
            other: [],
        }
    );
    let mut bytes = Bytes::default();
    bytes.vec(vertices);
    out.push(("vertices", bytes));
    table!(
        out,
        "boundaries",
        boundaries,
        m::Boundaries {
            vecs: [
                source,
                stratum,
                edge_interp,
                multiple,
                facility,
                name,
                floor_ft,
                ceiling_ft,
                vertices,
                segs,
                time_code,
                level
            ],
            bits: [floor_agl, ceiling_agl, incomplete],
            other: [],
        }
    );
    table!(
        out,
        "segments",
        segments,
        m::Segments {
            vecs: [via, lat, lon, arc_lat, arc_lon, radius_m, bearing_cdeg],
            bits: [],
            other: [],
        }
    );
    table!(
        out,
        "airways",
        airways,
        m::Airways {
            vecs: [designator, location, legs],
            bits: [],
            other: [],
        }
    );
    table!(
        out,
        "airway legs",
        airway_legs,
        m::AirwayLegs {
            vecs: [
                from,
                to,
                mea_ft,
                mea_opp_ft,
                gps_mea_ft,
                mea_dir,
                gps_mea_dir
            ],
            bits: [gap, signal_gap, dogleg],
            other: [],
        }
    );
    // The other tables are counted in `model_tables_rest`; this pattern names every field of
    // the model, so one added to it stops the build here.
    let _ = (
        procs,
        routes,
        legs,
        preferred_routes,
        preferred_route_segments,
        mora,
        unresolved,
        disagreements,
    );
    model_tables_rest(model, &mut out);
    out
}

/// The second half of [`model_tables`]: procedures, routes, legs, preferred routes and the small
/// tables.
fn model_tables_rest(model: &Model, out: &mut Vec<(&'static str, Bytes)>) {
    use oa_airspace::core::model as m;
    let Model {
        procs,
        routes,
        legs,
        preferred_routes,
        preferred_route_segments,
        mora,
        unresolved,
        disagreements,
        ..
    } = model;
    table!(
        out,
        "procedures",
        procs,
        m::Procs {
            vecs: [kind, airport, ident, name, routes],
            bits: [src_nasr, src_cifp, coded],
            other: [],
        }
    );
    table!(
        out,
        "procedure routes",
        routes,
        m::Routes {
            vecs: [route_type, transition, legs],
            bits: [],
            other: [],
        }
    );
    table!(
        out,
        "procedure legs",
        legs,
        m::Legs {
            vecs: [
                fix,
                center,
                path_term,
                turn,
                course_mag_cdeg,
                dist_or_time,
                alt_desc,
                alt1_ft,
                alt2_ft,
                speed_kt
            ],
            bits: [dist_is_time],
            other: [],
        }
    );
    table!(
        out,
        "preferred routes",
        preferred_routes,
        m::PreferredRoutes {
            vecs: [
                eff_date,
                origin,
                destination,
                route_type,
                route_no,
                area_description,
                altitude_description,
                aircraft_description,
                hours_description,
                direction_description,
                route_string,
                segments
            ],
            bits: [],
            other: [],
        }
    );
    table!(
        out,
        "preferred route segments",
        preferred_route_segments,
        m::PreferredRouteSegments {
            vecs: [
                sequence,
                value,
                segment_type,
                state_code,
                country_code,
                icao_region_code,
                nav_type,
                next_segment
            ],
            bits: [],
            other: [],
        }
    );
    table!(
        out,
        "minimum off-route altitudes",
        mora,
        m::Mora {
            vecs: [lat, lon, hundreds_ft],
            bits: [],
            other: [],
        }
    );
    table!(
        out,
        "unresolved",
        unresolved,
        m::Unresolved {
            vecs: [role, owner_kind, owner, scope, ordinal, name, region, wanted],
            bits: [],
            other: [],
        }
    );
    table!(
        out,
        "disagreements",
        disagreements,
        m::Disagreements {
            vecs: [point, nasr_lat, nasr_lon, dist_mm],
            bits: [],
            other: [],
        }
    );
}

/// The sum of a model's tables.
pub fn model_total(tables: &[(&'static str, Bytes)]) -> Bytes {
    tables.iter().fold(Bytes::default(), |acc, (_, b)| Bytes {
        reserved: acc.reserved + b.reserved,
        used: acc.used + b.used,
    })
}

/// The process's memory at one point of a run, KiB, from `/proc/self/status`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    pub label: String,
    pub vm_rss_kib: u64,
    pub vm_hwm_kib: u64,
    pub rss_anon_kib: u64,
    pub rss_file_kib: u64,
}

impl Stage {
    /// The process's memory now.
    /// The kernel updates its high-water mark lazily, so a read can show it a little under the
    /// current size; the peak is never reported below the size.
    pub fn now(label: &str) -> Self {
        let vm_rss_kib = status_kib("VmRSS");
        Self {
            label: label.to_string(),
            vm_rss_kib,
            vm_hwm_kib: status_kib("VmHWM").max(vm_rss_kib),
            rss_anon_kib: status_kib("RssAnon"),
            rss_file_kib: status_kib("RssFile"),
        }
    }
}

/// The step copy (`checkpoint_clone` of the whole runtime), measured once on the finished run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneProbe {
    /// Sum over the listed buffers of the clone of capacity times element size.
    pub reserved_bytes: u64,
    /// Sum over the listed buffers of the clone of length times element size: what the clone copies.
    pub len_bytes: u64,
    /// Resident bytes of the clone's listed buffers just after the clone, page granular.
    pub resident_bytes: u64,
    pub vm_rss_kib_before: u64,
    pub vm_rss_kib_after_clone: u64,
    pub vm_rss_kib_after_drop: u64,
    /// The clone's listed structures, largest resident first.
    pub rows: Vec<MemRow>,
}

/// A finished report.
#[derive(Clone, Debug)]
pub struct MemoryReport {
    pub rows: Vec<MemRow>,
    pub model_runtime: Vec<(&'static str, Bytes)>,
    pub model_replay: Vec<(&'static str, Bytes)>,
    /// The most tentative tracks any frame carried.
    pub peak_tentative_tracks: u32,
    /// Tentative tracks at the end of every sampled frame, in order.
    pub tentative_by_frame: Vec<u32>,
    /// The most tracks any frame carried.
    pub peak_tracks: u32,
    pub frames_sampled: u32,
    /// `VmHWM` of the process at the end of the run, KiB (0 where `/proc` is unreadable).
    pub peak_rss_kib: u64,
    /// The process's memory at the named points of the run, then at the peak frame.
    pub stages: Vec<Stage>,
    /// The sampled frame with the largest `VmRSS` (1 based), whose resident bytes the rows show.
    pub peak_frame: u32,
    pub clone_probe: Option<CloneProbe>,
    /// MSAW's `skips_dropped` summed over the frames, its largest per-cycle value, and the largest
    /// skip log length; `None` when MSAW was off.
    pub msaw_skips: Option<(u64, u64, usize)>,
}

/// Reads the structures after each frame and keeps the largest use of each.
#[derive(Default)]
pub struct MemorySampler {
    rows: Vec<MemRow>,
    model_runtime: Vec<(&'static str, Bytes)>,
    model_replay: Vec<(&'static str, Bytes)>,
    peak_tentative: u32,
    tentative_by_frame: Vec<u32>,
    peak_tracks: u32,
    frames: u32,
    stages: Vec<Stage>,
    peak_stage: Option<Stage>,
    peak_frame: u32,
    clone_probe: Option<CloneProbe>,
    msaw_skips: Option<(u64, u64, usize)>,
}

/// The 1-based number of the frame being sampled when its `VmRSS` is at least the largest kept
/// so far (the first frame always is), else `None`.
pub fn peak_frame_after(
    frames_sampled: u32,
    rss_kib: u64,
    kept_peak_kib: Option<u64>,
) -> Option<u32> {
    (rss_kib >= kept_peak_kib.unwrap_or(0)).then(|| frames_sampled + 1)
}

/// From the tentative-track count of each frame: the 1-based first frame that reached the largest
/// count, the count at the last frame, how many frames had any, and the 1-based last frame that
/// had any (0 when none did). All zero for no frames.
pub fn tentative_summary(by_frame: &[u32]) -> (usize, u32, usize, usize) {
    let peak = by_frame.iter().copied().max().unwrap_or(0);
    let first_peak = by_frame
        .iter()
        .position(|&n| n == peak)
        .map_or(0, |i| i + 1);
    let last = by_frame.last().copied().unwrap_or(0);
    let nonzero = by_frame.iter().filter(|&&n| n > 0).count();
    let last_nonzero = by_frame.iter().rposition(|&n| n > 0).map_or(0, |i| i + 1);
    (first_peak, last, nonzero, last_nonzero)
}

/// Folds one sample's row into the kept rows: the largest use and length, the largest
/// reservation with its capacity and element size, and resident bytes only from the peak frame.
pub fn merge_row(kept_rows: &mut Vec<MemRow>, row: MemRow, is_peak: bool) {
    match kept_rows
        .iter_mut()
        .find(|r| r.holder == row.holder && r.name == row.name)
    {
        Some(kept) => {
            kept.peak_used_bytes = kept.peak_used_bytes.max(row.used_bytes);
            kept.used_bytes = row.used_bytes;
            kept.len_bytes = kept.len_bytes.max(row.len_bytes);
            if is_peak {
                kept.resident_bytes = row.resident_bytes;
            }
            if row.reserved_bytes > kept.reserved_bytes {
                kept.reserved_bytes = row.reserved_bytes;
                kept.capacity = row.capacity;
                kept.elem_bytes = row.elem_bytes;
            }
        }
        None => {
            let mut row = row;
            if !is_peak {
                row.resident_bytes = 0;
            }
            kept_rows.push(row);
        }
    }
}

/// The clone's reserved, copied (length) and resident bytes: the airspace models' tables, then
/// every listed row.
pub fn clone_totals(models: &[Bytes], rows: &[MemRow]) -> (u64, u64, u64) {
    let mut reserved: u64 = models.iter().map(|b| b.reserved).sum();
    let mut len: u64 = models.iter().map(|b| b.used).sum();
    let mut resident = 0;
    for row in rows {
        reserved += row.reserved_bytes;
        len += row.len_bytes;
        resident += row.resident_bytes;
    }
    (reserved, len, resident)
}

impl MemorySampler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records the process's memory now under `label`.
    pub fn stage(&mut self, label: &str) {
        self.stages.push(Stage::now(label));
    }

    /// Reads the runtime and the frame the step just returned.
    pub fn sample(&mut self, runtime: &RegionalRuntime, frame: &RegionalFrame) {
        let mut rows = Rows::default();
        runtime.memory_rows(&mut rows);
        frame_rows(frame, &mut rows);
        // The session drains these two logs into the frame and clears them before the step
        // returns; the frame's copy is the length the log had.
        let s = &frame.surveillance;
        rows.raise(
            RUNTIME,
            "closed-alert log (AlertLog.items)",
            s.ca_closed.len(),
        );
        rows.raise(RUNTIME, "altitude-loss event log", s.ca_altitude_lost.len());
        if self.frames == 0 {
            let (own, replay) = runtime.memory_models();
            self.model_runtime = model_tables(own);
            self.model_replay = model_tables(replay);
        }
        rows.counted(
            RUNTIME,
            "airspace model (runtime)",
            model_total(&self.model_runtime),
        );
        rows.counted(
            RUNTIME,
            "airspace model (scope replay copy in surveillance)",
            model_total(&self.model_replay),
        );
        if let Some(m) = &s.msaw {
            let (sum, per_cycle, longest) = self.msaw_skips.unwrap_or_default();
            let dropped = m.stats.map_or(0, |c| c.skips_dropped);
            self.msaw_skips = Some((
                sum.saturating_add(dropped),
                per_cycle.max(dropped),
                longest.max(m.skipped.len()),
            ));
        }
        let now = Stage::now("peak frame");
        let peak = peak_frame_after(
            self.frames,
            now.vm_rss_kib,
            self.peak_stage.as_ref().map(|p| p.vm_rss_kib),
        );
        let is_peak = peak.is_some();
        if let Some(frame_number) = peak {
            self.peak_frame = frame_number;
            for kept in &mut self.rows {
                kept.resident_bytes = 0;
            }
        }
        for row in rows.rows {
            merge_row(&mut self.rows, row, is_peak);
        }
        if is_peak {
            self.peak_stage = Some(now);
        }
        self.peak_tentative = self.peak_tentative.max(frame.surveillance.tentative_tracks);
        self.tentative_by_frame
            .push(frame.surveillance.tentative_tracks);
        self.peak_tracks = self
            .peak_tracks
            .max(u32::try_from(frame.surveillance.tracks.len()).unwrap_or(u32::MAX));
        self.frames += 1;
    }

    /// Clones the runtime once, as every step does, and reads the clone's buffers and the
    /// process's `VmRSS` before the clone, after it and after it is dropped.
    pub fn clone_probe(&mut self, runtime: &RegionalRuntime) -> Result<(), String> {
        let vm_rss_kib_before = status_kib("VmRSS");
        let clone = runtime.checkpoint_clone()?;
        let vm_rss_kib_after_clone = status_kib("VmRSS");
        let mut rows = Rows::default();
        clone.memory_rows(&mut rows);
        let (own, replay) = clone.memory_models();
        let models = [
            model_total(&model_tables(own)),
            model_total(&model_tables(replay)),
        ];
        let (reserved_bytes, len_bytes, resident_bytes) = clone_totals(&models, rows.rows());
        let mut probe = CloneProbe {
            reserved_bytes,
            len_bytes,
            resident_bytes,
            vm_rss_kib_before,
            vm_rss_kib_after_clone,
            vm_rss_kib_after_drop: 0,
            rows: Vec::new(),
        };
        probe.rows = rows.rows().to_vec();
        probe
            .rows
            .sort_by(|a, b| b.resident_bytes.cmp(&a.resident_bytes));
        probe.rows.truncate(12);
        drop(rows);
        drop(clone);
        probe.vm_rss_kib_after_drop = status_kib("VmRSS");
        self.clone_probe = Some(probe);
        Ok(())
    }

    /// The report, with the process's peak resident memory taken now.
    pub fn finish(mut self) -> MemoryReport {
        let mut rows = self.rows;
        rows.sort_by(|a, b| {
            b.reserved_bytes
                .cmp(&a.reserved_bytes)
                .then_with(|| a.name.cmp(&b.name))
        });
        self.stages.extend(self.peak_stage);
        self.stages.push(Stage::now("end of run"));
        MemoryReport {
            rows,
            model_runtime: self.model_runtime,
            model_replay: self.model_replay,
            peak_tentative_tracks: self.peak_tentative,
            tentative_by_frame: self.tentative_by_frame,
            peak_tracks: self.peak_tracks,
            frames_sampled: self.frames,
            peak_rss_kib: crate::scale_run::peak_rss_kib(),
            stages: self.stages,
            peak_frame: self.peak_frame,
            clone_probe: self.clone_probe,
            msaw_skips: self.msaw_skips,
        }
    }
}

impl Rows {
    /// Lists every buffer of the airspace model by address under `name`, with its resident bytes.
    fn model(&mut self, name: &str, model: &Model) {
        MODEL_SINK.with(|s| *s.borrow_mut() = Some(Vec::new()));
        let _ = model_tables(model);
        let found = MODEL_SINK
            .with(|s| s.borrow_mut().take())
            .unwrap_or_default();
        for (addr, bytes) in found {
            let resident = self
                .pages
                .resident_bytes(addr, usize::try_from(bytes).unwrap_or(usize::MAX));
            self.span(name, addr, bytes, resident);
        }
    }
}

/// An empty sample that lists every value buffer of a map by address too.
fn deep_rows() -> Rows {
    Rows {
        deep: true,
        ..Rows::default()
    }
}

/// Every named buffer of the runtime and the frame by address, the airspace models included,
/// for the attribution of the mappings (`--heap`). Read only.
pub fn heap_spans(runtime: &RegionalRuntime, frame: Option<&RegionalFrame>) -> Vec<Span> {
    let mut rows = deep_rows();
    runtime.memory_rows(&mut rows);
    if let Some(frame) = frame {
        frame_rows(frame, &mut rows);
    }
    let (own, replay) = runtime.memory_models();
    rows.model("airspace model (runtime)", own);
    rows.model("airspace model (scope replay copy in surveillance)", replay);
    rows.spans
}

/// The vectors a step hands back in its frame.
fn frame_rows(frame: &RegionalFrame, rows: &mut Rows) {
    rows.vec(FRAME, "FlightEvidence rows (frame.flights)", &frame.flights);
    rows.vec(FRAME, "frame.flight_data", &frame.flight_data);
    rows.vec(FRAME, "frame.flight_data_as_of", &frame.flight_data_as_of);
    rows.vec(FRAME, "frame.flight_operations", &frame.flight_operations);
    rows.vec(FRAME, "frame.controller_views", &frame.controller_views);
    rows.vec(
        FRAME,
        "frame.controller_dispatches",
        &frame.controller_dispatches,
    );
    let s = &frame.surveillance;
    rows.vec(FRAME, "frame.surveillance.tracks", &s.tracks);
    rows.vec(FRAME, "frame.surveillance.flags", &s.flags);
    rows.vec(FRAME, "frame.surveillance.ca_open", &s.ca_open);
    rows.vec(FRAME, "frame.surveillance.ca_closed", &s.ca_closed);
    rows.vec(
        FRAME,
        "frame.surveillance.ca_altitude_lost",
        &s.ca_altitude_lost,
    );
    rows.vec(FRAME, "frame.surveillance.ca_suppressed", &s.ca_suppressed);
    rows.vec(FRAME, "frame.surveillance.feeds", &s.feeds);
}

/// One line per column, the TSV header first.
const HEADER: &str = "structure\tholder\tcolumns\telem_bytes\tcapacity\treserved_bytes\treserved_mib\tpeak_used_bytes\tpeak_used_mib\tresident_bytes\tresident_mib\tnote";

fn mib(bytes: u64) -> String {
    format!("{:.3}", bytes as f64 / (1024.0 * 1024.0))
}

impl MemoryReport {
    /// Resident bytes of every listed buffer at the peak frame.
    pub fn resident_listed_bytes(&self) -> u64 {
        self.rows.iter().map(|r| r.resident_bytes).sum()
    }

    /// The report as TSV blocks, each opened by a `#` line: the structures sorted by reserved
    /// bytes, the airspace model's tables, the process's memory by stage, the step copy and the
    /// run's totals.
    pub fn to_tsv(&self) -> String {
        let mut out = String::new();
        out.push_str("# memory report: reserved = capacity x size_of element; peak used = largest length at a frame's end x size_of element (per-track tracker columns: slots ever used); resident = pages of the buffer's range present or swapped in /proc/self/pagemap at the peak frame, page granular (a buffer under a page, or two on one page, count the whole page)\n");
        out.push_str(HEADER);
        out.push('\n');
        for row in &self.rows {
            let capacity = row
                .capacity
                .map_or_else(|| "mixed".to_string(), |c| c.to_string());
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                row.name,
                row.holder,
                row.columns,
                row.elem_bytes,
                capacity,
                row.reserved_bytes,
                mib(row.reserved_bytes),
                row.peak_used_bytes,
                mib(row.peak_used_bytes),
                row.resident_bytes,
                mib(row.resident_bytes),
                row.note,
            ));
        }
        for (label, tables) in [
            ("airspace model held by the runtime", &self.model_runtime),
            (
                "airspace model held by the scope replay inside surveillance",
                &self.model_replay,
            ),
        ] {
            out.push_str(&format!("# {label}: table, reserved_bytes, used_bytes\n"));
            for (name, b) in tables {
                out.push_str(&format!("{name}\t{}\t{}\n", b.reserved, b.used));
            }
            let total = model_total(tables);
            out.push_str(&format!("total\t{}\t{}\n", total.reserved, total.used));
        }
        out.push_str("# rss by stage, KiB: stage, VmRSS, VmHWM, RssAnon, RssFile\n");
        for st in &self.stages {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                st.label, st.vm_rss_kib, st.vm_hwm_kib, st.rss_anon_kib, st.rss_file_kib
            ));
        }
        out.push_str(&format!(
            "# peak frame: sampled frame {} of {}\n",
            self.peak_frame, self.frames_sampled
        ));
        self.step_copy_and_totals(&mut out);
        out
    }

    fn step_copy_and_totals(&self, out: &mut String) {
        let runtime: u64 = self
            .rows
            .iter()
            .filter(|r| r.holder == RUNTIME)
            .map(|r| r.reserved_bytes)
            .sum();
        let frame: u64 = self
            .rows
            .iter()
            .filter(|r| r.holder == FRAME)
            .map(|r| r.reserved_bytes)
            .sum();
        let resident = self.resident_listed_bytes();
        out.push_str("# step copy: checkpoint_clone of the runtime, once, after the last frame\n");
        match &self.clone_probe {
            Some(c) => {
                out.push_str(&format!(
                    "clone_listed_reserved_bytes\t{}\t{} MiB\nclone_listed_len_bytes\t{}\t{} MiB\nclone_listed_resident_bytes\t{}\t{} MiB\nclone_vm_rss_kib_before_after_clone_after_drop\t{}\t{}\t{}\n",
                    c.reserved_bytes,
                    mib(c.reserved_bytes),
                    c.len_bytes,
                    mib(c.len_bytes),
                    c.resident_bytes,
                    mib(c.resident_bytes),
                    c.vm_rss_kib_before,
                    c.vm_rss_kib_after_clone,
                    c.vm_rss_kib_after_drop,
                ));
            }
            None => out.push_str("clone not measured\n"),
        }
        if let Some(c) = &self.clone_probe {
            out.push_str("# the clone's largest structures by resident bytes: structure, reserved_bytes, len_bytes, resident_bytes\n");
            for r in &c.rows {
                out.push_str(&format!(
                    "{}\t{}\t{}\t{}\n",
                    r.name, r.reserved_bytes, r.len_bytes, r.resident_bytes
                ));
            }
        }
        out.push_str("# totals\n");
        out.push_str(&format!(
            "reserved_bytes_listed_runtime\t{runtime}\t{} MiB\n",
            mib(runtime)
        ));
        out.push_str(&format!(
            "reserved_bytes_listed_frame\t{frame}\t{} MiB\n",
            mib(frame)
        ));
        out.push_str(&format!(
            "resident_bytes_listed_at_peak_frame\t{resident}\t{} MiB\n",
            mib(resident)
        ));
        let hwm = self.peak_rss_kib.saturating_mul(1024);
        out.push_str(&format!(
            "vm_hwm_kib\t{}\t{} MiB\n",
            self.peak_rss_kib,
            mib(hwm)
        ));
        let clone_resident = self.clone_probe.as_ref().map_or(0, |c| c.resident_bytes);
        let unattributed = i128::from(hwm) - i128::from(resident) - i128::from(clone_resident);
        out.push_str(&format!(
            "unattributed_bytes (vm_hwm - resident listed - clone resident)\t{unattributed}\t{:.3} MiB\n",
            unattributed as f64 / (1024.0 * 1024.0)
        ));
        out.push_str(&format!(
            "peak_tentative_tracks\t{}\npeak_tracks\t{}\nframes_sampled\t{}\n",
            self.peak_tentative_tracks, self.peak_tracks, self.frames_sampled
        ));
        let (first_peak, last, nonzero, last_nonzero) = tentative_summary(&self.tentative_by_frame);
        out.push_str(&format!(
            "tentative_first_frame_at_peak\t{first_peak}\ntentative_last_frame\t{last}\ntentative_frames_nonzero\t{nonzero}\ntentative_last_frame_nonzero\t{last_nonzero}\n"
        ));
        if let Some((sum, per_cycle, longest)) = self.msaw_skips {
            out.push_str(&format!(
                "msaw_skips_dropped_summed_over_frames\t{sum}\nmsaw_skips_dropped_largest_in_one_cycle\t{per_cycle}\nmsaw_skip_log_longest\t{longest}\n"
            ));
        }
        out.push_str("# the airspace model walked is the one the scale tool builds (cli::synthetic_model), not a facility's; its size says nothing about a real model's\n# not measured: the temporaries a step builds and drops inside itself (the per-frame maps, sets and vectors); hash tables are estimated from capacity and entry size; reserved bytes are what the program asked for, not resident memory, so compare them with VmHWM and not with each other\n");
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::scale_load::LoadVariant;
    use crate::scale_run::{centre_for, new_runtime, profile_for};

    // REQ: OA-REG-070
    #[test]
    fn a_span_of_no_bytes_is_not_listed() {
        let mut rows = Rows::default();
        rows.span("none", 4096, 0, 0);
        assert!(rows.spans().is_empty());
        rows.span("one", 4096, 1, 0);
        assert_eq!(rows.spans().len(), 1);
        assert_eq!(rows.spans()[0].name, "one");
        assert_eq!((rows.spans()[0].addr, rows.spans()[0].bytes), (4096, 1));
    }

    fn table_row(capacity: usize, len: usize) -> MemRow {
        let mut rows = Rows::default();
        rows.hash_table::<u64, u64>(RUNTIME, "t", capacity, len, None);
        assert_eq!(rows.rows().len(), 1);
        rows.rows()[0].clone()
    }

    // REQ: OA-REG-070
    #[test]
    fn a_hash_table_is_estimated_as_buckets_of_entry_and_control_byte() {
        // The entry is the 16-byte pair and one control byte.
        let t = table_row(100, 50);
        assert_eq!(t.elem_bytes, 17);
        assert_eq!(t.capacity, Some(128));
        assert_eq!(t.reserved_bytes, 128 * 17);
        assert_eq!(t.peak_used_bytes, 50 * 17);
        assert_eq!(t.resident_bytes, 0);
        // Capacity 112 fills 128 buckets at 7/8, one more needs 256.
        assert_eq!(table_row(112, 0).capacity, Some(128));
        assert_eq!(table_row(113, 0).capacity, Some(256));
        assert_eq!(table_row(7, 0).capacity, Some(8));
        assert_eq!(table_row(4, 0).capacity, Some(8));
        assert_eq!(table_row(3, 0).capacity, Some(4));
        assert_eq!(table_row(1, 0).capacity, Some(4));
        assert_eq!(table_row(0, 0).capacity, Some(0));
        assert_eq!(table_row(0, 0).reserved_bytes, 0);
        assert_eq!(table_row(8, 0).capacity, Some(16));
    }

    // REQ: OA-REG-070
    #[test]
    fn a_hash_set_has_a_row_and_lists_its_table_only_when_deep() {
        let mut set: std::collections::HashSet<u64> = std::collections::HashSet::new();
        for k in 0..100u64 {
            set.insert(k);
        }
        let mut shallow = Rows::default();
        shallow.hash_set(RUNTIME, "s", &set);
        assert_eq!(shallow.rows().len(), 1);
        let row = &shallow.rows()[0];
        assert_eq!((row.holder, row.name.as_str()), (RUNTIME, "s"));
        // A set's entry is the 8-byte key and a control byte.
        assert_eq!(row.elem_bytes, 9);
        assert_eq!(row.peak_used_bytes, 100 * 9);
        assert_eq!(set.capacity(), 112);
        assert_eq!(row.capacity, Some(128));
        assert!(shallow.spans().is_empty());
        let mut deep = deep_rows();
        deep.hash_set(RUNTIME, "s", &set);
        assert_eq!(deep.spans().len(), 1);
        let lowest = set.iter().map(|k| k as *const u64 as usize).min().unwrap();
        assert_eq!(deep.spans()[0].addr, lowest);
        assert_eq!(deep.spans()[0].bytes, 128 * 9);
    }

    fn sink_list(run: impl FnOnce()) -> Vec<(usize, u64)> {
        MODEL_SINK.with(|s| *s.borrow_mut() = Some(Vec::new()));
        run();
        MODEL_SINK
            .with(|s| s.borrow_mut().take())
            .unwrap_or_default()
    }

    // REQ: OA-REG-070
    #[test]
    fn the_sink_keeps_buffers_of_bytes_and_drops_empty_ones() {
        let found = sink_list(|| {
            sink_push(64, 0);
            sink_push(128, 1);
        });
        assert_eq!(found, vec![(128, 1)]);
        // With no sink open, a push is dropped.
        sink_push(256, 8);
        assert!(MODEL_SINK.with(|s| s.borrow().is_none()));
    }

    // REQ: OA-REG-070
    #[test]
    fn a_vector_reaches_the_sink_by_address_and_capacity_times_element_size() {
        let v: Vec<u64> = Vec::with_capacity(10);
        let empty: Vec<u64> = Vec::new();
        let mut bytes = Bytes::default();
        let found = sink_list(|| {
            bytes.vec(&v);
            bytes.vec(&empty);
        });
        assert_eq!(found, vec![(v.as_ptr() as usize, 80)]);
        assert_eq!((bytes.reserved, bytes.used), (80, 0));
    }

    // REQ: OA-REG-070
    #[test]
    fn the_deep_sample_lists_the_map_value_buffers() {
        assert!(deep_rows().deep);
        assert!(!Rows::default().deep);
    }

    // REQ: OA-REG-070
    #[test]
    fn the_heap_spans_name_the_runtime_buffers_and_both_airspace_models() {
        let runtime =
            new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap();
        let spans = heap_spans(&runtime, None);
        assert!(!spans.is_empty());
        let named = |name: &str| spans.iter().filter(|s| s.name == name).count();
        assert!(named("airspace model (runtime)") > 0);
        assert!(named("airspace model (scope replay copy in surveillance)") > 0);
        assert!(spans
            .iter()
            .any(|s| s.name == "runtime.views (target views)"));
        assert!(spans.iter().all(|s| s.bytes > 0));
    }

    // REQ: OA-REG-070
    #[test]
    fn a_model_lists_its_buffers_with_their_resident_bytes() {
        let runtime =
            new_runtime(centre_for(LoadVariant::Conus), profile_for(false), false).unwrap();
        let (own, _) = runtime.memory_models();
        let mut rows = Rows::default();
        rows.model("m", own);
        assert!(!rows.spans().is_empty());
        assert!(rows.spans().iter().all(|s| s.name == "m" && s.bytes > 0));
        assert!(rows.spans().iter().any(|s| s.resident > 0));
        // The sink is closed again.
        assert!(MODEL_SINK.with(|s| s.borrow().is_none()));
    }
}
