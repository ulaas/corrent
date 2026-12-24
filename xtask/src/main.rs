//! Developer tasks, run as `cargo xtask <task>` (the alias is in `.cargo/config.toml`).
//!
//! `install` builds a release of this checkout and copies it into `~/.local/bin`. It only builds
//! and copies: it never stops or starts Corrent, never touches a git remote and leaves the
//! magnet/.torrent handler registration alone. On Linux it also writes the application menu entry
//! (`corrent.desktop`) and its icons.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::{env, fs};

const HELP: &str = "\
Developer tasks for the Corrent checkout.

Usage: cargo xtask <task> [options]

Tasks:
  install   Build a release (corrent, correntd, corrent-mpvw) and install it into ~/.local/bin

Options for install:
  --dir <folder>   Install there instead of ~/.local/bin (adds no menu entry)
  --no-build       Skip the build and install what is in target/release
  -h, --help       Show this help

The previous corrent is kept beside the new one as corrent.old for a quick rollback. A program
that is running is renamed aside, not stopped: it keeps going until you restart it. On Windows,
libmpv-2.dll goes into <folder>/corrent-lib, where Corrent looks for it (not beside the programs:
the folder is on PATH, and other programs must not pick that DLL up).

On Linux, corrent.desktop and its icons go into $XDG_DATA_HOME (~/.local/share), so Corrent is in
the application menu. That does not make it the magnet/.torrent handler: use \"Set as default\" in
the app for that. An existing registration is kept.";

/// The packages whose binaries are installed (`corrent-mpv` builds the `corrent-mpvw` worker).
const PACKAGES: [&str; 3] = ["corrent", "correntd", "corrent-mpv"];
/// The installed programs; the first one is the app and is required.
const PROGRAMS: [&str; 3] = ["corrent", "correntd", "corrent-mpvw"];
/// `corrent_mpv::LIB_DIR`: the folder beside the executable where libmpv is looked for.
const LIB_DIR: &str = "corrent-lib";
const LIBMPV: &str = "libmpv-2.dll";
/// The menu entry; the app's own handler registration (src/integration/os_handler.rs) uses the same name.
const DESKTOP: &str = "corrent.desktop";
/// Sizes of `assets/icon/corrent-<size>.png`.
const ICON_SIZES: [u32; 5] = [32, 64, 128, 256, 512];

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    match run(env::args_os().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<OsString>) -> Result<()> {
    let mut args = args.into_iter();
    let task = args.next();
    match task.as_ref().and_then(|t| t.to_str()) {
        Some("install") => install(parse_install(args)?),
        None | Some("-h" | "--help" | "help") => {
            println!("{HELP}");
            Ok(())
        }
        Some(other) => Err(format!("unknown task `{other}`; see `cargo xtask --help`")),
    }
}

#[derive(Debug, Default, PartialEq)]
struct InstallOptions {
    dir: Option<PathBuf>,
    no_build: bool,
    help: bool,
}

fn parse_install(mut args: impl Iterator<Item = OsString>) -> Result<InstallOptions> {
    let mut o = InstallOptions::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--no-build") => o.no_build = true,
            Some("--dir") => {
                o.dir = Some(args.next().map(PathBuf::from).ok_or("--dir needs a folder")?);
            }
            Some("-h" | "--help") => o.help = true,
            _ => return Err(format!("unknown option `{}`; see `cargo xtask --help`", arg.to_string_lossy())),
        }
    }
    Ok(o)
}

fn install(o: InstallOptions) -> Result<()> {
    if o.help {
        println!("{HELP}");
        return Ok(());
    }
    let root = repo_root()?;
    // An install into another folder is a trial or a staging copy: the menu keeps the usual one.
    let menu_entry = o.dir.is_none() && cfg!(all(unix, not(target_os = "macos")));
    let dir = match o.dir {
        Some(d) => d,
        None => home_dir()?.join(".local").join("bin"),
    };
    let sha = if o.no_build { None } else { build(&root)? };
    let release = target_dir(&root).join("release");

    let app = release.join(exe(PROGRAMS[0]));
    if !app.is_file() {
        return Err(format!("no binary at {}; run without --no-build", app.display()));
    }
    fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;

    for (i, name) in PROGRAMS.iter().enumerate() {
        let src = release.join(exe(name));
        if !src.is_file() {
            step(&format!("skipped {name}: not in {}", release.display()));
            continue;
        }
        // Only the app keeps its previous build; the others are replaced.
        install_and_report(&src, &dir.join(exe(name)), i == 0)?;
    }
    if cfg!(windows) {
        let src = release.join(LIBMPV);
        if src.is_file() {
            let lib = dir.join(LIB_DIR);
            fs::create_dir_all(&lib).map_err(|e| format!("could not create {}: {e}", lib.display()))?;
            install_and_report(&src, &lib.join(LIBMPV), false)?;
        } else {
            step(&format!("skipped {LIBMPV}: not in {} (run scripts/fetch-libmpv.ps1 once)", release.display()));
        }
    }

    if menu_entry {
        install_menu_entry(&root, &data_home()?, &dir.join(exe(PROGRAMS[0])))?;
    }

    match sha {
        Some(sha) => step(&format!("installed build {sha} into {}", dir.display())),
        None => step(&format!("installed into {}", dir.display())),
    }
    if !on_path(&dir) {
        println!("    note: {} is not on PATH", dir.display());
    }
    Ok(())
}

/// Writes the icons and `corrent.desktop`, which starts `app`, below `data` (`$XDG_DATA_HOME`).
fn install_menu_entry(root: &Path, data: &Path, app: &Path) -> Result<()> {
    let failed = |what: &str, path: &Path, e: std::io::Error| format!("could not {what} {}: {e}", path.display());
    let app = app.to_str().ok_or_else(|| format!("{} is not UTF-8; no menu entry written", app.display()))?;
    let template = root.join("packaging").join("linux").join(DESKTOP);
    let template = fs::read_to_string(&template).map_err(|e| failed("read", &template, e))?;

    let hicolor = data.join("icons").join("hicolor");
    for size in ICON_SIZES {
        let icons = hicolor.join(format!("{size}x{size}")).join("apps");
        fs::create_dir_all(&icons).map_err(|e| failed("create", &icons, e))?;
        let src = root.join("assets").join("icon").join(format!("corrent-{size}.png"));
        install_file(&src, &icons.join("corrent.png"), false)?;
    }

    let apps = data.join("applications");
    fs::create_dir_all(&apps).map_err(|e| failed("create", &apps, e))?;
    let entry = apps.join(DESKTOP);
    let previous = fs::read_to_string(&entry).unwrap_or_default();
    fs::write(&entry, desktop_entry(&template, app, &previous)).map_err(|e| failed("write", &entry, e))?;
    step(&format!("installed {}", entry.display()));

    // Both only refresh caches, and desktops without the tools do without them.
    let _ = Command::new("update-desktop-database").arg(&apps).status();
    if hicolor.join("icon-theme.cache").is_file() {
        let _ = Command::new("gtk-update-icon-cache").args(["-q", "-t", "-f"]).arg(&hicolor).status();
    }
    Ok(())
}

/// The packaged desktop file, starting `app`. `MimeType=` is only there when the `previous` file
/// had it (the app writes it on "Set as default"): where no other program handles magnet links or
/// .torrent files, that line alone makes Corrent their default.
fn desktop_entry(template: &str, app: &str, previous: &str) -> String {
    let mime = previous.lines().find(|l| l.starts_with("MimeType="));
    let mut out = String::new();
    for line in template.lines() {
        if line.starts_with("Exec=") {
            out.push_str(&format!("Exec={} %U", desktop_exec_quote(app)));
        } else if line.starts_with("MimeType=") {
            let Some(mime) = mime else { continue };
            out.push_str(mime);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// Quotes a path for `Exec=`, the same way as `desktop_exec_quote` in src/integration/os_handler.rs:
/// the app looks for that exact text to tell whether the registered handler is itself. A plain
/// path stays bare, because xdg-open doesn't find a quoted program.
fn desktop_exec_quote(path: &str) -> String {
    if path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        return path.to_string();
    }
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => {
                out.push_str("\\\\");
                out.push(c);
            }
            '\\' => out.push_str("\\\\\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `cargo build --release` of the installed packages. Returns the commit the build is marked with.
fn build(root: &Path) -> Result<Option<String>> {
    // Shown in Help > About and `corrent --version` (build.rs reads it); a set value wins.
    let sha = env::var("CORRENT_BUILD_SHA").ok().filter(|s| !s.trim().is_empty()).or_else(|| git_sha(root));
    step(&format!("building a release of {} ({})", root.display(), sha.as_deref().unwrap_or("no commit")));
    if cfg!(windows) && !root.join(".cache").join("libmpv").join(LIBMPV).is_file() {
        println!("    note: no .cache/libmpv/{LIBMPV}; playback needs it (run scripts/fetch-libmpv.ps1 once)");
    }
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(root).args(["build", "--release"]);
    for p in PACKAGES {
        cmd.args(["-p", p]);
    }
    if let Some(sha) = &sha {
        cmd.env("CORRENT_BUILD_SHA", sha);
    }
    let status = cmd.status().map_err(|e| format!("could not run cargo: {e}"))?;
    if !status.success() {
        return Err(format!("cargo build failed ({status})"));
    }
    Ok(sha)
}

/// The commit, 9 characters, with `+` when tracked files have uncommitted changes.
fn git_sha(root: &Path) -> Option<String> {
    let git = |args: &[&str]| {
        let out = Command::new("git").current_dir(root).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let sha = git(&["rev-parse", "--short=9", "HEAD"]).filter(|s| !s.is_empty())?;
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
    Some(if dirty { format!("{sha}+") } else { sha })
}

fn install_and_report(src: &Path, dst: &Path, keep_old: bool) -> Result<()> {
    let aside = install_file(src, dst, keep_old)?;
    step(&format!("installed {}", dst.display()));
    if let Some(old) = aside {
        println!("    note: it was in use; the running copy continues as {} until it is restarted", old.display());
    }
    Ok(())
}

/// Puts `src` at `dst` without ever leaving a half-written file there: the copy is made under
/// another name and renamed into place. With `keep_old` the previous file stays as `<name>.old`.
/// A file that can't be replaced because it is in use (a running program on Windows) is renamed
/// to `<name>.old` instead, which works while it runs; that path is then returned.
fn install_file(src: &Path, dst: &Path, keep_old: bool) -> Result<Option<PathBuf>> {
    let new = with_marker(dst, "new");
    let old = with_marker(dst, "old");
    let failed = |what: &str, e: std::io::Error| format!("could not {what} {}: {e}", dst.display());

    fs::copy(src, &new).map_err(|e| failed("copy to", e))?;
    if keep_old && dst.is_file() {
        // A copy, so `dst` is there the whole time. An old build that is still running can't be
        // overwritten; then the one before stays as the rollback.
        if let Err(e) = fs::copy(dst, &old) {
            println!("    note: kept the earlier {} ({e})", old.display());
        }
    }
    let Err(in_use) = fs::rename(&new, dst) else { return Ok(None) };
    let _ = fs::remove_file(&old);
    if fs::rename(dst, &old).is_err() {
        let _ = fs::remove_file(&new);
        return Err(format!(
            "{}; close the program and run `cargo xtask install --no-build`",
            failed("replace", in_use)
        ));
    }
    if let Err(e) = fs::rename(&new, dst) {
        let _ = fs::rename(&old, dst);
        let _ = fs::remove_file(&new);
        return Err(failed("replace", e));
    }
    Ok(Some(old))
}

/// `corrent.exe` → `corrent.old.exe`, `corrent` → `corrent.old`.
fn with_marker(path: &Path, marker: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = match path.extension() {
        Some(ext) => format!("{stem}.{marker}.{}", ext.to_string_lossy()),
        None => format!("{stem}.{marker}"),
    };
    path.with_file_name(name)
}

fn exe(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

fn repo_root() -> Result<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "xtask is not inside the Corrent checkout".to_string())
}

fn target_dir(root: &Path) -> PathBuf {
    match env::var_os("CARGO_TARGET_DIR").filter(|d| !d.is_empty()) {
        Some(d) => root.join(d),
        None => root.join("target"),
    }
}

fn home_dir() -> Result<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env::var_os(var)
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| format!("{var} is not set; pass --dir <folder>"))
}

/// `$XDG_DATA_HOME`, or `~/.local/share` when it is unset or (against the specification) relative.
fn data_home() -> Result<PathBuf> {
    match env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|d| d.is_absolute()) {
        Some(d) => Ok(d),
        None => Ok(home_dir()?.join(".local").join("share")),
    }
}

fn on_path(dir: &Path) -> bool {
    let same = |a: &Path, b: &Path| match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    env::var_os("PATH").is_some_and(|p| env::split_paths(&p).any(|p| same(&p, dir)))
}

fn step(msg: &str) {
    println!("==> {msg}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = env::temp_dir().join(format!("corrent-xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn marker_goes_before_the_extension() {
        assert_eq!(with_marker(Path::new("bin/corrent.exe"), "old"), Path::new("bin/corrent.old.exe"));
        assert_eq!(with_marker(Path::new("bin/corrent"), "old"), Path::new("bin/corrent.old"));
        assert_eq!(with_marker(Path::new("lib/libmpv-2.dll"), "new"), Path::new("lib/libmpv-2.new.dll"));
    }

    #[test]
    fn install_replaces_and_keeps_the_previous_build_when_asked() {
        let d = scratch("replace");
        let (src, dst) = (d.join("built.exe"), d.join("corrent.exe"));

        fs::write(&src, "one").unwrap();
        assert_eq!(install_file(&src, &dst, true).unwrap(), None);
        assert_eq!(names(&d), ["built.exe", "corrent.exe"]);

        fs::write(&src, "two").unwrap();
        assert_eq!(install_file(&src, &dst, true).unwrap(), None);
        assert_eq!(fs::read_to_string(&dst).unwrap(), "two");
        assert_eq!(fs::read_to_string(d.join("corrent.old.exe")).unwrap(), "one");

        // Without keep_old nothing but the file itself is left.
        let other = d.join("correntd.exe");
        install_file(&src, &other, false).unwrap();
        install_file(&src, &other, false).unwrap();
        assert_eq!(names(&d), ["built.exe", "corrent.exe", "corrent.old.exe", "correntd.exe"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_missing_source_leaves_the_installed_file_alone() {
        let d = scratch("missing");
        let dst = d.join("corrent.exe");
        fs::write(&dst, "installed").unwrap();
        assert!(install_file(&d.join("nothing.exe"), &dst, true).is_err());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "installed");
        assert_eq!(names(&d), ["corrent.exe"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn menu_entry_starts_the_installed_app_and_registers_no_handler() {
        let template = include_str!("../../packaging/linux/corrent.desktop");
        assert!(template.contains("\nMimeType="));
        let new = desktop_entry(template, "/home/a b/.local/bin/corrent", "");
        assert!(new.starts_with("[Desktop Entry]\n"));
        assert!(new.contains("\nExec=\"/home/a b/.local/bin/corrent\" %U\n"));
        assert!(new.contains("\nIcon=corrent\n"));
        assert!(!new.contains("MimeType="));

        // What the app registered stays, whatever build it pointed to.
        let previous = "[Desktop Entry]\nExec=\"/old/corrent\" %U\nMimeType=x-scheme-handler/magnet;\n";
        let kept = desktop_entry(template, "/bin/corrent", previous);
        assert!(kept.contains("\nMimeType=x-scheme-handler/magnet;\n"));
        assert!(kept.contains("\nExec=/bin/corrent %U\n"));
        assert!(!kept.contains("/old/corrent"));
    }

    #[test]
    fn exec_paths_are_quoted_like_in_the_app() {
        assert_eq!(desktop_exec_quote("/opt/a$b"), r#""/opt/a\\$b""#);
        assert_eq!(desktop_exec_quote(r"/opt/a\b"), r#""/opt/a\\\\b""#);
    }

    #[test]
    fn install_options() {
        let parse = |a: &[&str]| parse_install(a.iter().map(OsString::from));
        assert_eq!(parse(&[]).unwrap(), InstallOptions::default());
        let o = parse(&["--no-build", "--dir", "x"]).unwrap();
        assert_eq!((o.no_build, o.dir), (true, Some(PathBuf::from("x"))));
        assert!(parse(&["--dir"]).is_err());
        assert!(parse(&["--frobnicate"]).is_err());
    }
}
