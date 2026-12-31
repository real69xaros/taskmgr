//! Small drawing toolkit: Windows 11 dark palette, graphs, tables, buttons.
use crate::icons;
use crate::sys::Hist;
use eframe::egui::*;
use std::sync::Arc;

pub const SIDE: Color32 = Color32::from_rgb(0x1a, 0x20, 0x2a);
pub const CONTENT: Color32 = Color32::from_rgb(0x19, 0x19, 0x19);
pub const HEADER: Color32 = Color32::from_rgb(0x20, 0x22, 0x27);
pub const CARD: Color32 = Color32::from_rgb(0x2b, 0x2b, 0x2b);
pub const HOVER: Color32 = Color32::from_rgb(0x24, 0x24, 0x24);
pub const LINE: Color32 = Color32::from_rgb(0x30, 0x30, 0x30);
pub const TEXT: Color32 = Color32::from_rgb(0xf5, 0xf5, 0xf5);
pub const DIM: Color32 = Color32::from_rgb(0xa8, 0xa8, 0xa8);
pub const ACCENT: Color32 = Color32::from_rgb(0x4c, 0xc2, 0xff);
pub const C_CPU: Color32 = Color32::from_rgb(0x2e, 0x9f, 0xbc);
pub const C_MEM: Color32 = Color32::from_rgb(0x6b, 0x7f, 0xd6);
pub const C_DISK: Color32 = Color32::from_rgb(0x3f, 0x9a, 0x8c);
pub const C_NET: Color32 = Color32::from_rgb(0xd0, 0x82, 0xb4);
pub const C_GPU: Color32 = Color32::from_rgb(0x9a, 0x84, 0xc8);

pub fn f(s: f32) -> FontId {
    FontId::proportional(s)
}
pub fn semi(s: f32) -> FontId {
    FontId::new(s, FontFamily::Name("semi".into()))
}
pub fn icon(s: f32) -> FontId {
    FontId::new(s, FontFamily::Name("icons".into()))
}

/// Fonts come from the system: Segoe UI if present, else Selawik (metric compatible), else the default sans.
pub fn setup(ctx: &Context) {
    let find = |weight: &str| {
        ["Segoe UI", "Selawik", "sans-serif"].iter().find_map(|fam| {
            let q = format!("{fam}:{weight}");
            let o = std::process::Command::new("fc-match").args(["-f", "%{file}|%{family}|%{index}", &q]).output().ok()?;
            let t = String::from_utf8_lossy(&o.stdout).to_string();
            let mut i = t.split('|');
            let (file, family, index) = (i.next()?, i.next()?, i.next()?);
            (*fam == "sans-serif" || family.contains(fam)).then(|| std::fs::read(file).ok().map(|b| (b, index.parse::<u32>().unwrap_or(0) & 0xffff))).flatten()
        })
    };
    let mut fd = FontDefinitions::empty();
    let mut add = |n: &str, d: Option<(Vec<u8>, u32)>| {
        let Some((b, index)) = d else { return false };
        let mut x = FontData::from_owned(b);
        x.index = index;
        fd.font_data.insert(n.into(), Arc::new(x));
        true
    };
    let mut reg: Vec<String> = vec![];
    let mut sb: Vec<String> = vec![];
    if add("regular", find("regular")) {
        reg.push("regular".into());
    }
    if add("semibold", find("semibold")) {
        sb.push("semibold".into());
    }
    // Greek, Cyrillic... that the main font may lack
    let wide = std::process::Command::new("fc-match").args(["-f", "%{file}", "Noto Sans:lang=el"]).output().ok().and_then(|o| std::fs::read(String::from_utf8_lossy(&o.stdout).to_string()).ok()).map(|b| (b, 0));
    if add("fallback", wide) {
        reg.push("fallback".into());
        sb.push("fallback".into());
    }
    fd.font_data.insert("icons".into(), Arc::new(FontData::from_static(include_bytes!("../assets/icons.ttf"))));
    if reg.is_empty() {
        reg.push("icons".into());
    }
    if sb.is_empty() {
        sb = reg.clone();
    }
    fd.families.insert(FontFamily::Proportional, reg.clone());
    fd.families.insert(FontFamily::Monospace, reg);
    fd.families.insert(FontFamily::Name("semi".into()), sb);
    fd.families.insert(FontFamily::Name("icons".into()), vec!["icons".into()]);
    ctx.set_fonts(fd);

    ctx.set_theme(Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.animation_time = 0.0; // nothing animates, so nothing repaints between samples
        s.interaction.selectable_labels = false;
        for id in s.text_styles.values_mut() {
            *id = f(13.0);
        }
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.item_spacing = vec2(8.0, 4.0);
        s.spacing.menu_margin = Margin::same(4);
        let v = &mut s.visuals;
        v.override_text_color = Some(TEXT);
        v.panel_fill = CONTENT;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, Color32::from_gray(0x40));
        v.window_corner_radius = 8.into();
        v.menu_corner_radius = 8.into();
        v.extreme_bg_color = Color32::from_gray(0x1e);
        v.selection.bg_fill = Color32::from_rgb(0, 0x5f, 0xb8);
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = 4.into();
            w.expansion = 0.0;
            w.weak_bg_fill = Color32::from_gray(0x37);
            w.bg_fill = Color32::from_gray(0x37);
            w.bg_stroke = Stroke::NONE;
        }
        v.widgets.hovered.weak_bg_fill = Color32::from_gray(0x40);
    });
}

/// Single line, cut with an ellipsis at `w`
pub fn text(p: &Painter, pos: Pos2, anchor: Align2, s: &str, font: FontId, color: Color32, w: f32) -> Rect {
    let mut job = epaint::text::LayoutJob::simple_singleline(s.to_string(), font, color);
    job.wrap = epaint::text::TextWrapping::truncate_at_width(w.max(1.0));
    let g = p.layout_job(job);
    let r = anchor.anchor_size(pos, g.size());
    p.galley(r.min, g, color);
    r
}

pub fn ghost(ui: &mut Ui, ic: &str, label: &str, enabled: bool) -> Response {
    let g = ui.painter().layout_no_wrap(label.into(), f(13.0), TEXT);
    let w = if label.is_empty() { 36.0 } else { g.size().x + 46.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 32.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(r, 4.0, Color32::from_white_alpha(14));
    }
    let c = if enabled { TEXT } else { Color32::from_gray(0x6a) };
    let x = if label.is_empty() { r.center().x } else { r.left() + 19.0 };
    ui.painter().text(pos2(x, r.center().y), Align2::CENTER_CENTER, ic, icon(16.0), c);
    ui.painter().galley_with_override_text_color(pos2(r.left() + 34.0, r.center().y - g.size().y / 2.0), g, c);
    resp
}

/// Filled history graph with the Task Manager grid. `dashed` draws a second line on the same scale.
pub fn graph(p: &Painter, r: Rect, h: &Hist, max: f32, c: Color32, grid: bool, second: Option<&Hist>) {
    let p = p.with_clip_rect(r.expand(1.0).intersect(p.clip_rect()));
    p.rect_filled(r, 0.0, CONTENT);
    if grid {
        let g = Stroke::new(1.0, Color32::from_rgb(0x26, 0x29, 0x2b));
        let (nx, ny) = if r.height() < 110.0 { (6, 4) } else { (20, 10) };
        for i in 1..nx {
            p.vline(r.left() + r.width() * i as f32 / nx as f32, r.y_range(), g);
        }
        for i in 1..ny {
            p.hline(r.x_range(), r.top() + r.height() * i as f32 / ny as f32, g);
        }
    }
    let pt = |h: &Hist| -> Vec<Pos2> {
        let n = (h.0.len() - 1) as f32;
        h.0.iter().enumerate().map(|(i, v)| pos2(r.left() + r.width() * i as f32 / n, r.bottom() - r.height() * (v / max.max(1e-6)).clamp(0.0, 1.0))).collect()
    };
    let pts = pt(h);
    let fill = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), if grid { 205 } else { 170 });
    let mut m = Mesh::default();
    for q in &pts {
        let i = m.vertices.len() as u32;
        m.colored_vertex(*q, fill);
        m.colored_vertex(pos2(q.x, r.bottom()), fill);
        if i > 0 {
            m.add_triangle(i - 2, i - 1, i);
            m.add_triangle(i - 1, i, i + 1);
        }
    }
    p.add(m);
    p.add(Shape::line(pts, Stroke::new(1.2, c)));
    if let Some(s) = second {
        p.extend(Shape::dashed_line(&pt(s), Stroke::new(1.2, c.gamma_multiply(1.2)), 4.0, 3.0));
    }
    p.rect_stroke(r, 0.0, Stroke::new(1.0, c.gamma_multiply(if grid { 0.7 } else { 0.55 })), StrokeKind::Inside);
}

pub struct Col {
    pub title: &'static str,
    pub w: f32,
    pub right: bool,
    /// Big total above the title (Processes page)
    pub total: Option<String>,
}
pub fn col(title: &'static str, w: f32, right: bool) -> Col {
    Col { title, w, right, total: None }
}

/// Paints the header and only the visible rows. `cols[0]` takes the free width.
pub fn table(ui: &mut Ui, id: &str, cols: &[Col], sort: &mut (usize, bool), n: usize, row_h: f32, scroll_to: Option<usize>, mut row: impl FnMut(&mut Ui, usize, Rect, &[Rect])) {
    let full = ui.available_rect_before_wrap();
    let fixed: f32 = cols.iter().skip(1).map(|c| c.w).sum();
    let first = (full.width() - fixed - 12.0).max(160.0);
    let spans = |y: Rangef| -> Vec<Rect> {
        let mut x = full.left();
        cols.iter()
            .enumerate()
            .map(|(i, c)| {
                let w = if i == 0 { first } else { c.w };
                let r = Rect::from_x_y_ranges(x..=x + w, y);
                x += w;
                r
            })
            .collect()
    };
    let tall = cols.iter().any(|c| c.total.is_some());
    let hh = if tall { 58.0 } else { 32.0 };
    let head = Rect::from_min_size(full.min, vec2(full.width(), hh));
    for (i, r) in spans(head.y_range()).into_iter().enumerate() {
        let resp = ui.interact(r, ui.scope_id().with((id, "h", i)), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(r, 0.0, HOVER);
        }
        let c = &cols[i];
        let (x, a) = if c.right { (r.right() - 8.0, Align2::RIGHT_CENTER) } else { (r.left() + if i == 0 { 16.0 } else { 8.0 }, Align2::LEFT_CENTER) };
        if let Some(t) = &c.total {
            text(p, pos2(x, r.top() + 22.0), a, t, f(17.0), TEXT, r.width());
        }
        text(p, pos2(x, r.bottom() - 15.0), a, c.title, f(12.0), if tall { TEXT } else { DIM }, r.width() - 12.0);
        if sort.0 == i {
            p.text(pos2(r.center().x, r.top() + 5.0), Align2::CENTER_CENTER, if sort.1 { icons::DOWN } else { icons::UP }, icon(9.0), DIM);
        }
        p.vline(r.right(), r.y_range(), Stroke::new(1.0, LINE));
        if resp.clicked() {
            *sort = if sort.0 == i { (i, !sort.1) } else { (i, c.right) };
        }
    }
    ui.painter().hline(full.x_range(), head.bottom(), Stroke::new(1.0, LINE));
    let body = Rect::from_min_max(pos2(full.left(), head.bottom() + 1.0), full.max);
    ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut sa = ScrollArea::vertical().id_salt(id).auto_shrink(false).animated(false);
        if let Some(i) = scroll_to {
            sa = sa.vertical_scroll_offset((i as f32 * row_h - body.height() / 2.0).max(0.0));
        }
        sa.show_rows(ui, row_h, n, |ui, range| {
            for i in range {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::hover());
                row(ui, i, r, &spans(r.y_range()));
            }
        });
    });
}

/// Heat-map colour of a resource cell; t in 0..1
pub fn heat(t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0).powf(0.6);
    let l = |a: f32, b: f32| (a + (b - a) * t) as u8;
    Color32::from_rgb(l(26.0, 16.0), l(35.0, 96.0), l(50.0, 178.0))
}

pub fn bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e3 * 1073741824.0 {
        format!("{:.1} TB", b / 1099511627776.0)
    } else if b >= 1073741824.0 {
        format!("{:.1} GB", b / 1073741824.0)
    } else if b >= 1048576.0 {
        format!("{:.0} MB", b / 1048576.0)
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}
pub fn rate(b: f64) -> String {
    if b >= 1073741824.0 {
        format!("{:.1} GB/s", b / 1073741824.0)
    } else if b >= 1048576.0 {
        format!("{:.1} MB/s", b / 1048576.0)
    } else {
        format!("{:.0} KB/s", b / 1024.0)
    }
}
pub fn bits(b: f64) -> String {
    if b >= 1e9 {
        format!("{:.1} Gbps", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} Mbps", b / 1e6)
    } else {
        format!("{:.0} Kbps", b / 1e3)
    }
}
/// Next "round" graph maximum
pub fn nice(v: f32, min: f32) -> f32 {
    let mut m = min;
    let steps = [2.0, 2.5, 2.0];
    let mut i = 0;
    while m < v {
        m *= steps[i % 3];
        i += 1;
    }
    m
}
pub fn hms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats() {
        assert_eq!(bytes(1536), "2 KB");
        assert_eq!(bytes(15 * 1073741824 + 536870912), "15.5 GB");
        assert_eq!(bits(1_250_000.0), "1.2 Mbps");
        assert_eq!(nice(150e3, 100e3), 200e3);
        assert_eq!(nice(600e3, 100e3), 1000e3);
        assert_eq!(hms(3_723_000), "1:02:03");
    }
}
