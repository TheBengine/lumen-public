//! Performance benchmark: `cargo run --release --features bench --bin bench -- [folder]`.
//! Without a folder it generates 500 mixed images in `%TEMP%\lumen-bench` once and reuses them.
//! Exit code 1 if any target is missed.
//!
//! `bench thumbs <folder> [runs]` times the thumbnails of a folder read from the disk itself (the
//! files are dropped from Windows' memory first), alone and while background work runs.
//! `bench copy <from> <to> [pairs] [small,medium,photos,large]` copies files made in a folder of its own under
//! `<from>` into one under `<to>`, one after the other and several at once in turn; both folders are
//! removed afterwards. `large` needs 8 GB.
//! `bench view <folder>`: what the viewer's pictures cost at each size, one at a time and in parallel.
//! `bench store <thumbs folder>`: reading cached thumbnails as separate files against one packed file.

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use image::{ImageEncoder, RgbImage};
use lumen_lib::edit::export::{export_one, ExportItem};
use lumen_lib::db::Db;
use lumen_lib::decode::{decode_for_display, decode_thumbnail, encode_jpeg};
use lumen_lib::edit::recipe::{Rect, Recipe};
use lumen_lib::fileops::jobs::NoJob;
use lumen_lib::fileops::journal::recycle_one;
use lumen_lib::fileops::{copy_files, move_files, rename, ConflictPolicy, Transfer};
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

/// Drops a file from Windows' file cache: opening it unbuffered while nobody else has it open does that.
fn forget_cached(path: &Path) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt;
    const NO_BUFFERING: u32 = 0x2000_0000;
    std::fs::OpenOptions::new().read(true).custom_flags(NO_BUFFERING).open(path).map(drop).map_err(|e| format!("{}: {e}", path.display()))
}

fn ms(d: Duration) -> String {
    format!("{:.0}", d.as_secs_f64() * 1000.0)
}

/// `label: median of n (all runs)`.
fn summary(label: &str, runs: &[Duration]) {
    let mut sorted = runs.to_vec();
    sorted.sort();
    let all: Vec<String> = runs.iter().map(|d| ms(*d)).collect();
    println!("{label:<44} {:>7} ms   ({})", ms(sorted[sorted.len() / 2]), all.join(", "));
}

/// Files a screen of the grid shows.
const SCREEN: usize = 40;

fn bench_thumbs(folder: &Path, runs: usize) -> Result<(), String> {
    let listing = scan_folder(folder).map_err(|e| format!("scan failed: {e:?}"))?;
    let paths: Vec<PathBuf> = listing.files.iter().map(|e| PathBuf::from(&e.path)).collect();
    if paths.len() < 2 * SCREEN {
        return Err("too few pictures in the folder".into());
    }
    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).saturating_sub(1).max(1);
    println!("{}: {} files, {workers} workers", folder.display(), paths.len());
    let (mut first, mut all, mut during) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..runs {
        for behind in [false, true] {
            paths.iter().try_for_each(|p| forget_cached(p))?;
            let dir = std::env::temp_dir().join(format!("lumen-bench-cache-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let (tx, rx) = mpsc::channel::<String>();
            let tx = std::sync::Mutex::new(tx);
            let queue = ThumbQueue::new(Arc::new(ThumbCache::new(dir.clone())), workers, move |ev| {
                let (ThumbEvent::Ready { path } | ThumbEvent::Failed { path, .. }) = ev;
                let _ = tx.lock().unwrap().send(path);
            });
            let generation = queue.open_view("bench", folder);
            // The screen shows the last files, so the background (in name order) is elsewhere.
            let screen: std::collections::HashSet<String> = paths.iter().rev().take(SCREEN).map(|p| p.to_string_lossy().into_owned()).collect();
            let screen_paths: Vec<PathBuf> = screen.iter().map(PathBuf::from).collect();
            let rest: Vec<PathBuf> = paths.iter().filter(|p| !screen.contains(&*p.to_string_lossy())).cloned().collect();
            let start = if behind {
                queue.enqueue_uncached("bench", rest, generation);
                std::thread::sleep(Duration::from_millis(300));
                let t = Instant::now();
                queue.set_visible("bench", screen_paths);
                t
            } else {
                let t = Instant::now();
                queue.set_visible("bench", screen_paths);
                queue.enqueue_uncached("bench", rest, generation);
                t
            };
            let (mut on_screen, mut got) = (0, 0);
            while got < paths.len() {
                let path = rx.recv_timeout(Duration::from_secs(120)).map_err(|_| "timed out waiting for thumbnails")?;
                got += 1;
                if screen.contains(&path) {
                    on_screen += 1;
                    if on_screen == SCREEN {
                        if behind { &mut during } else { &mut first }.push(start.elapsed());
                        if behind {
                            break;
                        }
                    }
                }
            }
            if !behind {
                all.push(start.elapsed());
            }
            // Leaving the folder drops what is waiting, so the queue ends quickly.
            queue.close_view("bench");
            drop(queue);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    summary(&format!("{SCREEN} on screen, just opened"), &first);
    summary(&format!("{SCREEN} on screen, background work running"), &during);
    summary("the whole folder", &all);
    Ok(())
}

/// Times copying one after the other against several at once, in pairs that take turns at going first.
fn bench_copy(from: &Path, to: &Path, pairs: usize, kinds: &str) -> Result<(), String> {
    let src = from.join(format!("lumen-bench-copy-from-{}", std::process::id()));
    let dst = to.join(format!("lumen-bench-copy-to-{}", std::process::id()));
    let result = (|| -> Result<(), String> {
        std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
        for (kind, count, size) in [("small", 2000usize, 12usize << 10), ("medium", 500, 1 << 20), ("photos", 200, 5 << 20), ("large", 4, 1 << 30)] {
            if !kinds.split(',').any(|k| k == kind) {
                continue;
            }
            let dir = src.join(kind);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let files: Vec<PathBuf> = (0..count).map(|i| dir.join(format!("f{i:05}.jpg"))).collect();
            let block: Vec<u8> = (0..size.min(1 << 20)).map(|k| (k * 31 + (k >> 9)) as u8).collect();
            for p in &files {
                use std::io::Write;
                let mut f = std::fs::File::create(p).map_err(|e| e.to_string())?;
                for _ in 0..size / block.len() {
                    f.write_all(&block).map_err(|e| e.to_string())?;
                }
                f.sync_all().map_err(|e| e.to_string())?;
            }
            for (shape, what) in [("loose files", files.clone()), ("as a folder", vec![dir.clone()])] {
                let mut times = [Vec::new(), Vec::new()];
                for pair in 0..pairs {
                    for turn in 0..2 {
                        let several = (pair + turn) % 2;
                        files.iter().try_for_each(|p| forget_cached(p))?;
                        let target = dst.join("run");
                        std::fs::create_dir(&target).map_err(|e| e.to_string())?;
                        let on_moved = |_: &Path, _: &Path| {};
                        let mut t = Transfer::real(&on_moved, &recycle_one, &|_| {}, &NoJob);
                        if several == 0 {
                            t.parallel = None;
                        }
                        let start = Instant::now();
                        let done = copy_files(&t, &what, &target, ConflictPolicy::Ask).map_err(|e| format!("copy failed: {e:?}"))?;
                        times[several].push(start.elapsed());
                        if !done.iter().all(|r| matches!(r, lumen_lib::fileops::FileResult::Done { .. })) {
                            return Err("a file was not copied".into());
                        }
                        std::fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
                let faster = times[0].iter().zip(&times[1]).filter(|(one, many)| many < one).count();
                println!("{count} {kind}, {shape}: several at once faster in {faster} of {pairs} pairs");
                summary("  one after the other", &times[0]);
                summary("  several at once", &times[1]);
            }
            std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    for dir in [&src, &dst] {
        if let Err(e) = std::fs::remove_dir_all(dir) {
            eprintln!("could not remove {}: {e}", dir.display());
        }
    }
    result
}

/// `bench thumbs …` and `bench copy …`; None for the ordinary benchmark.
fn run_mode() -> Option<Result<(), String>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runs = |i: usize| args.get(i).and_then(|n| n.parse().ok()).unwrap_or(3);
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["thumbs", folder, ..] => Some(bench_thumbs(Path::new(folder), runs(2))),
        ["copy", from, to, ..] => {
            let kinds = args.get(4).map_or("small,photos", String::as_str);
            Some(bench_copy(Path::new(from), Path::new(to), runs(3), kinds))
        }
        _ => None,
    }
}

/// Files the size-by-size comparison decodes (each at every size).
const VIEW_COUNT: usize = 12;

fn median(mut ms: Vec<f64>) -> f64 {
    ms.sort_by(f64::total_cmp);
    ms[ms.len() / 2]
}

/// Cost of one picture at each long edge: decode, scale and JPEG encode, as the viewer's route does.
fn bench_view(folder: &Path) -> Result<bool, String> {
    let listing = scan_folder(folder).map_err(|e| format!("scan failed: {e:?}"))?;
    let paths: Vec<PathBuf> = listing.files.iter().map(|e| PathBuf::from(&e.path)).take(VIEW_COUNT).collect();
    if paths.is_empty() {
        return Err("no pictures in the folder".into());
    }
    let t = Instant::now();
    let bytes: usize = paths.iter().filter_map(|p| std::fs::read(p).ok()).map(|b| b.len()).sum();
    println!("{} files, {:.1} MB each, read in {:.1} ms each", paths.len(), bytes as f64 / 1e6 / paths.len() as f64, t.elapsed().as_secs_f64() * 1e3 / paths.len() as f64);
    println!("{:>6} {:>8} {:>11} {:>8} {:>14}", "edge", "filter", "median ms", "KB", "8 at once, /s");
    for (edge, sharp, quality) in [(480, false, 85), (960, false, 80), (1280, false, 80), (1600, false, 80), (1920, true, 90), (2560, true, 90)] {
        let make = |p: &Path| {
            let img = if sharp { decode_for_display(p, edge) } else { decode_thumbnail(p, edge) };
            img.map(|i| encode_jpeg(&i, quality, [0; 3]).len()).map_err(|e| format!("{}: {e:?}", p.display()))
        };
        let (mut ms, mut size) = (Vec::new(), 0);
        for p in &paths {
            let t = Instant::now();
            size += make(p)?;
            ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let total = paths.len() * 3;
        let t = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= total || make(&paths[i % paths.len()]).is_err() {
                        return;
                    }
                });
            }
        });
        let rate = total as f64 / t.elapsed().as_secs_f64();
        println!("{edge:>6} {:>8} {:>11.1} {:>8} {rate:>14.0}", if sharp { "sharp" } else { "quick" }, median(ms), size / paths.len() / 1024);
    }
    Ok(true)
}

/// Thumbnails one by one from their own files, then the same bytes from one packed file. The
/// folder is only read; the packed copy goes to the temp folder and is deleted again.
fn bench_store(folder: &Path) -> Result<bool, String> {
    use std::os::windows::fs::{FileExt, OpenOptionsExt};
    let io = |e: std::io::Error| e.to_string();
    let t = Instant::now();
    let mut files: Vec<(PathBuf, u64)> = std::fs::read_dir(folder)
        .map_err(io)?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jpg"))
        .filter_map(|e| e.metadata().ok().map(|m| (e.path(), m.len())))
        .collect();
    println!("listing {} thumbnails: {:.0} ms", files.len(), t.elapsed().as_secs_f64() * 1e3);
    // Names are hashes: this is a random sample.
    files.truncate(3000);
    let ms_each = |t: Instant, n: usize| t.elapsed().as_secs_f64() * 1e3 / n as f64;
    let mut packed = Vec::new();
    let mut spans = Vec::new();
    let t = Instant::now();
    for (p, _) in &files {
        let b = std::fs::read(p).map_err(io)?;
        spans.push((packed.len() as u64, b.len()));
        packed.extend_from_slice(&b);
    }
    println!("separate files, first read: {:.3} ms each", ms_each(t, files.len()));
    let t = Instant::now();
    for (p, _) in &files {
        std::hint::black_box(std::fs::read(p).map_err(io)?);
    }
    println!("separate files, read again: {:.3} ms each", ms_each(t, files.len()));
    let pack = std::env::temp_dir().join(format!("lumen-bench-pack-{}.bin", std::process::id()));
    std::fs::write(&pack, &packed).map_err(io)?;
    let measured = (|| {
        // FILE_FLAG_NO_BUFFERING: from the disk, not from Windows' memory. Whole sectors only.
        let raw = std::fs::OpenOptions::new().read(true).custom_flags(0x2000_0000).open(&pack)?;
        const SECTOR: u64 = 4096;
        let mut buf = vec![0u8; 4 << 20];
        let at = buf.as_ptr().align_offset(SECTOR as usize);
        let t = Instant::now();
        for i in 0..spans.len() {
            let (off, len) = spans[i * 7919 % spans.len()];
            let start = off / SECTOR * SECTOR;
            let end = (off + len as u64).div_ceil(SECTOR) * SECTOR;
            let _ = raw.seek_read(&mut buf[at..at + (end - start) as usize], start)?;
        }
        println!("one packed file, from the disk: {:.3} ms each", ms_each(t, spans.len()));
        let f = std::fs::File::open(&pack)?;
        for (off, len) in &spans {
            f.seek_read(&mut buf[..*len], *off)?;
        }
        let t = Instant::now();
        for (off, len) in &spans {
            f.seek_read(&mut buf[..*len], *off)?;
        }
        println!("one packed file, read again: {:.3} ms each", ms_each(t, spans.len()));
        Ok::<_, std::io::Error>(())
    })();
    std::fs::remove_file(&pack).map_err(io)?;
    measured.map_err(io)?;
    Ok(true)
}

fn run() -> Result<bool, String> {
    if let (Some(mode), Some(folder)) = (std::env::args().nth(1), std::env::args().nth(2)) {
        match mode.as_str() {
            "view" => return bench_view(Path::new(&folder)),
            "store" => return bench_store(Path::new(&folder)),
            _ => {}
        }
    }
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
    queue.open_view("bench", &folder);
    queue.enqueue("bench", paths.clone(), Priority::Visible);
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
    if let Some(done) = run_mode() {
        if let Err(e) = done {
            eprintln!("bench error: {e}");
            std::process::exit(1);
        }
        return;
    }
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
