//! The encode benchmark: one export through the real job code (`jobs::export_blocking`), timed,
//! then each output scored with VMAF against the source scaled to the output's size.
//! Driven by `scripts/bench/run.sh`; prints one JSON line.
//!
//! encode_bench --case NAME --src FILE --target ID [--format TEXT] [--clips N --clip-len S
//!              --clip-step S] --out DIR [--no-vmaf]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::Instant;

use hasami_core::encode::ClipJob;
use hasami_core::jobs::{self, ExportSpec, JobEvent, Tools};
use hasami_core::project::Filters;
use hasami_core::targets::{self, Format};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn child_cpu_secs() -> f64 {
    // SAFETY: getrusage fills the struct we pass.
    unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_CHILDREN, &mut u);
        let t = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
        t(u.ru_utime) + t(u.ru_stime)
    }
}

/// VMAF of `out` against `src` from `start` for `len` s, scaled to the output's size and rate.
fn vmaf(src: &Path, start: f64, len: f64, out: &Path, w: u32, h: u32, fps: f64) -> Option<f64> {
    let graph = format!(
        "[0:v]setpts=PTS-STARTPTS,format=yuv420p[d];[1:v]setpts=PTS-STARTPTS,scale={w}:{h}:flags=bicubic,fps={fps},format=yuv420p[r];[d][r]libvmaf=n_threads=12:n_subsample=3"
    );
    let o = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-loglevel", "info", "-i"])
        .arg(out)
        .args(["-ss", &start.to_string(), "-t", &len.to_string(), "-i"])
        .arg(src)
        .args(["-lavfi", &graph, "-f", "null", "-"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let err = String::from_utf8_lossy(&o.stderr);
    err.lines().rev().find_map(|l| l.split("VMAF score:").nth(1)).and_then(|s| s.trim().parse().ok())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let case = arg(&args, "--case").unwrap_or_else(|| "case".into());
    let src = PathBuf::from(arg(&args, "--src").expect("--src"));
    let out_dir = PathBuf::from(arg(&args, "--out").expect("--out"));
    let target_id = arg(&args, "--target").expect("--target");
    let clips_n: usize = arg(&args, "--clips").map_or(0, |s| s.parse().unwrap());
    let clip_len: f64 = arg(&args, "--clip-len").map_or(30.0, |s| s.parse().unwrap());
    let clip_step: f64 = arg(&args, "--clip-step").map_or(3.0, |s| s.parse().unwrap());
    let no_vmaf = args.iter().any(|a| a == "--no-vmaf");
    let threads: u32 = arg(&args, "--threads").map_or(0, |s| s.parse().unwrap());

    let info = hasami_core::probe::probe(Path::new("ffprobe"), &src).expect("probe");
    let mut target = targets::find(&targets::builtin(), &target_id).expect("target").clone();
    if let Some(f) = arg(&args, "--format") {
        target = target.with_format(Format::parse(&f).expect("format"));
    }
    let clip = |start: f64, end: f64| ClipJob {
        source: src.clone(),
        start,
        end,
        speed: 1.0,
        mute: false,
        volume: 1.0,
        src_width: info.width,
        src_height: info.height,
        src_fps: info.fps,
        src_has_audio: info.has_audio,
        filters: Filters::default(),
        upscale: false,
        label: String::new(),
        audio_track: 0,
        subs: None,
        hdr: None,
        soundtrack: None,
    };
    let clips: Vec<ClipJob> = if clips_n == 0 {
        vec![clip(0.0, info.duration)]
    } else {
        (0..clips_n).map(|i| clip(i as f64 * clip_step, (i as f64 * clip_step + clip_len).min(info.duration))).collect()
    };
    let _ = std::fs::remove_dir_all(&out_dir);
    std::fs::create_dir_all(&out_dir).unwrap();
    let spec = ExportSpec {
        clips: clips.clone(),
        sequence: false,
        joins: Default::default(),
        target: target.clone(),
        out_dir: out_dir.clone(),
        base_name: case.clone(),
        names: vec![],
        threads,
        grid: None,
        name_by_time: false,
        replace: vec![],
        soundtrack: None,
    };
    let tools = Tools { ffmpeg: "ffmpeg".into(), ffprobe: "ffprobe".into(), gifski: None };
    // Encodes per output: every step that is not a first pass.
    let runs: Mutex<Vec<usize>> = Mutex::new(vec![0; clips.len()]);
    let item = Mutex::new(0usize);
    let cancel = AtomicBool::new(false);
    let cpu0 = child_cpu_secs();
    let t0 = Instant::now();
    let ev = jobs::export_blocking(&spec, &tools, &cancel, &|e| match e {
        JobEvent::Item(i) => *item.lock().unwrap() = i,
        JobEvent::Step(s) => {
            eprintln!("  {s}");
            if !s.ends_with("pass 1") && !s.ends_with("preparing") {
                runs.lock().unwrap()[*item.lock().unwrap()] += 1;
            }
        }
        _ => {}
    });
    let wall = t0.elapsed().as_secs_f64();
    let cpu = child_cpu_secs() - cpu0;
    let outputs = match ev {
        JobEvent::Done(o) => o,
        other => {
            println!("{}", serde_json::json!({ "case": case, "error": format!("{other:?}") }));
            std::process::exit(1);
        }
    };
    let runs = runs.into_inner().unwrap();
    let fps = targets::fps_for(&target, info.fps);
    let outs: Vec<serde_json::Value> = outputs
        .iter()
        .zip(&clips)
        .zip(&runs)
        .map(|((o, c), r)| {
            let score = if no_vmaf { None } else { vmaf(&src, c.start, c.src_len(), &o.path, o.width, o.height, fps) };
            serde_json::json!({ "bytes": o.bytes, "w": o.width, "h": o.height, "attempts": r, "vmaf": score })
        })
        .collect();
    println!(
        "{}",
        serde_json::json!({
            "case": case, "target": target_id, "encoder": target.encoder.id(), "limit": target.max_bytes,
            "wall": wall, "cpu_pct": 100.0 * cpu / wall, "outputs": outs,
        })
    );
}
