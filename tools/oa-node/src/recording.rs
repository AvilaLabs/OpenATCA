//! What a node is fed (shell): the cutoffs of an input log the session wrote over the committed ZAU
//! excerpt, each at its own receipt time. A log of another adaptation is refused by its reader.

use oa_node_check::{excerpt, read_inputs};
use oa_regional_session::input_log::LogInput;
use std::collections::VecDeque;
use std::path::Path;

/// The inputs of a log.
// A7.2: cold struct, size guard waived: one per process
pub struct Recording {
    /// What the session logged before its first cutoff.
    pub setup: Vec<LogInput>,
    /// The cutoffs with their receipt times, in order.
    pub cutoffs: VecDeque<(i64, LogInput)>,
}

/// Reads the input log at `path`, with what it says of the machine that wrote it set aside.
pub fn load(path: &Path) -> Result<Recording, String> {
    let mut inputs =
        read_inputs(path, &excerpt::runtime()?).map_err(|e| format!("{}: {e}", path.display()))?;
    excerpt::without_the_machine(&mut inputs);
    let (mut setup, mut cutoffs) = (Vec::new(), VecDeque::new());
    for input in inputs {
        match &input {
            LogInput::Step { batch, .. } => cutoffs.push_back((batch.receipt_ns, input)),
            _ if cutoffs.is_empty() => setup.push(input),
            _ => {
                return Err(format!(
                    "{}: an input after the first cutoff is not a cutoff",
                    path.display()
                ))
            }
        }
    }
    if cutoffs.is_empty() {
        return Err(format!("{}: holds no cutoff", path.display()));
    }
    Ok(Recording { setup, cutoffs })
}
