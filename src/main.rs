#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod catalog;
mod export;
mod job;
#[cfg(test)]
mod tests;

use anyhow::Result;
use catalog::{Analysis, FORMATS, Groups, Match, Photo, Pick};
use export::Output;
use job::{Job, Log, Progress};
use pulse_ui::{self as p, Shell, eframe, egui::*};
use std::{collections::VecDeque, path::PathBuf, sync::Arc};

fn main() {
    p::run("Photos", |_, shell| Photos::new(shell));
}

enum Completed {
    Analysis(Analysis),
    Export(Log),
    Saved(PathBuf),
    Restored(Vec<(usize, Pick)>, Log),
}

#[derive(Clone, Copy, PartialEq)]
enum Confirm {
    Close,
    Clear,
    Reset,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Stacks,
    Exact,
    Soft,
    Pending,
    Keep,
    Pass,
}

impl Filter {
    const ALL: [Self; 7] = [
        Self::All,
        Self::Stacks,
        Self::Exact,
        Self::Soft,
        Self::Pending,
        Self::Keep,
        Self::Pass,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::All => "All photos",
            Self::Stacks => "In stacks",
            Self::Exact => "Exact duplicates",
            Self::Soft => "Possibly blurry",
            Self::Pending => "Unmarked",
            Self::Keep => "Keepers",
            Self::Pass => "Passed",
        }
    }
}

type Detail = std::result::Result<TextureHandle, String>;

#[derive(Default)]
struct Gallery {
    photos: Vec<Arc<Photo>>,
    groups: Groups,
    mode: Match,
    picks: Vec<Pick>,
    undo: VecDeque<Vec<(usize, Pick)>>,
    current: usize,
    pinned: Option<usize>,
    dirty: bool,
    thumbs: VecDeque<(usize, TextureHandle)>,
    details: VecDeque<(usize, Detail)>,
    loading: Option<(usize, Job<image::RgbImage>)>,
}

impl Gallery {
    fn change(&mut self, changes: impl IntoIterator<Item = (usize, Pick)>) {
        let mut previous = Vec::new();
        for (id, pick) in changes {
            if self.picks[id] != pick {
                previous.push((id, std::mem::replace(&mut self.picks[id], pick)));
            }
        }
        if !previous.is_empty() {
            self.dirty = true;
            if self.undo.len() == 128 {
                self.undo.pop_front();
            }
            self.undo.push_back(previous);
        }
    }

    fn undo(&mut self) {
        if let Some(previous) = self.undo.pop_back() {
            self.current = previous[0].0;
            for (i, pick) in previous.into_iter().rev() {
                self.picks[i] = pick;
            }
            self.dirty = true;
        }
    }

    fn texture(ctx: &Context, img: &image::RgbImage) -> TextureHandle {
        ctx.load_texture(
            "photo",
            ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw()),
            TextureOptions::LINEAR,
        )
    }

    fn thumb(&mut self, ctx: &Context, id: usize) -> TextureHandle {
        if let Some((_, texture)) = self.thumbs.iter().find(|(key, _)| *key == id) {
            return texture.clone();
        }
        let texture = Self::texture(ctx, &self.photos[id].thumb);
        if self.thumbs.len() == 96 {
            self.thumbs.pop_front();
        }
        self.thumbs.push_back((id, texture.clone()));
        texture
    }

    fn detail(&mut self, ctx: &Context, id: usize) -> (TextureHandle, Option<String>) {
        if let Some((_, data)) = self.details.iter().find(|(i, _)| *i == id) {
            match data {
                Ok(t) => return (t.clone(), None),
                Err(e) => {
                    let msg = e.clone();
                    return (self.thumb(ctx, id), Some(msg));
                }
            }
        }
        if self.loading.is_none() {
            let photo = self.photos[id].clone();
            match Job::start(ctx, move |_| photo.preview()) {
                Ok(job) => self.loading = Some((id, job)),
                Err(e) => return (self.thumb(ctx, id), Some(e.to_string())),
            }
        }
        (self.thumb(ctx, id), Some("Loading detail…".into()))
    }

    fn visible(&self, filter: Filter, query: &str, sort: usize) -> Vec<usize> {
        let mut search = p::TextFilter::new(query.trim());
        let mut ids: Vec<_> = self
            .groups
            .order
            .iter()
            .copied()
            .filter(|&id| {
                let photo = &self.photos[id];
                let show = match filter {
                    Filter::All => true,
                    Filter::Stacks => self.groups.stacks[self.groups.locations[id].0].len() > 1,
                    Filter::Exact => self.groups.exact[id] > 1,
                    Filter::Soft => photo.quality.soft(),
                    Filter::Pending => self.picks[id] == Pick::Unmarked,
                    Filter::Keep => self.picks[id] == Pick::Keep,
                    Filter::Pass => self.picks[id] == Pick::Pass,
                };
                show && search.matches(&photo.path.to_string_lossy())
            })
            .collect();
        match sort {
            1 => ids.sort_by_key(|&i| std::cmp::Reverse(self.photos[i].quality.score)),
            2 => ids.sort_by(|&i, &j| {
                self.photos[i]
                    .quality
                    .focus
                    .total_cmp(&self.photos[j].quality.focus)
            }),
            3 => ids.sort_by_cached_key(|&i| self.photos[i].name.to_lowercase()),
            _ => {}
        }
        ids
    }

    fn pair(&self) -> Option<usize> {
        let stack = self.groups.locations[self.current].0;
        self.pinned.filter(|p| *p != self.current).or_else(|| {
            self.groups.stacks[stack]
                .iter()
                .copied()
                .find(|p| *p != self.current)
        })
    }
}

struct Photos {
    shell: Shell,
    gallery: Gallery,
    job: Option<Job<Completed>>,
    log: Log,
    page: usize,
    filter: Filter,
    query: String,
    sort: usize,
    recursive: bool,
    auto_advance: bool,
    singles: bool,
    columns: usize,
    zoom: f32,
    offset: Vec2,
    scroll_to: bool,
    confirm: Option<Confirm>,
    quit: bool,
}

impl Photos {
    fn new(shell: Shell) -> Self {
        Self {
            shell,
            gallery: Gallery::default(),
            job: None,
            log: Log::default(),
            page: 0,
            filter: Filter::All,
            query: String::new(),
            sort: 0,
            recursive: true,
            auto_advance: true,
            singles: false,
            columns: 4,
            zoom: 1.,
            offset: Vec2::ZERO,
            scroll_to: false,
            confirm: None,
            quit: false,
        }
    }

    fn start(
        &mut self,
        ctx: &Context,
        work: impl FnOnce(&Progress) -> Result<Completed> + Send + 'static,
    ) {
        if self.job.is_some() {
            self.shell
                .notice("Wait for the current task or cancel it first.");
            return;
        }
        match Job::start(ctx, work) {
            Ok(job) => self.job = Some(job),
            Err(e) => self.shell.notice(format!("Cannot start task: {e}")),
        }
    }

    fn add(&mut self, ctx: &Context, paths: Vec<PathBuf>, mode: Match) {
        let photos = self.gallery.photos.clone();
        let recursive = self.recursive;
        self.start(ctx, move |p| {
            Ok(Completed::Analysis(catalog::analyze(
                photos, paths, recursive, mode, p,
            )))
        });
    }

    fn browse(&mut self, ctx: &Context, folder: bool) {
        let paths = if folder {
            rfd::FileDialog::new().pick_folder().map(|p| vec![p])
        } else {
            rfd::FileDialog::new()
                .add_filter("Photos", FORMATS)
                .pick_files()
        };
        if let Some(paths) = paths {
            self.add(ctx, paths, self.gallery.mode);
        }
    }

    fn poll(&mut self, ctx: &Context) {
        if let Some((id, job)) = &mut self.gallery.loading
            && let Some(done) = job.poll()
        {
            let data = done
                .map(|image| Gallery::texture(ctx, &image))
                .map_err(|e| format!("{e:#}"));
            if self.gallery.details.len() == 4 {
                self.gallery.details.pop_front();
            }
            self.gallery.details.push_back((*id, data));
            self.gallery.loading = None;
        }
        if let Some(job) = &mut self.job
            && let Some(result) = job.poll()
        {
            let stopped = job.cancelled();
            self.job = None;
            let g = &mut self.gallery;
            self.log = match result {
                Ok(Completed::Analysis(a)) => {
                    if a.photos.len() > g.photos.len() {
                        self.page = 0;
                        self.query.clear();
                        self.filter = Filter::All;
                    }
                    g.photos = a.photos;
                    g.groups = a.groups;
                    g.mode = a.mode;
                    g.picks.resize(g.photos.len(), Pick::Unmarked);
                    a.log
                }
                Ok(Completed::Saved(path)) => {
                    g.dirty = false;
                    Log {
                        summary: format!("Review saved to {}", path.display()),
                        ..Log::default()
                    }
                }
                Ok(Completed::Restored(changes, log)) => {
                    g.change(changes);
                    log
                }
                Ok(Completed::Export(log)) => log,
                Err(e) => Log {
                    summary: "Task failed".into(),
                    failed: 1,
                    issues: vec![format!("{e:#}")],
                },
            };
            if stopped {
                self.log.summary.insert_str(0, "Stopped  •  ");
            }
            let issues = if self.log.failed > 0 {
                format!("  •  {} issues — see Activity", self.log.failed)
            } else {
                String::new()
            };
            self.shell.notice(format!("{}{issues}", self.log.summary));
        }
    }

    fn move_by(&mut self, delta: isize, stack: bool) {
        let g = &mut self.gallery;
        if g.photos.is_empty() {
            return;
        }
        let index = if stack {
            let i = g.groups.locations[g.current]
                .0
                .saturating_add_signed(delta)
                .min(g.groups.stacks.len() - 1);
            g.groups.stacks[i][0]
        } else {
            let i = g
                .groups
                .order
                .iter()
                .position(|&id| id == g.current)
                .unwrap_or(0);
            g.groups.order[i.saturating_add_signed(delta).min(g.photos.len() - 1)]
        };
        g.current = index;
        self.scroll_to = true;
    }

    fn decide(&mut self, pick: Pick) {
        if self.job.is_some() || self.gallery.photos.is_empty() {
            return;
        }
        self.gallery.change([(self.gallery.current, pick)]);
        if self.auto_advance && pick != Pick::Unmarked {
            self.move_by(1, false);
        }
    }

    fn keys(&mut self, ctx: &Context) {
        let key = |m, k| ctx.input_mut(|i| i.consume_key(m, k));
        if self.job.is_none() {
            if key(Modifiers::CTRL | Modifiers::SHIFT, Key::O) {
                self.browse(ctx, true);
            } else if key(Modifiers::CTRL, Key::O) {
                self.browse(ctx, false);
            }
        }
        if self.page == 0 && ctx.wants_keyboard_input() {
            return;
        }
        if self.job.is_none() && key(Modifiers::CTRL, Key::Z) {
            self.gallery.undo();
            self.scroll_to = true;
        }
        if self.page != 1 || self.gallery.photos.is_empty() {
            return;
        }
        for (k, delta, stack) in [
            (Key::ArrowLeft, -1, false),
            (Key::ArrowRight, 1, false),
            (Key::ArrowUp, -1, true),
            (Key::ArrowDown, 1, true),
        ] {
            if key(Modifiers::NONE, k) {
                self.move_by(delta, stack);
            }
        }
        for (k, pick) in [
            (Key::K, Pick::Keep),
            (Key::X, Pick::Pass),
            (Key::U, Pick::Unmarked),
        ] {
            if key(Modifiers::NONE, k) {
                self.decide(pick);
            }
        }
        if key(Modifiers::NONE, Key::P) {
            self.toggle_pin();
        }
        if key(Modifiers::NONE, Key::Z) {
            self.zoom = if self.zoom > 1. { 1. } else { 3. };
            self.offset = Vec2::ZERO;
        }
    }

    fn toggle_pin(&mut self) {
        let g = &mut self.gallery;
        if g.pinned.is_some() {
            g.pinned = None;
        } else {
            g.pinned = Some(g.current);
            if let Some(other) = g.pair() {
                g.current = other;
            } else {
                self.move_by(1, false);
            }
        }
    }

    fn status(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.horizontal(|ui| {
            if let Some(job) = &self.job {
                ui.spinner();
                if job.cancelled() {
                    ui.label(p::small(t, "Stopping after this file…"));
                    return;
                }
                if ui.small_button("Cancel").clicked() {
                    job.cancel();
                }
                ui.add(Label::new(p::small(t, &job.status)).truncate());
                return;
            }
            if self.log.failed > 0
                && ui
                    .small_button(
                        RichText::new(format!("{} issues", self.log.failed)).color(t.warning),
                    )
                    .clicked()
            {
                self.page = 3;
            }
            let g = &self.gallery;
            if g.photos.is_empty() {
                ui.label(p::small(t, "On this device  /  Originals remain untouched"));
                return;
            }
            let count = |pick| g.picks.iter().filter(|&&p| p == pick).count();
            let pending = count(Pick::Unmarked);
            ui.label(p::small(
                t,
                format!(
                    "{} photos   /   {} stacks   /   {} kept   /   {pending} unmarked",
                    g.photos.len(),
                    g.groups.stacks.len(),
                    count(Pick::Keep)
                ),
            ));
            p::meter(ui, t, 1. - pending as f32 / g.photos.len() as f32, t.accent);
        });
    }

    fn import_buttons(&mut self, ui: &mut Ui) {
        ui.add_enabled_ui(self.job.is_none(), |ui| {
            if p::primary(ui, self.shell.t, "Add photos")
                .on_hover_text("Ctrl+O")
                .clicked()
            {
                self.browse(ui.ctx(), false);
            }
            if ui
                .button("Add folder")
                .on_hover_text("Ctrl+Shift+O")
                .clicked()
            {
                self.browse(ui.ctx(), true);
            }
            ui.checkbox(&mut self.recursive, "Subfolders");
        });
    }

    fn empty(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        p::header(ui, "Light table", |ui| self.import_buttons(ui));
        self.status(ui);
        ScrollArea::vertical().show(ui,|ui| {
            p::empty(ui,t,"\u{eb9f}","Drop photos or a folder here","Compare bursts, identify exact copies and flag soft shots. Add up to 2,000 images at a time.");
            p::card_row(ui, t, 3, |cols| {
                for (i,(title,desc)) in [
                    ("Find matches","JPEG, PNG, TIFF, WebP, GIF and BMP. Adjust matching from identical bytes to broad similarity."),
                    ("Inspect detail","Rank by focus, exposure, contrast and resolution. Pin a reference and zoom both shots together."),
                    ("Keep your picks","K keeps, X passes, U clears. Save a review file, copy originals or print a JPEG contact sheet.")
                ].into_iter().enumerate() {
                    cols[i].scope(|ui| {
                        ui.label(RichText::new(format!("0{}",i+1)).font(p::bold(17.)).color(t.accent));
                        ui.label(p::section(title));
                        ui.label(p::small(t,desc));
                    });
                }
            });
            if self.log.failed > 0 && ui.button("See import issues").clicked() { self.page=3; }
        });
    }

    fn table(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        p::header(ui, "Light table", |ui| {
            self.import_buttons(ui);
            if ui
                .add_enabled(self.job.is_none(), Button::new("New"))
                .on_hover_text("Clear this table")
                .clicked()
            {
                self.confirm = Some(Confirm::Clear);
            }
        });
        self.status(ui);
        ui.horizontal_wrapped(|ui| {
            p::search(
                ui,
                &mut self.query,
                "Filter path",
                (ui.available_width() - 545.).max(110.),
            );
            ComboBox::from_id_salt("show")
                .width(134.)
                .selected_text(self.filter.label())
                .show_ui(ui, |ui| {
                    for f in Filter::ALL {
                        ui.selectable_value(&mut self.filter, f, f.label());
                    }
                });
            let sorts = ["By stack", "Top scores", "Soft first", "File name"];
            ComboBox::from_id_salt("sort")
                .width(100.)
                .selected_text(sorts[self.sort])
                .show_ui(ui, |ui| {
                    for (i, s) in sorts.iter().enumerate() {
                        ui.selectable_value(&mut self.sort, i, *s);
                    }
                });
            ui.add_enabled_ui(self.job.is_none(), |ui| {
                let mut mode = self.gallery.mode;
                ComboBox::from_id_salt("match")
                    .width(120.)
                    .selected_text(mode.name())
                    .show_ui(ui, |ui| {
                        for m in Match::ALL {
                            ui.selectable_value(&mut mode, m, m.name());
                        }
                    })
                    .response
                    .on_hover_text("Similarity threshold • exact copies always stay together");
                if mode != self.gallery.mode {
                    self.add(ui.ctx(), Vec::new(), mode);
                }
            });
            if ui.button("Compare").clicked() {
                self.page = 1;
                self.scroll_to = true;
            }
        });
        let visible = self.gallery.visible(self.filter, &self.query, self.sort);
        if visible.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e721}",
                "No matches",
                "Try a different filter or search term.",
            );
            if ui.button("Show all").clicked() {
                self.filter = Filter::All;
                self.query.clear();
            }
            return;
        }
        let cols = ((ui.available_width() - 10.) / 180.).floor().clamp(2., 10.) as usize;
        let card_h = if ui.available_height() < 400. {
            172.
        } else {
            203.
        };
        let g = &mut self.gallery;
        ScrollArea::vertical().id_salt(("light",self.filter as usize,self.sort)).show_rows(ui,card_h,visible.len().div_ceil(cols),|ui,rows| {
            let card_w = (ui.available_width() - ui.spacing().item_spacing.x*(cols-1) as f32) / cols as f32;
            for r in rows {
                ui.horizontal(|ui| {
                    for &id in visible.chunks(cols).nth(r).unwrap_or_default() {
                        let texture = g.thumb(ui.ctx(),id);
                        let (rect,resp) = ui.allocate_exact_size(vec2(card_w,card_h),Sense::click());
                        let photo = &g.photos[id];
                        let (group,rank) = g.groups.locations[id];
                        let count = g.groups.stacks[group].len();
                        let pick = g.picks[id];
                        let stroke = if resp.has_focus() || id==g.current {t.accent} else {t.line};
                        let fill = if resp.hovered() || id==g.current {t.hover} else {t.panel};
                        ui.painter().rect(rect,p::CARD,fill,(1.,stroke),StrokeKind::Inside);
                        let image_rect = Rect::from_min_max(rect.min+vec2(6.,6.),rect.max-vec2(6.,56.));
                        draw_image(ui,image_rect,&texture,1.,Vec2::ZERO,t.surface);
                        let badge = if g.groups.exact[id]>1 { format!("{} exact",g.groups.exact[id]) }
                            else if count>1 { format!("{} / #{}",group+1,rank+1) }
                            else { "Solo".into() };
                        chip(ui,image_rect.min+vec2(5.,5.),&badge,t.surface,t.ink);
                        if pick!=Pick::Unmarked {
                            chip(ui,pos2(image_rect.left()+5.,image_rect.bottom()-25.),pick.label(),if pick==Pick::Keep {t.series[0]} else {t.warning},t.contrast);
                        }
                        let text_line = |y| Rect::from_min_size(pos2(rect.left()+10.,rect.bottom()-y),vec2(rect.width()-20.,21.));
                        p::text(ui,text_line(50.),&photo.name,p::bold(15.),t.ink,Align::Min);
                        let q = &photo.quality;
                        p::text(ui,text_line(27.),&format!("{} pts   •   {}   •   {}×{}",q.score,if q.soft() {"Soft?"} else {"Focus"},photo.width,photo.height),FontId::proportional(13.),if q.soft() {t.warning} else {t.sub},Align::Min);
                        resp.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel,true,id==g.current,&photo.name));
                        let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(format!("{}\nStack {} • Rank {} of {}\nClick to compare. Right-click to mark.",photo.path.display(),group+1,rank+1,count));
                        if resp.clicked() { g.current=id; self.page=1; self.scroll_to=true; }
                        resp.context_menu(|ui| {
                            for pick in [Pick::Keep,Pick::Pass,Pick::Unmarked] {
                                if ui.add_enabled(self.job.is_none(),Button::new(pick.label())).clicked() { g.change([(id,pick)]); ui.close(); }
                            }
                            if ui.button("Pin for comparison").clicked() { g.pinned=Some(id); ui.close(); }
                        });
                    }
                });
            }
        });
    }

    fn compare(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let groups = &self.gallery.groups;
        let id = self.gallery.current;
        let (group, rank) = groups.locations[id];
        let count = groups.stacks[group].len();
        let title = format!("Stack {} / {}", group + 1, groups.stacks.len());
        p::header(ui, &title, |ui| {
            if p::glyph_button(ui, "\u{e70e}", "Next stack (Down)").clicked() {
                self.move_by(1, true);
            }
            if p::glyph_button(ui, "\u{e70d}", "Previous stack (Up)").clicked() {
                self.move_by(-1, true);
            }
            if ui
                .button(if self.gallery.pinned.is_some() {
                    "Unpin"
                } else {
                    "Pin A"
                })
                .on_hover_text("Keep A as reference while browsing (P)")
                .clicked()
            {
                self.toggle_pin();
            }
            if ui.button("Fit").clicked() {
                self.zoom = 1.;
                self.offset = Vec2::ZERO;
            }
            ui.add(
                Slider::new(&mut self.zoom, 1.0..=8.0)
                    .suffix("×")
                    .fixed_decimals(1),
            )
            .on_hover_text("Linked zoom • drag a photo to pan");
        });
        self.status(ui);
        let a = self.gallery.current;
        let b = self.gallery.pair();
        let size = vec2(
            (ui.available_width() - if b.is_some() { 8. } else { 0. })
                / if b.is_some() { 2. } else { 1. },
            (ui.available_height() - 139.).max(130.),
        );
        ui.horizontal(|ui| {
            self.comparison_tile(ui, size, a, "A");
            if let Some(id) = b {
                self.comparison_tile(
                    ui,
                    size,
                    id,
                    if self.gallery.pinned == Some(id) {
                        "B • Pinned"
                    } else {
                        "B"
                    },
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            if p::glyph_button(ui, "\u{e76b}", "Previous photo (Left)").clicked() {
                self.move_by(-1, false);
            }
            if p::glyph_button(ui, "\u{e76c}", "Next photo (Right)").clicked() {
                self.move_by(1, false);
            }
            ui.add_enabled_ui(self.job.is_none(), |ui| {
                if p::primary(ui, t, "Keep  K").clicked() {
                    self.decide(Pick::Keep);
                }
                if ui.button("Pass  X").clicked() {
                    self.decide(Pick::Pass);
                }
                if ui.button("Clear  U").clicked() {
                    self.decide(Pick::Unmarked);
                }
                if ui
                    .add_enabled(!self.gallery.undo.is_empty(), Button::new("Undo"))
                    .clicked()
                {
                    self.gallery.undo();
                    self.scroll_to = true;
                }
            });
            ui.checkbox(&mut self.auto_advance, "Advance");
            ui.label(p::small(t, format!("Rank {} of {count}", rank + 1)));
        });
        let g = &mut self.gallery;
        let focus = g
            .groups
            .order
            .iter()
            .position(|&i| i == g.current)
            .unwrap_or_default();
        let mut strip = ScrollArea::horizontal()
            .id_salt("film")
            .auto_shrink([false, true]);
        if self.scroll_to {
            strip = strip.horizontal_scroll_offset(
                (focus as f32 * 94. - ui.available_width() / 2. + 43.).max(0.),
            );
            self.scroll_to = false;
        }
        strip.show_viewport(ui, |ui, viewport| {
            let width = 94. * g.photos.len() as f32;
            let (base, _) = ui.allocate_exact_size(vec2(width, 60.), Sense::hover());
            let range = ((viewport.left() / 94.) as usize)
                ..((viewport.right() / 94.).ceil() as usize).min(g.photos.len());
            for i in range {
                let id = g.groups.order[i];
                let rect = Rect::from_min_size(base.min + vec2(i as f32 * 94., 0.), vec2(86., 60.));
                let tex = g.thumb(ui.ctx(), id);
                let resp = ui.interact(rect, ui.id().with(id), Sense::click());
                draw_image(ui, rect.shrink(3.), &tex, 1., Vec2::ZERO, t.panel);
                let color = if id == g.current || resp.hovered() || resp.has_focus() {
                    t.accent
                } else if g.pinned == Some(id) {
                    t.warning
                } else {
                    t.line
                };
                ui.painter()
                    .rect_stroke(rect, 6, (2., color), StrokeKind::Inside);
                if g.picks[id] != Pick::Unmarked {
                    ui.painter().circle_filled(
                        rect.min + vec2(9., 9.),
                        5.,
                        if g.picks[id] == Pick::Keep {
                            t.series[0]
                        } else {
                            t.warning
                        },
                    );
                }
                if resp.on_hover_text(&g.photos[id].name).clicked() {
                    g.current = id;
                }
            }
        });
    }

    fn comparison_tile(&mut self, ui: &mut Ui, size: Vec2, id: usize, tag: &str) {
        let t = self.shell.t;
        let (texture, message) = self.gallery.detail(ui.ctx(), id);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let area = Rect::from_min_max(rect.min, rect.max - vec2(0., 59.));
        if resp.dragged() {
            self.offset += resp.drag_delta() / area.size();
            self.offset = self.offset.clamp(Vec2::splat(-4.), Vec2::splat(4.));
        }
        if resp.double_clicked() {
            self.zoom = if self.zoom == 1. { 3. } else { 1. };
            self.offset = Vec2::ZERO;
        } else if resp.clicked() && id != self.gallery.current {
            let old = self.gallery.current;
            self.gallery.current = id;
            if self.gallery.pinned == Some(id) {
                self.gallery.pinned = Some(old);
            }
            self.scroll_to = true;
        }
        let photo = &self.gallery.photos[id];
        let q = &photo.quality;
        let pick = self.gallery.picks[id];
        ui.painter().rect_filled(rect, 10, t.panel);
        draw_image(ui, area, &texture, self.zoom, self.offset, t.surface);
        chip(
            ui,
            area.min + vec2(8., 8.),
            &format!("{tag}    {}", pick.label()),
            t.panel,
            if pick == Pick::Keep {
                t.series[0]
            } else {
                t.ink
            },
        );
        if let Some(message) = &message {
            let rr = Rect::from_min_max(pos2(area.left(), area.bottom() - 23.), area.max);
            ui.painter().rect_filled(rr, 3, t.panel);
            p::text(ui, rr, message, p::bold(13.), t.warning, Align::Center);
        }
        let line = |y| {
            Rect::from_min_size(
                pos2(rect.left() + 10., rect.bottom() - y),
                vec2(rect.width() - 20., 22.),
            )
        };
        p::text(
            ui,
            line(53.),
            &format!("{} pts   •   {}", q.score, photo.name),
            p::bold(15.),
            t.ink,
            Align::Min,
        );
        p::text(
            ui,
            line(28.),
            &format!(
                "{} {:.1}   /   Clip {:.0}%   /   {}×{}",
                if q.soft() { "Soft?" } else { "Focus" },
                q.focus,
                q.clipped * 100.,
                photo.width,
                photo.height
            ),
            FontId::proportional(13.),
            if q.soft() { t.warning } else { t.sub },
            Align::Min,
        );
        resp.on_hover_cursor(if self.zoom>1. {CursorIcon::Grab} else {CursorIcon::PointingHand})
            .on_hover_text(format!("{}\n{} • Contrast {:.1} • {} exact incl. this\nDouble-click to zoom • drag to pan • click B to review\n{}",photo.path.display(),p::bytes(photo.bytes),q.contrast,self.gallery.groups.exact[id],message.unwrap_or_default()));
    }

    fn write(&mut self, ctx: &Context, output: Output) {
        if let Some(dir) = rfd::FileDialog::new()
            .set_title("Choose output folder • never overwrite")
            .pick_folder()
        {
            let g = &self.gallery;
            let photos: Vec<_> = g
                .groups
                .order
                .iter()
                .filter(|&&id| g.picks[id] == Pick::Keep)
                .map(|&id| g.photos[id].clone())
                .collect();
            self.start(ctx, move |p| {
                export::export(&photos, &dir, output, p).map(Completed::Export)
            });
        }
    }

    fn keepers(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        let g = &self.gallery;
        let selected: Vec<_> = g
            .groups
            .order
            .iter()
            .copied()
            .filter(|&i| g.picks[i] == Pick::Keep)
            .collect();
        let bytes = selected.iter().map(|&i| g.photos[i].bytes).sum();
        p::header(ui, "Keepers", |ui| {
            p::badge(
                ui,
                t,
                &format!("{} selected   /   {}", selected.len(), p::bytes(bytes)),
            );
        });
        self.status(ui);
        ScrollArea::vertical().id_salt("keepers").show(ui,|ui| {
            ui.add_enabled_ui(self.job.is_none(),|ui| {
                p::panel(ui,t,|ui| {
                    ui.label(p::section("Finish your selection"));
                    ui.label(p::small(t,"Suggest one keeper for each completely unmarked stack. Existing choices stay as they are."));
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut self.singles,"Include solos");
                        if ui.button("Pick top scores").clicked() {
                            let g=&mut self.gallery;
                            let suggestions=g.groups.suggestions(&g.picks,self.singles);
                            self.shell.notice(format!("{} keepers added. Ctrl+Z to undo.",suggestions.len()));
                            g.change(suggestions);
                        }
                        if ui.add_enabled(!self.gallery.undo.is_empty(),Button::new("Undo")).clicked() { self.gallery.undo(); }
                        if ui.button("Clear marks…").clicked() { self.confirm=Some(Confirm::Reset); }
                    });
                });
                p::panel(ui,t,|ui| {
                    ui.label(p::section("Export keepers"));
                    ui.label(p::small(t,"Copies are verified byte-for-byte. JPEG contact sheets use review thumbnails, five rows per page. Name collisions get a suffix."));
                    ui.add_enabled_ui(!selected.is_empty(),|ui| {
                        ui.horizontal_wrapped(|ui| {
                            if p::primary(ui,t,"Copy originals…").clicked() { self.write(ui.ctx(),Output::Originals); }
                            if ui.button("Contact sheets…").clicked() { self.write(ui.ctx(),Output::Sheets(self.columns)); }
                            ui.add(Slider::new(&mut self.columns,2..=6).text("columns"));
                        });
                    });
                });
                p::panel(ui,t,|ui| {
                    ui.label(p::section("Review file"));
                    ui.label(p::small(t,"Save marks, paths and fingerprints to JSON. Re-add the same photos and restore to replace matching marks. No images are embedded."));
                    ui.horizontal(|ui| {
                        if ui.button("Save to folder…").clicked() && let Some(dir)=rfd::FileDialog::new().pick_folder() {
                            let (photos,picks)=(self.gallery.photos.clone(),self.gallery.picks.clone());
                            self.start(ui.ctx(),move |_| export::save_decisions(&dir,&photos,&picks).map(Completed::Saved));
                        }
                        if ui.button("Restore marks…").clicked() && let Some(path)=rfd::FileDialog::new().add_filter("Photo review",&["json"]).pick_file() {
                            let photos=self.gallery.photos.clone();
                            self.start(ui.ctx(),move |_| export::restore_decisions(&path,&photos).map(|(changes,log)|Completed::Restored(changes,log)));
                        }
                    });
                });
            });
            if selected.is_empty() { ui.label(p::small(t,"Mark photos with K in Compare to enable export.")); }
            for &id in &selected {
                let photo=&self.gallery.photos[id];
                if p::row(ui,t,&[(&photo.name,0.49,Align::Min),(&format!("{}×{}",photo.width,photo.height),0.21,Align::Min),(&p::bytes(photo.bytes),0.17,Align::Max),(&format!("{} pts",photo.quality.score),0.13,Align::Max)],false,false).on_hover_text(photo.path.display().to_string()).clicked() { self.gallery.current=id; self.page=1; self.scroll_to=true; }
            }
        });
    }

    fn activity(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        p::header(ui, "Activity", |ui| {
            if ui.button("Retry previews").clicked() {
                self.gallery.details.clear();
                self.page = 1;
            }
        });
        self.status(ui);
        ScrollArea::vertical().id_salt("activity").show(ui,|ui| {
            p::panel(ui,t,|ui| {
                ui.label(p::section("Last task"));
                if self.log.summary.is_empty() { ui.label(p::small(t,"Nothing imported yet.")); }
                else { ui.label(&self.log.summary); }
                if self.log.failed>0 {
                    ui.colored_label(t.warning,format!("{} issues • first {} shown",self.log.failed,self.log.issues.len()));
                    for issue in &self.log.issues { ui.add(Label::new(issue).wrap()); }
                    ui.label(p::small(t,"Check source permissions and free space, then retry. If a source changed, save your marks and start a new table."));
                }
            });
            p::panel(ui,t,|ui| {
                ui.label(p::section("How the ranking works"));
                for (n,v) in [("Focus  /  55 pts","Laplacian RMS at up to 960 px. Below 6 may be blurry."),("Exposure  /  20 pts","Share outside deep shadows and blown highlights."),("Contrast  /  15 pts","Luminance standard deviation, capped at 48."),("Resolution  /  10 pts","Square root of pixel count, capped at 12 MP.")] { p::property(ui,t,n,v); }
                ui.label(p::small(t,"Noise and texture can score high. Smooth backgrounds or deliberate blur may score low. Stacks compare edge patterns, color, brightness layout and proportions to a fixed anchor. Exact uses a whole-file BLAKE3 digest. Always check the actual pictures."));
            });
        });
    }

    fn dialogs(&mut self, ctx: &Context) {
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quit
            && (self.gallery.dirty || self.job.is_some())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(Confirm::Close);
        }
        if self.quit && self.job.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let Some(action) = self.confirm else {
            return;
        };
        let t = self.shell.t;
        let (title, text, go) = match action {
            Confirm::Close => (
                "Close Photos?",
                "Unsaved decisions will be lost. Save a review in Keepers to resume later. Any running task will stop after the current file; completed outputs stay on disk.",
                "Close",
            ),
            Confirm::Clear => (
                "Start a new table?",
                "This removes the review and unsaved marks from memory. Originals and exports stay on disk.",
                "Start new",
            ),
            Confirm::Reset => (
                "Clear every mark?",
                "Reset all keep and pass decisions to unmarked. Ctrl+Z can undo this.",
                "Clear marks",
            ),
        };
        let mut apply = false;
        let closed = p::dialog(ctx, t, title, |ui| {
            ui.label(text);
            ui.horizontal(|ui| {
                apply = p::primary(ui, t, go).clicked();
                ui.button("Cancel").clicked() || apply
            })
            .inner
        });
        if closed {
            self.confirm = None;
        }
        if apply {
            match action {
                Confirm::Close => {
                    self.quit = true;
                    if let Some(job) = &self.job {
                        job.cancel();
                    }
                    ctx.request_repaint();
                }
                Confirm::Clear => {
                    self.gallery = Gallery::default();
                    self.log = Log::default();
                    self.filter = Filter::All;
                    self.query.clear();
                    self.page = 0;
                    self.offset = Vec2::ZERO;
                    self.zoom = 1.;
                }
                Confirm::Reset => self
                    .gallery
                    .change((0..self.gallery.photos.len()).map(|i| (i, Pick::Unmarked))),
            }
        }
    }
}

fn chip(ui: &Ui, at: Pos2, label: &str, bg: Color32, ink: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), p::bold(12.), ink);
    ui.painter().rect_filled(
        Rect::from_min_size(at, galley.size() + vec2(14., 6.)),
        5,
        bg,
    );
    ui.painter().galley(at + vec2(7., 3.), galley, ink);
}

fn draw_image(ui: &Ui, rect: Rect, texture: &TextureHandle, zoom: f32, offset: Vec2, bg: Color32) {
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 7, bg);
    let size = texture.size_vec2();
    let size = size * (rect.size() / size).min_elem() * zoom;
    let bounds = ((size - rect.size()) / 2.).max(Vec2::ZERO);
    let center = rect.center() + (offset * rect.size()).clamp(-bounds, bounds);
    painter.image(
        texture.id(),
        Rect::from_center_size(center, size),
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}

impl eframe::App for Photos {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        if self.confirm.is_none() && !self.quit {
            self.keys(ctx);
            let paths = p::dropped(ctx);
            if !paths.is_empty() {
                self.add(ctx, paths, self.gallery.mode);
            }
        }
        let before = self.page;
        self.shell.nav(
            ctx,
            &mut self.page,
            &[
                ("\u{e8b9}", "Light table"),
                ("\u{e7c4}", "Compare"),
                ("\u{e735}", "Keepers"),
                ("\u{e9d9}", "Activity"),
            ],
            "Ctrl+O  Add photos\nK / X  Keep or pass\nCtrl+Z  Undo mark",
        );
        if self.page != before {
            self.scroll_to = true;
        }
        p::body(self.shell.t).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 7.;
            if self.gallery.photos.is_empty() && self.page != 3 {
                self.empty(ui);
                return;
            }
            match self.page {
                0 => self.table(ui),
                1 => self.compare(ui),
                2 => self.keepers(ui),
                _ => self.activity(ui),
            }
        });
        self.dialogs(ctx);
        self.shell.finish(ctx);
    }
}
