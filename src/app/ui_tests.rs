//! Headless UI tests with egui_kittest: real app, fake snapshot, queries over the AccessKit tree.

use std::path::PathBuf;
use std::sync::Arc;

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::{CorrentApp, StatusFilter};
use crate::config::{Paths, Settings};
use crate::engine::types::{InfoHash, Snapshot, TorrentState, TorrentView};

struct Fixture {
    rt: Option<tokio::runtime::Runtime>,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Stop the engine's tasks (closing its files) before deleting; Windows refuses to remove
        // open files, so retry briefly.
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(std::time::Duration::from_secs(2));
        }
        for _ in 0..10 {
            if std::fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

fn settings(dir: &std::path::Path) -> Settings {
    let mut s = Settings::default();
    s.downloads.save_path = dir.join("dl");
    s.connection.listen_address = "127.0.0.1".into();
    s.connection.random_port = true;
    s.connection.upnp = false;
    s.bittorrent.dht = false;
    s.bittorrent.lsd = false;
    s.bittorrent.trackers_enabled = false;
    s.behavior.handler_prompt_dismissed = true;
    // No multicast from tests (they inject what the network would announce).
    s.behavior.find_servers = false;
    // Tests never ask GitHub for releases.
    s.updates.check_automatically = false;
    // Tests read English labels, whatever the machine's language.
    s.appearance.language = "en".into();
    s
}

fn torrent(n: u8, name: &str, state: TorrentState) -> TorrentView {
    TorrentView {
        hash: InfoHash([n; 20]),
        name: name.into(),
        state,
        size: 1 << 20,
        done: if state == TorrentState::Seeding { 1 << 20 } else { 1 << 19 },
        progress: if state == TorrentState::Seeding { 1.0 } else { 0.5 },
        completed_at: (state == TorrentState::Seeding).then_some(1),
        has_metadata: true,
        queue_pos: n as u32,
        ..Default::default()
    }
}

fn app(name: &str, torrents: Vec<TorrentView>) -> (Fixture, CorrentApp) {
    let dir = std::env::temp_dir().join(format!("corrent-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let ctx = egui::Context::default();
    let (_tx, ipc) = std::sync::mpsc::channel();
    let paths = Paths { data_dir: dir.join("data"), portable: true };
    let mut app =
        CorrentApp::build(&ctx, None, rt.handle().clone(), paths, settings(&dir), false, Vec::new(), ipc, false, false);
    app.snap = Arc::new(Snapshot { torrents, generation: 1, ..Default::default() });
    (Fixture { rt: Some(rt), dir }, app)
}

fn harness(app: CorrentApp) -> Harness<'static, CorrentApp> {
    harness_sized(app, egui::vec2(1280.0, 800.0))
}

fn harness_sized(app: CorrentApp, size: egui::Vec2) -> Harness<'static, CorrentApp> {
    let mut h = Harness::builder().with_size(size).build_ui_state(|ui, app: &mut CorrentApp| app.frame_ui(ui), app);
    // The harness owns its own context; the app installs its fonts there on the first frame.
    h.state_mut().ctx = h.ctx.clone();
    h
}

/// Replaces the app's engine with one that writes down the commands it gets.
fn record_commands(app: &mut CorrentApp) -> Arc<std::sync::Mutex<Vec<String>>> {
    let log: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let backend_log = log.clone();
    let backend: crate::engine::Backend = Arc::new(move |mut io: crate::engine::BackendIo| {
        let log = backend_log.clone();
        Box::pin(async move {
            while let Some(c) = io.commands.recv().await {
                log.lock().unwrap().push(format!("{c:?}"));
            }
        })
    });
    let (tx, _rx) = std::sync::mpsc::channel();
    let rt = app.rt.clone();
    app.engine =
        crate::engine::EngineHandle::with_backend(&rt, app.paths.clone(), crate::engine::Wake::noop(), tx, backend);
    log
}

/// Every command sent so far (the queue is in order, so all are in once a marker sent last is).
fn commands_sent(app: &CorrentApp, log: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
    app.engine.send(crate::engine::EngineCommand::CheckHealth);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        {
            let mut l = log.lock().unwrap();
            if l.last().is_some_and(|c| c == "CheckHealth") {
                l.pop();
                // (Following the selection, not something the user asked for.)
                l.retain(|c| !c.starts_with("SetDetailTarget"));
                return std::mem::take(&mut *l);
            }
        }
        assert!(std::time::Instant::now() < deadline, "the engine never got the marker");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn press_secondary(h: &mut Harness<'static, CorrentApp>, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
fn space_on_a_focused_button_sends_one_command() {
    let (_f, mut app) = app("focus-space", vec![torrent(1, "Alpha", TorrentState::Downloading)]);
    let log = record_commands(&mut app);
    app.selected.insert(InfoHash([1; 20]));
    let mut h = harness(app);
    h.run_steps(3);
    // Nothing focused: the list's shortcut.
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    let sent = commands_sent(h.state(), &log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("Pause"), "{sent:?}");
    // The button has the focus: its click only.
    h.get_by_label("Pause").focus();
    h.run_steps(2);
    assert!(h.state().ctx.memory(|m| m.focused()).is_some(), "the button has the focus");
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    let sent = commands_sent(h.state(), &log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("Pause"), "{sent:?}");
}

#[test]
fn escape_keeps_the_selection_for_menus_and_dialogs() {
    let (_f, app) = app("escape", vec![torrent(1, "Alpha", TorrentState::Downloading)]);
    let mut h = harness(app);
    h.run_steps(3);
    let at = h.get_by_label("Alpha").rect().center();
    h.get_by_label("Alpha").click();
    h.run_steps(3);
    // A menu closes; the selection it was for stays.
    press_secondary(&mut h, at);
    assert!(h.query_by_label_contains("Force start").is_some(), "the menu is open");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label_contains("Force start").is_none(), "the menu closed");
    assert!(h.state().selected.contains(&InfoHash([1; 20])), "a menu's Escape keeps the selection");
    // So does a dialog.
    h.state_mut().open_speed_limits(vec![InfoHash([1; 20])]);
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().modal.is_none(), "the dialog closed");
    assert!(h.state().selected.contains(&InfoHash([1; 20])), "a dialog's Escape keeps the selection");
    // And leaving the search box, which also empties it.
    h.state_mut().search = "alp".into();
    h.state().ctx.memory_mut(|m| m.request_focus(egui::Id::unique("search_box")));
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().search.is_empty(), "Escape leaves the search");
    assert!(h.state().selected.contains(&InfoHash([1; 20])), "and keeps the selection");
    // With nothing else to close it clears the selection.
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().selected.is_empty());
}

#[test]
fn list_shortcuts_stay_on_the_list() {
    let (_f, mut app) = app("list-keys", vec![torrent(1, "Alpha", TorrentState::Downloading)]);
    let log = record_commands(&mut app);
    app.selected.insert(InfoHash([1; 20]));
    app.main_view = super::feeds::MainView::Feeds;
    let mut h = harness(app);
    h.run_steps(3);
    h.key_press(egui::Key::Space);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(commands_sent(h.state(), &log).is_empty());
    assert!(h.state().selected.contains(&InfoHash([1; 20])));
}

#[test]
fn enter_never_deletes_files() {
    let (_f, mut app) = app("delete-enter", vec![torrent(1, "Gamma", TorrentState::Seeding)]);
    let log = record_commands(&mut app);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().request_delete(vec![InfoHash([1; 20])], true);
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().modal.is_some(), "still asking");
    assert!(commands_sent(h.state(), &log).is_empty(), "nothing deleted");
    // Keeping the files is fine with Enter.
    h.get_by_label("Remove from list, keep downloaded files").click();
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().modal.is_none());
    let sent = commands_sent(h.state(), &log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("with_data: false"), "{sent:?}");
}

#[test]
fn a_dialogs_field_takes_the_focus_once() {
    let (_f, app) = app("focus-once", vec![torrent(1, "Gamma", TorrentState::Seeding)]);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().open_rename_dialog(InfoHash([1; 20]), "Gamma".into());
    h.run_steps(3);
    let field = h.state().ctx.memory(|m| m.focused());
    assert!(field.is_some(), "the name field is ready for typing");
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    let after = h.state().ctx.memory(|m| m.focused());
    assert!(after.is_some() && after != field, "Tab leaves the field: {field:?} → {after:?}");
    // A new dialog gets its turn.
    h.state_mut().modal = None;
    h.run_steps(2);
    h.state_mut().open_new_tag(None);
    h.run_steps(3);
    let tag = h.state().ctx.memory(|m| m.focused());
    assert!(tag.is_some() && tag != after, "{tag:?}");
}

#[test]
fn the_column_chooser_closes_on_a_click_outside_and_stays_for_clicks_inside() {
    let (_f, app) = app("chooser", vec![torrent(1, "Alpha", TorrentState::Downloading)]);
    let mut h = harness(app);
    h.run_steps(3);
    let header = h.get_by_label("Ratio").rect().center();
    press_secondary(&mut h, header);
    assert!(h.state().column_menu.is_some(), "open");
    h.get_by_label("Reset to defaults");
    h.get_by_label("#").click();
    h.run_steps(3);
    assert!(h.state().prefs.columns.contains(&super::Col::Queue), "a click inside toggles");
    assert!(h.state().column_menu.is_some(), "and leaves it open");
    let outside = egui::pos2(100.0, 500.0);
    h.event(egui::Event::PointerMoved(outside));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(h.state().column_menu.is_none(), "a click outside closes it");
}

#[test]
fn dialogs_keep_to_a_small_window() {
    use crate::engine::types::AddSource;
    // 760 × 480 (the smallest window) at zoom 1.5.
    let (w, height) = (507.0, 320.0);
    let (_f, app) = app("small", vec![torrent(1, "Gamma", TorrentState::Seeding)]);
    let mut h = harness_sized(app, egui::vec2(w, height));
    h.run_steps(2);
    let inside = |h: &Harness<'static, CorrentApp>, label: &str| {
        let r = h.get_by_label(label).rect();
        assert!(r.max.x <= w && r.min.x >= 0.0, "{label} at {r:?} in a {w} wide window");
    };
    h.state_mut().request_delete(vec![InfoHash([1; 20])], false);
    h.run_steps(3);
    inside(&h, "Cancel");
    h.state_mut().modal = None;
    h.state_mut().begin_add(AddSource::parse(&format!("magnet:?xt=urn:btih:{}", "01".repeat(20))).unwrap());
    h.run_steps(3);
    let files = vec![crate::engine::PreviewFile { components: vec!["a.mkv".into()], len: 10 }];
    let req = h.state().add_dialogs[0].req;
    let preview = crate::engine::Preview {
        info_hash: InfoHash([9; 20]),
        name: "Pack".into(),
        files,
        total_size: 10,
        piece_count: 1,
        piece_length: 16384,
        torrent_bytes: Vec::new(),
        already_added: false,
        comment: None,
    };
    h.state_mut().on_preview_ready(req, Ok(Box::new(preview)));
    h.run_steps(4);
    inside(&h, "a.mkv");
    inside(&h, "Cancel");
}

#[test]
fn show_all_selects_the_added_torrents_and_clears_the_filters() {
    let (_f, mut app) =
        app("show-all", vec![torrent(1, "Alpha", TorrentState::Seeding), torrent(2, "Beta", TorrentState::Seeding)]);
    app.prefs.status_filter = StatusFilter::Paused;
    app.search = "nothing".into();
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().toasts.push_added(InfoHash([1; 20]), "Alpha");
    h.state_mut().toasts.push_added(InfoHash([2; 20]), "Beta");
    h.run_steps(2);
    h.get_by_label("Added 2 torrents");
    h.get_by_label("Show all").click();
    h.run_steps(3);
    assert_eq!(h.state().selected.len(), 2);
    assert_eq!(h.state().prefs.status_filter, StatusFilter::All);
    assert!(h.state().search.is_empty());
}

#[test]
fn toasts_stay_above_the_status_bar() {
    let (_f, app) = app("toast-place", vec![torrent(1, "Alpha", TorrentState::Seeding)]);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().toasts.push(crate::engine::ToastKind::Info, "Something happened");
    h.run_steps(3);
    let toast = h.get_by_label("Something happened").rect();
    let peers = h.get_by_label_contains("peers").rect();
    assert!(toast.bottom() < peers.top(), "{toast:?} over the status bar at {peers:?}");
}

#[test]
fn the_limit_menu_shows_a_custom_limit() {
    let (_f, mut app) = app("limit", vec![torrent(1, "Alpha", TorrentState::Seeding)]);
    app.settings.speed.download_limit = 3000;
    let mut h = harness(app);
    h.run_steps(3);
    let speed = crate::util::fmt_speed(0, h.state().settings.appearance.speed_units);
    let readouts: Vec<_> = h.query_all_by_label(&speed).map(|n| n.rect().center()).collect();
    // The status bar's readouts are the lowest ones; the second from the right is the download.
    let at = readouts.into_iter().max_by(|a, b| (a.y, -a.x).partial_cmp(&(b.y, -b.x)).unwrap()).unwrap();
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
    h.get_by_label_contains("Current:");
}

#[test]
fn filtering_by_tracker_shows_only_its_torrents() {
    let tracked = |n: u8, name: &str, url: &str| TorrentView {
        trackers: [url.to_string()].into_iter().collect(),
        ..torrent(n, name, TorrentState::Seeding)
    };
    let (_f, mut app) = app(
        "tracker",
        vec![
            tracked(1, "Alpha", "udp://one.example:80/announce"),
            tracked(2, "Beta", "udp://two.example:80/announce"),
            torrent(3, "Gamma", TorrentState::Seeding),
        ],
    );
    let log = record_commands(&mut app);
    let mut h = harness(app);
    h.run_steps(3);
    // A tall list: the section is below the fold, reached as a screen reader would.
    h.get_by_label("one.example").click_accesskit();
    h.run_steps(3);
    assert_eq!(h.state().prefs.tracker_filter, super::GroupFilter::Named("one.example".into()),);
    assert!(h.query_by_label("Alpha").is_some());
    assert!(h.query_by_label("Beta").is_none());
    assert!(h.query_by_label("Gamma").is_none());
    h.get_by_label("No trackers").click_accesskit();
    h.run_steps(3);
    assert!(h.query_by_label("Gamma").is_some());
    assert!(h.query_by_label("Alpha").is_none());
    // The empty state names what is filtering.
    h.state_mut().prefs.tag_filter = super::GroupFilter::Named("x".into());
    h.run_steps(3);
    h.get_by_label("Nothing in “x · No trackers”");
    h.get_by_label("Show all torrents").click();
    h.run_steps(3);
    assert!(h.query_by_label("Alpha").is_some());
    assert!(commands_sent(h.state(), &log).is_empty());
}

/// A downloading torrent's tick repaints once, unless the bar visibly moves.
#[test]
fn small_progress_changes_dont_keep_repainting() {
    let (_f, app) = app("idle", vec![torrent(1, "Alpha", TorrentState::Downloading)]);
    let mut h = harness(app);
    h.run_steps(3);
    let tick = |h: &mut Harness<'static, CorrentApp>, progress: f32, generation: u64| -> u64 {
        let t = TorrentView { progress, ..torrent(1, "Alpha", TorrentState::Downloading) };
        h.state_mut().snap = Arc::new(Snapshot { torrents: vec![t], generation, ..Default::default() });
        h.run()
    };
    tick(&mut h, 0.5, 2);
    // A hundredth of a percent: not even a pixel on a bar this size.
    let frames: u64 = (0..20).map(|i| tick(&mut h, 0.5 + 0.0001 * i as f32, 3 + i)).sum();
    assert!(frames <= 20 * 2, "{frames} frames for 20 ticks");
    // A big step does ease.
    assert!(tick(&mut h, 0.9, 100) >= 1);
}

/// A torrent with 10,000 files in the Files tab.
fn many_files_app(name: &str) -> (Fixture, CorrentApp) {
    let (f, mut app) = app(name, vec![torrent(1, "Season pack", TorrentState::Downloading)]);
    let files = (0..10_000usize)
        .map(|i| crate::engine::types::FileView {
            index: i,
            components: vec![format!("dir{}", i / 100), format!("file{i:05}.mkv")],
            len: 1000,
            done: 500,
            included: i % 2 == 0,
            priority: 0,
        })
        .collect();
    let detail = crate::engine::types::TorrentDetail { hash: InfoHash([1; 20]), files, ..Default::default() };
    app.snap = Arc::new(Snapshot { detail: Some(detail), ..(*app.snap).clone() });
    app.selected.insert(InfoHash([1; 20]));
    app.prefs.details_tab = super::DetailsTab::Files;
    (f, app)
}

#[test]
fn the_files_tab_only_draws_the_rows_in_view() {
    let (_f, mut app) = many_files_app("files");
    let log = record_commands(&mut app);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("dir0");
    h.get_by_label("file00000.mkv");
    assert!(h.state().file_tree.drawn > 0);
    assert!(h.state().file_tree.drawn < 60, "{} rows laid out for 10,100", h.state().file_tree.drawn);
    // A folder's tri-state checkbox reaches all of its files.
    let boxes: Vec<_> = h.query_all_by_role(egui::accesskit::Role::CheckBox).map(|n| n.rect().center()).collect();
    assert!(!boxes.is_empty());
    let dir_box = h.get_by_label("dir0").rect().left_center() - egui::vec2(30.0, 0.0);
    let nearest = boxes.iter().min_by(|a, b| a.distance(dir_box).partial_cmp(&b.distance(dir_box)).unwrap()).unwrap();
    h.event(egui::Event::PointerMoved(*nearest));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: *nearest,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
    let sent = commands_sent(h.state(), &log);
    let set_files = sent.iter().find(|c| c.starts_with("SetFiles")).unwrap_or_else(|| panic!("{sent:?}"));
    assert!(set_files.contains(" 1,"), "a half-checked folder gets all its files: {set_files:.200}");
}

/// Scale check: run with `cargo test perf_files_tab -- --ignored --nocapture`.
#[test]
#[ignore]
fn perf_files_tab_10k_files() {
    let (_f, app) = many_files_app("perf-files");
    let mut h = harness(app);
    h.run_steps(3);
    let t = std::time::Instant::now();
    for _ in 0..30 {
        h.step();
    }
    println!("frame with 10,000 files: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 30.0);
}

fn three_rows() -> (Fixture, CorrentApp) {
    app(
        "keys",
        vec![
            torrent(1, "One", TorrentState::Seeding),
            torrent(2, "Two", TorrentState::Seeding),
            torrent(3, "Three", TorrentState::Seeding),
        ],
    )
}

fn press(h: &mut Harness<'static, CorrentApp>, mods: egui::Modifiers, key: egui::Key) {
    h.key_press_modifiers(mods, key);
    h.run_steps(2);
}

#[test]
fn moving_through_the_list_with_the_keyboard() {
    use egui::{Key, Modifiers as M};
    let (_f, app) = three_rows();
    let mut h = harness(app);
    h.run_steps(3);
    let (one, two, three) = (InfoHash([1; 20]), InfoHash([2; 20]), InfoHash([3; 20]));
    let sel = |h: &Harness<'static, CorrentApp>| {
        let mut v: Vec<u8> = h.state().selected.iter().map(|x| x.0[0]).collect();
        v.sort_unstable();
        v
    };
    press(&mut h, M::NONE, Key::End);
    assert_eq!(h.state().focus, Some(three));
    assert_eq!(sel(&h), [3]);
    press(&mut h, M::NONE, Key::Home);
    assert_eq!(sel(&h), [1]);
    press(&mut h, M::NONE, Key::PageDown);
    assert_eq!(h.state().focus, Some(three), "a page down, stopping at the end");
    press(&mut h, M::NONE, Key::PageUp);
    assert_eq!(h.state().focus, Some(one));
    // Shift selects a range from the anchor, also on the way back.
    press(&mut h, M::SHIFT, Key::ArrowDown);
    press(&mut h, M::SHIFT, Key::ArrowDown);
    assert_eq!(sel(&h), [1, 2, 3]);
    press(&mut h, M::SHIFT, Key::ArrowUp);
    assert_eq!(sel(&h), [1, 2]);
    assert_eq!(h.state().anchor, Some(one), "the anchor stays");
    // Ctrl moves only the focus; Ctrl+Space toggles the row it is on.
    press(&mut h, M::COMMAND, Key::ArrowDown);
    assert_eq!(h.state().focus, Some(three));
    assert_eq!(sel(&h), [1, 2]);
    let toggle = if cfg!(target_os = "macos") { M::CTRL } else { M::COMMAND };
    press(&mut h, toggle, Key::Space);
    assert_eq!(sel(&h), [1, 2, 3]);
    press(&mut h, toggle, Key::Space);
    assert_eq!(sel(&h), [1, 2]);
    let _ = two;
    // / goes to the search box.
    // A real keyboard sends the key's text in the same frame (queued events would each get their
    // own), and that isn't typed into the box.
    let slash =
        egui::Event::Key { key: Key::Slash, physical_key: None, pressed: true, repeat: false, modifiers: M::NONE };
    h.input_mut().events.extend([slash, egui::Event::Text("/".into())]);
    h.run_steps(2);
    assert_eq!(h.state().ctx.memory(|m| m.focused()), Some(egui::Id::unique("search_box")));
    assert_eq!(h.state().search, "", "the search stays empty");
}

#[test]
fn selecting_by_what_torrents_share() {
    use super::actions::SameAs;
    let tracked = |n: u8, name: &str, url: &str, cat: &str, tag: &str| TorrentView {
        trackers: [url.to_string()].into_iter().collect(),
        category: Some(cat.into()),
        tags: vec![tag.into()],
        ..torrent(n, name, TorrentState::Seeding)
    };
    let (_f, mut app) = app(
        "same",
        vec![
            tracked(1, "A", "udp://t.example:1/a", "Movies", "x"),
            tracked(2, "B", "http://t.example/b", "Music", "y"),
            tracked(3, "C", "udp://o.example:1/a", "Movies", "z"),
            tracked(4, "D", "udp://o.example:1/a", "Other", "x"),
        ],
    );
    app.selected.insert(InfoHash([1; 20]));
    let mut h = harness(app);
    h.run_steps(3);
    let sel = |h: &Harness<'static, CorrentApp>| {
        let mut v: Vec<u8> = h.state().selected.iter().map(|x| x.0[0]).collect();
        v.sort_unstable();
        v
    };
    h.state_mut().select_same(SameAs::Category);
    assert_eq!(sel(&h), [1, 3]);
    h.state_mut().selected = [InfoHash([1; 20])].into_iter().collect();
    h.state_mut().select_same(SameAs::Tag);
    assert_eq!(sel(&h), [1, 4]);
    h.state_mut().selected = [InfoHash([1; 20])].into_iter().collect();
    h.state_mut().select_same(SameAs::Tracker);
    assert_eq!(sel(&h), [1, 2], "by host, not by URL");
    h.state_mut().invert_selection();
    assert_eq!(sel(&h), [3, 4]);
}

#[test]
fn add_trackers_goes_to_the_whole_selection() {
    let (_f, mut app) = three_rows();
    let log = record_commands(&mut app);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().open_trackers_dialog(vec![InfoHash([1; 20]), InfoHash([2; 20])]);
    if let Some(super::dialogs::Modal::Trackers { text, .. }) = &mut h.state_mut().modal {
        *text = "udp://t.example:1/announce".into();
    }
    h.run_steps(3);
    h.get_by_label("Add").click();
    h.run_steps(3);
    let sent = commands_sent(h.state(), &log);
    assert_eq!(sent.iter().filter(|c| c.starts_with("AddTrackers")).count(), 2, "{sent:?}");
}

#[test]
fn view_state_comes_back_after_a_restart() {
    let mut prefs = super::UiPrefs::default();
    {
        let (_f, mut app) = three_rows();
        app.speed_scope_torrent = false;
        app.show_all_peers = true;
        app.file_filter = "mkv".into();
        app.feeds.selected = Some("https://x.example/rss".into());
        app.torznab.sort = super::search_view::SortBy::Size;
        app.torznab.asc = true;
        app.sync_prefs();
        prefs.clone_from(&app.prefs);
    }
    // Through what is stored.
    let stored = serde_json::to_string(&prefs).unwrap();
    let prefs: super::UiPrefs = serde_json::from_str(&stored).unwrap();
    assert!(!prefs.speed_scope_torrent && prefs.show_all_peers);
    let dir = std::env::temp_dir().join(format!("corrent-ui-prefs-{}", std::process::id()));
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let ctx = egui::Context::default();
    let (_tx, ipc) = std::sync::mpsc::channel();
    let paths = Paths { data_dir: dir.join("data"), portable: true };
    let app = CorrentApp::build(
        &ctx,
        Some(prefs),
        rt.handle().clone(),
        paths,
        settings(&dir),
        false,
        Vec::new(),
        ipc,
        false,
        false,
    );
    assert!(!app.speed_scope_torrent && app.show_all_peers);
    assert_eq!(app.file_filter, "mkv");
    assert_eq!(app.feeds.selected.as_deref(), Some("https://x.example/rss"));
    assert_eq!(app.torznab.sort, super::search_view::SortBy::Size);
    assert!(app.torznab.asc);
    drop(app);
    drop(Fixture { rt: Some(rt), dir });
}

#[test]
fn the_shortcuts_window_opens_with_f1_and_status_bar_chips_open_settings() {
    let (_f, mut app) = three_rows();
    app.snap = Arc::new(Snapshot {
        session: crate::engine::types::SessionView { listen_port: Some(4242), ..Default::default() },
        ..(*app.snap).clone()
    });
    let mut h = harness(app);
    h.run_steps(3);
    press(&mut h, egui::Modifiers::NONE, egui::Key::F1);
    h.get_by_label_contains("Keyboard shortcuts");
    h.get_by_label("Ctrl+Space");
    press(&mut h, egui::Modifiers::NONE, egui::Key::F1);
    assert!(!h.state().extras.shortcuts);
    h.get_by_label_contains("Port 4242").click();
    h.run_steps(3);
    assert!(h.state().settings_draft.as_ref().is_some_and(|d| d.page == super::settings_window::Page::Connection));
}

#[test]
fn the_palette_runs_what_you_type() {
    let (_f, mut app) = three_rows();
    let log = record_commands(&mut app);
    app.selected.insert(InfoHash([2; 20]));
    let mut h = harness(app);
    h.run_steps(3);
    press(&mut h, egui::Modifiers::COMMAND, egui::Key::K);
    assert!(h.state().palette.is_some(), "open");
    h.event(egui::Event::Text("pause".into()));
    h.run_steps(3);
    assert_eq!(h.state().palette.as_ref().unwrap().query, "pause");
    press(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert!(h.state().palette.is_none(), "closed");
    let sent = commands_sent(h.state(), &log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("Pause("), "{sent:?}");
    // Keyboard moves and a torrent by name.
    press(&mut h, egui::Modifiers::COMMAND, egui::Key::K);
    h.event(egui::Event::Text("three".into()));
    h.run_steps(3);
    press(&mut h, egui::Modifiers::NONE, egui::Key::ArrowDown);
    press(&mut h, egui::Modifiers::NONE, egui::Key::ArrowUp);
    press(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert!(h.state().selected.contains(&InfoHash([3; 20])));
    assert_eq!(h.state().selected.len(), 1);
    // Escape closes and changes nothing; while open the list's keys are off.
    press(&mut h, egui::Modifiers::COMMAND, egui::Key::K);
    press(&mut h, egui::Modifiers::NONE, egui::Key::Space);
    press(&mut h, egui::Modifiers::NONE, egui::Key::Escape);
    assert!(h.state().palette.is_none());
    assert_eq!(h.state().selected.len(), 1);
    assert!(commands_sent(h.state(), &log).iter().all(|c| !c.starts_with("Pause")), "Space typed into the palette");
    // Not on top of a dialog.
    h.state_mut().open_speed_limits(vec![InfoHash([1; 20])]);
    h.run_steps(2);
    press(&mut h, egui::Modifiers::COMMAND, egui::Key::K);
    assert!(h.state().palette.is_none());
}

#[test]
fn the_palette_finds_settings_and_filters() {
    let (_f, app) = three_rows();
    let mut h = harness(app);
    h.run_steps(3);
    press(&mut h, egui::Modifiers::COMMAND, egui::Key::K);
    h.event(egui::Event::Text("connection".into()));
    h.run_steps(3);
    press(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert!(h.state().settings_draft.as_ref().is_some_and(|d| d.page == super::settings_window::Page::Connection));
    h.state_mut().settings_draft = None;
    h.run_steps(2);
    press(&mut h, egui::Modifiers::COMMAND, egui::Key::K);
    h.event(egui::Event::Text("uncategorized".into()));
    h.run_steps(3);
    press(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(h.state().prefs.category_filter, super::GroupFilter::None);
}

#[test]
fn saved_views_save_apply_and_delete() {
    let (_f, mut app) = three_rows();
    app.prefs.status_filter = StatusFilter::Seeding;
    app.search = "two".into();
    app.prefs.sort = super::Col::Size;
    let mut h = harness(app);
    h.run_steps(3);
    h.state_mut().modal = Some(super::dialogs::Modal::SaveView { name: "Big ones".into() });
    h.run_steps(3);
    press(&mut h, egui::Modifiers::NONE, egui::Key::Enter);
    assert_eq!(h.state().prefs.views.len(), 1);
    // Elsewhere, then back to it.
    h.state_mut().clear_filters();
    h.state_mut().search.clear();
    h.state_mut().prefs.sort = super::Col::Name;
    h.run_steps(3);
    h.get_by_label("Big ones").click();
    h.run_steps(3);
    assert_eq!(h.state().prefs.status_filter, StatusFilter::Seeding);
    assert_eq!(h.state().search, "two");
    assert_eq!(h.state().prefs.sort, super::Col::Size);
    // Replacing by name, and the context menu.
    h.state_mut().save_view("Big ones");
    assert_eq!(h.state().prefs.views.len(), 1);
    let at = h.get_by_label("Big ones").rect().center();
    press_secondary(&mut h, at);
    h.get_by_label_contains("Delete view").click();
    h.run_steps(3);
    assert!(h.state().prefs.views.is_empty());
}

#[test]
fn the_error_column_shows_the_first_line() {
    let (_f, mut app) = app(
        "error-col",
        vec![
            TorrentView {
                error: Some("Disk is full\nand more detail".into()),
                ..torrent(1, "Alpha", TorrentState::Error)
            },
            torrent(2, "Beta", TorrentState::Seeding),
        ],
    );
    app.prefs.columns.push(super::Col::Error);
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("Disk is full").count(), 2, "under the name and in its column");
    assert!(h.query_by_label_contains("and more detail").is_none());
}

#[test]
fn fit_columns_measures_and_applies() {
    let (_f, app) = three_rows();
    let mut h = harness(app);
    h.run_steps(3);
    let header = h.get_by_label("Ratio").rect().center();
    let before = h.get_by_label("Ratio").rect().width();
    assert!(before > 0.0);
    press_secondary(&mut h, header);
    h.get_by_label("Fit columns").click();
    h.run_steps(3);
    let widths = &h.state().prefs.column_widths;
    assert!(!widths.is_empty());
    assert!(widths.iter().all(|(_, w)| (32.0..=420.0).contains(w)), "{widths:?}");
    assert_eq!(h.state().prefs.columns_fitted, 1);
    h.get_by_label("Reset to defaults").click();
    h.run_steps(3);
    assert!(h.state().prefs.column_widths.is_empty());
}

#[test]
fn double_click_does_what_the_setting_says() {
    use crate::config::DoubleClick;
    let (_f, mut app) =
        app("double", vec![torrent(1, "Alpha", TorrentState::Downloading), torrent(2, "Beta", TorrentState::Paused)]);
    let log = record_commands(&mut app);
    app.prefs.show_details = false;
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().settings.behavior.double_click = DoubleClick::PauseResume;
    h.state_mut().double_click_row(InfoHash([1; 20]));
    h.state_mut().double_click_row(InfoHash([2; 20]));
    let sent = commands_sent(h.state(), &log);
    assert!(sent[0].starts_with("Pause(") && sent[1].starts_with("Resume("), "{sent:?}");
    h.state_mut().settings.behavior.double_click = DoubleClick::Details;
    h.state_mut().double_click_row(InfoHash([1; 20]));
    assert!(h.state().prefs.show_details);
    assert!(commands_sent(h.state(), &log).is_empty());
}

#[test]
fn empty_list_offers_add_actions() {
    let (_f, app) = app("empty", vec![]);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("No torrents yet");
    // Offered both in the toolbar and in the empty state.
    assert!(h.query_all_by_label_contains("Add torrent file").count() >= 2);
    assert!(h.query_all_by_label_contains("Add magnet link").count() >= 2);
}

#[test]
fn toolbar_and_window_controls_are_labeled() {
    let (_f, app) = app("toolbar", vec![]);
    let mut h = harness(app);
    h.run_steps(3);
    for label in ["Add torrent file", "Settings", "Resume", "Pause", "Remove"] {
        assert!(h.query_by_label(label).is_some(), "toolbar button '{label}' is labeled");
    }
}

#[test]
fn clicking_a_row_selects_it_and_shows_details() {
    let (_f, app) =
        app("select", vec![torrent(1, "Alpha", TorrentState::Downloading), torrent(2, "Beta", TorrentState::Seeding)]);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Beta").click();
    h.run_steps(3);
    assert!(h.state().selected.contains(&InfoHash([2; 20])));
    assert!(!h.state().selected.contains(&InfoHash([1; 20])));
    // General tab shows the selected torrent's hash.
    h.get_by_label(&InfoHash([2; 20]).to_hex());
}

#[test]
fn sidebar_filter_hides_other_torrents() {
    let (_f, app) = app(
        "filter",
        vec![
            torrent(1, "Downloading one", TorrentState::Downloading),
            torrent(2, "Seeding one", TorrentState::Seeding),
        ],
    );
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label("Downloading one").is_some());
    h.get_by_label("Seeding").click();
    h.run_steps(3);
    assert_eq!(h.state().prefs.status_filter, StatusFilter::Seeding);
    assert!(h.query_by_label("Downloading one").is_none());
    assert!(h.query_by_label("Seeding one").is_some());
}

#[test]
fn search_filters_and_empty_search_state() {
    let (_f, app) = app(
        "search",
        vec![torrent(1, "Ubuntu ISO", TorrentState::Seeding), torrent(2, "Debian ISO", TorrentState::Seeding)],
    );
    let mut h = harness(app);
    h.state_mut().search = "debian".into();
    h.run_steps(3);
    assert!(h.query_by_label("Ubuntu ISO").is_none());
    assert!(h.query_by_label("Debian ISO").is_some());
    h.state_mut().search = "nothing-matches".into();
    h.run_steps(3);
    h.get_by_label("No matches");
}

#[test]
fn delete_confirmation_defaults_to_keeping_files() {
    let (_f, app) = app("delete", vec![torrent(1, "Gamma", TorrentState::Seeding)]);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().request_delete(vec![InfoHash([1; 20])], false);
    h.run_steps(3);
    h.get_by_label("Remove torrent?");
    let keep = h.get_by_label("Remove from list, keep downloaded files");
    let node = keep.accesskit_node();
    let on = node.is_selected() == Some(true) || matches!(node.toggled(), Some(egui::accesskit::Toggled::True));
    assert!(on, "keeping files is the default");
}

#[test]
fn settings_window_navigation_and_search() {
    let (_f, app) = app("settings", vec![]);
    let mut h = harness(app);
    h.state_mut().open_settings();
    h.run_steps(3);
    for page in [
        "General",
        "Downloads",
        "Connection",
        "Speed",
        "BitTorrent",
        "Queue",
        "Seeding",
        "Feeds",
        "Search",
        "Remote control",
        "Appearance",
        "Playback",
        "Advanced",
    ] {
        assert!(h.query_all_by_label(page).next().is_some(), "settings page '{page}' listed");
    }
    h.get_by_label("Playback").click();
    h.run_steps(3);
    h.get_by_label("Exclusive mode");
    h.get_by_label("Connection").click();
    h.run_steps(3);
    h.get_by_label("Use a SOCKS5 proxy for peer connections");
    h.state_mut().settings_draft.as_mut().unwrap().search = "proxy".into();
    h.run_steps(3);
    assert!(h.query_all_by_label("Appearance").next().is_none(), "search narrows the page list");
}

#[test]
fn magnet_dialog_counts_recognized_links() {
    let (_f, app) = app("magnet", vec![]);
    let mut h = harness(app);
    h.state_mut().modal = Some(super::dialogs::Modal::Magnet {
        text: "magnet:?xt=urn:btih:0101010101010101010101010101010101010101\nnot a link\nhttps://x/y.torrent".into(),
    });
    h.run_steps(3);
    h.get_by_label("Recognized: 2");
}

#[test]
fn first_run_shows_onboarding_and_finishes() {
    let (_f, mut app) = app("onboarding", vec![]);
    app.onboarding = Some(super::onboarding::Onboarding { step: 0 });
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Welcome to Corrent");
    h.get_by_label("Next").click();
    h.run_steps(3);
    h.get_by_label("Pick a look");
    h.get_by_label("Next").click();
    h.run_steps(3);
    h.get_by_label("Open magnet links with Corrent?");
    h.get_by_label("Get started").click();
    h.run_steps(3);
    assert!(h.state().onboarding.is_none());
    assert!(h.state().settings.behavior.handler_prompt_dismissed);
}

#[test]
fn sidebar_sections_collapse() {
    let (_f, app) = app("collapse", vec![torrent(1, "A", TorrentState::Seeding)]);
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label("Uncategorized").is_some());
    h.get_by_label_contains("CATEGORIES").click();
    h.run_steps(3);
    assert!(h.query_by_label("Uncategorized").is_none());
    assert!(h.state().prefs.collapsed.contains(&"categories".to_string()));
}

#[test]
fn activity_column_and_queue_drag() {
    let (_f, mut app) =
        app("drag", vec![torrent(1, "Alpha", TorrentState::Downloading), torrent(2, "Beta", TorrentState::Queued)]);
    app.prefs.columns.push(super::Col::Activity);
    app.prefs.sort = super::Col::Queue;
    app.prefs.sort_asc = true;
    let hist: std::collections::HashMap<InfoHash, Vec<(u32, u32)>> =
        [(InfoHash([1; 20]), (0..40).map(|i| (i * 10, i)).collect())].into_iter().collect();
    let snap = Snapshot { row_history: Arc::new(hist), ..(*app.snap).clone() };
    app.snap = Arc::new(snap);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Activity");
    let from = h.get_by_label("Beta").rect().center();
    let to = h.get_by_label("Alpha").rect().center() - egui::vec2(0.0, 8.0);
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    h.run_steps(2);
    for i in 1..=5 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (i as f32 / 5.0)));
        h.run_steps(1);
    }
    assert_eq!(h.state().queue_drag.as_deref(), Some(&[InfoHash([2; 20])][..]), "dragging Beta");
    h.event(egui::Event::PointerButton {
        pos: to,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    h.run_steps(2);
    assert!(h.state().queue_drag.is_none(), "dropped");
}

#[test]
fn high_contrast_preset_previews_live_and_reverts_on_cancel() {
    let (_f, app) = app("contrast", vec![torrent(1, "Alpha", TorrentState::Downloading)]);
    let mut h = harness(app);
    h.state_mut().open_settings_at(super::settings_window::Page::Appearance);
    h.run_steps(3);
    assert!(!h.state().palette(&h.ctx).high_contrast);
    h.get_by_label("High contrast").click();
    h.run_steps(3);
    assert!(h.state().palette(&h.ctx).high_contrast, "previewed before applying");
    assert_eq!(h.state().settings.appearance.preset, crate::config::PalettePreset::Corrent, "not saved yet");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(!h.state().palette(&h.ctx).high_contrast, "cancel restores the palette");
}

#[test]
fn icon_buttons_have_accessible_names() {
    let (_f, app) = app("a11y", vec![torrent(1, "Alpha", TorrentState::Downloading)]);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Alpha").click();
    h.run_steps(3);
    for name in ["Hide details", "Open folder", "Copy"] {
        assert!(h.query_all_by_label(name).next().is_some(), "button '{name}' has a name");
    }
}

#[test]
fn when_done_counts_down_after_downloads_finish_and_can_be_cancelled() {
    use crate::integration::power::WhenDone;
    let (_f, app) = app("whendone", vec![torrent(1, "Alpha", TorrentState::Downloading)]);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().set_when_done(WhenDone::Sleep);
    h.run_steps(2);
    assert!(h.state().when_done.countdown.is_none(), "still downloading");
    let app = h.state_mut();
    app.snap = Arc::new(Snapshot {
        torrents: vec![torrent(1, "Alpha", TorrentState::Seeding)],
        generation: 2,
        ..Default::default()
    });
    h.run_steps(3);
    assert!(h.state().when_done.countdown.is_some(), "countdown started");
    h.get_by_label("All downloads finished");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().when_done.countdown.is_none());
    assert_eq!(h.state().when_done.action, WhenDone::Nothing, "cancel clears the action");
}

/// Scale check (A9): 5,000 torrents. Run with
/// `cargo test --release perf_5000 -- --ignored --nocapture`.
#[test]
#[ignore]
fn perf_5000_torrents() {
    use std::time::Instant;
    let states = [
        TorrentState::Downloading,
        TorrentState::Seeding,
        TorrentState::Paused,
        TorrentState::Stalled,
        TorrentState::Queued,
    ];
    let views: Vec<TorrentView> = (0..5000u32)
        .map(|i| {
            let mut h = [0u8; 20];
            h[..4].copy_from_slice(&i.to_le_bytes());
            TorrentView {
                hash: InfoHash(h),
                name: format!("Some.Linux.Distro.{i}.amd64.iso"),
                state: states[i as usize % states.len()],
                size: 1 << 30,
                done: (i as u64 * 7919) % (1 << 30),
                progress: (i % 100) as f32 / 100.0,
                down_bps: (i as u64 % 13) * 1000,
                up_bps: (i as u64 % 7) * 1000,
                category: (i % 3 == 0).then(|| format!("cat{}", i % 10)),
                tags: if i % 4 == 0 { vec!["a".into(), "b".into()] } else { vec![] },
                trackers: vec![format!("udp://tracker{}.example.org:1337/announce", i % 20)].into(),
                save_path: PathBuf::from("C:/Downloads/Corrent"),
                content_path: PathBuf::from(format!("C:/Downloads/Corrent/file{i}")),
                added_at: i as i64,
                queue_pos: i,
                has_metadata: true,
                ..Default::default()
            }
        })
        .collect();
    let snap = Snapshot { torrents: views, generation: 1, ..Default::default() };

    let t = Instant::now();
    for _ in 0..20 {
        std::hint::black_box(snap.clone());
    }
    println!("snapshot clone: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 20.0);

    let (_fx, mut a) = app("perf", Vec::new());
    a.snap = Arc::new(snap.clone());
    let t = Instant::now();
    for g in 0..20 {
        let mut s = (*a.snap).clone();
        s.generation = 100 + g;
        a.snap = Arc::new(s);
        std::hint::black_box(a.visible_rows().len());
    }
    println!("snapshot clone + visible_rows: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 20.0);
    let t = Instant::now();
    for _ in 0..20 {
        a.counts.update(&a.snap);
    }
    println!("sidebar counts: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 20.0);

    let mut h = harness(a);
    for _ in 0..3 {
        h.step();
    }
    let frames = 30;
    let t = Instant::now();
    for g in 0..frames {
        let app = h.state_mut();
        let mut s = (*app.snap).clone();
        s.generation = 1000 + g;
        app.snap = Arc::new(s);
        h.step();
    }
    println!(
        "frame with a new snapshot (incl. kittest/AccessKit overhead): {:.2} ms",
        t.elapsed().as_secs_f64() * 1000.0 / frames as f64
    );
    let t = Instant::now();
    for _ in 0..frames {
        h.step();
    }
    println!("frame, unchanged snapshot: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / frames as f64);
}

/// Scale check: the context menu with 5,000 selected. Run with
/// `cargo test perf_context_menu -- --ignored --nocapture`.
#[test]
#[ignore]
fn perf_context_menu_5k_selected() {
    let views: Vec<TorrentView> = (0..5000u32)
        .map(|i| {
            let mut h = [0u8; 20];
            h[..4].copy_from_slice(&i.to_le_bytes());
            TorrentView { hash: InfoHash(h), queue_pos: i, name: format!("Torrent {i}"), ..Default::default() }
        })
        .collect();
    let (_f, mut app) = app("perf-menu", views);
    app.selected = app.snap.torrents.iter().map(|t| t.hash).collect();
    let mut h = harness(app);
    h.run_steps(3);
    let at = h.get_by_label("Torrent 1").rect().center();
    press_secondary(&mut h, at);
    assert!(h.query_by_label_contains("Force start").is_some());
    let t = std::time::Instant::now();
    for _ in 0..30 {
        h.step();
    }
    println!("frame with the menu open: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 30.0);
}

#[test]
fn streaming_status_bar_and_window() {
    use crate::engine::types::{SessionView, StreamState, StreamView};
    let (_f, mut app) = app("streams", vec![torrent(1, "Sintel", TorrentState::Downloading)]);
    let stream = |id, state| StreamView {
        id,
        hash: InfoHash([1; 20]),
        torrent_name: "Sintel".into(),
        file_name: "Sintel/sintel.mkv".into(),
        file_len: 1 << 30,
        client: "127.0.0.1".into(),
        player: "VLC 3.0.20".into(),
        user_agent: "VLC/3.0.20 LibVLC/3.0.20".into(),
        state,
        connections: 1,
        requests: 3,
        served: 200 << 20,
        rate_bps: 2 << 20,
        position: 300 << 20,
        buffered_ahead: Some(40 << 20),
        availability: vec![255; 60].into_iter().chain(vec![0; 60]).collect(),
        ..Default::default()
    };
    app.snap = Arc::new(Snapshot {
        session: SessionView {
            stream: Some((5000, "tok".into())),
            streams: vec![stream(1, StreamState::Ended), stream(2, StreamState::Buffering)],
            stream_slots: (1, 3),
            ..Default::default()
        },
        ..(*app.snap).clone()
    });
    let mut h = harness(app);
    h.run_steps(3);
    // Only the active stream counts in the status bar.
    h.get_by_label_contains("Streaming to 1 player").click();
    h.run_steps(3);
    assert!(h.state().extras.streams, "the chip opens the Streaming window");
    h.get_by_label("Server on 127.0.0.1:5000");
    h.get_by_label("1 of 3 slots in use");
    h.get_by_label("Buffering");
    h.get_by_label("Ended");
    assert_eq!(h.query_all_by_label("VLC 3.0.20").count(), 2);
    h.get_by_label("40.0 MiB buffered ahead");
    // Active streams can be stopped, ended ones played again.
    assert_eq!(h.query_all_by_label_contains("Stop").count(), 1);
    assert_eq!(h.query_all_by_label_contains("Play again").count(), 1);
    assert_eq!(h.query_all_by_label_contains("Copy link").count(), 2);

    // Empty state.
    let app = h.state_mut();
    app.snap = Arc::new(Snapshot { session: SessionView::default(), ..(*app.snap).clone() });
    h.run_steps(3);
    h.get_by_label("Nothing is streaming");
    assert!(h.query_by_label_contains("Streaming to 1 player").is_none());
}

/// Steps the app (its per-frame logic included) until `done` or a timeout.
fn step_until(
    h: &mut Harness<'static, CorrentApp>,
    what: &str,
    done: impl Fn(&mut Harness<'static, CorrentApp>) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !done(h) {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        let ctx = h.ctx.clone();
        h.state_mut().media_tick(&ctx);
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

/// The media pages against the in-process server: a photo library (no libmpv needed) shows on
/// Home, a card opens its page, and in TV mode the arrow keys move the focus between cards.
/// Home rows wrap instead of scrolling sideways: at any width every card is inside the window,
/// and a long row offers "See all".
#[test]
fn home_rows_wrap_within_the_window() {
    let (f, mut app) = app("media-wrap", vec![]);
    let photos = f.dir.join("Photos/Lots");
    std::fs::create_dir_all(&photos).unwrap();
    let names: Vec<String> = (0..30).map(|i| format!("pic{i:02}")).collect();
    for (i, name) in names.iter().enumerate() {
        let c = [(i * 8) as u8, 100, 200 - (i * 5) as u8];
        image::RgbImage::from_pixel(64, 36, image::Rgb(c)).save(photos.join(format!("{name}.png"))).unwrap();
    }
    app.main_view = super::feeds::MainView::Media;
    let mut h = harness_sized(app, egui::vec2(700.0, 900.0));
    step_until(&mut h, "the in-process server", |h| h.state().media.client.is_some());
    let client = h.state().media.client.clone().unwrap();
    let rt = f.rt.as_ref().unwrap();
    let lib: corrent_proto::library::Library = rt
        .block_on(client.send(
            reqwest::Method::POST,
            "/api/v1/libraries",
            &serde_json::json!({ "name": "Photos", "kind": "photos", "folders": [f.dir.join("Photos")] }),
        ))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let page: serde_json::Value = rt.block_on(client.get(&format!("/api/v1/items?library_id={}", lib.id))).unwrap();
        if page["total"] == 30 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "scan: {page}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    h.state_mut().media.invalidate();
    step_until(&mut h, "the home rows", |h| h.query_by_label_contains("Recently added in Photos").is_some());
    h.run_steps(3);
    let width = h.ctx.content_rect().width();
    let mut seen = 0;
    // (The newest also heads the page, in the hero band.)
    for name in &names {
        for node in h.query_all_by_label(name) {
            seen += 1;
            assert!(node.rect().max.x <= width, "{name} at {:?} in a {width} wide window", node.rect());
        }
    }
    assert!(seen >= 2, "cards shown: {seen}");
    assert!(seen < names.len(), "a long row is cut to a couple of rows");
    h.get_by_label_contains("See all").click();
    h.run_steps(3);
    assert!(matches!(h.state().media.page, Some(super::media::Page::Library(_))), "{:?}", h.state().media.page);
}

#[test]
fn media_pages_browse_a_library_and_tv_mode_moves_focus() {
    let (f, mut app) = app("media", vec![]);
    let photos = f.dir.join("Photos/Trip");
    std::fs::create_dir_all(&photos).unwrap();
    for (name, c) in [("beach", [200, 120, 40]), ("forest", [20, 140, 60]), ("harbour", [30, 60, 160])] {
        image::RgbImage::from_pixel(64, 48, image::Rgb(c)).save(photos.join(format!("{name}.png"))).unwrap();
    }
    app.main_view = super::feeds::MainView::Media;
    let mut h = harness(app);
    step_until(&mut h, "the in-process server", |h| h.state().media.client.is_some());
    let client = h.state().media.client.clone().unwrap();
    let rt = f.rt.as_ref().unwrap();
    let lib: corrent_proto::library::Library = rt
        .block_on(client.send(
            reqwest::Method::POST,
            "/api/v1/libraries",
            &serde_json::json!({ "name": "Photos", "kind": "photos", "folders": [f.dir.join("Photos")] }),
        ))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let page: serde_json::Value = rt.block_on(client.get(&format!("/api/v1/items?library_id={}", lib.id))).unwrap();
        if page["total"] == 3 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "scan: {page}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    h.state_mut().media.invalidate();
    step_until(&mut h, "the home rows", |h| h.query_by_label("beach").is_some());
    assert!(h.query_by_label_contains("Recently added in Photos").is_some());

    // TV mode: the first card has the focus, the right arrow moves it to the next one.
    h.state_mut().set_tv(true);
    step_until(&mut h, "a focused card", |h| h.state().ctx.memory(|m| m.focused()).is_some());
    let first = h.state().ctx.memory(|m| m.focused());
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(3);
    let second = h.state().ctx.memory(|m| m.focused());
    assert!(second.is_some() && second != first, "focus moved: {first:?} → {second:?}");
    // Enter opens the focused item; Escape goes back home.
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(matches!(h.state().media.page, Some(super::media::Page::Item(_))), "{:?}", h.state().media.page);
    h.key_press(egui::Key::Escape);
    let ctx = h.ctx.clone();
    h.state_mut().tv_tick(&ctx);
    h.run_steps(2);
    // TV settings: size and screensaver change from big buttons.
    h.get_by_label_contains("Settings").click();
    h.run_steps(3);
    assert_eq!(h.state().media.page, Some(super::media::Page::TvSettings));
    h.get_by_label("175%").click();
    h.get_by_label("Never").click();
    h.run_steps(3);
    assert_eq!(h.state().settings.appearance.tv_scale, 1.75);
    assert_eq!(h.state().settings.appearance.tv_screensaver_min, 0);
    h.get_by_label_contains("Leave TV mode").click();
    h.run_steps(2);
    assert!(!h.state().tv.on);
}

/// Scale check (U2): a 50,000-item library grid scrolls within the frame budget. Run with
/// `cargo test --release perf_50k_grid -- --ignored --nocapture`.
#[test]
#[ignore]
fn perf_50k_grid() {
    use corrent_proto::library::{Item, ItemKind};
    use std::time::Instant;
    let (_f, mut app) = app("perf-grid", vec![]);
    app.main_view = super::feeds::MainView::Media;
    // A client to nowhere: artwork requests fail quietly, as with a slow server.
    app.media.client = Some(super::media::client::MediaClient::new("http://127.0.0.1:9", "t", None).unwrap());
    let items: Vec<Item> = (0..50_000)
        .map(|i| Item {
            id: i,
            library_id: 1,
            kind: ItemKind::Movie,
            parent_id: None,
            title: format!("Movie number {i}"),
            year: Some(1950 + (i % 70) as i32),
            index: None,
            runtime_ms: Some(5_400_000),
            context: Vec::new(),
            images: Vec::new(),
            state: Default::default(),
            added_at: i,
            child_count: None,
            partial: false,
            missing: false,
            grandparent_id: None,
            parent_index: None,
            work: None,
        })
        .collect();
    app.media.fill_grid(1, items);
    app.media.page = Some(super::media::Page::Library(1));
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label("Movie number 0").is_some(), "the grid is drawn");
    // The pointer over the grid, so the wheel scrolls it.
    h.event(egui::Event::PointerMoved(egui::pos2(700.0, 400.0)));
    let mut times = Vec::new();
    for frame in 0..200 {
        // Scroll down steadily, with a long fling now and then.
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -if frame % 50 == 0 { 20_000.0 } else { 400.0 }),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        });
        let t = Instant::now();
        h.step();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    assert!(h.query_by_label("Movie number 0").is_none(), "scrolled away from the top");
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = times[times.len() / 2];
    let p99 = times[times.len() * 99 / 100];
    println!("50k grid: frame p50 {p50:.2} ms, p99 {p99:.2} ms");
    assert!(p99 < 16.0, "frame p99 {p99:.2} ms");
}

#[test]
fn right_clicking_a_card_shows_the_item_menu() {
    use corrent_proto::library::{Item, ItemKind};
    let (_f, mut app) = app("card-menu", vec![]);
    app.main_view = super::feeds::MainView::Media;
    // A client to nowhere: the menu's lookups (playlists, provider ids) fail quietly.
    app.media.client = Some(super::media::client::MediaClient::new("http://127.0.0.1:9", "t", None).unwrap());
    let movie = |i: i64| Item {
        id: i,
        library_id: 1,
        kind: ItemKind::Movie,
        parent_id: None,
        title: format!("Movie number {i}"),
        year: Some(2000),
        index: None,
        runtime_ms: Some(5_400_000),
        context: Vec::new(),
        images: Vec::new(),
        state: Default::default(),
        added_at: i,
        child_count: None,
        partial: false,
        missing: false,
        grandparent_id: None,
        parent_index: None,
        work: None,
    };
    app.media.fill_grid(1, (0..3).map(movie).collect());
    app.media.page = Some(super::media::Page::Library(1));
    let mut h = harness(app);
    h.run_steps(3);
    assert!(h.query_by_label_contains("Identify").is_none(), "no menu yet");
    let at = h.get_by_label("Movie number 1").rect().center();
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
    for entry in [
        "Play",
        "Add to playlist",
        "Mark as played",
        "Add to favorites",
        "Find subtitles",
        "Identify",
        "Refresh metadata",
        "IMDb / TMDB",
        "Copy link",
    ] {
        assert!(h.query_all_by_label_contains(entry).next().is_some(), "{entry} in the menu");
    }
    // Marking it played shows at once: the card doesn't wait for the server (here: nowhere).
    h.get_by_label_contains("Mark as played").click();
    h.run_steps(2);
    let state = |h: &Harness<'_, CorrentApp>, n| h.state().media.grid_item(1, n).map(|i| i.state.played);
    assert_eq!((state(&h, 0), state(&h, 1)), (Some(false), Some(true)));
}

#[test]
fn the_performance_window_shows_conversions_and_the_load() {
    use corrent_proto::library::{CastDevice, CastStatus, PlaybackSession, PlaybackStats};
    let (_f, mut app) = app("performance", vec![]);
    app.media.client = Some(super::media::client::MediaClient::new("http://127.0.0.1:9", "t", None).unwrap());
    let session = PlaybackSession {
        id: "s1".into(),
        user: "ayse".into(),
        title: "Sintel".into(),
        item_id: Some(1),
        encoder: "libx264".into(),
        video: true,
        segments: 200,
        produced: 12,
        idle_secs: 0,
        height: Some(720),
        video_bitrate: Some(4_000_000),
        audio_bitrate: Some(192_000),
        fps: Some(24.0),
        encoding: true,
        speed: 0.6,
        ahead_secs: 0.0,
        position_secs: Some(48.0),
        sent_bytes: 24_000_000,
    };
    let tv = CastStatus {
        device: CastDevice {
            id: "dlna-1".into(),
            name: "Living room".into(),
            kind: "dlna".into(),
            ..Default::default()
        },
        state: "playing".into(),
        title: "Big Buck Bunny".into(),
        position_ms: 65_000,
        duration_ms: Some(600_000),
        ..Default::default()
    };
    app.media.performance.show_for_test(PlaybackStats {
        sessions: vec![session],
        casts: vec![tv],
        cpu_percent: 93.0,
        cores: 8,
        memory_used: 4 << 30,
        memory_total: 16 << 30,
        encoder: Some("libx264".into()),
        max_sessions: 3,
    });
    let mut h = harness(app);
    h.run_steps(3);
    for label in [
        "Streaming performance",
        "93%",
        "8 cores",
        "1 of 3 conversions",
        "Encoder in use: libx264",
        "Sintel",
        "720p · 4.0 Mbit/s video · 192 kbit/s audio",
        "0.6× · 14 fps",
        "The server can’t convert this fast enough",
        "Living room",
        "Playing · 1:05 / 10:00",
    ] {
        assert!(h.query_all_by_label_contains(label).next().is_some(), "{label}");
    }
}

#[test]
fn a_library_page_has_filter_and_sort_buttons() {
    use corrent_proto::library::{ItemFilter, Watch};
    let (_f, mut app) = app("lib-filters", vec![]);
    app.main_view = super::feeds::MainView::Media;
    app.media.client = Some(super::media::client::MediaClient::new("http://127.0.0.1:9", "t", None).unwrap());
    app.media.fill_grid(1, Vec::new());
    app.media.page = Some(super::media::Page::Library(1));
    app.set_media_filter(Some(1), ItemFilter { watch: Some(Watch::Played), ..Default::default() });
    let mut h = harness(app);
    h.run_steps(3);
    // Buttons, not a drop-down: every choice is on the page.
    for label in ["All", "Unplayed", "In progress", "Played", "Favorites", "Date added", "Year", "Last watched"] {
        assert!(h.query_all_by_label_contains(label).next().is_some(), "{label}");
    }
    assert!(h.query_by_label_contains("Nothing matches these filters").is_some(), "an empty result says why");
    // Turning the filter off asks for the list again.
    h.get_by_label_contains("Clear filters").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains("Clear filters").is_none());
    assert!(h.query_by_label_contains("Nothing matches these filters").is_none());
}

#[test]
fn saving_settings_never_waits_on_the_disk() {
    let (f, mut app) = app("slow-save", vec![]);
    // Every write under this test's folder takes 3 s.
    corrent_core::faults::set_fs_delay(&f.dir, std::time::Duration::from_secs(3));
    app.settings.speed.download_limit = 123;
    let t = std::time::Instant::now();
    app.save_settings();
    assert!(t.elapsed() < std::time::Duration::from_millis(500), "the UI waited {:?}", t.elapsed());
    let mut h = harness(app);
    let t = std::time::Instant::now();
    h.run_steps(5);
    assert!(t.elapsed() < std::time::Duration::from_secs(2), "frames waited {:?}", t.elapsed());
    // It still reaches the disk.
    let file = h.state().paths.settings_file();
    assert!(corrent_core::writer::global().flush(&file, std::time::Duration::from_secs(10)));
    corrent_core::faults::clear(&f.dir);
    assert!(std::fs::read_to_string(&file).unwrap().contains("download_limit = 123"));
}

#[test]
fn rows_from_an_older_snapshot_never_index_past_a_shorter_one() {
    // STABILITY.md D12: an engine restart used to start the generation again at 0, so a cached
    // row list could be reused against a shorter torrent list.
    let five = (1..=5).map(|n| torrent(n, &format!("T{n}"), TorrentState::Seeding)).collect();
    let (_f, app) = app("stale-rows", five);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("T5").click();
    h.run_steps(2);
    let two = (1..=2).map(|n| torrent(n, &format!("T{n}"), TorrentState::Seeding)).collect();
    h.state_mut().snap = Arc::new(Snapshot { torrents: two, generation: 1, ..Default::default() });
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(3);
    assert!(h.query_by_label("T1").is_some());
}

/// "Add to library…": the dialog lists the video libraries and the four ways; moving the files
/// out is only offered once the download has finished.
#[test]
fn add_to_library_dialog_offers_the_ways_in() {
    let (f, mut app) = app(
        "add-to-lib",
        vec![
            torrent(1, "Sintel.2010.1080p", TorrentState::Seeding),
            torrent(2, "Half.Done", TorrentState::Downloading),
        ],
    );
    app.main_view = super::feeds::MainView::Torrents;
    let mut h = harness(app);
    step_until(&mut h, "the in-process server", |h| h.state().media.client.is_some());
    let client = h.state().media.client.clone().unwrap();
    let rt = f.rt.as_ref().unwrap();
    let movies = f.dir.join("Movies");
    std::fs::create_dir_all(&movies).unwrap();
    let _: corrent_proto::library::Library = rt
        .block_on(client.send(
            reqwest::Method::POST,
            "/api/v1/libraries",
            &serde_json::json!({ "name": "Films", "kind": "movies", "folders": [movies] }),
        ))
        .unwrap();
    h.state_mut().media.invalidate();
    step_until(&mut h, "the libraries", |h| !h.state().media.libraries().is_empty());
    // Finished: every way, moving the files out by default.
    h.state_mut().open_add_to_library(InfoHash([1; 20]));
    h.run_steps(3);
    h.get_by_label_contains("Films  —");
    for way in ["Move into the library", "Link into the library", "Copy into the library", "Move the whole download"] {
        h.get_by_label(way);
    }
    assert!(matches!(
        &h.state().modal,
        Some(super::dialogs::Modal::AddToLibrary(d)) if d.action == corrent_proto::library::ImportAction::MoveOut
    ));
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(h.state().modal.is_none());
    // Still downloading: only the whole download can move.
    h.state_mut().open_add_to_library(InfoHash([2; 20]));
    h.run_steps(3);
    assert_eq!(h.query_all_by_label_contains("Once the download has finished").count(), 3, "three ways wait");
    assert!(matches!(
        &h.state().modal,
        Some(super::dialogs::Modal::AddToLibrary(d)) if d.action == corrent_proto::library::ImportAction::MoveDownload
    ));
}

/// Settings → Metadata lists the providers of the app's own server, says which need a key and
/// saves one there.
#[test]
fn metadata_settings_list_providers_and_save_a_key() {
    let (_f, mut app) = app("metadata-settings", vec![]);
    app.main_view = super::feeds::MainView::Media;
    let mut h = harness(app);
    step_until(&mut h, "the in-process server", |h| h.state().media.client.is_some());
    h.state_mut().open_settings_at(super::settings_window::Page::Metadata);
    step_until(&mut h, "the providers", |h| h.query_by_label_contains("The Movie Database").is_some());
    assert!(h.query_all_by_label("Needs an API key").count() >= 1, "TMDB has no key yet");
    assert!(h.query_by_label_contains("Example").is_none(), "test plugins aren't listed");
    // Type a key for TMDB and save it: TMDB is then ready.
    h.state_mut().media.providers.dev_type("tmdb", "api_key", "0123456789abcdef");
    h.run_steps(2);
    // (Below the settings window's fold: clicked the way a screen reader would.)
    h.get_by_label("Save").click_accesskit();
    step_until(&mut h, "the saved key", |h| h.query_by_label_contains("looked up again").is_some());
    step_until(&mut h, "TMDB ready", |h| {
        h.query_all_by_label("Needs an API key").count() == 0 || h.query_all_by_label("Ready").next().is_some()
    });
}

/// Settings → Playback saves casting on the server this app hosts: a typed device is offered, and
/// the server's file keeps what the app only forces on it.
#[test]
fn casting_settings_are_saved_on_the_hosted_server() {
    let (f, mut app) = app("cast-settings", vec![]);
    app.main_view = super::feeds::MainView::Media;
    let mut h = harness(app);
    step_until(&mut h, "the in-process server", |h| h.state().media.client.is_some());
    h.state_mut().open_settings_at(super::settings_window::Page::Playback);
    step_until(&mut h, "the casting settings", |h| h.query_by_label_contains("Allow casting").is_some());
    h.state_mut().media.cast_settings.dev_type_devices("Bedroom=192.168.1.20");
    h.run_steps(2);
    h.get_by_label("Save").click_accesskit();
    step_until(&mut h, "the saved settings", |h| h.query_by_label_contains("Saved.").is_some());
    let file = std::fs::read_to_string(f.dir.join("data/server.toml")).unwrap();
    assert!(file.contains("Bedroom=192.168.1.20"), "{file}");
    assert!(!file.contains("127.0.0.1"), "the app's own address isn't a setting: {file}");
    // Something this server can't use isn't saved.
    h.state_mut().media.cast_settings.dev_type_devices("8.8.8.8");
    h.run_steps(2);
    h.get_by_label("Save").click_accesskit();
    step_until(&mut h, "the refusal", |h| h.query_by_label_contains("not a device on this network").is_some());
    let file = std::fs::read_to_string(f.dir.join("data/server.toml")).unwrap();
    assert!(!file.contains("8.8.8.8"), "{file}");
}

/// Identify… searches the providers for the item; without any (no keys) it says how to get one.
#[test]
fn identify_dialog_searches_and_explains_missing_keys() {
    let (f, mut app) = app("identify", vec![]);
    let movies = f.dir.join("Movies/Sintel (2010)");
    std::fs::create_dir_all(&movies).unwrap();
    std::fs::write(movies.join("Sintel.2010.mkv"), b"not really a movie").unwrap();
    app.main_view = super::feeds::MainView::Media;
    let mut h = harness(app);
    step_until(&mut h, "the in-process server", |h| h.state().media.client.is_some());
    let client = h.state().media.client.clone().unwrap();
    let rt = f.rt.as_ref().unwrap();
    let lib: corrent_proto::library::Library = rt
        .block_on(client.send(
            reqwest::Method::POST,
            "/api/v1/libraries",
            &serde_json::json!({ "name": "Films", "kind": "movies", "folders": [f.dir.join("Movies")] }),
        ))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let id = loop {
        let page: serde_json::Value = rt.block_on(client.get(&format!("/api/v1/items?library_id={}", lib.id))).unwrap();
        if let Some(id) = page["items"][0]["id"].as_i64() {
            break id;
        }
        assert!(std::time::Instant::now() < deadline, "scan: {page}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    h.state_mut().media.dev_open_item(id);
    step_until(&mut h, "the item page", |h| h.query_by_label_contains("Identify…").is_some());
    h.get_by_label_contains("Identify…").click();
    step_until(&mut h, "the search", |h| h.query_by_label_contains("Nothing found").is_some());
    // Clicked until it closes: a click while the modal is still opening can be lost (under a
    // loaded gate).
    step_until(&mut h, "the dialog to close", |h| {
        if let Some(b) = h.query_by_role_and_label(egui::Role::Button, "Close") {
            b.click();
        }
        h.query_by_label_contains("Nothing found").is_none()
    });
}

/// An item's page wraps: a long synopsis is running text over several lines, at most a comfortable
/// measure wide, and neither it nor the last button leaves the window, wide or narrow.
#[test]
fn item_page_wraps_a_long_synopsis_and_its_buttons() {
    let sentence = "A lonely girl nurses a wounded young dragon back to health and sets out to find it again. ";
    for (name, width) in [("item-wrap-wide", 1280.0), ("item-wrap-narrow", 760.0)] {
        let (f, mut app) = app(name, vec![]);
        let movies = f.dir.join("Movies/Sintel (2010)");
        std::fs::create_dir_all(&movies).unwrap();
        std::fs::write(movies.join("movie.mkv"), b"not really a movie").unwrap();
        std::fs::write(
            movies.join("movie.nfo"),
            format!(
                "<movie><title>Sintel</title><year>2010</year><plot>{}</plot><genre>Fantasy</genre>{}</movie>",
                sentence.repeat(8),
                (1..=12)
                    .map(|n| format!("<actor><name>Actor {n}</name><role>Role {n}</role></actor>"))
                    .collect::<String>()
            ),
        )
        .unwrap();
        app.main_view = super::feeds::MainView::Media;
        let mut h = harness_sized(app, egui::vec2(width, 800.0));
        step_until(&mut h, "the in-process server", |h| h.state().media.client.is_some());
        let client = h.state().media.client.clone().unwrap();
        let rt = f.rt.as_ref().unwrap();
        let lib: corrent_proto::library::Library = rt
            .block_on(client.send(
                reqwest::Method::POST,
                "/api/v1/libraries",
                &serde_json::json!({ "name": "Films", "kind": "movies", "folders": [f.dir.join("Movies")] }),
            ))
            .unwrap();
        // Listed with its synopsis: the .nfo is read after the item appears.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let id = loop {
            let page: serde_json::Value =
                rt.block_on(client.get(&format!("/api/v1/items?library_id={}", lib.id))).unwrap();
            if let Some(id) = page["items"][0]["id"].as_i64() {
                let d: serde_json::Value = rt.block_on(client.get(&format!("/api/v1/items/{id}"))).unwrap();
                if d["overview"].as_str().is_some_and(|o| o.contains("dragon")) {
                    break id;
                }
            }
            assert!(std::time::Instant::now() < deadline, "scan: {page}");
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        h.state_mut().media.dev_open_item(id);
        step_until(&mut h, "the synopsis", |h| h.query_by_label_contains("wounded young dragon").is_some());
        h.run_steps(3);
        let text = h.get_by_label_contains("wounded young dragon").rect();
        assert!(text.height() > 60.0, "{name}: several lines, not one: {text:?}");
        assert!(text.width() <= crate::ui::widgets::PROSE_MEASURE + 1.0, "{name}: a readable measure: {text:?}");
        assert!(text.right() <= width, "{name}: inside the window: {text:?}");
        let last = h.get_by_label_contains("Remove from library…").rect();
        assert!(last.right() <= width, "{name}: the last button is on a row that fits: {last:?}");
        let cast = h.get_by_label("Actor 12").rect();
        assert!(cast.right() <= width, "{name}: the cast wraps onto rows that fit: {cast:?}");
    }
}

/// Media → AI agent: how to connect, and a proposal an agent made, approved from the page.
#[test]
fn agent_page_shows_a_proposal_and_approves_it() {
    let (f, mut app) = app("agent-page", vec![]);
    let movies = f.dir.join("Movies/Sintl (2010)");
    std::fs::create_dir_all(&movies).unwrap();
    std::fs::write(movies.join("Sintl.2010.mkv"), b"not really a movie").unwrap();
    app.main_view = super::feeds::MainView::Media;
    let mut h = harness(app);
    step_until(&mut h, "the in-process server", |h| h.state().media.client.is_some());
    let client = h.state().media.client.clone().unwrap();
    let rt = f.rt.as_ref().unwrap();
    let lib: corrent_proto::library::Library = rt
        .block_on(client.send(
            reqwest::Method::POST,
            "/api/v1/libraries",
            &serde_json::json!({ "name": "Films", "kind": "movies", "folders": [f.dir.join("Movies")] }),
        ))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let id = loop {
        let page: serde_json::Value = rt.block_on(client.get(&format!("/api/v1/items?library_id={}", lib.id))).unwrap();
        if let Some(id) = page["items"][0]["id"].as_i64() {
            break id;
        }
        assert!(std::time::Instant::now() < deadline, "scan: {page}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    // What an agent would send.
    let call = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "propose_details", "arguments": { "item_id": id, "title": "Sintel", "reason": "typo" } } });
    let r: serde_json::Value = rt.block_on(client.send(reqwest::Method::POST, "/api/v1/mcp", &call)).unwrap();
    assert_eq!(r["result"]["isError"], false, "{r}");
    h.state_mut().open_media_page(super::media::Page::Agent);
    step_until(&mut h, "the proposal", |h| h.query_by_label_contains("Sintel").is_some());
    h.get_by_label_contains("claude mcp add corrent");
    h.get_by_label_contains("Approve").click();
    step_until(&mut h, "approved", |h| h.query_by_label_contains("Nothing to decide").is_some());
    let d: serde_json::Value = rt.block_on(client.get(&format!("/api/v1/items/{id}"))).unwrap();
    assert_eq!(d["title"], "Sintel");
}

fn found_server(id: &str, name: &str, ip: &str) -> corrent_server::discovery::Found {
    corrent_server::discovery::Found {
        advert: corrent_server::discovery::Advert {
            id: id.into(),
            name: name.into(),
            version: "1".into(),
            fingerprint: "00112233445566778899aabbccddeeff".into(),
            https: true,
            port: 8443,
        },
        addrs: vec![ip.parse().unwrap()],
    }
}

/// A new server on the network: one notice, Connect… opens the dialog with its address (not
/// its fingerprint), and it isn't shown again this session.
#[test]
fn a_new_server_on_the_network_is_offered_once() {
    let (_f, app) = app("found-new", vec![]);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().discovery_found(found_server("ab12cd34ef56", "Home", "192.168.1.20"));
    h.state_mut().discovery_found(found_server("ab12cd34ef56", "Home", "192.168.1.20"));
    h.run_steps(2);
    assert_eq!(h.query_all_by_label_contains("“Home” is on this network").count(), 1);
    h.get_by_label("Connect…").click();
    h.run_steps(2);
    let d = h.state().connect.as_ref().expect("the Connect dialog");
    assert_eq!(d.address(), "https://192.168.1.20:8443");
    h.state_mut().connect = None;
    h.state_mut().discovery_found(found_server("ab12cd34ef57", "Office", "192.168.1.21"));
    h.run_steps(2);
    assert!(h.query_by_label_contains("is on this network").is_none(), "once per session");
}

#[test]
fn dont_ask_again_turns_the_search_off() {
    let (_f, mut app) = app("found-never", vec![]);
    app.settings.behavior.find_servers = true;
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().discovery_found(found_server("ab12cd34ef56", "Home", "192.168.1.20"));
    h.state_mut().discovery_found(found_server("ab12cd34ef58", "Attic", "192.168.1.22"));
    h.run_steps(2);
    h.get_by_label_contains("2 Corrent servers are on this network");
    h.get_by_label("Don't ask again").click();
    h.run_steps(2);
    assert!(!h.state().settings.behavior.find_servers);
    assert!(h.query_by_label_contains("on this network").is_none());
}

/// The server the app left because it couldn't be reached answers again: offered, and Switch
/// uses it (Keep forgets it).
#[test]
fn the_server_left_behind_is_offered_again() {
    let (_f, mut app) = app("found-back", vec![]);
    let entry = crate::link::ServerEntry {
        id: "ab12cd34ef56".into(),
        name: "Home".into(),
        url: "https://192.0.2.10:8443".into(),
        ..Default::default()
    };
    app.servers.upsert(entry.clone());
    app.servers.fallback = Some(entry.key());
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().discovery_offer(entry.clone());
    h.run_steps(2);
    h.get_by_label_contains("“Home” is reachable again");
    h.get_by_label("Keep this computer's engine").click();
    h.run_steps(2);
    assert_eq!(h.state().servers.fallback, None);
    assert!(h.query_by_label_contains("is reachable again").is_none());
    h.state_mut().servers.fallback = Some(entry.key());
    h.state_mut().discovery_offer(entry.clone());
    h.run_steps(2);
    h.get_by_label("Switch to it").click();
    h.run_steps(2);
    assert_eq!(h.state().servers.active, Some(entry.key()));
    assert_eq!(h.state().servers.fallback, None);
    assert!(h.state().server.is_some());
}

/// A moved server is believed only once its new address answers (here: never), and its saved
/// address only changes then.
#[test]
fn a_paired_server_found_elsewhere_keeps_its_address_until_checked() {
    let (_f, mut app) = app("found-moved", vec![]);
    let entry = crate::link::ServerEntry {
        id: "ab12cd34ef56".into(),
        name: "Home".into(),
        url: "https://192.0.2.10:8443".into(),
        ..Default::default()
    };
    app.servers.upsert(entry.clone());
    app.servers.fallback = Some(entry.key());
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().discovery_found(found_server("ab12cd34ef56", "Home", "192.0.2.77"));
    h.run_steps(2);
    assert!(h.query_by_label_contains("is on this network").is_none(), "a paired server isn't new");
    assert_eq!(h.state().servers.list[0].url, "https://192.0.2.10:8443");
    let moved = h.state_mut().discovery_verified(&entry.key(), "https://192.0.2.77:8443").unwrap();
    assert_eq!(h.state().servers.list[0].url, "https://192.0.2.77:8443");
    assert_eq!(h.state().servers.fallback, Some(moved.key()));
}

fn home_server() -> crate::link::ServerEntry {
    crate::link::ServerEntry {
        id: "ab12cd34ef56".into(),
        name: "Home".into(),
        url: "https://192.0.2.10:8443".into(),
        ..Default::default()
    }
}

/// The server in use can't be reached; its new address answered: followed and saved.
#[test]
fn a_moved_server_in_use_is_followed() {
    let (_f, app) = app("found-follow", vec![]);
    let mut h = harness(app);
    h.run_steps(2);
    let entry = home_server();
    h.state_mut().use_server(Some(entry.clone()));
    h.run_steps(2);
    assert!(h.state().server.as_ref().is_some_and(|s| !s.connected()));
    h.state_mut().discovery_probe_done(&entry.key(), "https://192.0.2.77:8443");
    h.run_steps(2);
    assert_eq!(h.state().servers.list[0].url, "https://192.0.2.77:8443");
    let active = h.state().servers.active.clone().unwrap();
    assert!(active.ends_with("@https://192.0.2.77:8443"));
    assert_eq!(h.state().server.as_ref().unwrap().entry.url, "https://192.0.2.77:8443");
    // A late answer for a server no longer in use changes nothing.
    h.state_mut().use_server(None);
    h.state_mut().discovery_probe_done(&active, "https://192.0.2.99:8443");
    assert_eq!(h.state().servers.list[0].url, "https://192.0.2.77:8443");
}

/// Switching back by itself waits for open dialogs; an offer the user overtook disappears.
#[test]
fn switching_back_by_itself_waits_and_stale_offers_go() {
    let (_f, mut app) = app("found-auto", vec![]);
    app.settings.behavior.auto_switch_server = true;
    let entry = home_server();
    app.servers.upsert(entry.clone());
    app.servers.fallback = Some(entry.key());
    let mut h = harness(app);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut().open_connect();
    h.state_mut().discovery_offer(entry.clone());
    h.state_mut().discovery_tick(&ctx);
    assert!(h.state().server.is_none(), "not while the Connect dialog is open");
    h.state_mut().connect = None;
    h.state_mut().discovery_tick(&ctx);
    assert_eq!(h.state().servers.active, Some(entry.key()));
    assert_eq!(h.state().servers.fallback, None);
    // Back on this computer's engine, offered again, then the user picks another server.
    h.state_mut().settings.behavior.auto_switch_server = false;
    h.state_mut().use_server(None);
    h.state_mut().servers.fallback = Some(entry.key());
    h.state_mut().discovery_offer(entry.clone());
    let other = crate::link::ServerEntry { id: "ffff0000ffff".into(), name: "Office".into(), ..home_server() };
    h.state_mut().use_server(Some(other));
    h.state_mut().discovery_tick(&ctx);
    h.run_steps(2);
    assert!(h.query_by_label_contains("is reachable again").is_none());
    assert_eq!(h.state().servers.fallback, None);
}

#[test]
fn a_stalled_engine_says_what_it_is_busy_with() {
    use corrent_core::watchdog::Doing;
    assert_eq!(super::stall_cause(&Doing::Idle), None, "waiting: the stall is elsewhere");
    assert_eq!(
        super::stall_cause(&Doing::Command("ApplySettings".into())).as_deref(),
        Some("the command ApplySettings")
    );
    assert_eq!(super::stall_cause(&Doing::StoppingSession).as_deref(), Some("stopping the engine"));
    let (_f, mut app) = app("stalled", vec![torrent(1, "a", TorrentState::Downloading)]);
    app.snap = Arc::new(Snapshot { engine_state: crate::engine::types::EngineState::Running, ..(*app.snap).clone() });
    let mut h = harness(app);
    h.run_steps(2);
    assert!(h.query_by_label_contains("hasn't responded").is_none());
    // No snapshot for 31 s (the crumb is whatever the other tests' engines are doing).
    h.state_mut().last_snapshot.1 = std::time::Instant::now() - std::time::Duration::from_secs(31);
    h.run_steps(2);
    h.get_by_label_contains("hasn't responded for 31 seconds");
}

#[test]
fn the_health_chip_shows_only_problems() {
    use corrent_core::health::Issue;
    let (_f, app) = app("health", vec![torrent(1, "a", TorrentState::Downloading)]);
    let mut h = harness(app);
    h.run_steps(2);
    assert!(h.query_by_label_contains("problem").is_none(), "nothing while all is well");
    let snap = Snapshot {
        health: vec![Issue::LowSpace(5 << 20), Issue::StoreSave("the disk is full".into())],
        ..(*h.state().snap).clone()
    };
    h.state_mut().snap = Arc::new(snap);
    h.run_steps(2);
    h.get_by_label_contains("2 problems").click();
    h.run_steps(2);
    h.get_by_label_contains("free in the download folder");
    h.get_by_label_contains("Corrent couldn't save its data: the disk is full");
    h.get_by_label("Choose another download folder…").click();
    h.run_steps(2);
    assert!(h.state().settings_draft.as_ref().is_some_and(|d| d.page == super::settings_window::Page::Downloads));
}

#[test]
fn diagnostics_shows_what_it_saves_and_writes_it() {
    let (f, app) = app("diag", vec![torrent(1, "a", TorrentState::Seeding)]);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().open_diagnostics();
    step_until(&mut h, "the entries", |h| h.query_by_label("settings.toml").is_some());
    // The modal re-centres once the list is in.
    h.run_steps(3);
    h.get_by_label("Include file and folder paths");
    h.get_by_label("Include torrent info hashes").click();
    h.run_steps(2);
    let opts = h.state().diagnostics.as_ref().map(|d| d.opts);
    assert!(opts.is_some_and(|o| o.hashes && !o.paths), "{opts:?}");
    // What the picker would return.
    let out = f.dir.join("diag.zip");
    h.state_mut().save_diagnostics(out.clone());
    assert!(h.state().diagnostics.is_none(), "the dialog closes");
    step_until(&mut h, "the bundle", |_| out.is_file() && std::fs::metadata(&out).is_ok_and(|m| m.len() > 0));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let names = loop {
        let names = std::fs::File::open(&out)
            .ok()
            .and_then(|f| zip::ZipArchive::new(f).ok())
            .and_then(|z| z.file_names().map(|n| n.ok().map(|n| n.to_string())).collect::<Option<Vec<_>>>());
        if let Some(n) = names {
            break n;
        }
        assert!(std::time::Instant::now() < deadline, "the zip never became readable");
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert!(names.iter().any(|n| n == "metrics.txt") && names.iter().any(|n| n == "settings.toml"), "{names:?}");
}

#[test]
fn playing_without_mpv_offers_to_get_it() {
    let (_f, app) = app("getmpv", vec![torrent(1, "a", TorrentState::Seeding)]);
    let mut h = harness(app);
    h.run_steps(2);
    h.state_mut().open_get_mpv(true);
    h.run_steps(3);
    h.get_by_label("Get mpv for playback");
    h.get_by_label("Playing needs mpv, which isn't installed yet.");
    if super::get_mpv::CAN_DOWNLOAD {
        // Where it comes from, before anything is downloaded.
        h.get_by_label(corrent_core::mpv_get::PROJECT_URL);
        assert!(h.query_all_by_label_contains("Download").count() >= 1);
        h.get_by_label("Cancel").click();
    } else {
        h.get_by_role_and_label(egui::Role::Button, "Close").click();
    }
    h.run_steps(2);
    assert!(h.state().get_mpv.is_none(), "the dialog closes without downloading");
}

fn newer_release(kind: corrent_core::self_update::InstallKind) -> super::update_ui::Found {
    super::update_ui::Found {
        release: crate::updates::Release {
            version: "99.0.0".into(),
            url: "https://github.com/ulaas/corrent/releases/tag/v99.0.0".into(),
            assets: Vec::new(),
        },
        kind,
    }
}

#[test]
fn a_newer_release_is_announced_once_with_the_button_for_this_copy() {
    use corrent_core::self_update::InstallKind;
    let (_f, mut app) = app("update-toast", vec![torrent(1, "a", TorrentState::Seeding)]);
    let portable = newer_release(InstallKind::WindowsPortable { dir: "nowhere".into() });
    app.update.deliver(false, Ok(Some(portable.clone())));
    app.poll_updates();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label(&format!("Corrent 99.0.0 is available (you have {}).", env!("CARGO_PKG_VERSION")));
    h.get_by_label("Update and restart");
    assert_eq!(h.state().update.dialog(), (false, false), "nothing starts before the click");
    h.get_by_label("Skip this version").click();
    h.run_steps(3);
    assert_eq!(h.state().settings.updates.skip_version, "99.0.0");
    // Skipped: the daily check says nothing more about it, About and Settings still offer it.
    h.state_mut().update.deliver(false, Ok(Some(portable.clone())));
    h.state_mut().poll_updates();
    h.run_steps(3);
    assert!(h.query_by_label("Skip this version").is_none());
    assert_eq!(h.state().update.available, Some(portable.clone()));
    h.state_mut().extras.about = true;
    h.run_steps(3);
    h.get_by_label("Corrent 99.0.0 is available.");
    assert!(h.query_by_label_contains("Update and restart").is_some());
    assert_eq!(h.state().update_version(), Some("99.0.0"), "the menu offers it too");

    // Found while hidden in the tray: the notice waits until the window is back.
    h.state_mut().extras.about = false;
    h.state_mut().window_hidden = true;
    h.state_mut().update.deliver(true, Ok(Some(portable.clone())));
    h.state_mut().poll_updates();
    h.run_steps(3);
    assert!(h.query_by_label("Skip this version").is_none(), "not while hidden");
    h.state_mut().window_hidden = false;
    h.state_mut().poll_updates();
    h.run_steps(3);
    h.get_by_label("Skip this version");
    h.state_mut().extras.about = true;
    h.run_steps(3);
    // A check that finds nothing newer takes the offer away again.
    h.state_mut().update.deliver(false, Ok(None));
    h.state_mut().poll_updates();
    h.run_steps(3);
    assert!(h.query_by_label("Corrent 99.0.0 is available.").is_none());
}

#[test]
fn the_logo_opens_about_with_build_facts_and_the_update_check() {
    let (_f, app) = app("about", vec![torrent(1, "a", TorrentState::Seeding)]);
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("About Corrent").click();
    h.run_steps(3);
    assert!(h.state().extras.about, "the logo opens About");
    for label in ["Commit", "Build", "Platform", "Renderer", "Data folder"] {
        h.get_by_label(label);
    }
    assert!(h.query_by_label_contains("Check for updates").is_some());
    assert!(h.query_by_label_contains("Copy info").is_some());

    // How a check ended is said in the window itself (once: no toast on top of it).
    h.state_mut().update.deliver(true, Ok(None));
    h.state_mut().poll_updates();
    h.run_steps(3);
    h.get_by_label("Corrent is up to date.");
    h.state_mut().update.deliver(true, Err("offline".into()));
    h.state_mut().poll_updates();
    h.run_steps(3);
    h.get_by_label("Couldn't check for updates: offline");
    assert!(h.query_by_label("Corrent is up to date.").is_none());

    let facts = super::extras::about_facts(&h.state().paths);
    let text = super::extras::about_copy_text(&facts);
    assert!(text.starts_with(&format!("Corrent\nVersion: {}\nCommit: ", env!("CARGO_PKG_VERSION"))), "{text}");
    assert!(text.contains("\nData: "), "{text}");

    h.get_by_role_and_label(egui::Role::Button, "Close").click();
    h.run_steps(3);
    assert!(!h.state().extras.about);
}

#[test]
fn a_package_managed_copy_is_told_how_to_update_and_downloads_nothing() {
    use corrent_core::self_update::{InstallKind, Manager};
    let (_f, mut app) = app("update-managed", vec![torrent(1, "a", TorrentState::Seeding)]);
    app.update.deliver(true, Ok(Some(newer_release(InstallKind::Managed(Manager::Scoop)))));
    app.poll_updates();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("How to update").click();
    h.run_steps(3);
    h.get_by_label("Update to Corrent 99.0.0");
    h.get_by_label("scoop update corrent");
    h.get_by_label("Open the release page");
    assert_eq!(h.state().update.dialog(), (true, false), "told how; nothing is downloaded");
    h.get_by_role_and_label(egui::Role::Button, "Close").click();
    h.run_steps(3);
    assert_eq!(h.state().update.dialog(), (false, false));

    // A copy Corrent can't write to, and one that isn't a package, get the release page.
    for kind in [InstallKind::ReadOnly, InstallKind::Unknown] {
        h.state_mut().update.available = Some(newer_release(kind));
        h.state_mut().open_update();
        h.run_steps(3);
        h.get_by_label("Open the release page");
        assert_eq!(h.state().update.dialog(), (true, false));
        h.get_by_role_and_label(egui::Role::Button, "Close").click();
        h.run_steps(3);
    }
}
