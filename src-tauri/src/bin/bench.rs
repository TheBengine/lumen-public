//! Performance benchmark: `cargo run --release --features bench --bin bench -- [folder]`.
//! Without a folder it generates 500 mixed images in `%TEMP%\lumen-bench` once and reuses them.
//! Exit code 1 if any target is missed.

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use image::{ImageEncoder, RgbImage};
use lumen_lib::edit::export::{export_one, ExportItem};
use lumen_lib::db::Db;
use lumen_lib::edit::recipe::{Rect, Recipe};
use lumen_lib::fileops::jobs::NoJob;
use lumen_lib::fileops::journal::recycle_one;
use lumen_lib::fileops::{move_files, rename, ConflictPolicy, Transfer};
use lumen_lib::library::search::SearchQuery;
use lumen_lib::library::FileStat;
use lumen_lib::scan::scan_folder;
use lumen_lib::thumbs::{Priority, ThumbCache, ThumbEvent, ThumbQueue};

const SCAN_TARGET: Duration = Duration::from_millis(100);
const COLD_TARGET: Duration = Duration::from_secs(3);
const WARM_TARGET: Duration = Duration::from_millis(300);
const WARM_COUNT: usize = 60;
const EDIT_TARGET: Duration = Duration::from_millis(1500);
const FILE_BATCH_TARGET: Duration = Duration::from_secs(1);
const SEARCH_TARGET: Duration = Duration::from_millis(200);
const FILE_BATCH: usize = 100;
const LIBRARY_ROWS: usize = 50_000;

/// Photo-like content: smooth gradients plus per-pixel noise so codecs do realistic work.
fn photo(w: u32, h: u32, seed: u32) -> RgbImage {
    let mut state = seed.wrapping_mul(2654435761).wrapping_add(1);
    RgbImage::from_fn(w, h, |x, y| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let n = (state & 15) as u8;
        let r = ((x * 255 / w) as u8).wrapping_add(seed as u8).saturating_add(n);
        let g = ((y * 255 / h) as u8).saturating_add(n);
        let b = (((x + y) * 255 / (w + h)) as u8).wrapping_add((seed >> 3) as u8);
        image::Rgb([r, g, b])
    })
}

fn write_fixture(dir: &Path, i: usize, kind: &str) -> Result<(), String> {
    let seed = i as u32;
    match kind {
        "jpg" => {
            let img = photo(4000, 3000, seed);
            let f = std::fs::File::create(dir.join(format!("photo_{i:03}.jpg"))).map_err(|e| e.to_string())?;
            image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(f), 85)
                .encode_image(&img)
                .map_err(|e| e.to_string())
        }
        "png" => {
            let img = photo(1600, 1200, seed);
            let f = std::fs::File::create(dir.join(format!("shot_{i:03}.png"))).map_err(|e| e.to_string())?;
            image::codecs::png::PngEncoder::new(std::io::BufWriter::new(f))
                .write_image(img.as_raw(), 1600, 1200, image::ExtendedColorType::Rgb8)
                .map_err(|e| e.to_string())
        }
        "webp" => {
            let img = photo(1600, 1200, seed);
            let f = std::fs::File::create(dir.join(format!("web_{i:03}.webp"))).map_err(|e| e.to_string())?;
            image::codecs::webp::WebPEncoder::new_lossless(std::io::BufWriter::new(f))
                .write_image(img.as_raw(), 1600, 1200, image::ExtendedColorType::Rgb8)
                .map_err(|e| e.to_string())
        }
        "jxl" => {
            use zune_core::{bit_depth::BitDepth, colorspace::ColorSpace, options::EncoderOptions};
            let (w, h) = (1600usize, 1200usize);
            let img = photo(w as u32, h as u32, seed);
            let opts = EncoderOptions::new(w, h, ColorSpace::RGB, BitDepth::Eight);
            let mut out = Vec::new();
            zune_jpegxl::JxlSimpleEncoder::new(img.as_raw(), opts)
                .encode(&mut out)
                .map_err(|e| format!("{e:?}"))?;
            std::fs::write(dir.join(format!("art_{i:03}.jxl")), out).map_err(|e| e.to_string())
        }
        _ => unreachable!(),
    }
}

fn generate(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut jobs: Vec<(usize, &'static str)> = Vec::new();
    let mut i = 0;
    for (kind, n) in [("jpg", 400), ("png", 50), ("webp", 30), ("jxl", 20)] {
        for _ in 0..n {
            jobs.push((i, kind));
            i += 1;
        }
    }
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let jobs = Arc::new(std::sync::Mutex::new(jobs));
    let dir = dir.to_path_buf();
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let jobs = jobs.clone();
            let dir = dir.clone();
            std::thread::spawn(move || -> Result<(), String> {
                loop {
                    let job = jobs.lock().unwrap().pop();
                    let Some((i, kind)) = job else { return Ok(()) };
                    write_fixture(&dir, i, kind).map_err(|e| format!("{kind} #{i}: {e}"))?;
                }
            })
        })
        .collect();
    for h in handles {
        h.join().map_err(|_| "generator thread panicked".to_string())??;
    }
    Ok(())
}

fn report(name: &str, got: Duration, target: Duration) -> bool {
    let ok = got < target;
    println!(
        "{:<28} {:>9.1} ms   target < {:>5} ms   {}",
        name,
        got.as_secs_f64() * 1000.0,
        target.as_millis(),
        if ok { "PASS" } else { "FAIL" }
    );
    ok
}

/// Saves one 24 MP JPEG with crop + brightness/contrast. Source and the `Redigeret` output both
/// live in a temp folder and are removed afterwards.
fn bench_edit() -> Result<bool, String> {
    let dir = std::env::temp_dir().join(format!("lumen-bench-edit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let src = dir.join("big_6000x4000.jpg");
    let img = photo(6000, 4000, 7);
    let f = std::fs::File::create(&src).map_err(|e| e.to_string())?;
    image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(f), 90)
        .encode_image(&img)
        .map_err(|e| e.to_string())?;
    drop(img);
    let item = ExportItem {
        path: src.to_string_lossy().into_owned(),
        recipe: Recipe { crop: Rect { x: 0.1, y: 0.1, w: 0.8, h: 0.8 }, brightness: 0.2, contrast: 0.1, ..Recipe::default() },
        format: None,
        quality: None,
        replace: false,
        max_edge: None,
        metadata: Default::default(),
        previous_copy: None,
    };
    let t = Instant::now();
    let outcome = export_one(&item, "Redigeret").map_err(|e| format!("edit export failed: {e:?}"));
    let took = t.elapsed();
    let size = outcome.as_ref().ok().and_then(|o| std::fs::metadata(&o.output).ok()).map(|m| m.len());
    let _ = std::fs::remove_dir_all(&dir);
    outcome?;
    println!("edit output: {} KB", size.unwrap_or(0) / 1024);
    Ok(report("edit save 24 MP crop+adjust", took, EDIT_TARGET))
}

/// Moves 100 files into a subfolder on the same drive, then renames them with a template.
/// Everything lives in a temp folder that is removed afterwards.
fn bench_files() -> Result<bool, String> {
    let dir = std::env::temp_dir().join(format!("lumen-bench-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let target = dir.join("sorted");
    std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
    let files: Vec<PathBuf> = (0..FILE_BATCH)
        .map(|i| {
            let p = dir.join(format!("IMG_{i:04}.jpg"));
            std::fs::write(&p, [0u8; 4096]).map(|_| p)
        })
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let on_moved = |_: &Path, _: &Path| {};
    let t = Transfer::real(&on_moved, &recycle_one, &|_| {}, &NoJob);

    let start = Instant::now();
    let moved = move_files(&t, &files, &target, ConflictPolicy::Ask).map_err(|e| format!("move failed: {e:?}"))?;
    let move_took = start.elapsed();
    let placed: Vec<PathBuf> = (0..FILE_BATCH).map(|i| target.join(format!("IMG_{i:04}.jpg"))).collect();
    let all_moved = placed.iter().all(|p| p.exists());

    let start = Instant::now();
    let renamed = rename::apply(&placed, "Ferie {nr:3}", 1, &on_moved).map_err(|e| format!("rename failed: {e:?}"));
    let rename_took = start.elapsed();
    let _ = std::fs::remove_dir_all(&dir);
    let renamed = renamed?;
    if !all_moved || moved.len() != FILE_BATCH || renamed.len() != FILE_BATCH {
        println!("file batch: moved {} / renamed {} of {FILE_BATCH}  FAIL", moved.len(), renamed.len());
        return Ok(false);
    }
    let mut ok = report(&format!("move {FILE_BATCH} files (same drive)"), move_took, FILE_BATCH_TARGET);
    ok &= report(&format!("rename {FILE_BATCH} files"), rename_took, FILE_BATCH_TARGET);
    Ok(ok)
}

/// Searches 50 000 rated files in an in-memory library.
fn bench_search() -> Result<bool, String> {
    let db = Db::open_in_memory().map_err(|e| format!("{e:?}"))?;
    let rows: Vec<(String, FileStat)> = (0..LIBRARY_ROWS)
        .map(|i| {
            let path = format!(r"C:\Fotos\{}\img{i:05}.jpg", i / 500);
            (path, FileStat { size: 1, modified_ms: i as i64, id: None })
        })
        .collect();
    db.set_rating(&rows, 3).map_err(|e| format!("{e:?}"))?;
    let q = SearchQuery { text: "img4 jpg".into(), min_stars: Some(2), rejected: false, unrated: false };
    let start = Instant::now();
    let hits = db.search(&q, |_| true).map_err(|e| format!("{e:?}"))?;
    let took = start.elapsed();
    println!("search hits: {}{}", hits.paths.len(), if hits.capped { " (capped)" } else { "" });
    Ok(report(&format!("search {LIBRARY_ROWS} known files"), took, SEARCH_TARGET))
}

fn run() -> Result<bool, String> {
    let folder = match std::env::args().nth(1) {
        Some(f) => PathBuf::from(f),
        None => {
            let dir = std::env::temp_dir().join("lumen-bench");
            let marker = dir.join(".complete");
            if !marker.exists() {
                println!("generating 500 fixtures in {} ...", dir.display());
                let t = Instant::now();
                generate(&dir)?;
                std::fs::write(&marker, b"500").map_err(|e| e.to_string())?;
                println!("generated in {:.1} s", t.elapsed().as_secs_f64());
            }
            dir
        }
    };

    let t = Instant::now();
    let listing = scan_folder(&folder).map_err(|e| format!("scan failed: {e:?}"))?;
    let scan = t.elapsed();
    let paths: Vec<PathBuf> = listing.files.iter().map(|e| PathBuf::from(&e.path)).collect();
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).saturating_sub(1).max(1);
    println!("folder: {}  files: {}  cores: {}  workers: {}", folder.display(), paths.len(), workers + 1, workers);

    // Cold: empty cache in a fresh temp dir.
    let cache_dir = std::env::temp_dir().join(format!("lumen-bench-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache_dir);
    let cache = Arc::new(ThumbCache::new(cache_dir.clone()));
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    let tx = std::sync::Mutex::new(tx);
    let queue = ThumbQueue::new(cache.clone(), workers, move |ev| {
        let msg = match ev {
            ThumbEvent::Ready { path } => Ok(path),
            ThumbEvent::Failed { path, error } => Err(format!("{path}: {error:?}")),
        };
        let _ = tx.lock().unwrap().send(msg);
    });
    let t = Instant::now();
    queue.enqueue(paths.clone(), Priority::Visible);
    let mut failed = 0;
    for _ in 0..paths.len() {
        match rx.recv_timeout(Duration::from_secs(120)) {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                failed += 1;
                eprintln!("thumbnail failed: {e}");
            }
            Err(_) => return Err("timed out waiting for thumbnails".into()),
        }
    }
    let cold = t.elapsed();

    // Warm: first 60 files read straight from the cache.
    let t = Instant::now();
    let mut missing = 0;
    for p in paths.iter().take(WARM_COUNT) {
        if cache.get(p).is_none() {
            missing += 1;
        }
    }
    let warm = t.elapsed();

    println!();
    let mut ok = report("scan", scan, SCAN_TARGET);
    ok &= report("cold thumbnails (all)", cold, COLD_TARGET);
    ok &= report(&format!("warm get() x{WARM_COUNT}"), warm, WARM_TARGET);
    if failed > 0 || missing > 0 {
        println!("failed thumbnails: {failed}, warm misses: {missing}  FAIL");
        ok = false;
    }
    drop(queue);
    let _ = std::fs::remove_dir_all(&cache_dir);
    ok &= bench_edit()?;
    ok &= bench_files()?;
    ok &= bench_search()?;
    Ok(ok)
}

fn main() {
    match run() {
        Ok(true) => println!("\nall targets met"),
        Ok(false) => {
            println!("\ntargets MISSED");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("bench error: {e}");
            std::process::exit(1);
        }
    }
}
