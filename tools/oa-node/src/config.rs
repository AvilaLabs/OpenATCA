//! The file a node is started with (shell): one `name = value` on a line, `#` before a remark. A name
//! that is unknown, missing or given twice refuses the file, and nothing is looked for elsewhere. There is
//! one `peer` for each peer, `peer = 1 listen` or `peer = 1 dial /its/folder/peer-0.sock`.

use crate::link::End;
use oa_node_check::machine::MAX_MEMBERS;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The most bytes a file of settings has.
const MAX_BYTES: u64 = 64 * 1024;
/// The fastest a recording is played: a tick of the node is then 50 ms, twice the cost of a window.
pub const MAX_RATE: u32 = 20;

const NAMES: [&str; 8] = [
    "member",
    "members",
    "directory",
    "input_log",
    "time_zero_ms",
    "rate",
    "start",
    "network",
];

/// What a node is started with.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per process
pub struct Settings {
    /// This node, and how many the network has, itself among them.
    pub member: usize,
    pub members: usize,
    /// Where the node keeps its files, and the input log it is fed from.
    pub directory: PathBuf,
    pub input_log: PathBuf,
    /// When the recording begins to be played, in milliseconds since 1970: the same at every node.
    pub time_zero_ms: i64,
    /// Seconds of the recording in a second.
    pub rate: u32,
    /// A node with no log yet joins a network that has run for a while, and is not trusted at once.
    pub joins: bool,
    /// The peers of a node whose network is on.
    pub network: Option<BTreeMap<usize, End>>,
}

/// Reads and checks a file of settings.
pub fn load(path: &Path) -> Result<Settings, String> {
    let (file, len) =
        oa_sealed::open_regular(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if len > MAX_BYTES {
        return Err(format!("{}: over {MAX_BYTES} bytes", path.display()));
    }
    let mut text = String::new();
    file.take(MAX_BYTES)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The settings of a text.
pub fn parse(text: &str) -> Result<Settings, String> {
    let mut given: BTreeMap<&str, &str> = BTreeMap::new();
    let mut peers = BTreeMap::new();
    for (at, line) in text.lines().enumerate() {
        let (line, n) = (line.trim(), at + 1);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(format!("line {n} is not `name = value`"));
        };
        let (name, value) = (name.trim(), value.trim());
        if name == "peer" {
            let (number, end) = peer(value).ok_or_else(|| {
                format!(
                    "line {n}: a peer is `N listen` or `N dial` and the whole path of its socket"
                )
            })?;
            if peers.insert(number, end).is_some() {
                return Err(format!("line {n}: peer {number} is given twice"));
            }
            continue;
        }
        if !NAMES.contains(&name) {
            return Err(format!("line {n}: there is no setting {name}"));
        }
        if given.insert(name, value).is_some() {
            return Err(format!("line {n}: {name} is given twice"));
        }
    }
    let mut settings = Settings {
        member: number(&given, "member")?,
        members: number(&given, "members")?,
        directory: path(&given, "directory")?,
        input_log: path(&given, "input_log")?,
        time_zero_ms: number(&given, "time_zero_ms")?,
        rate: match given.get("rate") {
            Some(_) => number(&given, "rate")?,
            None => 1,
        },
        joins: wanted(&given, "start")? == "join",
        network: None,
    };
    if !(2..=MAX_MEMBERS).contains(&settings.members) || settings.member >= settings.members {
        return Err(format!(
            "member {} of {}: a network has 2 to {MAX_MEMBERS} members, numbered from 0",
            settings.member, settings.members
        ));
    }
    if !(1..=MAX_RATE).contains(&settings.rate) {
        return Err(format!("rate is 1 to {MAX_RATE}"));
    }
    if let Some(number) = peers
        .keys()
        .find(|p| **p >= settings.members || **p == settings.member)
    {
        return Err(format!("peer {number} is not another member"));
    }
    match wanted(&given, "start")? {
        "new" => {}
        "join" if given.get("network") == Some(&"on") => {}
        "join" => return Err("start = join: it needs its peers, so network = on".into()),
        // The place of a start from a saved state of the engine at a checkpoint, which nothing writes yet.
        "checkpoint" => {
            return Err(
                "start = checkpoint is not built: a node's record begins at the first window"
                    .into(),
            )
        }
        other => return Err(format!("start = {other}: it is `new` or `join`")),
    }
    match given.get("network").copied() {
        None | Some("off") => {}
        Some("on") if peers.is_empty() => return Err("network = on: no peer is given".into()),
        Some("on") => settings.network = Some(peers),
        Some(other) => return Err(format!("network = {other}: it is `on` or `off`")),
    }
    Ok(settings)
}

fn peer(value: &str) -> Option<(usize, End)> {
    let (number, end) = value.split_once(' ')?;
    let end = match end.split_once(' ') {
        None if end == "listen" => End::Listen,
        Some(("dial", path)) if path.starts_with('/') => End::Dial(PathBuf::from(path)),
        _ => return None,
    };
    Some((number.parse().ok()?, end))
}

fn wanted<'a>(given: &BTreeMap<&str, &'a str>, name: &str) -> Result<&'a str, String> {
    let value = given.get(name).copied();
    value.ok_or_else(|| format!("{name} is missing"))
}

fn number<T: std::str::FromStr>(given: &BTreeMap<&str, &str>, name: &str) -> Result<T, String> {
    let value = wanted(given, name)?;
    value
        .parse()
        .map_err(|_| format!("{name} = {value}: not a number it can be"))
}

fn path(given: &BTreeMap<&str, &str>, name: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(wanted(given, name)?);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("{name}: give the whole path"))
    }
}
