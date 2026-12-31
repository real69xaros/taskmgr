//! Data collection. Everything is read straight from /proc, /sys, netlink and NVML,
//! on one background thread, and published to the UI as an immutable snapshot.

use crate::apps::{AppIndex, Entry};
use crate::net::SockDiag;
use nvml_wrapper::{Nvml, enum_wrappers::device::TemperatureSensor};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const POINTS: usize = 61;

#[derive(Clone)]
pub struct Hist(pub VecDeque<f32>);
impl Hist {
    fn new() -> Self {
        Hist(VecDeque::from(vec![0.0; POINTS]))
    }
    fn push(&mut self, v: f32) {
        self.0.pop_front();
        self.0.push_back(if v.is_finite() { v } else { 0.0 });
    }
    pub fn last(&self) -> f32 {
        *self.0.back().unwrap_or(&0.0)
    }
    pub fn max(&self) -> f32 {
        self.0.iter().copied().fold(0.0, f32::max)
    }
}

#[derive(Clone, Default)]
pub struct CpuInfo {
    pub model: String,
    pub base_mhz: f32,
    pub sockets: usize,
    pub cores: usize,
    pub logical: usize,
    pub virt: &'static str,
    pub l1: u64,
    pub l2: u64,
    pub l3: u64,
}

#[derive(Clone, Default)]
pub struct MemInfo {
    pub total: u64,
    pub installed: u64,
    pub available: u64,
    pub free: u64,
    pub dirty: u64,
    pub cached: u64,
    pub committed: u64,
    pub commit_limit: u64,
    pub paged: u64,
    pub nonpaged: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub speed: u32,
    pub slots_used: u32,
    pub slots: u32,
    pub form: String,
    pub kind: String,
}
impl MemInfo {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

#[derive(Clone)]
pub struct Disk {
    pub dev: String,
    pub model: String,
    pub kind: &'static str,
    pub mounts: String,
    pub size: u64,
    pub formatted: u64,
    pub system: bool,
    pub swap: bool,
    pub active: Hist,
    pub rate: Hist,
    pub read: f64,
    pub write: f64,
    pub resp_ms: f64,
    prev: [u64; 7],
}

#[derive(Clone)]
pub struct Nic {
    pub dev: String,
    pub model: String,
    pub wifi: bool,
    pub ssid: String,
    pub signal: String,
    pub ipv4: String,
    pub ipv6: String,
    pub rx: Hist,
    pub tx: Hist,
    pub total: Hist,
    prev: (u64, u64),
}

#[derive(Clone)]
pub struct Gpu {
    pub name: String,
    pub util: Hist,
    pub engines: Vec<(&'static str, Hist)>,
    /// Dedicated memory; total is 0 for integrated GPUs.
    pub mem_used: u64,
    pub mem_total: u64,
    pub mem: Hist,
    pub shared_used: u64,
    pub shared_total: u64,
    pub temp: Option<u32>,
    pub driver: String,
    pub location: String,
    pub asleep: bool,
    pci: String,
    nvidia: bool,
}

#[derive(Clone)]
pub struct Perf {
    pub cpu: CpuInfo,
    pub util: Hist,
    pub per_cpu: Vec<Hist>,
    pub mhz: f32,
    pub procs: usize,
    pub threads: usize,
    pub handles: u64,
    pub uptime: u64,
    pub mem: MemInfo,
    pub mem_hist: Hist,
    pub disks: Vec<Disk>,
    pub nics: Vec<Nic>,
    pub gpus: Vec<Gpu>,
}

#[derive(Clone)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub uid: u32,
    pub start: u64,
    pub state: u8,
    pub threads: u32,
    pub cpu: f32,
    pub cpu_time: u64,
    pub mem: u64,
    pub disk: f64,
    pub net: f64,
    pub gpu: f32,
    pub meta: Arc<Meta>,
}

pub struct Meta {
    comm: String,
    pub name: String,
    pub cmd: String,
    pub kernel: bool,
    pub own: bool,
    pub elf32: bool,
    /// systemd unit when the process belongs to a desktop app
    pub unit: Option<String>,
    pub app: Option<Arc<Entry>>,
    /// Icon to show even when it's a background process
    pub icon: Option<String>,
}

#[derive(Clone, Default)]
pub struct Usage {
    pub cpu_ms: u64,
    pub net: u64,
    pub disk: u64,
}

#[derive(Clone)]
pub struct Snap {
    pub perf: Arc<Perf>,
    pub procs: Arc<Vec<Proc>>,
    /// Bumped each time `procs` is refreshed
    pub proc_seq: u64,
    pub usage: Arc<HashMap<String, Usage>>,
    pub usage_since: u64,
}

pub struct Control {
    /// The visible page needs the process list on every tick
    pub want_procs: bool,
    /// Milliseconds between samples; 0 = paused
    pub interval: u64,
    pub clear_usage: bool,
    pub quit: bool,
    pub kick: bool,
}

pub struct Shared {
    pub snap: Mutex<Snap>,
    pub ctl: Mutex<Control>,
    pub cv: Condvar,
}

fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).map(|s| s.trim().to_string()).unwrap_or_default()
}
fn read_u64(p: impl AsRef<Path>) -> u64 {
    read(p).parse().unwrap_or(0)
}
/// Reads into a reused buffer, so steady-state sampling does not allocate.
fn slurp<'a>(path: &str, buf: &'a mut Vec<u8>) -> Option<&'a str> {
    buf.clear();
    fs::File::open(path).ok()?.read_to_end(buf).ok()?;
    std::str::from_utf8(buf).ok()
}

fn cpu_info() -> CpuInfo {
    let txt = read("/proc/cpuinfo");
    let field = |k: &str| {
        txt.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_once(':'))
            .map(|x| x.1.trim().to_string())
            .unwrap_or_default()
    };
    let flags = field("flags");
    let has = |f: &str| flags.split(' ').any(|x| x == f);
    let mut c = CpuInfo {
        model: field("model name"),
        virt: if has("hypervisor") {
            "Virtual machine"
        } else if (has("vmx") || has("svm")) && Path::new("/dev/kvm").exists() {
            "Enabled"
        } else {
            "Disabled"
        },
        ..Default::default()
    };
    let (mut socks, mut cores, mut caches) = (HashSet::new(), HashSet::new(), HashSet::new());
    for e in fs::read_dir("/sys/devices/system/cpu").into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if !n.strip_prefix("cpu").is_some_and(|r| r.parse::<u32>().is_ok()) {
            continue;
        }
        let t = e.path().join("topology");
        if !t.exists() {
            continue;
        }
        c.logical += 1;
        let pkg = read(t.join("physical_package_id"));
        cores.insert((pkg.clone(), read(t.join("core_id"))));
        socks.insert(pkg);
        for i in fs::read_dir(e.path().join("cache")).into_iter().flatten().flatten() {
            let p = i.path();
            let level = read(p.join("level"));
            if level.is_empty() || !caches.insert((level.clone(), read(p.join("type")), read(p.join("shared_cpu_list")))) {
                continue;
            }
            let s = read(p.join("size"));
            let kb: u64 = s.trim_end_matches('K').parse().unwrap_or(0);
            match level.as_str() {
                "1" => c.l1 += kb * 1024,
                "2" => c.l2 += kb * 1024,
                "3" => c.l3 += kb * 1024,
                _ => {}
            }
        }
    }
    c.sockets = socks.len();
    c.cores = cores.len();
    let f = Path::new("/sys/devices/system/cpu/cpu0/cpufreq");
    c.base_mhz = [f.join("base_frequency"), f.join("cpuinfo_max_freq")]
        .iter()
        .map(|p| read_u64(p))
        .find(|v| *v > 0)
        .unwrap_or(0) as f32
        / 1000.0;
    c
}

fn mem_static(m: &mut MemInfo) {
    // udev decodes the SMBIOS memory tables as root and publishes them world-readable.
    let db = read("/run/udev/data/+dmi:id");
    let mut sizes: HashMap<String, u64> = HashMap::new();
    for l in db.lines() {
        let Some((k, v)) = l.strip_prefix("E:MEMORY_").and_then(|r| r.split_once('=')) else { continue };
        if k == "ARRAY_NUM_DEVICES" {
            m.slots = v.parse().unwrap_or(0);
        }
        let Some((idx, key)) = k.strip_prefix("DEVICE_").and_then(|r| r.split_once('_')) else { continue };
        match key {
            "SIZE" => {
                sizes.insert(idx.into(), v.parse().unwrap_or(0));
            }
            "CONFIGURED_SPEED_MTS" => m.speed = m.speed.max(v.parse().unwrap_or(0)),
            "FORM_FACTOR" if m.form.is_empty() => m.form = v.into(),
            "TYPE" if m.kind.is_empty() && v != "Unknown" => m.kind = v.into(),
            _ => {}
        }
    }
    m.installed = sizes.values().sum();
    m.slots_used = sizes.values().filter(|v| **v > 0).count() as u32;
}

fn mem_update(m: &mut MemInfo, buf: &mut Vec<u8>) {
    let Some(t) = slurp("/proc/meminfo", buf) else { return };
    let (mut cached, mut buffers) = (0, 0);
    for l in t.lines() {
        let mut it = l.split_ascii_whitespace();
        let (Some(k), Some(v)) = (it.next(), it.next()) else { continue };
        let v = v.parse::<u64>().unwrap_or(0) * 1024;
        match k {
            "MemTotal:" => m.total = v,
            "MemFree:" => m.free = v,
            "MemAvailable:" => m.available = v,
            "Buffers:" => buffers = v,
            "Cached:" => cached = v,
            "Dirty:" => m.dirty = v,
            "Committed_AS:" => m.committed = v,
            "SReclaimable:" => m.paged = v,
            "SUnreclaim:" => m.nonpaged = v,
            "SwapTotal:" => m.swap_total = v,
            "SwapFree:" => m.swap_free = v,
            _ => {}
        }
    }
    m.cached = cached + buffers;
    m.commit_limit = m.total + m.swap_total;
}

fn disks() -> Vec<Disk> {
    let mounts = read("/proc/self/mounts");
    let swaps = read("/proc/swaps");
    let mut names: Vec<String> = fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !["loop", "zram", "ram", "dm-", "md", "nbd", "fd"].iter().any(|p| n.starts_with(p)))
        .collect();
    names.sort();
    let mut out = vec![];
    for n in names {
        let p = PathBuf::from("/sys/block").join(&n);
        let size = read_u64(p.join("size")) * 512;
        if size == 0 {
            continue;
        }
        // The disk, its partitions, and any dm/crypt device stacked on them
        let mut nodes = vec![n.clone()];
        let mut formatted = 0;
        for e in fs::read_dir(&p).into_iter().flatten().flatten() {
            if e.path().join("partition").exists() {
                formatted += read_u64(e.path().join("size")) * 512;
                nodes.push(e.file_name().to_string_lossy().to_string());
                for h in fs::read_dir(e.path().join("holders")).into_iter().flatten().flatten() {
                    let dm = read(h.path().join("dm/name"));
                    nodes.push(if dm.is_empty() { h.file_name().to_string_lossy().to_string() } else { format!("mapper/{dm}") });
                }
            }
        }
        let mine: Vec<&str> = mounts
            .lines()
            .filter_map(|l| {
                let mut i = l.split(' ');
                let d = i.next()?.strip_prefix("/dev/")?;
                nodes.iter().any(|x| x == d).then(|| i.next()).flatten()
            })
            .collect();
        let system = mine.contains(&"/");
        let label = if system { "/" } else { mine.first().copied().unwrap_or("") };
        out.push(Disk {
            model: {
                let m = read(p.join("device/model"));
                if m.is_empty() { n.clone() } else { m }
            },
            kind: if n.starts_with("nvme") {
                "SSD (NVMe)"
            } else if read(p.join("removable")) == "1" {
                "Removable"
            } else if read(p.join("queue/rotational")) == "1" {
                "HDD"
            } else {
                "SSD"
            },
            mounts: label.to_string(),
            size,
            formatted: if formatted == 0 { size } else { formatted },
            system,
            swap: nodes.iter().any(|x| swaps.lines().any(|l| l.split_whitespace().next() == Some(&format!("/dev/{x}")))),
            active: Hist::new(),
            rate: Hist::new(),
            read: 0.0,
            write: 0.0,
            resp_ms: 0.0,
            prev: disk_stat(&n, &mut vec![]).unwrap_or_default(),
            dev: n,
        });
    }
    out
}

/// read ios, read sectors, read ms, write ios, write sectors, write ms, busy ms
fn disk_stat(dev: &str, buf: &mut Vec<u8>) -> Option<[u64; 7]> {
    let t = slurp(&format!("/sys/block/{dev}/stat"), buf)?;
    let mut f = [0u64; 10];
    for (i, v) in t.split_ascii_whitespace().take(10).enumerate() {
        f[i] = v.parse().unwrap_or(0);
    }
    Some([f[0], f[2], f[3], f[4], f[6], f[7], f[9]])
}

fn pci_name(vendor: &str, device: &str) -> String {
    let (v, d) = (vendor.trim_start_matches("0x"), device.trim_start_matches("0x"));
    let db = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"].iter().map(|p| fs::read(p).unwrap_or_default()).find(|b| !b.is_empty()).unwrap_or_default();
    let db = String::from_utf8_lossy(&db);
    let mut inside = false;
    for l in db.lines() {
        if !l.starts_with('\t') && !l.starts_with('#') {
            inside = l.starts_with(v);
        } else if inside && !l.starts_with("\t\t") {
            if let Some(r) = l.trim_start().strip_prefix(d) {
                return r.trim().to_string();
            }
        }
    }
    String::new()
}

fn gpus(mem_total: u64, nvml: Option<&Nvml>) -> Vec<Gpu> {
    let mut cards: Vec<PathBuf> = fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().strip_prefix("card").is_some_and(|r| r.parse::<u32>().is_ok()))
        .filter_map(|e| fs::canonicalize(e.path().join("device")).ok())
        .collect();
    cards.sort();
    let mut out = vec![];
    for c in cards {
        let pci = c.file_name().unwrap_or_default().to_string_lossy().to_string();
        let (vendor, device) = (read(c.join("vendor")), read(c.join("device")));
        if vendor.is_empty() {
            continue;
        }
        let nvidia = vendor == "0x10de";
        let raw = pci_name(&vendor, &device);
        let nice = raw.split_once('[').and_then(|x| x.1.split_once(']')).map(|x| x.0.to_string()).unwrap_or(raw);
        let mut name = match vendor.as_str() {
            "0x8086" => format!("Intel(R) {nice}"),
            "0x1002" => format!("AMD {nice}"),
            "0x10de" => format!("NVIDIA {nice}"),
            _ => nice,
        };
        let mut driver = fs::canonicalize(c.join("driver")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).unwrap_or_default();
        if nvidia && let Some(n) = nvml {
            if let Ok(d) = n.device_by_pci_bus_id(pci.as_str()) {
                name = d.name().unwrap_or(name);
            }
            if let Ok(v) = n.sys_driver_version() {
                driver = v;
            }
        } else if driver == "i915" || driver == "xe" || driver == "amdgpu" {
            driver = format!("{driver} ({})", read("/proc/sys/kernel/osrelease").split('-').next().unwrap_or(""));
        }
        let mut loc = pci.split([':', '.']).skip(1).map(|x| u32::from_str_radix(x, 16).unwrap_or(0));
        let location = format!("PCI bus {}, device {}, function {}", loc.next().unwrap_or(0), loc.next().unwrap_or(0), loc.next().unwrap_or(0));
        let eng: &[&'static str] = if nvidia { &["3D", "Memory Bus", "Video Encode", "Video Decode"] } else { &["3D", "Copy", "Video Decode", "Video Processing"] };
        out.push(Gpu {
            name,
            util: Hist::new(),
            engines: eng.iter().map(|e| (*e, Hist::new())).collect(),
            mem_used: 0,
            mem_total: read_u64(c.join("mem_info_vram_total")),
            mem: Hist::new(),
            shared_used: 0,
            shared_total: mem_total / 2,
            temp: None,
            driver,
            location,
            asleep: false,
            pci,
            nvidia,
        });
    }
    out
}

fn ip_addrs() -> HashMap<String, (String, String)> {
    let mut out: HashMap<String, (String, String)> = HashMap::new();
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut p = head;
        while !p.is_null() {
            let a = &*p;
            p = a.ifa_next;
            if a.ifa_addr.is_null() {
                continue;
            }
            let e = out.entry(std::ffi::CStr::from_ptr(a.ifa_name).to_string_lossy().to_string()).or_default();
            match (*a.ifa_addr).sa_family as i32 {
                libc::AF_INET => {
                    let s = &*(a.ifa_addr as *const libc::sockaddr_in);
                    e.0 = std::net::Ipv4Addr::from(u32::from_be(s.sin_addr.s_addr)).to_string();
                }
                libc::AF_INET6 => {
                    let s = &*(a.ifa_addr as *const libc::sockaddr_in6);
                    let ip = std::net::Ipv6Addr::from(s.sin6_addr.s6_addr);
                    // Link-local is what Windows shows first too, but prefer a routable one
                    if e.1.is_empty() || !ip.is_unicast_link_local() {
                        e.1 = ip.to_string();
                    }
                }
                _ => {}
            }
        }
        libc::freeifaddrs(head);
    }
    out
}

struct Prev {
    cpu: u64,
    io: u64,
    at: Instant,
    seen: u64,
    meta: Arc<Meta>,
    start: u64,
    disk: f64,
}

struct DrmFd {
    pid: i32,
    path: String,
}

pub struct Sampler {
    shared: Arc<Shared>,
    wake_ui: Box<dyn Fn() + Send>,
    apps: Arc<AppIndex>,
    perf: Perf,
    nvml: Option<Nvml>,
    buf: Vec<u8>,
    cpu_prev: Vec<(u64, u64)>,
    last: Instant,
    tick: u64,
    prev: HashMap<i32, Prev>,
    procs_at: Option<Instant>,
    proc_seq: u64,
    uid: u32,
    hz: u64,
    page: u64,
    btime: u64,
    diag: Option<SockDiag>,
    sock_owner: HashMap<u32, i32>,
    sock_prev: HashMap<u32, u64>,
    fds_at: Option<Instant>,
    drm: Vec<DrmFd>,
    drm_prev: HashMap<(String, u64), ([u64; 4], Instant)>,
    drm_shared: HashMap<String, u64>,
    nv_ts: u64,
    usage: HashMap<String, Usage>,
    usage_since: u64,
    /// Wall clock of the last persisted sample from an earlier run
    usage_last: u64,
    usage_saved: Instant,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn usage_path() -> PathBuf {
    crate::apps::data_home().join("taskmgr/app-history.tsv")
}

impl Sampler {
    pub fn new(apps: Arc<AppIndex>, interval: u64, want_procs: bool) -> (Self, Arc<Shared>) {
        let mut buf = Vec::with_capacity(8192);
        let mut mem = MemInfo::default();
        mem_update(&mut mem, &mut buf);
        mem_static(&mut mem);
        if mem.installed < mem.total {
            mem.installed = mem.total;
        }
        let nvml = if Path::new("/proc/driver/nvidia/version").exists() { Nvml::init().ok() } else { None };
        let cpu = cpu_info();
        let perf = Perf {
            util: Hist::new(),
            per_cpu: vec![Hist::new(); cpu.logical],
            mhz: 0.0,
            procs: 0,
            threads: 0,
            handles: 0,
            uptime: 0,
            mem_hist: Hist::new(),
            disks: disks(),
            nics: vec![],
            gpus: gpus(mem.total, nvml.as_ref()),
            cpu,
            mem,
        };
        let (mut usage, mut since, mut last) = (HashMap::new(), now(), 0);
        for l in read(usage_path()).lines() {
            let f: Vec<&str> = l.split('\t').collect();
            match f[..] {
                ["#", a, b] => {
                    since = a.parse().unwrap_or(since);
                    last = b.parse().unwrap_or(0);
                }
                [k, a, b, c] => {
                    let p = |s: &str| s.parse().unwrap_or(0);
                    usage.insert(k.to_string(), Usage { cpu_ms: p(a), net: p(b), disk: p(c) });
                }
                _ => {}
            }
        }
        let shared = Arc::new(Shared {
            snap: Mutex::new(Snap { perf: Arc::new(perf.clone()), procs: Arc::new(vec![]), proc_seq: 0, usage: Arc::new(usage.clone()), usage_since: since }),
            ctl: Mutex::new(Control { want_procs, interval, clear_usage: false, quit: false, kick: false }),
            cv: Condvar::new(),
        });
        let btime = read("/proc/stat").lines().find_map(|l| l.strip_prefix("btime ")?.parse().ok()).unwrap_or(0);
        let s = Sampler {
            shared: shared.clone(),
            wake_ui: Box::new(|| {}),
            apps,
            perf,
            nvml,
            buf,
            cpu_prev: vec![],
            last: Instant::now(),
            tick: 0,
            prev: HashMap::new(),
            procs_at: None,
            proc_seq: 0,
            uid: unsafe { libc::getuid() },
            hz: unsafe { libc::sysconf(libc::_SC_CLK_TCK) as u64 },
            page: unsafe { libc::sysconf(libc::_SC_PAGESIZE) as u64 },
            btime,
            diag: SockDiag::new(),
            sock_owner: HashMap::new(),
            sock_prev: HashMap::new(),
            fds_at: None,
            drm: vec![],
            drm_prev: HashMap::new(),
            drm_shared: HashMap::new(),
            nv_ts: 0,
            usage,
            usage_since: since,
            usage_last: last,
            usage_saved: Instant::now(),
        };
        (s, shared)
    }

    pub fn run(mut self, wake: impl Fn() + Send + 'static) {
        self.wake_ui = Box::new(wake);
        self.cpu();
        loop {
            let started = Instant::now();
            let (want, clear) = {
                let mut c = self.shared.ctl.lock().unwrap();
                (c.want_procs, std::mem::take(&mut c.clear_usage))
            };
            if clear {
                self.usage.clear();
                self.usage_since = now();
                self.save_usage();
            }
            self.sample(want);
            // Wait for the next tick, or for the UI to need something sooner.
            let mut c = self.shared.ctl.lock().unwrap();
            loop {
                if c.quit {
                    drop(c);
                    self.save_usage();
                    return;
                }
                if std::mem::take(&mut c.kick) {
                    break;
                }
                if c.interval == 0 {
                    c = self.shared.cv.wait(c).unwrap();
                    continue;
                }
                let left = Duration::from_millis(c.interval).saturating_sub(started.elapsed());
                if left.is_zero() {
                    break;
                }
                c = self.shared.cv.wait_timeout(c, left).unwrap().0;
            }
        }
    }

    pub fn sample(&mut self, want_procs: bool) {
        let dt = self.last.elapsed().as_secs_f64();
        // A page switch asks only for fresh processes: too short a window would distort the graphs.
        let graphs = self.tick == 0 || dt >= 0.25;
        if graphs {
            self.last = Instant::now();
            self.cpu();
            mem_update(&mut self.perf.mem, &mut self.buf);
            let m = &self.perf.mem;
            self.perf.mem_hist.push(m.used() as f32 / m.total.max(1) as f32 * 100.0);
            self.disk(dt);
            self.nic(dt);
            self.misc();
        }
        // Off the process pages, one scan every 5 s is enough to keep App history right.
        let due = self.procs_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(5));
        let gpu_procs = self.gpu(graphs);
        if want_procs || due {
            self.procs(gpu_procs);
        }
        if graphs {
            self.tick += 1;
        }
        if self.usage_saved.elapsed() > Duration::from_secs(60) {
            self.save_usage();
        }
        let snap = {
            let old = self.shared.snap.lock().unwrap();
            Snap { perf: Arc::new(self.perf.clone()), procs: old.procs.clone(), proc_seq: self.proc_seq, usage: Arc::new(self.usage.clone()), usage_since: self.usage_since }
        };
        *self.shared.snap.lock().unwrap() = snap;
        (self.wake_ui)();
    }

    fn save_usage(&mut self) {
        self.usage_saved = Instant::now();
        let p = usage_path();
        let mut s = format!("#\t{}\t{}\n", self.usage_since, now());
        for (k, u) in &self.usage {
            s += &format!("{k}\t{}\t{}\t{}\n", u.cpu_ms, u.net, u.disk);
        }
        let _ = fs::create_dir_all(p.parent().unwrap());
        let tmp = p.with_extension("tmp");
        if fs::write(&tmp, s).is_ok() {
            let _ = fs::rename(tmp, p);
        }
    }

    fn cpu(&mut self) {
        let Some(t) = slurp("/proc/stat", &mut self.buf) else { return };
        let mut cur = Vec::with_capacity(self.cpu_prev.len());
        for l in t.lines().take_while(|l| l.starts_with("cpu")) {
            let mut f = [0u64; 8];
            for (i, v) in l.split_ascii_whitespace().skip(1).take(8).enumerate() {
                f[i] = v.parse().unwrap_or(0);
            }
            cur.push((f.iter().sum::<u64>(), f[3] + f[4]));
        }
        if self.cpu_prev.len() == cur.len() {
            let pct = |a: (u64, u64), b: (u64, u64)| {
                let (t, i) = (b.0.saturating_sub(a.0), b.1.saturating_sub(a.1));
                if t == 0 { 0.0 } else { (100.0 * (1.0 - i as f32 / t as f32)).clamp(0.0, 100.0) }
            };
            self.perf.util.push(pct(self.cpu_prev[0], cur[0]));
            for (i, h) in self.perf.per_cpu.iter_mut().enumerate().take(cur.len() - 1) {
                h.push(pct(self.cpu_prev[i + 1], cur[i + 1]));
            }
        }
        self.cpu_prev = cur;
        let (mut sum, mut n) = (0u64, 0u64);
        for i in 0..self.perf.cpu.logical {
            if let Some(v) = slurp(&format!("/sys/devices/system/cpu/cpu{i}/cpufreq/scaling_cur_freq"), &mut self.buf).and_then(|s| s.trim().parse::<u64>().ok()) {
                sum += v;
                n += 1;
            }
        }
        if n > 0 {
            self.perf.mhz = (sum / n) as f32 / 1000.0;
        }
    }

    fn misc(&mut self) {
        if let Some(t) = slurp("/proc/loadavg", &mut self.buf) {
            self.perf.threads = t.split(' ').nth(3).and_then(|x| x.split_once('/')).and_then(|x| x.1.parse().ok()).unwrap_or(0);
        }
        if let Some(t) = slurp("/proc/sys/fs/file-nr", &mut self.buf) {
            self.perf.handles = t.split_ascii_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
        }
        if let Some(t) = slurp("/proc/uptime", &mut self.buf) {
            self.perf.uptime = t.split('.').next().and_then(|x| x.parse().ok()).unwrap_or(0);
        }
        self.perf.procs = fs::read_dir("/proc").map(|d| d.flatten().filter(|e| e.file_name().as_encoded_bytes()[0].is_ascii_digit()).count()).unwrap_or(0);
    }

    fn disk(&mut self, dt: f64) {
        if self.tick % 10 == 9 {
            // Pick up hot-plugged drives while keeping the history of the others
            let mut fresh = disks();
            for d in &mut fresh {
                if let Some(o) = self.perf.disks.iter().find(|o| o.dev == d.dev && o.size == d.size) {
                    (d.active, d.rate, d.prev) = (o.active.clone(), o.rate.clone(), o.prev);
                }
            }
            self.perf.disks = fresh;
        }
        for d in &mut self.perf.disks {
            let Some(c) = disk_stat(&d.dev, &mut self.buf) else { continue };
            let x = |i: usize| c[i].saturating_sub(d.prev[i]) as f64;
            d.read = x(1) * 512.0 / dt;
            d.write = x(4) * 512.0 / dt;
            let ios = x(0) + x(3);
            d.resp_ms = if ios > 0.0 { (x(2) + x(5)) / ios } else { 0.0 };
            d.active.push((x(6) / (dt * 10.0)).min(100.0) as f32);
            d.rate.push((d.read + d.write) as f32);
            d.prev = c;
        }
    }

    fn nic(&mut self, dt: f64) {
        if self.tick % 5 == 0 {
            let ips = ip_addrs();
            let mut out = vec![];
            for e in fs::read_dir("/sys/class/net").into_iter().flatten().flatten() {
                let (p, dev) = (e.path(), e.file_name().to_string_lossy().to_string());
                if !p.join("device").exists() || read(p.join("operstate")) != "up" {
                    continue;
                }
                let stat = (read_u64(p.join("statistics/rx_bytes")), read_u64(p.join("statistics/tx_bytes")));
                let mut n = self.perf.nics.iter().find(|n| n.dev == dev).cloned().unwrap_or_else(|| Nic {
                    model: pci_name(&read(p.join("device/vendor")), &read(p.join("device/device"))),
                    wifi: p.join("wireless").exists() || p.join("phy80211").exists(),
                    dev: dev.clone(),
                    ssid: String::new(),
                    signal: String::new(),
                    ipv4: String::new(),
                    ipv6: String::new(),
                    rx: Hist::new(),
                    tx: Hist::new(),
                    total: Hist::new(),
                    prev: stat,
                });
                (n.ipv4, n.ipv6) = ips.get(&dev).cloned().unwrap_or_default();
                if n.wifi && let Ok(o) = std::process::Command::new("iw").args(["dev", &dev, "link"]).output() {
                    let t = String::from_utf8_lossy(&o.stdout);
                    let get = |k: &str| t.lines().find_map(|l| l.trim().strip_prefix(k)).unwrap_or("").trim().to_string();
                    n.ssid = get("SSID:");
                    n.signal = get("signal:");
                }
                out.push(n);
            }
            out.sort_by(|a, b| (a.wifi, &a.dev).cmp(&(b.wifi, &b.dev)));
            self.perf.nics = out;
        }
        for n in &mut self.perf.nics {
            let b = format!("/sys/class/net/{}/statistics/", n.dev);
            let c = (read_u64(b.clone() + "rx_bytes"), read_u64(b + "tx_bytes"));
            let rx = c.0.saturating_sub(n.prev.0) as f64 * 8.0 / dt;
            let tx = c.1.saturating_sub(n.prev.1) as f64 * 8.0 / dt;
            n.rx.push(rx as f32);
            n.tx.push(tx as f32);
            n.total.push((rx + tx) as f32);
            n.prev = c;
        }
    }

    /// Updates the GPU graphs and returns GPU % per process.
    fn gpu(&mut self, graphs: bool) -> HashMap<i32, f32> {
        let mut per: HashMap<i32, f32> = HashMap::new();
        // i915/xe/amdgpu account engine time per client in fdinfo.
        let mut eng: HashMap<String, [f32; 4]> = HashMap::new();
        let mut shared: HashMap<String, u64> = HashMap::new();
        let mut seen = HashSet::new();
        let t0 = Instant::now();
        let mut next = HashMap::with_capacity(self.drm_prev.len());
        for d in &self.drm {
            let Some(t) = slurp(&d.path, &mut self.buf) else { continue };
            let (mut pdev, mut client, mut ns, mut mem) = ("", 0u64, [0u64; 4], 0u64);
            for l in t.lines() {
                let Some((k, v)) = l.split_once(':') else { continue };
                let v = v.trim();
                let num = || v.split(' ').next().and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
                match k {
                    "drm-pdev" => pdev = v,
                    "drm-client-id" => client = num(),
                    "drm-engine-render" | "drm-engine-gfx" => ns[0] = num(),
                    "drm-engine-copy" | "drm-engine-dma" => ns[1] = num(),
                    "drm-engine-video" | "drm-engine-dec" => ns[2] = num(),
                    "drm-engine-video-enhance" | "drm-engine-enc" => ns[3] = num(),
                    "drm-resident-system0" | "drm-resident-system" | "drm-resident-gtt" => mem = num() * if v.ends_with("MiB") { 1 << 20 } else if v.ends_with("KiB") { 1024 } else { 1 },
                    _ => {}
                }
            }
            if pdev.is_empty() || !seen.insert((pdev.to_string(), client)) {
                continue;
            }
            *shared.entry(pdev.to_string()).or_default() += mem;
            let key = (pdev.to_string(), client);
            if let Some((p, at)) = self.drm_prev.get(&key) {
                let el = at.elapsed().as_nanos() as f32;
                let mut top = 0f32;
                for i in 0..4 {
                    let pct = (ns[i].saturating_sub(p[i]) as f32 / el * 100.0).min(100.0);
                    eng.entry(pdev.to_string()).or_default()[i] += pct;
                    top = top.max(pct);
                }
                *per.entry(d.pid).or_default() += top;
            }
            next.insert(key, (ns, t0));
        }
        self.drm_prev = next;
        self.drm_shared = shared;

        for g in &mut self.perf.gpus {
            if g.nvidia {
                // Asking a runtime-suspended laptop GPU for stats would wake it up and burn battery.
                let state = read(format!("/sys/bus/pci/devices/{}/power/runtime_status", g.pci));
                g.asleep = state == "suspended";
                let dev = if g.asleep { None } else { self.nvml.as_ref().and_then(|n| n.device_by_pci_bus_id(g.pci.as_str()).ok()) };
                let Some(dev) = dev else {
                    if graphs {
                        g.util.push(0.0);
                        g.mem.push(0.0);
                        g.engines.iter_mut().for_each(|e| e.1.push(0.0));
                    }
                    g.temp = None;
                    continue;
                };
                if graphs {
                    let u = dev.utilization_rates().map(|u| (u.gpu as f32, u.memory as f32)).unwrap_or_default();
                    let enc = dev.encoder_utilization().map(|u| u.utilization as f32).unwrap_or(0.0);
                    let dec = dev.decoder_utilization().map(|u| u.utilization as f32).unwrap_or(0.0);
                    if let Ok(m) = dev.memory_info() {
                        (g.mem_used, g.mem_total) = (m.used, m.total);
                    }
                    g.mem.push(g.mem_used as f32 / g.mem_total.max(1) as f32 * 100.0);
                    g.temp = dev.temperature(TemperatureSensor::Gpu).ok();
                    for (e, v) in g.engines.iter_mut().zip([u.0, u.1, enc, dec]) {
                        e.1.push(v);
                    }
                    g.util.push(u.0.max(enc).max(dec));
                }
                let mut latest: HashMap<u32, (u64, u32)> = HashMap::new();
                for s in dev.process_utilization_stats(self.nv_ts).unwrap_or_default() {
                    self.nv_ts = self.nv_ts.max(s.timestamp);
                    let v = s.sm_util.max(s.enc_util).max(s.dec_util);
                    let e = latest.entry(s.pid).or_default();
                    if s.timestamp >= e.0 && v <= 100 {
                        *e = (s.timestamp, v);
                    }
                }
                for (p, (_, v)) in latest {
                    let e = per.entry(p as i32).or_default();
                    *e = e.max(v as f32);
                }
            } else if graphs {
                let v = eng.get(&g.pci).copied().unwrap_or_default();
                for (e, x) in g.engines.iter_mut().zip(v) {
                    e.1.push(x.min(100.0));
                }
                let mut top = v.iter().copied().fold(0.0, f32::max).min(100.0);
                let base = format!("/sys/bus/pci/devices/{}/", g.pci);
                let busy = read(base.clone() + "gpu_busy_percent"); // amdgpu reports the real total
                if let Ok(b) = busy.parse::<f32>() {
                    top = b;
                }
                g.util.push(top);
                g.shared_used = self.drm_shared.get(&g.pci).copied().unwrap_or(0);
                if g.mem_total > 0 {
                    g.mem_used = read_u64(base + "mem_info_vram_used");
                    g.mem.push(g.mem_used as f32 / g.mem_total as f32 * 100.0);
                } else {
                    g.mem.push(g.shared_used as f32 / g.shared_total.max(1) as f32 * 100.0);
                }
            }
        }
        per
    }

    /// Maps sockets and GPU clients to processes by walking /proc/*/fd (own processes only).
    fn scan_fds(&mut self) {
        self.fds_at = Some(Instant::now());
        self.sock_owner.clear();
        self.drm.clear();
        let mut target = [0u8; 64];
        for (pid, p) in &self.prev {
            if !p.meta.own {
                continue;
            }
            let dir = format!("/proc/{pid}/fd");
            let Ok(rd) = fs::File::open(&dir) else { continue };
            use std::os::fd::AsRawFd;
            for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = e.file_name();
                let Ok(c) = std::ffi::CString::new(name.as_encoded_bytes()) else { continue };
                let n = unsafe { libc::readlinkat(rd.as_raw_fd(), c.as_ptr(), target.as_mut_ptr().cast(), target.len()) };
                if n <= 0 {
                    continue;
                }
                let t = &target[..n as usize];
                if let Some(r) = t.strip_prefix(b"socket:[") {
                    if let Some(i) = std::str::from_utf8(&r[..r.len() - 1]).ok().and_then(|s| s.parse().ok()) {
                        self.sock_owner.insert(i, *pid);
                    }
                } else if t.starts_with(b"/dev/dri/") {
                    self.drm.push(DrmFd { pid: *pid, path: format!("/proc/{pid}/fdinfo/{}", name.to_string_lossy()) });
                }
            }
        }
    }

    fn procs(&mut self, gpu: HashMap<i32, f32>) {
        let el_net = self.procs_at.map(|t| t.elapsed().as_secs_f64());
        self.procs_at = Some(Instant::now());
        self.proc_seq += 1;
        let seq = self.proc_seq;
        let ncpu = self.perf.cpu.logical.max(1) as f64;
        let mut out: Vec<Proc> = Vec::with_capacity(self.prev.len() + 32);
        let mut path = String::new();
        for e in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let name = e.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
            use std::fmt::Write;
            path.clear();
            let _ = write!(path, "/proc/{pid}/stat");
            let at = Instant::now();
            // Names may hold any byte, so this file is not always valid UTF-8.
            self.buf.clear();
            if fs::File::open(&path).and_then(|mut f| f.read_to_end(&mut self.buf)).is_err() {
                continue;
            }
            let Some(st) = parse_stat(&self.buf) else { continue };
            let cpu_ms = st.cpu * 1000 / self.hz;
            let fresh = !self.prev.get(&pid).is_some_and(|p| p.start == st.start && p.meta.comm.as_bytes() == st.comm);
            if fresh {
                let comm = String::from_utf8_lossy(st.comm).to_string();
                let same = self.prev.get(&pid).filter(|p| p.start == st.start).map(|p| (p.cpu, p.io, p.at));
                let meta = Arc::new(self.meta(pid, comm, st.kernel));
                let started = self.btime + st.start / self.hz;
                let (cpu0, io0, at0) = same.unwrap_or_else(|| {
                    // Count time used before we first saw it, unless an earlier run may already have.
                    if started >= self.usage_last && let Some(a) = &meta.app {
                        self.usage.entry(a.id.clone()).or_default().cpu_ms += cpu_ms;
                    }
                    (cpu_ms, u64::MAX, at)
                });
                self.prev.insert(pid, Prev { cpu: cpu0, io: io0, at: at0, seen: seq, meta, start: st.start, disk: 0.0 });
            }
            let own = self.prev[&pid].meta.own;
            let kernel = st.kernel;
            let (state, ppid, threads, start, rss) = (st.state, st.ppid, st.threads, st.start, st.rss);
            let mut mem = 0;
            if !kernel {
                path.clear();
                let _ = write!(path, "/proc/{pid}/statm");
                if let Some(t) = slurp(&path, &mut self.buf) {
                    let mut i = t.split(' ').skip(1).map(|x| x.parse::<u64>().unwrap_or(0));
                    let (r, s) = (i.next().unwrap_or(rss), i.next().unwrap_or(0));
                    mem = r.saturating_sub(s) * self.page; // private working set, as Windows shows
                }
            }
            let mut io = u64::MAX;
            if own {
                path.clear();
                let _ = write!(path, "/proc/{pid}/io");
                if let Some(t) = slurp(&path, &mut self.buf) {
                    io = t.lines().filter_map(|l| l.strip_prefix("read_bytes: ").or(l.strip_prefix("write_bytes: "))?.parse::<u64>().ok()).sum();
                }
            }
            let p = self.prev.get_mut(&pid).unwrap();
            let el = at.duration_since(p.at).as_secs_f64();
            let dcpu = cpu_ms.saturating_sub(p.cpu);
            let cpu = if el > 0.05 { (dcpu as f64 / (el * 10.0) / ncpu) as f32 } else { 0.0 };
            let dio = if p.io != u64::MAX && io != u64::MAX { io.saturating_sub(p.io) } else { 0 };
            p.disk = if el > 0.05 { dio as f64 / el } else { 0.0 };
            if let Some(a) = &p.meta.app
                && (dcpu > 0 || dio > 0)
            {
                let u = self.usage.entry(a.id.clone()).or_default();
                u.cpu_ms += dcpu;
                u.disk += dio;
            }
            (p.cpu, p.io, p.at, p.seen) = (cpu_ms, io, at, seq);
            out.push(Proc {
                pid,
                ppid,
                uid: 0,
                start,
                state,
                threads,
                cpu: cpu.min(100.0),
                cpu_time: cpu_ms,
                mem,
                disk: p.disk,
                net: 0.0,
                gpu: gpu.get(&pid).copied().unwrap_or(0.0).min(100.0),
                meta: p.meta.clone(),
            });
        }
        self.prev.retain(|_, p| p.seen == seq);
        for p in &mut out {
            p.uid = self.uid_of(p.pid);
        }

        // Network: per-socket TCP byte counters from the kernel, attributed through the fd map.
        let socks = self.diag.as_mut().map(|d| d.tcp()).unwrap_or_default();
        let unknown = socks.iter().any(|s| !self.sock_prev.contains_key(&s.0));
        let age = self.fds_at.map(|t| t.elapsed().as_secs_f32()).unwrap_or(f32::MAX);
        if age > 10.0 || (unknown && age > 2.0) {
            self.scan_fds();
        }
        let mut per: HashMap<i32, u64> = HashMap::new();
        let mut cur = HashMap::with_capacity(socks.len());
        for (inode, bytes) in socks {
            // A socket opened since the last sample moved all its bytes within it.
            let before = self.sock_prev.get(&inode).copied().unwrap_or(if self.sock_prev.is_empty() { bytes } else { 0 });
            if let Some(pid) = self.sock_owner.get(&inode) {
                *per.entry(*pid).or_default() += bytes.saturating_sub(before);
            }
            cur.insert(inode, bytes);
        }
        self.sock_prev = cur;
        if let Some(el) = el_net.filter(|e| *e > 0.05) {
            for p in &mut out {
                if let Some(b) = per.get(&p.pid) {
                    p.net = *b as f64 * 8.0 / el;
                    if let Some(a) = &p.meta.app {
                        self.usage.entry(a.id.clone()).or_default().net += b;
                    }
                }
            }
        }
        out.sort_unstable_by_key(|p| p.pid);
        self.shared.snap.lock().unwrap().procs = Arc::new(out);
    }

    fn uid_of(&self, pid: i32) -> u32 {
        use std::os::unix::fs::MetadataExt;
        if self.prev.get(&pid).is_some_and(|p| p.meta.own) {
            return self.uid;
        }
        if self.prev.get(&pid).is_some_and(|p| p.meta.kernel) {
            return 0;
        }
        fs::metadata(format!("/proc/{pid}")).map(|m| m.uid()).unwrap_or(0)
    }

    fn meta(&self, pid: i32, comm: String, kernel: bool) -> Meta {
        use std::os::unix::fs::MetadataExt;
        let raw = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let args: Vec<String> = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).to_string()).collect();
        let status = read(format!("/proc/{pid}/status"));
        // Real uid: /proc/PID itself is owned by root for non-dumpable processes.
        let uid: u32 = status.lines().find_map(|l| l.strip_prefix("Uid:")?.split_whitespace().next()?.parse().ok()).unwrap_or(0);
        let _ = fs::metadata("/proc/self").map(|m| m.uid());
        // comm is cut at 15 bytes; recover the full name from argv[0] when it is a prefix of it.
        let base = args.first().map(|a| a.split(' ').next().unwrap_or(a).rsplit('/').next().unwrap_or(a).to_string()).unwrap_or_default();
        let name = if comm.len() >= 15 && base.starts_with(&comm) { base.clone() } else { comm.clone() };
        let mut unit = None;
        let mut app = None;
        let own = uid == self.uid;
        if own {
            let cg = read(format!("/proc/{pid}/cgroup"));
            if let Some(u) = cg.lines().next().and_then(|l| l.split('/').find(|c| c.starts_with("app-") && (c.ends_with(".scope") || c.ends_with(".service")))) {
                if !u.contains("@autostart") {
                    app = crate::apps::unit_app(u).and_then(|id| self.apps.by_id(&id)).filter(|e| !e.hidden);
                }
                if app.is_some() {
                    unit = Some(u.to_string());
                }
            }
        }
        let mut head = [0u8; 5];
        let elf32 = own && fs::File::open(format!("/proc/{pid}/exe")).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == [0x7f, b'E', b'L', b'F', 1];
        let icon = app.as_ref().map(|a| a.icon.clone()).or_else(|| self.apps.by_exe(&base).or_else(|| self.apps.by_exe(&name)).map(|a| a.icon.clone()));
        Meta { comm, name, cmd: args.join(" "), kernel, own, elf32, unit, app, icon }
    }
}

struct Stat<'a> {
    comm: &'a [u8],
    state: u8,
    ppid: i32,
    kernel: bool,
    cpu: u64,
    threads: u32,
    start: u64,
    rss: u64,
}

fn parse_stat(b: &[u8]) -> Option<Stat<'_>> {
    // comm can itself contain spaces and parentheses: the last ')' ends it.
    let open = b.iter().position(|c| *c == b'(')?;
    let close = b.iter().rposition(|c| *c == b')')?;
    let rest = std::str::from_utf8(b.get(close + 2..)?).ok()?;
    let mut f = [0u64; 22];
    let mut it = rest.split(' ');
    let state = it.next()?.as_bytes()[0];
    for (i, v) in it.take(22).enumerate() {
        f[i] = v.trim().parse().unwrap_or(0);
    }
    // f[0] is field 4 (ppid) of proc_pid_stat(5)
    Some(Stat { comm: &b[open + 1..close], state, ppid: f[0] as i32, kernel: f[5] & 0x0020_0000 != 0, cpu: f[10] + f[11], threads: f[16] as u32, start: f[18], rss: f[20] })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stat_with_hostile_name() {
        let s = b"42 (a) b (c) S 7 1 1 0 -1 4194304 0 0 0 0 100 50 0 0 20 0 9 0 12345 1000 77 0 0\n";
        let p = parse_stat(s).unwrap();
        assert_eq!(p.comm, b"a) b (c");
        assert_eq!((p.state, p.ppid, p.cpu, p.threads, p.start, p.rss, p.kernel), (b'S', 7, 150, 9, 12345, 77, false));
    }
    #[test]
    fn history_keeps_length() {
        let mut h = Hist::new();
        h.push(5.0);
        h.push(f32::NAN);
        assert_eq!((h.0.len(), h.last(), h.max()), (POINTS, 0.0, 5.0));
    }
}
