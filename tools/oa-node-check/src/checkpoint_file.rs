//! The checkpoint file of a run over the excerpt: canonical text, one line for each window of
//! each lane, that two machines can compare byte for byte (shell, docs/NODE_NETWORK.md section
//! 6b).
//!
//! ```text
//! oa-node-checkpoints 1
//! recording zau-2026.11.14-2100-2105Z.oaf from 1794690000 seconds 300
//! columns lane window size root inputs state
//! live 358938000 <size> <root> <inputs> <state>
//! ...
//! comparison 358938000 <size> <root> <inputs> <state>
//! ...
//! end live 60 comparison 59
//! ```
//!
//! The hashes are base64 as in the checkpoint note (`oa_record::base64_encode`). The file holds
//! numbers and hashes of the recording's own inputs and the engine's own state, and nothing of
//! the machine or the run: no time, host name, path, process or origin.

use crate::excerpt::{Checkpoints, FROM_NS, RECORDING, SECONDS};
use oa_record::{base64_encode, CheckpointBody};
use std::fmt;

/// The first line of the file: the format and its version.
pub const MAGIC: &str = "oa-node-checkpoints 1";
/// The lane name of the live lane's lines.
pub const LIVE: &str = "live";
/// The lane name of the comparison lane's lines.
pub const LANE: &str = "comparison";

/// The line of a checkpoint in a lane.
pub fn line(lane: &str, body: &CheckpointBody) -> String {
    format!(
        "{lane} {} {} {} {} {}\n",
        body.window.number,
        body.size,
        base64_encode(&body.root),
        base64_encode(&body.inputs),
        base64_encode(&body.state),
    )
}

/// The file for a run: the live lane's checkpoints, then the comparison lane's, each oldest
/// first.
pub fn render(run: &Checkpoints) -> String {
    let mut out = format!(
        "{MAGIC}\nrecording {RECORDING} from {} seconds {SECONDS}\ncolumns lane window size root inputs state\n",
        FROM_NS / 1_000_000_000
    );
    for body in &run.live {
        out.push_str(&line(LIVE, body));
    }
    for body in &run.lane {
        out.push_str(&line(LANE, body));
    }
    out.push_str(&format!(
        "end {LIVE} {} {LANE} {}\n",
        run.live.len(),
        run.lane.len()
    ));
    out
}

/// One value of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per difference found
pub enum Field {
    Window,
    Size,
    Root,
    InputHash,
    StateHash,
    /// The line is not there in one file, or is not a line of a record.
    Shape,
}

impl Field {
    const COLUMNS: [Field; 5] = [
        Field::Window,
        Field::Size,
        Field::Root,
        Field::InputHash,
        Field::StateHash,
    ];

    fn name(self) -> &'static str {
        match self {
            Field::Window => "window number",
            Field::Size => "record size",
            Field::Root => "root",
            Field::InputHash => "input hash",
            Field::StateHash => "state hash",
            Field::Shape => "line",
        }
    }
}

/// Where two files first differ in one lane.
// A7.2: cold struct, size guard waived: one per lane that differs
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub lane: String,
    /// The window number of the first line that differs, as the first file has it.
    pub window: String,
    /// Every value of that line that differs.
    pub fields: Vec<Field>,
}

impl Difference {
    /// Whether the inputs differ. The size, the root and the input hash are all computed from
    /// the inputs alone; the state hash is the engine's.
    pub fn inputs_differ(&self) -> bool {
        self.fields.iter().any(|f| *f != Field::StateHash)
    }
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.fields.iter().map(|x| x.name()).collect();
        write!(
            f,
            "{} lane, window {}: {} differ{} ({})",
            self.lane,
            self.window,
            names.join(", "),
            if names.len() == 1 { "s" } else { "" },
            if self.inputs_differ() {
                "the inputs differ"
            } else {
                "the inputs are the same and the engine's state differs"
            }
        )
    }
}

fn records<'a>(text: &'a str, lane: &str) -> Vec<Vec<&'a str>> {
    text.lines()
        .filter(|l| l.split(' ').next() == Some(lane))
        .map(|l| l.split(' ').collect())
        .collect()
}

/// The first line that differs in each lane (the live lane, then the comparison lane), and the
/// first line of the rest of the file that differs. Empty when the two texts are the same.
pub fn differences(a: &str, b: &str) -> Vec<Difference> {
    let mut out = Vec::new();
    for lane in [LIVE, LANE] {
        let (x, y) = (records(a, lane), records(b, lane));
        for index in 0..x.len().max(y.len()) {
            let (left, right) = (x.get(index), y.get(index));
            let window = left.or(right).and_then(|t| t.get(1)).unwrap_or(&"?");
            let fields: Vec<Field> = match (left, right) {
                (Some(l), Some(r)) if l.len() == 6 && r.len() == 6 => {
                    let columns: Vec<Field> = Field::COLUMNS
                        .iter()
                        .enumerate()
                        .filter(|(at, _)| l.get(at + 1) != r.get(at + 1))
                        .map(|(_, field)| *field)
                        .collect();
                    // Another window with other values is not the same line in two states but a
                    // line one file lacks.
                    if columns.len() > 1 && columns.contains(&Field::Window) {
                        vec![Field::Shape]
                    } else {
                        columns
                    }
                }
                (Some(l), Some(r)) if l == r => Vec::new(),
                _ => vec![Field::Shape],
            };
            if !fields.is_empty() {
                out.push(Difference {
                    lane: lane.to_owned(),
                    window: (*window).to_owned(),
                    fields,
                });
                break;
            }
        }
    }
    let rest = |text: &'_ str| -> Vec<String> {
        text.lines()
            .filter(|l| !matches!(l.split(' ').next(), Some(LIVE | LANE)))
            .map(str::to_owned)
            .collect()
    };
    if rest(a) != rest(b) {
        out.push(Difference {
            lane: "file".to_owned(),
            window: "-".to_owned(),
            fields: vec![Field::Shape],
        });
    }
    out
}
