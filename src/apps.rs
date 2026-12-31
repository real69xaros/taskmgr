//! Desktop entries, icon lookup and rasterising, startup apps, systemd services.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

pub struct Entry {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub hidden: bool,
    exe: String,
}

#[derive(Default)]
pub struct AppIndex {
    ids: HashMap<String, Arc<Entry>>,
    exes: HashMap<String, Arc<Entry>>,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}
fn xdg(var: &str, def: &str) -> PathBuf {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(def))
}
pub fn data_home() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share")
}
pub fn config_home() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}
pub fn data_dirs() -> Vec<PathBuf> {
    let mut v = vec![data_home(), data_home().join("flatpak/exports/share"), PathBuf::from("/var/lib/flatpak/exports/share")];
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    for d in sys.split(':').chain(["/usr/local/share", "/usr/share"]).filter(|d| !d.is_empty()) {
        let p = PathBuf::from(d);
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

/// The [Desktop Entry] group as key -> value
fn parse_desktop(text: &str) -> HashMap<&str, &str> {
    text.lines()
        .skip_while(|l| l.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect()
}

fn exec_base(exec: &str) -> String {
    let mut words = exec.split_whitespace().map(|w| w.trim_matches('"'));
    let mut w = words.next().unwrap_or("");
    while w == "env" || w.contains('=') {
        w = words.next().unwrap_or("");
    }
    w.rsplit('/').next().unwrap_or(w).to_string()
}

impl AppIndex {
    pub fn load() -> Self {
        let mut idx = AppIndex::default();
        for d in data_dirs() {
            idx.scan(&d.join("applications"), "");
        }
        idx
    }
    fn scan(&mut self, dir: &Path, prefix: &str) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let f = e.file_name().to_string_lossy().to_string();
            if e.path().is_dir() {
                self.scan(&e.path(), &format!("{prefix}{f}-"));
                continue;
            }
            let Some(id) = f.strip_suffix(".desktop").map(|s| format!("{prefix}{s}")) else { continue };
            if self.ids.contains_key(&id) {
                continue;
            }
            let Ok(t) = fs::read_to_string(e.path()) else { continue };
            let k = parse_desktop(&t);
            let get = |n: &str| k.get(n).copied().unwrap_or("").to_string();
            let entry = Arc::new(Entry {
                name: if get("Name").is_empty() { id.clone() } else { get("Name") },
                icon: get("Icon"),
                hidden: get("NoDisplay") == "true" || get("Hidden") == "true",
                exe: exec_base(&get("Exec")),
                id: id.clone(),
            });
            if !["", "sh", "bash", "flatpak", "python3", "python", "kcmshell6", "systemsettings"].contains(&entry.exe.as_str()) {
                self.exes.entry(entry.exe.clone()).or_insert(entry.clone());
            }
            self.ids.insert(id, entry);
        }
    }
    pub fn by_id(&self, id: &str) -> Option<Arc<Entry>> {
        self.ids.get(id).or_else(|| self.exes.get(id)).cloned()
    }
    pub fn by_exe(&self, exe: &str) -> Option<Arc<Entry>> {
        self.exes.get(exe).cloned()
    }
}

/// Undoes systemd's \x2d style escapes
pub fn unescape(s: &str) -> String {
    let mut raw = s.to_string();
    while let Some(i) = raw.find("\\x") {
        let Some(c) = raw.get(i + 2..i + 4).and_then(|h| u8::from_str_radix(h, 16).ok()).filter(|c| c.is_ascii() && *c != b'\\') else { break };
        raw.replace_range(i..i + 4, &(c as char).to_string());
    }
    raw
}

/// systemd unit name -> desktop id, following the "app-[launcher-]ID[@RAND].service / -RAND.scope" convention.
pub fn unit_app(unit: &str) -> Option<String> {
    let raw = unescape(unit);
    let s = raw.strip_prefix("app-")?;
    let s = if let Some(r) = s.strip_suffix(".scope") {
        r.rsplit_once('-').filter(|x| x.1.chars().all(|c| c.is_ascii_digit())).map_or(r, |x| x.0)
    } else {
        let r = s.strip_suffix(".service")?;
        r.split_once('@').map_or(r, |x| x.0)
    };
    let s = ["flatpak-", "gnome-", "kde-"].iter().find_map(|p| s.strip_prefix(p).filter(|r| r.contains('.'))).unwrap_or(s);
    (!s.starts_with("dbus")).then(|| s.to_string())
}

// ---------------------------------------------------------------- icons

pub struct IconLoader {
    /// (directory, nominal size, scalable), best theme first
    dirs: Vec<(PathBuf, u32, bool)>,
}

pub const ICON_PX: u32 = 32;

impl IconLoader {
    pub fn new() -> Self {
        let ini = |p: PathBuf, sect: &str, key: &str| {
            let t = fs::read_to_string(p).ok()?;
            t.lines().skip_while(|l| l.trim() != sect).skip(1).take_while(|l| !l.starts_with('[')).find_map(|l| l.strip_prefix(key)?.strip_prefix('=').map(|s| s.trim().to_string()))
        };
        let theme = ini(config_home().join("kdeglobals"), "[Icons]", "Theme").or_else(|| ini(config_home().join("gtk-3.0/settings.ini"), "[Settings]", "gtk-icon-theme-name")).unwrap_or_else(|| "breeze-dark".into());
        let mut bases = vec![home().join(".icons")];
        bases.extend(data_dirs().into_iter().map(|d| d.join("icons")));
        let mut queue = vec![theme];
        let mut dirs = vec![];
        let mut i = 0;
        while i < queue.len() {
            let t = queue[i].clone();
            i += 1;
            let mut mine = vec![];
            for b in &bases {
                let Ok(txt) = fs::read_to_string(b.join(&t).join("index.theme")) else {
                    // flatpak exports carry hicolor icons without an index
                    if t == "hicolor" {
                        for (d, s, v) in [("scalable/apps", 64, true), ("64x64/apps", 64, false), ("128x128/apps", 128, false), ("48x48/apps", 48, false), ("256x256/apps", 256, false), ("512x512/apps", 512, false)] {
                            mine.push((b.join("hicolor").join(d), s, v));
                        }
                    }
                    continue;
                };
                let mut sect = String::new();
                let mut sizes: HashMap<String, (u32, bool, bool)> = HashMap::new();
                for l in txt.lines() {
                    let l = l.trim();
                    if let Some(s) = l.strip_prefix('[') {
                        sect = s.trim_end_matches(']').to_string();
                    } else if let Some((k, v)) = l.split_once('=') {
                        let e = sizes.entry(sect.clone()).or_default();
                        match k {
                            "Inherits" if sect == "Icon Theme" => {
                                for p in v.split(',').map(str::trim) {
                                    if !queue.iter().any(|q| q == p) && p != "hicolor" {
                                        queue.push(p.into());
                                    }
                                }
                            }
                            "Size" => e.0 = v.parse().unwrap_or(0),
                            "Type" => e.1 = v == "Scalable",
                            "Context" => e.2 = matches!(v, "Applications" | "Devices" | "Places" | "Categories" | "Status"),
                            _ => {}
                        }
                    }
                }
                // Copies of the same theme can be spread over bases, so look the folders up in all of them
                for (d, (size, scal, ok)) in sizes {
                    if ok && !d.contains('@') {
                        for b in &bases {
                            mine.push((b.join(&t).join(&d), size, scal));
                        }
                    }
                }
            }
            // Smallest folder that is big enough first, then the closest smaller ones
            mine.sort_by_key(|(_, s, _)| if *s >= ICON_PX { *s } else { 10_000 - s });
            mine.dedup_by(|a, b| a.0 == b.0);
            dirs.extend(mine.into_iter().filter(|d| d.0.is_dir()));
            if i == queue.len() && !queue.iter().any(|q| q == "hicolor") {
                queue.push("hicolor".into());
            }
        }
        dirs.push((PathBuf::from("/usr/share/pixmaps"), 48, false));
        IconLoader { dirs }
    }

    /// Premultiplied RGBA, ICON_PX squared
    pub fn load(&self, name: &str) -> Option<Vec<u8>> {
        if name.is_empty() {
            return None;
        }
        if name.starts_with('/') {
            return render(Path::new(name));
        }
        self.dirs.iter().flat_map(|d| [d.0.join(format!("{name}.svg")), d.0.join(format!("{name}.png"))]).filter(|p| p.exists()).find_map(|p| render(&p))
    }
}

fn render(p: &Path) -> Option<Vec<u8>> {
    use resvg::{tiny_skia as sk, usvg};
    let data = fs::read(p).ok()?;
    let mut out = sk::Pixmap::new(ICON_PX, ICON_PX)?;
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        let img = sk::Pixmap::decode_png(&data).ok()?;
        let s = ICON_PX as f32 / img.width().max(img.height()) as f32;
        let q = sk::PixmapPaint { quality: sk::FilterQuality::Bicubic, ..Default::default() };
        // Halve repeatedly first: a single large downscale would alias.
        let (mut img, mut s) = (img, s);
        while s < 0.5 && img.width() > 1 && img.height() > 1 {
            let mut half = sk::Pixmap::new(img.width() / 2, img.height() / 2)?;
            half.draw_pixmap(0, 0, img.as_ref(), &sk::PixmapPaint { quality: sk::FilterQuality::Bilinear, ..Default::default() }, sk::Transform::from_scale(0.5, 0.5), None);
            img = half;
            s *= 2.0;
        }
        out.draw_pixmap(0, 0, img.as_ref(), &q, sk::Transform::from_scale(s, s), None);
    } else {
        let tree = usvg::Tree::from_data(&data, &usvg::Options::default(), &usvg::Resolvers::default()).ok()?;
        let s = ICON_PX as f32 / tree.size().width().max(tree.size().height());
        resvg::render(&tree, sk::Transform::from_scale(s, s), &mut out.as_mut());
    }
    Some(out.take())
}

// ---------------------------------------------------------------- startup apps

#[derive(Clone)]
pub struct Startup {
    pub file: String,
    pub name: String,
    pub icon: String,
    pub exec: String,
    pub enabled: bool,
    pub system: bool,
}

pub fn startup_list() -> Vec<Startup> {
    let mut out: Vec<Startup> = vec![];
    for (dir, system) in [(config_home().join("autostart"), false), (PathBuf::from("/etc/xdg/autostart"), true)] {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().to_string();
            if !file.ends_with(".desktop") {
                continue;
            }
            if let Some(o) = out.iter_mut().find(|o| o.file == file) {
                o.system = true; // user file overriding a system one
                continue;
            }
            let Ok(t) = fs::read_to_string(e.path()) else { continue };
            let k = parse_desktop(&t);
            let get = |n: &str| k.get(n).copied().unwrap_or("").to_string();
            // Entries meant for another desktop never run here
            let here = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
            let listed = |s: String| s.split(';').any(|d| !d.is_empty() && here.split(':').any(|h| h == d));
            if !here.is_empty() && ((!get("OnlyShowIn").is_empty() && !listed(get("OnlyShowIn"))) || listed(get("NotShowIn"))) {
                continue;
            }
            out.push(Startup {
                name: if get("Name").is_empty() { file.clone() } else { get("Name") },
                icon: get("Icon"),
                exec: get("Exec"),
                enabled: get("Hidden") != "true",
                system,
                file,
            });
        }
    }
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

fn with_hidden(text: &str, hidden: bool) -> String {
    let mut out = String::new();
    let (mut inside, mut done) = (false, false);
    for l in text.lines() {
        if l.starts_with('[') {
            inside = l.trim() == "[Desktop Entry]";
            out += l;
            out.push('\n');
            if inside && !done {
                out += if hidden { "Hidden=true\n" } else { "Hidden=false\n" };
                done = true;
            }
            continue;
        }
        if inside && l.split('=').next().map(str::trim) == Some("Hidden") {
            continue;
        }
        out += l;
        out.push('\n');
    }
    out
}

/// Standard XDG way: a per-user copy whose Hidden key wins over the system file, which is never touched.
pub fn startup_set(s: &Startup, enabled: bool) -> Result<(), String> {
    let dir = config_home().join("autostart");
    let user = dir.join(&s.file);
    let src = if user.exists() { user.clone() } else { Path::new("/etc/xdg/autostart").join(&s.file) };
    let text = fs::read_to_string(src).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Write through symlinks (dotfile managers) rather than replacing them
    let target = fs::canonicalize(&user).unwrap_or(user);
    let tmp = target.with_extension("desktop.tmp");
    fs::write(&tmp, with_hidden(&text, !enabled)).and_then(|_| fs::rename(&tmp, &target)).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- services

#[derive(Clone)]
pub struct Service {
    pub name: String,
    pub pid: u32,
    pub desc: String,
    pub active: String,
    pub user: bool,
}

pub fn services() -> Vec<Service> {
    let mut out = vec![];
    for user in [false, true] {
        let mut c = Command::new("systemctl");
        if user {
            c.arg("--user");
        }
        let Ok(o) = c.args(["show", "--type=service", "--all", "--property=Id,MainPID,Description,ActiveState,LoadState", "*"]).output() else { continue };
        for block in String::from_utf8_lossy(&o.stdout).split("\n\n") {
            let k: HashMap<&str, &str> = block.lines().filter_map(|l| l.split_once('=')).collect();
            let g = |n: &str| k.get(n).copied().unwrap_or("");
            if let Some(name) = g("Id").strip_suffix(".service").filter(|_| g("LoadState") == "loaded") {
                out.push(Service {
                    name: name.into(),
                    pid: g("MainPID").parse().unwrap_or(0),
                    desc: g("Description").into(),
                    active: match g("ActiveState") {
                        "active" => "Running",
                        "failed" => "Failed",
                        "activating" => "Starting",
                        "deactivating" => "Stopping",
                        _ => "Stopped",
                    }
                    .into(),
                    user,
                });
            }
        }
    }
    out
}

/// systemd itself asks for the password through polkit when one is needed.
pub fn service_do(s: &Service, verb: &str) -> Result<(), String> {
    let mut c = Command::new("systemctl");
    if s.user {
        c.arg("--user");
    }
    run(c.args([verb, "--", &format!("{}.service", s.name)]))
}

pub fn run(c: &mut Command) -> Result<(), String> {
    let o = c.output().map_err(|e| e.to_string())?;
    if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn units() {
        let t = |u| unit_app(u).unwrap_or_default();
        assert_eq!(t("app-com.anthropic.Claude-8027.scope"), "com.anthropic.Claude");
        assert_eq!(t("app-flatpak-io.github.catpieleaf.Stud-1652323728.scope"), "io.github.catpieleaf.Stud");
        assert_eq!(t("app-firefox@0668bc3c7ae6.service"), "firefox");
        assert_eq!(t("app-org.kde.plasma\\x2dsystemmonitor@ff89.service"), "org.kde.plasma-systemmonitor");
        assert_eq!(t("app-org.kde.spectacle.service"), "org.kde.spectacle");
    }
    #[test]
    fn hidden_toggle_round_trips() {
        let src = "[Desktop Entry]\nName=X\nHidden=true\nExec=x\n\n[Desktop Action a]\nHidden=keep\n";
        let on = with_hidden(src, false);
        assert_eq!(parse_desktop(&on)["Hidden"], "false");
        assert!(on.contains("[Desktop Action a]\nHidden=keep"));
        assert_eq!(parse_desktop(&with_hidden(&on, true))["Hidden"], "true");
        assert_eq!(on.matches("Hidden=false").count(), 1);
    }
}
