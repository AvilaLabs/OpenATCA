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
| Hung disk | | a call on the log's writer thread that does not return for the length of a test (`step_io::stall_point`), with the wait limit set short: a real hang needs a device that stops answering |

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
(`PRESENTATION_FRAME.md`, OA-DIF-042). Its subject says which: 0 restart, 1 clock step, 2 late, 3 the input
log's next file.

| Subject | Text | Message |
|---|---|---|
| 0 | `ENGINE RESTARTED - PICTURE ABSENT {s.t} S - REPORT TO TECHNICIAN` | 700 |
| 0, from a log that had stopped | `ENGINE RESTARTED - PICTURE ABSENT UP TO {s.t} S - REPORT TO TECHNICIAN` | 700 |
| 1 | `HOST CLOCK STEPPED FORWARD\|BACK {s.t} S - LOG TIMES NOT RELIABLE - REPORT TO TECHNICIAN` | 701 |
| 2 | `PICTURE LATE {ms} MS - REPORT TO TECHNICIAN` | 702 |
| 3 | `INPUT LOG CANNOT START ITS NEXT FILE - REPORT TO TECHNICIAN` | 841 |
| (start) | `START REFUSED: CANNOT RESERVE {n} BYTES FOR {t} TRACKS, ONLY {g} WERE GIVEN ({limit}) - REPORT TO TECHNICIAN` | 703 |

Each is made by the shell, which alone holds both clocks, and written to the input log as a `HostNotice`
record (tag 44: a class and a signed value) before the cutoff whose frame first shows it. The runtime
applies the record like any other, so a replay of the log gives the same status at the same frame, as it
does for the `INPUT LOG BEHIND` line. Restart and clock notices stand for 60 s of engine time
(`NOTICE_SHOWN_NS`: the longest receipt gap the session accepts, so a controller who looked away for a
whole gap still sees it). The late notice stands until three frames in a row are on time, and that of the input
log until the log is in a new file. A status that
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
- **Contains.** `resume` recovers the old log to its last whole, hash-linked record in the last of its
  files (none is changed), applies every record up to there to a new runtime and writes it to a new log, so
  the new log alone rebuilds the same session and the run goes on in it. No append-resume format was added.
  After the kill the log holds the cutoffs the disk took, which is the ones before the group commit's lag
  (OA-REG-078); the restart goes on at the cutoff after them. The state digest at the last logged cutoff is
  the uninterrupted run's, and the picture is the uninterrupted run's at every cutoff after. The full state
  digest equals it again once the 60 s notice has lapsed.
- **Display is told.** Kind 24, subject 0, the time absent, from the first frame after the restart (MSG-700).
  From a log that had stopped, the time since its last cutoff is more than the picture was absent, as the old run went
  on past it: the notice (class 4) says UP TO, or UNKNOWN when the clock was stepped back as well.
- **Evidence.** A `HostNotice` record (class 1 or 4) in the new log, `host notice 1 {ms}` in its evidence file; a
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
  A record of something that has already happened (a refusal, an expired take, an area that expired) refuses
  nothing when it is lost: it is counted on the strip, `ENTRY NOT AUDITED n - REPORT TO TECHNICIAN`, and the session goes on (OA-AUDIT-018).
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

## 6. A disk that hangs

The rule, and the requirement it ties to (OA-REG-115, with OA-REG-078, OA-REG-113 and HZ-EVIDENCE-001):

> The picture comes first, then the log. A step of a session with a person at it waits for the log's writer for
> at most 50 ms in a second of the clock, all its waits together. A log eleven seconds behind stops, and the strip
> says `INPUT LOG STOPPED n, ON DISK TO HH:MM:SS; REPORT TO TECHNICIAN` from the next frame. A run with nobody at
> it waits for the disk, and its log is whole. No wait on the writer is without an end: a call on the disk that
> does not return, with no error, stops the input log after at most ten seconds, and nothing waits on that writer
> again.

A full disk and a failing one answer with an error, and section 3 handles them. A disk that hangs answers
with nothing. The log's writer is one thread that runs every write and sync in the order the step handed them
over, so one call that does not return holds every wait behind it. Before this section nothing ended such a
wait in an engine build: the step that reached the lag limit (ten seconds not on disk) waited for room, the
command that waits for its own record waited for its sync and then for the audit sync, one after another, and
a full queue (1,024 items) held the hand-over. The picture was held for as long as the call took, which is for
ever.

- **Contained by.** `WRITER_WAIT` in `durable_sync.rs`: ten seconds, which is `CHANNEL_CUTOFFS` cutoffs at one a
  second, the time the lag limit is itself worth (the fsync p95 under load was 187 to 690 ms, so the limit is
  fourteen times the worst slow call measured). Every wait on the writer (for room, the hand-over to a full
  queue, a cutoff's sync, an audit sync) ends at the first of two things: the input's deadline, `WRITER_WAIT`
  after the input began, shared by all the waits the input makes so that they cannot add up past it; and the
  call the writer is on having run for `WRITER_WAIT`, so a step that reaches the lag limit behind a hung
  call, which has had its time already, does not wait for a second ten seconds. A job of audit rows makes
  several calls and says when it begins each (`CallClock`), so a long job on a slow disk is not taken for a
  call that hangs.
- **The share of a step** (`STEP_WAIT`, 50 ms). The clock is cut in seconds from the writer's start, and a paced run
  may wait 50 ms in each, whatever it waits for: room, the queue, a cutoff's sync, an audit sync. Two waits on
  either side of a boundary are the worst any one second holds, 100 ms. The step of the device session waits for none
  of these but room, at the bound; its commands are held by their records and not by the step (OA-REG-116). The figure is
  a twentieth of the second a frame has, and half of the lateness at which the strip says the picture is late
  (`LATE_STEP_MS`, OA-REG-111). A healthy disk's sync fits it (an audited append took p99 9.8 ms here); a slow
  disk's does not (the fsync p95 under load was 187 to 690 ms), and is then behind, not waited for.
- **Which run is which.** `console_log` (`operator.rs`), `recording_log` (`cli.rs`), `drive_log`
  (`whole_nas_commands.rs`) and `SessionLog::begin_rebuild` set it; OA-REG-115 names each program.
- **At the limit** the writer is given up: the failure is "the disk did not answer within 10s", the log stops
  through the path of any failed sync (`fail_writer`, kind 11), the step goes on and the log stays a prefix.
  The records the writer had not written are counted as not logged, as for a failed write. After the stop no
  later input waits on that writer at all (a hand-over or a wait on it returns at once).
- **A late return changes nothing.** The thread cannot be killed. The call that was left running may return
  after the stop, and the writer then publishes nothing and runs no item behind it: no count moves past what
  the stop reported, no record or evidence line queued behind the call is written. A write that was already in
  the call lands on the disk, so the file can be longer than the stop says by that one record and no more.
- **The close is bounded by the same limit.** `finish` waits for the writer for at most `WRITER_WAIT`, then gives
  it up, drops the thread's handle (the thread runs on detached and ends when its call returns, or with the
  process), and does not take the evidence file's lock when the thread may hold it (it tries it once). The stop
  line says whether the disk did not answer a call or did not finish in the time, how many records are known to
  be on disk and how many seconds of the session are not; the line after it counts the inputs with no record.
  The log is named among the files that did not answer, so the manifest has a `close_incomplete` line for it
  and no completion marker is written.
- **Detected by.** The wait itself, and for a command that does not wait (one that is not at a cutoff and
  shows as recording) the ticket's poll: a ticket whose sync is behind a call that has run for the limit fails.
- **Evidence.** The stop line in the evidence file ("the disk did not answer within 10s (waiting for the log's
  sync)"), written when the log closes: the step does not write to the disk that hung.

The table is of an unpaced run, but for its plain cutoffs and audited commands, which wait for nothing in either.

| Hang in | Input that waits | What it waited (limit 2 s in the test, the call held for ever) | Test |
|---|---|---|---|
| log write, log sync, audit sync | a plain cutoff, at the lag limit | the rest of the limit after the call began | `a_hung_log_write_...`, `a_hung_log_sync_...`, `a_hung_audit_sync_ends_every_kind_of_wait_...` |
| the same | an operator step (waits for its own sync, then the audit sync) | the limit | the same |
| the same | an audited command (a ticket, no wait) | none; its ticket fails at the limit | the same |
| calls of 1.4 s, 1.4 s and 4 s in a row, limit 4 s | an operator step | the limit (4 s), not the 6.8 s of the calls | `slow_calls_in_a_row_that_together_pass_the_limit_end_at_the_limit_not_at_their_sum` |
| log sync at close | `finish` | the limit, the call being held for ever | `a_hang_at_close_is_given_up_at_the_limit_and_the_close_says_so` |
| log write, queue full | a console line | the limit; in a paced run its share of the second | `an_unpaced_full_queue_behind_a_hung_write_ends_at_the_limit`, `a_full_queue_behind_a_hung_write_stops_the_log_and_no_line_waits_past_its_share` |
| log write, log sync | an operator step of a paced run | its share of the second, and the log goes on behind to its bound | `an_operator_step_of_a_paced_run_waits_for_its_share_and_the_log_goes_on_behind_to_its_bound` |
| log sync, 2 s, limit 10 s | an operator step | 2.02 s, and the log does not stop | `a_two_second_stall_is_waited_for_and_does_not_stop_the_log` |

  After each stop the next four inputs (a step, an operator step, an audited command, a console line) took under
  half the limit. A call that returns late: `a_call_that_returns_after_the_stop_changes_nothing` and
  `a_write_that_returns_late_lands_alone_and_moves_no_count`, where the held call is let go by the test and not after
  a time. These tests tell what waited from what did not by a factor and not by milliseconds: a wait ends at the limit
  (2 s) or not at all (the bound is 7 s, short of the engine's own ten, and the call is held for a day), an input that does not wait is bounded at
  half the limit and takes a few milliseconds, and where a sum of waits is told from the limit the calls are
  chosen so that the sum is 1.7 times it or more. Unchanged bytes without a stall:
  `without_a_stall_the_bytes_are_the_same_whatever_the_limit` (log, evidence and entry audit chain).

- **What is left, and is not bounded here.** What follows is for a session that does not defer its entries (a
  script, a replay, a run of `main.rs`, and the device session of an older build). The device session defers, and
  for it the two bullets below that name the step are not live behaviour: its step makes no call on the chain, the
  log or the evidence, and the disk limit of ten seconds bounds the input log's own writer and nothing a picture
  waits for (see the entry record off the step thread, below).
  - The entry audit append runs on the step thread (`entry_audit.rs`, under the process-wide chain table's lock,
    with `stall_point("audit-write")` in front of the write). A deadline cannot interrupt a write in progress,
    so a hang in that write holds the command that makes the record, and the step that runs it, for as long as
    the call lasts. Drilled to one stall (`a_stalled_audit_write_holds_the_audited_command_...`), not bounded.
  - An operator step of such a session still waits, for up to the limit, for its own record and the audit sync
    before its frame is published. A picture held for ten seconds is still too long, which is why the device
    session does not run this way.
  - After the stop, the audit sync of an audited input is not made (the writer is given up and the step does not
    sync on its own thread): its record is written and not synced, and the command was already shown as
    accepted or refused by the audit rule of the time.
  - A write that hangs in the kernel in uninterruptible sleep keeps its thread until the device answers; the
    thread's file stays open until then.

### What a stopped log leaves behind (OA-REG-078)

A log that stops because the disk is only slow is the designed result of the rule above, so its traces have to be
right. `log_stop.rs` holds the one form of the stop, a line with the records kept, the inputs not logged, the last
second on disk, the second of the stop and the reason, and everything that states a stop uses it.

| What happened to the session | What is on disk |
|---|---|
| It closed | the line in the manifest, `CLOSED_LOG_PARTIAL` in place of `COMPLETE`, `<log>.stopped`, the journal's row |
| It was killed | `<log>.stopped`, without the count of inputs not logged |
| It was killed and the stop file could not be written | the operator journal's row, handed to the disk once the file has failed or taken ten seconds |
| It was killed and neither was written | the entry chain, when it has commands of more than 12 cutoffs after the log's last |
| It was killed soon after the stop, or nobody entered a command | nothing: no trace at all |

- **The thread.** The stop file is made, written and synced, with its folder, by a thread of its own (`log-stop`),
  because the log's writer may be the one in a call that does not return. A step starts it and looks at where it
  stands, and waits for nothing. A write that failed is tried again after ten seconds. The close waits for it last,
  inside its one deadline, except that a write which has just begun has half a second whatever is left: a close can
  pass its limit by that half second.
- **Who reads it.** `replay-log`, the bundle's export (which refuses the run) and `resume` (`Resumed::stopped`). The
  first two also take the entry chain's word where nothing states the stop. A chunk of a rolling log is read with the
  folder's `stopped.txt`.
- **What a replay may say.** What is written. Of a command with no outcome in the log it gives the record and the
  refusal the chain has with the same position, action, target and time, and where there is no refusal it says that the
  outcome is not known: a refusal may have been lost with the machine, and nothing in the files can show that.
- **What is not covered.** A crash after a stop can leave no trace at all: the stop file and the journal's row are each
  written by a thread, on a disk that is by then slow or hung, and until one of them is there only the entry chain can
  show the stop, when enough was entered after it. A log put in another folder by `--input-log` has its stop file
  beside it, but the manifest, the journal and the chain are in the output folder and are not looked for there; the
  replay names each file it did not find.

### The entry record off the step thread (OA-REG-116): on in the device session

A session that has logged `DeferEntries` (the device session logs it itself, before its first cutoff; scripts, replays and runs of `main.rs` do not, and stay as the bullets above describe them) admits a controller's entry at its step and does not wait for the
chain. The record goes to a fixed outbox (64 entries, 256 rows) and a writer thread appends it; the chain's
checkpoint moves only through the logged `ChainFlush`, and the entry takes effect through the logged `EntryApply`
once the flush that holds its record is synced, so the replay appends the same rows at the same log positions.
The step makes no call on the chain, the log or the evidence file and makes no wait on the writer.

- **One batch of rows, one critical section.** A writer takes the chain's path first; only then does it check
  that its thread is still wanted and which rows have no result, read the chain's position, add the loss tally
  ahead of its row, append up to 64 rows with one write and one sync, and publish their results; the path is
  freed last. A batch that fails is rolled back and tried once more; failing again, its rows are lost and
  counted. The input log's thread and the
  fresh thread both go through `entry_audit::append_rows`, so a row is either published or still inside the call
  that holds the path, and "not written" always means the record is not on the chain. A call that does not
  return holds the path; the other writer waits half a second, leaves its row without a result and tries
  again, and the entry is refused at its time (five seconds from admission) or, once the call has run for the
  call limit, at once. When the call returns the record is on the chain once, as requested, with the refusal
  behind it.
- **A fresh writer** takes the rows when the log's writer cannot (the log stopped, or a call on it has run
  for its limit). At most two threads that have not returned are left behind (`MAX_HUNG_THREADS`), the log
  writer's among them; past that an entry is refused at once and no thread is started.
- **The loop waits on the writers, not on a clock.** The writers ring a wake (`loop_wake.rs`: a local socket
  pair, one byte, coalesced, never blocking) when a row result is published, when a cutoff becomes durable and
  when the log fails. The operated console's loop waits on the input device and the wake together
  (`EvdevInput::read_record_or_wake`) for at most the idle pass (25 ms) or the nearest deadline of the
  entries (`entry_deadline`: an entry's time limit, the end of the wait for a chain call, the end of an item's
  time on the log's writer, the retry of rows left on a busy chain), and the runs of `cli.rs` and the console's
  close wait the same way (`FileLog::drain_entries`, `drain_recordings`). No loop sleeps for this. A ring that is
  lost or early costs one look at the state, which the loop always reads for itself; `a_loop_whose_wake_is_never_rung_...`
  runs every entry through with the rings muted. The console's old ticket path (`recording`, `poll_recordings`,
  `patch_settled`) still serves a session that does not defer (a script); with the deferral on, which the device
  session has, it has nothing to do for the records the outbox takes.
- **Measured in the console's loop** (the real `SessionRunner` and input log, 60 entries on one runner, the
  loop's pass without the display, in the test build; milliseconds from the NEXT that carries the entry to the entry shown as
  accepted; one run, this laptop's disk, where one durable append took p50 3.9 ms, p99 8.5 ms at idle and
  p50 4.0 ms, p99 9.8 ms with the spinners; a NEXT with no entry is the base):

  | Load | NEXT, no entry | today: step (holds for the record) | deferred: step | deferred: wait after the step |
  |---|---|---|---|---|
  | idle | p50 27.2, p99 32.7 | p50 40.6, p99 49.1 | p50 33.6, p99 39.8 | p50 0.06, p99 3.6 |
  | 16 spinners | p50 65.8, p99 134.1 | p50 78.7, p99 210.8 | p50 81.9, p99 180.0 | p50 0.0, p99 2.0 |

  Today the step is held for the record: the NEXT takes the disk's time on top of its own. With the deferral the
  step admits the entry (about 6 ms over a NEXT with none, at idle) and the disk's time is spent after it,
  while the loop serves the display. The p99 of under 100 ms with sixteen spinners is not met, and the entry is
  not why: a NEXT with no entry at all takes p99 134 ms there, the step starved of its processor. What the
  deferral adds after the step is under 4 ms at p99 in both loads. The earlier test-loop figures (idle p50 14.1
  against 11.8 ms, p99 17.1 against 13.5 ms) carried a 5 ms and a 1 ms polling sleep in that test's loop and an
  extra whole step to carry the settle; the console settles with `FileLog::settle_due` and waits on the ring,
  and the wait after the step is 0.06 ms at p50. Other runs of the same measurement moved the idle figures by
  a few milliseconds and the spinners' p99 by tens, which is the machine's load and not the code's.
- **Measured again at the switch** (the same loop and test, run twice on the final code, this laptop under its
  normal load, then with sixteen busy threads; milliseconds from the NEXT that carries the entry to the entry shown
  as accepted, 60 entries a run, the median and the largest of the run; the key is the one that enters the line,
  and the loop takes it at once, so the time is the NEXT's). Reproduce with `cargo test -p oa-regional-session
  --lib -- --ignored operator_loop_entry_times --nocapture`, with `CARGO_BUILD_JOBS=3` under the memory guard.

  | Load | no entry, median / largest | today (the step holds for the record) | deferred, the whole to accepted |
  |---|---|---|---|
  | normal, run 1 | 18.0 / 23.2 | 34.6 / 37.3 | 25.5 / 30.4 |
  | normal, run 2 | 18.0 / 22.9 | 37.1 / 72.9 | 29.6 / 50.6 |
  | 16 spinners, run 1 | 69.1 / 111.5 | 70.0 / 143.1 | 83.0 / 195.3 |
  | 16 spinners, run 2 | 44.1 / 155.3 | 79.8 / 181.1 | 89.6 / 159.4 |

  Under normal load the deferred entry is accepted about 8 ms sooner at the median (the step no longer holds for
  the record). With sixteen busy threads the deferred median is 6 to 13 ms above today's, which is about the spread
  between two runs of the same case (today's own two medians differ by 10 ms), and the largest moves with the
  load as the no-entry column does. A controller would not notice either way: every figure is under a fifth of a
  second.
- **What the console shows, and when.** An entry shown as "RECORDING, NOT YET ACCEPTED" is shown as accepted or
  refused when the loop settles it (`SessionRunner::show_resolved`): the row is a redraw of the present state
  with no frame stepped and no cutoff added, so the recording has no extra step in it. A display on the interface
  learns of the final state at the next frame, because console entries are published with frames
  (`presentation.rs`); changing that would be a change to the interface.
- **Where the extra 6 ms of a step with an entry goes.** Measured in the same loop (`where_the_step_with_an_entry_spends_its_time`,
  ignored, one run, idle): a NEXT is p50 29.3 ms with no entry, 34.6 ms with a deferred entry and 42.7 ms with
  today's entry. The stages that differ are the controls redraw's digest (2.99 ms with no entry, 7.53 deferred,
  7.34 today), its raster (0.40, 1.03, 1.09) and the apply of events (0.02, 0.06, 0.34). The ~5 ms is the redraw
  an entry makes of the controls, which any entry causes; the deferral itself adds about nothing to the step.
- **The families.** A family's own record is queued, not appended, in a session that defers
  (`entry_held.rs`). The append says what it came to: `Recorded { sequence }`, `Queued` or `Failed`, so each site
  states what it does when its row is queued. A command that hides or changes something is applied in two
  passes that run the family's own code: pass 1, at its logged input, checks it on a trial copy and queues its
  record; pass 2, at the logged input after the record is on the chain, runs the same code with the sequence the
  chain gave and takes effect only if it builds the record that was admitted (otherwise the command is
  refused). The rule for the chain: every record that says "result accepted" and whose command did not
  take effect (the time ran out, the session restarted, a later command took effect first, the table
  changed) is followed by a refusal record of that command; the accepted record stays as it was written. Two commands on one table are taken one at a time, because pass 1
  works on a copy: the second is held as entered, unchecked, with no row, and is checked and queued inside the
  input that applies or refuses the first, so a replay does the same; its time limit counts from its own
  admission. A command that takes effect at once refuses every earlier command on its subject that is still held,
  planned or not, inside its own logged input ("A LATER ENTRY TOOK EFFECT FIRST; ENTER IT AGAIN"): one held
  behind it was checked against a table it has since changed and could undo it (for alert control the subject
  is the whole table, since a group or an area can cover a pair). A restart refuses the held commands that were
  never checked first, so it queues no record for a command it only refuses. A record is at most 2,048 bytes
  of details (the largest record of a family's command is an area inhibit of 32 vertices, about 1,030 bytes);
  an end record that finds no room is kept and tried at the next frame and counts nothing lost.
  A command that brings a warning back never waits and is never refused for the disk: the three end
  records (a terrain aircraft inhibit, an emergency acknowledgment and a pair suppression that ended) and a
  controller's removal of a suppression, inhibit or acknowledgment take effect at their own logged input and
  their rows go to the outbox. A row lost at the flush is counted in the gap marker, and says so to the
  controller ("... TAKEN EFFECT, NOT RECORDED; REPORT TO TECHNICIAN") or, for an end record, on the strip
  ("ALERT END NOT AUDITED", which keeps its meaning). Sizes (test build): a row 976 B, an entry 1,104 B, so the
  table and the outbox are 332,800 B in all (256 rows, 64 entries, 256 end keys), under 1 MiB; the bounds
  of 64 entries and 256 rows are unchanged, a held command takes an entry and no row until it is checked, and
  the notices (at most 64) and the display list (at most 128) are bounded.
- **Which commands wait and which do not.** The rule: anything that restores or adds a warning, or takes
  authority away, takes effect at its own input and is never refused for the disk; anything that hides, or
  gives authority, waits for its record; everything else waits too. By family:

  | Family | At once (record queued behind it) | Waits for its record |
  |---|---|---|
  | Alert control | removal of a suppression, inhibit or acknowledgment; the three end records | a suppression, inhibit or acknowledgment |
  | Holds | none | every hold, change and withdrawal |
  | Sectors | none | every sector move |
  | Special use areas | a status ACTIVE (it restores the restriction; it also refuses an INACTIVE held for the same area); an expiry (queued like an end record) | a status INACTIVE |
  | Sign-in | a sign-out (it takes authority away; it refuses a sign-in held for the position) | a sign-in, a relief offer and acceptance (the outgoing controller stays responsible until it takes effect) |
  | Live view | none | every range, centre and profile change |
  | Track control | start, start at a point, withdraw, hold for release, void time, an auto-acquisition area on | drop, suspend, free, coast, tag, release, release time, an area off |

  A drop ends the flight's association and takes its data off the target, so it hides and waits like a suspend
  or a free; no other position gains or loses anything by its being early. A start that takes effect refuses a
  held drop, suspend or free alike.

  The subject a command takes effect on, for the refusal of what is held before it, is the whole table for alert
  control, holds, sectors, live view and track control, the area for a special use area and the position for a
  sign-in. A command that takes effect at once refuses what is held on its subject before it. One that is
  refused cancels what the same position holds on its subject, and no other position's, in its own logged
  input ("A LATER ENTRY CANCELLED IT; ENTER IT AGAIN IF STILL WANTED"): it is checked against a table the held
  command has not changed yet, so a refused start would otherwise let a held suspend land after the controller
  asked for the block back, and a refused sign-out would let a held sign-in leave signed in someone who had
  signed out. A record that is longer than a row (the chain takes details up to 20,480 bytes, a sector move of 128
  sectors is the largest) is held whole in a box allocated at the defer, at most 16 boxes, each long record in the
  outbox counting twice for its plan; a command that does not fit is refused as it would be today, none is
  refused that the family accepts today (a test per family builds its largest command). A sign-in receipt that
  the console needs after the record is on the chain goes to it on a side channel of the table (`done`, not part
  of the state, bounded by the display list) and is shown with the row. A sector move that waits shows no
  summary lines of its own until it takes effect.
- **The refusal record** (OA-REG-082, an entry refused at a limit) is a chain of its own in its own file, not a
  logged input and not in the outbox. It goes to the disk on a thread of its own (`refusal_writer.rs`) with a
  queue of 64; the console row is drawn at once. A record the queue cannot take is lost, counted, and said on
  that refusal's row at the first and at each doubling of the count ("REFUSAL NOT RECORDED; REPORT TO TECHNICIAN"). A record the disk refuses is counted on
  the thread and the loop shows one console line for it, at the first and at each doubling of the count
  ("REFUSAL NOT RECORDED; REPORT TO TECHNICIAN (n SO FAR)"), not one per record. The close waits for the writer for at
  most the entry drain limit (30 s), counts what is then still not written as lost, and tells the technician
  on the terminal and as `refusal_audit_lost` in the manifest. The file's check that it holds no record at the
  start is made on that thread, so the step makes no call on the disk for it.
- **The alert is on no disk's path.** `a_new_alert_and_the_end_of_a_suppression_show_and_sound_in_their_own_frame_with_any_disk_hung`
  runs two aircraft into conflict and an area suppression to its end with nothing hung, then with the entry
  chain, the input log and the evidence file each hung in turn and all three together: every frame is
  published inside a step's slack and shows the same alerts, sounds and suppressions as with nothing hung, so
  the start, the drawing, the sound and the end of a suppression are in the frame they are in anyway.
- **No inline append.** `entry_inline_tests.rs` walks the module tree and lists every call of the inline append
  that is not in a test, with why each is allowed (a session that does not defer, a deferred chain refusing it
  at the file, the quarantine release, an expired take, the refusal record's own thread); a new caller fails it.
- **Always an input log, and the deferral logged by the session.** The device session logs `DeferEntries` once,
  after its entry chain is set and before its first cutoff (`init_runner_with_holds`, `Loaded::defer_entries`); it
  is not a setting, and a session with no log to record in does not start. A device session with no `--input-log`
  writes `session.oalog` in its output directory, says so on the terminal, and does not start if it cannot create
  it. The sessions that defer are the device sessions; scripts, replays and runs of `main.rs` stay inline, and so
  do the logs written before this build. A second `DeferEntries`, or one with anything held or waiting, is refused
  by name and changes nothing, live and in replay (`a_second_deferral_is_refused_by_name_...`). The console has no
  resume; the library's `resume` keeps the mode its log's own records give (`a_resumed_log_keeps_the_mode_...`).
- **One archive writer for the console's own files** (`archive_writer.rs`). The frame files (with their `sync_all`),
  the rows of `frames.log` and the ring's removals, the spill of the operator journal's window and the preferences
  at a sign-out were written on the loop thread, so a file that did not answer stopped the picture. They are
  handed to one writer thread through a queue of 4,096 items and 64 MiB of frames (nine frames of the largest
  scope, 6.7 MB each), in the order the loop gives them. A healthy disk gives the same directory, `frames.log`,
  journal and manifest hashes as before (`archive_writer_tests.rs`, pinned from the code before the change). A
  frame the queue cannot take, or the disk refuses, is not written: counted with its first and last sequence,
  told on one console line at the first and at each doubling, marked `file_not_written` in its row of `frames.log`
  when that can be written, and in its row of the manifest while it is in the ring (the sequences are kept from the
  failure until the row is written or lost, which is no more than the ring and the queue hold, so a burst of failures
  as long as the session forgets none). A frame's row and the removal of its two files are one job: the files go once
  the row is on disk, and stay, counted in `frame_files_not_removed`, when the row is lost or the queue cannot take it. A script session, which runs as fast as it is driven and has no picture to keep live, waits for room in the queue
  (at most ten seconds, the log writer's limit; a wait that runs out is the last, and the session goes on as the device
  session does) and loses no file to its speed. The journal's window is not overwritten before its spill is on
  disk (at most five eighths of it is handed over at once); when a spill does not return the window fills, the
  entries that no longer fit are counted and told, and the engine, the picture and the audit chain go on. The
  preferences are written after the sign-out took effect, beside the file and renamed, so a sign-in that reads
  while a write is under way gets the last whole file; a write that fails or is not answered is told on the
  console and at the close.
- **The close ends within `CLOSE_LIMIT` (75 s).** The close runs on a thread, with a watcher. Its waits have the first
  50 s: the entry drain (30 s at the most), the input log's close (the writer, 10 s, and the evidence and durable-line
  files, 10 s more: 20 s at the most) and the archive writer (10 s) each end at their own limit or at the 50 s,
  whichever is first, so they do not add up past it. The calls on the files after them have the next 12.5 s, and the
  last 12.5 s (a sixth) is kept for the manifest and the marker. A close that is not finished at 62.5 s is given up:
  the watcher writes a manifest that says the record incomplete, and a manifest that does not return ends the close at
  75 s. After two seconds the terminal says `CLOSING: STILL WAITING FOR ...` (the display is closed by then; it is said
  of a healthy slow close too, and the wait may end the next moment). What does not answer is named (`CLOSE
  INCOMPLETE: ... DID NOT ANSWER` on the terminal, a `close_incomplete` line in `manifest.tsv` for each; the line says
  `did not answer`, or, in the manifest of a close given up, `did not answer; the close was given up after N s`,
  and never a time that was not waited), the files written so far stay, and no `COMPLETE` marker is written. A close
  with nothing hung writes the same files in the same order, byte for byte
  (`a_healthy_close_gives_byte_for_byte_...`), and adds one manifest line, `input_log`, with the log's file name, its length in
  bytes and the SHA-256 of its first 64 KiB and its last 64 KiB (all of it when it is 128 KiB or less), so that the
  close reads at most 128 KiB of a log that may be 4 GiB (the plain log's cap) and a healthy long session does not
  spend its close reading its log back. The line names the log; it is not a check of the log's contents, which the
  replay and the entry chain are (a change between the two ends is not seen by it).
- **A session that ends in an error closes the same way.** The device session's loop error, the inventory error and
  the script session's error all go through the one close with no identity: the entries, the input log and the
  archive writer are waited for within the same limit, the journal is written to `operator.tsv` inside the gate, and
  no manifest is written. The frames still queued behind the writer, the rows of `frames.log` and the journal's
  spill, which are the evidence nearest the failure, are on disk when the error is returned or the limit says why
  they are not (`a_session_that_ends_in_an_error_has_its_queued_frames_...`, with a writer slow for a second, and
  with the frame files hung for good). What the close left out is said as the close of a session that names itself
  says it (`CLOSE INCOMPLETE: <names> DID NOT ANSWER` on the terminal, from one function) and is in the error the
  session ends with, after the session's own error, which stays first: the names, the number of archive items not
  written, and a journal that could not be written. The log's error and the records' are both kept.
- **After the close.** `oa-audit-verify` and the replay list the commands recorded and not applied, with the reason.
  Whether a session closed normally is the durable line, and, where a `manifest.tsv` sits beside the log and is this
  log's, its `COMPLETE` marker and no `close_incomplete` line. A manifest is this log's when its `input_log` line
  names the log's file and holds the log's length and the hash of its two ends (`-` and `-` where the close was
  given up before it could take them; at most 128 KiB are read, and this names the log without checking it); a manifest of another session, or of other bytes under the same name, is not read and the durable
  line alone decides.
- **What the loop thread touches.** `loop_files_tests.rs` lists every line in the code the loop runs that reaches a
  file, and with what part of the session it belongs: the start (the files the run was given, the output
  directory, the log's creation), the close, a writer's thread, or a path the device session does not take. The
  list of what the loop makes while a session runs is empty. Not covered by it: the console's output to the
  terminal (a refusal line is written to standard output), which is not a file of the record, and the log's
  group-commit writer, which if the system gives no thread leaves the sync beside the step as before.
- **The real loop with each file hung** (`operator_hung_tests.rs`): the console's own loop with a real input log,
  the deferral the device session logs, and each of the frame files, `frames.log`, the journal's log, the entry
  chain, the input log's sync and write, and the evidence hung for good, in turn and all together, against a
  healthy run of the same actions: every step takes what the healthy one took (within three times and a second, the
  second being what a loaded machine adds and a loop held by a file would exceed by ten), the frames (their digest, which
  holds the alerts and the strip, and the scope's pixels) are the healthy run's, every frame, once, whatever the load.
  Two things in a frame depend on the machine and are held still in the test: the time the display's report says it
  took (a given value in place of the clock's) and the strip that says the input log is behind (raised only past a
  thousand cutoffs not on disk, which these runs do not reach, in place of two; a hung input log is still stopped and
  told after the frames, which is the design). An entry is accepted when only a file behind the archive writer or the
  evidence hangs and is refused with the disk's reason inside its limit when a file of its record hangs, and the
  close ends inside its limit and says the record incomplete. A suppression and a restore
  of a warning are not made through the console in these runs (the test sessions have no conflict-alert preset);
  they are drilled with every file hung in `a_hung_chain_delays_no_frame_refuses_the_suppression_and_never_holds_a_warning_back`
  and `a_new_alert_and_the_end_of_a_suppression_show_and_sound_in_their_own_frame_with_any_disk_hung`.
- **Left.** The terminal output above. A write that hangs in uninterruptible sleep keeps its thread until the
  device answers; the writers' threads that have not returned are left, not joined, and the close names them.

## 7. The engine goes silent

The classes above leave the engine alive enough to publish and to say what is wrong. A hung step, a killed process or a
dead link or bridge leaves nothing to say it with: no frame comes, so no status comes, and the engine's picture-frozen
status (kind 1) is a status of a frame that is not there. Without a rule in the display, the screen goes on showing the last
frame, and a controller works from an old picture that looks live. The rule is the display's own
(`PRESENTATION_FRAME.md` section 8, OA-DIF-046 to OA-DIF-048, messages 740 to 742; hazard HZ-DISPLAY-004).

- **Injection.** Real, with no privilege: `kill -9` of the engine, or `kill -STOP` of it, with a display on the stream; a
  display of the bridge page whose engine or bridge is then stopped. The kit drives the same rule with no waiting: its `wait`
  steps move the clock it gives the display (`silence_stated`, `silence_after_first_frame` and the others). The engine's
  own process is not needed, which is the point: the display must keep the rule with the engine gone.
- **Detects.** The display, by its own monotonic clock, from the arrival of the last new frame: silent when the age reaches
  the limit, which is that frame's `frozen_limit_ns` when it is positive and under 5 s and 5 s otherwise (a frame can make it tighter, never looser). A frame with the sequence of the newest, and a
  frame that does not decode, are not new. The engine detects nothing here: it is the one that has stopped, and a report
  cannot say it.
- **Contains.** The display keeps the last picture, since the last known positions are still useful, and moves, extrapolates
  and re-ages nothing; it starts no sound from the old frame. It does not blank the screen.
- **What the controller sees.** A band across the top of the picture, over every other layer, in the alert colour:
  `PICTURE NOT UPDATING - NO FRAME FOR 7.9 S - REPORT TO TECHNICIAN` (740), the age counting on as the display is asked, from the
  moment the limit is reached and within 250 ms. The display that has had no frame at all says `NO PICTURE - NO FRAME RECEIVED -
  REPORT TO TECHNICIAN` (741). An entry the controller makes while the band stands is shown in a second line of it as
  `ENTRY NOT CONFIRMED - NO ANSWER FROM THE ENGINE - CHECK THE RESULT WHEN THE PICTURE RETURNS` (742): the engine answers an entry
  in a frame, none can come, so the display does not show recording or accepted. The first new frame takes the band away, and
  an answer to an entry that the engine did take comes in that frame and is shown as any answer is.
- **Evidence.** None in the engine's log: the display's silence is not an engine event, and a silent engine has no log of
  it. The kit's output holds the three checks; the page's rule is checked against the same vectors
  (`docs/interface/vectors/silence.txt`).
- **Drilled for real** (`crates/oa-display-bridge/ci/test_page_silence.mjs`, in CI): the demonstration engine with its page open
  in a browser is stopped with `SIGSTOP`, and later killed. On the development laptop the notice came 5.06 s and 5.11 s after,
  lay over everything else on the page, counted its age on and showed an entry as not confirmed; the last picture stayed as it was
  drawn, and the first frame after `SIGCONT` took the notice away.
- **Missing.** The kit reads what the display says it shows and cannot see that the band is
  over every other layer; that is checked at the screen. An entry sent during silence may still reach an engine that
  recovers, and is then applied and answered in the first frame after; the controller is told to check, and the engine does
  not tell a stale entry from a fresh one (that is the entry's own check against the current frame, `ENTRY_REQUEST.md`).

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

- The 33 s input. A run of `a_stalled_log_write_does_not_hold_the_step` with a stall of 10 s and a limit of 5 s,
  under about 320 busy-loop processes (four arenas of 80), once had a cutoff take about 33 s. It was seen once,
  and 300 later runs at 16 or fewer spinners did not show it again. It is unexplained: one stalled call on the
  writer adds one stall to a wait and no more (section 6), so three 10 s stalls plus 3 s of load would have
  needed three armed calls, and the test armed one. What the 10 s bound now does about any such wait: no wait
  on the writer outlasts it, whatever its cause, and the log is stopped with the reason named, so the next
  time it can be seen in the stop line instead of as a silent 33 s.
- The entry audit append on the step thread, and the operator step's wait for its record and its audit sync
  (section 6) remain for a session that does not defer its entries (a script, a replay); the device session defers
  and the picture is not held by them.
- Scheduling priority or CPU affinity for the engine on a loaded host: the drill measures the effect of load and
  does not change how the engine is scheduled.
- A supervisor that starts the engine again after a kill or a panic. None exists in the repository, and the
  service unit belongs to release packaging (`MEMORY_GUARD.md`).
- The engine is not told by the recorder when it fails.
- A cgroup memory limit is not probed at start.
- NTS or another authenticated time source.
