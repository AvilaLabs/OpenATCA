# Faults of the operating system and how the engine contains them (row w5-05)

The engine runs on a host it does not own: a process the kernel can kill, memory it can refuse, a disk
that fills or goes read-only, a clock an operator or a time daemon can step, a scheduler that can leave
it waiting. Row w5-05 asks that each of these faults we can inject is injected in a drill, and that each
is detected and contained, or else the scope says so: a required status published through the display
interface in the product's own words, shown on the reference display and checked by the conformance
kit. This document is that inventory, in the layout of `DEGRADED_STATES.md` (row w5-18): for each class,
how the fault is injected, what detects it, what contains it, what the display is told and what the
evidence log records, and what is missing. Agreed with Connor on 8 Dec (the finish line of the row).

Requirements: OA-REG-109 to OA-REG-114, OA-DIF-042, and OA-FEED-051 (extended). Messages MSG-700 to
MSG-703. Hazards: HZ-DISPLAY-004 and HZ-EVIDENCE-001 (no hazard was added; the register is full at 32).

## How a fault is injected

Real wherever an unprivileged user can make it; at the engine's own seam where root is needed. The
test names say which.

| Class | Real fault, no privilege | At the seam (name carries `seam_injected`) |
|---|---|---|
| Process kill | `kill -9` of the engine process | |
| Panic | | a panic made on purpose at a chosen cutoff (a real one needs a defect) |
| Memory pressure | `RLIMIT_AS` (`ulimit -v`) of the engine process | |
| Disk full | `RLIMIT_FSIZE` (`ulimit -f`, SIGXFSZ ignored so the write fails with EFBIG) | a sink that fails every write and sync with ENOSPC (os error 28): a truly full file system needs root |
| File system errors | a log directory removed under the run; a directory made read-only under a rolling log | |
| Clock jump | | a step added to the wall clock the stamp reads: setting the system clock needs root |
| Thread starvation | CPU spinners (not yet run, see Left) | a stall between the cutoff and the frame |

No test uses `sudo`. The engine for the drills is the integration test binary run again as a child
(`engine_child`) on the real runtime, a real file log and the 20-aircraft dense load, so the fault is made
against the same code the session runs, and the parent reads what the child printed at every cutoff: its
state digest, how late it was, its address-space size, a digest of the picture and the statuses of its frame.

## Survey: what existed before this row

- **The session runtime** (`runtime.rs`): a pure function of the input log. `regional_step` reads no
  clock. The shell (`operator.rs`, `commands::read_stamp`) reads the wall and monotonic clocks once per
  cutoff and writes both in the stamp of the `Step` record.
- **The input log** (`input_log.rs`, `input_log_file.rs`, `durable_sync.rs`): hash-chained records, a
  separate evidence file, group commit by a sync worker thread, a rolling form. OA-REG-078 already says a
  failing log never stops the session: the log stops, the session goes on, the strip says
  `INPUT LOG STOPPED n` (kind 11) and a log behind its frames says `INPUT LOG BEHIND` (kind 12).
- **Recovery** (`input_log_recover.rs`): `recover_log_file` cuts a crashed log back to its last whole
  record. Nothing used it to restart.
- **The audit log** (`entry_audit.rs`): an append that fails refuses the command it audits, and an alert
  end whose record could not be written says `ALERT END NOT AUDITED` (kind 16).
- **The 45-day recording** (`crates/oa-feed/src/shell/record.rs`): a persistent failed state, a count
  of lost frames, nothing deleted, a non-zero exit (OA-FEED-051). It is a separate process; the engine is
  not told when it fails. Retention deletes only files the recorder itself marked.
- **Memory** (`memory_guard.rs`, `docs/MEMORY_GUARD.md`): tables sized at start, prefaulted in the operated
  profile; the cgroup is the ceiling. A failed `with_capacity` aborts the process.
- **The malloc setting** (`oa_malloc_tune`): fixed before anything of size is allocated.
- **A watchdog or supervisor: none.** There is no service unit in the repository, and `MEMORY_GUARD.md`
  says none is shipped. Nothing restarts the engine; the restart in this row is the engine's own entry
  point, and starting it again is the buyer's supervisor's job (see Left).
- **Quarantine:** keeps refused inputs, takes nothing from the host.
- **Time:** the engine's decisions (coast, age, expiry, alert times) read sensor time from the batches. The
  wall clock appears in the stamp only, for the log and the audit record.
- **Panics:** release builds check overflow (RULESET E3), so an overflow is a panic. The session set no
  hook. A panic in the main thread ended the process (status 101); a panic in any other thread ended that
  thread only. The sync worker caught the panic of its job and turned it into a log stop, so the process
  ran on with a log that no longer grew. `without_the_hook_a_thread_panic_leaves_the_process_running_on_a_dead_thread`
  shows both.

## The status the display is told

One new kind, 24 (`STATUS_HOST_FAULT`), required, with the technician as its next step
(`PRESENTATION_FRAME.md`, OA-DIF-042). Its subject says which: 0 restart, 1 clock step, 2 late.

| Subject | Text | Message |
|---|---|---|
| 0 | `ENGINE RESTARTED - PICTURE ABSENT {s.t} S - REPORT TO TECHNICIAN` | 700 |
| 1 | `HOST CLOCK STEPPED FORWARD\|BACK {s.t} S - LOG TIMES NOT RELIABLE - REPORT TO TECHNICIAN` | 701 |
| 2 | `PICTURE LATE {ms} MS - REPORT TO TECHNICIAN` | 702 |
| (start) | `START REFUSED: CANNOT RESERVE {n} BYTES FOR {t} TRACKS, ONLY {g} WERE GIVEN ({limit}) - REPORT TO TECHNICIAN` | 703 |

Each is made by the shell, which alone holds both clocks, and written to the input log as a `HostNotice`
record (tag 44: a class and a signed value) before the cutoff whose frame first shows it. The runtime
applies the record like any other, so a replay of the log gives the same status at the same frame, as it
does for the `INPUT LOG BEHIND` line. Restart and clock notices stand for 60 s of engine time
(`NOTICE_SHOWN_NS`: the longest receipt gap the session accepts, so a controller who looked away for a
whole gap still sees it). The late notice stands until three frames in a row are on time. A status that
draws a banner line changes the drawn pixels, hence the state digest of the frame, while it stands, and the
digest converges again when it lapses; the picture itself (tracks, flags, open alerts) is never changed by it,
and the drills compare both.

The kit scenario `os_faults` (`docs/interface/vectors/kit/os_faults.scenario`, six frames) is recorded from
the session and shows each, together and lapsed. The display-side drills are in
`tools/oa-display-kit-reference/tests/os_faults.rs`: each status is required, carries its message number,
is shown and reported by the reference display and by the display with the engine's report, with no
required item left unshown.

## 1. Process kill

- **Injection.** Real: SIGKILL to the engine process the moment it has printed its 10th cutoff
  (`kill_9_of_the_engine_and_a_restart_from_its_log_reach_the_state_digest_of_an_uninterrupted_run`).
- **Detects.** The engine cannot detect its own death. The next process detects that a log of an earlier run
  exists and resumes from it: the stamp of the log's last cutoff against the host wall clock gives the time
  the picture was absent. (The wall clock is used because the monotonic clock is process-relative and cannot
  span a restart; an absence that comes out negative is a clock step, not an absence.)
- **Contains.** `resume` recovers the old log to its last whole, hash-linked record (the file is not changed,
  the prefix goes to `<log>.recovered`), applies every record to a new runtime and writes it to a new log, so
  the new log alone rebuilds the same session and the run goes on in it. No append-resume format was added.
  After the kill the log holds the cutoffs the disk took, which is the ones before the group commit's lag
  (OA-REG-078); the restart goes on at the cutoff after them. The state digest at the last logged cutoff is
  the uninterrupted run's, and the picture is the uninterrupted run's at every cutoff after. The full state
  digest equals it again once the 60 s notice has lapsed.
- **Display is told.** Kind 24, subject 0, the time absent, from the first frame after the restart (MSG-700).
- **Evidence.** A `HostNotice` record (class 1) in the new log, `host notice 1 {ms}` in its evidence file; a
  replay of the new log reproduces it.
- **Missing.** Nothing restarts the engine (above), and the absence the engine publishes is the host wall
  clock's: with the clock also stepped it says so (the negative case) and the number is not to be trusted.

### Panic

The coordinator's case for this class: a panic in the frame loop or in a thread must not leave a dead thread
behind a live process.

- **Injection.** Seam: a panic made on purpose at cutoff 12 in the frame loop, in a thread the engine
  started, or in a job given to the real sync worker thread. A real panic needs a defect.
- **Before.** The main thread: the process ended. Another thread: the thread ended and the process ran on, the
  dangerous case. The sync worker: the panic was caught, the log stopped, the process ran on.
- **Rule.** Any panic ends the whole process at once with its reason, and the restart resumes as for
  `kill -9`. `install_panic_abort` (`host_faults.rs`, called first in `main`) sets a panic hook that writes the
  thread and the reason to stderr and to `<log>.panic` (a new file, synced), then aborts. The hook runs
  before any unwinding, so no `catch_unwind` is reached and none is used to keep running (the existing ones in
  `durable_sync.rs` and `input_log.rs` are never reached in the session; they remain for the tests that run
  without the hook). A hook that aborts also stops a second panic from doing anything.
- **Reason in the evidence.** Beside the log, not inside it: the hook may run on any thread while the log is
  mid-record, and writing a record from there could tear the chain. `resume` reads the file back
  (`Resumed::panic`), and the restart prints it. The restart notice is the display's word for it.
- **Tests.** `a_seam_injected_panic_in_the_frame_loop_ends_the_process_and_the_restart_resumes_as_after_kill`,
  `a_seam_injected_panic_in_another_thread_or_the_sync_worker_ends_the_process_too` (signal 6, no frame after
  the panic), `without_the_hook_a_thread_panic_leaves_the_process_running_on_a_dead_thread` (the baseline).

## 2. Memory pressure

- **Injection.** Real: `RLIMIT_AS` of the child by `ulimit -v`. (`RLIMIT_DATA` was not needed.) A cgroup
  `MemoryMax` is not set by an unprivileged process without systemd; it stays the prefault's job.
- **Detects.** At start, `memory_guard::require_room` reads the address-space limit from
  `/proc/self/limits` and probes it with `try_reserve_exact`, which fails instead of aborting. The bytes it
  asks for are `START_BYTES_PER_TRACK` (27,648) per track of the profile, derived from the measured address
  space of the 12,288-track rendered profile: 313,828 kB over 12,288 tracks is 26,150 bytes a track, with
  5.7 percent margin. The first version covered only the 121 MiB of surveillance tables and passed a start the
  first frame then aborted: the address space grows by about 90 MB at the first frame (presentation tables and
  the log writer), so the probe covers that too.
- **Contains.** The start is refused with the reason and exit status 2, before any input, and nothing has
  allocated that the allocator can abort on. The run held to its own measured peak (437,232 kB) finishes.
- **Hot path.** Measured per cutoff over the run: the address space is constant from the first frame onward
  (checked for 40 cutoffs of the 12,288-track profile). Nothing allocates per frame, and the session's
  allocation check is unchanged: 8 calls, at most 107,120 bytes, digest `118a6bfc5adbc0fb726714a3bd207d52979a7dcd1f225f743e7f6e2a63252460`.
  `host_statuses` allocates nothing when no notice stands.
- **Display is told.** The start is refused before a frame exists, so there is no frame to carry it: the
  reason is the refusal text on stderr and exit (MSG-703). A display that has never been given a frame
  shows its own no-data state. This is the one class where the scope cannot be told by the engine; stated plainly.
- **Evidence.** The text, in the start-time line's place. No log exists yet.
- **Missing.** An out-of-memory kill by the kernel or the cgroup of a start that passed the probe is a kill
  (class 1). The probe does not see a cgroup limit.
- **Tests.** `a_start_that_cannot_reserve_its_tables_is_refused_with_its_reason_not_aborted` (and, with the
  probe turned off, the child dies with "memory allocation of 27426816 bytes failed": the abort it replaces),
  `nothing_is_reserved_after_the_first_frame_and_a_run_held_to_its_own_peak_finishes`, the unit tests of
  `memory_guard.rs`.

## 3. Disk full and file system errors

The rule, and the requirement it ties to (OA-REG-113, with OA-REG-078 and HZ-EVIDENCE-001):

> Evidence that cannot be written is never dropped silently, and never takes the picture. A write that fails
> stops the input log; the session goes on; the strip says `INPUT LOG STOPPED n` with the count of records not
> logged, from the next frame; the evidence file says where it stopped. The recording of the feed fails
> persistently, counts what it did not save, deletes nothing and exits non-zero. A command that has to be
> audited is refused when its audit record cannot be written (the existing audit rule).

The controller's picture is the safety function; the log is the means of reconstructing it afterward. Taking
the picture down to protect the log would trade the thing the controller needs now for the thing the
investigator needs later, and the log's own failure is told on the scope, which is what makes it not silent.

| Fault | Injection | Detected by | Contained by |
|---|---|---|---|
| File size limit (EFBIG) | real: `ulimit -f` 12 KiB | the failing write | log stops, kind 11, picture equals the uninterrupted run's (`a_file_size_limit_stops_the_log_and_not_the_picture_and_the_display_is_told`) |
| Full file system (ENOSPC) | seam: sink returning os error 28 | the failing write or sync | the same (`a_seam_injected_full_file_system_stops_the_log_names_enospc_and_keeps_the_picture`) |
| Log directory removed | real: `remove_dir_all` under the run | `require_linked` (the file's link count is 0) | the same (`removing_the_log_directory_under_the_run_stops_the_log_and_says_so`) |
| Directory read-only | real: `chmod 555` under a rolling log | the next chunk's create fails | the same, at the next chunk (`a_directory_made_read_only_under_a_rolling_log_stops_the_log_at_its_next_chunk`) |

- **A finding.** A log file whose directory was removed still takes every write and sync without an error, to
  a file no one can open again: the log was lost silently. With the link-count check disabled the removed-
  directory test fails, so the check is load-bearing. `require_linked` is in the plain and rolling
  `make_durable`, in `prepare_sync` and in the evidence file's `sync_all`.
- **The recording.** The same finding held for `oa-feed`: a recording whose directory was removed took every
  frame. The recorder now looks for its file's name once a second and fails with
  "the recording file was removed while it was being written", counting the frames since the last look as lost.
  Drilled on the real `oa-feed` process: file size limit, directory removed, directory not writable at start
  (`crates/oa-feed/tests/os_faults.rs`). The existing seam test of a failing writer
  (`a_failed_write_is_a_persistent_failed_state_with_a_count`) covers ENOSPC.
- **The audit log.** Its failure refuses the command (`a_failing_audit_write_refuses_the_move_and_changes_nothing`,
  `sector_failures.rs`) and an alert end says `ALERT END NOT AUDITED` (kind 16). Unchanged.
- **Missing.** The engine is not told when the recorder fails (a separate process): `oa-feed` exits non-zero
  and its summary says so, and a supervisor must read that. A true full file system is only seam-tested.

## 4. Clock jump

- **Injection.** Seam: a step of 3,600,000 ms forward and 7,200,000 ms back is added to the wall clock the
  stamp reads at chosen cutoffs. Setting the clock needs root.
  (`a_seam_injected_wall_clock_step_changes_no_state_and_is_published_and_logged`)
- **What follows the host clock.** Nothing in the engine's decisions. The engine runs on sensor time. The
  drill shows the state digest of the stepped run equals the uninterrupted run's outside the 60 s the notice
  stands, and the picture equals it at every cutoff. A search of the session source for `SystemTime` and
  `Instant::now` finds them in the shell (`commands.rs`, the stage timing), the audit stamp and the
  processor inventory only; no alert, coast or age logic reads them.
- **Detects.** The shell compares the change of the wall clock with that of the monotonic clock over each
  cutoff. A disagreement over 1,000 ms (`CLOCK_STEP_LIMIT_MS`) is a step. The limit: a clock disciplined by
  slewing moves at most 500 parts per million (the limit of `adjtime` and NTP), 30 ms over the longest 60 s
  gap, and 1,000 ms is 33 times that. The step is rounded to 100 ms (`CLOCK_STEP_ROUND_MS`), since the two
  clocks are read a few milliseconds apart.
- **Display is told.** Kind 24, subject 1, forward or back and by how much, with `LOG TIMES NOT RELIABLE`
  (MSG-701), for 60 s.
- **Evidence.** A `HostNotice` (class 2) before the cutoff. The stamps after it carry the stepped wall time;
  the record says from where.
- **Missing.** NTS or any authenticated time source is later work; the engine does not set the clock. A step
  smaller than the limit, or a slow drift, is not seen.

## 5. Thread starvation

- **Injection.** Seam: a sleep between a cutoff and its frame (the engine was not scheduled).
  (`a_seam_injected_stall_makes_the_frame_late_and_the_display_is_told_until_it_catches_up`)
  Real spinners: not yet run. See Left.
- **Detects.** The frame is late when it is done more than one second after its cutoff
  (`FRAME_DEADLINE_NS`, the definition of `whole_nas_pace`: the deadline of a frame is the next second's
  cutoff). The lateness is rounded up to a whole 100 ms (`LATE_STEP_MS`) and capped at one day
  (`LATE_MAX_MS`). The shell measures it (`HostWatch::after_frame`), and the existing
  missed-deadline count and margin of the measurement tools use the same definition.
- **Contains.** The engine keeps processing; the frame is not dropped. It is told as late until three frames
  in a row are on time (`LATE_CLEAR_FRAMES`), when a record with value 0 clears it.
- **Display is told.** Kind 24, subject 2, `PICTURE LATE {ms} MS` (MSG-702).
- **Evidence.** A `HostNotice` (class 3) with the lateness, and one with 0 when cleared.
- **Measure under load.** `real_cpu_spinners_make_late_frames_detected_and_published` (ignored by default)
  starts 16 busy-loop shell processes, kills them by handle, and runs the engine for 60 cutoffs on the 2,000-aircraft
  dense load. It checks that every frame later than its deadline is followed by a published `PICTURE LATE`, and
  that a run with no late frame shows none. Measured on 18 Dec 2026 (after the 72-hour run ended) on the 30 GB
  development laptop, which was not quiet: the load average was 37 to 45 from other builds as well as the 16 spinners.

  | Run | Cutoffs | Late (over 1 s) | Worst frame | Shortest margin |
  |---|---|---|---|---|
  | 1 | 60 | 2 | 1,109 ms | -109 ms |
  | 2 | 60 | 0 | 937 ms | 63 ms |
  | 3 | 60 | 16 | 1,282 ms | -282 ms |

  The missed-deadline count and margin detect the starvation in every run in which a frame was late, and the
  display is told from the next frame (the assertion held in all three). The spread between runs is the point:
  on a host this loaded, the margin goes from +63 ms to -282 ms with the same engine, so the deadline cannot be
  met by the engine alone and the status is how the picture's lateness reaches the controller. The engine itself
  is not given a priority or an affinity here; that is a deployment setting (see Left).

## Pins moved by this row

- `docs/interface/vectors/kit/`: seven files added (`os_faults.scenario`, `os_faults_1.hex` to
  `os_faults_6.hex`); the scenario is the last in the list, so no existing scenario's frame numbers or files
  changed.
- `docs/operations/messages.toml` and `MESSAGES.md`: 659 messages (from 655), and one label (`panic`);
  `tools/gen_messages.py` reads `host_faults.rs` and `memory_guard.rs` for its constants.
- `docs/requirements/` (OA-REG-109 to 114, OA-DIF-042, OA-FEED-051), the hazard register's references on
  HZ-DISPLAY-004, HZ-EVIDENCE-001 and HZ-FEED-001 (none removed; 73, 127 and 103 of 160) and seven
  requirement-to-hazard files. 1,351 of the 1,400 safety requirements.
- `PRESENTATION_FRAME.md`, `CONFORMANCE_KIT.md`: kind 24 and the scenario row.
- `tools/oa-display-demo/tests/demo.rs`: the frames of the kit handed over and presented through the stream,
  58 to 64 (the six of the `os_faults` scenario, after the emergency-code scenario).
- `crates/oa-sealed/tests/targets.rs`: `ALLOW_COUNT` 174 to 177: three `seal-allow` comments (the recorder's two
  name checks, and the read of the process's own limits file in `memory_guard.rs`).
- The session's allocation check (`validation/oa-session-alloc-check`, 500 aircraft): unchanged at 8 calls, 107,120
  bytes, digest `118a6bfc...2460`. `tools/check_allocations.py`: PASS.

## Left

- Scheduling priority or CPU affinity for the engine on a loaded host: the drill measures the effect of load and
  does not change how the engine is scheduled.
- A supervisor that starts the engine again after a kill or a panic. None exists in the repository, and the
  service unit belongs to release packaging (`MEMORY_GUARD.md`).
- The engine is not told by the recorder when it fails.
- A cgroup memory limit is not probed at start.
- NTS or another authenticated time source.
