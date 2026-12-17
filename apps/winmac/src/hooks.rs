//! The hooks placed in the title's own code. For the Metal structures'
//! memory (`WINMAC_METAL_RT_FREE`): the table is the profile's `[bvh]`, else
//! `winmac_game::hooks` (`crate::tables::bvh`). For the crowd and traffic
//! densities and the draw distance (`winmac_hle::population`): the table is
//! `winmac_game::hooks`. The detours are the loader's.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `xmem_alloc_wc_256_or_break` and `xmem_free_bvh` as they were.
static BVH_ALLOC: AtomicUsize = AtomicUsize::new(0);
static BVH_FREE: AtomicUsize = AtomicUsize::new(0);

/// Beside `xmem_alloc_wc_256_or_break(size)`: the function as it was makes the block, and the
/// layer remembers it (`winmac_gpu::bvh::structure_block`). The title's structure memory
/// stays the title's.
extern "system" fn bvh_alloc(size: u64) -> u64 {
    // SAFETY: the function as it was, which takes the size and returns the address.
    let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(BVH_ALLOC.load(Ordering::Acquire)) };
    let at = original(size);
    winmac_hle::bvh::structure_block(at, size);
    at
}

/// Beside `xmem_free_bvh(memory)`: the layer ends what it holds at the address
/// (`winmac_gpu::bvh::structure_freed`), then the function as it was gives the memory back;
/// its `rax` is passed back.
extern "system" fn bvh_freed(memory: u64) -> u64 {
    winmac_hle::bvh::structure_freed(memory);
    // SAFETY: the function as it was, which takes the address.
    let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(BVH_FREE.load(Ordering::Acquire)) };
    original(memory)
}

/// mac (`WINMAC_METAL_RT`): where the title counts its failed allocations of structure memory, for the
/// counters' line.
/// Read only where the structure memory's alloc is the code the table names.
pub fn bvh_failures(base: usize) {
    let Ok(Some((table, _))) = crate::tables::bvh(None) else { return };
    let (alloc, Some(at)) = (&table.alloc, table.alloc_fail) else { return };
    // SAFETY: the image is mapped at `base`; the entry's bytes are read.
    if unsafe { std::slice::from_raw_parts((base + alloc.rva) as *const u8, alloc.entry.len()) } == &alloc.entry[..] {
        winmac_hle::bvh::alloc_failures_at(base + at);
    }
}

/// mac (`WINMAC_METAL_RT_FREE=1`): detours `xmem_alloc_wc_256_or_break`
/// and `xmem_free_bvh` in the image at `base`, both or neither (both entries compared first),
/// to observe them, and gives `winmac_gpu::bvh` the structure arena's global. Call before the
/// title runs.
pub fn bvh_memory(base: usize) -> bool {
    let (table, origin) = match crate::tables::bvh(None) {
        Ok(Some(found)) => found,
        Ok(None) => {
            tracing::warn!("hook: none in the table (xmem_alloc_wc_256_or_break, xmem_free_bvh, g_mem_bvh_arena_q): WINMAC_METAL_RT_FREE does nothing");
            return false;
        }
        Err(why) => {
            tracing::warn!("hook: {why}: WINMAC_METAL_RT_FREE does nothing");
            return false;
        }
    };
    let (alloc, free) = (&table.alloc, &table.free);
    // SAFETY: the image is mapped at `base`; each entry's bytes are read.
    let differs = [("xmem_alloc_wc_256_or_break", alloc), ("xmem_free_bvh", free)]
        .into_iter()
        .find(|(_, f)| unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != &f.entry[..]);
    if let Some((name, f)) = differs {
        tracing::warn!("hook: {name} at title+{:#x} is not the code the table names ({origin}): WINMAC_METAL_RT_FREE does nothing", f.rva);
        return false;
    }
    winmac_hle::bvh::arena_at(base + table.arena);
    if let Some(at) = table.alloc_fail {
        winmac_hle::bvh::alloc_failures_at(base + at);
    }
    let placed = [
        ("xmem_alloc_wc_256_or_break", alloc, bvh_alloc as *const () as usize, &BVH_ALLOC),
        ("xmem_free_bvh", free, bvh_freed as *const () as usize, &BVH_FREE),
    ];
    for (name, f, hook, original) in placed {
        // SAFETY: the image is mapped at `base`, its entries compared above (the code the table names), and
        // no title code runs yet. Each detour alone only observes and runs the function as it was.
        match unsafe { winmac_loader::detour(base + f.rva, &f.entry, &f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (Metal structures' frees)", f.rva),
            Err(e) => {
                tracing::warn!("hook: {name} at title+{:#x} not placed: {e}", f.rva);
                return false;
            }
        }
    }
    println!("metal rt       the title's structure memory's alloc and free are observed ({origin}; WINMAC_METAL_RT_FREE=1)");
    true
}

/// The density getters as they were.
static ORIG_CROWD_ACTIVE: AtomicUsize = AtomicUsize::new(0);
static ORIG_CROWD: AtomicUsize = AtomicUsize::new(0);
static ORIG_CROWD_PLACES: AtomicUsize = AtomicUsize::new(0);
static ORIG_TRAFFIC: AtomicUsize = AtomicUsize::new(0);
static ORIG_TRAFFIC_PARKED: AtomicUsize = AtomicUsize::new(0);

/// What each group's answers are multiplied by (`winmac_hle::population` keeps them).
static SCALE_CROWD_ACTIVE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1.0_f32.to_bits());
static SCALE_CROWD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1.0_f32.to_bits());
static SCALE_TRAFFIC: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1.0_f32.to_bits());

// The getter as it was, then its answer in xmm0 times the scale.
#[cfg(target_arch = "x86_64")]
macro_rules! density_hook {
    ($name:ident, $orig:ident, $scale:ident) => {
        #[unsafe(naked)]
        extern "C" fn $name() {
            core::arch::naked_asm!(
                "pushfq",
                "sub rsp, 0x20",
                "call qword ptr [rip + {orig}]",
                "vmulss xmm0, xmm0, dword ptr [rip + {scale}]",
                "add rsp, 0x20",
                "popfq",
                "ret",
                orig = sym $orig,
                scale = sym $scale,
            )
        }
    };
}

#[cfg(target_arch = "x86_64")]
density_hook!(crowd_active_hook, ORIG_CROWD_ACTIVE, SCALE_CROWD_ACTIVE);
#[cfg(target_arch = "x86_64")]
density_hook!(crowd_hook, ORIG_CROWD, SCALE_CROWD);
#[cfg(target_arch = "x86_64")]
density_hook!(crowd_places_hook, ORIG_CROWD_PLACES, SCALE_CROWD);
#[cfg(target_arch = "x86_64")]
density_hook!(traffic_hook, ORIG_TRAFFIC, SCALE_TRAFFIC);
#[cfg(target_arch = "x86_64")]
density_hook!(traffic_parked_hook, ORIG_TRAFFIC_PARKED, SCALE_TRAFFIC);

#[cfg(target_arch = "x86_64")]
fn density_hook_addrs() -> [usize; 5] {
    [
        crowd_active_hook as *const () as usize,
        crowd_hook as *const () as usize,
        crowd_places_hook as *const () as usize,
        traffic_hook as *const () as usize,
        traffic_parked_hook as *const () as usize,
    ]
}

/// On `arm64ec`, emit 5 tiny x86-64 stubs into executable memory so x86-64
/// title callers scale `xmm0` without needing x86-64 `#[unsafe(naked)]`.
#[cfg(not(target_arch = "x86_64"))]
fn density_hook_addrs() -> [usize; 5] {
    use std::sync::OnceLock;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_EXECUTE_READ: u32 = 0x20;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn VirtualAlloc(addr: *const core::ffi::c_void, size: usize, ty: u32, prot: u32) -> *mut core::ffi::c_void;
        fn VirtualProtect(addr: *const core::ffi::c_void, size: usize, prot: u32, old: *mut u32) -> i32;
    }

    const STRIDE: usize = 64;
    static SLAB: OnceLock<usize> = OnceLock::new();
    let base = *SLAB.get_or_init(|| {
        let pairs: [(&AtomicUsize, &std::sync::atomic::AtomicU32); 5] = [
            (&ORIG_CROWD_ACTIVE, &SCALE_CROWD_ACTIVE),
            (&ORIG_CROWD, &SCALE_CROWD),
            (&ORIG_CROWD_PLACES, &SCALE_CROWD),
            (&ORIG_TRAFFIC, &SCALE_TRAFFIC),
            (&ORIG_TRAFFIC_PARKED, &SCALE_TRAFFIC),
        ];
        let size = pairs.len() * STRIDE;
        // SAFETY: allocates a private slab for 5 64-byte x86-64 stubs.
        unsafe {
            let mem = VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
                as *mut u8;
            assert!(!mem.is_null(), "VirtualAlloc failed for density hook stubs");
            for (i, &(orig, scale)) in pairs.iter().enumerate() {
                let mut stub = [0xCCu8; STRIDE];
                // pushfq; sub rsp, 0x20
                stub[0..5].copy_from_slice(&[0x9C, 0x48, 0x83, 0xEC, 0x20]);
                // mov rax, imm64(&orig); call qword ptr [rax]
                stub[5..7].copy_from_slice(&[0x48, 0xB8]);
                stub[7..15].copy_from_slice(&((orig as *const AtomicUsize) as u64).to_le_bytes());
                stub[15..17].copy_from_slice(&[0xFF, 0x10]);
                // mov rax, imm64(&scale); mulss xmm0, dword ptr [rax]
                stub[17..19].copy_from_slice(&[0x48, 0xB8]);
                stub[19..27].copy_from_slice(
                    &((scale as *const std::sync::atomic::AtomicU32) as u64).to_le_bytes(),
                );
                stub[27..31].copy_from_slice(&[0xF3, 0x0F, 0x59, 0x00]);
                // add rsp, 0x20; popfq; ret
                stub[31..37].copy_from_slice(&[0x48, 0x83, 0xC4, 0x20, 0x9D, 0xC3]);
                std::ptr::copy_nonoverlapping(stub.as_ptr(), mem.add(i * STRIDE), STRIDE);
            }
            let mut old = 0;
            VirtualProtect(mem.cast(), size, PAGE_EXECUTE_READ, &mut old);
            mem as usize
        }
    });
    [base, base + STRIDE, base + 2 * STRIDE, base + 3 * STRIDE, base + 4 * STRIDE]
}

type TitleHook<'a> = (&'a str, &'a winmac_game::hooks::Function, usize, &'a AtomicUsize);

/// Whether every function of `group` starts in the image at `base` with the bytes the table has.
fn group_matches(base: usize, group: &[TitleHook]) -> bool {
    group.iter().all(|&(name, f, _, _)| {
        // SAFETY: the image is mapped at `base`; the entry's bytes are read.
        let same = unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } == f.entry;
        if !same {
            tracing::warn!("hook: {name} at title+{:#x} is not the code the table names", f.rva);
        }
        same
    })
}

/// Detours every function of `group`; `false` at the first not placed.
fn place_group(base: usize, group: &[TitleHook]) -> bool {
    group.iter().all(|&(name, f, hook, original)| {
        // SAFETY: the image is mapped at `base`, the group's entries were compared with the table
        // (`group_matches`), and no title code runs yet. Each detour runs the function as it was.
        match unsafe { winmac_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => {
                tracing::debug!("hook: {name} at title+{:#x}", f.rva);
                true
            }
            Err(e) => {
                tracing::warn!("hook: {name} at title+{:#x} not placed: {e}", f.rva);
                false
            }
        }
    })
}

/// `WINMAC_CROWD_DENSITY`, `WINMAC_TRAFFIC_DENSITY`: detours the title's density getters in the image at
/// `base`, a group only where its switch is set and every entry of the group is the code the table
/// names (all compared before any is written). A group not placed stays at 1. Call before the title runs.
pub fn population(base: usize) {
    winmac_hle::population::read_switches();
    let (crowd_asked, traffic_asked) = (winmac_hle::population::crowd_asked(), winmac_hle::population::traffic_asked());
    if !crowd_asked && !traffic_asked {
        return;
    }
    let Some(p) = winmac_game::hooks::hooks().population.as_ref() else {
        tracing::warn!("hook: none in the table (the density getters): WINMAC_CROWD_DENSITY and WINMAC_TRAFFIC_DENSITY do nothing");
        return;
    };
    let [h_crowd_active, h_crowd, h_crowd_places, h_traffic, h_traffic_parked] = density_hook_addrs();
    let crowd: [TitleHook; 3] = [
        ("the crowd's active share", &p.crowd_active, h_crowd_active, &ORIG_CROWD_ACTIVE),
        ("the crowd density", &p.crowd, h_crowd, &ORIG_CROWD),
        ("the crowd density at set places", &p.crowd_places, h_crowd_places, &ORIG_CROWD_PLACES),
    ];
    let traffic: [TitleHook; 2] = [
        ("the traffic density", &p.traffic, h_traffic, &ORIG_TRAFFIC),
        ("the parked traffic density", &p.traffic_parked, h_traffic_parked, &ORIG_TRAFFIC_PARKED),
    ];
    let crowd_ok = crowd_asked && group_matches(base, &crowd) && place_group(base, &crowd);
    let traffic_ok = traffic_asked && group_matches(base, &traffic) && place_group(base, &traffic);
    winmac_hle::population::set_hook_targets(&SCALE_CROWD_ACTIVE, &SCALE_CROWD, &SCALE_TRAFFIC);
    winmac_hle::population::mark_hooked(crowd_ok, traffic_ok);
    let says = |asked: bool, ok: bool, value: f32| match (asked, ok) {
        (false, _) => "not set, no hook".to_owned(),
        (true, false) => "1, its hooks not placed".to_owned(),
        (true, true) => value.to_string(),
    };
    println!(
        "population     crowd density {}, traffic density {} (WINMAC_CROWD_DENSITY, WINMAC_TRAFFIC_DENSITY)",
        says(crowd_asked, crowd_ok, winmac_hle::population::crowd()),
        says(traffic_asked, traffic_ok, winmac_hle::population::traffic()),
    );
}

/// `WINMAC_DRAW_SCALE`: holds the title's world detail distance scale at the title's own value times the
/// switch (`winmac_hle::population::hold_detail`). The global is found from the start-up code that stores
/// it, and only where that code is what the table names; no title code is changed. Call before the title runs.
pub fn draw_scale(base: usize) {
    let Some(scale) = winmac_hle::population::draw_scale() else { return };
    let Some(store) = winmac_game::hooks::hooks().detail_scale.as_ref() else {
        tracing::warn!("hook: none in the table (the world detail scale): WINMAC_DRAW_SCALE does nothing");
        return;
    };
    // SAFETY: the image is mapped at `base`; the code's bytes are read.
    let code = unsafe { std::slice::from_raw_parts((base + store.rva) as *const u8, store.code.len()) };
    let Some(at) = (code == store.code).then(|| store.global(code)).flatten() else {
        tracing::warn!("hook: the code at title+{:#x} is not the code the table names: WINMAC_DRAW_SCALE does nothing", store.rva);
        return;
    };
    // SAFETY: the f32 global the title's own start-up code stores, in the image mapped for the process's life.
    unsafe { winmac_hle::population::hold_detail(base + at, scale) };
    println!("draw distance  the world detail scale is held at {scale} of the title's own (WINMAC_DRAW_SCALE)");
}

static RENDER_SIZE: AtomicUsize = AtomicUsize::new(0);

static RENDER_PERCENT: OnceLock<i32> = OnceLock::new();

// From half size (FSR 4's Performance ratio; FSR 4 Lite's GPU check passes 960x544 -> 1920x1080) up to the title's
// quality scale. Balanced is 58%; below it the game runs faster on GPU-bound Macs and looks softer.
fn render_percent(mode: &str) -> Option<i32> {
    match mode.trim() {
        "balanced" => Some(58),
        mode => mode.strip_suffix('%')?.parse().ok().filter(|p| (50..=66).contains(p)),
    }
}

// Round each dimension to the title's 16-pixel grid.
fn scaled_side(output: i32, percent: i32) -> i32 {
    (((i64::from(output) * i64::from(percent) + 800) / 1600) * 16) as i32
}

extern "system" fn scaled_size(context: usize, width: *mut i32, height: *mut i32, x: i32, y: i32) -> i32 {
    type Original = extern "system" fn(usize, *mut i32, *mut i32, i32, i32) -> i32;
    // SAFETY: the checked detour saves this function before the title starts.
    let original: Original = unsafe { std::mem::transmute(RENDER_SIZE.load(Ordering::Acquire)) };
    let result = original(context, width, height, x, y);
    if width.is_null() || height.is_null() || x < 16 || y < 16 {
        return result;
    }
    let Some(&percent) = RENDER_PERCENT.get() else { return result };
    let (w, h) = (scaled_side(x, percent), scaled_side(y, percent));
    // SAFETY: the verified function writes these two output dimensions and returns the height.
    unsafe {
        if result != height.read() || w > width.read() || h > result {
            return result;
        }
        width.write(w);
        height.write(h);
    }
    h
}

pub fn render_mode(base: usize, hash: &str) {
    let Ok(mode) = std::env::var("WINMAC_UPSCALER_MODE") else { return };
    if matches!(mode.trim(), "" | "quality") {
        return;
    }
    let Some(percent) = render_percent(&mode) else {
        tracing::warn!("WINMAC_UPSCALER_MODE accepts balanced, quality or 50% through 66%, keeping the title's size");
        return;
    };
    if hash != "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93" {
        tracing::warn!("render scale override unavailable for this title build");
        return;
    }
    let size = winmac_game::hooks::Function {
        rva: 0x28E_F680,
        entry: &[0x41, 0x56, 0x56, 0x57, 0x53],
        rip_relative: &[],
    };
    let group = [("render size", &size, scaled_size as *const () as usize, &RENDER_SIZE)];
    if group_matches(base, &group) && RENDER_PERCENT.set(percent).is_ok() && place_group(base, &group) {
        tracing::info!("WINMAC_UPSCALER_MODE={mode}: using {percent}% render scale on the FidelityFX path");
    }
}

static FIRST_PERSON_SELECT: AtomicUsize = AtomicUsize::new(0);
static FIRST_PERSON_STATE: AtomicUsize = AtomicUsize::new(0);
static FIRST_PERSON_MODE_AT: AtomicUsize = AtomicUsize::new(0);

extern "C" fn first_person_selecting() {
    // SAFETY: the title's own accessor, which takes no arguments, called on the camera thread
    // as the title calls it.
    let state = unsafe {
        std::mem::transmute::<usize, extern "C" fn() -> usize>(FIRST_PERSON_STATE.load(Ordering::Acquire))
    }();
    if state != 0 {
        // SAFETY: the live object whose view mode the title's own test reads.
        unsafe {
            winmac_hle::firstperson::selecting(
                (state + FIRST_PERSON_MODE_AT.load(Ordering::Acquire)) as *mut u32,
            )
        };
    }
}

#[unsafe(naked)]
extern "C" fn first_person_select() {
    core::arch::naked_asm!(
        "pushfq",
        "push rax",
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "sub rsp, 0x88",
        "movups [rsp + 0x20], xmm0",
        "movups [rsp + 0x30], xmm1",
        "movups [rsp + 0x40], xmm2",
        "movups [rsp + 0x50], xmm3",
        "movups [rsp + 0x60], xmm4",
        "movups [rsp + 0x70], xmm5",
        "call {selecting}",
        "movups xmm0, [rsp + 0x20]",
        "movups xmm1, [rsp + 0x30]",
        "movups xmm2, [rsp + 0x40]",
        "movups xmm3, [rsp + 0x50]",
        "movups xmm4, [rsp + 0x60]",
        "movups xmm5, [rsp + 0x70]",
        "add rsp, 0x88",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "popfq",
        "jmp qword ptr [rip + {original}]",
        selecting = sym first_person_selecting,
        original = sym FIRST_PERSON_SELECT,
    )
}

/// Detours the title's camera selector in the image at `base`, enabling the
/// `first_person` option (F10 menu or F7) and the first-person FOV hook.
pub fn first_person(blake3_hex: &str, base: usize) {
    let Some(p) = winmac_game::hooks::hooks().first_person.as_ref() else {
        tracing::warn!("hook: none for this build (camera selector): the first-person option does nothing");
        return;
    };
    let f = &p.select;
    // SAFETY: the image is mapped at `base`; verify entry bytes before detouring.
    if unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != f.entry {
        tracing::warn!("hook: camera selector at title+{:#x} does not match expected bytes", f.rva);
        return;
    }
    FIRST_PERSON_STATE.store(base + p.view_state, Ordering::Release);
    FIRST_PERSON_MODE_AT.store(p.view_mode_at, Ordering::Release);
    // SAFETY: verified entry bytes, idle image, hook preserves all registers and stack.
    match unsafe {
        winmac_loader::detour(
            base + f.rva,
            f.entry,
            f.rip_relative,
            first_person_select as *const () as usize,
            &FIRST_PERSON_SELECT,
        )
    } {
        Ok(()) => {
            tracing::debug!("hook: the camera selector at title+{:#x} (first-person view, F7 or the menu)", f.rva);
            // SAFETY: same idle, hash-identified image as the selector above.
            unsafe { crate::first_person_fov::install(blake3_hex, base) };
        }
        Err(e) => tracing::warn!(
            "hook: the camera selector at title+{:#x} not placed: {e}; the first-person option does nothing",
            f.rva
        ),
    }
}

/// Leaves out the darker vignette when aiming or moving fast when `aim_vignette`
/// is off (`WINMAC_AIM_VIGNETTE=0` or F10 `settings.ini`).
pub fn aim_vignette(base: usize) {
    use winmac_hle::settings::options::ScreenEffect;
    if winmac_hle::settings::screen_effect_kept(ScreenEffect::AimVignette) {
        return;
    }
    let Some(p) = winmac_game::hooks::hooks().aim_vignette.as_ref() else {
        return;
    };
    for (rva, bytes) in p.guards {
        // SAFETY: the image is mapped at `base`; verify bytes before writing.
        let found = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, bytes.len()) };
        if found != bytes {
            tracing::warn!("hook: aim vignette not left out: title+{rva:#x} bytes differ");
            return;
        }
    }
    let [aim, fast] = p.jumps();
    let [(_, a), (_, f)] = p.guards;
    let jne = |g: &[u8]| [g[g.len() - 2], g[g.len() - 1]];
    let jmp = |g: &[u8]| [0xEB, g[g.len() - 1]];
    let ok = winmac_loader::patch_code(base as u64, aim as u32, &jne(a), &jmp(a))
        && (winmac_loader::patch_code(base as u64, fast as u32, &jne(f), &jmp(f)) || {
            winmac_loader::patch_code(base as u64, aim as u32, &jmp(a), &jne(a));
            false
        });
    if ok {
        tracing::info!("hook: aim and speed vignette left out (title+{aim:#x}, title+{fast:#x})");
    } else {
        tracing::warn!("hook: aim and speed vignette patch failed");
    }
}

static SETTINGS_APPLY: AtomicUsize = AtomicUsize::new(0);
static SETTINGS_ASK: AtomicUsize = AtomicUsize::new(0);

extern "system" fn settings_applied(manager: usize, settings: usize, flag: u32) -> u64 {
    // SAFETY: the title's settings block, writable on the applying thread.
    unsafe { winmac_hle::settings::applying(settings as *mut u8) };
    // SAFETY: original function with its own arguments.
    let original: extern "system" fn(usize, usize, u32) -> u64 =
        unsafe { std::mem::transmute(SETTINGS_APPLY.load(Ordering::Acquire)) };
    original(manager, settings, flag)
}

extern "system" fn settings_asked(manager: usize) -> u64 {
    // SAFETY: the title's frame settings manager at needs_update entry.
    unsafe { winmac_hle::settings::asking(manager) };
    // SAFETY: original function with its own argument.
    let original: extern "system" fn(usize) -> u64 =
        unsafe { std::mem::transmute(SETTINGS_ASK.load(Ordering::Acquire)) };
    original(manager)
}

/// Detours `frame_settings_mgr_apply` and `frame_settings_mgr_needs_update`
/// so motion blur settings (`motion_blur`, `motion_blur_limit`, `motion_blur_scale`)
/// reach the title both at startup and live from F10.
pub fn title_settings(base: usize) {
    let Some(m) = winmac_game::hooks::hooks().settings.as_ref() else {
        return;
    };
    let group = [
        ("frame_settings_mgr_apply", &m.apply, settings_applied as *const () as usize, &SETTINGS_APPLY),
        ("frame_settings_mgr_needs_update", &m.needs_update, settings_asked as *const () as usize, &SETTINGS_ASK),
    ];
    if group_matches(base, &group) && place_group(base, &group) {
        winmac_hle::settings::hook_manager(m.current_at, m.pending_flag_at);
        tracing::debug!("hook: title frame settings manager detoured (motion blur)");
    }
}

/// Opt-in bounded append guard for the 47,500-entry instance array (`WINMAC_INSTANCE_LIST_GUARD=1`).
pub fn install_instance_list_guard(hash: &str, base: usize, size_of_image: usize) {
    if std::env::var_os("WINMAC_INSTANCE_LIST_GUARD").is_some_and(|v| v == "1") {
        instance_list::install(hash, base, size_of_image);
    }
}

mod instance_list {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::Instant;
    use winmac_game::hooks::InstanceList;

    const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
    const STRIDE: usize = 32;
    const PERMITS: usize = 256;
    const CAPACITY: usize = 47_500;

    #[derive(Clone, Copy)]
    struct Layout {
        add: usize,
        first: usize,
        end_at: usize,
        last: usize,
    }

    impl Layout {
        fn checked(base: usize, size: usize, list: InstanceList) -> Option<Self> {
            let image_end = base.checked_add(size)?;
            let add = base.checked_add(list.add.rva)?;
            let first = base.checked_add(list.first)?;
            let end_at = base.checked_add(list.end_at)?;
            let span = end_at.checked_sub(first)?;
            let capacity = span / STRIDE;
            if base == 0
                || add.checked_add(list.add.entry.len())? > image_end
                || end_at.checked_add(size_of::<usize>())? > image_end
                || !first.is_multiple_of(align_of::<usize>())
                || !end_at.is_multiple_of(align_of::<AtomicUsize>())
                || !span.is_multiple_of(STRIDE)
                || capacity != CAPACITY
                || capacity <= PERMITS
            {
                return None;
            }
            let last = end_at.checked_sub(PERMITS.checked_mul(STRIDE)?)?;
            Some(Self { add, first, end_at, last })
        }

        fn check_cursor(self, end: usize) -> Result<(), Refusal> {
            let Self { first, last, end_at, .. } = self;
            if !(first..last).contains(&end) || (end - first) % 32 != 0 {
                return Err(if (last..=end_at).contains(&end) && (end - last).is_multiple_of(STRIDE) {
                    Refusal::Capacity
                } else {
                    Refusal::Cursor
                });
            }
            Ok(())
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Refusal {
        Capacity,
        Cursor,
        Permit,
    }

    struct Permit<'a>(&'a AtomicUsize);

    impl<'a> Permit<'a> {
        fn take(active: &'a AtomicUsize) -> Result<Self, Refusal> {
            active
                .fetch_update(Ordering::Acquire, Ordering::Relaxed, |n| {
                    n.checked_add(1).filter(|&next| next <= PERMITS)
                })
                .map_err(|_| Refusal::Permit)?;
            Ok(Self(active))
        }
    }

    impl Drop for Permit<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Release);
        }
    }

    fn forward(
        layout: Layout,
        active: &AtomicUsize,
        cursor: impl FnOnce() -> usize,
        original: impl FnOnce(usize) -> usize,
        instance: usize,
    ) -> Result<usize, Refusal> {
        let _permit = Permit::take(active)?;
        layout.check_cursor(cursor())?;
        Ok(original(instance))
    }

    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static LAYOUT: OnceLock<Layout> = OnceLock::new();
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    static CAPACITY_DROPS: AtomicU64 = AtomicU64::new(0);
    static CURSOR_DROPS: AtomicU64 = AtomicU64::new(0);
    static PERMIT_DROPS: AtomicU64 = AtomicU64::new(0);

    fn log_due(next: &AtomicU64, now_ms: u64) -> bool {
        next.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |deadline| {
            (now_ms >= deadline).then(|| now_ms.saturating_add(1000))
        })
        .is_ok()
    }

    fn refused(reason: Refusal) -> usize {
        let count = match reason {
            Refusal::Capacity => &CAPACITY_DROPS,
            Refusal::Cursor => &CURSOR_DROPS,
            Refusal::Permit => &PERMIT_DROPS,
        };
        count.fetch_add(1, Ordering::Relaxed);
        static START: OnceLock<Instant> = OnceLock::new();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if log_due(&NEXT, START.get_or_init(Instant::now).elapsed().as_millis() as u64) {
            tracing::warn!(
                ?reason,
                capacity = CAPACITY_DROPS.load(Ordering::Relaxed),
                invalid_cursor = CURSOR_DROPS.load(Ordering::Relaxed),
                permits = PERMIT_DROPS.load(Ordering::Relaxed),
                "instance list: skipped an append"
            );
        }
        0
    }

    extern "system" fn add(instance: usize) -> usize {
        let trampoline = ORIGINAL.load(Ordering::Acquire);
        if trampoline == 0 {
            return 0;
        }
        let Some(&layout) = LAYOUT.get() else { return 0 };
        // SAFETY: the loader published the displaced entry with this ABI.
        let original: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(trampoline) };
        forward(
            layout,
            &ACTIVE,
            || {
                // SAFETY: exact image, checked bounds and alignment.
                unsafe { AtomicUsize::from_ptr(layout.end_at as *mut usize) }.load(Ordering::Acquire)
            },
            |arg| original(arg),
            instance,
        )
        .unwrap_or_else(refused)
    }

    pub(super) fn install(hash: &str, base: usize, size: usize) {
        if !hash.eq_ignore_ascii_case(BUILD) {
            return;
        }
        let Some(list) = winmac_game::hooks::hooks().instance_list else {
            tracing::warn!("instance list: no guard for this build");
            return;
        };
        let Some(layout) = Layout::checked(base, size, list) else {
            tracing::warn!("instance list: invalid image layout");
            return;
        };
        // SAFETY: checked bounds inside the mapped image.
        let bytes = unsafe { std::slice::from_raw_parts(layout.add as *const u8, list.add.entry.len()) };
        if bytes != list.add.entry || LAYOUT.set(layout).is_err() {
            tracing::warn!("instance list: unexpected entry or already installed");
            return;
        }
        // SAFETY: before title threads start; loader compares bytes again.
        match unsafe {
            winmac_loader::detour(layout.add, list.add.entry, list.add.rip_relative, add as *const () as usize, &ORIGINAL)
        } {
            Ok(()) => {
                println!("instance guard on (47,500-entry array; WINMAC_INSTANCE_LIST_GUARD=1)");
                tracing::info!("instance list: bounded append guard installed");
            }
            Err(e) => tracing::warn!("instance list: detour failed: {e}"),
        }
    }
}

#[test]
fn balanced_render_dimensions() {
    for (output, expected) in [(1920, 1120), (1080, 624), (1280, 736), (720, 416), (1664, 960), (936, 544)] {
        assert_eq!(scaled_side(output, 58), expected);
    }
}

#[test]
fn render_percent_is_bounded_and_grid_aligned() {
    assert_eq!(render_percent("balanced"), Some(58));
    for invalid in ["quality", "49%", "67%", "65", "0.65", ""] {
        assert_eq!(render_percent(invalid), None);
    }
    for (mode, expected) in [("50%", (960, 544)), ("52%", (992, 560)), ("54%", (1040, 576)), ("58%", (1120, 624)), ("62%", (1184, 672)), ("65%", (1248, 704)), ("66%", (1264, 720))] {
        let p = render_percent(mode).unwrap();
        assert_eq!((scaled_side(1920, p), scaled_side(1080, p)), expected);
    }
}
