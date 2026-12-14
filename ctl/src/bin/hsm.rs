//! `hsm`: control Hasami from a terminal (JSON lines over its socket).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use hasami_ctl::{BatchArgs, ItemStatus, Request, send};

const USAGE: &str = "usage:
  hsm status                 what is open and running
  hsm open FILE|URL…         add videos or links to the library
  hsm export [--target ID] [--format F]
                             export the clips (see `hsm targets`)
  hsm batch --target ID [options] FILE|DIR…
                             convert many files, each to the target
  hsm targets                list the export targets and their formats
  hsm panorama FILE --from T --to T [-o OUT.png] [--smooth] [--no-crop]
                             stitch a camera pan into one picture
  hsm show | hsm quit        window control
  hsm doctor                 check ffmpeg, ffprobe, yt-dlp, libmpv
  hsm --version

batch options:
  --size auto|source|720p|1280w|720h   output size (default auto: sharp within the limit)
  --format F         a format of the target: mp4, webm, x264, vp9… (default: the target's own)
  --out DIR          where the files go (default: Hasami's output folder)
  --parallel N       files at once, 1-8 (default 1, or 2 with 8+ threads)
  --first SECS       only the first SECS seconds of each file
  --template TPL     file names (default {name}-{target}.{ext}; also {clip}, {n})
  --remove-bars      find black bars (letterbox, pillarbox) and crop them away
  --limit SIZE       the file size limit instead of the target's: 8MB, 25MB, 4MiB
  --subs off|auto|N|LANG  burn in subtitles: off, auto (default: the series' last choice,
                     else a forced or Signs track), track N (from 1), or a language (eng, it)
  --recursive, -r    search folders in their sub-folders too
  --standalone       don't use the running app, convert here
  --detach           with the app: queue and return at once

With Hasami running, the batch joins its queue (Batch sheet) and hsm prints the progress;
without it, hsm converts by itself. The exit code is 1 if any file failed.";

fn main() {
    // Standalone batches and doctor start ffmpeg (and yt-dlp, which runs ffmpeg by name): the
    // bundled tools first, as in the app.
    if let Some(path) = hasami_core::tools::child_path() {
        // SAFETY: the first thing `main` does, before any other thread exists.
        unsafe { std::env::set_var("PATH", path) };
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let req = match args.first().map(String::as_str) {
        Some("doctor") => return print!("{}", hasami_ctl::doctor()),
        Some("--version" | "-V" | "version") => return println!("hsm {}", hasami_core::version_line()),
        Some("--help" | "-h" | "help") => return println!("{USAGE}"),
        Some("targets") => {
            limits();
            for t in hasami_core::targets::load(&hasami_core::paths::config_dir()) {
                let formats: Vec<String> = t.all_formats().iter().map(|(f, _)| f.id()).collect();
                println!("{:16} {} · {}  [{}]", t.id, t.name, t.variant, formats.join(", "));
            }
            return;
        }
        Some("batch") => std::process::exit(batch(&args[1..])),
        Some("panorama") => std::process::exit(panorama(&args[1..])),
        Some("status") => Request::Status,
        Some("show") => Request::Show,
        Some("quit") => Request::Quit,
        Some("open") if args.len() > 1 => Request::Open { items: args[1..].iter().map(|a| if a.contains("://") { a.clone() } else { absolute(a) }).collect() },
        Some("export") => {
            let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
            Request::Export { target: value("--target"), format: value("--format") }
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    match send(&req) {
        Ok(r) => {
            println!("{}", r.message);
            if !r.ok {
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("hsm: {e}");
            std::process::exit(1);
        }
    }
}

/// Brings the 4chan board limits up to date before the targets are read (at most once a day,
/// a few seconds at worst; never with `HASAMI_OFFLINE`).
fn limits() {
    use hasami_core::fourchan::{self, Refresh};
    if let Refresh::Kept(_, why) = fourchan::refresh(&fourchan::cache_path(), false, 6)
        && !fourchan::offline()
    {
        eprintln!("hsm: 4chan limits not refreshed ({why}); using the last known");
    }
}

fn absolute(a: &str) -> String {
    std::path::absolute(a).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| a.to_string())
}

struct Opts {
    args: BatchArgs,
    paths: Vec<PathBuf>,
    recursive: bool,
    standalone: bool,
    detach: bool,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { args: BatchArgs::default(), paths: vec![], recursive: false, standalone: false, detach: false };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--target" | "-t" => o.args.target = value("--target")?,
            "--size" | "-s" => {
                let v = value("--size")?;
                hasami_core::batch::parse_size(&v).ok_or_else(|| format!("not a size: {v} (auto, source, 720p, 1280w, 720h)"))?;
                o.args.size = Some(v);
            }
            "--out" | "-o" => o.args.out = Some(absolute(&value("--out")?)),
            "--parallel" | "-j" => o.args.parallel = Some(value("--parallel")?.parse::<usize>().map_err(|_| "--parallel takes a number")?.clamp(1, 8)),
            "--first" => o.args.first = Some(value("--first")?.parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0).ok_or("--first takes seconds")?),
            "--template" => o.args.template = Some(value("--template")?),
            "--format" | "-f" => o.args.format = Some(value("--format")?),
            "--recursive" | "-r" => o.recursive = true,
            "--remove-bars" => o.args.bars = true,
            "--limit" => {
                let v = value("--limit")?;
                hasami_core::targets::parse_limit(&v, false)?;
                o.args.limit = Some(v);
            }
            "--subs" => {
                let v = value("--subs")?;
                hasami_core::tracks::SubAsk::parse(&v)?;
                o.args.subs = Some(v);
            }
            "--standalone" => o.standalone = true,
            "--detach" => o.detach = true,
            f if f.starts_with('-') && f.len() > 1 => return Err(format!("unknown option {f}")),
            path => o.paths.push(PathBuf::from(absolute(path))),
        }
    }
    if o.args.target.is_empty() {
        return Err("--target is needed (see `hsm targets`)".into());
    }
    if o.paths.is_empty() {
        return Err("name the files or folders to convert".into());
    }
    Ok(o)
}

/// `hsm panorama`: the pan between two times stitched into a PNG, here (no app needed): the
/// same code as the app's Make panorama. Returns the exit code.
fn panorama(args: &[String]) -> i32 {
    use hasami_core::panorama::{self as pano, Blend};
    let fail = |e: &str| {
        eprintln!("hsm: {e}");
        2
    };
    let (mut file, mut from, mut to, mut out, mut smooth, mut crop) = (None, None, None, None, false, true);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--from" => from = it.next().and_then(|v| hasami_core::project::parse_time(v, 0.0)),
            "--to" => to = it.next().and_then(|v| hasami_core::project::parse_time(v, 0.0)),
            "-o" | "--out" => out = it.next().map(PathBuf::from),
            "--smooth" => smooth = true,
            "--no-crop" => crop = false,
            "--help" | "-h" => {
                println!("{USAGE}");
                return 0;
            }
            x if x.starts_with('-') => return fail(&format!("unknown option {x}\n\n{USAGE}")),
            x => file = Some(PathBuf::from(x)),
        }
    }
    let (Some(file), Some(from), Some(to)) = (file, from, to) else { return fail(&format!("panorama needs FILE, --from and --to (times like 5:31 or 331.0)\n\n{USAGE}")) };
    if to <= from {
        return fail("--to must be after --from");
    }
    let (Some(ffmpeg), Some(ffprobe)) = (hasami_core::tools::which("ffmpeg"), hasami_core::tools::which("ffprobe")) else {
        eprintln!("hsm: ffmpeg and ffprobe are needed (see `hsm doctor`)");
        return 1;
    };
    let info = match hasami_core::probe::probe(&ffprobe, &file) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("hsm: {}: {e}", file.display());
            return 1;
        }
    };
    let inp = pano::Input { ffmpeg: ffmpeg.clone(), source: file.clone(), from, to, fps: info.fps, hdr: info.hdr.as_ref().map(|h| h.kind()) };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut shown = (String::new(), -1i32);
    let r = pano::run(&inp, &cancel, &mut |phase, f| {
        let pct = (f * 100.0) as i32 / 25 * 25;
        if shown.0 != phase || pct > shown.1 {
            shown = (phase.to_string(), pct);
            eprintln!("{phase}… {pct}%");
        }
    });
    let (found, st) = match r {
        Ok(Some((_, f, st))) => (f, st),
        Ok(None) => return 1,
        Err(e) => {
            eprintln!("hsm: {e}");
            return 1;
        }
    };
    println!("{}", pano::range_line(&inp, &found));
    if let Some(w) = found.warn {
        eprintln!("hsm: warning: {}. {}", w.title(), w.detail());
    }
    let settings = hasami_core::settings::Settings::load();
    let out = out.unwrap_or_else(|| pano::default_path(&settings.pano_dir(), &file, inp.time_of(found.first)));
    let (w, h, px) = st.image(if smooth { Blend::Smooth } else { Blend::Sharp }, crop);
    match pano::save_png(&ffmpeg, w, h, &px, &out) {
        Ok(()) => {
            println!("{} ({w} × {h})", out.display());
            0
        }
        Err(e) => {
            eprintln!("hsm: {e}");
            1
        }
    }
}

/// `hsm batch`: through the app when it runs, else here. Returns the exit code.
fn batch(args: &[String]) -> i32 {
    let o = match parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("hsm: {e}\n\n{USAGE}");
            return 2;
        }
    };
    limits();
    let targets = hasami_core::targets::load(&hasami_core::paths::config_dir());
    let Some(target) = hasami_core::targets::find(&targets, &o.args.target) else {
        eprintln!("hsm: no target named {} (see `hsm targets`)", o.args.target);
        return 2;
    };
    if let Some(f) = &o.args.format
        && target.find_format(f).is_none()
    {
        let have: Vec<String> = target.all_formats().iter().map(|(f, _)| f.id()).collect();
        eprintln!("hsm: {} has no format {f} (it has: {})", target.id, have.join(", "));
        return 2;
    }
    let found = hasami_core::batch::scan(&o.paths, o.recursive);
    if found.skipped > 0 {
        eprintln!("hsm: {} path(s) left out (missing, or folders with no video{})", found.skipped, if o.recursive { "" } else { "; -r searches sub-folders" });
    }
    if found.files.is_empty() {
        eprintln!("hsm: no video files to convert");
        return 1;
    }
    let mut a = o.args.clone();
    a.items = found.files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if !o.standalone {
        match send(&Request::Batch(a.clone())) {
            Ok(r) if r.ok => {
                println!("{}", r.message);
                let ids: Vec<u64> = r.data.as_ref().and_then(|d| d.get("ids")).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                return if o.detach { 0 } else { follow(&ids) };
            }
            Ok(r) => {
                eprintln!("hsm: {}", r.message);
                return 1;
            }
            // Not running: convert here.
            Err(_) => println!("Hasami isn't running: converting here"),
        }
    }
    standalone(&a, &targets)
}

/// Prints a line when an item starts, every 25% while it runs, and when it ends.
#[derive(Default)]
struct Printer {
    total: usize,
    /// Per item: its number in the output, the state and quarter last printed.
    shown: std::collections::HashMap<u64, (usize, String, i32)>,
    failed: usize,
    done: usize,
    bytes: u64,
    warned: std::collections::HashSet<u64>,
}

impl Printer {
    fn see(&mut self, i: &ItemStatus) {
        let name = std::path::Path::new(&i.file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let quarter = (i.frac * 4.0) as i32;
        let next = self.shown.len() + 1;
        let (n, last_state, last_q) = self.shown.get(&i.id).cloned().unwrap_or((next, String::new(), -1));
        if last_state == i.state && (i.state != "running" || last_q == quarter) {
            return;
        }
        let tag = format!("[{n}/{}]", self.total);
        if !i.warning.is_empty() && !self.warned.contains(&i.id) {
            self.warned.insert(i.id);
            println!("{tag} warn {name}: {}", i.warning);
        }
        match i.state.as_str() {
            "running" if i.frac <= 0.0 => println!("{tag} {name}: started"),
            "running" => println!("{tag} {name}: {:.0}%{}", i.frac * 100.0, if i.detail.is_empty() { String::new() } else { format!(" · {}", i.detail) }),
            "done" => {
                self.done += 1;
                self.bytes += i.bytes;
                let of = if i.limit > 0 { format!(" of {}", hasami_core::probe::size_label(i.limit)) } else { String::new() };
                println!("{tag} ok   {name} → {} ({}{of})", i.detail, hasami_core::probe::size_label(i.bytes));
            }
            "failed" => {
                self.failed += 1;
                println!("{tag} FAIL {name}: {}", i.detail);
            }
            "cancelled" => {
                self.failed += 1;
                println!("{tag} cancelled {name}");
            }
            _ => return,
        }
        self.shown.insert(i.id, (n, i.state.clone(), quarter));
    }

    fn end(&self) -> i32 {
        println!("{} converted, {} failed · {}", self.done, self.failed, hasami_core::probe::size_label(self.bytes));
        i32::from(self.failed > 0)
    }
}

/// Polls the app until every item is finished.
fn follow(ids: &[u64]) -> i32 {
    let mut p = Printer { total: ids.len(), ..Default::default() };
    let mut gone_since: Option<Instant> = None;
    loop {
        match send(&Request::BatchStatus { ids: ids.to_vec() }) {
            Ok(r) => {
                gone_since = None;
                let items: Vec<ItemStatus> = r.data.and_then(|d| serde_json::from_value(d).ok()).unwrap_or_default();
                for i in &items {
                    p.see(i);
                }
                if items.len() == ids.len() && items.iter().all(ItemStatus::is_finished) {
                    return p.end();
                }
            }
            Err(e) => {
                // A busy window may miss a poll; a closed one ends the wait.
                let since = *gone_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(6) {
                    eprintln!("hsm: lost Hasami ({e}); the files that finished are in the output folder");
                    return 1;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Converts without the app: the same planner and runner, progress on stdout.
fn standalone(a: &BatchArgs, targets: &[hasami_core::targets::Target]) -> i32 {
    use hasami_core::batch::{self, ItemEvent, Runner, Trim};
    let (Some(ffmpeg), Some(ffprobe)) = (hasami_core::tools::which("ffmpeg"), hasami_core::tools::which("ffprobe")) else {
        eprintln!("hsm: ffmpeg and ffprobe are needed (see `hsm doctor`)");
        return 1;
    };
    let tools = hasami_core::jobs::Tools { ffmpeg, ffprobe, gifski: hasami_core::tools::which("gifski") };
    let settings = hasami_core::settings::Settings::load();
    let limit = a.limit.as_deref().and_then(|l| hasami_core::targets::parse_limit(l, false).ok().flatten());
    let target = hasami_core::targets::find(targets, &a.target).expect("checked").with_format_text(a.format.as_deref()).with_limit(limit);
    // A target whose encoder this ffmpeg lacks falls back to another of its formats, or stops.
    let target = match hasami_core::targets::EncoderSet::detect(&tools.ffmpeg).map(|set| set.usable(&target)) {
        Some(Ok(t)) => {
            if t.encoder != target.encoder {
                eprintln!("hsm: no {} in this ffmpeg: using {}", target.encoder.ffmpeg_name(), t.encoder.ffmpeg_name());
            }
            t
        }
        Some(Err(e)) => {
            eprintln!("hsm: {e}");
            return 1;
        }
        None => target,
    };
    let size = a.size.as_deref().and_then(batch::parse_size).unwrap_or_default();
    let out = a.out.as_ref().map(PathBuf::from).unwrap_or_else(|| settings.out_dir());
    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("hsm: {}: {e}", out.display());
        return 1;
    }
    let files: Vec<PathBuf> = a.items.iter().map(PathBuf::from).collect();
    let trim = a.first.map_or(Trim::Whole, Trim::First);
    let template = a.template.clone().or(settings.batch_template.clone()).unwrap_or_else(|| batch::DEFAULT_TEMPLATE.into());
    let mut tasks = batch::plan(&files, &|_| vec![], trim, &target, size, false, &out, &template);
    let subs = hasami_core::tracks::SubAsk::parse(a.subs.as_deref().unwrap_or("auto")).unwrap_or_default();
    let prefs = hasami_core::tracks::load_prefs(&hasami_core::tracks::prefs_path());
    for t in &mut tasks {
        t.bars = a.bars;
        t.tracks.subs = subs.clone();
        t.tracks.pref = prefs.get(&hasami_core::tracks::group_key(&t.path)).cloned();
    }
    let parallel = a.parallel.unwrap_or(if settings.batch_parallel > 0 { settings.batch_parallel } else { batch::default_parallel() });
    println!("converting {} file(s) → {} ({}) in {} ({parallel} at once)", tasks.len(), target.id, target.default_format().label(target.audio != hasami_core::targets::AudioRule::Forbidden), out.display());
    let (tx, rx) = std::sync::mpsc::channel();
    let runner = Runner::new(tools, parallel, move |id, ev| {
        let _ = tx.send((id, ev));
    });
    let mut status: Vec<ItemStatus> = tasks.iter().enumerate().map(|(i, t)| ItemStatus { id: i as u64, file: t.path.display().to_string(), state: "waiting".into(), limit: target.max_bytes, ..Default::default() }).collect();
    let kept: Vec<batch::Task> = tasks.clone();
    for (i, t) in tasks.into_iter().enumerate() {
        runner.push(i as u64, t);
    }
    let mut p = Printer { total: status.len(), ..Default::default() };
    let mut left = status.len();
    while left > 0 {
        let Ok((id, ev)) = rx.recv() else { break };
        let Some(st) = status.get_mut(id as usize) else { continue };
        match ev {
            ItemEvent::Started => st.state = "running".into(),
            ItemEvent::Step(s) => st.detail = s,
            ItemEvent::Progress { frac, .. } => st.frac = frac,
            ItemEvent::Probed(info) => {
                if let Some(w) = kept.get(id as usize).and_then(|t| batch::length_warning(t, info.duration)) {
                    st.warning = w;
                }
            }
            ItemEvent::Done(o) => {
                st.state = "done".into();
                st.detail = o.path.display().to_string();
                st.bytes = o.bytes;
                left -= 1;
            }
            ItemEvent::Failed { message, detail } => {
                st.state = "failed".into();
                let tail = detail.lines().rev().find(|l| !l.trim().is_empty()).map(|l| format!(" ({})", l.trim())).unwrap_or_default();
                st.detail = format!("{message}{tail}");
                left -= 1;
            }
            ItemEvent::Cancelled => {
                st.state = "cancelled".into();
                left -= 1;
            }
        }
        let st = st.clone();
        p.see(&st);
    }
    runner.wait_idle();
    p.end()
}
