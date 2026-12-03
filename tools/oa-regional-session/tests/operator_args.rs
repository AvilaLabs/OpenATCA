//! The console's option parser: every option alone, doubled, and in each forbidden or
//! incomplete combination, with the exact refusal text.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::operator::{parse_args, ConsoleMode};

const PIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const REPLAY_ONLY: &str = "--replay-log takes only a model source and --check-evidence";
const DEVICE_WITH_SCRIPT: &str = "--script cannot be combined with device options";
const BOTH_MODELS: &str = "choose one model source only";

fn parse(args: &[&str]) -> Result<(), String> {
    let owned: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    parse_args(&owned).map(|_| ())
}

fn dup(option: &str) -> String {
    format!("unknown, duplicated or misplaced option: {option}")
}

// REQ: OA-REG-077
#[test]
fn every_option_alone_doubled_and_in_each_forbidden_or_incomplete_combination() {
    let run = ["--input", "i", "--out", "o", "--synthetic-model"];
    let device = [
        "--drm",
        "d",
        "--tty",
        "t",
        "--connector",
        "3",
        "--input-device",
        "e",
    ];
    let cat = |parts: &[&[&str]]| -> Vec<String> {
        parts
            .iter()
            .flat_map(|p| p.iter().map(|s| (*s).to_owned()))
            .collect()
    };
    let mut cases: Vec<(Vec<String>, Result<(), String>)> = Vec::new();
    let mut add = |args: Vec<String>, expect: Result<(), &str>| {
        cases.push((args, expect.map_err(str::to_owned)));
    };

    // Accepted shapes.
    add(cat(&[&run, &["--script", "s"]]), Ok(()));
    add(cat(&[&run, &device]), Ok(()));
    add(cat(&[&run, &device, &["--idle", "1"]]), Ok(()));
    add(cat(&[&run, &device, &["--idle", "300"]]), Ok(()));
    add(
        cat(&[&run, &device, &["--idle", "5", "--idle", "6"]]),
        Ok(()),
    );
    add(cat(&[&run, &["--script", "s", "--input-log", "l"]]), Ok(()));
    add(cat(&[&["--replay-log", "l", "--synthetic-model"]]), Ok(()));
    add(
        cat(&[&[
            "--replay-log",
            "l",
            "--synthetic-model",
            "--check-evidence",
            "e",
        ]]),
        Ok(()),
    );
    add(
        cat(&[&[
            "--replay-log",
            "l",
            "--snapshot",
            "m",
            "--check-evidence",
            "e",
        ]]),
        Ok(()),
    );
    add(
        cat(&[&[
            "--input",
            "i",
            "--out",
            "o",
            "--script",
            "s",
            "--snapshot",
            "m",
        ]]),
        Ok(()),
    );
    add(
        cat(&[
            &["--input", "i", "--out", "o", "--script", "s"],
            &[
                "--issued-package",
                "p",
                "--issued-manifest-sha256",
                PIN,
                "--processor-id",
                "7",
            ],
        ]),
        Ok(()),
    );

    // Each option doubled, same value and different value.
    let doubles: [(&str, &[&str]); 6] = [
        ("--input", &["--input", "i", "--input", "j"]),
        ("--out", &["--out", "o", "--out", "p"]),
        ("--script", &["--script", "s", "--script", "t"]),
        ("--input-log", &["--input-log", "l", "--input-log", "m"]),
        ("--drm", &["--drm", "d", "--drm", "e"]),
        ("--tty", &["--tty", "t", "--tty", "u"]),
    ];
    for (name, twice) in doubles {
        let err = dup(name);
        add(cat(&[&run, &["--script", "s"], twice]), Err(&err));
    }
    for (name, twice) in [
        ("--connector", ["--connector", "3", "--connector", "4"]),
        (
            "--input-device",
            ["--input-device", "e", "--input-device", "f"],
        ),
    ] {
        let err = dup(name);
        add(cat(&[&run, &["--script", "s"], &twice]), Err(&err));
    }
    let err = dup("--replay-log");
    add(
        cat(&[&[
            "--synthetic-model",
            "--replay-log",
            "l",
            "--replay-log",
            "m",
        ]]),
        Err(&err),
    );
    let err = dup("--check-evidence");
    add(
        cat(&[&[
            "--synthetic-model",
            "--replay-log",
            "l",
            "--check-evidence",
            "e",
            "--check-evidence",
            "f",
        ]]),
        Err(&err),
    );
    let err = dup("--synthetic-model");
    add(
        cat(&[&run, &["--script", "s", "--synthetic-model"]]),
        Err(&err),
    );
    let err = dup("--snapshot");
    add(
        cat(&[&run, &["--script", "s", "--snapshot", "m"]]),
        Err(&err),
    );
    let err = dup("--snapshot");
    add(
        cat(&[&[
            "--input",
            "i",
            "--out",
            "o",
            "--script",
            "s",
            "--snapshot",
            "m",
            "--snapshot",
            "n",
        ]]),
        Err(&err),
    );
    let err = dup("--issued-package");
    add(
        cat(&[
            &run[..4],
            &[
                "--script",
                "s",
                "--issued-package",
                "p",
                "--issued-package",
                "q",
            ],
        ]),
        Err(&err),
    );
    let err = dup("--issued-manifest-sha256");
    add(
        cat(&[
            &run[..4],
            &[
                "--script",
                "s",
                "--issued-manifest-sha256",
                PIN,
                "--issued-manifest-sha256",
                PIN,
            ],
        ]),
        Err(&err),
    );
    let err = dup("--processor-id");
    add(
        cat(&[
            &run[..4],
            &[
                "--script",
                "s",
                "--processor-id",
                "1",
                "--processor-id",
                "2",
            ],
        ]),
        Err(&err),
    );
    add(
        cat(&[&run, &["--script", "s", "--bogus"]]),
        Err(&dup("--bogus")),
    );

    // A value-taking option at the end of the line.
    for name in [
        "--input",
        "--out",
        "--snapshot",
        "--issued-package",
        "--issued-manifest-sha256",
        "--processor-id",
        "--script",
        "--input-log",
        "--replay-log",
        "--check-evidence",
        "--drm",
        "--tty",
        "--connector",
        "--input-device",
        "--idle",
    ] {
        add(
            vec![name.to_owned()],
            Err(&format!("{name} requires a value")),
        );
    }

    // A replay takes only a model source and the evidence file.
    for forbidden in [
        &["--input", "i"][..],
        &["--out", "o"],
        &["--script", "s"],
        &["--input-log", "l"],
        &["--drm", "d"],
        &["--tty", "t"],
        &["--connector", "3"],
        &["--input-device", "e"],
    ] {
        add(
            cat(&[&["--replay-log", "l", "--synthetic-model"], forbidden]),
            Err(REPLAY_ONLY),
        );
    }
    add(
        cat(&[&[
            "--check-evidence",
            "e",
            "--synthetic-model",
            "--input",
            "i",
            "--out",
            "o",
            "--script",
            "s",
        ]]),
        Err("--check-evidence needs --replay-log"),
    );
    add(
        cat(&[&run, &["--script", "s", "--check-evidence", "e"]]),
        Err("--check-evidence needs --replay-log"),
    );

    // Missing partners.
    add(
        cat(&[&["--out", "o", "--synthetic-model", "--script", "s"]]),
        Err("--input is required"),
    );
    add(
        cat(&[&["--input", "i", "--synthetic-model", "--script", "s"]]),
        Err("--out is required"),
    );
    add(cat(&[&["--replay-log", "l"]]), Err("choose --synthetic-model, --snapshot FILE, or --issued-package with an independent pin"));
    add(cat(&[&["--input", "i", "--out", "o", "--script", "s"]]), Err("choose --synthetic-model, --snapshot FILE, or --issued-package with an independent pin"));
    for (name, value) in [
        ("--drm", "d"),
        ("--tty", "t"),
        ("--connector", "3"),
        ("--input-device", "e"),
    ] {
        add(
            cat(&[&run, &["--script", "s", name, value]]),
            Err(DEVICE_WITH_SCRIPT),
        );
    }
    for missing in ["--drm", "--tty", "--connector", "--input-device"] {
        let mut args = cat(&[&run]);
        let mut i = 0;
        while i < device.len() {
            if device[i] != missing {
                args.push(device[i].to_owned());
                args.push(device[i + 1].to_owned());
            }
            i += 2;
        }
        add(args, Err(&format!("device mode requires {missing}")));
    }
    add(cat(&[&run]), Err("device mode requires --drm"));

    // Values.
    add(
        cat(&[&run, &["--script", "s", "--idle", "0"]]),
        Err("idle limit must be 1..=300 seconds"),
    );
    add(
        cat(&[&run, &["--script", "s", "--idle", "301"]]),
        Err("idle limit must be 1..=300 seconds"),
    );
    add(
        cat(&[&run, &["--script", "s", "--idle", "x"]]),
        Err("idle limit must be seconds"),
    );
    add(
        cat(&[
            &run,
            &device[..4],
            &["--connector", "0", "--input-device", "e"],
        ]),
        Err("connector id must be positive"),
    );
    add(
        cat(&[
            &run,
            &device[..4],
            &["--connector", "0x0", "--input-device", "e"],
        ]),
        Err("connector id must be positive"),
    );
    add(
        cat(&[
            &run,
            &device[..4],
            &["--connector", "zz", "--input-device", "e"],
        ]),
        Err("invalid connector id"),
    );
    add(
        cat(&[
            &run,
            &device[..4],
            &["--connector", "0x10", "--input-device", "e"],
        ]),
        Ok(()),
    );

    // The issued package: each field alone, in pairs, with a second model source, and with a
    // zero processor.
    let io = ["--input", "i", "--out", "o", "--script", "s"];
    let fields: [(&str, &[&str]); 3] = [
        ("package", &["--issued-package", "p"]),
        ("pin", &["--issued-manifest-sha256", PIN]),
        ("id", &["--processor-id", "7"]),
    ];
    for (mask, missing) in [
        (0b001usize, "--issued-manifest-sha256 is required"),
        (0b010, "--issued-package is required"),
        (0b100, "--issued-package is required"),
        (0b011, "--processor-id is required"),
        (0b101, "--issued-manifest-sha256 is required"),
        (0b110, "--issued-package is required"),
    ] {
        let mut args = cat(&[&io]);
        for (bit, (_, field)) in fields.iter().enumerate() {
            if mask & (1 << bit) != 0 {
                args.extend(field.iter().map(|s| (*s).to_owned()));
            }
        }
        add(args.clone(), Err(missing));
        args.push("--synthetic-model".into());
        add(args, Err(BOTH_MODELS));
    }
    let all = cat(&[&io, fields[0].1, fields[1].1, fields[2].1]);
    let mut with_model = all.clone();
    with_model.push("--synthetic-model".into());
    add(with_model, Err(BOTH_MODELS));
    let mut bad_pin = cat(&[
        &io,
        fields[0].1,
        &["--issued-manifest-sha256", "abc"],
        fields[2].1,
    ]);
    add(
        std::mem::take(&mut bad_pin),
        Err("invalid issued manifest SHA-256 pin"),
    );
    add(
        cat(&[&io, fields[0].1, fields[1].1, &["--processor-id", "0"]]),
        Err("processor ID must be positive"),
    );
    add(
        cat(&[&io, fields[0].1, fields[1].1, &["--processor-id", "-1"]]),
        Err("processor ID must be a positive integer"),
    );

    for (args, expected) in cases {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_eq!(parse(&refs), expected, "arguments {refs:?}");
    }
}

// REQ: OA-REG-077
#[test]
fn parsed_options_carry_each_value_to_its_place() {
    let args: Vec<String> = [
        "--input",
        "i",
        "--out",
        "o",
        "--synthetic-model",
        "--input-log",
        "l",
        "--drm",
        "d",
        "--tty",
        "t",
        "--connector",
        "0x10",
        "--input-device",
        "e",
        "--idle",
        "9",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let options = parse_args(&args).ok().unwrap();
    assert_eq!(options.input.to_str(), Some("i"));
    assert_eq!(options.output.to_str(), Some("o"));
    assert_eq!(
        options.input_log.as_deref().and_then(|p| p.to_str()),
        Some("l")
    );
    match options.mode {
        ConsoleMode::Device {
            drm,
            tty,
            connector,
            input_device,
            idle_limit_seconds,
        } => {
            assert_eq!(
                (
                    drm.as_str(),
                    tty.as_str(),
                    connector,
                    input_device.as_str(),
                    idle_limit_seconds
                ),
                ("d", "t", 16, "e", 9)
            );
        }
        _ => panic!("device mode expected"),
    }
}
