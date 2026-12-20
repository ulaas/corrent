//! Modal dialogs.

use crate::ui::widgets::{self, Labeled};
use std::path::PathBuf;
use std::time::Instant;

use egui::{Align, Context, Id, Layout, RichText, Ui, vec2};
use egui_phosphor::regular as icons;

use super::CorrentApp;
use super::pickers::{PickKind, PickTarget};
use crate::engine::types::{AddSource, InfoHash};
use crate::engine::{AddRequest, EngineCommand, Preview, ToastKind};
use crate::ui::file_tree;
use crate::ui::theme::{self, Palette};
use crate::ui::widgets::{danger_button, primary_button, secondary_button};
use crate::util::fmt_bytes;

pub enum Modal {
    Magnet {
        text: String,
    },
    Delete {
        hashes: Vec<InfoHash>,
        with_data: bool,
        names: Vec<String>,
        total: u64,
    },
    Move {
        hashes: Vec<InfoHash>,
        path: String,
        /// What the selection takes up (asked of the list once, when the dialog opens).
        need: u64,
    },
    Rename {
        hash: InfoHash,
        name: String,
    },
    Category {
        name: String,
        path: String,
        apply_to: Option<Vec<InfoHash>>,
        editing: Option<String>,
        /// Shared speed limits in KiB/s (0 = none).
        down: u32,
        up: u32,
    },
    Tag {
        name: String,
        apply_to: Option<Vec<InfoHash>>,
    },
    SeedLimits {
        hashes: Vec<InfoHash>,
        ratio_on: bool,
        ratio: f32,
        time_on: bool,
        minutes: u32,
    },
    SpeedLimits {
        hashes: Vec<InfoHash>,
        down: u32,
        up: u32,
    },
    Trackers {
        hashes: Vec<InfoHash>,
        text: String,
    },
    ConfirmExit,
    /// Saving the list's filters and sort under a name.
    SaveView {
        name: String,
    },
    /// "Add to library…": a finished download into a movie, show or video library.
    AddToLibrary(Box<AddToLibrary>),
}

pub struct AddToLibrary {
    pub hash: InfoHash,
    pub library: Option<i64>,
    pub action: corrent_proto::library::ImportAction,
    pub finished: bool,
    /// Where the files would go, for the library and action it was asked for.
    pub preview: Option<(
        i64,
        corrent_proto::library::ImportAction,
        super::media::client::Slot<corrent_proto::library::ImportPlan>,
    )>,
    pub running: Option<super::media::client::Slot<corrent_proto::library::ImportPlan>>,
    pub error: Option<String>,
}

pub struct AddDialog {
    pub req: u64,
    pub source: AddSource,
    pub preview: Option<Box<Preview>>,
    pub error: Option<String>,
    pub save_path: String,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub start_paused: bool,
    pub create_subfolder: bool,
    pub add_to_top: bool,
    pub checked: Vec<bool>,
    pub filter: String,
    pub started: Instant,
    pub tag_input: String,
    pub tree: file_tree::TreeState,
}

fn modal_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.bg1)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(egui::CornerRadius::same(14))
        .shadow(egui::Shadow {
            offset: [0, 16],
            blur: 40,
            spread: 0,
            color: egui::Color32::from_black_alpha(if p.dark { 140 } else { 60 }),
        })
        .inner_margin(egui::Margin::same(22))
}

fn title(ui: &mut Ui, p: &Palette, icon: &str, text: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).size(20.0).color(p.accent));
        ui.label(RichText::new(text).font(theme::title()).color(p.text));
    });
    ui.add_space(10.0);
}

/// A path text field with a Browse button. Returns true when Browse was clicked; the caller opens
/// a non-blocking picker whose result is applied later.
fn path_field(ui: &mut Ui, p: &Palette, path: &mut String, width: f32, busy: bool) -> bool {
    let mut browse = false;
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(path).desired_width(width - 40.0));
        if busy {
            ui.add(egui::Spinner::new().color(p.accent));
        } else if ui.button(icons::FOLDER_OPEN).labeled(t!("Browse…")).clicked() {
            browse = true;
        }
    });
    browse
}

impl CorrentApp {
    /// The text field a dialog opens with takes the focus once; after that Tab can leave it.
    fn focus_once(&mut self, field: &egui::Response) {
        if !self.modal_focused {
            self.modal_focused = true;
            field.request_focus();
        }
    }

    pub fn modal_open(&self) -> bool {
        self.modal.is_some()
            || !self.add_dialogs.is_empty()
            || self.settings_draft.is_some()
            || self.batch.is_some()
            || self.onboarding.is_some()
            || self.creator.is_some()
            || self.feeds.rules.is_some()
            || self.import.is_some()
            || self.when_done.countdown.is_some()
            || self.palette.is_some()
    }

    /// Free space for a path typed in a dialog, refreshed at most every two seconds.
    /// Free space for a folder typed in a dialog. Measured in the background (a sleeping disk or
    /// network path can take seconds) and refreshed every two seconds; None until known.
    pub fn cached_free_space(&mut self, path: &str) -> Option<u64> {
        let entry = self.free_cache.lock().unwrap_or_else(|e| e.into_inner()).get(path).copied();
        let stale = entry.is_none_or(|(t, _)| t.elapsed() >= std::time::Duration::from_secs(2));
        if stale && !self.free_inflight.lock().unwrap_or_else(|e| e.into_inner()).contains(path) {
            self.free_inflight.lock().unwrap_or_else(|e| e.into_inner()).insert(path.to_string());
            let (cache, inflight, ctx, key) =
                (self.free_cache.clone(), self.free_inflight.clone(), self.ctx.clone(), path.to_string());
            self.rt.spawn_blocking(move || {
                let free = crate::engine::free_space_for(&PathBuf::from(&key));
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                if c.len() > 64 {
                    c.clear();
                }
                c.insert(key.clone(), (Instant::now(), free));
                inflight.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                ctx.request_repaint();
            });
        }
        entry.and_then(|(_, f)| f)
    }

    pub fn open_magnet_dialog(&mut self) {
        self.modal = Some(Modal::Magnet { text: String::new() });
        // Pre-fill from the clipboard when it holds something addable. Read on its own thread: a
        // clipboard owner that doesn't answer must not freeze the window (`drain_background`).
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new().name("corrent-clipboard".into()).spawn(move || {
            let clip = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok()).unwrap_or_default();
            if clip.lines().any(|l| AddSource::parse(l).is_some_and(|s| !matches!(s, AddSource::File(_)))) {
                let _ = tx.send(clip.trim().to_string());
                ctx.request_repaint();
            }
        });
        if spawned.is_ok() {
            self.clipboard = Some((rx, std::time::Instant::now()));
        }
    }

    pub fn request_delete(&mut self, hashes: Vec<InfoHash>, with_data: bool) {
        let wanted: std::collections::HashSet<InfoHash> = hashes.iter().copied().collect();
        let sel: Vec<_> = self.snap.torrents.iter().filter(|t| wanted.contains(&t.hash)).collect();
        if sel.is_empty() {
            return;
        }
        if !self.settings.behavior.confirm_delete && !with_data {
            self.engine.send(EngineCommand::Delete { hashes, with_data });
            return;
        }
        let names = sel.iter().map(|t| t.name.clone()).collect();
        let total = sel.iter().map(|t| t.done).sum();
        self.modal = Some(Modal::Delete { hashes, with_data, names, total });
    }

    pub fn open_move_dialog(&mut self, hashes: Vec<InfoHash>) {
        let path = self
            .snap
            .torrents
            .iter()
            .find(|t| hashes.first() == Some(&t.hash))
            .map(|t| t.save_path.display().to_string())
            .unwrap_or_default();
        let wanted: std::collections::HashSet<InfoHash> = hashes.iter().copied().collect();
        let need = self.snap.torrents.iter().filter(|t| wanted.contains(&t.hash)).map(|t| t.done).sum();
        self.modal = Some(Modal::Move { hashes, path, need });
    }

    /// The "Add to library" dialog. True when it is done (or cancelled).
    fn add_to_library_body(&mut self, ui: &mut Ui, p: &Palette, d: &mut AddToLibrary) -> bool {
        use super::media::client::{fetch, ready, ready_arc};
        use corrent_proto::library::{ImportAction, LibraryKind, TorrentImport};
        ui.set_width(widgets::modal_width(ui.ctx(), 560.0));
        title(ui, p, icons::FILM_SLATE, t!("Add to library"));
        // A download that finishes while the dialog is open gets every way in.
        let finished = self.snap.torrents.iter().find(|t| t.hash == d.hash).is_some_and(|t| t.progress >= 1.0);
        if finished != d.finished {
            d.finished = finished;
            d.preview = None;
        }
        let libs = self.media.libraries();
        let libs: Vec<_> = libs
            .iter()
            .filter(|l| matches!(l.kind, LibraryKind::Movies | LibraryKind::Shows | LibraryKind::Videos))
            .collect();
        let Some(client) = self.media.client.clone() else {
            ui.label(RichText::new(t!("The media server isn't running.")).color(p.error));
            return secondary_button(ui, t!("Close")).clicked();
        };
        if libs.is_empty() {
            ui.label(
                RichText::new(t!("There is no movie, show or video library yet: add one in Manage libraries."))
                    .color(p.text_dim),
            );
            ui.add_space(10.0);
            return secondary_button(ui, t!("Close")).clicked();
        }
        if d.library.is_none_or(|id| !libs.iter().any(|l| l.id == id)) {
            d.library = libs.first().map(|l| l.id);
        }
        ui.label(RichText::new(t!("Library")).strong().color(p.text));
        egui::ScrollArea::vertical().id_salt("add-to-lib-libs").max_height(120.0).show(ui, |ui| {
            for l in &libs {
                let folder = l.folders.first().cloned().unwrap_or_default();
                ui.radio_value(&mut d.library, Some(l.id), format!("{}  —  {folder}", l.name));
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new(t!("How")).strong().color(p.text));
        let choices = [
            (
                ImportAction::MoveOut,
                t!("Move into the library"),
                t!("Clean names. The torrent is removed and stops seeding."),
            ),
            (
                ImportAction::Hardlink,
                t!("Link into the library"),
                t!("Clean names, no extra space on the same drive. Keeps seeding."),
            ),
            (ImportAction::Copy, t!("Copy into the library"), t!("Clean names. Keeps seeding; takes the space twice.")),
            (
                ImportAction::MoveDownload,
                t!("Move the whole download"),
                t!("Keeps seeding from the library, with the release's own names."),
            ),
        ];
        for (a, name, help) in choices {
            let allowed = d.finished || a == ImportAction::MoveDownload;
            ui.add_enabled_ui(allowed, |ui| {
                ui.radio_value(&mut d.action, a, name);
                let help = if allowed { help } else { t!("Once the download has finished.") };
                ui.label(RichText::new(help).small().color(p.text_dim));
            });
        }
        // Where the files go (a dry run on the server, asked again when the choice changes).
        let Some(lib) = d.library else { return false };
        if d.preview.as_ref().is_none_or(|(l, a, _)| *l != lib || *a != d.action) {
            let (c, hash, action) = (client.clone(), d.hash, d.action);
            let body = TorrentImport { library_id: lib, action, dry_run: true };
            let slot = fetch(&self.rt, &self.ctx, async move {
                c.send(reqwest::Method::POST, &format!("/api/v1/torrents/{}/import", hash.to_hex()), &body).await
            });
            d.preview = Some((lib, action, slot));
        }
        ui.add_space(8.0);
        ui.label(RichText::new(t!("Where the files go")).strong().color(p.text));
        let preview = d.preview.as_ref().and_then(|(_, _, s)| ready_arc(s));
        let plan_ok = matches!(preview, Some(Ok(_)));
        egui::ScrollArea::vertical().id_salt("add-to-lib-plan").max_height(160.0).show(ui, |ui| match &preview {
            None => {
                ui.spinner();
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(p.error));
            }
            Some(Ok(plan)) => {
                let base = std::path::Path::new(&plan.folder);
                for f in &plan.files {
                    let to = std::path::Path::new(&f.to);
                    let shown = to.strip_prefix(base).unwrap_or(to).display().to_string();
                    let color = if f.exists { p.text_mute } else { p.text };
                    ui.label(
                        RichText::new(format!("{}  {shown}", icons::ARROW_RIGHT)).monospace().small().color(color),
                    );
                }
                for w in &plan.warnings {
                    ui.label(RichText::new(format!("{}  {w}", icons::WARNING)).small().color(p.warn));
                }
            }
        });
        if let Some(e) = &d.error {
            ui.label(RichText::new(e).color(p.error));
        }
        // The real thing.
        let mut done = false;
        if let Some(r) = d.running.as_ref().and_then(ready) {
            d.running = None;
            match r {
                Ok(_) => {
                    let name = libs.iter().find(|l| l.id == lib).map(|l| l.name.clone()).unwrap_or_default();
                    self.toasts.push(ToastKind::Success, t!("Added to {library}.", library = name));
                    if d.action == ImportAction::MoveOut {
                        self.selected.remove(&d.hash);
                    }
                    self.media.invalidate();
                    done = true;
                }
                Err(e) => d.error = Some(e),
            }
        }
        ui.add_space(12.0);
        widgets::dialog_footer(ui, |ui| {
            let busy = d.running.is_some();
            if busy {
                ui.spinner();
            }
            let go = ui.add_enabled_ui(plan_ok && !busy, |ui| primary_button(ui, p, t!("Add to library"))).inner;
            if go.clicked() {
                let (c, hash) = (client.clone(), d.hash);
                let body = TorrentImport { library_id: lib, action: d.action, dry_run: false };
                d.error = None;
                d.running = Some(fetch(&self.rt, &self.ctx, async move {
                    c.send(reqwest::Method::POST, &format!("/api/v1/torrents/{}/import", hash.to_hex()), &body).await
                }));
            }
            if !busy && secondary_button(ui, t!("Cancel")).clicked() {
                done = true;
            }
        });
        done
    }

    pub fn open_add_to_library(&mut self, hash: InfoHash) {
        let finished = self.snap.torrents.iter().find(|t| t.hash == hash).is_some_and(|t| t.progress >= 1.0);
        let action = if finished {
            corrent_proto::library::ImportAction::MoveOut
        } else {
            corrent_proto::library::ImportAction::MoveDownload
        };
        self.modal = Some(Modal::AddToLibrary(Box::new(AddToLibrary {
            hash,
            library: None,
            action,
            finished,
            preview: None,
            running: None,
            error: None,
        })));
    }

    pub fn open_rename_dialog(&mut self, hash: InfoHash, name: String) {
        self.modal = Some(Modal::Rename { hash, name });
    }

    pub fn open_new_category(&mut self, apply_to: Option<Vec<InfoHash>>) {
        self.modal =
            Some(Modal::Category { name: String::new(), path: String::new(), apply_to, editing: None, down: 0, up: 0 });
    }

    pub fn open_edit_category(&mut self, name: String) {
        let info = self.snap.categories.get(&name).cloned().unwrap_or_default();
        let path = info.save_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        self.modal = Some(Modal::Category {
            name: name.clone(),
            path,
            apply_to: None,
            editing: Some(name),
            down: info.down_limit_kib,
            up: info.up_limit_kib,
        });
    }

    pub fn open_new_tag(&mut self, apply_to: Option<Vec<InfoHash>>) {
        self.modal = Some(Modal::Tag { name: String::new(), apply_to });
    }

    pub fn open_seed_limits(&mut self, hashes: Vec<InfoHash>) {
        let s = &self.settings.seeding;
        self.modal = Some(Modal::SeedLimits {
            hashes,
            ratio_on: s.ratio_enabled,
            ratio: s.ratio,
            time_on: s.time_enabled,
            minutes: s.time_minutes,
        });
    }

    pub fn open_speed_limits(&mut self, hashes: Vec<InfoHash>) {
        // Start from the first torrent's current limits.
        let (down, up) = self
            .snap
            .torrents
            .iter()
            .find(|t| hashes.first() == Some(&t.hash))
            .map(|t| (t.down_limit_kib, t.up_limit_kib))
            .unwrap_or((0, 0));
        self.modal = Some(Modal::SpeedLimits { hashes, down, up });
    }

    pub fn open_trackers_dialog(&mut self, hashes: Vec<InfoHash>) {
        self.modal = Some(Modal::Trackers { hashes, text: String::new() });
    }

    /// Queue a source for adding: opens the add dialog (with preview) unless disabled.
    pub fn begin_add(&mut self, source: AddSource) {
        if self.settings.behavior.skip_add_dialog {
            self.add_source(source);
            return;
        }
        // Don't open two dialogs for the same source.
        if self.add_dialogs.iter().any(|d| d.source == source) {
            return;
        }
        self.next_req += 1;
        let req = self.next_req;
        self.engine.send(EngineCommand::Preview { req, source: source.clone() });
        let d = &self.download_defaults();
        self.add_dialogs.push_back(AddDialog {
            req,
            source,
            preview: None,
            error: None,
            save_path: d.save_path.display().to_string(),
            category: None,
            tags: Vec::new(),
            start_paused: d.start_paused,
            create_subfolder: d.create_subfolder,
            add_to_top: false,
            checked: Vec::new(),
            filter: String::new(),
            started: Instant::now(),
            tag_input: String::new(),
            tree: Default::default(),
        });
    }

    pub fn on_preview_ready(&mut self, req: u64, result: Result<Box<Preview>, String>) {
        if let Some(d) = self.add_dialogs.iter_mut().find(|d| d.req == req) {
            match result {
                Ok(p) => {
                    d.checked = vec![true; p.files.len()];
                    d.preview = Some(p);
                }
                Err(e) => d.error = Some(e),
            }
        }
    }

    pub(super) fn dialogs(&mut self, ctx: &Context, p: &Palette) {
        self.add_dialog(ctx, p);
        let Some(modal) = self.modal.take() else {
            self.modal_focused = false;
            return;
        };
        let mut keep = true;
        let mut next: Option<Modal> = None;
        let resp = egui::Modal::new(Id::unique("modal")).frame(modal_frame(p)).show(ctx, |ui| {
            let mut modal = modal;
            widgets::modal_body(ui, |ui| match &mut modal {
                Modal::Magnet { text } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 560.0));
                    title(ui, p, icons::MAGNET, t!("Add magnet links or URLs"));
                    ui.label(
                        RichText::new(t!(
                            "One per line: magnet links, info hashes or http(s) links to .torrent files."
                        ))
                        .color(p.text_dim),
                    );
                    ui.add_space(6.0);
                    let r = ui.add(
                        egui::TextEdit::multiline(text)
                            .desired_rows(5)
                            .desired_width(f32::INFINITY)
                            .hint_text(t!("magnet:?xt=urn:btih:…"))
                            .font(egui::TextStyle::Monospace),
                    );
                    self.focus_once(&r);
                    let sources: Vec<AddSource> = text.lines().filter_map(AddSource::parse_text).collect();
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t!("Recognized: {n}", n = sources.len())).small().color(p.text_dim),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let add = ui
                                .add_enabled_ui(!sources.is_empty(), |ui| primary_button(ui, p, t!("Continue")))
                                .inner
                                .on_hover_text(t!("Ctrl+Enter"));
                            if add.clicked()
                                || (ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter))
                                    && !sources.is_empty())
                            {
                                for s in sources.clone() {
                                    self.launch_queue.push_back(s);
                                }
                                keep = false;
                            }
                            if secondary_button(ui, t!("Cancel")).clicked() {
                                keep = false;
                            }
                        });
                    });
                }
                Modal::Delete { hashes, with_data, names, total } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 480.0));
                    let n = names.len();
                    title(
                        ui,
                        p,
                        icons::TRASH,
                        &if n == 1 { t!("Remove torrent?").to_string() } else { t!("Remove {n} torrents?", n = n) },
                    );
                    egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                        for name in names.iter().take(50) {
                            ui.label(RichText::new(format!("•  {name}")).color(p.text));
                        }
                        if n > 50 {
                            ui.label(RichText::new(t!("…and {n} more", n = n - 50)).color(p.text_dim));
                        }
                    });
                    ui.add_space(10.0);
                    ui.radio_value(with_data, false, t!("Remove from list, keep downloaded files"));
                    ui.radio_value(
                        with_data,
                        true,
                        RichText::new(t!("Also delete downloaded files ({size})", size = fmt_bytes(*total))).color(p.error),
                    );
                    if *with_data {
                        ui.label(
                            RichText::new(format!(
                                "{}  {}",
                                icons::WARNING,
                                t!("Files will be permanently deleted from disk.")
                            ))
                            .small()
                            .color(p.error),
                        );
                    }
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        let go = if *with_data {
                            danger_button(ui, p, t!("Delete files"))
                        } else {
                            primary_button(ui, p, t!("Remove"))
                        };
                        // Enter only for the harmless choice, and not for a focused radio
                        // button or Cancel; deleting files takes a click (or focusing the button).
                        let enter = !*with_data
                            && ui.memory(|m| m.focused().is_none())
                            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                        if go.clicked() || enter {
                            self.engine.send(EngineCommand::Delete { hashes: hashes.clone(), with_data: *with_data });
                            for h in hashes.iter() {
                                self.selected.remove(h);
                            }
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::Move { hashes, path, need } => {
                    let need = *need;
                    ui.set_width(widgets::modal_width(ui.ctx(), 520.0));
                    title(ui, p, icons::FOLDER_SIMPLE_DASHED, t!("Move data to another folder"));
                    let w = ui.available_width();
                    if path_field(ui, p, path, w, self.picker_busy()) {
                        self.pick(PickTarget::MoveFolder, PickKind::Folder, Some(PathBuf::from(path.as_str())));
                    }
                    ui.add_space(4.0);
                    let free = self.cached_free_space(path);
                    let short = free.is_some_and(|f| need > f);
                    if let Some(free) = free {
                        let short = need > free;
                        ui.label(
                            RichText::new(t!("{need} needed · {free} free", need = fmt_bytes(need), free = fmt_bytes(free)))
                                .small()
                                .color(if short { p.error } else { p.text_dim }),
                        );
                        if short {
                            ui.label(
                                RichText::new(t!("There isn't enough space in that folder.")).small().color(p.error),
                            );
                        }
                    }
                    ui.label(
                        RichText::new(t!(
                            "Files are moved, then verified at the new location. Transfers pause during the move."
                        ))
                        .small()
                        .color(p.text_dim),
                    );
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        if ui
                            .add_enabled_ui(!path.trim().is_empty() && !short, |ui| primary_button(ui, p, t!("Move")))
                            .inner
                            .clicked()
                        {
                            self.engine.send(EngineCommand::MoveStorage {
                                hashes: hashes.clone(),
                                to: PathBuf::from(path.trim()),
                            });
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::AddToLibrary(d) => {
                    if self.add_to_library_body(ui, p, d) {
                        keep = false;
                    }
                }
                Modal::Rename { hash, name } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 460.0));
                    title(ui, p, icons::PENCIL_SIMPLE, t!("Rename torrent"));
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    self.focus_once(&r);
                    ui.label(
                        RichText::new(t!("Changes the name shown in Corrent; files on disk keep their names."))
                            .small()
                            .color(p.text_dim),
                    );
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        if primary_button(ui, p, t!("Rename")).clicked() || enter_in(ui, &r) {
                            self.engine
                                .send(EngineCommand::Rename { hash: *hash, name: Some(name.trim().to_string()) });
                            keep = false;
                        }
                        if secondary_button(ui, t!("Reset")).clicked() {
                            self.engine.send(EngineCommand::Rename { hash: *hash, name: None });
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::Category { name, path, apply_to, editing, down, up } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 480.0));
                    title(
                        ui,
                        p,
                        icons::FOLDER_SIMPLE_PLUS,
                        if editing.is_some() { t!("Edit category") } else { t!("New category") },
                    );
                    let field = (ui.available_width() - 120.0).clamp(160.0, 340.0);
                    egui::Grid::new("cat").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                        ui.label(t!("Name"));
                        ui.add_enabled(
                            editing.is_none(),
                            egui::TextEdit::singleline(name)
                                .desired_width(field)
                                .hint_text(t!("e.g. Movies or Movies/HD")),
                        );
                        ui.end_row();
                        ui.label(t!("Save path"));
                        if path_field(ui, p, path, field, self.picker_busy()) {
                            self.pick(PickTarget::CategoryFolder, PickKind::Folder, Some(PathBuf::from(path.as_str())));
                        }
                        ui.end_row();
                        for (label, v) in [(t!("Download limit"), &mut *down), (t!("Upload limit"), &mut *up)] {
                            ui.label(label);
                            ui.add(egui::DragValue::new(v).range(0..=10_000_000).speed(16.0).custom_formatter(
                                |n, _| {
                                    if n <= 0.0 { t!("∞ Unlimited").into() } else { format!("{n:.0} KiB/s") }
                                },
                            ))
                            .on_hover_text(t!("Shared by all torrents in this category"));
                            ui.end_row();
                        }
                    });
                    ui.label(
                        RichText::new(t!(
                            "Torrents added to this category are saved here (leave empty for the default)."
                        ))
                        .small()
                        .color(p.text_dim),
                    );
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        let ok = !name.trim().is_empty();
                        if ui.add_enabled_ui(ok, |ui| primary_button(ui, p, t!("Save"))).inner.clicked() {
                            let mut cats = self.snap.categories.clone();
                            let path = path.trim();
                            cats.insert(
                                name.trim().to_string(),
                                crate::store::CategoryInfo {
                                    save_path: (!path.is_empty()).then(|| PathBuf::from(path)),
                                    down_limit_kib: *down,
                                    up_limit_kib: *up,
                                },
                            );
                            self.engine.send(EngineCommand::SetCategories(cats));
                            if let Some(h) = apply_to.take() {
                                self.engine.send(EngineCommand::SetCategory {
                                    hashes: h,
                                    category: Some(name.trim().to_string()),
                                });
                            }
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::Tag { name, apply_to } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 400.0));
                    title(ui, p, icons::TAG, t!("New tag"));
                    let r =
                        ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY).hint_text(t!("Tag name")));
                    self.focus_once(&r);
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        let ok = !name.trim().is_empty() && !name.contains(',');
                        if ui.add_enabled_ui(ok, |ui| primary_button(ui, p, t!("Create"))).inner.clicked()
                            || (ok && enter_in(ui, &r))
                        {
                            let tag = name.trim().to_string();
                            let mut tags = self.snap.tags.clone();
                            if !tags.contains(&tag) {
                                tags.push(tag.clone());
                                tags.sort();
                            }
                            self.engine.send(EngineCommand::SetTagList(tags));
                            if let Some(h) = apply_to.take() {
                                self.engine.send(EngineCommand::ToggleTag { hashes: h, tag, on: true });
                            }
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::SeedLimits { hashes, ratio_on, ratio, time_on, minutes } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 440.0));
                    title(ui, p, icons::SCALES, t!("Seeding limits"));
                    ui.label(
                        RichText::new(t!("Overrides the global seeding limits for the selected torrents."))
                            .color(p.text_dim),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.checkbox(ratio_on, t!("Stop at ratio"));
                        ui.add_enabled(
                            *ratio_on,
                            egui::DragValue::new(ratio).range(0.1..=100.0).speed(0.05).fixed_decimals(2),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(time_on, t!("Stop after seeding for"));
                        ui.add_enabled(*time_on, egui::DragValue::new(minutes).range(1..=525600).suffix(" min"));
                    });
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        if primary_button(ui, p, t!("Apply")).clicked() {
                            self.engine.send(EngineCommand::SetSeedLimits {
                                hashes: hashes.clone(),
                                ratio: ratio_on.then_some(*ratio),
                                minutes: time_on.then_some(*minutes),
                            });
                            keep = false;
                        }
                        if secondary_button(ui, t!("Use global")).clicked() {
                            self.engine.send(EngineCommand::SetSeedLimits {
                                hashes: hashes.clone(),
                                ratio: None,
                                minutes: None,
                            });
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::SpeedLimits { hashes, down, up } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 420.0));
                    title(ui, p, icons::GAUGE, t!("Speed limits"));
                    let n = hashes.len();
                    ui.label(
                        RichText::new(if n == 1 {
                            t!("Limits for this torrent, on top of the global limits.").to_string()
                        } else {
                            t!("Limits for each of the {n} selected torrents, on top of the global limits.", n = n)
                        })
                        .color(p.text_dim),
                    );
                    ui.add_space(8.0);
                    egui::Grid::new("speed_limits").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                        for (label, v) in [(t!("Download"), &mut *down), (t!("Upload"), &mut *up)] {
                            ui.label(label);
                            ui.add(
                                egui::DragValue::new(v)
                                    .range(0..=10_000_000)
                                    .speed(16.0)
                                    .custom_formatter(|n, _| {
                                        if n <= 0.0 { t!("∞ Unlimited").into() } else { format!("{n:.0} KiB/s") }
                                    })
                                    .custom_parser(|s| {
                                        let t = s.trim().trim_end_matches("KiB/s").trim();
                                        if t.is_empty() || t.starts_with('∞') || t.eq_ignore_ascii_case("unlimited") {
                                            Some(0.0)
                                        } else {
                                            t.parse().ok()
                                        }
                                    }),
                            );
                            ui.end_row();
                        }
                    });
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        if primary_button(ui, p, t!("Apply")).clicked() {
                            self.engine.send(EngineCommand::SetTorrentLimits {
                                hashes: hashes.clone(),
                                down_kib: *down,
                                up_kib: *up,
                            });
                            keep = false;
                        }
                        if secondary_button(ui, t!("No limits")).clicked() {
                            self.engine.send(EngineCommand::SetTorrentLimits {
                                hashes: hashes.clone(),
                                down_kib: 0,
                                up_kib: 0,
                            });
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::Trackers { hashes, text } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 520.0));
                    title(ui, p, icons::BROADCAST, t!("Add trackers"));
                    ui.label(RichText::new(t!("One tracker URL per line.")).color(p.text_dim));
                    ui.add(
                        egui::TextEdit::multiline(text)
                            .desired_rows(5)
                            .desired_width(f32::INFINITY)
                            .font(egui::TextStyle::Monospace),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{}  {}",
                            icons::INFO,
                            t!("The torrent is briefly re-added; its data is re-verified (not re-downloaded).")
                        ))
                        .small()
                        .color(p.text_dim),
                    );
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        let list: Vec<String> =
                            text.lines().map(|l| l.trim().to_string()).filter(|l| url::Url::parse(l).is_ok()).collect();
                        if ui.add_enabled_ui(!list.is_empty(), |ui| primary_button(ui, p, t!("Add"))).inner.clicked() {
                            for hash in hashes.iter() {
                                self.engine.send(EngineCommand::AddTrackers { hash: *hash, trackers: list.clone() });
                            }
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::SaveView { name } => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 400.0));
                    title(ui, p, icons::BOOKMARK_SIMPLE, t!("Save view"));
                    ui.label(
                        RichText::new(t!("Keeps the current filters, search and sort in the sidebar.")).color(p.text_dim),
                    );
                    ui.add_space(6.0);
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY).hint_text(t!("Name")));
                    self.focus_once(&r);
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        let ok = !name.trim().is_empty();
                        if ui.add_enabled_ui(ok, |ui| primary_button(ui, p, t!("Save"))).inner.clicked()
                            || (ok && enter_in(ui, &r))
                        {
                            self.save_view(name);
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Modal::ConfirmExit => {
                    ui.set_width(widgets::modal_width(ui.ctx(), 420.0));
                    title(ui, p, icons::SIGN_OUT, t!("Quit Corrent?"));
                    let active = self.snap.torrents.iter().filter(|t| t.state.is_active()).count();
                    ui.label(
                        RichText::new(if active == 1 {
                            t!("1 torrent is still transferring. It will resume next time you start Corrent.").to_string()
                        } else {
                            t!(
                                "{active} torrents are still transferring. They will resume next time you start Corrent.",
                                active = active
                            )
                        })
                        .color(p.text_dim),
                    );
                    ui.add_space(14.0);
                    widgets::dialog_footer(ui, |ui| {
                        if primary_button(ui, p, t!("Quit")).clicked() {
                            self.quitting = true;
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                            keep = false;
                        }
                        if secondary_button(ui, t!("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
            });
            if keep {
                next = Some(modal);
            }
        });
        if resp.should_close() {
            next = None;
        }
        self.modal = next;
    }

    fn add_dialog(&mut self, ctx: &Context, p: &Palette) {
        let Some(mut d) = self.add_dialogs.pop_front() else { return };
        let mut close = false;
        let mut add = false;
        let mut add_without_preview = false;
        let queued = self.add_dialogs.len();
        let categories = self.snap.categories.clone();
        let all_tags = self.snap.tags.clone();
        let recent = self.settings.downloads.recent_paths.clone();
        let picker_busy = self.picker_busy();
        let mut browse_req = false;

        let resp = egui::Modal::new(Id::unique("add_dialog")).frame(modal_frame(p)).show(ctx, |ui| {
            widgets::modal_body(ui, |ui| {
                ui.set_width(widgets::modal_width(ui.ctx(), 820.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icons::DOWNLOAD_SIMPLE).size(20.0).color(p.accent));
                    ui.label(RichText::new(t!("Add torrent")).font(theme::title()).color(p.text));
                    if queued > 0 {
                        crate::ui::widgets::badge(ui, &t!("+{queued} more", queued = queued), p.accent);
                    }
                });
                let name = d.preview.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| d.source.describe());
                ui.add(egui::Label::new(RichText::new(&name).color(p.text_dim)).truncate());
                ui.add_space(12.0);

                // Side by side when there's room, else the options above the files.
                let narrow = ui.available_width() < 640.0;
                let left_w = ui.available_width().min(300.0);
                let tree_h = (ctx.content_rect().height() - 340.0).clamp(140.0, 340.0);
                let columns = if narrow { Layout::top_down(Align::Min) } else { Layout::left_to_right(Align::Min) };
                ui.with_layout(columns, |ui| {
                    // ---- left: options
                    ui.vertical(|ui| {
                        ui.set_width(left_w);
                        ui.label(RichText::new(t!("Save to")).small().strong().color(p.text_dim));
                        if path_field(ui, p, &mut d.save_path, left_w, picker_busy) {
                            browse_req = true;
                        }
                        if !recent.is_empty() {
                            egui::ComboBox::from_id_salt("recent_paths")
                                .selected_text(RichText::new(t!("Recent folders")).small())
                                .width(left_w)
                                .show_ui(ui, |ui| {
                                    for r in &recent {
                                        let s = r.display().to_string();
                                        if ui.selectable_label(d.save_path == s, &s).clicked() {
                                            d.save_path = s;
                                        }
                                    }
                                });
                        }
                        if let Some(free) = self.cached_free_space(&d.save_path) {
                            let need: u64 = d.preview.as_ref().map(|pv| selected_size(pv, &d.checked)).unwrap_or(0);
                            let color = if need > free { p.error } else { p.text_dim };
                            ui.label(RichText::new(t!("{free} free", free = fmt_bytes(free))).small().color(color));
                        }
                        ui.add_space(8.0);
                        ui.label(RichText::new(t!("Category")).small().strong().color(p.text_dim));
                        egui::ComboBox::from_id_salt("add_cat")
                            .selected_text(d.category.clone().unwrap_or_else(|| t!("None").into()))
                            .width(left_w)
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(d.category.is_none(), t!("None")).clicked() {
                                    d.category = None;
                                }
                                for (c, info) in &categories {
                                    if ui.selectable_label(d.category.as_ref() == Some(c), c).clicked() {
                                        d.category = Some(c.clone());
                                        if let Some(path) = &info.save_path {
                                            d.save_path = path.display().to_string();
                                        }
                                    }
                                }
                            });
                        ui.add_space(8.0);
                        ui.label(RichText::new(t!("Tags")).small().strong().color(p.text_dim));
                        ui.horizontal_wrapped(|ui| {
                            let mut remove = None;
                            for (i, t) in d.tags.iter().enumerate() {
                                if ui.small_button(format!("{t}  {}", icons::X)).clicked() {
                                    remove = Some(i);
                                }
                            }
                            if let Some(i) = remove {
                                d.tags.remove(i);
                            }
                            egui::ComboBox::from_id_salt("add_tags").selected_text(icons::PLUS).width(40.0).show_ui(
                                ui,
                                |ui| {
                                    for t in &all_tags {
                                        if !d.tags.contains(t) && ui.selectable_label(false, t).clicked() {
                                            d.tags.push(t.clone());
                                        }
                                    }
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut d.tag_input)
                                                .hint_text(t!("New tag"))
                                                .desired_width(110.0),
                                        );
                                        if ui.button(t!("Add")).clicked() && !d.tag_input.trim().is_empty() {
                                            let t = d.tag_input.trim().to_string();
                                            if !d.tags.contains(&t) {
                                                d.tags.push(t);
                                            }
                                            d.tag_input.clear();
                                        }
                                    });
                                },
                            );
                        });
                        ui.add_space(8.0);
                        ui.checkbox(&mut d.start_paused, t!("Add paused"));
                        ui.checkbox(&mut d.create_subfolder, t!("Create subfolder for multi-file torrents"));
                        ui.checkbox(&mut d.add_to_top, t!("Add to top of queue"));

                        if let Some(pv) = &d.preview {
                            ui.add_space(10.0);
                            crate::ui::widgets::card(p).show(ui, |ui| {
                                ui.set_width(left_w - 28.0);
                                kv(ui, p, t!("Size"), &fmt_bytes(pv.total_size));
                                kv(ui, p, t!("Files"), &pv.files.len().to_string());
                                kv(
                                    ui,
                                    p,
                                    t!("Pieces"),
                                    &format!("{} × {}", pv.piece_count, fmt_bytes(pv.piece_length as u64)),
                                );
                                kv(ui, p, t!("Hash"), &pv.info_hash.to_hex()[..16]);
                                if let Some(c) = &pv.comment {
                                    ui.add(egui::Label::new(RichText::new(c).small().color(p.text_dim)).wrap());
                                }
                            });
                        }
                    });
                    ui.add_space(12.0);
                    // ---- right: files
                    ui.vertical(|ui| {
                        ui.set_min_height(tree_h + 20.0);
                        match (&d.preview, &d.error) {
                            (Some(pv), _) => {
                                if pv.already_added {
                                    ui.label(
                                        RichText::new(format!(
                                            "{}  {}",
                                            icons::WARNING,
                                            t!("This torrent is already in your list.")
                                        ))
                                        .color(p.warn),
                                    );
                                }
                                ui.horizontal(|ui| {
                                    if ui.small_button(t!("Select all")).clicked() {
                                        d.checked.iter_mut().for_each(|c| *c = true);
                                    }
                                    if ui.small_button(t!("None")).clicked() {
                                        d.checked.iter_mut().for_each(|c| *c = false);
                                    }
                                    if ui.small_button(t!("Invert")).clicked() {
                                        d.checked.iter_mut().for_each(|c| *c = !*c);
                                    }
                                    ui.add(
                                        egui::TextEdit::singleline(&mut d.filter)
                                            .hint_text(format!("{} {}", icons::FUNNEL, t!("Filter files")))
                                            .desired_width(180.0),
                                    );
                                });
                                ui.add_space(4.0);
                                let mut change = None;
                                egui::Frame::new()
                                    .fill(p.bg0)
                                    .corner_radius(egui::CornerRadius::same(8))
                                    .inner_margin(egui::Margin::same(8))
                                    .show(ui, |ui| {
                                        let checked = &d.checked;
                                        let entry = |i: usize| {
                                            pv.files.get(i).map(|f| file_tree::Entry {
                                                index: i,
                                                components: &f.components,
                                                len: f.len,
                                                done: None,
                                                priority: None,
                                                streaming: false,
                                                checked: checked.get(i).copied().unwrap_or(true),
                                            })
                                        };
                                        change = file_tree::show(
                                            ui,
                                            p,
                                            &mut d.tree,
                                            Id::unique(("addtree", d.req)),
                                            pv.files.len(),
                                            &entry,
                                            &d.filter,
                                            true,
                                            tree_h,
                                        );
                                    });
                                if let Some(ch) = change {
                                    for (i, on) in ch.set {
                                        if let Some(c) = d.checked.get_mut(i) {
                                            *c = on;
                                        }
                                    }
                                }
                                let sel = d.checked.iter().filter(|c| **c).count();
                                ui.label(
                                    RichText::new(t!(
                                        "{sel} of {total} files selected · {size}",
                                        sel = sel,
                                        total = pv.files.len(),
                                        size = fmt_bytes(selected_size(pv, &d.checked))
                                    ))
                                    .small()
                                    .color(p.text_dim),
                                );
                            }
                            (None, Some(err)) => {
                                ui.add_space(60.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(RichText::new(icons::WARNING_CIRCLE).size(40.0).color(p.error));
                                    ui.label(RichText::new(t!("Couldn't read this torrent")).strong().color(p.text));
                                    ui.add(egui::Label::new(RichText::new(err).color(p.text_dim)).wrap());
                                });
                            }
                            (None, None) => {
                                ui.add_space(80.0);
                                ui.vertical_centered(|ui| {
                                    ui.add(egui::Spinner::new().size(28.0).color(p.accent));
                                    ui.add_space(8.0);
                                    let msg = if matches!(d.source, AddSource::Magnet(_)) {
                                        t!("Fetching metadata from peers…")
                                    } else {
                                        t!("Reading torrent…")
                                    };
                                    ui.label(RichText::new(msg).color(p.text));
                                    let secs = d.started.elapsed().as_secs();
                                    if secs >= 4 {
                                        ui.label(
                                            RichText::new(t!(
                                                "{secs}s — this can take a while for rare torrents.",
                                                secs = secs
                                            ))
                                            .small()
                                            .color(p.text_dim),
                                        );
                                    }
                                    if matches!(d.source, AddSource::Magnet(_)) {
                                        ui.add_space(8.0);
                                        if ui
                                            .button(t!("Add without waiting"))
                                            .on_hover_text(t!("Start the download now; all files will be selected."))
                                            .clicked()
                                        {
                                            add_without_preview = true;
                                        }
                                    }
                                });
                                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                            }
                        }
                    });
                });

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_add = d.preview.as_ref().is_some_and(|pv| !pv.already_added && d.checked.iter().any(|c| *c))
                            // A server picks its own default folder for an empty path.
                            && (self.server.is_some() || !d.save_path.trim().is_empty());
                    if ui
                        .add_enabled_ui(can_add, |ui| {
                            primary_button(ui, p, &format!("{}  {}", icons::DOWNLOAD_SIMPLE, t!("Add torrent")))
                        })
                        .inner
                        .clicked()
                    {
                        add = true;
                    }
                    if secondary_button(ui, t!("Cancel")).clicked() {
                        close = true;
                    }
                });
                });
            })
        });
        if resp.should_close() {
            close = true;
        }
        if browse_req {
            self.pick(PickTarget::AddDialogFolder(d.req), PickKind::Folder, Some(PathBuf::from(&d.save_path)));
        }

        if add || add_without_preview {
            let save = PathBuf::from(d.save_path.trim());
            let only_files = d.preview.as_ref().and_then(|_| {
                (!d.checked.iter().all(|c| *c))
                    .then(|| d.checked.iter().enumerate().filter(|(_, c)| **c).map(|(i, _)| i).collect())
            });
            let req = AddRequest {
                source: d.source.clone(),
                torrent_bytes: d.preview.as_ref().map(|pv| pv.torrent_bytes.clone()),
                save_path: save.clone(),
                create_subfolder: d.create_subfolder,
                category: d.category.clone(),
                tags: d.tags.clone(),
                paused: d.start_paused,
                only_files,
                add_to_top: d.add_to_top,
                initial_peers: None,
                added_by: None,
            };
            self.engine.send(EngineCommand::CancelPreview(d.req));
            self.engine.send(EngineCommand::Add(Box::new(req)));
            if self.settings.downloads.remember_last_path {
                self.settings.downloads.push_recent(save);
                self.save_settings();
            }
            if !d.tags.is_empty() {
                let mut tags = self.snap.tags.clone();
                for t in &d.tags {
                    if !tags.contains(t) {
                        tags.push(t.clone());
                    }
                }
                tags.sort();
                self.engine.send(EngineCommand::SetTagList(tags));
            }
        } else if close {
            self.engine.send(EngineCommand::CancelPreview(d.req));
        } else {
            self.add_dialogs.push_front(d);
        }
        let _ = ToastKind::Info;
    }
}

/// Enter in a dialog's text field (or with nothing focused), not on a focused button.
fn enter_in(ui: &Ui, field: &egui::Response) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Enter)) && ui.memory(|m| m.focused().is_none_or(|f| f == field.id))
}

fn selected_size(pv: &Preview, checked: &[bool]) -> u64 {
    pv.files.iter().zip(checked.iter()).filter(|(_, c)| **c).map(|(f, _)| f.len).sum()
}

fn kv(ui: &mut Ui, p: &Palette, k: &str, v: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(k).small().color(p.text_dim));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(v).small().monospace().color(p.text));
        });
    });
}
