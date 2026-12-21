//! The pipeline pre-build, the warm-up's second half: every pipeline of the
//! title's shader pack made ahead of a run into the host pipeline library
//! the run reads (`<cache>/pipelines`), so that a first run, and a first
//! visit to any place, compiles nothing the pack lists.
//!
//! Each pack record becomes the creation stream the engine would hand the
//! device for that pipeline (`winmac_game::pipelines`), which goes through
//! the run's own code (`winmac_gpu::pipeline::Prebuild`): a pipeline is
//! only ever used if its host description is the run's, byte for byte.
//! Records whose states cannot be named, or whose shaders are refused, are
//! counted by cause and skipped. The library is saved as it grows: an
//! interrupted pre-build keeps its work, and the next one finds those
//! pipelines there.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::Result;
use winmac_game::pipelines::{self, Named, Unnamed};
use winmac_game::{sgd5, shaderpack};
use winmac_gpu::pipeline::{self, Prebuild};
use winmac_shader::{Container, FourCC, HwStage, native_programs};

use crate::shader::{MAX_FILE, Source, databases_and_sources};
use crate::translate::lock;

/// Where a native program's container is: file, source, and its stage.
type Found = (usize, usize, HwStage);
type ProgramId = [u8; 24];

#[derive(Default)]
struct ProgramIndex {
    first: HashMap<ProgramId, Found>,
    stages: HashMap<(ProgramId, HwStage), Found>,
    engine: HashMap<(ProgramId, u64, HwStage), Found>,
    prefer_engine: bool,
}

fn remember_first<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Found>, key: K, found: Found) {
    let previous = map.entry(key).or_insert(found);
    *previous = (*previous).min(found);
}

impl ProgramIndex {
    fn insert(&mut self, id: ProgramId, found: Found, engine_hashes: &[u64]) {
        if !self.prefer_engine {
            remember_first(&mut self.first, id, found);
            return;
        }
        let stage = found.2;
        remember_first(&mut self.stages, (id, stage), found);
        for &hash in engine_hashes {
            remember_first(&mut self.engine, (id, hash, stage), found);
        }
    }

    fn merge(&mut self, other: Self) {
        for (k, v) in other.first {
            remember_first(&mut self.first, k, v);
        }
        for (k, v) in other.stages {
            remember_first(&mut self.stages, k, v);
        }
        for (k, v) in other.engine {
            remember_first(&mut self.engine, k, v);
        }
    }

    fn get(&self, id: ProgramId, hash: Option<u64>, stages: &[HwStage]) -> Option<Found> {
        if !self.prefer_engine {
            return self.first.get(&id).copied();
        }
        hash.and_then(|hash| stages.iter().filter_map(|&stage| self.engine.get(&(id, hash, stage))).min())
            .or_else(|| stages.iter().filter_map(|&stage| self.stages.get(&(id, stage))).min())
            .copied()
    }
}

const FIRST_GRAPHICS_STAGES: &[HwStage] = &[HwStage::Vs, HwStage::Ms];

/// One pipeline to make: a graphics or compute record of the pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Job {
    Graphics(usize),
    Compute(usize),
}

/// `WINMAC_PREBUILD_COMPUTE_ONLY=1`: opt-in mode that restricts prebuild to
/// compute pipelines only (skipping graphics pipelines).
fn compute_only_on() -> bool {
    std::env::var("WINMAC_PREBUILD_COMPUTE_ONLY")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn select_jobs(compute_len: usize, graphics_len: usize, compute_only: bool) -> Vec<Job> {
    let mut jobs: Vec<Job> = (0..compute_len).map(Job::Compute).collect();
    if !compute_only {
        jobs.extend((0..graphics_len).map(Job::Graphics));
    }
    jobs
}

/// Estimated compile weight for LPT (Longest Processing Time first) ordering:
/// sum of native stage program byte lengths, with a graphics tie-breaker.
fn job_lpt_weight(
    job: Job,
    compute: &[shaderpack::Compute<'_>],
    graphics: &[shaderpack::Graphics<'_>],
) -> (usize, bool) {
    match job {
        Job::Compute(i) => (compute[i].stage.program.len(), false),
        Job::Graphics(i) => (
            graphics[i]
                .stages
                .iter()
                .flatten()
                .map(|s| s.program.len())
                .sum(),
            true,
        ),
    }
}

/// Orders `todo` so early-used pipelines (`later == false`) always run first,
/// and within each priority bucket heaviest pipelines run first (LPT) to
/// minimize worker tail latency.
fn sort_todo_lpt(todo: &mut [(bool, Job)], weight: impl Fn(Job) -> (usize, bool)) {
    todo.sort_by_key(|&(later, job)| (later, std::cmp::Reverse(weight(job)), job));
}

pub fn run(paths: &[PathBuf], threads: usize, recent: bool) -> Result<()> {
    let started = Instant::now();
    let metal = std::env::var("WINMAC_GPU").is_ok_and(|v| v.eq_ignore_ascii_case("metal"));
    let cfg = winmac_core::Config::load()?;
    if metal {
        pipeline::enable_prebuild_mode();
        winmac_gpu::use_metal_cache(cfg.cache_subdir("metal")?);
    }
    pipeline::use_pipeline_cache(cfg.cache_subdir("pipelines")?);
    eprintln!(
        "{}",
        if recent {
            "Indexing recent shader pack pipelines..."
        } else {
            "Indexing shader pack pipelines..."
        }
    );
    let paths: Vec<PathBuf> = paths
        .iter()
        .cloned()
        .map(winmac_core::normalize_host_path)
        .collect();
    // The files that hold shaders (or the pack itself): pre-filter and read
    // in parallel (up to 4 I/O workers), then sort by path for deterministic
    // ordering across runs.
    let candidates: Vec<PathBuf> = paths
        .iter()
        .flat_map(|root| {
            walkdir::WalkDir::new(root)
                .into_iter()
                .filter_map(Result::ok)
        })
        .filter(|e| e.file_type().is_file() && e.metadata().is_ok_and(|m| m.len() <= MAX_FILE))
        .map(|e| e.into_path())
        .collect();
    let io_workers = threads.clamp(1, 4).min(candidates.len().max(1));
    let next_candidate = AtomicUsize::new(0);
    let loaded_files: Mutex<Vec<(PathBuf, Vec<u8>)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..io_workers {
            s.spawn(|| {
                let mut local = Vec::new();
                loop {
                    let i = next_candidate.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = candidates.get(i) else { break };
                    if crate::discovery::has_shader_or_pack(path).unwrap_or(false)
                        && let Ok(data) = std::fs::read(path)
                    {
                        local.push((path.clone(), data));
                    }
                }
                if !local.is_empty() {
                    lock(&loaded_files).extend(local);
                }
            });
        }
    });
    let mut files = loaded_files.into_inner().unwrap_or_else(|e| e.into_inner());
    files.sort_by(|a, b| a.0.cmp(&b.0));

    // It ships beside the shader databases.
    let found = (files.iter())
        .filter(|(_, d)| d.starts_with(shaderpack::MAGIC) || sgd5::is_sgd5(d))
        .find_map(|(p, d)| Some((p, shaderpack::find(d)?)));
    let Some((pack_path, pack)) = found else {
        println!("pipelines    no shader pack among the files: nothing to pre-build");
        return Ok(());
    };
    let pack = shaderpack::Pack::parse(&pack).map_err(anyhow::Error::msg)?;
    let graphics: Vec<shaderpack::Graphics> = pack.graphics().collect();
    let compute: Vec<shaderpack::Compute> = pack.compute().collect();

    // Parse each file's SGD5 databases and raw DXBC sources once (in parallel
    // when multiple files are present), preserving `files` index order.
    let prefer_engine = metal;
    let use_pack_compute = metal;
    let parse_workers = threads.max(1).min(files.len().max(1));
    let next_file = AtomicUsize::new(0);
    type ParsedFile<'a> = (Vec<sgd5::Database<'a>>, Vec<Source<'a>>);
    let parsed_slots: Vec<Mutex<Option<ParsedFile<'_>>>> =
        (0..files.len()).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..parse_workers {
            s.spawn(|| {
                loop {
                    let i = next_file.fetch_add(1, Ordering::Relaxed);
                    let Some((_, data)) = files.get(i) else { break };
                    let pair = databases_and_sources(data);
                    *lock(&parsed_slots[i]) = Some(pair);
                }
            });
        }
    });
    let mut sources: Vec<Vec<Source<'_>>> = Vec::with_capacity(files.len());
    let mut databases = Vec::new();
    let mut engine_hashes = Vec::with_capacity(files.len());
    for slot in parsed_slots {
        let (file_databases, file_sources) = slot
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or_default();
        let mut hashes = HashMap::<usize, Vec<u64>>::new();
        if prefer_engine {
            for shader in file_databases.iter().flat_map(|db| db.shaders.iter().flatten()) {
                hashes.entry(shader.record.offset).or_default().push(shader.hash);
            }
        }
        databases.extend(file_databases);
        engine_hashes.push(hashes);
        sources.push(file_sources);
    }

    // Every container by the hash instructions its native program starts
    // with, which the pack's programs start with too. Each worker fills a
    // thread-local index with zero lock contention and merges once at exit.
    let programs = Mutex::new(ProgramIndex { prefer_engine, ..ProgramIndex::default() });
    for (f, list) in sources.iter().enumerate() {
        let next = AtomicUsize::new(0);
        let hashes = &engine_hashes[f];
        std::thread::scope(|s| {
            for _ in 0..threads.min(list.len()) {
                s.spawn(|| {
                    let mut local = ProgramIndex { prefer_engine, ..ProgramIndex::default() };
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(source) = list.get(i) else { break };
                        let Some(bytes) = source.bytes() else {
                            continue;
                        };
                        let engine_hashes: &[u64] = match source {
                            Source::Packed(record) => hashes.get(&record.offset).map_or(&[], Vec::as_slice),
                            Source::Raw { .. } => &[],
                        };
                        for (id, stage) in program_ids(&bytes) {
                            local.insert(id, (f, i, stage), engine_hashes);
                        }
                    }
                    lock(&programs).merge(local);
                });
            }
        });
    }
    let programs = programs.into_inner().unwrap_or_else(|e| e.into_inner());
    let named = Named::find(&pack, &databases);
    eprintln!(
        "{}: shader pack, {} graphics and {} compute pipelines; states named: {} depth-stencil, {} rasteriser, {} blend",
        pack_path.display(),
        graphics.len(),
        compute.len(),
        named.depth.len(),
        named.raster.len(),
        named.blend.len(),
    );

    let container = |code: &[u8], hash, stages: &[HwStage]| -> Option<(Vec<u8>, HwStage)> {
        let (f, i, stage) = programs.get(shaderpack::program_id(code)?, hash, stages)?;
        let bytes = sources[f][i].bytes()?;
        // As the title passes it: the container's own size.
        let size = u32::from_le_bytes(bytes.get(0x18..0x1c)?.try_into().ok()?) as usize;
        Some((bytes.get(..size)?.to_vec(), stage))
    };
    // A job's pipeline, or why it has none.
    let prepare = |job: Job| -> Result<Prebuild, String> {
        let g = match job {
            Job::Graphics(i) => &graphics[i],
            Job::Compute(i) => {
                let record = &compute[i];
                if let Some((cs, _)) = container(record.stage.program, Some(record.shader_hash), &[HwStage::Cs]) {
                    return Ok(Prebuild::compute(&cs));
                }
                if !use_pack_compute {
                    return Err("shader not found".into());
                }
                return pack_compute(record);
            }
        };
        let [ps, vs, gs, ..] = g.stages;
        if g.stages[3..].iter().any(Option::is_some) {
            let stages = shaderpack::STAGES[3..]
                .iter()
                .zip(&g.stages[3..])
                .filter_map(|(&name, stage)| stage.is_some().then_some(name))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!("unsupported packed graphics stages: {stages}"));
        }
        let program = vs.or(gs).ok_or("vertex or mesh program is absent")?;
        let (first, stage) = container(program.program, Some(g.shader_hash), FIRST_GRAPHICS_STAGES)
            .ok_or("vertex or mesh shader container not found")?;
        let pixel = match ps {
            Some(ps) => Some(container(ps.program, None, &[HwStage::Ps]).ok_or("pixel shader container not found")?.0),
            None => None,
        };
        let mesh = match stage {
            HwStage::Ms => true,
            HwStage::Vs => false,
            _ => return Err("first stage not a vertex or mesh shader".into()),
        };
        let stream = pipelines::stream(g, &named, &first, mesh, pixel.as_deref()).map_err(unnamed_state)?;
        // SAFETY: the stream points at `first`, `pixel` and its own input
        // elements, all alive here.
        Ok(unsafe { Prebuild::graphics(stream.bytes()) })
    };

    // A job's shaders as a run names them (diagnostics).
    let shaders_of = |job: Job| {
        let label = |stage_name, code, hash, stages: &[HwStage]| match container(code, hash, stages) {
            Some((c, _)) => format!("{stage_name} {}", &blake3::hash(&c).to_hex()[..16]),
            None => format!("{stage_name} ?"),
        };
        let names = match job {
            Job::Compute(i) => vec![label("compute", compute[i].stage.program, Some(compute[i].shader_hash), &[HwStage::Cs])],
            Job::Graphics(i) => {
                let g = &graphics[i];
                let [ps, vs, gs, ..] = g.stages;
                let first = vs
                    .map(|s| ("vertex", s.program))
                    .or(gs.map(|s| ("mesh", s.program)));
                first
                    .into_iter()
                    .map(|(name, code)| label(name, code, Some(g.shader_hash), FIRST_GRAPHICS_STAGES))
                    .chain(ps.map(|s| label("pixel", s.program, None, &[HwStage::Ps])))
                    .collect()
            }
        };
        format!("[{}]", names.join(", "))
    };
    let compute_only = compute_only_on();
    if compute_only {
        eprintln!(
            "WINMAC_PREBUILD_COMPUTE_ONLY=1: pre-building compute pipelines only ({} compute, {} graphics skipped)",
            compute.len(),
            graphics.len()
        );
    }
    let jobs = select_jobs(compute.len(), graphics.len(), compute_only);
    // Diagnostics, `WINMAC_PREBUILD_KEYS=<file>`: make nothing, list each
    // record's key (what a run lists pipelines by) with its shaders and
    // state as a run's `WINMAC_PIPELINE_LOG` has them, or why it is
    // skipped; and the records each source named states for.
    let keys_only = std::env::var_os("WINMAC_PREBUILD_KEYS");
    if keys_only.is_some() {
        let mut by: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for g in &graphics {
            for (kind, h) in [
                ("depth-stencil", g.depth_stencil_hash),
                ("rasteriser", g.rasterizer_hash),
                ("blend", g.blend_hash),
            ] {
                *by.entry((kind, named.source.get(&h).copied().unwrap_or("not named")))
                    .or_default() += 1;
            }
        }
        for ((kind, source), n) in by {
            println!("  {kind:<14} {source:<12} {n:>6} records");
        }
    }
    let skipped: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());
    let skip = |why: String| *lock(&skipped).entry(why).or_default() += 1;
    // First every record's key, which needs no translation: what a
    // pre-build put in the library is skipped, what an earlier run drew
    // with is made first.
    let lines: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let todo: Mutex<Vec<(bool, Job)>> = Mutex::new(Vec::new());
    let selected = Mutex::new(HashSet::new());
    let listed = AtomicUsize::new(0);
    each(&jobs, threads, |job| match prepare(job) {
        Ok(p) if keys_only.is_some() => {
            lock(&lines).push(format!("{}\t{job:?}\t{}", p.key(), p.describe()))
        }
        Ok(p) => {
            let key = p.key();
            let early = pipeline::wanted_early(&key);
            if recent && !early {
                return;
            }
            if recent && !lock(&selected).insert(key.clone()) {
                return;
            }
            if pipeline::prebuilt(&key) {
                listed.fetch_add(1, Ordering::Relaxed);
                return;
            }
            lock(&todo).push((!early, job));
        }
        Err(why) => {
            if keys_only.is_some() {
                lock(&lines).push(format!("-\t{job:?}\t{}\t{why}", shaders_of(job)));
            }
            skip(why);
        }
    });
    let listed = listed.into_inner();
    if let Some(file) = keys_only {
        std::fs::write(file, lock(&lines).join("\n"))?;
        return Ok(());
    }
    let mut todo = todo.into_inner().unwrap_or_else(|e| e.into_inner());
    if recent {
        let unmatched: usize = lock(&skipped).values().sum();
        println!(
            "Recent pipelines: {} unique matches from {} pack records ({unmatched} unkeyed, {listed} already cached)",
            todo.len() + listed,
            jobs.len()
        );
        // Report build failures only for the selected subset below.
        lock(&skipped).clear();
        if todo.is_empty() {
            if listed > 0 {
                println!("Metal pipelines: all {listed} recent pipelines already cached");
            } else {
                println!("No matching history. Play once with this cache before preparing recent pipelines.");
            }
            return Ok(());
        }
    } else if metal && todo.is_empty() && listed > 0 {
        println!("Metal pipelines: all {listed} pipelines already cached");
        return Ok(());
    }
    sort_todo_lpt(&mut todo, |job| job_lpt_weight(job, &compute, &graphics));
    let todo: Vec<Job> = todo.into_iter().map(|(_, job)| job).collect();

    let next = AtomicUsize::new(0);
    let resolved = AtomicUsize::new(0);
    let (made0, loaded0) = pipeline::pipeline_counts();
    let counts = || {
        let (made, loaded) = pipeline::pipeline_counts();
        (made - made0, loaded - loaded0)
    };
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads.min(todo.len()))
            .map(|_| {
                s.spawn(|| {
                    while let Some(&job) = todo.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if let Err(why) = prepare(job).and_then(|p| p.make()) {
                            skip(why);
                        } else if metal {
                            resolved.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                })
            })
            .collect();
        let (n, what) = (todo.len(), "pipelines to make");
        crate::translate::report(pack_path, n, what, &next, started, &workers, || {
            if metal {
                return format!("; {} Metal states resolved", resolved.load(Ordering::Relaxed));
            }
            let (made, loaded) = counts();
            format!("; {made} made, {loaded} found in the library")
        });
    });
    if metal {
        pipeline::save_pipeline_cache();
        let [hits, added, failed, saved] = pipeline::finish_metal_prebuild()
            .ok_or_else(|| anyhow::anyhow!("Metal prebuild did not create a device"))?;
        let shards_loaded = pipeline::metal_archive_shards_loaded();
        let done = resolved.into_inner() + listed;
        let total = if recent { todo.len() + listed } else { jobs.len() };
        let skipped_n = total.saturating_sub(done);
        if listed > 0 {
            println!(
                "Metal pipelines: {done} of {total} resolved ({listed} already cached), {skipped_n} skipped, {hits} archive hits, {added} added, {failed} write failures, saved={saved}"
            );
        } else {
            println!(
                "Metal pipelines: {done} of {total} resolved, {skipped_n} skipped, {hits} archive hits, {added} added, {failed} write failures, saved={saved}"
            );
        }
        if let Some(summary) = pipeline::metal_archive_summary() {
            println!("metal_archive    {summary}");
        }
        for (why, n) in lock(&skipped).iter() {
            println!("  {n:>7}  skipped: {why}");
        }
        anyhow::ensure!(
            metal_archive_usable(saved, hits, added, failed, listed, shards_loaded),
            "no usable Metal archive persisted"
        );
        return Ok(());
    }
    pipeline::save_pipeline_cache();
    let (made, loaded) = counts();
    println!(
        "pipelines    {} in the pack, {:.1} s: {made} made, {} already in the library",
        jobs.len(),
        started.elapsed().as_secs_f64(),
        listed + loaded as usize,
    );
    for (why, n) in lock(&skipped).iter() {
        println!("  {n:>7}  skipped: {why}");
    }
    Ok(())
}

fn unnamed_state(error: Unnamed) -> String {
    match error {
        Unnamed::DepthStencil => "depth-stencil state not named",
        Unnamed::Rasterizer => "rasteriser state not named",
        Unnamed::Blend => "blend state not named",
        Unnamed::Metadata => "metadata not read",
    }.to_owned()
}

/// Runs `f` on every job, on `threads` threads.
fn each(jobs: &[Job], threads: usize, f: impl Fn(Job) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads.min(jobs.len()) {
            s.spawn(|| {
                while let Some(&job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    f(job);
                }
            });
        }
    });
}

/// Reconstructs a compute shader only when the pack contains the program and
/// the complete FSPX bindings for it. A wave halt requires debugger support.
fn pack_compute(record: &shaderpack::Compute<'_>) -> Result<Prebuild, String> {
    let code = record.stage.program;
    let id = shaderpack::program_id(code).ok_or("shader not found")?;
    let cs = record.fspx_container().ok_or("shader not found")?;
    if program_ids(&cs).as_slice() != [(id, HwStage::Cs)] {
        return Err("pack compute metadata does not describe the program".into());
    }
    let instructions = winmac_shader::gfx10::decode(code).map_err(|_| "pack compute program does not decode")?;
    if instructions.iter().any(|inst| inst.name() == Some("s_sethalt")) {
        return Err("pack compute program uses a wave halt".into());
    }
    Ok(Prebuild::compute(&cs))
}

/// The hash instructions each native program of a container starts with.
fn program_ids(bytes: &[u8]) -> Vec<(ProgramId, HwStage)> {
    let Ok(c) = Container::parse(bytes) else {
        return Vec::new();
    };
    let Some(part) = c.part(FourCC::DXIL).or(c.part(FourCC::ACCC)) else {
        return Vec::new();
    };
    native_programs(part.data)
        .map(|programs| {
            (programs.iter())
                .filter_map(|p| Some((shaderpack::program_id(&p.code)?, p.stage)))
                .collect()
        })
        .unwrap_or_default()
}

/// Whether the Metal pipeline archive is usable after a prebuild pass.
///
/// Succeeds when this pass persisted or hit an archive (`saved == 1` with at
/// least one resolved or pre-listed pipeline), or when pre-cached pipelines
/// already exist in loaded archive shards (`listed > 0 && shards_loaded > 0`)
/// with zero archive write failures even if the few remaining uncached jobs
/// produced no new shard writes.
fn metal_archive_usable(
    saved: u64,
    hits: u64,
    added: u64,
    failed: u64,
    listed: usize,
    shards_loaded: u64,
) -> bool {
    (saved == 1 && (hits + added > 0 || listed > 0))
        || (listed > 0 && shards_loaded > 0 && failed == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_hash_selects_a_stage_compatible_container_independent_of_scan_order() {
        let program = [42; 24];
        let earlier = (0, 2, HwStage::Vs);
        let matching = (0, 3, HwStage::Vs);
        let pixel = (0, 1, HwStage::Ps);
        for order in [[(matching, 9), (pixel, 9), (earlier, 8)], [(earlier, 8), (pixel, 9), (matching, 9)]] {
            let mut index = ProgramIndex { prefer_engine: true, ..ProgramIndex::default() };
            for (found, hash) in order {
                index.insert(program, found, &[hash]);
            }
            assert_eq!(index.get(program, Some(9), FIRST_GRAPHICS_STAGES), Some(matching));
            assert_eq!(index.get(program, Some(99), FIRST_GRAPHICS_STAGES), Some(earlier));
            assert_eq!(index.get(program, None, &[HwStage::Ps]), Some(pixel));
            assert_eq!(index.get(program, Some(9), &[HwStage::Cs]), None);
        }
    }

    #[test]
    fn metal_archive_usability_accepts_loaded_warm_cache_without_new_writes() {
        // Cold first build and incremental archive reuse.
        assert!(metal_archive_usable(1, 0, 10, 0, 0, 0));
        assert!(metal_archive_usable(1, 5, 0, 0, 0, 2));
        // Warm cache already loaded with zero write failures, only failing XPC leftovers remained.
        assert!(metal_archive_usable(0, 0, 0, 0, 28126, 175));
        // Real write failures still fail.
        assert!(!metal_archive_usable(0, 0, 0, 1, 28126, 175));
        // Missing/unloaded archive shards still fail even if a stale prebuilt list exists.
        assert!(!metal_archive_usable(0, 0, 0, 0, 28126, 0));
        // Cold run with nothing resolved or cached still fails.
        assert!(!metal_archive_usable(0, 0, 0, 0, 0, 0));
        // Loaded shards alone without any resolved or listed pipelines still fails.
        assert!(!metal_archive_usable(0, 0, 0, 0, 0, 175));
    }

    #[test]
    fn program_index_merge_is_deterministic_across_order() {
        let id = [7u8; 24];
        let a = (0, 1, HwStage::Vs);
        let b = (0, 5, HwStage::Vs);
        let c = (1, 0, HwStage::Ps);

        let build = |prefer_engine: bool, swap_order: bool| {
            let mut left = ProgramIndex { prefer_engine, ..ProgramIndex::default() };
            let mut right = ProgramIndex { prefer_engine, ..ProgramIndex::default() };
            left.insert(id, b, &[11]);
            left.insert(id, c, &[22]);
            right.insert(id, a, &[11]);
            if swap_order {
                right.merge(left);
                right
            } else {
                left.merge(right);
                left
            }
        };

        for prefer_engine in [false, true] {
            let ab = build(prefer_engine, false);
            let ba = build(prefer_engine, true);
            assert_eq!(
                ab.get(id, Some(11), FIRST_GRAPHICS_STAGES),
                ba.get(id, Some(11), FIRST_GRAPHICS_STAGES)
            );
            assert_eq!(ab.get(id, Some(11), FIRST_GRAPHICS_STAGES), Some(a));
            if prefer_engine {
                assert_eq!(ab.get(id, Some(22), &[HwStage::Ps]), Some(c));
                assert_eq!(ba.get(id, Some(22), &[HwStage::Ps]), Some(c));
            }
        }
    }

    #[test]
    fn select_jobs_compute_only_omits_graphics() {
        let all = select_jobs(2, 3, false);
        assert_eq!(
            all,
            vec![
                Job::Compute(0),
                Job::Compute(1),
                Job::Graphics(0),
                Job::Graphics(1),
                Job::Graphics(2),
            ]
        );
        let compute_only = select_jobs(2, 3, true);
        assert_eq!(compute_only, vec![Job::Compute(0), Job::Compute(1)]);
    }

    #[test]
    fn lpt_ordering_runs_heaviest_jobs_first_within_each_priority_bucket() {
        let mut todo = vec![
            (true, Job::Compute(0)),   // weight 100
            (true, Job::Graphics(0)),  // weight 500
            (false, Job::Compute(1)),  // weight 200
            (false, Job::Graphics(1)), // weight 200 (graphics tie-breaker wins)
            (false, Job::Compute(2)),  // weight 800
            (true, Job::Compute(3)),   // weight 500 (loses tie-breaker to Graphics(0))
        ];
        sort_todo_lpt(&mut todo, |job| match job {
            Job::Compute(0) => (100, false),
            Job::Graphics(0) => (500, true),
            Job::Compute(1) => (200, false),
            Job::Graphics(1) => (200, true),
            Job::Compute(2) => (800, false),
            Job::Compute(3) => (500, false),
            _ => (0, false),
        });
        let ordered: Vec<Job> = todo.into_iter().map(|(_, j)| j).collect();
        assert_eq!(
            ordered,
            vec![
                Job::Compute(2),
                Job::Graphics(1),
                Job::Compute(1),
                Job::Graphics(0),
                Job::Compute(3),
                Job::Compute(0),
            ]
        );
    }
}
