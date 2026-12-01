use std::io;
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::Duration;

/// Runs a command, retrying while the executable is still busy.
///
/// A test that copies a built binary holds a write handle until the copy
/// ends, and a concurrent fork in another test thread inherits that handle
/// until its exec, so a run of the copy can fail with ETXTBSY. Retrying on
/// `ExecutableFileBusy` is the standard answer; any other result returns at once.
pub trait RunCopiedBinary {
    fn output_retrying(&mut self) -> io::Result<Output>;
}

impl RunCopiedBinary for Command {
    fn output_retrying(&mut self) -> io::Result<Output> {
        let mut attempts = 0;
        loop {
            match self.output() {
                Err(error)
                    if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 200 =>
                {
                    attempts += 1;
                    sleep(Duration::from_millis(10));
                }
                other => return other,
            }
        }
    }
}
