mod apps;
mod icons;
mod net;
mod pages;
mod sys;
mod ui;

use apps::{AppIndex, IconLoader, Service, Startup};
use eframe::egui::*;
use pages::{Page, Row, Sel};
use std::collections::{HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use sys::{Shared, Snap};

pub enum Msg {
    Error(String),
    Services(Vec<Service>),
    Efficient(HashSet<String>),
}

pub enum Dialog {
    None,
    Run { cmd: String, admin: bool },
    Error(String),
    Confirm { title: String, pids: Vec<(i32, u64)>, force: bool },
}

pub struct Cfg {
    pub start: Page,
    pub interval: u64,
    pub nav_open: bool,
}

pub struct App {
    pub shared: Arc<Shared>,
    pub snap: Snap,
    pub page: Page,
    pub cfg: Cfg,
    pub search: String,
    pub sel: Sel,
    pub expanded: HashSet<String>,
    pub sorts: HashMap<Page, (usize, bool)>,
    pub rows: Vec<Row>,
    pub rows_key: (u64, Page, String, (usize, bool), usize),
    pub expand_gen: usize,
    pub perf_sel: usize,
    pub per_cpu: bool,
    pub dialog: Dialog,
    pub tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub services: Option<Vec<Service>>,
    pub startup: Vec<Startup>,
    pub efficient: HashSet<String>,
    pub scroll_to: bool,
    pub users: HashMap<u32, String>,
    icons: HashMap<String, Option<TextureHandle>>,
    icon_tx: Sender<String>,
    icon_rx: Receiver<(String, Option<Vec<u8>>)>,
    pub ctx: Context,
    pub index: Arc<AppIndex>,
    sampler: Option<std::thread::JoinHandle<()>>,
}

fn cfg_path() -> std::path::PathBuf {
    apps::config_home().join("taskmgr.conf")
}

impl Cfg {
    fn load() -> Self {
        let mut c = Cfg { start: Page::Processes, interval: 1000, nav_open: true };
        for l in std::fs::read_to_string(cfg_path()).unwrap_or_default().lines() {
            match l.split_once('=') {
                Some(("start", v)) => c.start = Page::parse(v).unwrap_or(c.start),
                Some(("interval", v)) => c.interval = v.parse().ok().filter(|v| [0, 500, 1000, 4000].contains(v)).unwrap_or(1000),
                Some(("nav", v)) => c.nav_open = v == "open",
                _ => {}
            }
        }
        c
    }
    pub fn save(&self) {
        let _ = std::fs::create_dir_all(apps::config_home());
        let _ = std::fs::write(cfg_path(), format!("start={}\ninterval={}\nnav={}\n", self.start.title(), self.interval, if self.nav_open { "open" } else { "closed" }));
    }
}

impl App {
    fn new(cc: &eframe::CreationContext, cfg: Cfg, page: Page, perf_sel: usize) -> Self {
        ui::setup(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let index = Arc::new(AppIndex::load());
        let (sampler, shared) = sys::Sampler::new(index.clone(), cfg.interval, page.needs_procs());
        let c = ctx.clone();
        let sampler = std::thread::Builder::new().name("sampler".into()).spawn(move || sampler.run(move || c.request_repaint())).unwrap();
        let (tx, rx) = channel();
        let (icon_tx, irx) = channel::<String>();
        let (itx, icon_rx) = channel();
        let c = ctx.clone();
        std::thread::Builder::new()
            .name("icons".into())
            .spawn(move || {
                let l = IconLoader::new();
                for n in irx {
                    let px = l.load(&n);
                    if itx.send((n, px)).is_err() {
                        break;
                    }
                    c.request_repaint();
                }
            })
            .unwrap();
        let snap = shared.snap.lock().unwrap().clone();
        let users = std::fs::read_to_string("/etc/passwd")
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut i = l.split(':');
                let n = i.next()?.to_string();
                Some((i.nth(1)?.parse().ok()?, n))
            })
            .collect();
        let mut a = App {
            shared,
            snap,
            page,
            cfg,
            search: String::new(),
            sel: Sel::None,
            expanded: HashSet::new(),
            sorts: HashMap::new(),
            rows: vec![],
            rows_key: (u64::MAX, page, String::new(), (0, false), 0),
            expand_gen: 0,
            perf_sel,
            per_cpu: false,
            dialog: Dialog::None,
            tx,
            rx,
            services: None,
            startup: vec![],
            efficient: HashSet::new(),
            scroll_to: false,
            users,
            icons: HashMap::new(),
            icon_tx,
            icon_rx,
            ctx,
            index,
            sampler: Some(sampler),
        };
        a.go(page);
        a.spawn(|tx| {
            let o = Command::new("systemctl").args(["--user", "show", "--property=Id,CPUWeight", "app-*"]).output();
            let t = o.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
            let on = |v: &str| v == "idle" || v == "0";
            let set = t
                .split("\n\n")
                .filter_map(|b| {
                    let k: HashMap<&str, &str> = b.lines().filter_map(|l| l.split_once('=')).collect();
                    on(k.get("CPUWeight")?).then(|| k["Id"].to_string())
                })
                .collect();
            let _ = tx.send(Msg::Efficient(set));
        });
        a
    }

    /// Runs something slow off the UI thread
    pub fn spawn(&self, f: impl FnOnce(Sender<Msg>) + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            f(tx);
            ctx.request_repaint();
        });
    }

    pub fn kick(&self) {
        let mut c = self.shared.ctl.lock().unwrap();
        c.want_procs = self.page.needs_procs();
        c.interval = self.cfg.interval;
        c.kick = true;
        self.shared.cv.notify_all();
    }

    pub fn go(&mut self, p: Page) {
        self.page = p;
        self.sel = Sel::None;
        match p {
            Page::Services => self.load_services(),
            Page::Startup => self.startup = apps::startup_list(),
            _ => {}
        }
        self.kick();
    }

    pub fn load_services(&self) {
        self.spawn(|tx| {
            let _ = tx.send(Msg::Services(apps::services()));
        });
    }

    pub fn icon(&mut self, name: &str) -> Option<TextureId> {
        if let Some(t) = self.icons.get(name) {
            return t.as_ref().map(|t| t.id());
        }
        self.icons.insert(name.to_string(), None);
        let _ = self.icon_tx.send(name.to_string());
        None
    }

    fn poll(&mut self) {
        self.snap = self.shared.snap.lock().unwrap().clone();
        while let Ok((n, px)) = self.icon_rx.try_recv() {
            let t = px.map(|p| {
                let s = apps::ICON_PX as usize;
                self.ctx.load_texture(&n, ColorImage::from_rgba_premultiplied([s, s], &p), TextureOptions::LINEAR)
            });
            self.icons.insert(n, t);
        }
        while let Ok(m) = self.rx.try_recv() {
            match m {
                // Dismissing the password prompt is a choice, not a failure
                Msg::Error(e) if e.contains("dismissed") || e.contains("Not authorized") => {}
                Msg::Error(e) => self.dialog = Dialog::Error(e),
                Msg::Services(s) => self.services = Some(s),
                Msg::Efficient(s) => self.efficient = s,
            }
        }
    }

    pub fn end(&mut self, title: String, pids: Vec<(i32, u64)>, force: bool, ask: bool) {
        if pids.is_empty() {
            return;
        }
        if ask {
            self.dialog = Dialog::Confirm { title, pids, force };
            return;
        }
        self.spawn(move |tx| {
            let mut denied = vec![];
            for (pid, start) in pids {
                match signal(pid, start, if force { libc::SIGKILL } else { libc::SIGTERM }) {
                    Err(libc::EPERM) => denied.push(pid.to_string()),
                    _ => {}
                }
            }
            if !denied.is_empty() {
                let r = apps::run(Command::new("pkexec").args(["kill", if force { "-KILL" } else { "-TERM" }, "--"]).args(&denied));
                if let Err(e) = r {
                    let _ = tx.send(Msg::Error(format!("Unable to end the process.\n{e}")));
                }
            }
        });
        let s = self.shared.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            s.ctl.lock().unwrap().kick = true;
            s.cv.notify_all();
        });
    }

    pub fn launch(&self, cmd: String, admin: bool) {
        self.spawn(move |tx| {
            // Its own systemd scope, so the task neither counts as part of, nor dies with, Task Manager
            let mut c = Command::new("systemd-run");
            c.args(["--user", "--scope", "--collect", "--quiet", "--"]);
            if admin {
                c.arg("pkexec");
            }
            c.args(["sh", "-c", &cmd]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            match c.status() {
                Ok(s) if s.code() == Some(127) && !admin => {
                    let _ = tx.send(Msg::Error(format!("Cannot find '{cmd}'. Make sure you typed the name correctly, and then try again.")));
                }
                Err(e) => {
                    let _ = tx.send(Msg::Error(e.to_string()));
                }
                _ => {}
            }
        });
    }

    pub fn toggle_efficiency(&mut self, units: Vec<String>) {
        let on = !units.iter().all(|u| self.efficient.contains(u));
        for u in &units {
            if on {
                self.efficient.insert(u.clone());
            } else {
                self.efficient.remove(u);
            }
        }
        self.spawn(move |tx| {
            for u in units {
                // Lowest scheduling class for the app's whole cgroup; reversible and gone after logout
                let w = if on { "CPUWeight=idle" } else { "CPUWeight=100" };
                if let Err(e) = apps::run(Command::new("systemctl").args(["--user", "set-property", "--runtime", "--", &u, w])) {
                    let _ = tx.send(Msg::Error(format!("Unable to change efficiency mode.\n{e}")));
                }
            }
        });
    }

    fn dialogs(&mut self, ctx: &Context) {
        let mut d = std::mem::replace(&mut self.dialog, Dialog::None);
        let mut close = false;
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
        let modal = |w: f32, body: &mut dyn FnMut(&mut Ui)| {
            Modal::new(Id::unique("dlg")).frame(Frame::new().fill(ui::CARD).corner_radius(8).inner_margin(20).stroke(Stroke::new(1.0, Color32::from_gray(0x45)))).show(ctx, |ui| {
                ui.set_width(w);
                body(ui)
            });
        };
        match &mut d {
            Dialog::None => return,
            Dialog::Run { cmd, admin } => {
                let mut go = false;
                modal(400.0, &mut |ui| {
                    ui.label(RichText::new("Create new task").font(ui::semi(18.0)));
                    ui.add_space(6.0);
                    ui.label("Type the name of a program, folder, document, or Internet resource, and it will be opened for you.");
                    ui.add_space(8.0);
                    let r = ui.add(TextEdit::singleline(cmd).desired_width(f32::INFINITY).margin(Margin::symmetric(8, 7)).hint_text("Open"));
                    if !r.has_focus() && !r.lost_focus() {
                        r.request_focus();
                    }
                    ui.add_space(4.0);
                    ui.checkbox(admin, "Create this task with administrative privileges.");
                    ui.add_space(12.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close |= ui.button("Cancel").clicked();
                        go |= ui.add_enabled(!cmd.trim().is_empty(), Button::new("OK").min_size(vec2(80.0, 0.0))).clicked();
                    });
                });
                if (go || enter) && !cmd.trim().is_empty() {
                    let c = cmd.trim().to_string();
                    // Folders, files and addresses open with their default app
                    let path = c.strip_prefix("~/").map(|r| format!("{}/{r}", std::env::var("HOME").unwrap_or_default())).unwrap_or(c.clone());
                    let is_file = std::fs::metadata(&path).is_ok_and(|m| m.is_dir() || std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 == 0);
                    if is_file || c.starts_with("http://") || c.starts_with("https://") {
                        open(&path);
                    } else {
                        self.launch(c, *admin);
                    }
                    close = true;
                }
            }
            Dialog::Error(e) => {
                modal(380.0, &mut |ui| {
                    ui.label(RichText::new("Task Manager").font(ui::semi(18.0)));
                    ui.add_space(6.0);
                    ui.label(e.as_str());
                    ui.add_space(12.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| close |= ui.button("OK").clicked());
                });
                close |= enter;
            }
            Dialog::Confirm { title, pids, force } => {
                let mut go = false;
                modal(400.0, &mut |ui| {
                    ui.label(RichText::new(format!("Do you want to end {title}?")).font(ui::semi(18.0)));
                    ui.add_space(6.0);
                    ui.label("If an open program is associated with this process, it will close and you will lose any unsaved data. If you end a system process, it might result in system instability.");
                    ui.add_space(12.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close |= ui.button("Cancel").clicked();
                        go |= ui.button("End process").clicked();
                    });
                });
                if go {
                    self.end(String::new(), std::mem::take(pids), *force, false);
                    close = true;
                }
            }
        }
        if !close && !esc && matches!(self.dialog, Dialog::None) {
            self.dialog = d;
        }
    }

    fn title_bar(&mut self, ui: &mut Ui, r: Rect, nav_w: f32) {
        let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let drag = ui.interact(r, Id::unique("title"), Sense::click_and_drag());
        if drag.drag_started_by(PointerButton::Primary) {
            ui.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            ui.send_viewport_cmd(ViewportCommand::Maximized(!max));
        }
        let p = ui.painter().clone();
        let ir = Rect::from_center_size(pos2(r.left() + 26.0, r.center().y), vec2(16.0, 14.0));
        logo(&p, ir);
        p.text(pos2(r.left() + 46.0, r.center().y), Align2::LEFT_CENTER, "Task Manager", ui::f(12.0), TEXT_TITLE);
        // Search box, centred like Windows 11's
        let w = (r.width() - nav_w.max(160.0) * 2.0).clamp(180.0, 460.0);
        let sr = Rect::from_center_size(r.center(), vec2(w, 30.0));
        p.rect(sr, 4.0, Color32::from_rgb(0x26, 0x2c, 0x36), Stroke::new(1.0, Color32::from_rgb(0x36, 0x3c, 0x46)), StrokeKind::Inside);
        p.text(pos2(sr.left() + 16.0, sr.center().y), Align2::CENTER_CENTER, icons::SEARCH, ui::icon(14.0), ui::DIM);
        let te = TextEdit::singleline(&mut self.search).id(Id::unique("search")).frame(Frame::NONE).hint_text(RichText::new("Type a name, publisher, or PID to search").color(ui::DIM)).align(Align2::LEFT_CENTER);
        let resp = ui.place(Rect::from_min_max(sr.min + vec2(30.0, 3.0), sr.max - vec2(6.0, 3.0)), te);
        if resp.has_focus() {
            p.hline(sr.left() + 2.0..=sr.right() - 2.0, sr.bottom() - 1.0, Stroke::new(2.0, ui::ACCENT));
        }
        if resp.changed() && !self.search.is_empty() && !self.page.searchable() {
            self.go(Page::Processes);
        }
        for (i, (g, close)) in [(icons::CLOSE, true), (if max { icons::RESTORE } else { icons::MAX }, false), (icons::MIN, false)].into_iter().enumerate() {
            let b = Rect::from_min_size(pos2(r.right() - 46.0 * (i as f32 + 1.0), r.top()), vec2(46.0, 32.0));
            let resp = ui.interact(b, Id::unique(("cap", i)), Sense::click());
            if resp.hovered() {
                let cr = if close && !max { CornerRadius { ne: 8, ..Default::default() } } else { CornerRadius::ZERO };
                p.rect_filled(b, cr, if close { Color32::from_rgb(0xc4, 0x2b, 0x1c) } else { Color32::from_white_alpha(16) });
            }
            p.text(b.center(), Align2::CENTER_CENTER, g, ui::icon(13.0), ui::TEXT);
            if resp.clicked() {
                ui.send_viewport_cmd(match i {
                    0 => ViewportCommand::Close,
                    1 => ViewportCommand::Maximized(!max),
                    _ => ViewportCommand::Minimized(true),
                });
            }
        }
    }

    fn nav(&mut self, ui: &mut Ui, r: Rect) {
        let mut y = r.top() + 2.0;
        let open = r.width() > 100.0;
        let item = |ui: &mut Ui, y: f32, ic: &str, label: &str, on: bool| -> bool {
            let b = Rect::from_min_size(pos2(r.left() + 4.0, y), vec2(r.width() - 8.0, 36.0));
            let resp = ui.interact(b, Id::unique(("nav", label)), Sense::click());
            let p = ui.painter();
            if on || resp.hovered() {
                p.rect_filled(b, 4.0, Color32::from_white_alpha(if on { 15 } else { 9 }));
            }
            if on {
                p.rect_filled(Rect::from_center_size(pos2(b.left() + 1.5, b.center().y), vec2(3.0, 16.0)), 1.5, ui::ACCENT);
            }
            p.text(pos2(b.left() + 20.0, b.center().y), Align2::CENTER_CENTER, ic, ui::icon(17.0), ui::TEXT);
            if open {
                p.text(pos2(b.left() + 44.0, b.center().y), Align2::LEFT_CENTER, label, ui::f(13.5), ui::TEXT);
                resp.clicked()
            } else {
                resp.on_hover_text(label).clicked()
            }
        };
        if item(ui, y, icons::MENU, "", false) {
            self.cfg.nav_open = !self.cfg.nav_open;
            self.cfg.save();
        }
        y += 40.0;
        for p in Page::ALL {
            if item(ui, y, p.icon(), p.title(), self.page == p) {
                self.go(p);
            }
            y += 40.0;
        }
        if item(ui, r.bottom() - 42.0, icons::SETTINGS, "Settings", self.page == Page::Settings) {
            self.go(Page::Settings);
        }
    }
}

const TEXT_TITLE: Color32 = Color32::from_rgb(0xe8, 0xe8, 0xe8);

fn logo(p: &Painter, r: Rect) {
    p.rect_filled(r, 2.0, Color32::from_rgb(0xd8, 0xee, 0xf5));
    let x = |t: f32| r.left() + r.width() * t;
    let y = |t: f32| r.top() + r.height() * t;
    let pts = vec![pos2(x(0.1), y(0.7)), pos2(x(0.3), y(0.7)), pos2(x(0.45), y(0.25)), pos2(x(0.6), y(0.85)), pos2(x(0.72), y(0.55)), pos2(x(0.9), y(0.55))];
    p.add(Shape::line(pts, Stroke::new(1.5, Color32::from_rgb(0x1f, 0x86, 0xa8))));
}

/// Signals exactly the process we listed, even if its PID was reused meanwhile.
fn signal(pid: i32, start: u64, sig: i32) -> Result<(), i32> {
    let err = || std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    unsafe {
        let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32;
        if fd < 0 {
            return Err(err());
        }
        let stat = std::fs::read(format!("/proc/{pid}/stat")).unwrap_or_default();
        let same = stat.iter().rposition(|c| *c == b')').and_then(|i| std::str::from_utf8(&stat[i + 2..]).ok()?.split(' ').nth(19)?.parse::<u64>().ok()) == Some(start);
        let r = if !same {
            Err(libc::ESRCH)
        } else if libc::syscall(libc::SYS_pidfd_send_signal, fd, sig, std::ptr::null::<u8>(), 0) < 0 {
            Err(err())
        } else {
            Ok(())
        };
        libc::close(fd);
        r
    }
}

pub fn open(what: &str) {
    let what = what.to_string();
    std::thread::spawn(move || {
        let _ = Command::new("xdg-open").arg(what).stdout(Stdio::null()).stderr(Stdio::null()).status();
    });
}

impl eframe::App for App {
    fn clear_color(&self, _: &Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        let r = ui.max_rect();
        let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false));
        let cr = if max { 0 } else { 8 };
        ui.painter().rect(r, cr, ui::SIDE, if max { Stroke::NONE } else { Stroke::new(1.0, Color32::from_gray(0x3a)) }, StrokeKind::Inside);
        if matches!(self.dialog, Dialog::None) {
            let (run, find, esc) = ctx.input_mut(|i| (i.consume_key(Modifiers::CTRL, Key::N), i.consume_key(Modifiers::CTRL, Key::F), i.key_pressed(Key::Escape)));
            if run {
                self.dialog = Dialog::Run { cmd: String::new(), admin: false };
            }
            if find {
                ctx.memory_mut(|m| m.request_focus(Id::unique("search")));
            }
            if esc && !self.search.is_empty() {
                self.search.clear();
            }
        }
        let nav_w = if self.cfg.nav_open && r.width() > 820.0 { 220.0 } else { 48.0 };
        let title = Rect::from_min_size(r.min, vec2(r.width(), 46.0));
        self.title_bar(ui, title, nav_w);
        self.nav(ui, Rect::from_min_max(pos2(r.left(), title.bottom()), pos2(r.left() + nav_w, r.bottom())));
        let body = Rect::from_min_max(pos2(r.left() + nav_w, title.bottom()), r.max - Vec2::splat(if max { 0.0 } else { 1.0 }));
        ui.painter().rect_filled(body, CornerRadius { nw: 8, se: cr, ..Default::default() }, ui::CONTENT);
        let head = Rect::from_min_size(body.min, vec2(body.width(), 46.0));
        ui.painter().rect_filled(head, CornerRadius { nw: 8, ..Default::default() }, ui::HEADER);
        ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0, ui::LINE));
        ui.painter().text(pos2(head.left() + 16.0, head.center().y), Align2::LEFT_CENTER, self.page.title(), ui::semi(14.0), ui::TEXT);
        ui.scope_builder(UiBuilder::new().id_salt("head").max_rect(head.shrink2(vec2(8.0, 7.0))).layout(Layout::right_to_left(Align::Center)), |ui| self.header(ui));
        let inner = Rect::from_min_max(pos2(body.left(), head.bottom() + 1.0), body.max - vec2(2.0, 4.0));
        ui.scope_builder(UiBuilder::new().id_salt(("page", self.page)).max_rect(inner), |ui| {
            ui.set_clip_rect(inner.intersect(ui.clip_rect()));
            self.body(ui)
        });
        self.dialogs(&ctx);
        if !max {
            edges(ui, r);
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.shared.ctl.lock().unwrap().quit = true;
        self.shared.cv.notify_all();
        if let Some(t) = self.sampler.take() {
            let _ = t.join(); // saves App history
        }
    }
}

/// Borderless windows have to offer their own resize edges.
fn edges(ui: &mut Ui, r: Rect) {
    use viewport::ResizeDirection::*;
    let Some(p) = ui.input(|i| i.pointer.hover_pos()) else { return };
    let m = 5.0;
    let (l, t, rr, b) = (p.x < r.left() + m, p.y < r.top() + m, p.x > r.right() - m, p.y > r.bottom() - m);
    let (d, c) = match (l, t, rr, b) {
        (true, true, ..) => (NorthWest, CursorIcon::ResizeNorthWest),
        (_, true, true, _) => (NorthEast, CursorIcon::ResizeNorthEast),
        (true, _, _, true) => (SouthWest, CursorIcon::ResizeSouthWest),
        (_, _, true, true) => (SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (West, CursorIcon::ResizeWest),
        (_, true, ..) => (North, CursorIcon::ResizeNorth),
        (_, _, true, _) => (East, CursorIcon::ResizeEast),
        (_, _, _, true) => (South, CursorIcon::ResizeSouth),
        _ => return,
    };
    ui.set_cursor_icon(c);
    if ui.input(|i| i.pointer.primary_pressed()) {
        ui.send_viewport_cmd(ViewportCommand::BeginResize(d));
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let arg = |n: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1));
    if args.iter().any(|a| a == "--bench") {
        return bench();
    }
    let cfg = Cfg::load();
    let page = arg("--page").and_then(|p| Page::parse(p)).unwrap_or(cfg.start);
    let sel = arg("--device").and_then(|p| p.parse().ok()).unwrap_or(0);
    let vp = ViewportBuilder::default().with_title("Task Manager").with_app_id("taskmgr").with_inner_size([1000.0, 640.0]).with_min_inner_size([680.0, 420.0]).with_decorations(false).with_transparent(true);
    let opt = eframe::NativeOptions { viewport: vp, ..Default::default() };
    eframe::run_native("taskmgr", opt, Box::new(move |cc| Ok(Box::new(App::new(cc, cfg, page, sel)))))
}

/// Cost of one sampling pass, without a window
fn bench() -> eframe::Result {
    let (mut s, shared) = sys::Sampler::new(Arc::new(AppIndex::load()), 1000, true);
    for (label, want) in [("process pages", true), ("performance page", false)] {
        s.sample(want);
        let mut t = vec![];
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let i = std::time::Instant::now();
            s.sample(want);
            t.push(i.elapsed().as_secs_f64() * 1e3);
        }
        t.sort_by(f64::total_cmp);
        println!("{label}: median {:.2} ms, max {:.2} ms", t[4], t[7]);
    }
    let sn = shared.snap.lock().unwrap().clone();
    let sum = |f: fn(&sys::Proc) -> f64| sn.procs.iter().map(f).sum::<f64>();
    println!("procs {} threads {} cpu {:.1}% (sum of processes {:.1}%) net {:.0} bps", sn.procs.len(), sn.perf.threads, sn.perf.util.last(), sum(|p| p.cpu as f64), sum(|p| p.net));
    Ok(())
}

