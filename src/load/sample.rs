//! What the computer is busy with, from /proc.
//!
//! Only files that the kernel answers without waiting for the process itself:
//! reading `cmdline` of a process that hangs can hang too.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::time::Instant;

use super::blame::{Node, Program, group, is_tab, programs};

pub const ROWS: usize = 5;

/// Ticks per second, which Linux fixes at this for everything in /proc.
const TICKS: u64 = 100;
/// Younger processes are taken for short-lived helpers.
const YOUNG: u64 = 3 * TICKS;

#[derive(Clone, Debug)]
pub struct Sample {
    pub taken: Instant,
    pub cpu: f64,
    /// Programs that run or wait to, on average over the last minute.
    pub waiting: f64,
    pub memory: u64,
    pub total: u64,
    pub swap: u64,
    pub swap_total: u64,
    /// Share of the time that the busiest disk had work.
    pub disk: f64,
    /// Bytes per second.
    pub disk_rate: f64,
    pub received: f64,
    pub sent: f64,
    /// The largest first.
    pub top: Vec<Program>,
}

impl Sample {
    /// Whether the program stands out by its memory more than by its CPU time.
    pub fn is_memory(&self, process: &Program) -> bool {
        process.memory as f64 / self.total as f64 > process.cpu
    }
}

/// What was known of a process, in ticks.
struct Past {
    parent: u32,
    started: u64,
    own: u64,
    /// By children that have ended.
    reaped: u64,
}

/// Remembers the CPU times of the last sample, since only differences tell the load.
#[derive(Default)]
pub struct Sampler {
    times: HashMap<u32, Past>,
    /// CPU time of the threads of terminals.
    threads: HashMap<u32, u64>,
    busy: u64,
    all: u64,
    /// By disk: milliseconds with work, and bytes read and written.
    disks: HashMap<String, (u64, u64)>,
    /// Bytes received and sent.
    network: (u64, u64),
    taken: Option<Instant>,
    text: Vec<u8>,
}

impl Sampler {
    pub fn sample(&mut self) -> Option<Sample> {
        let (busy, all) = total_time(self.read("/proc/stat")?)?;
        let info = self.read("/proc/meminfo")?;
        let (memory, total) = memory(info)?;
        let swap_total = field(info, "SwapTotal").unwrap_or_default();
        let swap = swap_total.saturating_sub(field(info, "SwapFree").unwrap_or_default());
        let waiting = self
            .read("/proc/loadavg")
            .and_then(|text| text.split(' ').next()?.parse().ok());

        let now = Instant::now();
        // Without an earlier sample there are no rates yet.
        let seconds = self
            .taken
            .replace(now)
            .map_or(f64::INFINITY, |before| (now - before).as_secs_f64());
        let disks = self.read("/proc/diskstats").map(disks).unwrap_or_default();
        let (mut disk, mut moved) = (0.0_f64, 0);
        for (name, (busy, bytes)) in &disks {
            let (busy_before, bytes_before) =
                self.disks.get(name).copied().unwrap_or((*busy, *bytes));
            disk = disk.max(busy.saturating_sub(busy_before) as f64 / 1000.0 / seconds);
            moved += bytes.saturating_sub(bytes_before);
        }
        self.disks = disks;
        let network = self.read("/proc/net/dev").map(network).unwrap_or_default();
        let received = network.0.saturating_sub(self.network.0) as f64 / seconds;
        let sent = network.1.saturating_sub(self.network.1) as f64 / seconds;
        self.network = network;

        let ticks = all.saturating_sub(self.all).max(1) as f64;
        let cpu = busy.saturating_sub(self.busy) as f64 / ticks;
        let first = self.all == 0;
        (self.busy, self.all) = (busy, all);

        let mut nodes = self.processes(ticks, first)?;
        self.charge_terminals(&mut nodes, ticks);
        let mut top = programs(&nodes, total, ROWS, group_memory);
        for program in &mut top {
            self.name(program);
        }
        Some(Sample {
            taken: now,
            cpu,
            waiting: waiting.unwrap_or_default(),
            memory,
            total,
            swap,
            swap_total,
            disk: disk.min(1.0),
            disk_rate: moved as f64 / seconds,
            received,
            sent,
            top,
        })
    }

    fn processes(&mut self, ticks: f64, first: bool) -> Option<Vec<Node>> {
        let uptime = self
            .read("/proc/uptime")?
            .split('.')
            .next()?
            .parse::<u64>()
            .ok()?
            * TICKS;
        let mut times = HashMap::with_capacity(self.times.len() + 64);
        let mut nodes = Vec::with_capacity(self.times.len() + 64);
        for entry in fs::read_dir("/proc").ok()?.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            // It may end at any moment.
            let Some((stat, name)) = self.read(&format!("/proc/{pid}/stat")).and_then(|text| {
                let stat = stat(text)?;
                Some((stat.numbers(), tidy(stat.name).to_owned()))
            }) else {
                continue;
            };
            let Some(group) = self
                .read(&format!("/proc/{pid}/cgroup"))
                .map(|text| group(text).to_owned())
            else {
                continue;
            };
            let status = self
                .read(&format!("/proc/{pid}/status"))
                .unwrap_or_default();
            nodes.push(Node {
                pid,
                parent: stat.parent,
                started: stat.started,
                name,
                group,
                job: stat.job,
                front: stat.front,
                leads_session: stat.session == pid,
                is_root: status.lines().any(|line| line.starts_with("Uid:\t0\t")),
                young: uptime.saturating_sub(stat.started) < YOUNG,
                cpu: 0.0,
                memory: used(status),
            });
            let Stat {
                parent,
                started,
                own,
                reaped,
                ..
            } = stat;
            times.insert(
                pid,
                Past {
                    parent,
                    started,
                    own,
                    reaped,
                },
            );
        }

        // Compilers can start and end between two samples. Their parent gets their
        // time then, but part of it has been counted if they were seen before.
        let mut counted: HashMap<u32, u64> = HashMap::new();
        let lives = |pid: &u32, past: &Past| {
            times
                .get(pid)
                .is_some_and(|now| now.started == past.started)
        };
        for (pid, past) in &self.times {
            if lives(pid, past) {
                continue;
            }
            let mut parent = past.parent;
            // Bounded, as numbers used again could make a circle.
            for _ in 0..32 {
                match self.times.get(&parent) {
                    Some(past) if !lives(&parent, past) => parent = past.parent,
                    _ => break,
                }
            }
            *counted.entry(parent).or_default() += past.own + past.reaped;
        }
        for node in &mut nodes {
            let now = &times[&node.pid];
            let (own, reaped) = match self.times.get(&node.pid) {
                Some(past) if past.started == now.started => (past.own, past.reaped),
                _ if first => (now.own, now.reaped),
                _ => (0, 0),
            };
            let counted = counted.get(&node.pid).copied().unwrap_or_default();
            let reaped = now.reaped.saturating_sub(reaped).saturating_sub(counted);
            node.cpu = ((now.own.saturating_sub(own) + reaped) as f64 / ticks).min(1.0);
        }
        self.times = times;
        Some(nodes)
    }

    /// Showing the output of a program is work for the terminal, but the program
    /// causes it, and only ending that helps. Ghostty has four threads for each tab.
    fn charge_terminals(&mut self, nodes: &mut [Node], ticks: f64) {
        let mut threads = HashMap::new();
        for terminal in 0..nodes.len() {
            if nodes[terminal].name != "ghostty" {
                continue;
            }
            let pid = nodes[terminal].pid;
            let mut tabs: Vec<Tab> = nodes
                .iter()
                .filter(|node| node.parent == pid && is_tab(&node.group))
                .map(|shell| Tab {
                    started: shell.started,
                    front: shell.front,
                    ..Tab::default()
                })
                .collect();
            let mut window = 0;
            for entry in fs::read_dir(format!("/proc/{pid}/task"))
                .into_iter()
                .flatten()
                .flatten()
            {
                let Some(id) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.parse::<u32>().ok())
                else {
                    continue;
                };
                let Some((started, own, name)) = self
                    .read(&format!("/proc/{pid}/task/{id}/stat"))
                    .and_then(stat)
                    .map(|stat| (stat.started, stat.own, stat.name.to_owned()))
                else {
                    continue;
                };
                threads.insert(id, own);
                let new = self
                    .threads
                    .get(&id)
                    .map_or(0, |before| own.saturating_sub(*before));
                if id == pid {
                    window = new;
                }
                let is_reader = name.starts_with("io-");
                if !is_reader && name != "renderer" && name != "io" {
                    continue;
                }
                // They start together with the shell of the tab.
                let distance = |tab: &Tab| tab.started.abs_diff(started);
                if let Some(tab) = tabs.iter_mut().min_by_key(|tab| distance(tab))
                    && distance(tab) < TICKS
                {
                    tab.time += new;
                    tab.output += if is_reader { new } else { 0 };
                }
            }
            // The tabs with output also keep the window itself busy.
            let all: u64 = tabs
                .iter()
                .filter(|tab| tab.output > 0)
                .map(|tab| tab.time)
                .sum();
            for tab in tabs.iter().filter(|tab| tab.output > 0) {
                let time = tab.time as f64 + window as f64 * tab.time as f64 / all as f64;
                let share = (time / ticks).min(nodes[terminal].cpu);
                let front = nodes.iter_mut().filter(|node| {
                    node.job == tab.front && !node.is_prompt() && is_tab(&node.group)
                });
                if let Some(program) = front.max_by(|a, b| a.cpu.total_cmp(&b.cpu)) {
                    program.cpu = (program.cpu + share).min(1.0);
                    nodes[terminal].cpu -= share;
                }
            }
        }
        self.threads = threads;
    }

    fn name(&mut self, program: &mut Program) {
        let pid = program.pid;
        // Node.js calls itself that. The file name can be read for own programs only.
        if ["MainThread", "node-MainThread"].contains(&program.name.as_str())
            && let Ok(file) = fs::read_link(format!("/proc/{pid}/exe"))
            && let Some(name) = file.file_name()
        {
            program.name = tidy(&name.to_string_lossy()).to_owned();
        }
        // Tells the tabs apart.
        if program.place.ends_with("Ghostty")
            && let Ok(folder) = fs::read_link(format!("/proc/{pid}/cwd"))
            && folder.parent() != Some(Path::new("/home"))
            && let Some(folder) = folder.file_name()
        {
            program.place = format!("{}, {}", program.place, folder.to_string_lossy());
        }
    }

    fn read(&mut self, path: &str) -> Option<&str> {
        self.text.clear();
        File::open(path).ok()?.read_to_end(&mut self.text).ok()?;
        // A process may give itself any name.
        if std::str::from_utf8(&self.text).is_err() {
            self.text
                .iter_mut()
                .filter(|byte| !byte.is_ascii())
                .for_each(|byte| *byte = b'?');
        }
        std::str::from_utf8(&self.text).ok()
    }
}

/// Busy and total ticks of all threads since the start.
fn total_time(stat: &str) -> Option<(u64, u64)> {
    let numbers = stat
        .lines()
        .next()?
        .strip_prefix("cpu ")?
        .split_whitespace();
    // The two after these, for virtual machines, are already part of the first.
    let numbers: Vec<u64> = numbers
        .take(8)
        .filter_map(|number| number.parse().ok())
        .collect();
    let all: u64 = numbers.iter().sum();
    let idle = numbers.get(3)? + numbers.get(4)?;
    Some((all - idle, all))
}

/// The value of a line like `VmSwap:   12 kB`, in bytes.
fn field(text: &str, name: &str) -> Option<u64> {
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
    Some(line.split_whitespace().next()?.parse::<u64>().ok()? * 1024)
}

/// Used and total.
fn memory(info: &str) -> Option<(u64, u64)> {
    let total = field(info, "MemTotal")?;
    Some((total.saturating_sub(field(info, "MemAvailable")?), total))
}

/// Only real disks: not their partitions, nor zram, which is memory.
fn disks(text: &str) -> HashMap<String, (u64, u64)> {
    let real = |name: &str| Path::new("/sys/block").join(name).join("device").exists();
    text.lines()
        .filter_map(disk)
        .filter(|(name, _)| real(name))
        .collect()
}

fn disk(line: &str) -> Option<(String, (u64, u64))> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let number = |index: usize| fields.get(index)?.parse::<u64>().ok();
    // Sectors in this file always have 512 bytes.
    Some((
        (*fields.get(2)?).to_owned(),
        (number(12)?, (number(5)? + number(9)?) * 512),
    ))
}

/// Only real network cards: traffic of a VPN or container passes through one too.
fn network(text: &str) -> (u64, u64) {
    let real = |name: &str| {
        Path::new("/sys/class/net")
            .join(name)
            .join("device")
            .exists()
    };
    let cards = text
        .lines()
        .filter_map(card)
        .filter(|(name, ..)| real(name));
    cards.fold((0, 0), |sum, (_, received, sent)| {
        (sum.0 + received, sum.1 + sent)
    })
}

fn card(line: &str) -> Option<(&str, u64, u64)> {
    let (name, numbers) = line.split_once(':')?;
    let numbers: Vec<&str> = numbers.split_whitespace().collect();
    let number = |index: usize| numbers.get(index)?.parse::<u64>().ok();
    Some((name.trim(), number(0)?, number(8)?))
}

/// Without the program files, which the kernel can drop from memory at any time.
fn used(status: &str) -> u64 {
    ["RssAnon", "RssShmem", "VmSwap"]
        .iter()
        .filter_map(|name| field(status, name))
        .sum()
}

/// Anonymous and shared memory of a control group, each page counted once.
fn group_memory(group: &str) -> Option<u64> {
    let read = |file| fs::read_to_string(format!("/sys/fs/cgroup{group}/{file}")).ok();
    let stat = read("memory.stat")?;
    let bytes = |name: &str| {
        stat.lines().find_map(|line| {
            line.strip_prefix(name)?
                .strip_prefix(' ')?
                .parse::<u64>()
                .ok()
        })
    };
    let swap = read("memory.swap.current").and_then(|text| text.trim().parse::<u64>().ok());
    Some(bytes("anon")? + bytes("shmem")? + swap.unwrap_or_default())
}

#[derive(Default)]
struct Tab {
    started: u64,
    front: i32,
    /// CPU ticks of all its threads, and of those that read what programs print.
    time: u64,
    output: u64,
}

/// A line of `stat`; times in ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat<'a> {
    pub name: &'a str,
    pub parent: u32,
    pub job: i32,
    pub session: u32,
    pub front: i32,
    pub own: u64,
    pub reaped: u64,
    pub started: u64,
}

impl Stat<'_> {
    fn numbers(self) -> Stat<'static> {
        Stat { name: "", ..self }
    }
}

/// The name can contain spaces and brackets.
pub fn stat(text: &str) -> Option<Stat<'_>> {
    let (start, end) = (text.find('(')?, text.rfind(')')?);
    let rest: Vec<&str> = text.get(end + 1..)?.split_whitespace().collect();
    let number = |index: usize| rest.get(index)?.parse::<u64>().ok();
    let signed = |index: usize| rest.get(index)?.parse::<i32>().ok();
    Some(Stat {
        name: text.get(start + 1..end)?,
        parent: rest.get(1)?.parse().ok()?,
        job: signed(2)?,
        session: rest.get(3)?.parse().ok()?,
        front: signed(5)?,
        own: number(11)? + number(12)?,
        reaped: number(13)? + number(14)?,
        started: number(19)?,
    })
}

/// Nixpkgs renames wrapped programs to `.name-wrapped`, cut off after 15 letters.
fn tidy(name: &str) -> &str {
    let Some(inner) = name.strip_prefix('.') else {
        return name;
    };
    match inner.rfind('-') {
        Some(at) if at > 0 && "-wrapped_".starts_with(&inner[at..]) => &inner[..at],
        _ => inner,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_proc() {
        let line = "7 (a) b (c) S 1 2 3 4 5 6 7 8 9 10 30 12 0 0 20 0 1 0 555 9 9";
        let wanted = Stat {
            name: "a) b (c",
            parent: 1,
            job: 2,
            session: 3,
            front: 5,
            own: 42,
            reaped: 0,
            started: 555,
        };
        assert_eq!(stat(line), Some(wanted));
        assert_eq!(total_time("cpu  10 5 5 60 20 0 0 0 9 9\n"), Some((20, 100)));
        assert_eq!(
            used("RssAnon:\t 2 kB\nRssFile:\t 9 kB\nVmSwap:\t 1 kB\n"),
            3072
        );
        assert_eq!(
            memory("MemTotal: 10 kB\nMemAvailable: 4 kB\n"),
            Some((6144, 10240))
        );
    }

    #[test]
    fn devices() {
        let line = " 259 0 nvme0n1 100 1 2000 5 50 1 1000 7 0 321 12 0 0";
        assert_eq!(disk(line), Some(("nvme0n1".into(), (321, 3000 * 512))));
        assert_eq!(
            card("  eth0: 10 1 0 0 0 0 0 0 20 2 0"),
            Some(("eth0", 10, 20))
        );
        assert_eq!(card(" face |bytes packets"), None);
    }

    #[test]
    fn names() {
        let names = [
            (".ghostty-wrappe", "ghostty"),
            (".xwayland-satel", "xwayland-satel"),
            (".nautilus-wrapp", "nautilus"),
            ("brave", "brave"),
        ];
        for (raw, wanted) in names {
            assert_eq!(tidy(raw), wanted);
        }
    }

    #[test]
    fn finds_a_busy_process() {
        let mut sampler = Sampler::default();
        sampler.sample().unwrap();
        let end = Instant::now() + std::time::Duration::from_millis(300);
        while Instant::now() < end {}
        let sample = sampler.sample().unwrap();
        assert!((1..=ROWS).contains(&sample.top.len())); // few in a Nix build
        assert!(sample.cpu > 0.0 && sample.cpu <= 1.0);
        assert!(sampler.times[&std::process::id()].own > 0);
    }
}
