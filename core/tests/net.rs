//! Network checks, never run by default (`cargo test -p hasami-core --test net -- --ignored`).
//! They fetch a few seconds of a Creative Commons film through the system yt-dlp.

use std::sync::mpsc;

use hasami_core::ytdlp::{self, DlEvent, Download};

/// Big Buck Bunny (Blender Foundation, CC BY 3.0).
const URL: &str = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";

#[test]
#[ignore = "needs the network and yt-dlp"]
fn info_and_a_three_second_part() {
    let Some(tool) = hasami_core::tools::which("yt-dlp") else {
        eprintln!("no yt-dlp: skipped");
        return;
    };
    let info = ytdlp::fetch_info(&tool, URL, None).expect("info");
    assert!(info.title.to_lowercase().contains("bunny"), "{}", info.title);
    assert!(info.duration.unwrap_or(0.0) > 60.0);
    let dir = std::env::temp_dir().join(format!("hasami-net-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (tx, rx) = mpsc::channel();
    let d = Download { url: URL.into(), out_dir: dir.clone(), section: Some((10.0, 13.0)), quality: hasami_core::ytdlp::Quality::P720, live: false, ffmpeg: hasami_core::tools::which("ffmpeg"), cookies_from_browser: None, name: None };
    ytdlp::download(&tool, d, move |ev| {
        let _ = tx.send(ev);
    })
    .join();
    let last = rx.try_iter().last().expect("an event");
    let DlEvent::Done(path) = last else { panic!("{last:?}") };
    let size = std::fs::metadata(&path).unwrap().len();
    println!("downloaded {} ({size} bytes)", path.display());
    assert!(size > 10_000 && size < 20_000_000);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Resolves a real Reddit post you name, without cookies and without downloading it:
/// `HASAMI_REDDIT_URL=https://www.reddit.com/r/…/comments/…/ cargo test -p hasami-core --test net reddit -- --ignored --nocapture`
#[test]
#[ignore = "needs the network, curl, yt-dlp and HASAMI_REDDIT_URL"]
fn reddit_post_resolves() {
    use hasami_core::reddit;
    let (Ok(url), Some(tool)) = (std::env::var("HASAMI_REDDIT_URL"), hasami_core::tools::which("yt-dlp")) else {
        eprintln!("no HASAMI_REDDIT_URL or no yt-dlp: skipped");
        return;
    };
    let link = reddit::link(&url).expect("a Reddit post link");
    let curl = hasami_core::tools::which("curl");
    for f in reddit::read(curl.as_deref(), &tool, &link, None).expect("the post's media") {
        println!("{} · {} · {}×{} · {}", f.origin.label(), ytdlp::site_of(&f.origin.url), f.info.width, f.info.height, f.info.title);
    }
}

/// 4chan's live board list: reachable, parsed, and the boards the built-in targets name are in it.
#[test]
#[ignore = "needs the network and curl"]
fn fourchan_board_limits_are_live() {
    use hasami_core::fourchan;
    let Some(curl) = hasami_core::tools::which("curl") else {
        eprintln!("no curl: skipped");
        return;
    };
    let l = fourchan::fetch(&curl, 20).expect("the board list");
    assert!(l.boards.len() > 50, "{}", l.boards.len());
    let mut all = hasami_core::targets::builtin();
    for t in all.iter().filter(|t| !t.board.is_empty()) {
        let b = l.board(&t.board).unwrap_or_else(|| panic!("no board {}", t.board));
        println!("/{}/: {} bytes · {} s · sound {} (built in: {} bytes · {} s)", b.board, b.video_bytes(), b.max_webm_duration, b.webm_audio, t.max_bytes, t.max_duration);
    }
    let changed = fourchan::apply(&mut all, &l);
    println!("{changed} target(s) differ from the built-in values or their stamp");
}
