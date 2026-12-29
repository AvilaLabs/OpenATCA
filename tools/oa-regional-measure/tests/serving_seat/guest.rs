//! The three machines of the drill as guests: the two that serve and the witness, each with the host's
//! kernel, a disk of its own and a virtual cable to each of the other two, and each of the two with a
//! cable to the host, where the display and the judge are. A guest starts the programs of its machine
//! by itself when it boots, from a script on its disk. Its supervisor's words and lines are its second
//! serial line, the standard input and output of its `qemu`. Its third takes the few things a run does
//! inside it: see [`SERVE`].

use super::*;
use std::fmt::Write as _;
use std::process::Child;

/// What a guest does when asked on its third serial line: a signal to a process, a cable up or down, its
/// seat's record and the one it was writing, the entries a log holds, the rate of its clock, and what its engines' threads wait in.
/// Nothing else.
const SERVE: &str = r#"
serve() {
  exec 3<>/dev/ttyS2
  stty -F /dev/ttyS2 raw -echo
  while read -r id verb a b <&3; do
    case $verb in
      signal) case $a in -KILL|-STOP|-ABRT) kill "$a" "$b" ;; esac ;;
      cable) ip link set "$a" "$b" ;;
      record) timeout 5 cat "$record" >&3 ;;
      part) timeout 5 cat "$record.part" >&3 ;;
      held) OA_HELD="$a" OA_BELOW="$b" timeout 600 $test --exact pair::guest::the_held_of_a_log --nocapture --quiet >&3 2>&1 ;;
      clock) adjtimex -f "$a" >/dev/null ;;
      time) adjtimex >&3 ;;
      threads)
        for p in /proc/[0-9]*; do
          case $(cat $p/comm 2>/dev/null) in regional*|serving*) ;; *) continue ;; esac
          echo "process ${p#/proc/} under $(sed 's/.*) //' $p/stat | cut -d' ' -f2): $(tr '\0' ' ' <$p/cmdline | grep -o -e '--[a-z-]*' | tr '\n' ' ')"
          for t in $p/task/*; do
            echo "thread ${t##*/} $(cat $t/comm) state $(sed 's/.*) //' $t/stat | cut -c1) in $(cat $t/wchan)"
            grep -q '^State:.D' $t/status && cat $t/stack
          done
        done >&3 ;;
    esac
    echo "OA.end $id" >&3
  done
}
"#;

/// The names of the guests' block devices.
const DISKS: [&str; 3] = ["oa-disk-1", "oa-disk-2", "oa-disk-w"];

/// The line a guest answers on, and the number of the last thing asked.
type Line = Mutex<(Option<BufReader<UnixStream>>, u64)>;

pub(super) struct Guests {
    dir: PathBuf,
    /// The boot files, the disk images and the sockets of the third serial lines.
    out: PathBuf,
    /// The relays each machine starts when it boots.
    relays: [String; 3],
    witness: Option<Child>,
    lines: [Line; 3],
}

/// Runs `program`, which must succeed.
fn done(program: &str, words: &[&str]) {
    let ran = Command::new(program).args(words).status();
    assert!(ran.is_ok_and(|s| s.success()), "{program} {words:?}");
}

fn script(words: &[&str]) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vm_guests.sh");
    let script = script.to_str().unwrap();
    done("bash", &[&[script], words].concat());
}

/// The cables of machine `m`: each with the name it has inside and its address.
fn cables(m: usize) -> String {
    let to: &[usize] = match m {
        1 => &[2, drill::WITNESS, drill::DISPLAYS],
        2 => &[1, drill::WITNESS, drill::DISPLAYS],
        _ => &[1, 2],
    };
    let cable = |to: &usize| format!("to-{}:{}/30", drill::NETS[*to], drill::address(m, *to));
    to.iter().map(cable).collect::<Vec<_>>().join(",")
}

/// The words of `qemu` for the cables of machine `m`, in the order of [`cables`]: between guests a pair of
/// datagram sockets of the host, to the host a tap.
fn devices(m: usize) -> Vec<String> {
    let port = |from: usize, to: usize| 12_000 + 10 * from + to;
    let end = |port| format!("127.0.0.1,remote.type=inet,remote.host=127.0.0.1,remote.port={port}");
    let mut words = Vec::new();
    let others = [1, 2, drill::WITNESS].into_iter().filter(|to| *to != m);
    let mut netdevs: Vec<String> = others
        .map(|to| {
            let (near, far) = (port(m, to), port(to, m));
            format!(
                "dgram,local.type=inet,local.port={near},local.host={}",
                end(far)
            )
        })
        .collect();
    if m != drill::WITNESS {
        netdevs.push(format!("tap,ifname=oa-t{m},script=no,downscript=no"));
    }
    for (at, netdev) in netdevs.into_iter().enumerate() {
        words.extend([
            "-netdev".into(),
            format!("{netdev},id=n{at}"),
            "-device".into(),
        ]);
        words.push(format!(
            "virtio-net-pci,netdev=n{at},mac=52:54:00:00:0{m}:0{at}"
        ));
    }
    words
}

impl Guests {
    /// The boot files, and the host's end of the display's two cables.
    pub(super) fn made(dir: &Path) -> Self {
        let out = dir.join("vm");
        std::fs::create_dir(&out).unwrap();
        let test = std::env::current_exe().unwrap();
        let program = env!("CARGO_BIN_EXE_regional-scale-load");
        let at = out.to_str().unwrap();
        script(&["boot", at, test.to_str().unwrap(), program]);
        for m in [1, 2] {
            let (tap, host) = (format!("oa-t{m}"), drill::address(drill::DISPLAYS, m));
            done("ip", &["tuntap", "add", "dev", &tap, "mode", "tap"]);
            done("ip", &["addr", "add", &format!("{host}/30"), "dev", &tap]);
            done("ip", &["link", "set", &tap, "up"]);
        }
        Self {
            dir: dir.to_path_buf(),
            out,
            relays: Default::default(),
            witness: None,
            lines: Default::default(),
        }
    }

    /// Machine `m` carries `from` to `to` each time it boots.
    pub(super) fn relay(&mut self, m: usize, from: &str, to: &str) {
        let test = std::env::current_exe().unwrap();
        writeln!(
            self.relays[m - 1],
            "rm -f {from}; OA_RELAY='{from} {to}' {} --exact pair::drill::a_relay_of_the_drill --nocapture --quiet >/dev/null &",
            test.display()
        )
        .unwrap();
    }

    /// The disk of machine `m` as before the first boot, with `run` as what it does when it boots.
    fn disk(&self, m: usize, run: &str, clip: Option<&Path>) {
        let folder = self.out.join(format!("disk-{m}"));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["controllers", "link"] {
            if self.dir.join(name).exists() {
                std::fs::copy(self.dir.join(name), folder.join(name)).unwrap();
            }
        }
        if let Some(clip) = clip {
            std::fs::copy(clip, folder.join("hour.oaf")).unwrap();
        }
        std::fs::write(folder.join("run.sh"), run).unwrap();
        let image = self.out.join(format!("{m}.img"));
        let words = [
            DISKS[m - 1],
            image.to_str().unwrap(),
            folder.to_str().unwrap(),
        ];
        script(&[&["disk"], &words[..]].concat());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Machine `m`'s guest with `words` of its own, on the disk as it is.
    fn qemu(&self, m: usize) -> Command {
        let (memory, processors) = if m == drill::WITNESS {
            ("1024", "1")
        } else {
            ("2048", "2")
        };
        let at = |name: String| self.out.join(name).display().to_string();
        let disk = format!(
            "file=/dev/mapper/{},format=raw,if=virtio,cache=none",
            DISKS[m - 1]
        );
        let cmdline = format!(
            "console=ttyS0 quiet panic=-1 oa.dir={} oa.net={}",
            self.dir.display(),
            cables(m)
        );
        let mut command = Command::new("qemu-system-x86_64");
        command
            .args([
                "-enable-kvm",
                "-cpu",
                "host",
                "-smp",
                processors,
                "-m",
                memory,
            ])
            .args(["-kernel", &at("vmlinuz".into())])
            .args(["-initrd", &at("initrd.gz".into())])
            .args(["-append", &cmdline, "-drive", &disk])
            .args(devices(m))
            .args(["-display", "none", "-monitor", "none", "-no-reboot"])
            .args(["-serial", &format!("file:{}", at(format!("console-{m}")))]);
        command
    }

    /// Boots the witness, whose guest stays for the whole run.
    pub(super) fn witness(&mut self) {
        let test = std::env::current_exe().unwrap();
        let run = format!(
            "{}OA_WITNESS={}/w exec {} --exact pair::guest::the_witness_of_the_drill --nocapture --quiet\n",
            self.relays[drill::WITNESS - 1],
            self.dir.display(),
            test.display()
        );
        self.disk(drill::WITNESS, &run, None);
        let mut command = self.qemu(drill::WITNESS);
        command.stdin(Stdio::null()).stdout(Stdio::null());
        self.witness = Some(command.spawn().unwrap());
    }

    /// Boots machine `m`, whose guest runs `supervisor`: its standard input and output are the
    /// supervisor's. With `begin` its first boot begins the session.
    pub(super) fn boot(&self, m: usize, supervisor: &Command, begin: bool, clip: &Path) -> Child {
        if !self.out.join(format!("{m}.img")).exists() {
            let words: Vec<&str> = std::iter::once(supervisor.get_program())
                .chain(supervisor.get_args())
                .map(|word| word.to_str().unwrap())
                .collect();
            let dir = self.dir.display();
            let test = std::env::current_exe().unwrap();
            let begin = if begin { "set -- --begin" } else { ":" };
            let run = format!(
                "cd {dir}\ntest={}\nrecord={dir}/s{m}/record\n{SERVE}{}\
                 [ -f $record ] && sed -i 's/^start .*/start 0000/' $record\n\
                 serve &\nset --\n[ -e begun ] || {{ {begin}; touch begun; sync; }}\n\
                 stty -F /dev/ttyS1 raw -echo\n{} \"$@\" <>/dev/ttyS1 >&0 2>/dev/console\nsleep 1000000\n",
                test.display(),
                self.relays[m - 1],
                words.join(" ")
            );
            self.disk(m, &run, Some(clip));
        }
        let socket = self.out.join(format!("v{m}"));
        let _ = std::fs::remove_file(&socket);
        let serial = format!("unix:{},server=on,wait=off", socket.display());
        let mut command = self.qemu(m);
        command
            .args(["-serial", "stdio", "-serial", &serial])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let child = command.spawn().unwrap();
        until("a guest's third serial line", || {
            let Ok(line) = UnixStream::connect(&socket) else {
                return false;
            };
            line.set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            self.lines[m - 1].lock().unwrap().0 = Some(BufReader::new(line));
            true
        });
        child
    }

    /// Asks the guest of machine `m` for `what` and gives the lines of its answer: none when it has not
    /// answered in `limit`, as a guest still booting, stopped or gone does not.
    pub(super) fn ask(&self, m: usize, what: &str, limit: Duration) -> Vec<String> {
        let mut held = self.lines[m - 1].lock().unwrap();
        held.1 += 1;
        let (number, end) = (held.1, format!("OA.end {}", held.1));
        let Some(line) = &mut held.0 else {
            return Vec::new();
        };
        let asked = format!("{number} {what}\n");
        if line.get_mut().write_all(asked.as_bytes()).is_err() {
            return Vec::new();
        }
        let (began, mut answer, mut text) = (Instant::now(), Vec::new(), String::new());
        while began.elapsed() < limit {
            // A read that times out leaves what it has read in `text`.
            match line.read_line(&mut text) {
                Ok(0) => break,
                Ok(_) if text.trim_end() == end => return answer,
                Ok(_) => answer.push(std::mem::take(&mut text).trim_end().to_owned()),
                Err(_) => {}
            }
        }
        Vec::new()
    }

    /// The disk of machine `m` takes nothing, or everything again.
    pub(super) fn freeze(&self, m: usize, freeze: bool) {
        let words: &[&str] = if freeze {
            &["suspend", "--noflush", "--nolockfs"]
        } else {
            &["resume"]
        };
        done("dmsetup", &[words, &[DISKS[m - 1]]].concat());
    }

    /// Every disk takes again, whether it was stopped or not.
    pub(super) fn thaw(&self) {
        for disk in &DISKS[..2] {
            let _ = Command::new("dmsetup").args(["resume", disk]).status();
        }
    }

    /// The end of what each guest wrote on its console, for a run that failed.
    pub(super) fn consoles(&self) {
        for m in [1, 2, drill::WITNESS] {
            let console = std::fs::read(self.out.join(format!("console-{m}"))).unwrap_or_default();
            let text = String::from_utf8_lossy(&console);
            let lines: Vec<&str> = text.lines().collect();
            for line in &lines[lines.len().saturating_sub(20)..] {
                say(format!("guest {m}: {line}"));
            }
        }
    }

    /// How far the clock of the guest of machine `m` is ahead of the host's, in ms.
    pub(super) fn ahead(&self, m: usize) -> Option<i64> {
        let answer = self.ask(m, "time", Duration::from_secs(1));
        let cell = |name: &str| {
            let line = answer.iter().find(|line| line.contains(name))?;
            line.split_whitespace().last()?.parse::<i64>().ok()
        };
        Some(cell("tv_sec")? * 1_000 + cell("tv_usec")? / 1_000 - wall_ms())
    }
}

impl Drop for Guests {
    fn drop(&mut self) {
        if let Some(mut witness) = self.witness.take() {
            let _ = witness.kill();
            let _ = witness.wait();
        }
        script(&[&["clean"], &DISKS[..]].concat());
    }
}

#[test]
fn the_witness_of_the_drill() {
    if let Ok(held) = std::env::var("OA_WITNESS") {
        oa_serve_witness::serve::run(Path::new(&held)).unwrap();
    }
}

#[test]
fn the_held_of_a_log() {
    if let Ok(folder) = std::env::var("OA_HELD") {
        let below = std::env::var("OA_BELOW").unwrap().parse().unwrap();
        let (held, before) = drill::requests_own(Path::new(&folder), below);
        for held in held {
            say(format!("held\t{held}"));
        }
        if let Some((folder, below)) = before {
            say(format!("before\t{}\t{below}", folder.display()));
        }
        say("held-end".into());
    }
}
