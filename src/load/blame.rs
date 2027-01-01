//! Which programs to blame for the load, out of hundreds of processes.
//!
//! A program can be many processes (a browser), and one that is busy can hide
//! below others: `rustc` below `cargo` below an agent in a tab of a terminal.
//! Processes are grouped by control group, which systemd makes one of for each
//! service, app and terminal tab. Inside a group the search goes down from parent
//! to child for as long as a single child accounts for most of the use.

use std::collections::HashMap;

/// Of one group.
const MOST_ROWS: usize = 3;
/// Shares below this are not worth a row of their own.
const LITTLE: f64 = 0.002;

/// One process.
#[derive(Clone, Debug, Default)]
pub struct Node {
    pub pid: u32,
    pub parent: u32,
    /// In ticks after boot. With the number it names one process for good.
    pub started: u64,
    pub name: String,
    /// Path of its control group.
    pub group: String,
    /// Process group, and the one that its terminal listens to.
    pub job: i32,
    pub front: i32,
    pub leads_session: bool,
    pub is_root: bool,
    /// Started so recently that it may be one of many short-lived helpers.
    pub young: bool,
    /// Share of all CPU threads together, 0 to 1.
    pub cpu: f64,
    /// Bytes, including what was moved to swap.
    pub memory: u64,
}

impl Node {
    /// A shell that waits for commands: these are separate programs, not its helpers.
    pub fn is_prompt(&self) -> bool {
        self.leads_session && self.front > 0 && is_shell(&self.name)
    }

    /// Starts programs that have nothing to do with each other.
    fn is_launcher(&self) -> bool {
        self.is_prompt() || self.name == "systemd" || is_compositor(&self.name)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Program,
    /// Runs as root, outside of a terminal.
    System,
    Kernel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub pid: u32,
    pub started: u64,
    /// Gets the normal signal. Helpers do not: the program closes them itself, and
    /// losing them first looks like a crash to it.
    pub closes: bool,
}

/// A row of the window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Program {
    /// Its uppermost process.
    pub pid: u32,
    pub started: u64,
    pub name: String,
    /// What it runs in, to tell one `python3` from another.
    pub place: String,
    pub kind: Kind,
    pub cpu: f64,
    pub memory: u64,
    /// The uppermost first.
    pub members: Vec<Member>,
}

impl Program {
    pub fn is(&self, other: &Self) -> bool {
        (self.pid, self.started) == (other.pid, other.started)
    }

    pub fn share(&self, total: u64) -> f64 {
        self.cpu.max(self.memory as f64 / total as f64)
    }
}

/// The programs that use the most, the largest first. `total` is all memory and
/// `limit` tells what a control group really uses: a sum counts shared memory twice.
pub fn programs(
    nodes: &[Node],
    total: u64,
    rows: usize,
    limit: impl Fn(&str) -> Option<u64>,
) -> Vec<Program> {
    let mut forest = Forest::new(nodes, total);
    let mut found = Vec::new();
    for roots in forest.units() {
        for _ in 0..MOST_ROWS {
            let Some(mut program) = forest.take(&roots) else {
                break;
            };
            let group = nodes[roots[0]].group.as_str();
            // Only of those that can get a row, as each needs two more files.
            if program.members.len() > 1
                && program.share(total) > 0.01
                && let Some(limit) = limit(group)
            {
                program.memory = program.memory.min(limit);
            }
            found.push(program);
        }
    }
    found.sort_by(|a, b| b.share(total).total_cmp(&a.share(total)));
    found.truncate(rows);
    found
}

struct Forest<'a> {
    nodes: &'a [Node],
    total: f64,
    parent: Vec<Option<usize>>,
    children: Vec<Vec<usize>>,
    /// Has a row already.
    taken: Vec<bool>,
    /// Of the process and everything below it.
    cpu: Vec<f64>,
    memory: Vec<f64>,
}

impl<'a> Forest<'a> {
    fn new(nodes: &'a [Node], total: u64) -> Self {
        let places: HashMap<u32, usize> = nodes
            .iter()
            .enumerate()
            .map(|(at, node)| (node.pid, at))
            .collect();
        let parent: Vec<Option<usize>> = nodes
            .iter()
            .map(|node| {
                let at = *places.get(&node.parent)?;
                (nodes[at].group == node.group && !nodes[at].is_launcher()).then_some(at)
            })
            .collect();
        let mut children = vec![Vec::new(); nodes.len()];
        for (at, parent) in parent.iter().enumerate() {
            if let Some(parent) = parent {
                children[*parent].push(at);
            }
        }
        let zeros = vec![0.0; nodes.len()];
        let taken = vec![false; nodes.len()];
        Self {
            nodes,
            total: total as f64,
            parent,
            children,
            taken,
            cpu: zeros.clone(),
            memory: zeros,
        }
    }

    /// Uppermost processes of what counts as one program at first.
    fn units(&self) -> Vec<Vec<usize>> {
        let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for (at, node) in self.nodes.iter().enumerate() {
            if self.parent[at].is_none() {
                groups.entry(&node.group).or_default().push(at);
            }
        }
        let mut units = Vec::with_capacity(groups.len());
        for (group, roots) in groups {
            if is_tab(group) || roots.iter().any(|root| self.nodes[*root].is_launcher()) {
                units.extend(roots.into_iter().map(|root| vec![root]));
            } else {
                units.push(roots);
            }
        }
        units
    }

    /// Everything from `root` down, parents before their children.
    fn below(&self, root: usize) -> Vec<usize> {
        let mut all = if self.taken[root] {
            Vec::new()
        } else {
            vec![root]
        };
        let mut next = 0;
        while let Some(&at) = all.get(next) {
            all.extend(
                self.children[at]
                    .iter()
                    .filter(|child| !self.taken[**child]),
            );
            next += 1;
        }
        all
    }

    /// The program to blame most for what is left of these.
    fn take(&mut self, roots: &[usize]) -> Option<Program> {
        let (mut cpu, mut memory) = (0.0, 0.0);
        for &root in roots {
            let all = self.below(root);
            for &at in &all {
                self.cpu[at] = self.nodes[at].cpu;
                self.memory[at] = self.nodes[at].memory as f64 / self.total;
            }
            for &at in all.iter().skip(1).rev() {
                let parent = self.parent[at]?;
                self.cpu[parent] += self.cpu[at];
                self.memory[parent] += self.memory[at];
            }
            if !self.taken[root] {
                cpu += self.cpu[root];
                memory += self.memory[root];
            }
        }
        if cpu.max(memory) < LITTLE {
            return None;
        }

        let use_of = if cpu >= memory {
            &self.cpu
        } else {
            &self.memory
        };
        let mut most = cpu.max(memory);
        let mut blamed: Option<usize> = None;
        loop {
            let below = blamed.map_or(roots, |at| &self.children[at]);
            let left = below.iter().copied().filter(|at| !self.taken[*at]);
            let Some(child) = left.max_by(|a, b| use_of[*a].total_cmp(&use_of[*b])) else {
                break;
            };
            if use_of[child] * 3.0 < most * 2.0 {
                break;
            }
            if let Some(at) = blamed {
                let (above, below) = (&self.nodes[at], &self.nodes[child]);
                // Its own helper, or a compiler that is gone in a moment.
                if !is_wrapper(&above.name) && (above.name == below.name || below.young) {
                    break;
                }
            }
            most = use_of[child];
            blamed = Some(child);
        }

        let tops = blamed.map_or_else(|| roots.to_vec(), |at| vec![at]);
        let mut all: Vec<usize> = tops.iter().flat_map(|top| self.below(*top)).collect();
        if blamed.is_none() {
            // The oldest stands for all of them.
            let first = |at: &usize| (is_wrapper(&self.nodes[*at].name), self.nodes[*at].started);
            let at = (0..all.len()).min_by_key(|at| first(&all[*at]))?;
            all[..=at].rotate_right(1);
        }
        let program = self.program(blamed, &all);
        all.iter().for_each(|at| self.taken[*at] = true);
        Some(program)
    }

    fn program(&self, blamed: Option<usize>, all: &[usize]) -> Program {
        let top = &self.nodes[all[0]];
        let home = unit(&top.group);
        // Android calls the parent of all apps that.
        let is_nameless = blamed.is_none() || ["init", "main"].contains(&top.name.as_str());
        let name = if is_nameless && !home.is_empty() {
            home.clone()
        } else {
            top.name.clone()
        };
        let is_kernel = top.group == "/";
        let mut members: Vec<Member> = all
            .iter()
            .map(|&at| {
                let node = &self.nodes[at];
                let is_helper = self.parent[at].is_some_and(|parent| {
                    self.nodes[parent].name == node.name
                        && !is_wrapper(&node.name)
                        && all.contains(&parent)
                });
                Member {
                    pid: node.pid,
                    started: node.started,
                    closes: !is_helper && !is_sandbox(&node.name),
                }
            })
            .collect();
        if members.iter().all(|member| !member.closes) {
            members[0].closes = true;
        }

        // The program that started it says more than the name of the service.
        let mut above = self.parent[all[0]];
        while let Some(at) = above
            && (is_wrapper(&self.nodes[at].name) || self.nodes[at].name == name)
        {
            above = self.parent[at];
        }
        let above = above.map(|at| self.nodes[at].name.as_str());
        let place = match (above, is_tab(&top.group)) {
            _ if is_kernel => "kernel".into(),
            (Some(above), true) => format!("{above} in Ghostty"),
            (None, true) => "Ghostty".into(),
            (Some(above), false) if blamed.is_some() => above.into(),
            _ => home.clone(),
        };
        Program {
            pid: top.pid,
            started: top.started,
            place: if place.starts_with(&name) || name == home || is_wrapper(&place) {
                String::new()
            } else {
                place
            },
            name,
            kind: match () {
                () if is_kernel => Kind::Kernel,
                () if top.is_root && !is_tab(&top.group) => Kind::System,
                () => Kind::Program,
            },
            cpu: all.iter().map(|at| self.nodes[*at].cpu).sum(),
            memory: all.iter().map(|at| self.nodes[*at].memory).sum(),
            members,
        }
    }
}

/// Killing one ends the desktop.
pub fn is_compositor(name: &str) -> bool {
    let names = [
        "niri",
        "sway",
        "Hyprland",
        "river",
        "labwc",
        "wayfire",
        "cosmic-comp",
        "kwin_wayland",
        "gnome-shell",
    ];
    names.contains(&name)
}

/// Ghostty puts each tab in a control group.
pub fn is_tab(group: &str) -> bool {
    group.contains("ghostty-surface")
}

fn is_shell(name: &str) -> bool {
    ["sh", "bash", "zsh", "dash", "fish", "nu"].contains(&name)
}

fn is_sandbox(name: &str) -> bool {
    ["bwrap", "pasta", "pasta.avx2", "xdg-dbus-proxy"].contains(&name)
}

/// Only runs something else.
fn is_wrapper(name: &str) -> bool {
    is_shell(name) || is_sandbox(name) || ["sudo", "env", "timeout", "nice", "time"].contains(&name)
}

/// The readable part of the name of a service, app or container.
fn unit(group: &str) -> String {
    if group == "/" {
        return "Linux kernel".into();
    }
    let last = group.rsplit('/').next().unwrap_or_default();
    if let Some(container) = last.strip_prefix("lxc.payload.") {
        return container.to_owned();
    }
    let name = last
        .strip_suffix(".service")
        .or_else(|| last.strip_suffix(".scope"));
    let name = name.unwrap_or_default().replace("\\x2d", "-");
    // Made up by systemd-run, and by niri from 26.12 on.
    if name.starts_with("run-") || name.starts_with("niri-spawn-") {
        return String::new();
    }
    // The last start is that of apps in a sandbox of Nixbox. Which instance of a template it is says nothing, nor does the number of a scope.
    let name = name.split('@').next().unwrap_or_default();
    let name = name.trim_end_matches(|letter: char| letter.is_ascii_digit() || letter == '-');
    let name = ["app-", "niri-", "sandboxed-"]
        .iter()
        .fold(name, |name, start| name.strip_prefix(start).unwrap_or(name));
    // `com.mitchellh.ghostty`
    let name = if name.matches('.').count() > 1 {
        name.rsplit('.').next().unwrap_or(name)
    } else {
        name
    };
    name.to_owned()
}

/// The control group of the service, app or container, without groups it made itself.
pub fn group(cgroup: &str) -> &str {
    let path = cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .unwrap_or_default();
    let end = [".service", ".scope"].iter().filter_map(|kind| {
        let start = path.rfind(&format!("{kind}/"))?;
        Some(start + kind.len())
    });
    let is_unit = path.ends_with(".service") || path.ends_with(".scope");
    if is_unit {
        path
    } else {
        end.max().map_or(path, |end| &path[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAB: &str = "/app.slice/app-ghostty-surface-transient-8.scope";
    const GB: u64 = 1 << 30;

    fn node(pid: u32, parent: u32, name: &str, group: &str, cpu: f64, memory: u64) -> Node {
        let is_prompt = name == "zsh";
        Node {
            pid,
            parent,
            started: pid.into(),
            name: name.into(),
            group: group.into(),
            front: i32::from(is_prompt),
            leads_session: is_prompt,
            cpu,
            memory,
            ..Node::default()
        }
    }

    fn rows(nodes: &[Node]) -> Vec<Program> {
        programs(nodes, 16 * GB, 5, |_| None)
    }

    fn pids(program: &Program, closes: bool) -> Vec<u32> {
        program
            .members
            .iter()
            .filter(|member| member.closes || !closes)
            .map(|member| member.pid)
            .collect()
    }

    #[test]
    fn blames_what_runs_in_the_terminal() {
        let mut nodes = vec![
            node(1, 0, "ghostty", "/ghostty.service", 0.01, GB),
            node(2, 1, "zsh", TAB, 0.0, 0),
            node(3, 2, "happier", TAB, 0.0, GB / 16),
            node(4, 3, "claude", TAB, 0.01, GB / 2),
            node(5, 4, "bash", TAB, 0.0, 0),
            node(6, 5, "cargo", TAB, 0.05, GB / 16),
        ];
        nodes.extend((7..15).map(|pid| node(pid, 6, "rustc", TAB, 0.1, GB / 64)));
        let rows = rows(&nodes);
        assert_eq!(
            (rows[0].name.as_str(), rows[0].place.as_str()),
            ("cargo", "claude in Ghostty")
        );
        assert_eq!(rows[0].members.len(), 9);
        assert!((rows[0].cpu - 0.85).abs() < 1e-9);
        assert_eq!((rows[1].name.as_str(), rows[1].pid), ("ghostty", 1));
        assert_eq!(
            (rows[2].name.as_str(), rows[2].place.as_str()),
            ("claude", "happier in Ghostty")
        );
        assert!(rows.iter().all(|row| row.name != "zsh"));
    }

    #[test]
    fn other_terminals_do_not_hide_programs_either() {
        let group = "/app.slice/app-niri-foot-128.scope";
        let nodes = [
            node(1, 0, "foot", group, 0.02, 0),
            node(2, 1, "zsh", group, 0.0, 0),
            node(3, 2, "make", group, 0.0, 0),
            node(4, 3, "cc1", group, 0.5, 0),
        ];
        let found = rows(&nodes);
        assert_eq!(
            (found[0].name.as_str(), found[0].place.as_str()),
            ("cc1", "make")
        );
        assert_eq!(
            (found[1].name.as_str(), pids(&found[1], false)),
            ("foot", vec![1, 2])
        );
    }

    #[test]
    fn finds_the_one_that_is_stuck() {
        let mut nodes = [
            node(4, 0, "claude", TAB, 0.0, 0),
            node(5, 4, "sh", TAB, 0.0, 0),
            node(6, 5, "make", TAB, 0.0, 0),
            node(7, 6, "cc1", TAB, 0.9, 0),
        ];
        assert_eq!(rows(&nodes)[0].name, "cc1");
        // The next one is about to take its place.
        nodes[3].young = true;
        assert_eq!(rows(&nodes)[0].name, "make");
    }

    #[test]
    fn a_browser_is_one_program() {
        let group = "/sandboxed.slice/sandboxed-brave@2-4-6_8-1000.service";
        let mut nodes = vec![
            node(1, 0, "pasta", group, 0.0, 0),
            node(2, 0, "bwrap", group, 0.0, 0),
        ];
        nodes.push(node(3, 2, "brave", group, 0.01, GB));
        nodes.push(node(4, 3, "brave", group, 0.0, 0));
        nodes.push(node(5, 4, "brave", group, 0.7, GB));
        let found = rows(&nodes);
        assert_eq!(
            (found[0].name.as_str(), found[0].place.as_str()),
            ("brave", "")
        );
        assert_eq!(pids(&found[0], false), [3, 4, 5]);
        assert_eq!(pids(&found[0], true), [3]);
        assert_eq!(found[0].memory, 2 * GB);
        assert_eq!(programs(&nodes, 16 * GB, 5, |_| Some(GB))[0].memory, GB);
    }

    #[test]
    fn separate_programs_stay_apart() {
        let group = "/session.slice/niri.service";
        let nodes = [
            node(1, 0, "niri", group, 0.2, GB),
            node(2, 1, "xwayland-satel", group, 0.0, GB / 8),
            node(3, 2, "Xwayland", group, 0.3, GB / 8),
        ];
        let found = rows(&nodes);
        assert_eq!(pids(&found[0], false), [3]);
        assert_eq!(pids(&found[1], false), [1]);

        let kernel = [
            node(2, 0, "kthreadd", "/", 0.0, 0),
            node(9, 2, "kswapd0", "/", 0.3, 0),
            node(10, 2, "kworker", "/", 0.2, 0),
        ];
        let found = rows(&kernel);
        assert_eq!(
            (found[0].name.as_str(), found[0].kind),
            ("kthreadd", Kind::Kernel)
        );
        assert_eq!(rows(&kernel[..2])[0].name, "kswapd0");
    }

    #[test]
    fn a_service_without_a_main_culprit_has_its_name() {
        let group = "/lxc.payload.waydroid";
        let nodes = [
            node(5, 0, "init", group, 0.1, 0),
            node(3, 0, "surfaceflinger", group, 0.1, 0),
        ];
        let found = rows(&nodes);
        assert_eq!((found[0].name.as_str(), found[0].pid), ("waydroid", 3));
        assert_eq!(pids(&found[0], true), [3, 5]);
        let nodes = [
            node(5, 0, "main", group, 0.1, 0),
            node(6, 5, "youtube", group, 0.02, 0),
        ];
        assert_eq!(
            (
                rows(&nodes)[0].name.as_str(),
                rows(&nodes)[0].place.as_str()
            ),
            ("waydroid", "")
        );
    }

    #[test]
    fn groups() {
        assert_eq!(group("0::/a/x.service/sub/y\n"), "/a/x.service");
        assert_eq!(
            group("0::/u/user@1000.service/app.slice/b.scope\n"),
            "/u/user@1000.service/app.slice/b.scope"
        );
        assert_eq!(group("0::/lxc.payload.waydroid\n"), "/lxc.payload.waydroid");
        assert_eq!(unit("/"), "Linux kernel");
        assert_eq!(unit("/system.slice/clef-watch.service"), "clef-watch");
        assert_eq!(unit("/a/app.slice/app-niri-java-128.scope"), "java");
        assert_eq!(unit("/app.slice/run-p12-i34.scope"), "");
        assert_eq!(unit("/a/app.slice/niri-spawn-128.scope"), "");
        assert_eq!(unit("/a/x\\x2dy.service"), "x-y");
        assert_eq!(unit("/a/app-com.mitchellh.ghostty.service"), "ghostty");
    }
}
