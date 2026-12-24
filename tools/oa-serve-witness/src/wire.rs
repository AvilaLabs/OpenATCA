//! The bytes between an engine or a supervisor and the witness: 48 to it and 40 back, numbers little
//! endian.
//!
//! - A question: `OAWQ`, the version 1, the flags (bit 0 `alone`, bit 1 `enrol`), the engine, a zero
//!   byte, the session, the number, the run, the term.
//! - The word that a run has ended: the same with `OAWE`, no flag and no term.
//! - The answer to both: `OAWA`, the version 1, 0 for yes or the number of the no, the record's engine
//!   and `alone`, its session, the question's number, its term. Without a record those are zero.

use crate::rule::{Ended, No, Question, Record};

/// The bytes to the witness.
pub const ASKS: usize = 48;
/// The bytes back.
pub const ANSWERS: usize = 40;

const QUESTION: [u8; 4] = *b"OAWQ";
const ENDED: [u8; 4] = *b"OAWE";
const ANSWER: [u8; 4] = *b"OAWA";
const VERSION: u8 = 1;
const ALONE: u8 = 1;
const ENROL: u8 = 2;

/// What comes to the witness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Question(Question),
    Ended(Ended),
}

/// What goes back: yes when `no` is none, and what the witness holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub no: Option<No>,
    pub record: Option<Record>,
    pub number: u64,
}

impl Request {
    pub fn encode(&self) -> [u8; ASKS] {
        let (magic, flags, engine, session, number, run, term) = match self {
            Self::Question(q) => {
                let flags = u8::from(q.alone) * ALONE + u8::from(q.enrol) * ENROL;
                (
                    QUESTION, flags, q.engine, q.session, q.number, q.run, q.term,
                )
            }
            Self::Ended(e) => (ENDED, 0, e.engine, e.session, e.number, e.run, 0),
        };
        pack(&[
            &magic,
            &[VERSION, flags, engine, 0],
            &session,
            &number.to_le_bytes(),
            &run.to_le_bytes(),
            &term.to_le_bytes(),
        ])
    }

    /// `None` for bytes that are not exactly a question or a word.
    pub fn decode(bytes: &[u8; ASKS]) -> Option<Self> {
        let mut rest = bytes.as_slice();
        let magic: [u8; 4] = take(&mut rest)?;
        let [version, flags, engine, zero] = take(&mut rest)?;
        let session = take(&mut rest)?;
        let number = u64::from_le_bytes(take(&mut rest)?);
        let run = u64::from_le_bytes(take(&mut rest)?);
        let term = u64::from_le_bytes(take(&mut rest)?);
        if version != VERSION || !matches!(engine, 1 | 2) || zero != 0 || run == 0 {
            return None;
        }
        match magic {
            QUESTION if flags & !(ALONE | ENROL) == 0 && term != 0 => {
                Some(Self::Question(Question {
                    session,
                    number,
                    engine,
                    run,
                    term,
                    alone: flags & ALONE != 0,
                    enrol: flags & ENROL != 0,
                }))
            }
            ENDED if flags == 0 && term == 0 => Some(Self::Ended(Ended {
                session,
                number,
                engine,
                run,
            })),
            _ => None,
        }
    }
}

impl Answer {
    pub fn encode(&self) -> [u8; ANSWERS] {
        let (engine, alone, session, term) = match self.record {
            Some(r) => (r.engine, u8::from(r.alone), r.session, r.term),
            None => (0, 0, [0; 16], 0),
        };
        let no = self.no.map_or(0, |no| no as u8);
        pack(&[
            &ANSWER,
            &[VERSION, no, engine, alone],
            &session,
            &self.number.to_le_bytes(),
            &term.to_le_bytes(),
        ])
    }

    /// `None` for bytes that are not exactly an answer.
    pub fn decode(bytes: &[u8; ANSWERS]) -> Option<Self> {
        let mut rest = bytes.as_slice();
        let magic: [u8; 4] = take(&mut rest)?;
        let [version, code, engine, alone] = take(&mut rest)?;
        let session = take(&mut rest)?;
        let number = u64::from_le_bytes(take(&mut rest)?);
        let term = u64::from_le_bytes(take(&mut rest)?);
        if magic != ANSWER || version != VERSION {
            return None;
        }
        let no = match code {
            0 => None,
            1 => Some(No::NotEnrolled),
            2 => Some(No::OtherSession),
            3 => Some(No::OldTerm),
            4 => Some(No::Bound),
            5 => Some(No::Alone),
            6 => Some(No::Disk),
            7 => Some(No::OtherRun),
            _ => return None,
        };
        let record = match (engine, alone) {
            (0, 0) if session == [0; 16] && term == 0 => None,
            (1 | 2, 0 | 1) => Some(Record {
                session,
                term,
                engine,
                alone: alone == 1,
            }),
            _ => return None,
        };
        Some(Self { no, record, number })
    }
}

/// The parts one after another. They fill the `N` bytes exactly.
fn pack<const N: usize>(parts: &[&[u8]]) -> [u8; N] {
    let mut out = [0; N];
    for (to, from) in out.iter_mut().zip(parts.iter().copied().flatten()) {
        *to = *from;
    }
    out
}

fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    let (head, tail) = rest.split_first_chunk::<N>()?;
    *rest = tail;
    Some(*head)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const SESSION: [u8; 16] = [7; 16];

    fn question() -> Request {
        Request::Question(Question {
            session: SESSION,
            number: 0x0102,
            engine: 2,
            run: 0x0304,
            term: 0x0506,
            alone: true,
            enrol: false,
        })
    }

    fn ended() -> Request {
        Request::Ended(Ended {
            session: SESSION,
            number: 0x0102,
            engine: 1,
            run: 0x0304,
        })
    }

    /// `bytes` with those at `at` replaced.
    fn with<const N: usize>(mut bytes: [u8; N], at: usize, new: &[u8]) -> [u8; N] {
        bytes[at..at + new.len()].copy_from_slice(new);
        bytes
    }

    // REQ: OA-REG-143
    #[test]
    fn every_message_comes_back_as_it_went() {
        let enrol = Request::Question(Question {
            session: SESSION,
            number: u64::MAX,
            engine: 1,
            run: u64::MAX,
            term: u64::MAX,
            alone: false,
            enrol: true,
        });
        for request in [question(), enrol, ended()] {
            assert_eq!(Request::decode(&request.encode()), Some(request));
        }
        let record = Record {
            session: SESSION,
            term: 3,
            engine: 2,
            alone: true,
        };
        let noes = [
            None,
            Some(No::NotEnrolled),
            Some(No::OtherSession),
            Some(No::OldTerm),
            Some(No::Bound),
            Some(No::Alone),
            Some(No::Disk),
            Some(No::OtherRun),
        ];
        for (code, no) in (0..).zip(noes) {
            for record in [None, Some(record)] {
                let answer = Answer {
                    no,
                    record,
                    number: 9,
                };
                assert_eq!(answer.encode()[5], code);
                assert_eq!(Answer::decode(&answer.encode()), Some(answer));
            }
        }
        // The places of the fields, which another program reads by.
        let bytes = question().encode();
        assert_eq!(bytes[..8], *b"OAWQ\x01\x01\x02\x00");
        assert_eq!(bytes[8..24], SESSION);
        assert_eq!(bytes[24..26], [2, 1]);
        assert_eq!(bytes[32..34], [4, 3]);
        assert_eq!(bytes[40..42], [6, 5]);
    }

    // REQ: OA-REG-143
    #[test]
    fn each_wrong_byte_is_refused() {
        let q = question().encode();
        let e = ended().encode();
        let wrong_requests = [
            ("magic", with(q, 0, b"X")),
            ("magic of an answer", with(q, 3, b"A")),
            ("version", with(q, 4, &[2])),
            ("flag bit", with(q, 5, &[4])),
            ("engine 0", with(q, 6, &[0])),
            ("engine 3", with(q, 6, &[3])),
            ("zero byte", with(q, 7, &[1])),
            ("run 0", with(q, 32, &[0; 8])),
            ("term 0", with(q, 40, &[0; 8])),
            ("a word with a flag", with(e, 5, &[1])),
            ("a word with a term", with(e, 40, &[1])),
            ("a word of engine 3", with(e, 6, &[3])),
            ("a word of run 0", with(e, 32, &[0; 8])),
        ];
        for (what, bytes) in wrong_requests {
            assert_eq!(Request::decode(&bytes), None, "{what}");
        }
        let held = Answer {
            no: None,
            record: Some(Record {
                session: SESSION,
                term: 3,
                engine: 2,
                alone: false,
            }),
            number: 9,
        }
        .encode();
        let none = Answer {
            no: Some(No::NotEnrolled),
            record: None,
            number: 9,
        }
        .encode();
        let wrong_answers = [
            ("magic", with(held, 0, b"X")),
            ("version", with(held, 4, &[2])),
            ("no 8", with(held, 5, &[8])),
            ("engine 3", with(held, 6, &[3])),
            ("alone 2", with(held, 7, &[2])),
            ("alone without a record", with(none, 7, &[1])),
            ("session without a record", with(none, 8, &[1])),
            ("term without a record", with(none, 32, &[1])),
        ];
        for (what, bytes) in wrong_answers {
            assert_eq!(Answer::decode(&bytes), None, "{what}");
        }
    }
}
