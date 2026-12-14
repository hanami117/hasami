//! Single instance and the `hsm` socket: JSON lines over `$XDG_RUNTIME_DIR/hasami.sock`. A
//! second `hasami FILE` hands its files to the running one and leaves.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use hasami_ctl::{Reply, Request};
use rune::AppHandle;

use crate::state::State;

pub type Listener = UnixListener;

/// Takes the socket, or hands `items` (files and links) to the Hasami that already has it
/// (`Err`: leave now).
pub fn claim(items: &[String]) -> Result<Option<Listener>, ()> {
    let path = hasami_core::paths::ctl_socket();
    let req = if items.is_empty() { Request::Show } else { Request::Open { items: items.to_vec() } };
    if let Ok(r) = hasami_ctl::send(&req) {
        println!("hasami: already running: {}", r.message);
        return Err(());
    }
    // Nobody answered: a stale socket from a crash, or none.
    let _ = std::fs::remove_file(&path);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match UnixListener::bind(&path) {
        Ok(l) => {
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            Ok(Some(l))
        }
        Err(e) => {
            hasami_core::log::warn(format!("no control socket at {} ({e}); hsm won't reach this window", path.display()));
            Ok(None)
        }
    }
}

/// Opens files and links, from `hsm open` or the command line: files join the Library, links
/// get download cards. Returns how many files and links there were, and the files not found.
pub fn open_items(s: &mut State, items: Vec<String>) -> (usize, usize, usize) {
    let (urls, files): (Vec<String>, Vec<String>) = items.into_iter().partition(|i| hasami_core::ytdlp::url_in(i).is_some());
    let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).filter(|p| p.is_absolute() && p.exists()).collect();
    let missing = files.len() - paths.len();
    if !paths.is_empty() {
        s.add_paths(&paths);
    }
    for u in &urls {
        crate::download::add_url(s, u.clone());
    }
    (paths.len(), urls.len(), missing)
}

fn answer(s: &mut State, req: Request) -> Reply {
    match req {
        Request::Status => {
            let jobs: Vec<String> = s.x.running().map(|j| format!("{} → {} {:.0}% ({})", j.name, j.target, j.frac * 100.0, j.step)).collect();
            let target = crate::export::effective(s).map(|t| format!("{} ({})", t.id, t.default_format().id())).unwrap_or_default();
            let mut m = format!("hasami {} · {} source(s) · {} clip(s) · target {target}", hasami_core::version_line(), s.doc.sources.len(), s.doc.clips.len());
            if !jobs.is_empty() {
                m.push_str(&format!(" · exporting: {}", jobs.join("; ")));
            }
            let active = s.batch.active();
            if active > 0 {
                m.push_str(&format!(" · batch: {active} in the queue"));
            }
            Reply::ok(m)
        }
        Request::Open { items } => {
            let (files, links, missing) = open_items(s, items);
            if let Some(h) = &s.handle {
                h.open();
            }
            let m = format!("added {files} file(s), {links} link(s)");
            if missing > 0 { Reply::err(format!("{m}; {missing} not found")) } else { Reply::ok(m) }
        }
        Request::Export { target, format } => {
            if let Some(t) = target {
                let Some(i) = hasami_core::targets::find(&s.x.targets, &t).and_then(|x| s.x.targets.iter().position(|y| y.id == x.id)) else {
                    return Reply::err(format!("no target named {t} (see `hsm targets`)"));
                };
                crate::export::choose_target(s, i);
            }
            if let Some(f) = format {
                let Some(found) = s.x.current().and_then(|t| t.find_format(&f)) else {
                    return Reply::err(format!("this target has no format {f} (see `hsm targets`)"));
                };
                s.doc.format = Some(found.id());
            }
            match crate::export::start_from_ctl(s) {
                Ok(m) => Reply::ok(m),
                Err(e) => Reply::err(e),
            }
        }
        Request::Batch(args) => match crate::batch::from_ctl(s, &args) {
            Ok(ids) => {
                let dir = args.out.clone().unwrap_or_else(|| crate::batch::out_dir(s).display().to_string());
                Reply::ok(format!("queued {} file(s) → {} in {dir}", ids.len(), args.target)).with(serde_json::json!({ "ids": ids }))
            }
            Err(e) => Reply::err(e),
        },
        Request::BatchStatus { ids } => {
            let items = crate::batch::status(s, &ids);
            let left = items.iter().filter(|i| !i.is_finished()).count();
            Reply::ok(format!("{left} of {} still converting", items.len())).with(serde_json::to_value(items).unwrap_or_default())
        }
        Request::Show => {
            if let Some(h) = &s.handle {
                h.open();
            }
            Reply::ok("shown")
        }
        Request::Quit => {
            if let Some(h) = &s.handle {
                h.quit();
            }
            Reply::ok("bye")
        }
    }
}

/// Answers `hsm` on a thread; each request runs on the UI thread through the handle.
pub fn serve(listener: Listener, handle: AppHandle<State>) {
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            let Ok(mut write) = stream.try_clone() else { continue };
            if BufReader::new(stream).read_line(&mut line).is_err() {
                continue;
            }
            let reply = match serde_json::from_str::<Request>(&line) {
                Ok(req) => {
                    let (tx, rx) = mpsc::channel();
                    handle.update(move |s: &mut State, t| {
                        t.instant();
                        let _ = tx.send(answer(s, req));
                    });
                    rx.recv_timeout(Duration::from_secs(4)).unwrap_or_else(|_| Reply::err("Hasami is busy"))
                }
                Err(e) => Reply::err(format!("bad request: {e}")),
            };
            let _ = writeln!(write, "{}", serde_json::to_string(&reply).unwrap_or_default());
        }
    });
}

/// Removes the socket when the window closes.
pub fn release() {
    let _ = std::fs::remove_file(hasami_core::paths::ctl_socket());
}
