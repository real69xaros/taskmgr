use crate::ui::*;
use crate::{App, Dialog, Msg, apps, icons, open};
use eframe::egui::*;
use std::collections::{BTreeMap, HashMap};
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Page {
    Processes,
    Performance,
    History,
    Startup,
    Users,
    Details,
    Services,
    Settings,
}
impl Page {
    pub const ALL: [Page; 7] = [Page::Processes, Page::Performance, Page::History, Page::Startup, Page::Users, Page::Details, Page::Services];
    pub fn title(self) -> &'static str {
        match self {
            Page::Processes => "Processes",
            Page::Performance => "Performance",
            Page::History => "App history",
            Page::Startup => "Startup apps",
            Page::Users => "Users",
            Page::Details => "Details",
            Page::Services => "Services",
            Page::Settings => "Settings",
        }
    }
    pub fn parse(s: &str) -> Option<Page> {
        Page::ALL.into_iter().chain([Page::Settings]).find(|p| p.title().to_lowercase().starts_with(&s.to_lowercase()))
    }
    pub fn icon(self) -> &'static str {
        match self {
            Page::Processes => icons::PROCESSES,
            Page::Performance => icons::PERF,
            Page::History => icons::HISTORY,
            Page::Startup => icons::STARTUP,
            Page::Users => icons::USERS,
            Page::Details => icons::DETAILS,
            Page::Services => icons::SERVICES,
            Page::Settings => icons::SETTINGS,
        }
    }
    pub fn needs_procs(self) -> bool {
        matches!(self, Page::Processes | Page::Users | Page::Details)
    }
    pub fn searchable(self) -> bool {
        !matches!(self, Page::Performance | Page::Settings)
    }
}

#[derive(Clone, PartialEq)]
pub enum Sel {
    None,
    Key(String),
}

#[derive(Default)]
pub struct Row {
    pub key: String,
    pub name: String,
    icon: Option<String>,
    glyph: &'static str,
    section: bool,
    depth: u8,
    expandable: bool,
    /// indices into snap.procs
    idx: Vec<usize>,
    cpu: f32,
    mem: u64,
    disk: f64,
    net: f64,
    gpu: f32,
    stopped: bool,
    app: bool,
    system: bool,
    units: Vec<String>,
}

fn matches(q: &str, fields: &[&str]) -> bool {
    q.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(q))
}

impl App {
    fn sort(&self) -> (usize, bool) {
        self.sorts.get(&self.page).copied().unwrap_or((0, false))
    }

    fn row(&self, key: String, name: String, idx: Vec<usize>) -> Row {
        let mut r = Row { key, name, glyph: icons::APP, ..Default::default() };
        for i in &idx {
            let p = &self.snap.procs[*i];
            r.cpu += p.cpu;
            r.mem += p.mem;
            r.disk += p.disk;
            r.net += p.net;
            r.gpu += p.gpu;
            if let Some(u) = &p.meta.unit
                && !r.units.contains(u)
            {
                r.units.push(u.clone());
            }
        }
        r.gpu = r.gpu.min(100.0);
        r.stopped = !idx.is_empty() && idx.iter().all(|i| matches!(self.snap.procs[*i].state, b'T' | b't'));
        r.idx = idx;
        r
    }

    fn single(&self, i: usize, depth: u8) -> Row {
        let p = &self.snap.procs[i];
        let mut r = self.row(format!("p{}:{}", p.pid, p.start), p.meta.name.clone(), vec![i]);
        r.icon = p.meta.icon.clone();
        if r.icon.is_none() {
            r.glyph = icons::GEAR;
        }
        r.depth = depth;
        r.system = !p.meta.own;
        r
    }

    fn order(&self, rows: &mut [Row], users: bool) {
        let (c, desc) = self.sort();
        // Users has no Status column
        let c = if users && c > 0 { c + 1 } else { c };
        rows.sort_by(|a, b| {
            let o = match c {
                1 => a.stopped.cmp(&b.stopped),
                2 => a.cpu.total_cmp(&b.cpu),
                3 => a.mem.cmp(&b.mem),
                4 => a.disk.total_cmp(&b.disk),
                5 => a.net.total_cmp(&b.net),
                6 => a.gpu.total_cmp(&b.gpu),
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            };
            (if desc { o.reverse() } else { o }).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.key.cmp(&b.key))
        });
    }

    /// Appends a row and, when it is open, its processes
    fn push(&self, out: &mut Vec<Row>, r: Row, users: bool) {
        let open = r.expandable && self.expanded.contains(&r.key);
        let idx = if open { r.idx.clone() } else { vec![] };
        out.push(r);
        let mut kids: Vec<Row> = idx.into_iter().map(|i| self.single(i, 1)).collect();
        self.order(&mut kids, users);
        out.append(&mut kids);
    }

    fn rebuild(&mut self) {
        let key = (self.snap.proc_seq, self.page, self.search.clone(), self.sort(), self.expand_gen);
        if key == self.rows_key {
            return;
        }
        self.rows_key = key;
        let q = self.search.to_lowercase();
        let procs = self.snap.procs.clone();
        let hit = |i: usize| {
            let p = &procs[i];
            matches(&q, &[&p.meta.name, &p.pid.to_string(), p.meta.app.as_ref().map_or("", |a| &a.name)])
        };
        let mut out = vec![];
        match self.page {
            Page::Processes => {
                let mut apps: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
                let (mut bg, mut sys, mut kernel) = (vec![], vec![], vec![]);
                for (i, p) in procs.iter().enumerate().filter(|(i, _)| hit(*i)) {
                    if let Some(a) = &p.meta.app {
                        apps.entry(&a.id).or_default().push(i);
                    } else if p.meta.kernel {
                        kernel.push(i);
                    } else if p.meta.own {
                        bg.push(self.single(i, 0));
                    } else {
                        sys.push(self.single(i, 0));
                    }
                }
                let mut ar: Vec<Row> = apps
                    .into_values()
                    .map(|v| {
                        let a = procs[v[0]].meta.app.clone().unwrap();
                        let n = v.len();
                        let mut r = self.row(format!("a{}", a.id), if n > 1 { format!("{} ({n})", a.name) } else { a.name.clone() }, v);
                        r.icon = Some(a.icon.clone());
                        r.expandable = n > 1;
                        r.app = true;
                        r
                    })
                    .collect();
                if !kernel.is_empty() {
                    let mut k = self.row("kernel".into(), format!("Linux kernel ({})", kernel.len()), kernel);
                    k.glyph = icons::GEAR;
                    k.expandable = true;
                    k.system = true;
                    sys.push(k);
                }
                for (title, rows) in [("Apps", &mut ar), ("Background processes", &mut bg), ("System processes", &mut sys)] {
                    if rows.is_empty() {
                        continue;
                    }
                    self.order(rows, false);
                    out.push(Row { section: true, name: format!("{title} ({})", rows.len()), key: format!("s{title}"), ..Default::default() });
                    for r in rows.drain(..) {
                        self.push(&mut out, r, false);
                    }
                }
            }
            Page::Users => {
                let mut by: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
                for (i, p) in procs.iter().enumerate().filter(|(i, _)| hit(*i)) {
                    by.entry(p.uid).or_default().push(i);
                }
                let mut rows: Vec<Row> = by
                    .into_iter()
                    .map(|(u, v)| {
                        let n = self.user(u);
                        let mut r = self.row(format!("u{u}"), format!("{n} ({})", v.len()), v);
                        r.glyph = icons::PERSON;
                        r.expandable = true;
                        r.system = true; // no "end all of a user's processes" by accident
                        r
                    })
                    .collect();
                self.order(&mut rows, true);
                for r in rows {
                    self.push(&mut out, r, true);
                }
            }
            Page::Details => {
                let mut v: Vec<usize> = (0..procs.len()).filter(|i| hit(*i)).collect();
                let (c, desc) = self.sort();
                v.sort_by(|a, b| {
                    let (a, b) = (&procs[*a], &procs[*b]);
                    let o = match c {
                        1 => a.pid.cmp(&b.pid),
                        2 => a.state.cmp(&b.state),
                        3 => a.uid.cmp(&b.uid),
                        4 => a.cpu.total_cmp(&b.cpu),
                        5 => a.cpu_time.cmp(&b.cpu_time),
                        6 => a.mem.cmp(&b.mem),
                        7 => a.threads.cmp(&b.threads),
                        8 => a.meta.elf32.cmp(&b.meta.elf32),
                        _ => a.meta.name.to_lowercase().cmp(&b.meta.name.to_lowercase()),
                    };
                    (if desc { o.reverse() } else { o }).then(a.pid.cmp(&b.pid))
                });
                out = v.into_iter().map(|i| self.single(i, 0)).collect();
            }
            _ => {}
        }
        self.rows = out;
    }

    fn user(&self, uid: u32) -> String {
        self.users.get(&uid).cloned().unwrap_or_else(|| uid.to_string())
    }

    fn selected(&self) -> Option<&Row> {
        let Sel::Key(k) = &self.sel else { return None };
        self.rows.iter().find(|r| &r.key == k)
    }

    fn end_row(&mut self, key: &str, force: bool, tree: bool) {
        let Some(r) = self.rows.iter().find(|r| r.key == key) else { return };
        let procs = &self.snap.procs;
        let mut idx = r.idx.clone();
        if tree {
            let mut i = 0;
            while i < idx.len() {
                let pid = procs[idx[i]].pid;
                idx.extend(procs.iter().enumerate().filter(|(j, p)| p.ppid == pid && !idx.contains(j)).map(|x| x.0).collect::<Vec<_>>());
                i += 1;
            }
        }
        let critical = |n: &str| ["systemd", "kwin_wayland", "kwin_x11", "plasmashell", "Xwayland", "gnome-shell", "dbus-broker", "startplasma-wayland", "sddm"].iter().any(|c| n.starts_with(c));
        let ask = self.page == Page::Details || tree || idx.iter().any(|i| !procs[*i].meta.own || critical(&procs[*i].meta.name));
        let pids = idx.iter().map(|i| (procs[*i].pid, procs[*i].start)).collect();
        let name = r.name.clone();
        self.end(name, pids, force, ask);
    }

    /// Toolbar on the right of the page title; laid out right to left
    pub fn header(&mut self, ui: &mut Ui) {
        let sel = self.selected().map(|r| (r.key.clone(), r.units.clone(), r.app, r.key == "kernel" || r.key.starts_with('u') || r.idx.iter().any(|i| self.snap.procs[*i].meta.kernel)));
        match self.page {
            Page::Processes | Page::Users | Page::Details => {
                let more = ghost(ui, icons::MORE, "", true);
                Popup::menu(&more).show(|ui| {
                    if ui.button("Collapse all").clicked() {
                        self.expanded.clear();
                        self.expand_gen += 1;
                    }
                    if ui.button("Refresh now").clicked() {
                        self.kick();
                    }
                });
                if self.page == Page::Processes {
                    let can = sel.as_ref().is_some_and(|s| s.2 && !s.1.is_empty());
                    if ghost(ui, icons::LEAF, "Efficiency mode", can).clicked() {
                        self.toggle_efficiency(sel.as_ref().unwrap().1.clone());
                    }
                }
                let can = sel.as_ref().is_some_and(|s| !s.3);
                if ghost(ui, icons::END, "End task", can).clicked() || (can && ui.input(|i| i.key_pressed(Key::Delete)) && ui.memory(|m| m.focused().is_none()) && matches!(self.dialog, Dialog::None)) {
                    self.end_row(&sel.unwrap().0, false, false);
                }
                self.run_button(ui);
            }
            Page::Performance => {
                let more = ghost(ui, icons::MORE, "", true);
                Popup::menu(&more).show(|ui| {
                    if ui.button("Copy").clicked() {
                        let t = self.perf_text();
                        ui.ctx().copy_text(t);
                    }
                });
                self.run_button(ui);
            }
            Page::History => {
                if ghost(ui, icons::CLOSE, "Delete usage history", true).clicked() {
                    self.shared.ctl.lock().unwrap().clear_usage = true;
                    self.kick();
                }
            }
            Page::Startup => {
                let cur = match &self.sel {
                    Sel::Key(k) => self.startup.iter().find(|s| &s.file == k).cloned(),
                    _ => None,
                };
                for (ic, label, to) in [(icons::END, "Disable", false), (icons::ENABLE, "Enable", true)] {
                    if ghost(ui, ic, label, cur.as_ref().is_some_and(|c| c.enabled != to)).clicked() {
                        self.set_startup(cur.as_ref().unwrap(), to);
                    }
                }
                self.run_button(ui);
            }
            Page::Services => {
                let cur = match &self.sel {
                    Sel::Key(k) => self.services.iter().flatten().find(|s| &svc_key(s) == k).cloned(),
                    _ => None,
                };
                let up = cur.as_ref().is_some_and(|c| c.active == "Running");
                if ghost(ui, icons::REFRESH, "Restart", up).clicked() {
                    self.service(cur.clone().unwrap(), "restart");
                }
                if ghost(ui, icons::STOP, "Stop", up).clicked() {
                    self.service(cur.clone().unwrap(), "stop");
                }
                if ghost(ui, icons::PLAY, "Start", cur.is_some() && !up).clicked() {
                    self.service(cur.unwrap(), "start");
                }
            }
            Page::Settings => {}
        }
    }

    fn run_button(&mut self, ui: &mut Ui) {
        if ghost(ui, icons::RUN, "Run new task", true).clicked() {
            self.dialog = Dialog::Run { cmd: String::new(), admin: false };
        }
    }

    fn set_startup(&mut self, s: &apps::Startup, on: bool) {
        if let Err(e) = apps::startup_set(s, on) {
            self.dialog = Dialog::Error(e);
        }
        self.startup = apps::startup_list();
    }

    fn service(&self, s: apps::Service, verb: &'static str) {
        self.spawn(move |tx| {
            if let Err(e) = apps::service_do(&s, verb) {
                let _ = tx.send(Msg::Error(format!("Unable to {verb} service {}.\n{e}", s.name)));
            }
            let _ = tx.send(Msg::Services(apps::services()));
        });
    }

    pub fn body(&mut self, ui: &mut Ui) {
        match self.page {
            Page::Processes => self.processes(ui, false),
            Page::Users => self.processes(ui, true),
            Page::Details => self.details(ui),
            Page::Performance => self.performance(ui),
            Page::History => self.history(ui),
            Page::Startup => self.startup_page(ui),
            Page::Services => self.services_page(ui),
            Page::Settings => self.settings(ui),
        }
    }

    /// Selection, hover and context menu shared by all process tables. Returns the row's background.
    fn row_input(&mut self, ui: &mut Ui, i: usize, r: Rect) -> Color32 {
        let key = self.rows[i].key.clone();
        let resp = ui.interact(r, Id::unique(("row", &key)), Sense::click());
        if resp.clicked() || resp.secondary_clicked() {
            self.sel = Sel::Key(key.clone());
            ui.memory_mut(|m| if let Some(f) = m.focused() { m.surrender_focus(f) });
        }
        if resp.double_clicked() && self.rows[i].expandable {
            self.toggle(&key);
        }
        let hovered = resp.hovered();
        resp.context_menu(|ui| self.menu(ui, &key));
        if self.sel == Sel::Key(key) {
            Color32::from_white_alpha(26)
        } else if hovered {
            Color32::from_white_alpha(10)
        } else {
            Color32::TRANSPARENT
        }
    }

    fn toggle(&mut self, key: &str) {
        if !self.expanded.remove(key) {
            self.expanded.insert(key.into());
        }
        self.expand_gen += 1;
    }

    fn menu(&mut self, ui: &mut Ui, key: &str) {
        ui.set_min_width(190.0);
        let Some(r) = self.rows.iter().find(|r| r.key == key) else { return };
        let p = self.snap.procs[r.idx[0]].clone();
        let (exp, units, app, name) = (r.expandable, r.units.clone(), r.app, r.name.clone());
        let protected = key == "kernel" || key.starts_with('u') || p.meta.kernel;
        if exp && ui.button(if self.expanded.contains(key) { "Collapse" } else { "Expand" }).clicked() {
            self.toggle(key);
        }
        if ui.add_enabled(!protected, Button::new("End task").shortcut_text("Del")).clicked() {
            self.end_row(key, false, false);
        }
        if ui.add_enabled(!protected, Button::new("Force end task")).clicked() {
            self.end_row(key, true, false);
        }
        if self.page == Page::Details {
            if ui.add_enabled(!protected, Button::new("End process tree")).clicked() {
                self.end_row(key, false, true);
            }
            ui.add_enabled_ui(!protected, |ui| {
                ui.menu_button("Set priority", |ui| {
                    let cur = unsafe { libc::getpriority(libc::PRIO_PROCESS, p.pid as _) };
                    for (n, v) in [("High", -10), ("Above normal", -5), ("Normal", 0), ("Below normal", 5), ("Low", 19)] {
                        if ui.selectable_label(cur == v, n).clicked() {
                            self.priority(p.pid, v);
                            ui.close();
                        }
                    }
                });
            });
        }
        if app && !units.is_empty() {
            let on = units.iter().all(|u| self.efficient.contains(u));
            if ui.button(if on { "Turn off efficiency mode" } else { "Efficiency mode" }).clicked() {
                self.toggle_efficiency(units);
            }
        }
        ui.separator();
        if self.page != Page::Details && !exp && ui.button("Go to details").clicked() {
            self.search.clear();
            self.go(Page::Details);
            self.sel = Sel::Key(format!("p{}:{}", p.pid, p.start));
            self.scroll_to = true;
        }
        if ui.add_enabled(!protected && p.meta.own, Button::new("Open file location")).clicked()
            && let Ok(x) = std::fs::read_link(format!("/proc/{}/exe", p.pid))
            && let Some(d) = x.parent()
        {
            open(&d.to_string_lossy());
        }
        if ui.button("Search online").clicked() {
            let n: String = name.split(" (").next().unwrap_or("").chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '+' }).collect();
            open(&format!("https://duckduckgo.com/?q={n}+linux+process"));
        }
        if ui.button("Copy command line").clicked() {
            ui.ctx().copy_text(if p.meta.cmd.is_empty() { p.meta.name.clone() } else { p.meta.cmd.clone() });
        }
    }

    fn priority(&self, pid: i32, v: i32) {
        self.spawn(move |tx| {
            if unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as _, v) } != 0
                && let Err(e) = apps::run(Command::new("pkexec").args(["renice", "-n", &v.to_string(), "-p", &pid.to_string()]))
            {
                let _ = tx.send(Msg::Error(format!("Unable to change priority.\n{e}")));
            }
        });
    }

    fn row_icon(&mut self, p: &Painter, name: Option<&str>, glyph: &str, c: Pos2) {
        if let Some(t) = name.and_then(|n| self.icon(n)) {
            p.image(t, Rect::from_center_size(c, Vec2::splat(18.0)), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            p.text(c, Align2::CENTER_CENTER, glyph, icon(16.0), Color32::from_rgb(0x7f, 0xb4, 0xd8));
        }
    }

    fn processes(&mut self, ui: &mut Ui, users: bool) {
        self.rebuild();
        let perf = self.snap.perf.clone();
        let disk = perf.disks.iter().map(|d| d.active.last()).fold(0.0, f32::max);
        let gpu = perf.gpus.iter().map(|g| g.util.last()).fold(0.0, f32::max);
        let net_bps: f32 = perf.nics.iter().map(|n| n.total.last()).sum();
        let link = 1e9; // share of a gigabit link
        let mut cols = vec![col(if users { "User" } else { "Name" }, 0.0, false), col("Status", 96.0, false), col("CPU", 76.0, true), col("Memory", 92.0, true), col("Disk", 92.0, true), col("Network", 92.0, true), col("GPU", 70.0, true)];
        for (i, v) in [(2, perf.util.last()), (3, perf.mem.used() as f32 / perf.mem.total.max(1) as f32 * 100.0), (4, disk), (5, net_bps / link * 100.0), (6, gpu)] {
            cols[i].total = Some(format!("{v:.0}%"));
        }
        if users {
            cols.remove(1);
        }
        let off = users as usize;
        let mut sort = self.sort();
        let n = self.rows.len();
        let mem_total = perf.mem.total.max(1) as f32;
        table(ui, "procs", &cols, &mut sort, n, 30.0, None, |ui, i, r, c| {
            if self.rows[i].section {
                text(ui.painter(), pos2(r.left() + 16.0, r.center().y + 1.0), Align2::LEFT_CENTER, &self.rows[i].name, semi(14.0), Color32::from_rgb(0x9c, 0xdc, 0xfe), r.width());
                return;
            }
            let bg = self.row_input(ui, i, r);
            let p = ui.painter().clone();
            let row = &self.rows[i];
            let (key, name, ic, glyph, depth, exp) = (row.key.clone(), row.name.clone(), row.icon.clone(), row.glyph, row.depth, row.expandable);
            let eff = !row.units.is_empty() && row.app && row.units.iter().all(|u| self.efficient.contains(u));
            let stopped = row.stopped;
            let vals = [
                (format!("{:.1}%", row.cpu), row.cpu / 40.0),
                (if row.mem == 0 { "0 MB".into() } else { format!("{:.1} MB", row.mem as f64 / 1048576.0) }, row.mem as f32 / mem_total / 0.25),
                (if row.disk < 1.0 { "0 MB/s".into() } else { format!("{:.1} MB/s", (row.disk / 1048576.0).max(0.1)) }, (row.disk / 100e6) as f32),
                (if row.net < 1.0 { "0 Mbps".into() } else { format!("{:.1} Mbps", (row.net / 1e6).max(0.1)) }, (row.net / 100e6) as f32),
                (format!("{:.0}%", row.gpu), row.gpu / 60.0),
            ];
            p.rect_filled(c[0], 0.0, bg);
            if !users {
                p.rect_filled(c[1], 0.0, bg);
            }
            for (k, (s, t)) in vals.into_iter().enumerate() {
                let cr = c[k + 2 - off];
                p.rect_filled(cr.with_max_x(cr.right() - 1.0), 0.0, heat(t));
                p.rect_filled(cr, 0.0, bg);
                text(&p, pos2(cr.right() - 8.0, cr.center().y), Align2::RIGHT_CENTER, &s, f(12.5), TEXT, cr.width());
            }
            let x = r.left() + 14.0 + depth as f32 * 24.0;
            if exp {
                let a = Rect::from_center_size(pos2(x + 6.0, r.center().y), vec2(24.0, 28.0));
                if ui.interact(a, Id::unique(("exp", &key)), Sense::click()).clicked() {
                    self.toggle(&key);
                }
                p.text(a.center(), Align2::CENTER_CENTER, if self.expanded.contains(&key) { icons::DOWN } else { icons::RIGHT }, icon(12.0), DIM);
            }
            self.row_icon(&p, ic.as_deref(), glyph, pos2(x + 30.0, r.center().y));
            text(&p, pos2(x + 48.0, r.center().y), Align2::LEFT_CENTER, &name, f(13.0), TEXT, c[0].right() - x - 56.0);
            if !users {
                if eff {
                    p.text(pos2(c[1].left() + 16.0, r.center().y), Align2::CENTER_CENTER, icons::LEAF, icon(15.0), Color32::from_rgb(0x6c, 0xcb, 0x5f));
                } else if stopped {
                    text(&p, pos2(c[1].left() + 8.0, r.center().y), Align2::LEFT_CENTER, "Suspended", f(12.5), DIM, c[1].width());
                }
            }
        });
        self.sorts.insert(self.page, sort);
    }

    fn details(&mut self, ui: &mut Ui) {
        self.rebuild();
        let cols = [col("Name", 0.0, false), col("PID", 62.0, true), col("Status", 84.0, false), col("User name", 84.0, false), col("CPU", 46.0, true), col("CPU time", 72.0, true), col("Memory (private)", 114.0, true), col("Threads", 62.0, true), col("Platform", 66.0, false)];
        let mut sort = self.sort();
        let n = self.rows.len();
        let to = if self.scroll_to && n > 0 { self.rows.iter().position(|r| self.sel == Sel::Key(r.key.clone())) } else { None };
        if to.is_some() {
            self.scroll_to = false;
        }
        table(ui, "details", &cols, &mut sort, n, 26.0, to, |ui, i, r, c| {
            let bg = self.row_input(ui, i, r);
            let p = ui.painter().clone();
            p.rect_filled(r, 0.0, bg);
            let (ic, glyph) = (self.rows[i].icon.clone(), self.rows[i].glyph);
            self.row_icon(&p, ic.as_deref(), glyph, pos2(r.left() + 24.0, r.center().y));
            let q = &self.snap.procs[self.rows[i].idx[0]];
            text(&p, pos2(r.left() + 42.0, r.center().y), Align2::LEFT_CENTER, &q.meta.name, f(12.5), TEXT, c[0].width() - 48.0);
            let status = match q.state {
                b'T' | b't' => "Suspended",
                b'Z' => "Zombie",
                b'D' => "Waiting (I/O)",
                _ => "Running",
            };
            let arch = if q.meta.kernel {
                "Kernel"
            } else if q.meta.elf32 {
                "x86"
            } else {
                "x64"
            };
            let user = self.user(q.uid);
            for (k, s) in [q.pid.to_string(), status.into(), user, format!("{:02}", q.cpu.round() as u32), hms(q.cpu_time), format!("{} K", group(q.mem / 1024)), q.threads.to_string(), arch.into()].iter().enumerate() {
                let cr = c[k + 1];
                let (x, a) = if cols[k + 1].right { (cr.right() - 8.0, Align2::RIGHT_CENTER) } else { (cr.left() + 8.0, Align2::LEFT_CENTER) };
                text(&p, pos2(x, r.center().y), a, s, f(12.5), Color32::from_gray(0xd8), cr.width() - 12.0);
            }
        });
        self.sorts.insert(self.page, sort);
    }

    fn history(&mut self, ui: &mut Ui) {
        let r = ui.available_rect_before_wrap();
        text(ui.painter(), r.min + vec2(16.0, 20.0), Align2::LEFT_CENTER, &format!("Resource usage since {} for current user account, recorded while Task Manager is open.", date(self.snap.usage_since)), f(12.5), DIM, r.width() - 32.0);
        let q = self.search.to_lowercase();
        let usage = self.snap.usage.clone();
        let mut names: HashMap<&str, (String, String)> = HashMap::new();
        for p in self.snap.procs.iter() {
            if let Some(a) = &p.meta.app {
                names.entry(&a.id).or_insert_with(|| (a.name.clone(), a.icon.clone()));
            }
        }
        let mut rows: Vec<(String, String, crate::sys::Usage)> = usage
            .iter()
            .map(|(id, u)| {
                let (n, i) = names.get(id.as_str()).cloned().or_else(|| self.index.by_id(id).map(|a| (a.name.clone(), a.icon.clone()))).unwrap_or((id.clone(), id.clone()));
                (n, i, u.clone())
            })
            .filter(|r| matches(&q, &[&r.0]))
            .collect();
        let mut sort = self.sorts.get(&self.page).copied().unwrap_or((1, true));
        rows.sort_by(|a, b| {
            let o = match sort.0 {
                1 => a.2.cpu_ms.cmp(&b.2.cpu_ms),
                2 => a.2.net.cmp(&b.2.net),
                3 => a.2.disk.cmp(&b.2.disk),
                _ => a.0.to_lowercase().cmp(&b.0.to_lowercase()),
            };
            (if sort.1 { o.reverse() } else { o }).then_with(|| a.0.cmp(&b.0))
        });
        let mx = |f: fn(&crate::sys::Usage) -> u64| rows.iter().map(|r| f(&r.2)).max().unwrap_or(1).max(1) as f32;
        let (mc, mn, md) = (mx(|u| u.cpu_ms), mx(|u| u.net), mx(|u| u.disk));
        let cols = [col("Name", 0.0, false), col("CPU time", 120.0, true), col("Network", 120.0, true), col("Disk", 120.0, true)];
        ui.scope_builder(UiBuilder::new().max_rect(r.with_min_y(r.top() + 40.0)), |ui| {
            table(ui, "hist", &cols, &mut sort, rows.len(), 30.0, None, |ui, i, r, c| {
                let (n, ic, u) = &rows[i];
                let p = ui.painter().clone();
                self.row_icon(&p, Some(ic), icons::APP, pos2(r.left() + 26.0, r.center().y));
                text(&p, pos2(r.left() + 46.0, r.center().y), Align2::LEFT_CENTER, n, f(13.0), TEXT, c[0].width() - 52.0);
                for (k, (s, t)) in [(hms(u.cpu_ms), u.cpu_ms as f32 / mc), (bytes(u.net), u.net as f32 / mn), (bytes(u.disk), u.disk as f32 / md)].into_iter().enumerate() {
                    let cr = c[k + 1];
                    p.rect_filled(cr.with_max_x(cr.right() - 1.0), 0.0, heat(t));
                    text(&p, pos2(cr.right() - 8.0, cr.center().y), Align2::RIGHT_CENTER, &s, f(12.5), TEXT, cr.width());
                }
            });
        });
        self.sorts.insert(self.page, sort);
    }

    fn startup_page(&mut self, ui: &mut Ui) {
        let q = self.search.to_lowercase();
        let mut sort = self.sort();
        let mut v: Vec<apps::Startup> = self.startup.iter().filter(|s| matches(&q, &[&s.name, &s.exec])).cloned().collect();
        v.sort_by(|a, b| {
            let o = match sort.0 {
                1 => a.system.cmp(&b.system),
                2 => a.enabled.cmp(&b.enabled),
                3 => a.exec.cmp(&b.exec),
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            };
            if sort.1 { o.reverse() } else { o }
        });
        let cols = [col("Name", 0.0, false), col("Source", 90.0, false), col("Status", 90.0, false), col("Command", 300.0, false)];
        table(ui, "startup", &cols, &mut sort, v.len(), 32.0, None, |ui, i, r, c| {
            let s = &v[i];
            let resp = ui.interact(r, Id::unique(("st", &s.file)), Sense::click());
            if resp.clicked() || resp.secondary_clicked() {
                self.sel = Sel::Key(s.file.clone());
            }
            let p = ui.painter().clone();
            row_bg(&p, r, self.sel == Sel::Key(s.file.clone()), resp.hovered());
            resp.context_menu(|ui| {
                if ui.button(if s.enabled { "Disable" } else { "Enable" }).clicked() {
                    self.set_startup(s, !s.enabled);
                }
            });
            self.row_icon(&p, Some(&s.icon), icons::APP, pos2(r.left() + 26.0, r.center().y));
            text(&p, pos2(r.left() + 46.0, r.center().y), Align2::LEFT_CENTER, &s.name, f(13.0), TEXT, c[0].width() - 52.0);
            for (k, t) in [if s.system { "System" } else { "User" }, if s.enabled { "Enabled" } else { "Disabled" }, &s.exec].into_iter().enumerate() {
                text(&p, pos2(c[k + 1].left() + 8.0, r.center().y), Align2::LEFT_CENTER, t, f(12.5), Color32::from_gray(0xd0), c[k + 1].width() - 14.0);
            }
        });
        self.sorts.insert(self.page, sort);
    }

    fn services_page(&mut self, ui: &mut Ui) {
        let q = self.search.to_lowercase();
        let Some(all) = &self.services else {
            ui.centered_and_justified(|ui| ui.label("Loading services..."));
            return;
        };
        let mut sort = self.sort();
        let mut v: Vec<apps::Service> = all.iter().filter(|s| matches(&q, &[&s.name, &s.desc, &s.pid.to_string()])).cloned().collect();
        v.sort_by(|a, b| {
            let o = match sort.0 {
                1 => a.pid.cmp(&b.pid),
                2 => a.desc.to_lowercase().cmp(&b.desc.to_lowercase()),
                3 => a.active.cmp(&b.active),
                4 => a.user.cmp(&b.user),
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            };
            (if sort.1 { o.reverse() } else { o }).then_with(|| a.name.cmp(&b.name))
        });
        let cols = [col("Name", 0.0, false), col("PID", 70.0, true), col("Description", 270.0, false), col("Status", 84.0, false), col("Group", 76.0, false)];
        table(ui, "svc", &cols, &mut sort, v.len(), 26.0, None, |ui, i, r, c| {
            let s = &v[i];
            let key = svc_key(s);
            let resp = ui.interact(r, Id::unique(("sv", &key)), Sense::click());
            if resp.clicked() || resp.secondary_clicked() {
                self.sel = Sel::Key(key.clone());
            }
            let p = ui.painter().clone();
            row_bg(&p, r, self.sel == Sel::Key(key), resp.hovered());
            let up = s.active == "Running";
            resp.context_menu(|ui| {
                for (l, verb, on) in [("Start", "start", !up), ("Stop", "stop", up), ("Restart", "restart", up)] {
                    if ui.add_enabled(on, Button::new(l)).clicked() {
                        self.service(s.clone(), verb);
                    }
                }
            });
            p.text(pos2(r.left() + 24.0, r.center().y), Align2::CENTER_CENTER, icons::SERVICES, icon(14.0), DIM);
            text(&p, pos2(r.left() + 42.0, r.center().y), Align2::LEFT_CENTER, &apps::unescape(&s.name), f(12.5), TEXT, c[0].width() - 48.0);
            if s.pid > 0 {
                text(&p, pos2(c[1].right() - 8.0, r.center().y), Align2::RIGHT_CENTER, &s.pid.to_string(), f(12.5), TEXT, 60.0);
            }
            for (k, t) in [(2, s.desc.as_str()), (3, &s.active), (4, if s.user { "User" } else { "System" })] {
                text(&p, pos2(c[k].left() + 8.0, r.center().y), Align2::LEFT_CENTER, t, f(12.5), Color32::from_gray(0xd0), c[k].width() - 14.0);
            }
        });
        self.sorts.insert(self.page, sort);
    }

    fn settings(&mut self, ui: &mut Ui) {
        ui.add_space(12.0);
        let mut changed = false;
        Frame::new().inner_margin(Margin::symmetric(20, 8)).show(ui, |ui| {
            let card = |ui: &mut Ui, title: &str, sub: &str, add: &mut dyn FnMut(&mut Ui)| {
                Frame::new().fill(CARD).corner_radius(6).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(title).font(f(14.0)));
                            ui.label(RichText::new(sub).font(f(12.0)).color(DIM));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| add(ui));
                    });
                });
                ui.add_space(4.0);
            };
            card(ui, "Default start page", "Choose which page opens when Task Manager starts", &mut |ui| {
                ComboBox::from_id_salt("start").width(150.0).selected_text(self.cfg.start.title()).show_ui(ui, |ui| {
                    for p in Page::ALL {
                        changed |= ui.selectable_value(&mut self.cfg.start, p, p.title()).changed();
                    }
                });
            });
            card(ui, "Real time update speed", "How often measurements are taken", &mut |ui| {
                let opts = [(500, "High"), (1000, "Normal"), (4000, "Low"), (0, "Paused")];
                let cur = opts.iter().find(|o| o.0 == self.cfg.interval).map_or("Normal", |o| o.1);
                ComboBox::from_id_salt("speed").width(150.0).selected_text(cur).show_ui(ui, |ui| {
                    for (v, l) in opts {
                        changed |= ui.selectable_value(&mut self.cfg.interval, v, l).changed();
                    }
                });
            });
        });
        if changed {
            self.cfg.save();
            self.kick();
        }
    }

    // ------------------------------------------------------------ Performance

    fn performance(&mut self, ui: &mut Ui) {
        let s = self.snap.perf.clone();
        let full = ui.available_rect_before_wrap();
        // (title, subtitle lines, graph, max, colour)
        let mut dev = vec![
            ("CPU".to_string(), vec![format!("{:.0}%  {:.2} GHz", s.util.last(), s.mhz / 1000.0)], &s.util, 100.0, C_CPU),
            ("Memory".into(), vec![format!("{:.1}/{:.1} GB ({:.0}%)", gb(s.mem.used()), gb(s.mem.total), s.mem_hist.last())], &s.mem_hist, 100.0, C_MEM),
        ];
        for (i, d) in s.disks.iter().enumerate() {
            let m = if d.mounts.is_empty() { String::new() } else { format!(" ({})", d.mounts) };
            dev.push((format!("Disk {i}{m}"), vec![d.kind.into(), format!("{:.0}%", d.active.last())], &d.active, 100.0, C_DISK));
        }
        for n in &s.nics {
            let l = if n.wifi && !n.ssid.is_empty() { n.ssid.clone() } else { n.dev.clone() };
            dev.push((if n.wifi { "Wi-Fi" } else { "Ethernet" }.into(), vec![l, format!("S: {}  R: {}", bits(n.tx.last() as f64), bits(n.rx.last() as f64))], &n.total, nice(n.total.max(), 1e5), C_NET));
        }
        for (i, g) in s.gpus.iter().enumerate() {
            let t = g.temp.map(|t| format!("  ({t} °C)")).unwrap_or_default();
            dev.push((format!("GPU {i}"), vec![g.name.clone(), if g.asleep { "Sleeping".into() } else { format!("{:.0}%{t}", g.util.last()) }], &g.util, 100.0, C_GPU));
        }
        self.perf_sel = self.perf_sel.min(dev.len() - 1);
        let list = Rect::from_min_size(full.min, vec2(212.0, full.height()));
        ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
            ScrollArea::vertical().id_salt("devs").auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_space(4.0);
                for (i, (t, sub, h, max, c)) in dev.iter().enumerate() {
                    let (r, resp) = ui.allocate_exact_size(vec2(204.0, 66.0), Sense::click());
                    let r = r.translate(vec2(4.0, 0.0));
                    if resp.clicked() {
                        self.perf_sel = i;
                    }
                    let p = ui.painter();
                    if self.perf_sel == i || resp.hovered() {
                        p.rect_filled(r, 4.0, if self.perf_sel == i { CARD } else { HOVER });
                    }
                    let g = Rect::from_min_size(r.min + vec2(8.0, 9.0), vec2(60.0, 48.0));
                    graph(p, g, h, *max, *c, false, None);
                    let x = g.right() + 9.0;
                    text(p, pos2(x, r.top() + 6.0), Align2::LEFT_TOP, t, f(14.5), TEXT, r.right() - x - 4.0);
                    for (k, l) in sub.iter().enumerate() {
                        text(p, pos2(x, r.top() + 26.0 + 16.0 * k as f32), Align2::LEFT_TOP, l, f(11.5), Color32::from_gray(0xd0), r.right() - x - 4.0);
                    }
                }
            });
        });
        let main = Rect::from_min_max(pos2(list.right() + 14.0, full.top() + 8.0), full.max - vec2(18.0, 6.0));
        let i = self.perf_sel;
        let (nd, nn) = (s.disks.len(), s.nics.len());
        let title = |p: &Painter, a: &str, b: &str| {
            let r = p.text(main.min, Align2::LEFT_TOP, a, f(26.0), TEXT);
            text(p, pos2(main.right(), main.top() + 11.0), Align2::RIGHT_TOP, b, f(14.5), TEXT, main.width() - r.width() - 30.0);
        };
        let secs = match self.cfg.interval {
            0 => "Paused".to_string(),
            v => format!("{} seconds", v * 60 / 1000),
        };
        let cap = |p: &Painter, r: Rect, tl: &str, tr: &str, bottom: bool| {
            p.text(r.left_top() - vec2(0.0, 3.0), Align2::LEFT_BOTTOM, tl, f(11.5), DIM);
            p.text(r.right_top() - vec2(0.0, 3.0), Align2::RIGHT_BOTTOM, tr, f(11.5), DIM);
            if bottom {
                p.text(r.left_bottom() + vec2(0.0, 3.0), Align2::LEFT_TOP, &secs, f(11.5), DIM);
                p.text(r.right_bottom() + vec2(0.0, 3.0), Align2::RIGHT_TOP, "0", f(11.5), DIM);
            }
        };
        let p = ui.painter().clone();
        // Statistics sit at the bottom; graphs take the rest
        let g = |stats: f32| Rect::from_min_max(pos2(main.left(), main.top() + 56.0), pos2(main.right(), (main.bottom() - stats - 22.0).max(main.top() + 110.0)));
        let split = |r: Rect, low: f32| {
            let y = r.bottom() - low;
            (r.with_max_y(y - 38.0), r.with_min_y(y))
        };
        if i == 0 {
            let r = g(168.0);
            title(&p, "CPU", &s.cpu.model);
            if self.per_cpu {
                cap(&p, r, "% Utilization over 60 seconds", "100%", false);
                let n = s.per_cpu.len().max(1);
                let nx = (n as f32 * r.width() / r.height() / 1.6).sqrt().ceil().clamp(1.0, n as f32) as usize;
                let nx = (nx..=n).find(|x| n % x == 0).unwrap_or(nx);
                let ny = n.div_ceil(nx);
                let cell = vec2((r.width() + 6.0) / nx as f32, (r.height() + 6.0) / ny as f32);
                for (k, h) in s.per_cpu.iter().enumerate() {
                    let o = r.min + vec2((k % nx) as f32 * cell.x, (k / nx) as f32 * cell.y);
                    graph(&p, Rect::from_min_size(o, cell - Vec2::splat(6.0)), h, 100.0, C_CPU, true, None);
                }
            } else {
                cap(&p, r, "% Utilization", "100%", true);
                graph(&p, r, &s.util, 100.0, C_CPU, true, None);
            }
            ui.interact(r, Id::unique("cpug"), Sense::click()).context_menu(|ui| {
                ui.menu_button("Change graph to", |ui| {
                    for (v, l) in [(false, "Overall utilization"), (true, "Logical processors")] {
                        if ui.selectable_label(self.per_cpu == v, l).clicked() {
                            self.per_cpu = v;
                            ui.close();
                        }
                    }
                });
            });
            let u = s.uptime;
            stats(
                &p,
                pos2(main.left(), r.bottom() + 28.0),
                main.width(),
                &[
                    &[("Utilization", format!("{:.0}%", s.util.last())), ("Speed", format!("{:.2} GHz", s.mhz / 1000.0))],
                    &[("Processes", s.procs.to_string()), ("Threads", s.threads.to_string()), ("Handles", s.handles.to_string())],
                    &[("Up time", format!("{}:{:02}:{:02}:{:02}", u / 86400, u / 3600 % 24, u / 60 % 60, u % 60))],
                ],
                &[
                    ("Base speed:", format!("{:.2} GHz", s.cpu.base_mhz / 1000.0)),
                    ("Sockets:", s.cpu.sockets.to_string()),
                    ("Cores:", s.cpu.cores.to_string()),
                    ("Logical processors:", s.cpu.logical.to_string()),
                    ("Virtualization:", s.cpu.virt.into()),
                    ("L1 cache:", cache(s.cpu.l1)),
                    ("L2 cache:", cache(s.cpu.l2)),
                    ("L3 cache:", cache(s.cpu.l3)),
                ],
            );
        } else if i == 1 {
            let m = &s.mem;
            title(&p, "Memory", &format!("{:.1} GB {}", gb(m.installed), m.kind));
            let r = g(168.0);
            let (a, b) = split(r.with_max_y(r.bottom() + 16.0), 44.0);
            cap(&p, a, "Memory usage", &format!("{:.1} GB", gb(m.total)), true);
            graph(&p, a, &s.mem_hist, 100.0, C_MEM, true, None);
            cap(&p, b, "Memory composition", "", false);
            let mut x = b.left();
            let clean = m.available.saturating_sub(m.free + m.dirty);
            for (v, al, tip) in [(m.used(), 110, "In use"), (m.dirty, 70, "Modified (waiting to be written to disk)"), (clean, 25, "Standby (cached data that can be reused)"), (m.free, 0, "Free")] {
                let w = b.width() * v as f32 / m.total.max(1) as f32;
                let c = Rect::from_min_size(pos2(x, b.top()), vec2(w, b.height()));
                p.rect(c, 0.0, Color32::from_rgba_unmultiplied(C_MEM.r(), C_MEM.g(), C_MEM.b(), al), Stroke::new(1.0, C_MEM.gamma_multiply(0.7)), StrokeKind::Inside);
                ui.interact(c, Id::unique(tip), Sense::hover()).on_hover_text(format!("{tip}\n{}", bytes(v)));
                x += w;
            }
            let na = |v: String, ok: bool| if ok { v } else { "N/A".into() };
            stats(
                &p,
                pos2(main.left(), b.bottom() + 12.0),
                main.width(),
                &[
                    &[("In use", format!("{:.1} GB", gb(m.used()))), ("Available", format!("{:.1} GB", gb(m.available)))],
                    &[("Committed", format!("{:.1}/{:.1} GB", gb(m.committed), gb(m.commit_limit))), ("Cached", format!("{:.1} GB", gb(m.cached)))],
                    &[("Paged pool", bytes(m.paged)), ("Non-paged pool", bytes(m.nonpaged))],
                ],
                &[
                    ("Speed:", na(format!("{} MT/s", m.speed), m.speed > 0)),
                    ("Slots used:", na(format!("{} of {}", m.slots_used, m.slots), m.slots > 0)),
                    ("Form factor:", na(m.form.clone(), !m.form.is_empty())),
                    ("Hardware reserved:", bytes(m.installed.saturating_sub(m.total))),
                    ("Swap in use:", format!("{:.1}/{:.1} GB", gb(m.swap_total - m.swap_free.min(m.swap_total)), gb(m.swap_total))),
                ],
            );
        } else if i < 2 + nd {
            let d = &s.disks[i - 2];
            title(&p, &dev[i].0, &d.model);
            let r = g(126.0);
            let (a, b) = split(r, (r.height() * 0.28).max(40.0));
            cap(&p, a, "Active time", "100%", true);
            graph(&p, a, &d.active, 100.0, C_DISK, true, None);
            let m = disk_scale(d.rate.max());
            cap(&p, b, "Disk transfer rate", &rate(m as f64), true);
            graph(&p, b, &d.rate, m, C_DISK, true, None);
            stats(
                &p,
                pos2(main.left(), r.bottom() + 28.0),
                main.width(),
                &[&[("Active time", format!("{:.0}%", d.active.last())), ("Average response time", format!("{:.1} ms", d.resp_ms))], &[("Read speed", rate(d.read)), ("Write speed", rate(d.write))]],
                &[
                    ("Capacity:", bytes(d.size)),
                    ("Formatted:", bytes(d.formatted)),
                    ("System disk:", yes(d.system)),
                    ("Swap space:", yes(d.swap)),
                    ("Type:", d.kind.into()),
                ],
            );
        } else if i < 2 + nd + nn {
            let n = &s.nics[i - 2 - nd];
            title(&p, &dev[i].0, &n.model);
            let r = g(126.0);
            let m = nice(n.rx.max().max(n.tx.max()), 1e5);
            cap(&p, r, "Throughput", &bits(m as f64), true);
            graph(&p, r, &n.rx, m, C_NET, true, Some(&n.tx));
            let mut right = vec![("Adapter name:", n.dev.clone())];
            if n.wifi {
                right.push(("SSID:", n.ssid.clone()));
                right.push(("Signal strength:", n.signal.clone()));
            }
            right.push(("Connection type:", if n.wifi { "Wi-Fi" } else { "Ethernet" }.into()));
            right.push(("IPv4 address:", n.ipv4.clone()));
            right.push(("IPv6 address:", n.ipv6.clone()));
            stats(&p, pos2(main.left(), r.bottom() + 28.0), main.width(), &[&[("Send", bits(n.tx.last() as f64)), ("Receive", bits(n.rx.last() as f64))]], &right);
        } else {
            let v = &s.gpus[i - 2 - nd - nn];
            title(&p, &dev[i].0, &v.name);
            let r = g(126.0);
            let (a, b) = split(r, (r.height() * 0.2).max(36.0));
            let (w, h) = ((a.width() - 12.0) / 2.0, (a.height() - 24.0) / 2.0);
            for (k, (name, hist)) in v.engines.iter().enumerate() {
                let c = Rect::from_min_size(a.min + vec2((k % 2) as f32 * (w + 12.0), (k / 2) as f32 * (h + 24.0)), vec2(w, h));
                cap(&p, c, name, &format!("{:.0}%", hist.last()), false);
                graph(&p, c, hist, 100.0, C_GPU, true, None);
            }
            let ded = v.mem_total > 0;
            let tot = if ded { v.mem_total } else { v.shared_total };
            cap(&p, b, if ded { "Dedicated GPU memory usage" } else { "Shared GPU memory usage" }, &format!("{:.1} GB", gb(tot)), true);
            graph(&p, b, &v.mem, 100.0, C_GPU, true, None);
            let used = if ded { v.mem_used } else { v.shared_used };
            let mut left = vec![("Utilization", format!("{:.0}%", v.util.last()))];
            left.push((if ded { "Dedicated GPU memory" } else { "Shared GPU memory" }, format!("{:.1}/{:.1} GB", gb(used), gb(tot))));
            let mut second = vec![];
            if let Some(t) = v.temp {
                second.push(("GPU temperature", format!("{t} °C")));
            }
            if v.asleep {
                second.push(("Power state", "Sleeping".into()));
            }
            stats(&p, pos2(main.left(), r.bottom() + 28.0), main.width(), &[&left, &second], &[("Driver version:", v.driver.clone()), ("Physical location:", v.location.clone())]);
        }
    }

    fn perf_text(&self) -> String {
        let s = &self.snap.perf;
        format!("{}\nUtilization\t{:.0}%\nSpeed\t{:.2} GHz\nProcesses\t{}\nThreads\t{}\nMemory\t{:.1}/{:.1} GB\n", s.cpu.model, s.util.last(), s.mhz / 1000.0, s.procs, s.threads, gb(s.mem.used()), gb(s.mem.total))
    }
}

/// Round graph maximum in binary units: 100 KB/s, 500 KB/s, 1 MB/s, 10 MB/s...
fn disk_scale(v: f32) -> f32 {
    const MB: f32 = 1048576.0;
    [100.0 / 1024.0, 500.0 / 1024.0, 1.0, 10.0, 50.0, 100.0, 500.0, 1024.0, 2048.0, 4096.0, 8192.0].into_iter().map(|m| m * MB).find(|m| *m >= v).unwrap_or(16384.0 * MB)
}
fn gb(b: u64) -> f64 {
    b as f64 / 1073741824.0
}
fn yes(b: bool) -> String {
    if b { "Yes" } else { "No" }.into()
}
fn cache(b: u64) -> String {
    if b >= 1 << 20 { format!("{:.1} MB", b as f64 / 1048576.0) } else { format!("{} KB", b >> 10) }
}
fn svc_key(s: &apps::Service) -> String {
    format!("{}{}", if s.user { "u:" } else { "s:" }, s.name)
}
fn row_bg(p: &Painter, r: Rect, sel: bool, hover: bool) {
    if sel || hover {
        p.rect_filled(r, 0.0, Color32::from_white_alpha(if sel { 26 } else { 10 }));
    }
}
fn group(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            o.push(',');
        }
        o.push(c);
    }
    o
}
fn date(t: u64) -> String {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&(t as i64), &mut tm);
        format!("{}/{}/{}", tm.tm_mday, tm.tm_mon + 1, tm.tm_year + 1900)
    }
}

/// Big values on the left, label/value list on the right
fn stats(p: &Painter, o: Pos2, width: f32, left: &[&[(&str, String)]], right: &[(&str, String)]) {
    let mut end = o.x;
    for (row, cells) in left.iter().enumerate() {
        let y = o.y + row as f32 * 48.0;
        let mut x = o.x;
        for (l, v) in cells.iter() {
            let a = p.text(pos2(x, y), Align2::LEFT_TOP, l, f(12.0), DIM);
            let b = p.text(pos2(x, y + 16.0), Align2::LEFT_TOP, v, f(19.0), TEXT);
            // Fixed steps, so values changing width do not make the columns jitter
            x += ((a.width().max(b.width()) + 18.0) / 32.0).ceil() * 32.0;
        }
        end = end.max(x);
    }
    let x = end.max(o.x + 250.0) + 12.0;
    for (i, (l, v)) in right.iter().enumerate() {
        let y = o.y + i as f32 * 18.0;
        p.text(pos2(x, y), Align2::LEFT_TOP, l, f(12.0), DIM);
        text(p, pos2(x + 128.0, y), Align2::LEFT_TOP, v, f(12.0), TEXT, o.x + width - x - 128.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helpers() {
        assert_eq!(group(1234567), "1,234,567");
        assert_eq!(rate(disk_scale(600e6) as f64), "1.0 GB/s");
        assert_eq!(cache(320 << 10), "320 KB");
        assert!(Page::parse("details") == Some(Page::Details) && Page::parse("App") == Some(Page::History));
        assert!(matches("fire", &["Firefox"]) && !matches("x1", &["Firefox"]));
    }
}
