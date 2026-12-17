# Contributing

OpenATCA is software that would keep aircraft apart. Every change is held to that, whoever writes
it. This page says how to get a change in.

The project is looking for people who may later become maintainers. Maintainers are chosen from
contributors, by their record of changes and reviews here.

## Before you start

Read these, in this order:
1. [docs/STATUS.md](docs/STATUS.md): what works today, and its limits.
2. [docs/RULESET.md](docs/RULESET.md): the rules every change is checked against. Start with
   section S, safety behaviour. Its first rule is the one most changes are judged by: an unknown
   never looks safe.
3. The `README.md` of the crate you are changing, and the requirements it carries in
   `docs/requirements/`.

For anything bigger than a small fix, open an issue first and say what you plan. A change that
touches the safety-related chain (surveillance input, tracking, flight data, conflict alert,
MSAW, the alert display, or the data that configures them) needs that conversation before code.

## What a change needs

- **A requirement.** New behaviour is stated as a requirement in `docs/requirements/` before or
  with its code, written to [the standards](docs/assurance/STANDARDS.md). A test or proof names
  it with a `// REQ:` tag.
- **Tests that would catch a break.** In the safety-related crates, CI deliberately breaks each
  line you changed and checks that a test fails. A change whose tests still pass with its logic
  broken is not ready.
- **No new dependencies.** The shipped workspace uses no third-party crates (RULESET F1). The
  fuzzing workspace is the one exception, and it never ships.
- **No unbounded work on the real-time path.** No allocation after start and no loop without a
  bound (RULESET C).
- **No FAA data.** Never commit data received from FAA services such as SWIM, even a sample.
  Public sources with a licence that allows it are fine. Say which source in the commit.
- **No hold-out data.** Never use or add a path listed in `crates/oa-sealed/sealed_paths.txt`.

## Checking locally

CI is the authority. These catch most failures before you push:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p <the crates you changed>
cargo run -p oa-trace -- --root "$PWD"
cargo test -p oa-sealed --test targets
```

If you change anything under `docs/safety/hazard-log/`, also run:

```sh
python3 tools/test_hazard_log.py && python3 tools/hazard_log.py check
python3 tools/test_generate_safety_tables.py && python3 tools/generate_safety_tables.py
```

The hazard log is kept as one file per entry, so two changes that touch different entries do not
collide. A new requirement's assessment goes in `docs/safety/hazard-log/requirements/<class>/<ID>.json`,
where the class is `safety`, `non-safety` or `withdrawn`. A test link goes in the hazard's
`verification_refs` in `docs/safety/hazard-log/hazards/<id>.json`.

## Sign-off

Every commit carries a `Signed-off-by:` line (`git commit -s`). It certifies the
[Developer Certificate of Origin](https://developercertificate.org/): that you wrote the change,
or have the right to submit it under the project's licence. A contribution is under the
licence of the files it changes, as the License section of the [README](README.md) sets out.

Use your real name. Air traffic software has to show where every line came from.

## How a change lands

1. Open a pull request against `main`.
2. A maintainer reviews it against RULESET. A change to the safety-related chain is also
   reviewed by someone who did not write it.
3. Once approved, a maintainer lands it on `main` through the process in the
   [configuration management plan](docs/CONFIGURATION_MANAGEMENT_PLAN.md), section 5.1. Your
   authorship and sign-off are kept.

Reviews are direct. A change can be refused because it is clever where it could be plain, or
because it adds code the problem does not need. That is about the code, not you.

## Where to start

Open an issue saying what you would like to work on, or what you know well. The maintainer will
suggest something scoped to be finished without knowing the whole system.

## Security

Report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md). Do not open a public
issue for them.
