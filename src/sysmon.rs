//! The machine's load for the tree's MACHINE section: CPU, memory, swap, GPU and temperatures. Sampled on a thread of
//! its own while the tree is on screen: CPU, memory and GPU every 2 s, the temperature sensors every 6 s (reading
//! them takes ~50 ms on Apple silicon). sysinfo does the work; an Intel GPU's load, which it doesn't give, comes
//! from the engine time in the DRM fdinfo of this user's processes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{Components, Gpus, Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone, Default, Debug)]
pub struct Stats {
    /// "Apple M4", "Intel(R) Core(TM) i5-14400"
    pub cpu_name: String,
    pub cores: usize,
    /// %
    pub cpu: f32,
    /// the hottest CPU sensor (Apple silicon: SoC die), °C
    pub cpu_temp: Option<f32>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub gpu_name: Option<String>,
    /// %
    pub gpu: Option<f32>,
    pub gpu_temp: Option<f32>,
    /// a discrete GPU's own memory: used, total (unified or shared memory isn't counted here)
    pub vram: Option<(u64, u64)>,
    /// the processes using the most CPU / memory, while the process list is open
    pub top_cpu: Vec<Proc>,
    pub top_mem: Vec<Proc>,
}

#[derive(Clone, Default, Debug)]
pub struct Proc {
    pub pid: u32,
    /// "python3", "Google Chrome Helper (Renderer)"
    pub name: String,
    /// its arguments, with ~ for the home folder
    pub args: String,
    /// % of one core, as top and Activity Monitor count it
    pub cpu: f32,
    pub mem: u64,
    /// this user's: one the app may stop
    pub mine: bool,
    /// when it started (s since the epoch): a pid the system gave to another process since doesn't match
    pub start: u64,
    /// its parent, the parent's parent… (to tell the tab or the Claude it came from)
    pub ancestors: Vec<u32>,
}

/// how many processes the list shows
pub const TOP: usize = 6;

pub struct Monitor {
    latest: Arc<Mutex<Option<Stats>>>,
    wanted: Arc<AtomicBool>,
    procs: Arc<AtomicBool>,
}

impl Monitor {
    pub fn start() -> Self {
        let latest = Arc::new(Mutex::new(None));
        let wanted = Arc::new(AtomicBool::new(false));
        let procs = Arc::new(AtomicBool::new(false));
        let (out, on, list) = (latest.clone(), wanted.clone(), procs.clone());
        std::thread::Builder::new()
            .name("sysmon".into())
            .spawn(move || sample_loop(&out, &on, &list))
            .ok();
        Monitor { latest, wanted, procs }
    }

    pub fn latest(&self) -> Option<Stats> {
        self.latest.lock().ok()?.clone()
    }

    /// sample only while someone looks (the tree on screen)
    pub fn want(&mut self, on: bool) {
        self.wanted.store(on, Ordering::Relaxed);
    }

    /// also list the top processes (reading every process: ~5 ms on a Mac, ~15 ms with 2000 on Linux)
    pub fn want_procs(&mut self, on: bool) {
        self.procs.store(on, Ordering::Relaxed);
    }
}

fn sample_loop(out: &Mutex<Option<Stats>>, wanted: &AtomicBool, procs_wanted: &AtomicBool) {
    let Ok(mut sys) = System::new() else { return };
    let mut comps = Components::new_with_refreshed_list().ok();
    let mut gpus = Gpus::new_with_refreshed_list().ok();
    // sysinfo's GPU list keeps the PCI ID database it took the GPU's name from (~2.5 MB in 25 000 allocations): once
    // read, kept only where it tells more than the name (the load, the GPU's own memory: AMD, NVIDIA); Intel's load
    // comes from DRM, Apple's from nowhere
    let mut gpu_named: Option<Option<String>> = None;
    let mut drm = DrmBusy::new();
    let mut temps_at: Option<Instant> = None;
    let (mut cpu_temp, mut gpu_temp) = (None, None);
    let mut primed = false;
    // the processes, only while their list is open (dropped when it closes: 2000 processes are a few MB)
    let mut procs: Option<System> = None;
    // each process's CPU, smoothed over the last readings: the list's order doesn't flip on every spike
    let mut smooth: HashMap<u32, f32> = HashMap::new();
    loop {
        if !wanted.load(Ordering::Relaxed) {
            primed = false;
            procs = None;
            smooth.clear();
            std::thread::sleep(Duration::from_millis(400));
            continue;
        }
        let list = procs_wanted.load(Ordering::Relaxed);
        if !list {
            procs = None;
            smooth.clear();
        }
        // loads are measured between two readings: take the first one now rather than show a 0 % (or the
        // average since the tree was last on screen) for the first 2 s
        if !primed || list && procs.is_none() {
            if !primed {
                sys.refresh_cpu_all();
                if let Some(d) = drm.as_mut() {
                    d.busy();
                }
            }
            if list {
                procs = System::new().ok();
                if let Some(p) = procs.as_mut() {
                    refresh_procs(p);
                }
            }
            primed = true;
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(250)));
        }
        sys.refresh_cpu_all();
        sys.refresh_memory();
        if let Some(g) = gpus.as_mut() {
            g.refresh(false);
        }
        if temps_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(6)) {
            temps_at = Some(Instant::now());
            if let Some(c) = comps.as_mut() {
                c.refresh(false);
                let temps: Vec<(String, f32)> = c.iter().filter_map(|c| Some((c.label().to_string(), c.temperature()?))).collect();
                (cpu_temp, gpu_temp) = pick_temps(&temps);
            }
        }
        let (top_cpu, top_mem) = match procs.as_mut() {
            Some(p) => {
                refresh_procs(p);
                top(p, &mut smooth)
            }
            None => Default::default(),
        };
        let gpu = gpus.as_ref().and_then(|g| g.iter().max_by_key(|g| g.total_memory().unwrap_or(0)));
        let has_gpu = gpu.is_some() || gpu_named.is_some();
        let stats = Stats {
            cpu_name: sys.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
            cores: sys.cpus().len(),
            cpu: sys.global_cpu_usage(),
            cpu_temp,
            mem_used: sys.used_memory(),
            mem_total: sys.total_memory(),
            swap_used: sys.used_swap(),
            swap_total: sys.total_swap(),
            gpu_name: gpu.and_then(|g| g.model()).map(str::to_string).or_else(|| gpu_named.clone().flatten()),
            gpu: gpu.and_then(|g| g.usage()).or_else(|| drm.as_mut().filter(|_| has_gpu).and_then(DrmBusy::busy)),
            gpu_temp,
            vram: gpu
                .filter(|g| !g.vendor().is_some_and(|v| ["apple", "intel"].iter().any(|n| v.to_ascii_lowercase().contains(n))))
                .and_then(|g| Some((g.used_memory()?, g.total_memory()?)))
                .filter(|&(used, total)| used > 0 && total > 0),
            top_cpu,
            top_mem,
        };
        if gpu.is_some_and(|g| g.usage().is_none()) && stats.vram.is_none() {
            gpu_named = Some(stats.gpu_name.clone());
            gpus = None;
        }
        if let Ok(mut l) = out.lock() {
            *l = Some(stats);
        }
        // 2 s, cut short when the process list opens
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(100));
            if procs.is_none() && procs_wanted.load(Ordering::Relaxed) {
                break;
            }
        }
    }
}

fn proc_kind() -> ProcessRefreshKind {
    // processes only, not every thread (Linux lists threads as tasks of their own)
    ProcessRefreshKind::nothing().with_cpu().with_memory().with_user(UpdateKind::OnlyIfNotSet).with_cmd(UpdateKind::OnlyIfNotSet).without_tasks()
}

fn refresh_procs(sys: &mut System) {
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, proc_kind());
}

/// the TOP processes by CPU (smoothed: half the last reading, half what came before) and by memory
fn top(sys: &System, smooth: &mut HashMap<u32, f32>) -> (Vec<Proc>, Vec<Proc>) {
    let me = unsafe { libc::getuid() };
    let parents: HashMap<u32, u32> = sys.processes().iter().filter_map(|(pid, p)| Some((pid.as_u32(), p.parent()?.as_u32()))).collect();
    let all: Vec<&Process> = sys.processes().values().filter(|p| p.thread_kind().is_none()).collect();
    *smooth = all
        .iter()
        .map(|p| {
            let pid = p.pid().as_u32();
            (pid, smooth.get(&pid).map_or(p.cpu_usage(), |before| (before + p.cpu_usage()) / 2.0))
        })
        .collect();
    let cpu = |p: &Process| smooth.get(&p.pid().as_u32()).copied().unwrap_or(0.0);
    let pick = |key: &dyn Fn(&Process) -> f64| -> Vec<Proc> {
        let mut v = all.clone();
        v.sort_by(|a, b| key(b).total_cmp(&key(a)));
        v.into_iter().take(TOP).map(|p| proc_of(p, cpu(p), me, &parents)).collect()
    };
    (pick(&|p| cpu(p) as f64), pick(&|p| p.memory() as f64))
}

fn proc_of(p: &Process, cpu: f32, me: u32, parents: &HashMap<u32, u32>) -> Proc {
    let pid = p.pid().as_u32();
    let mut ancestors = vec![];
    let mut at = pid;
    while let Some(&up) = parents.get(&at) {
        if up == 0 || up == at || ancestors.len() >= 64 || ancestors.contains(&up) {
            break;
        }
        ancestors.push(up);
        at = up;
    }
    let cmd = command(p.cmd().iter().map(|a| a.to_string_lossy().to_string()).collect());
    Proc {
        pid,
        name: proc_name(&p.name().to_string_lossy(), cmd.first().map(String::as_str)),
        args: args_line(&cmd, &std::env::var("HOME").unwrap_or_default()),
        cpu,
        mem: p.memory(),
        mine: p.user_id().is_some_and(|u| **u == me),
        start: p.start_time(),
        ancestors,
    }
}

/// Chrome, Electron and the like rewrite their command line on Linux (setproctitle) as one string: split it back
fn command(cmd: Vec<String>) -> Vec<String> {
    match cmd.as_slice() {
        [one] if cfg!(target_os = "linux") && one.contains(' ') => one.split_whitespace().map(str::to_string).collect(),
        _ => cmd,
    }
}

/// the process's name; Linux cuts it at 15 characters, so the program's own name when that's the longer one
fn proc_name(name: &str, program: Option<&str>) -> String {
    let base = program.and_then(|p| std::path::Path::new(p).file_name()).map(|b| b.to_string_lossy().to_string());
    match base {
        Some(b) if b.len() > name.len() && b.starts_with(name) && !name.is_empty() => b,
        _ => name.to_string(),
    }
}

/// the arguments after the program, ~ for home, at most 300 characters
fn args_line(cmd: &[String], home: &str) -> String {
    let mut s = cmd.iter().skip(1).map(|a| if !home.is_empty() && a.starts_with(home) { a.replacen(home, "~", 1) } else { a.clone() }).collect::<Vec<_>>().join(" ");
    if s.chars().count() > 300 {
        s = s.chars().take(300).collect::<String>() + "…";
    }
    s
}

/// the process listed as pid is still running (same start time, not a later one given the same pid)
/// A process's start time, as `alive` compares it; None when it is gone
pub fn start_of(pid: u32) -> Option<u64> {
    let mut s = System::new().ok()?;
    let id = Pid::from_u32(pid);
    s.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, ProcessRefreshKind::nothing().without_tasks());
    s.process(id).map(|p| p.start_time())
}

pub fn alive(pid: u32, start: u64) -> bool {
    let Ok(mut s) = System::new() else { return false };
    let id = Pid::from_u32(pid);
    s.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, ProcessRefreshKind::nothing().without_tasks());
    s.process(id).is_some_and(|p| p.start_time() == start && !matches!(p.status(), sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead))
}

/// ask the process to quit (SIGTERM, as closing it would), or end it at once (SIGKILL); only if it's still the one
/// listed
pub fn stop(pid: u32, start: u64, force: bool) -> Result<(), String> {
    if pid <= 1 || pid == std::process::id() || !alive(pid, start) {
        return Err("it isn't running any more".into());
    }
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    if unsafe { libc::kill(pid as libc::pid_t, sig) } == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    Err(match e.raw_os_error() {
        Some(libc::EPERM) => "no permission: it belongs to another user (root?)".into(),
        Some(libc::ESRCH) => "it isn't running any more".into(),
        _ => e.to_string(),
    })
}

/// a process's memory: 412 MB, 1.2 GB
pub fn mem_short(bytes: u64) -> String {
    if bytes >= 1 << 30 { format!("{} GB", gb(bytes)) } else { format!("{} MB", bytes >> 20) }
}

/// CPU: Intel's package, AMD's Tctl/Tdie, else the hottest sensor saying cpu; Apple silicon: the hottest SoC die
/// sensor (PMU tdie*). GPU: an AMD/NVIDIA sensor (Apple silicon and Intel iGPUs have none of their own).
fn pick_temps(temps: &[(String, f32)]) -> (Option<f32>, Option<f32>) {
    let hottest = |pred: &dyn Fn(&str) -> bool| temps.iter().filter(|(l, t)| pred(&l.to_ascii_lowercase()) && *t > 0.0 && *t < 150.0).map(|(_, t)| *t).reduce(f32::max);
    let cpu = hottest(&|l| l.contains("package id"))
        .or_else(|| hottest(&|l| l.contains("tctl") || l.contains("tdie") && !l.starts_with("pmu")))
        .or_else(|| hottest(&|l| l.starts_with("pmu") && l.contains("tdie")))
        .or_else(|| hottest(&|l| l.contains("cpu") && !l.contains("tin")));
    let gpu = hottest(&|l| l.contains("amdgpu") || l.contains("nvidia") || l.contains("gpu"));
    (cpu, gpu)
}

/// A GPU's load on Linux when sysinfo has none (Intel's i915 and xe): the engine time its clients used, from the DRM
/// fdinfo of this user's processes (/proc/<pid>/fdinfo/<fd>, as intel_gpu_top and nvtop read it), for the busiest
/// engine class, as Task Manager shows it. (How long the GPU was awake, its RC6 residency, says 30 % on an idle
/// desktop: the display keeps it up.)
struct DrmBusy {
    /// fdinfo of the DRM files open at the last look for them (every 10 s)
    fds: Vec<std::path::PathBuf>,
    found_at: Option<Instant>,
    last: Option<(Snapshot, Instant)>,
}

/// per client (device + client id): engine class → (busy ns or cycles, the GPU's total cycles for xe)
type Snapshot = HashMap<String, HashMap<String, (u64, Option<u64>)>>;

impl DrmBusy {
    fn new() -> Option<Self> {
        cfg!(target_os = "linux").then(|| DrmBusy { fds: vec![], found_at: None, last: None })
    }

    fn find_fds(&mut self) {
        self.fds.clear();
        let Ok(procs) = std::fs::read_dir("/proc") else { return };
        for p in procs.flatten() {
            let pid = p.file_name();
            if !pid.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(fds) = std::fs::read_dir(p.path().join("fd")) else { continue }; // another user's
            for fd in fds.flatten() {
                if std::fs::read_link(fd.path()).is_ok_and(|t| t.starts_with("/dev/dri/")) {
                    self.fds.push(p.path().join("fdinfo").join(fd.file_name()));
                }
            }
        }
        self.found_at = Some(Instant::now());
    }

    fn snapshot(&self) -> (Snapshot, HashMap<String, u64>) {
        let (mut snap, mut capacity) = (Snapshot::new(), HashMap::new());
        for path in &self.fds {
            let Ok(text) = std::fs::read_to_string(path) else { continue }; // closed since
            let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(':')).map(str::trim);
            let Some(id) = field("drm-client-id") else { continue };
            let client = format!("{}/{id}", field("drm-pdev").unwrap_or(""));
            if snap.contains_key(&client) {
                continue; // the same client through another fd
            }
            let mut engines = HashMap::new();
            for l in text.lines() {
                let Some((k, v)) = l.split_once(':') else { continue };
                let n = |v: &str| v.split_whitespace().next()?.parse::<u64>().ok();
                if let Some(class) = k.strip_prefix("drm-engine-capacity-") {
                    capacity.insert(class.to_string(), n(v).unwrap_or(1).max(1));
                } else if let Some(class) = k.strip_prefix("drm-engine-") {
                    engines.entry(class.to_string()).or_insert((0, None)).0 = n(v).unwrap_or(0);
                } else if let Some(class) = k.strip_prefix("drm-total-cycles-") {
                    engines.entry(class.to_string()).or_insert((0, None)).1 = n(v);
                } else if let Some(class) = k.strip_prefix("drm-cycles-") {
                    engines.entry(class.to_string()).or_insert((0, None)).0 = n(v).unwrap_or(0);
                }
            }
            snap.insert(client, engines);
        }
        (snap, capacity)
    }

    fn busy(&mut self) -> Option<f32> {
        if self.found_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(10)) {
            self.find_fds();
        }
        let (now, capacity) = self.snapshot();
        let at = Instant::now();
        let (prev, t0) = self.last.replace((now.clone(), at))?;
        let wall_ns = at.duration_since(t0).as_nanos() as f64;
        busiest(&prev, &now, &capacity, wall_ns)
    }
}

/// the busiest engine class between two snapshots, %; clients that came or went meanwhile are left out
fn busiest(prev: &Snapshot, now: &Snapshot, capacity: &HashMap<String, u64>, wall_ns: f64) -> Option<f32> {
    let mut used: HashMap<&str, (f64, f64)> = HashMap::new(); // class → (busy, out of)
    for (client, engines) in now {
        let Some(before) = prev.get(client) else { continue };
        for (class, &(busy, total)) in engines {
            let Some(&(busy0, total0)) = before.get(class) else { continue };
            let cap = *capacity.get(class).unwrap_or(&1) as f64;
            let e = used.entry(class).or_default();
            e.0 += busy.saturating_sub(busy0) as f64;
            e.1 = match (total, total0) {
                (Some(t), Some(t0)) => e.1.max(t.saturating_sub(t0) as f64 * cap), // xe: GPU cycles
                _ => wall_ns * cap,                                                 // i915: ns
            };
        }
    }
    if wall_ns <= 0.0 {
        return None;
    }
    let pct = used.values().filter(|(_, of)| *of > 0.0).map(|(b, of)| (b / of * 100.0) as f32).fold(0.0, f32::max);
    Some(pct.clamp(0.0, 100.0))
}

/// memory in GB as the OS shows it (GiB): 12.6, 16, 5.4
pub fn gb(bytes: u64) -> String {
    let g = bytes as f64 / (1u64 << 30) as f64;
    let s = if g >= 99.95 { format!("{g:.0}") } else { format!("{g:.1}") };
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}

/// "12.9/16 GB": the total rounded to whole GB from 10 GB on, so a row stays short
pub fn used_of(used: u64, total: u64) -> String {
    let t = total as f64 / (1u64 << 30) as f64;
    let total = if t >= 10.0 { format!("{t:.0}") } else { gb(total) };
    format!("{}/{total} GB", gb(used))
}

/// The longest `used_of` gives for this total, to size its column: "88.8/36 GB", "8.8/5.4 GB"
pub fn widest_used_of(total: u64) -> String {
    let used = if total >= 10 << 30 { 88.8 } else { 8.8 };
    used_of((used * (1u64 << 30) as f64) as u64, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(l: &str, v: f32) -> (String, f32) {
        (l.to_string(), v)
    }

    #[test]
    fn temperatures_picked() {
        let intel = [t("acpitz temp1", 27.8), t("coretemp Package id 0", 39.0), t("coretemp Core 8", 41.0), t("nct6798 CPUTIN", 34.5), t("nct6798 AUXTIN4", 75.0)];
        assert_eq!(pick_temps(&intel), (Some(39.0), None));
        let apple = [t("PMU tdie3", 41.1), t("PMU tdie8", 42.2), t("PMU tdev1", 40.2), t("PMU tcal", 51.8), t("NAND CH0 temp", 37.0)];
        assert_eq!(pick_temps(&apple), (Some(42.2), None));
        let amd = [t("k10temp Tctl", 61.0), t("amdgpu edge", 55.0), t("nvme Composite", 44.0)];
        assert_eq!(pick_temps(&amd), (Some(61.0), Some(55.0)));
    }

    #[test]
    fn gpu_engines() {
        let snap = |v: &[(&str, &str, u64, Option<u64>)]| {
            let mut s = Snapshot::new();
            for (c, class, b, t) in v {
                s.entry(c.to_string()).or_default().insert(class.to_string(), (*b, *t));
            }
            s
        };
        // i915, ns over 2 s: render 0.5 s of two clients (25 %), video 1 s on 2 engines (25 %), a client gone
        let cap = HashMap::from([("video".to_string(), 2)]);
        let a = snap(&[("k/1", "render", 100, None), ("k/2", "render", 0, None), ("k/2", "video", 0, None), ("k/3", "render", 9, None)]);
        let b = snap(&[("k/1", "render", 300_000_100, None), ("k/2", "render", 200_000_000, None), ("k/2", "video", 1_000_000_000, None)]);
        assert_eq!(busiest(&a, &b, &cap, 2e9), Some(25.0));
        // xe, cycles: 30 of 100 GPU cycles
        let a = snap(&[("k/1", "rcs", 10, Some(1000))]);
        let b = snap(&[("k/1", "rcs", 40, Some(1100))]);
        assert_eq!(busiest(&a, &b, &HashMap::new(), 2e9), Some(30.0));
    }

    #[test]
    fn process_names() {
        assert_eq!(proc_name("Isolated Web Co", Some("/usr/lib/firefox/Isolated Web Content")), "Isolated Web Content");
        assert_eq!(proc_name("node", Some("/opt/homebrew/bin/node")), "node");
        assert_eq!(proc_name("claude", Some("claude")), "claude");
        assert_eq!(proc_name("python3", None), "python3");
        if cfg!(target_os = "linux") {
            let cmd = command(vec!["/opt/brave.com/brave/brave --type=renderer --lang=en-US".into()]);
            assert_eq!((proc_name("brave", cmd.first().map(String::as_str)).as_str(), args_line(&cmd, "/home/me").as_str()), ("brave", "--type=renderer --lang=en-US"));
        }
        let cmd = ["python3", "/Users/me/ml/train.py", "--epochs", "40"].map(String::from);
        assert_eq!(args_line(&cmd, "/Users/me"), "~/ml/train.py --epochs 40");
        assert_eq!((mem_short(431_000_000), mem_short(1_288_490_189)), ("411 MB".to_string(), "1.2 GB".to_string()));
    }

    #[test]
    fn stops_only_live_processes() {
        let Ok(mut s) = System::new() else { return };
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        s.refresh_processes_specifics(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true, proc_kind());
        let start = s.process(Pid::from_u32(pid)).unwrap().start_time();
        assert!(alive(pid, start));
        assert!(stop(pid, start + 5, false).is_err(), "a different start time is another process");
        assert!(stop(pid, start, false).is_ok());
        child.wait().unwrap();
        assert!(!alive(pid, start));
        assert!(stop(1, 0, true).is_err());
    }

    #[test]
    fn sizes() {
        assert_eq!((gb(13_542_604_800), gb(17_179_869_184), gb(5_791_285_248)), ("12.6".into(), "16".into(), "5.4".into()));
        assert_eq!(used_of(1_288_490_189, 27_703_301_734), "1.2/26 GB");
        assert_eq!(used_of(3_865_470_566, 5_368_709_120), "3.6/5 GB");
        // the column's sample is at least as long as anything it has to hold
        for total in [5_368_709_120, 5_791_285_248, 17_179_869_184, 38_654_705_664, 137_438_953_472u64] {
            for i in 0..=1000 {
                let shown = used_of(total / 1000 * i, total);
                assert!(shown.len() <= widest_used_of(total).len(), "{shown} is longer than {}", widest_used_of(total));
            }
        }
    }
}
