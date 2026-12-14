//! Preview benchmark (stage 2 spike): libmpv SW render → packed BGRA, as the app does, minus the
//! GPU upload. Silent (`ao=null`), no window.
//!
//! ```sh
//! cargo run --release -p hasami-media --example bench -- FILE [--box 1280x720] [--hwdec no|auto-copy] [--secs 8]
//! ```
//! Prints one Markdown table row per measurement.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hasami_media::{Options, Player, Seek};

fn cpu_seconds() -> f64 {
    // utime + stime of this process, in clock ticks (100 Hz on Linux).
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let rest = stat.rsplit_once(')').map(|x| x.1).unwrap_or("");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let tick = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    (tick(11) + tick(12)) / 100.0
}

fn rss_mb() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        .map_or(0.0, |kb| kb / 1024.0)
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn player(opts: Options, counter: Arc<AtomicU64>) -> Player {
    Player::new(
        opts,
        Box::new(move |_f| {
            counter.fetch_add(1, Ordering::Relaxed);
        }),
        Box::new(|_| {}),
    )
    .expect("mpv")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = PathBuf::from(args.first().expect("usage: bench FILE [--box WxH] [--hwdec X] [--secs N]"));
    let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let (bw, bh) = arg("--box")
        .and_then(|b| b.split_once('x').map(|(w, h)| (w.parse().unwrap_or(0), h.parse().unwrap_or(0))))
        .unwrap_or((0u32, 0u32));
    let hwdec = arg("--hwdec").unwrap_or_else(|| "no".into());
    let secs: f64 = arg("--secs").and_then(|s| s.parse().ok()).unwrap_or(8.0);
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    let opts = |extra: &[(&str, &str)]| Options {
        audio: false,
        hwdec: hwdec.clone(),
        extra: extra.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    };
    let wait = Duration::from_secs(20);

    // 1. Real-time playback at 1×.
    let n = Arc::new(AtomicU64::new(0));
    let p = player(opts(&[]), n.clone());
    p.set_box(bw, bh);
    p.load_and_wait(&file, Some(0.0), wait).expect("load");
    let fps = p.get_f64("container-fps").unwrap_or(0.0);
    let (vw, vh) = (p.get_i64("dwidth").unwrap_or(0), p.get_i64("dheight").unwrap_or(0));
    std::thread::sleep(Duration::from_millis(300));
    p.reset_stats();
    p.keep_samples(true);
    let (c0, t0, n0) = (cpu_seconds(), Instant::now(), n.load(Ordering::Relaxed));
    p.set_pause(false);
    std::thread::sleep(Duration::from_secs_f64(secs));
    let (c1, t1, n1) = (cpu_seconds(), Instant::now(), n.load(Ordering::Relaxed));
    let wall = (t1 - t0).as_secs_f64();
    let st = p.stats();
    let mut samples = st.samples.clone();
    let drops = p.get_i64("frame-drop-count").unwrap_or(0) + p.get_i64("decoder-frame-drop-count").unwrap_or(0);
    let delayed = p.get_i64("vo-delayed-frame-count").unwrap_or(0);
    let rss = rss_mb();
    let (rw, rh) = hasami_media::player::fit_size(vw as u32, vh as u32, bw, bh);
    println!(
        "| {name} | {vw}x{vh}@{fps:.0} | {rw}x{rh} | {hwdec} | realtime | {:.1} fps | CPU {:.0}% | render avg {:.2} ms p95 {:.2} max {:.2} | copy {:.2} ms | due→sink avg {:.2} max {:.2} ms | drops {drops} delayed {delayed} | RSS {rss:.0} MB |",
        (n1 - n0) as f64 / wall,
        (c1 - c0) / wall * 100.0,
        st.render_avg_ms(),
        pct(&mut samples, 0.95) * 1e3,
        st.render_max * 1e3,
        st.copy_avg_ms(),
        st.latency_avg_ms(),
        st.latency_max * 1e3,
    );

    // 2. Seek latency, paused: command → frame handed over.
    p.set_pause(true);
    std::thread::sleep(Duration::from_millis(200));
    let dur = p.get_f64("duration").unwrap_or(10.0);
    for mode in [Seek::Keyframe, Seek::Exact] {
        let mut times = Vec::new();
        let mut x: u64 = 12345;
        for _ in 0..12 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let t = (x >> 11) as f64 / (1u64 << 53) as f64 * (dur - 1.0);
            let (f0, r0, _) = p.counters();
            let s = Instant::now();
            let flag = if mode == Seek::Exact { "absolute+exact" } else { "absolute+keyframes" };
            p.command(&["seek", &format!("{t:.3}"), flag]).expect("seek");
            if p.wait_until(wait, |f, r, _| r > r0 && f > f0).is_ok() {
                times.push(s.elapsed().as_secs_f64());
            }
        }
        let avg = times.iter().sum::<f64>() / times.len().max(1) as f64;
        println!(
            "| {name} | {vw}x{vh}@{fps:.0} | {rw}x{rh} | {hwdec} | seek {:?} | n={} | avg {:.0} ms | p50 {:.0} ms | max {:.0} ms |",
            mode,
            times.len(),
            avg * 1e3,
            pct(&mut times.clone(), 0.5) * 1e3,
            pct(&mut times, 1.0) * 1e3
        );
    }
    // Frame steps, paused.
    for (label, cmd) in [("frame-step", "frame-step"), ("frame-back-step", "frame-back-step")] {
        p.command(&["seek", &format!("{:.3}", dur / 2.0), "absolute+exact"]).ok();
        std::thread::sleep(Duration::from_millis(300));
        let mut times = Vec::new();
        for _ in 0..10 {
            let (f0, _, _) = p.counters();
            let s = Instant::now();
            p.command(&[cmd]).expect("step");
            if p.wait_until(wait, |f, _, _| f > f0).is_ok() {
                times.push(s.elapsed().as_secs_f64());
            }
        }
        let avg = times.iter().sum::<f64>() / times.len().max(1) as f64;
        println!("| {name} | {vw}x{vh}@{fps:.0} | {rw}x{rh} | {hwdec} | {label} | n={} | avg {:.0} ms | max {:.0} ms |", times.len(), avg * 1e3, pct(&mut times, 1.0) * 1e3);
    }
    drop(p);

    // 3. Throughput: no clock, no audio; how many frames per second decode + render can do.
    let n = Arc::new(AtomicU64::new(0));
    let p = player(opts(&[("untimed", "yes"), ("aid", "no"), ("video-sync", "display-desync")]), n.clone());
    p.set_box(bw, bh);
    p.load_and_wait(&file, Some(0.0), wait).expect("load");
    let (c0, t0, n0) = (cpu_seconds(), Instant::now(), n.load(Ordering::Relaxed));
    p.set_pause(false);
    std::thread::sleep(Duration::from_secs_f64(secs.min(5.0)));
    let (c1, t1, n1) = (cpu_seconds(), Instant::now(), n.load(Ordering::Relaxed));
    let wall = (t1 - t0).as_secs_f64();
    println!(
        "| {name} | {vw}x{vh}@{fps:.0} | {rw}x{rh} | {hwdec} | max throughput | {:.0} fps | CPU {:.0}% |",
        (n1 - n0) as f64 / wall,
        (c1 - c0) / wall * 100.0
    );
}
