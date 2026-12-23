//! Unified run-configuration resolver, hardware policy, declarative profiles,
//! safety fallbacks, and deterministic run fingerprints.
//!
//! Resolution follows a single strict linear precedence order:
//!
//! 1. [`ValueSource::CompiledDefault`] — baseline defaults for every managed key.
//! 2. [`ValueSource::HardwarePolicy`] — deterministic rules derived from [`HostCaps`]
//!    (Apple GPU family, unified RAM tier, macOS major version, Wine runtime).
//! 3. [`ValueSource::Profile`] — declarative user-intent profile TOML
//!    (`tools/macos/profiles/<name>.toml`), or an audited legacy `sets/<name>.txt`.
//! 4. [`ValueSource::SettingsIni`] — F10 in-game settings file, when provided.
//! 5. [`ValueSource::ExplicitEnv`] — explicit caller environment variables / CLI args.
//! 6. [`ValueSource::Fallback`] — coded safety and capability fallbacks (never silent).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Wine execution runtime on macOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WineRuntime {
    #[default]
    Rosetta,
    Arm64CrossArch,
    Arm64Fex,
}

impl WineRuntime {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rosetta => "rosetta",
            Self::Arm64CrossArch => "arm64-crossarch",
            Self::Arm64Fex => "arm64-fex",
        }
    }

    pub const fn is_arm64(self) -> bool {
        matches!(self, Self::Arm64CrossArch | Self::Arm64Fex)
    }
}

impl fmt::Display for WineRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Four-category taxonomy separating user intent from hardware policy and engine invariants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SettingCategory {
    /// Orthogonal choices defining what workload a user or benchmark intends to run.
    UserIntent,
    /// Automatically derived from [`HostCaps`] (GPU family, RAM tier, macOS version, runtime).
    HardwarePolicy,
    /// Proven universal defaults that belong compiled into Rust/bridge code.
    EngineBaseline,
    /// Opt-in diagnostics, A/B experiments, or custom overrides.
    DiagnosticOrExperimental,
}

impl SettingCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserIntent => "intent",
            Self::HardwarePolicy => "hw-policy",
            Self::EngineBaseline => "engine-baseline",
            Self::DiagnosticOrExperimental => "experimental",
        }
    }
}

/// Provenance tag recording which precedence layer produced a resolved value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum ValueSource {
    CompiledDefault,
    HardwarePolicy(&'static str),
    Profile(String),
    SettingsIni,
    ExplicitEnv,
    Fallback(&'static str),
}

impl ValueSource {
    pub fn label(&self) -> String {
        match self {
            Self::CompiledDefault => "default".to_owned(),
            Self::HardwarePolicy(rule) => format!("hw:{rule}"),
            Self::Profile(name) => format!("profile:{name}"),
            Self::SettingsIni => "settings.ini".to_owned(),
            Self::ExplicitEnv => "env".to_owned(),
            Self::Fallback(rule) => format!("fallback:{rule}"),
        }
    }

    pub fn is_non_default(&self) -> bool {
        !matches!(self, Self::CompiledDefault)
    }
}

/// Severity of a configuration diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Warning,
    Conflict,
}

impl DiagnosticSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Conflict => "conflict",
        }
    }
}

/// Actionable warning or conflict produced during resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDiagnostic {
    pub severity: DiagnosticSeverity,
    pub key: Option<String>,
    pub message: String,
}

/// Single resolved setting with full override provenance chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedValue {
    pub key: String,
    pub category: SettingCategory,
    pub value: String,
    pub source: ValueSource,
    pub overridden: Vec<(String, ValueSource)>,
}

/// Detected or simulated host hardware and runtime capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCaps {
    /// Apple GPU family raw value: 1007 (Apple 7 / M1), 1008 (Apple 8 / M2),
    /// 1009 (Apple 9 / M3 & M4), 1010 (Apple 10 / M5), 1011 (Apple 11).
    pub gpu_family: Option<u32>,
    /// Physical unified memory in GiB (rounded to nearest GiB).
    pub ram_gb: Option<u32>,
    /// Normalized macOS major version (15, 26 [maps 16 -> 26], 27, ...).
    pub macos_major: Option<u32>,
    /// Active Wine runtime (Rosetta 2 vs native ARM64 CrossArch / FEX).
    pub wine_runtime: WineRuntime,
    /// Whether the optional FSR 4 bridge and runtime are available.
    pub fsr4_installed: bool,
    /// True for the native Metal backend (`WINMAC_GPU=metal`), false for D3DMetal.
    pub metal_backend: bool,
}

impl Default for HostCaps {
    fn default() -> Self {
        Self {
            gpu_family: None,
            ram_gb: None,
            macos_major: None,
            wine_runtime: WineRuntime::Rosetta,
            fsr4_installed: false,
            metal_backend: true,
        }
    }
}

impl HostCaps {
    /// Detects host capabilities from optional env hints and (on macOS) lightweight host probes.
    pub fn detect(repo_root: Option<&Path>, env: &BTreeMap<String, String>) -> Self {
        let metal_backend = env
            .get("WINMAC_GPU")
            .map(|v| {
                let lower = v.trim().to_ascii_lowercase();
                lower.is_empty() || lower == "metal"
            })
            .unwrap_or(true);

        let wine_runtime = if env.get("WINMAC_WINE_ARM64").map(String::as_str) == Some("1") {
            match env
                .get("WINMAC_ARM64_TRANSLATOR")
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("fex") => WineRuntime::Arm64Fex,
                _ => WineRuntime::Arm64CrossArch,
            }
        } else {
            WineRuntime::Rosetta
        };

        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut gpu_family = env
            .get("WINMAC_HOST_GPU_FAMILY")
            .and_then(|v| parse_gpu_family(v).ok())
            .flatten();
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut ram_gb = env
            .get("WINMAC_HOST_RAM_GB")
            .and_then(|v| v.trim().parse::<u32>().ok());
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut macos_major = env
            .get("WINMAC_HOST_MACOS_MAJOR")
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map(normalize_macos_major);
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut fsr4_installed = env
            .get("WINMAC_HOST_FSR4_INSTALLED")
            .map(|v| parse_bool_str(v))
            .unwrap_or(false);

        #[cfg(target_os = "macos")]
        {
            if ram_gb.is_none() {
                ram_gb = probe_macos_ram_gb();
            }
            if macos_major.is_none() {
                macos_major = probe_macos_major();
            }
            if gpu_family.is_none() {
                gpu_family = probe_macos_gpu_family(repo_root);
            }
            if !fsr4_installed && let Some(root) = repo_root {
                let dir = if wine_runtime.is_arm64() {
                    "target/metal-arm64-fsr4/aarch64-unix/winmac_metal.so"
                } else {
                    "target/metal-fsr4/x86_64-unix/winmac_metal.so"
                };
                fsr4_installed = root.join(dir).is_file();
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = repo_root;

        Self {
            gpu_family,
            ram_gb,
            macos_major,
            wine_runtime,
            fsr4_installed,
            metal_backend,
        }
    }

    /// Applies a comma-separated host simulation spec such as:
    /// `gpu=apple9,ram=36,macos=26,runtime=rosetta,fsr4=1,backend=metal`.
    pub fn apply_sim_spec(&mut self, spec: &str) -> Result<()> {
        for raw in spec.split(',') {
            let item = raw.trim();
            if item.is_empty() {
                continue;
            }
            let Some((k, v)) = item.split_once('=') else {
                bail!("invalid --host entry '{item}' (expected key=value)");
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "gpu" | "family" | "gpu_family" => {
                    self.gpu_family = parse_gpu_family(val)?;
                }
                "ram" | "ram_gb" | "mem" => {
                    if val.eq_ignore_ascii_case("unknown") {
                        self.ram_gb = None;
                    } else {
                        let parsed: u32 = val
                            .trim_end_matches(|c: char| !c.is_ascii_digit())
                            .parse()
                            .with_context(|| format!("invalid ram value '{val}'"))?;
                        self.ram_gb = Some(parsed);
                    }
                }
                "macos" | "os" | "macos_major" => {
                    if val.eq_ignore_ascii_case("unknown") {
                        self.macos_major = None;
                    } else {
                        let major_str = val.split('.').next().unwrap_or(val);
                        let parsed: u32 = major_str
                            .parse()
                            .with_context(|| format!("invalid macOS version '{val}'"))?;
                        self.macos_major = Some(normalize_macos_major(parsed));
                    }
                }
                "runtime" | "wine" => {
                    self.wine_runtime = match val.to_ascii_lowercase().as_str() {
                        "rosetta" | "rosetta2" | "x64" => WineRuntime::Rosetta,
                        "arm64-crossarch" | "crossarch" => WineRuntime::Arm64CrossArch,
                        "arm64-fex" | "fex" => WineRuntime::Arm64Fex,
                        _ => bail!(
                            "unknown runtime '{val}' (expected rosetta, arm64-crossarch, or arm64-fex)"
                        ),
                    };
                }
                "fsr4" => {
                    self.fsr4_installed = parse_bool_str(val);
                }
                "backend" | "gpu_backend" => match val.to_ascii_lowercase().as_str() {
                    "metal" => self.metal_backend = true,
                    "d3dmetal" => self.metal_backend = false,
                    _ => bail!("unknown backend '{val}' (expected metal or d3dmetal)"),
                },
                _ => bail!("unknown --host key '{key}'"),
            }
        }
        Ok(())
    }

    pub fn gpu_label(&self) -> String {
        match self.gpu_family {
            Some(1007) => "apple7".to_owned(),
            Some(1008) => "apple8".to_owned(),
            Some(1009) => "apple9".to_owned(),
            Some(1010) => "apple10".to_owned(),
            Some(1011) => "apple11".to_owned(),
            Some(other) => format!("family-{other}"),
            None => "unknown-gpu".to_owned(),
        }
    }

    pub fn summary_tag(&self) -> String {
        let ram = self
            .ram_gb
            .map_or_else(|| "unknown-ram".to_owned(), |g| format!("{g}GB"));
        let os = self
            .macos_major
            .map_or_else(|| "unknown-os".to_owned(), |v| format!("macOS{v}"));
        format!("{},{},{}", self.gpu_label(), ram, os)
    }
}

fn normalize_macos_major(major: u32) -> u32 {
    if major == 16 { 26 } else { major }
}

fn parse_gpu_family(val: &str) -> Result<Option<u32>> {
    let lower = val.trim().to_ascii_lowercase();
    let parsed = match lower.as_str() {
        "unknown" | "none" | "0" => None,
        "apple7" | "m1" | "1007" => Some(1007),
        "apple8" | "m2" | "1008" => Some(1008),
        "apple9" | "m3" | "m4" | "1009" => Some(1009),
        "apple10" | "m5" | "1010" => Some(1010),
        "apple11" | "1011" => Some(1011),
        _ => {
            let n: u32 = lower
                .parse()
                .with_context(|| format!("unknown gpu family '{val}'"))?;
            Some(n)
        }
    };
    Ok(parsed)
}

fn parse_bool_str(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(target_os = "macos")]
fn probe_macos_ram_gb() -> Option<u32> {
    let out = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let bytes: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    if bytes == 0 {
        return None;
    }
    Some(((bytes + 536_870_912) / 1_073_741_824) as u32)
}

#[cfg(target_os = "macos")]
fn probe_macos_major() -> Option<u32> {
    let out = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let major: u32 = text.trim().split('.').next()?.parse().ok()?;
    Some(normalize_macos_major(major))
}

#[cfg(target_os = "macos")]
fn probe_macos_gpu_family(repo_root: Option<&Path>) -> Option<u32> {
    let root = repo_root?;
    for rel in ["target/metal-arm64/gpu-family", "target/metal/gpu-family"] {
        let probe = root.join(rel);
        if probe.is_file()
            && let Ok(out) = std::process::Command::new(&probe).output()
            && out.status.success()
            && let Ok(v) = String::from_utf8_lossy(&out.stdout).trim().parse::<u32>()
            && v > 0
        {
            return Some(v);
        }
    }
    None
}

/// Declarative user-intent profile loaded from `tools/macos/profiles/<name>.toml`.
///
/// Engine and hardware-policy switches are intentionally excluded from `[intent]`.
/// Any experimental switch must be placed under `[experimental_overrides]`, which is
/// always surfaced in the resolved manifest.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunProfile {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub intent: ProfileIntent,
    #[serde(default)]
    pub experimental_overrides: BTreeMap<String, String>,
}

/// Pure user-intent settings describing a target workload or benchmark.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileIntent {
    pub console: Option<String>,
    pub output: Option<String>,
    pub virtual_4k_ui: Option<bool>,
    pub upscaler: Option<String>,
    pub upscaler_mode: Option<String>,
    pub frame_generation: Option<bool>,
    pub hdr: Option<bool>,
    pub lighting: Option<String>,
    pub crowd_density: Option<f32>,
    pub traffic_density: Option<f32>,
    pub draw_scale: Option<f32>,
    pub frame_rate: Option<u32>,
    pub keymap: Option<String>,
    pub retina: Option<bool>,
}

impl RunProfile {
    /// Loads a profile by name (`tools/macos/profiles/<name>.toml`) or direct path.
    pub fn load(name_or_path: &str, repo_root: Option<&Path>) -> Result<Self> {
        let path = if name_or_path.contains('/') || name_or_path.ends_with(".toml") {
            PathBuf::from(name_or_path)
        } else {
            if !name_or_path
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            {
                bail!("invalid profile name '{name_or_path}'");
            }
            let root = repo_root
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            root.join("tools/macos/profiles")
                .join(format!("{name_or_path}.toml"))
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading profile {}", path.display()))?;
        let profile: Self = toml::from_str(&text)
            .with_context(|| format!("parsing profile {}", path.display()))?;
        for key in profile.experimental_overrides.keys() {
            if !(key.starts_with("WINMAC_") || key.starts_with("WINE")) {
                bail!(
                    "profile '{}' experimental_overrides key '{}' must start with WINMAC_ or WINE",
                    profile.name,
                    key
                );
            }
        }
        Ok(profile)
    }

    /// Converts `[intent]` into canonical `(key, value)` pairs.
    pub fn intent_pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = Vec::new();
        let i = &self.intent;
        if let Some(ref v) = i.console {
            pairs.push(("WINMAC_CONSOLE", v.clone()));
        }
        if let Some(ref v) = i.output {
            pairs.push(("WINMAC_OUTPUT", v.clone()));
        }
        if let Some(v) = i.virtual_4k_ui {
            pairs.push(("WINMAC_VIRTUAL_4K_UI", bool_digit(v)));
        }
        if let Some(ref v) = i.upscaler {
            if let Some(mode) = v.strip_prefix("fsr4-") {
                pairs.push(("WINMAC_FIDELITYFX_METALFX", "temporal".to_owned()));
                pairs.push(("WINMAC_FSR4", "412".to_owned()));
                pairs.push(("WINMAC_FSR4_MODE", mode.to_owned()));
            } else if matches!(v.as_str(), "metalfx" | "own" | "fsr" | "ffx" | "fidelityfx" | "title") {
                pairs.push(("WINMAC_UPSCALER", v.clone()));
                if v == "metalfx" {
                    pairs.push(("WINMAC_FIDELITYFX_METALFX", "temporal".to_owned()));
                    pairs.push(("WINMAC_FSR4", "0".to_owned()));
                }
            } else {
                pairs.push(("WINMAC_FIDELITYFX_METALFX", v.clone()));
            }
        }
        if let Some(ref v) = i.upscaler_mode {
            pairs.push(("WINMAC_UPSCALER_MODE", v.clone()));
        }
        if let Some(v) = i.frame_generation {
            pairs.push(("WINMAC_METALFX_FG", bool_digit(v)));
        }
        if let Some(v) = i.hdr {
            pairs.push(("WINMAC_HDR", bool_digit(v)));
        }
        if let Some(ref v) = i.lighting {
            let rays = match v.to_ascii_lowercase().as_str() {
                "hw" | "hardware" | "1" => "1",
                "compute" => "compute",
                "hybrid" => "hybrid",
                _ => "0",
            };
            pairs.push(("RAYS", rays.to_owned()));
        }
        if let Some(v) = i.crowd_density {
            pairs.push(("WINMAC_CROWD_DENSITY", format_float(v)));
        }
        if let Some(v) = i.traffic_density {
            pairs.push(("WINMAC_TRAFFIC_DENSITY", format_float(v)));
        }
        if let Some(v) = i.draw_scale {
            pairs.push(("WINMAC_DRAW_SCALE", format_float(v)));
        }
        if let Some(v) = i.frame_rate {
            pairs.push(("WINMAC_FRAME_RATE", v.to_string()));
        }
        if let Some(ref v) = i.keymap {
            pairs.push(("WINMAC_KEYMAP", v.clone()));
        }
        if let Some(v) = i.retina {
            pairs.push(("WINMAC_METAL_RETINA", bool_digit(v)));
        }
        pairs
    }
}

fn bool_digit(v: bool) -> String {
    if v { "1".to_owned() } else { "0".to_owned() }
}

fn format_float(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Loads a legacy `tools/macos/sets/<name>.txt` file for auditing and comparison.
pub fn load_legacy_set(name: &str, repo_root: Option<&Path>) -> Result<Vec<(String, String)>> {
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        bail!("invalid legacy set name '{name}'");
    }
    let root = repo_root
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let path = root.join("tools/macos/sets").join(format!("{name}.txt"));
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("reading legacy set {}", path.display()))?;
    let mut pairs = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            bail!("{}: malformed line '{line}'", path.display());
        };
        let key = k.trim();
        if !(key.starts_with("WINMAC_") || key.starts_with("WINE")) {
            bail!("{}: not a WINMAC_ or WINE variable: '{line}'", path.display());
        }
        pairs.push((key.to_owned(), v.trim().to_owned()));
    }
    Ok(pairs)
}

/// Loads supported F10 `settings.ini` overrides.
pub fn load_settings_ini(path: &Path) -> Result<BTreeMap<String, String>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading settings.ini {}", path.display()))?;
    let mut out = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let val = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "frame_generation" | "fg" => {
                out.insert("WINMAC_METALFX_FG".to_owned(), bool_digit(parse_bool_str(val)));
            }
            "fg_clean" => {
                out.insert("WINMAC_METALFX_FG_CLEAN".to_owned(), bool_digit(parse_bool_str(val)));
            }
            "upscaler_mode" => {
                out.insert("WINMAC_UPSCALER_MODE".to_owned(), val.to_owned());
            }
            "hdr" => {
                out.insert("WINMAC_HDR".to_owned(), bool_digit(parse_bool_str(val)));
            }
            "frame_rate" => {
                out.insert("WINMAC_FRAME_RATE".to_owned(), val.to_owned());
            }
            "depth_of_field" => {
                out.insert("WINMAC_DEPTH_OF_FIELD".to_owned(), bool_digit(parse_bool_str(val)));
            }
            "dark_edges" => {
                out.insert("WINMAC_DARK_EDGES".to_owned(), bool_digit(parse_bool_str(val)));
            }
            "vignette" => {
                out.insert("WINMAC_VIGNETTE".to_owned(), bool_digit(parse_bool_str(val)));
            }
            "heat_haze" => {
                out.insert("WINMAC_HEAT_HAZE".to_owned(), bool_digit(parse_bool_str(val)));
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Schema entry describing a managed configuration switch.
#[derive(Debug, Clone, Copy)]
struct SchemaEntry {
    key: &'static str,
    category: SettingCategory,
    default: &'static str,
}

/// Audited schema covering launcher, hardware-policy, and engine-baseline defaults
/// on `upstream/main` (`54821e14`).
const SCHEMA: &[SchemaEntry] = &[
    // --- UserIntent (small, orthogonal Run Spec) ---
    SchemaEntry { key: "WINMAC_CONSOLE", category: SettingCategory::UserIntent, default: "series-s" },
    SchemaEntry { key: "WINMAC_OUTPUT", category: SettingCategory::UserIntent, default: "game-default" },
    SchemaEntry { key: "WINMAC_VIRTUAL_4K_UI", category: SettingCategory::UserIntent, default: "0" },
    SchemaEntry { key: "WINMAC_UPSCALER", category: SettingCategory::UserIntent, default: "" },
    SchemaEntry { key: "WINMAC_UPSCALER_MODE", category: SettingCategory::UserIntent, default: "balanced" },
    SchemaEntry { key: "WINMAC_FIDELITYFX_METALFX", category: SettingCategory::UserIntent, default: "temporal" },
    SchemaEntry { key: "WINMAC_FSR4", category: SettingCategory::UserIntent, default: "0" },
    SchemaEntry { key: "WINMAC_FSR4_MODE", category: SettingCategory::UserIntent, default: "lite" },
    SchemaEntry { key: "WINMAC_METALFX_FG", category: SettingCategory::UserIntent, default: "1" },
    SchemaEntry { key: "WINMAC_HDR", category: SettingCategory::UserIntent, default: "0" },
    SchemaEntry { key: "RAYS", category: SettingCategory::UserIntent, default: "0" },
    SchemaEntry { key: "WINMAC_CROWD_DENSITY", category: SettingCategory::UserIntent, default: "0.5" },
    SchemaEntry { key: "WINMAC_TRAFFIC_DENSITY", category: SettingCategory::UserIntent, default: "0.5" },
    SchemaEntry { key: "WINMAC_DRAW_SCALE", category: SettingCategory::UserIntent, default: "0.7" },
    SchemaEntry { key: "WINMAC_FRAME_RATE", category: SettingCategory::UserIntent, default: "" },
    SchemaEntry { key: "WINMAC_KEYMAP", category: SettingCategory::UserIntent, default: "pc" },
    SchemaEntry { key: "WINMAC_METAL_RETINA", category: SettingCategory::UserIntent, default: "1" },

    // --- HardwarePolicy (auto-derived from HostCaps) ---
    SchemaEntry { key: "WINMAC_METAL_MTL4_COMPILER", category: SettingCategory::HardwarePolicy, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_BOUNDS", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_METAL_IR_YIELD", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_NATIVE_ATOMICS", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_METALFX_FG_SPACING", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_METAL_PRESENT_FILTER", category: SettingCategory::HardwarePolicy, default: "linear" },
    SchemaEntry { key: "WINMAC_METAL_DIRECT_INDIRECT_COMPUTE", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_METAL_BUF_HEAP_MB", category: SettingCategory::HardwarePolicy, default: "32" },
    SchemaEntry { key: "WINMAC_METAL_GOVERNOR", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_METAL_BUDGET_GB", category: SettingCategory::HardwarePolicy, default: "" },
    SchemaEntry { key: "WINMAC_METAL_MEMLOG", category: SettingCategory::HardwarePolicy, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_TEX_MIP_DROP", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_KEPT_MIPS_MB", category: SettingCategory::HardwarePolicy, default: "" },
    SchemaEntry { key: "WINMAC_SPILL_SHADERS", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_NO_HANG_WATCHDOG", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_METAL_RT_POSITIONS_MB", category: SettingCategory::HardwarePolicy, default: "512" },
    SchemaEntry { key: "WINMAC_DSTORAGE_MEMCACHE_MB", category: SettingCategory::HardwarePolicy, default: "1024" },
    SchemaEntry { key: "WINMAC_SLEEP_DIRECT", category: SettingCategory::HardwarePolicy, default: "1" },
    SchemaEntry { key: "WINMAC_AUDIO_CUSHION_MS", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_METAL_SERIAL_COMPUTE", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_METAL_BARRIER_AFTER_PIPES", category: SettingCategory::HardwarePolicy, default: "d511f57ab09c0a90" },
    SchemaEntry { key: "WINMAC_WAIT_FOR_CULL", category: SettingCategory::HardwarePolicy, default: "0" },
    SchemaEntry { key: "WINMAC_DRAIN_BEFORE", category: SettingCategory::HardwarePolicy, default: "4fb41636:cut" },

    // --- EngineBaseline (proven universal defaults to graduate out of play-main-mac.sh) ---
    SchemaEntry { key: "WINEMSYNC", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_GPU", category: SettingCategory::EngineBaseline, default: "metal" },
    SchemaEntry { key: "WINMAC_PATCH_MASKED", category: SettingCategory::EngineBaseline, default: "all" },
    SchemaEntry { key: "WINMAC_FAULT_TRACKING", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_LOCAL", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_SHARED_LDS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_EXCHANGE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_WALK", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_WHOLE_WAVE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_LDS_ROUNDS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_EXEC_BALLOT", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_FAST_FIRST", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HALVES_GROUP_SKIP", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_F16_LEAN", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_NATIVE_F16", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_F16_HOST", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_F16_RNE", category: SettingCategory::EngineBaseline, default: "0" },
    SchemaEntry { key: "WINMAC_FAST_MATH", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_FAST_FLUSH", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_FAST_MINMAX", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_FAST_LEGACY_MUL", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_DXIL_FAST_MATH", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_SHADER_CLEAN", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_REFLECTION_OPT", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_SHADOW_26", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL4_CMD", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_MTL4_BLIT_COALESCE", category: SettingCategory::EngineBaseline, default: "2" },
    SchemaEntry { key: "WINMAC_MTL4_FX", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_FWD_PROGRESS", category: SettingCategory::EngineBaseline, default: "2" },
    SchemaEntry { key: "WINMAC_METAL_CONTENTION_RELIEF", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_BARRIER_FILTER", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_SCOPED_BARRIERS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_SINGLE_CLAMP", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_MESH_N00", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_INT_CLEARS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_DEPTH_PLANE_COPY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_WRAP_RETRY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_COMPILE_RETRY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_NO_APP_NAP", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_SHADOW_SLABS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_SHADOW_REFRESH", category: SettingCategory::EngineBaseline, default: "shown" },
    SchemaEntry { key: "WINMAC_METAL_BUFFER_CACHE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_WRAP_FAST", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_RESIDENCY_QUEUE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_ASYNC_RESIDENCY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_RESIDENCY_DETACH", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_LAZY_RESIDENCY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_RESIDENCY_KEEP", category: SettingCategory::EngineBaseline, default: "250" },
    SchemaEntry { key: "WINMAC_METAL_TARGET_EVICT", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_TARGET_EVICT_ANY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_WIRE_OVERLAY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METALFX_AUTO_EXPOSURE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METALFX_FG_CLEAN", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METALFX_FG_PRESERVE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METALFX_FG_GUARD", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METALFX_FG_PROJECT", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METALFX_FG_EDGE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METALFX_FG_SETTLE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_TEX_HEAP_CACHE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_SYNC_SCRATCH", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_PACKET_REUSE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_HEAP_ASSIST", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_DSTORAGE_MEMCACHE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_DSTORAGE_BATCH", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_DSTORAGE_ORDER", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_DSTORAGE_UNSTAGED", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_HANDLE_FIX", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_XINPUT_ASYNC", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_WATCH_STRIPES", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_WATCH_SUBPAGES", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_TRACK_LEVELS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_MIPS_ON_CARD", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_ALIAS_SHARE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_PAGER_ARENA", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_VIEW_CACHE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_PLACED_CACHE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_AMORTIZE_VIEW_PRUNE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_CLEAN_VERIFY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_AUDIO_STEADY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_AUDIO_PRIORITY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_PROCESS_PRIORITY", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_SETTINGS_MENU", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_RT_COMPRESS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_CONSERVATIVE_HIZ", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_SUBRENDER_WORKERS", category: SettingCategory::EngineBaseline, default: "8" },
    SchemaEntry { key: "WINMAC_METAL_CONCURRENT_RUN", category: SettingCategory::EngineBaseline, default: "128" },
    SchemaEntry { key: "WINMAC_LIVE_BUDGET", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_HELD_POLL", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_REWRITE_TRAPS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_METAL_MIP_COPY_WHOLE", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_NATIVE_CLEAR_LOOPS", category: SettingCategory::EngineBaseline, default: "1" },
    SchemaEntry { key: "WINMAC_NATIVE_SSE4A", category: SettingCategory::EngineBaseline, default: "1" },

    // --- Lighting / RT derived switches ---
    SchemaEntry { key: "WINMAC_METAL_RT", category: SettingCategory::DiagnosticOrExperimental, default: "" },
    SchemaEntry { key: "WINMAC_RAY_QUERIES", category: SettingCategory::DiagnosticOrExperimental, default: "0" },
    SchemaEntry { key: "WINMAC_RAY_SKIP", category: SettingCategory::DiagnosticOrExperimental, default: "activate,shadow" },
    SchemaEntry { key: "WINMAC_AMBIENT", category: SettingCategory::DiagnosticOrExperimental, default: "estimate" },
    SchemaEntry { key: "WINMAC_ALPHA_LIGHT", category: SettingCategory::DiagnosticOrExperimental, default: "0" },
    SchemaEntry { key: "WINMAC_BVH_BUILDER", category: SettingCategory::DiagnosticOrExperimental, default: "0" },
    SchemaEntry { key: "WINMAC_STRUCTURE_VIEWS", category: SettingCategory::DiagnosticOrExperimental, default: "0" },
];

/// Additional valid `WINMAC_*` keys recognized by the runtime, launcher, and diagnostics
/// so typo detection only flags genuinely unknown names.
const EXTRA_KNOWN_KEYS: &[&str] = &[
    "WINMAC_CONFIG",
    "WINMAC_GAME_DIR",
    "WINMAC_CACHE_DIR",
    "WINMAC_DATA_DIR",
    "WINMAC_FIDELITYFX_DIR",
    "WINMAC_TITLE_PROFILE",
    "WINMAC_SET",
    "WINMAC_PROFILE",
    "WINMAC_ALLOW_UNKNOWN",
    "WINMAC_WINE_ARM64",
    "WINMAC_ARM64_TRANSLATOR",
    "WINMAC_ARM64EC",
    "WINMAC_ARM64EC_SDK",
    "WINMAC_APPLE78",
    "WINMAC_APPLE9_MAX",
    "WINMAC_DIAGNOSTICS",
    "WINMAC_LOG",
    "WINMAC_REVISION",
    "WINMAC_PREWARM",
    "WINMAC_PREWARM_JOBS",
    "WINMAC_PREWARM_WINDOW",
    "WINMAC_NATIVE_PREBUILD",
    "WINMAC_PREBUILD",
    "WINMAC_SAVES_FOLDER",
    "WINMAC_CONTROLS_FILE",
    "WINMAC_KEYS",
    "WINMAC_PROMPTS",
    "WINMAC_HOST_PADS",
    "WINMAC_ONE_PAD",
    "WINMAC_PAD_RUMBLE",
    "WINMAC_PAD_REARM",
    "WINMAC_MOUSE_PAD",
    "WINMAC_MOUSE_SENS",
    "WINMAC_MOUSE_DEADZONE",
    "WINMAC_STEER_RAMP",
    "WINMAC_STICK_DEADZONE",
    "WINMAC_TIME_STEP_MAX",
    "WINMAC_DEPTH_OF_FIELD",
    "WINMAC_DARK_EDGES",
    "WINMAC_VIGNETTE",
    "WINMAC_HEAT_HAZE",
    "WINMAC_AIM_VIGNETTE",
    "WINMAC_MOTION_BLUR",
    "WINMAC_MOTION_BLUR_LIMIT",
    "WINMAC_MOTION_BLUR_SCALE",
    "WINMAC_METAL_STATS",
    "WINMAC_METAL_CPU_TIMES",
    "WINMAC_METAL_HITCH_MS",
    "WINMAC_METAL_HITCH_STACKS",
    "WINMAC_METAL_FPS_OVERLAY",
    "WINMAC_METAL_HUD_SCALE",
    "WINMAC_METAL_ASPECT_16_9",
    "WINMAC_METAL_NO_CACHE",
    "WINMAC_METAL_CACHE",
    "WINMAC_METAL_DLL",
    "WINMAC_METAL_DYLIB",
    "WINMAC_METAL_CC",
    "WINMAC_MSC_LIB",
    "WINMAC_LLVM_MINGW",
    "WINMAC_HELPER_DXC",
    "WINMAC_SHADERS_DIR",
    "WINMAC_SHADER_REPLACE",
    "WINMAC_SHADER_REPLACE_DIR",
    "WINMAC_COMPUTE_PACK",
    "WINMAC_BVH_BRANCH",
    "WINMAC_RAY_STRICT",
    "WINMAC_RAY_EMPTY_PROGRAMS",
    "WINMAC_METAL_RT_FREE",
    "WINMAC_METAL_RT_REFIT",
    "WINMAC_METAL_RT_COPY",
    "WINMAC_METAL_RT_COMPACT",
    "WINMAC_METAL_RT_ORDERED",
    "WINMAC_METAL_RT_TOP_REFIT",
    "WINMAC_METAL_RT_SKIP_STATIC_TLAS",
    "WINMAC_METAL_RT_COALESCE_CALLS",
    "WINMAC_METALFX_FG_HITCH_SKIP",
    "WINMAC_METALFX_FG_UI_SPLIT",
    "WINMAC_METALFX_FG_EXPLICIT",
    "WINMAC_METALFX_FG_CLEAN_EXPLICIT",
    "WINMAC_METALFX_EXPOSURE",
    "WINMAC_MTL4_FG_ASYNC_Q",
    "WINMAC_METAL_CANONICAL_SPANS",
    "WINMAC_METAL_SHARED_PSO",
    "WINMAC_METAL_INIT_PROBE_RAYS",
    "WINMAC_CONSERVATIVE_GRID",
    "WINMAC_RAIN_LAYER",
    "WINMAC_RAIN_SPREAD",
    "WINMAC_WATER_FIX",
    "WINMAC_FOG_FIX",
    "WINMAC_AGX_FAST_VALU",
    "WINMAC_NAN_BITS",
    "WINMAC_RAM_LOW",
    "WINMAC_RAM_FREE",
    "WINMAC_EVICT_HEAP_UAV",
    "WINMAC_GPU_BUDGET_MB",
    "WINMAC_STEP_OVER",
    "WINMAC_SMALL_LOOSE_WINDOWS",
    "WINMAC_ALIAS_BUFFERS",
    "WINMAC_SERIES_S",
    "WINMAC_GAME_EXE",
    "WINMAC_BCPACK_TABLES",
    "WINMAC_FSR4_ROOT",
    "WINMAC_SKIP_CPU_CHECK",
    "WINMAC_LOW_GUARDS",
    "WINMAC_RENDER_SCALE",
    "WINMAC_RENDER_SIZE",
    "WINMAC_PRESENT_PLANE",
    "WINMAC_PRESENT_COMPOSITE",
    "WINMAC_HEAP_PROFILE",
    "WINMAC_AUDIO_CAPTURE",
    "WINMAC_EXPOSURE_REALTIME",
    "WINMAC_VIEW_INLINE",
    "WINMAC_BIN",
];

const KNOWN_PREFIXES: &[&str] = &[
    "WINMAC_DUALSENSE_",
    "WINMAC_TITLE_",
    "WINMAC_TEST_",
    "WINMAC_HOST_",
    "WINMAC_MESH_PROBE_",
    "WINMAC_REPLAY_",
    "WINMAC_METAL_AMBIENT_",
    "WINMAC_AMBIENT_",
];

/// Inputs to [`ResolvedRunConfig::resolve`].
#[derive(Debug, Clone, Default)]
pub struct ResolveInput {
    pub host: HostCaps,
    pub profile: Option<RunProfile>,
    pub legacy_set: Option<(String, Vec<(String, String)>)>,
    pub settings_ini: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub explicit_console: Option<String>,
    /// Additional opt-in `WINMAC_*` variable names permitted without triggering
    /// unknown-var warnings (e.g. an experimental PR switch under A/B testing).
    pub allow_unknown: BTreeSet<String>,
}

/// Complete resolved run configuration with provenance, diagnostics, and fingerprints.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedRunConfig {
    pub host: HostCaps,
    pub profile_name: String,
    pub values: BTreeMap<String, ResolvedValue>,
    pub diagnostics: Vec<ConfigDiagnostic>,
    pub intent_hash: String,
    pub effective_hash: String,
}

impl ResolvedRunConfig {
    /// Resolves all layers in strict linear order and computes deterministic fingerprints.
    pub fn resolve(input: &ResolveInput) -> Self {
        let mut values: BTreeMap<String, ResolvedValue> = BTreeMap::new();
        let mut diagnostics: Vec<ConfigDiagnostic> = Vec::new();
        let category_map: BTreeMap<&str, SettingCategory> =
            SCHEMA.iter().map(|s| (s.key, s.category)).collect();

        // Layer 1: CompiledDefault
        for entry in SCHEMA {
            values.insert(
                entry.key.to_owned(),
                ResolvedValue {
                    key: entry.key.to_owned(),
                    category: entry.category,
                    value: entry.default.to_owned(),
                    source: ValueSource::CompiledDefault,
                    overridden: Vec::new(),
                },
            );
        }

        // Layer 2: HardwarePolicy
        apply_hardware_policy(&input.host, &mut values, &category_map);

        // Layer 3: Profile or legacy WINMAC_SET
        let profile_name = if let Some(ref prof) = input.profile {
            let src = ValueSource::Profile(prof.name.clone());
            for (k, v) in prof.intent_pairs() {
                set_value(&mut values, &category_map, k, v, src.clone());
            }
            if !prof.experimental_overrides.is_empty() {
                let exp_src = ValueSource::Profile(format!("{}:experimental", prof.name));
                for (k, v) in &prof.experimental_overrides {
                    set_value(&mut values, &category_map, k, v.clone(), exp_src.clone());
                }
                diagnostics.push(ConfigDiagnostic {
                    severity: DiagnosticSeverity::Warning,
                    key: None,
                    message: format!(
                        "profile '{}' sets {} experimental override(s)",
                        prof.name,
                        prof.experimental_overrides.len()
                    ),
                });
            }
            prof.name.clone()
        } else if let Some((ref set_name, ref pairs)) = input.legacy_set {
            let src = ValueSource::Profile(format!("legacy-set:{set_name}"));
            let mut hw_or_engine_count = 0usize;
            for (k, v) in pairs {
                let cat = category_for(&category_map, k);
                if matches!(
                    cat,
                    SettingCategory::HardwarePolicy | SettingCategory::EngineBaseline
                ) {
                    hw_or_engine_count += 1;
                }
                set_value(&mut values, &category_map, k, v.clone(), src.clone());
            }
            if hw_or_engine_count > 0 {
                diagnostics.push(ConfigDiagnostic {
                    severity: DiagnosticSeverity::Warning,
                    key: Some("WINMAC_SET".to_owned()),
                    message: format!(
                        "legacy set '{set_name}' hardcodes {hw_or_engine_count} hardware-policy/engine switches; prefer a declarative profile under tools/macos/profiles/"
                    ),
                });
            }
            format!("legacy-set:{set_name}")
        } else {
            "default".to_owned()
        };

        // Layer 4: SettingsIni (F10 menu)
        for (k, v) in &input.settings_ini {
            set_value(&mut values, &category_map, k, v.clone(), ValueSource::SettingsIni);
        }

        // Layer 5: ExplicitEnv + explicit CLI --console
        let mut allowed_unknown = input.allow_unknown.clone();
        if let Some(raw) = input.env.get("WINMAC_ALLOW_UNKNOWN") {
            for item in raw.split(',') {
                let name = item.trim();
                if !name.is_empty() {
                    allowed_unknown.insert(name.to_owned());
                }
            }
        }
        let explicit_keys: BTreeSet<&str> = input.env.keys().map(String::as_str).collect();
        for (k, v) in &input.env {
            if k == "WINMAC_SET"
                || k == "WINMAC_PROFILE"
                || k == "WINMAC_ALLOW_UNKNOWN"
                || k == "WINMAC_BIN"
                || k.starts_with("WINMAC_HOST_")
            {
                continue;
            }
            if k.starts_with("WINMAC_") || matches!(k.as_str(), "RAYS" | "RAYS_PLUS" | "WINEMSYNC") {
                set_value(&mut values, &category_map, k, v.clone(), ValueSource::ExplicitEnv);
                if k.starts_with("WINMAC_") && !is_known_key(k) && !allowed_unknown.contains(k) {
                    let suggestion = closest_known_key(k);
                    let msg = match suggestion {
                        Some(s) => format!("unknown env var '{k}' (did you mean '{s}'?)"),
                        None => format!("unknown env var '{k}'"),
                    };
                    diagnostics.push(ConfigDiagnostic {
                        severity: DiagnosticSeverity::Warning,
                        key: Some(k.clone()),
                        message: msg,
                    });
                }
            }
        }
        if let Some(ref console) = input.explicit_console {
            set_value(
                &mut values,
                &category_map,
                "WINMAC_CONSOLE",
                console.clone(),
                ValueSource::ExplicitEnv,
            );
        }

        // Layer 6: Derived rules, coded safety fallbacks, and conflict detection
        apply_fallbacks_and_checks(
            &input.host,
            &explicit_keys,
            &mut values,
            &category_map,
            &mut diagnostics,
        );

        let intent_hash = compute_intent_hash(&input.host, &values);
        let effective_hash = compute_effective_hash(&input.host, &values);

        Self {
            host: input.host.clone(),
            profile_name,
            values,
            diagnostics,
            intent_hash,
            effective_hash,
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(|v| v.value.as_str())
    }

    pub fn has_strict_issues(&self) -> bool {
        !self.diagnostics.is_empty()
    }

    /// Count of non-default engine/hardware overrides (explicit env or experimental profile overrides).
    pub fn override_count(&self) -> usize {
        self.values
            .values()
            .filter(|v| {
                matches!(
                    v.source,
                    ValueSource::ExplicitEnv
                ) || matches!(&v.source, ValueSource::Profile(p) if p.ends_with(":experimental") || p.starts_with("legacy-set:"))
            })
            .count()
    }

    pub fn fallback_count(&self) -> usize {
        self.values
            .values()
            .filter(|v| matches!(v.source, ValueSource::Fallback(_)))
            .count()
    }

    /// Privacy-safe single-line run manifest suitable for session logs, Fluxer, and GitHub issues.
    pub fn manifest_line(&self) -> String {
        let console = self.get("WINMAC_CONSOLE").unwrap_or("series-s");
        let output = self.get("WINMAC_OUTPUT").unwrap_or("game-default");
        let v4k = if self.get("WINMAC_VIRTUAL_4K_UI") == Some("1") {
            "+v4k"
        } else {
            ""
        };
        let scale = self.get("WINMAC_UPSCALER_MODE").unwrap_or("balanced");
        let upscaler = effective_upscaler_label(self);
        let fg = if self.get("WINMAC_METALFX_FG") == Some("1") {
            "on"
        } else {
            "off"
        };
        let hdr = if self.get("WINMAC_HDR") == Some("1") {
            "on"
        } else {
            "off"
        };
        let lighting = match self.get("RAYS").unwrap_or("0") {
            "1" => "hw",
            "compute" => "compute",
            "hybrid" => "hybrid",
            _ => "stand-in",
        };
        format!(
            "winmac-run: profile={} intent={} effective={} | console={} output={}{} scale={} upscaler={} fg={} hdr={} lighting={} runtime={} | hw={} | overrides={} fallbacks={} warnings={}",
            self.profile_name,
            self.intent_hash,
            self.effective_hash,
            console,
            output,
            v4k,
            scale,
            upscaler,
            fg,
            hdr,
            lighting,
            self.host.wine_runtime,
            self.host.summary_tag(),
            self.override_count(),
            self.fallback_count(),
            self.diagnostics.len(),
        )
    }

    /// Human-readable grouped report.
    pub fn render_text(&self, explain: bool) -> String {
        let mut out = String::new();
        out.push_str(&format!("{}\n\n", self.manifest_line()));
        out.push_str("Host:\n");
        out.push_str(&format!(
            "  gpu={} ram={} macos={} runtime={} backend={} fsr4={}\n",
            self.host.gpu_label(),
            self.host
                .ram_gb
                .map_or_else(|| "unknown".to_owned(), |g| format!("{g} GB")),
            self.host
                .macos_major
                .map_or_else(|| "unknown".to_owned(), |v| format!("macOS {v}")),
            self.host.wine_runtime,
            if self.host.metal_backend {
                "metal"
            } else {
                "d3dmetal"
            },
            if self.host.fsr4_installed {
                "installed"
            } else {
                "not-installed"
            }
        ));

        out.push_str("\nUser Intent (Run Spec):\n");
        for rv in self
            .values
            .values()
            .filter(|v| v.category == SettingCategory::UserIntent)
        {
            format_rv_line(&mut out, rv, explain);
        }

        out.push_str("\nHardware Policy (Auto-Detected):\n");
        for rv in self
            .values
            .values()
            .filter(|v| v.category == SettingCategory::HardwarePolicy)
        {
            if explain || rv.source.is_non_default() {
                format_rv_line(&mut out, rv, explain);
            }
        }

        let overrides: Vec<&ResolvedValue> = self
            .values
            .values()
            .filter(|v| {
                matches!(
                    v.category,
                    SettingCategory::EngineBaseline | SettingCategory::DiagnosticOrExperimental
                ) && (explain || rv_is_notable(v))
            })
            .collect();
        if !overrides.is_empty() {
            out.push_str(if explain {
                "\nEngine Baseline & Overrides:\n"
            } else {
                "\nNon-Default Engine / Lighting Overrides:\n"
            });
            for rv in overrides {
                format_rv_line(&mut out, rv, explain);
            }
        }

        if !self.diagnostics.is_empty() {
            out.push_str("\nDiagnostics:\n");
            for d in &self.diagnostics {
                out.push_str(&format!("  [{}] {}\n", d.severity.as_str(), d.message));
            }
        }
        out
    }

    /// POSIX-safe `export KEY='VALUE'` lines for shell integration.
    pub fn render_env(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# {}\n", self.manifest_line()));
        for rv in self.values.values() {
            if rv.key == "WINMAC_OUTPUT" && rv.value == "game-default" {
                continue;
            }
            if rv.value.is_empty() && !matches!(rv.key.as_str(), "WINMAC_AMBIENT" | "WINMAC_ALPHA_LIGHT" | "WINMAC_METAL_BARRIER_AFTER_PIPES") {
                continue;
            }
            out.push_str(&format!("export {}='{}'\n", rv.key, sh_escape(&rv.value)));
        }
        out
    }

    /// Reproducible declarative TOML representing the resolved user intent + any experimental overrides.
    pub fn render_toml(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# {}\n", self.manifest_line()));
        out.push_str(&format!("name = \"{}\"\n", toml_escape(&self.profile_name)));
        out.push_str("description = \"Generated from resolved WinMac run config\"\n\n");
        out.push_str("[intent]\n");
        if let Some(v) = self.get("WINMAC_CONSOLE") {
            out.push_str(&format!("console = \"{}\"\n", toml_escape(v)));
        }
        if let Some(v) = self.get("WINMAC_OUTPUT")
            && v != "game-default"
        {
            out.push_str(&format!("output = \"{}\"\n", toml_escape(v)));
        }
        if let Some(v) = self.get("WINMAC_VIRTUAL_4K_UI") {
            out.push_str(&format!("virtual_4k_ui = {}\n", v == "1"));
        }
        out.push_str(&format!(
            "upscaler = \"{}\"\n",
            toml_escape(&effective_upscaler_label(self))
        ));
        if let Some(v) = self.get("WINMAC_UPSCALER_MODE") {
            out.push_str(&format!("upscaler_mode = \"{}\"\n", toml_escape(v)));
        }
        if let Some(v) = self.get("WINMAC_METALFX_FG") {
            out.push_str(&format!("frame_generation = {}\n", v == "1"));
        }
        if let Some(v) = self.get("WINMAC_HDR") {
            out.push_str(&format!("hdr = {}\n", v == "1"));
        }
        let lighting = match self.get("RAYS").unwrap_or("0") {
            "1" => "hw",
            "compute" => "compute",
            "hybrid" => "hybrid",
            _ => "stand-in",
        };
        out.push_str(&format!("lighting = \"{lighting}\"\n"));
        if let Some(v) = self.get("WINMAC_CROWD_DENSITY") {
            out.push_str(&format!("crowd_density = {v}\n"));
        }
        if let Some(v) = self.get("WINMAC_TRAFFIC_DENSITY") {
            out.push_str(&format!("traffic_density = {v}\n"));
        }
        if let Some(v) = self.get("WINMAC_DRAW_SCALE") {
            out.push_str(&format!("draw_scale = {v}\n"));
        }
        if let Some(v) = self.get("WINMAC_FRAME_RATE")
            && !v.is_empty()
        {
            out.push_str(&format!("frame_rate = {v}\n"));
        }
        if let Some(v) = self.get("WINMAC_KEYMAP") {
            out.push_str(&format!("keymap = \"{}\"\n", toml_escape(v)));
        }
        if let Some(v) = self.get("WINMAC_METAL_RETINA") {
            out.push_str(&format!("retina = {}\n", v == "1"));
        }

        let exps: Vec<&ResolvedValue> = self
            .values
            .values()
            .filter(|v| {
                v.category != SettingCategory::UserIntent
                    && matches!(v.source, ValueSource::ExplicitEnv)
            })
            .collect();
        if !exps.is_empty() {
            out.push_str("\n[experimental_overrides]\n");
            for rv in exps {
                out.push_str(&format!("{} = \"{}\"\n", rv.key, toml_escape(&rv.value)));
            }
        }
        out
    }

    /// Structured JSON serialization (no extra crate dependencies).
    pub fn render_json(&self) -> String {
        let mut out = String::from("{\n");
        out.push_str(&format!(
            "  \"profile\": \"{}\",\n",
            json_escape(&self.profile_name)
        ));
        out.push_str(&format!(
            "  \"manifest_line\": \"{}\",\n",
            json_escape(&self.manifest_line())
        ));
        out.push_str(&format!(
            "  \"fingerprints\": {{\"intent\": \"{}\", \"effective\": \"{}\"}},\n",
            json_escape(&self.intent_hash),
            json_escape(&self.effective_hash)
        ));
        out.push_str(&format!(
            "  \"host\": {{\"gpu\": \"{}\", \"ram_gb\": {}, \"macos_major\": {}, \"runtime\": \"{}\", \"backend\": \"{}\", \"fsr4_installed\": {}}},\n",
            json_escape(&self.host.gpu_label()),
            self.host
                .ram_gb
                .map_or_else(|| "null".to_owned(), |g| g.to_string()),
            self.host
                .macos_major
                .map_or_else(|| "null".to_owned(), |v| v.to_string()),
            self.host.wine_runtime,
            if self.host.metal_backend {
                "metal"
            } else {
                "d3dmetal"
            },
            self.host.fsr4_installed
        ));
        out.push_str("  \"values\": {\n");
        let total = self.values.len();
        for (idx, rv) in self.values.values().enumerate() {
            let comma = if idx + 1 < total { "," } else { "" };
            out.push_str(&format!(
                "    \"{}\": {{\"value\": \"{}\", \"category\": \"{}\", \"source\": \"{}\"}}{}\n",
                json_escape(&rv.key),
                json_escape(&rv.value),
                rv.category.as_str(),
                json_escape(&rv.source.label()),
                comma
            ));
        }
        out.push_str("  },\n");
        out.push_str("  \"diagnostics\": [\n");
        for (idx, d) in self.diagnostics.iter().enumerate() {
            let comma = if idx + 1 < self.diagnostics.len() {
                ","
            } else {
                ""
            };
            let key_json = d
                .key
                .as_ref()
                .map_or_else(|| "null".to_owned(), |k| format!("\"{}\"", json_escape(k)));
            out.push_str(&format!(
                "    {{\"severity\": \"{}\", \"key\": {}, \"message\": \"{}\"}}{}\n",
                d.severity.as_str(),
                key_json,
                json_escape(&d.message),
                comma
            ));
        }
        out.push_str("  ]\n}\n");
        out
    }
}

fn rv_is_notable(rv: &ResolvedValue) -> bool {
    !matches!(rv.source, ValueSource::CompiledDefault)
}

fn format_rv_line(out: &mut String, rv: &ResolvedValue, explain: bool) {
    let val_display = if rv.value.is_empty() {
        "\"\"".to_owned()
    } else {
        rv.value.clone()
    };
    out.push_str(&format!(
        "  {:<36} = {:<18} [{}]",
        rv.key,
        val_display,
        rv.source.label()
    ));
    if explain && !rv.overridden.is_empty() {
        let chain: Vec<String> = rv
            .overridden
            .iter()
            .rev()
            .map(|(v, s)| {
                let d = if v.is_empty() { "\"\"" } else { v.as_str() };
                format!("{d} [{}]", s.label())
            })
            .collect();
        out.push_str(&format!("  (overrides {})", chain.join(" <- ")));
    }
    out.push('\n');
}

fn effective_upscaler_label(cfg: &ResolvedRunConfig) -> String {
    if matches!(cfg.get("WINMAC_FSR4"), Some("1" | "412")) {
        let mode = cfg.get("WINMAC_FSR4_MODE").unwrap_or("lite");
        return format!("fsr4-{mode}");
    }
    if cfg.get("WINMAC_UPSCALER") == Some("own") || cfg.get("WINMAC_FIDELITYFX_METALFX") == Some("0") {
        return "own".to_owned();
    }
    match cfg.get("WINMAC_FIDELITYFX_METALFX").unwrap_or("temporal") {
        "temporal" => "metalfx".to_owned(),
        other => other.to_owned(),
    }
}

fn category_for(map: &BTreeMap<&str, SettingCategory>, key: &str) -> SettingCategory {
    map.get(key)
        .copied()
        .unwrap_or(SettingCategory::DiagnosticOrExperimental)
}

fn set_value(
    values: &mut BTreeMap<String, ResolvedValue>,
    category_map: &BTreeMap<&str, SettingCategory>,
    key: &str,
    value: String,
    source: ValueSource,
) {
    if let Some(existing) = values.get_mut(key) {
        if existing.value != value || existing.source != source {
            let prev = (existing.value.clone(), existing.source.clone());
            existing.overridden.push(prev);
            existing.value = value;
            existing.source = source;
        }
    } else {
        values.insert(
            key.to_owned(),
            ResolvedValue {
                key: key.to_owned(),
                category: category_for(category_map, key),
                value,
                source,
                overridden: Vec::new(),
            },
        );
    }
}

fn apply_hardware_policy(
    host: &HostCaps,
    values: &mut BTreeMap<String, ResolvedValue>,
    category_map: &BTreeMap<&str, SettingCategory>,
) {
    if !host.metal_backend {
        set_value(
            values,
            category_map,
            "WINMAC_GPU",
            "d3dmetal".to_owned(),
            ValueSource::HardwarePolicy("backend-d3dmetal"),
        );
        return;
    }

    // macOS 26 Metal 4 pipeline compiler guard (#484)
    if host.macos_major == Some(26) {
        set_value(
            values,
            category_map,
            "WINMAC_METAL_MTL4_COMPILER",
            "0".to_owned(),
            ValueSource::HardwarePolicy("macos26-mtl4-compiler-guard"),
        );
    } else {
        set_value(
            values,
            category_map,
            "WINMAC_METAL_MTL4_COMPILER",
            "1".to_owned(),
            ValueSource::HardwarePolicy("metal4-compiler-default"),
        );
    }

    // Apple GPU family rules (Apple 7/8 vs Apple 9 vs Apple 10+)
    match host.gpu_family {
        Some(1007 | 1008) => {
            set_value(
                values,
                category_map,
                "WINMAC_METAL_BOUNDS",
                "1".to_owned(),
                ValueSource::HardwarePolicy("apple78-converter-safety"),
            );
            set_value(
                values,
                category_map,
                "WINMAC_METAL_IR_YIELD",
                "1".to_owned(),
                ValueSource::HardwarePolicy("apple78-converter-safety"),
            );
            set_value(
                values,
                category_map,
                "WINMAC_NATIVE_ATOMICS",
                "0".to_owned(),
                ValueSource::HardwarePolicy("apple78-locked-atomics"),
            );
            if host.gpu_family == Some(1008) {
                set_value(
                    values,
                    category_map,
                    "WINMAC_METAL_DIRECT_INDIRECT_COMPUTE",
                    "4".to_owned(),
                    ValueSource::HardwarePolicy("apple8-indirect-batch"),
                );
            }
        }
        Some(f) if f >= 1009 => {
            set_value(
                values,
                category_map,
                "WINMAC_METAL_BOUNDS",
                "0".to_owned(),
                ValueSource::HardwarePolicy("apple9+-converter-fast"),
            );
            set_value(
                values,
                category_map,
                "WINMAC_METAL_IR_YIELD",
                "0".to_owned(),
                ValueSource::HardwarePolicy("apple9+-converter-fast"),
            );
            set_value(
                values,
                category_map,
                "WINMAC_NATIVE_ATOMICS",
                "1".to_owned(),
                ValueSource::HardwarePolicy("apple9+-native-atomics"),
            );
            if f == 1010 {
                set_value(
                    values,
                    category_map,
                    "WINMAC_METALFX_FG_SPACING",
                    "1".to_owned(),
                    ValueSource::HardwarePolicy("apple10-fg-spacing"),
                );
                set_value(
                    values,
                    category_map,
                    "WINMAC_METAL_PRESENT_FILTER",
                    "metalfx".to_owned(),
                    ValueSource::HardwarePolicy("apple10-present-filter"),
                );
            } else {
                set_value(
                    values,
                    category_map,
                    "WINMAC_METALFX_FG_SPACING",
                    "0".to_owned(),
                    ValueSource::HardwarePolicy("non-apple10-fg-spacing"),
                );
                set_value(
                    values,
                    category_map,
                    "WINMAC_METAL_PRESENT_FILTER",
                    "linear".to_owned(),
                    ValueSource::HardwarePolicy("non-apple10-present-filter"),
                );
            }
        }
        _ => {}
    }

    // Unified RAM tier policy (16 GB vs 17-32 GB vs 33+ GB)
    if let Some(ram) = host.ram_gb {
        if ram <= 16 {
            let src = ValueSource::HardwarePolicy("ram<=16gb-memory-tier");
            set_value(values, category_map, "WINMAC_METAL_GOVERNOR", "1".to_owned(), src.clone());
            set_value(values, category_map, "WINMAC_METAL_BUF_HEAP_MB", "64".to_owned(), src.clone());
            set_value(values, category_map, "WINMAC_KEPT_MIPS_MB", "320".to_owned(), src.clone());
            set_value(values, category_map, "WINMAC_SPILL_SHADERS", "1".to_owned(), src.clone());
            set_value(values, category_map, "WINMAC_NO_HANG_WATCHDOG", "1".to_owned(), src.clone());
            set_value(values, category_map, "WINMAC_METAL_RT_POSITIONS_MB", "256".to_owned(), src.clone());
            set_value(values, category_map, "WINMAC_DSTORAGE_MEMCACHE_MB", "512".to_owned(), src.clone());
            set_value(
                values,
                category_map,
                "WINMAC_METAL_BUDGET_GB",
                format!("{:.1}", f64::from(ram) * 0.45),
                src.clone(),
            );
            set_value(values, category_map, "WINMAC_METAL_MEMLOG", "1".to_owned(), src);
        } else if ram <= 32 {
            let src = ValueSource::HardwarePolicy("ram<=32gb-memory-tier");
            set_value(values, category_map, "WINMAC_METAL_BUF_HEAP_MB", "32".to_owned(), src.clone());
            set_value(
                values,
                category_map,
                "WINMAC_METAL_RT_POSITIONS_MB",
                if ram >= 24 { "512" } else { "256" }.to_owned(),
                src.clone(),
            );
            set_value(
                values,
                category_map,
                "WINMAC_DSTORAGE_MEMCACHE_MB",
                if ram >= 24 { "1024" } else { "512" }.to_owned(),
                src.clone(),
            );
            set_value(
                values,
                category_map,
                "WINMAC_METAL_BUDGET_GB",
                format!("{:.1}", f64::from(ram) * 0.45),
                src.clone(),
            );
            set_value(values, category_map, "WINMAC_METAL_MEMLOG", "1".to_owned(), src);
        } else {
            let src = ValueSource::HardwarePolicy("ram>=33gb-memory-tier");
            set_value(values, category_map, "WINMAC_METAL_BUF_HEAP_MB", "32".to_owned(), src.clone());
            set_value(values, category_map, "WINMAC_METAL_RT_POSITIONS_MB", "512".to_owned(), src.clone());
            set_value(values, category_map, "WINMAC_DSTORAGE_MEMCACHE_MB", "1024".to_owned(), src);
        }
    }

    // Native ARM64 Wine audio & sleep pacing policy
    if host.wine_runtime.is_arm64() {
        let src = ValueSource::HardwarePolicy("arm64-wine-audio");
        set_value(values, category_map, "WINMAC_SLEEP_DIRECT", "audio".to_owned(), src.clone());
        set_value(values, category_map, "WINMAC_AUDIO_CUSHION_MS", "20".to_owned(), src);
    } else {
        let src = ValueSource::HardwarePolicy("rosetta-wine-audio");
        set_value(values, category_map, "WINMAC_SLEEP_DIRECT", "1".to_owned(), src.clone());
        set_value(values, category_map, "WINMAC_AUDIO_CUSHION_MS", "0".to_owned(), src);
    }
}

fn apply_fallbacks_and_checks(
    host: &HostCaps,
    explicit_keys: &BTreeSet<&str>,
    values: &mut BTreeMap<String, ResolvedValue>,
    category_map: &BTreeMap<&str, SettingCategory>,
    diagnostics: &mut Vec<ConfigDiagnostic>,
) {
    // 1. macOS < 26 Frame Generation fallback
    if let Some(major) = host.macos_major
        && major < 26
        && values
            .get("WINMAC_METALFX_FG")
            .is_some_and(|v| v.value != "0")
    {
        set_value(
            values,
            category_map,
            "WINMAC_METALFX_FG",
            "0".to_owned(),
            ValueSource::Fallback("macos<26->fg-off"),
        );
        diagnostics.push(ConfigDiagnostic {
            severity: DiagnosticSeverity::Warning,
            key: Some("WINMAC_METALFX_FG".to_owned()),
            message: format!(
                "MetalFX frame generation requires macOS 26+ (host is macOS {major}); disabled by fallback"
            ),
        });
    }

    // 2. FSR 4 availability fallback
    let wants_fsr4 = values
        .get("WINMAC_FSR4")
        .is_some_and(|v| matches!(v.value.as_str(), "1" | "412"));
    if wants_fsr4 && !host.fsr4_installed {
        let fb = ValueSource::Fallback("fsr4-not-installed->metalfx-temporal");
        set_value(values, category_map, "WINMAC_FSR4", "0".to_owned(), fb.clone());
        set_value(
            values,
            category_map,
            "WINMAC_FIDELITYFX_METALFX",
            "temporal".to_owned(),
            fb,
        );
        diagnostics.push(ConfigDiagnostic {
            severity: DiagnosticSeverity::Warning,
            key: Some("WINMAC_FSR4".to_owned()),
            message: "FSR 4 is not installed on this host; falling back to MetalFX temporal"
                .to_owned(),
        });
    }

    // 3. Series X / non-16:9 upscaler routing
    let console = values
        .get("WINMAC_CONSOLE")
        .map(|v| v.value.as_str())
        .unwrap_or("series-s")
        .to_owned();
    let output = values
        .get("WINMAC_OUTPUT")
        .map(|v| v.value.as_str())
        .unwrap_or("game-default")
        .to_owned();
    let non_16_9 = is_non_16_9(&output);
    let ffx_metalfx_on = values
        .get("WINMAC_FIDELITYFX_METALFX")
        .is_some_and(|v| v.value != "0");
    let upscaler_unset = values
        .get("WINMAC_UPSCALER")
        .is_none_or(|v| v.value.is_empty());
    if host.metal_backend && ffx_metalfx_on && upscaler_unset && (console == "series-x" || non_16_9) {
        set_value(
            values,
            category_map,
            "WINMAC_UPSCALER",
            "metalfx".to_owned(),
            ValueSource::HardwarePolicy("seriesx-or-non16x9-upscaler"),
        );
    }

    // 4. Series S high-res conflict check
    if console == "series-s" && matches!(output.as_str(), "2560x1440" | "3840x2160") {
        diagnostics.push(ConfigDiagnostic {
            severity: DiagnosticSeverity::Conflict,
            key: Some("WINMAC_OUTPUT".to_owned()),
            message: format!(
                "output {output} requires WINMAC_CONSOLE=series-x (current console is series-s)"
            ),
        });
    }

    // 5. Lighting (RAYS) coupling & conflict detection
    let rays = values
        .get("RAYS")
        .map(|v| v.value.as_str())
        .unwrap_or("0")
        .to_owned();
    match rays.as_str() {
        "1" => {
            let src = ValueSource::HardwarePolicy("rays=hw");
            if !explicit_keys.contains("WINMAC_METAL_RT") {
                set_value(values, category_map, "WINMAC_METAL_RT", "only".to_owned(), src.clone());
            }
            if !explicit_keys.contains("WINMAC_RAY_QUERIES") {
                set_value(values, category_map, "WINMAC_RAY_QUERIES", "1".to_owned(), src.clone());
            }
            if explicit_keys.contains("WINMAC_RAY_SKIP")
                && values.get("WINMAC_RAY_SKIP").is_some_and(|v| v.value != "0")
            {
                diagnostics.push(ConfigDiagnostic {
                    severity: DiagnosticSeverity::Conflict,
                    key: Some("WINMAC_RAY_SKIP".to_owned()),
                    message: "RAYS=1 (hardware rays) conflicts with non-zero WINMAC_RAY_SKIP"
                        .to_owned(),
                });
            } else {
                set_value(values, category_map, "WINMAC_RAY_SKIP", "0".to_owned(), src.clone());
            }
            if explicit_keys.contains("WINMAC_AMBIENT")
                && values
                    .get("WINMAC_AMBIENT")
                    .is_some_and(|v| !v.value.is_empty())
            {
                diagnostics.push(ConfigDiagnostic {
                    severity: DiagnosticSeverity::Conflict,
                    key: Some("WINMAC_AMBIENT".to_owned()),
                    message: "RAYS=1 (hardware rays) conflicts with stand-in WINMAC_AMBIENT"
                        .to_owned(),
                });
            } else {
                set_value(values, category_map, "WINMAC_AMBIENT", String::new(), src.clone());
            }
            if !explicit_keys.contains("WINMAC_ALPHA_LIGHT") {
                set_value(values, category_map, "WINMAC_ALPHA_LIGHT", String::new(), src);
            }
        }
        "compute" => {
            let src = ValueSource::HardwarePolicy("rays=compute");
            if !explicit_keys.contains("WINMAC_BVH_BUILDER") {
                set_value(values, category_map, "WINMAC_BVH_BUILDER", "1".to_owned(), src.clone());
            }
            if !explicit_keys.contains("WINMAC_STRUCTURE_VIEWS") {
                set_value(values, category_map, "WINMAC_STRUCTURE_VIEWS", "1".to_owned(), src.clone());
            }
            if !explicit_keys.contains("WINMAC_METAL_RT") {
                set_value(values, category_map, "WINMAC_METAL_RT", "0".to_owned(), src);
            }
        }
        _ => {}
    }

    // 6. Targeted compute barrier safety guard (barrier-defaults.sh)
    let barrier_pipes_empty = values
        .get("WINMAC_METAL_BARRIER_AFTER_PIPES")
        .is_some_and(|v| v.value.is_empty());
    let serial_explicit_zero = explicit_keys.contains("WINMAC_METAL_SERIAL_COMPUTE")
        && values
            .get("WINMAC_METAL_SERIAL_COMPUTE")
            .is_some_and(|v| v.value == "0");
    if barrier_pipes_empty && !serial_explicit_zero {
        set_value(
            values,
            category_map,
            "WINMAC_METAL_SERIAL_COMPUTE",
            "direct".to_owned(),
            ValueSource::Fallback("empty-barrier-pipes->serial-direct"),
        );
        diagnostics.push(ConfigDiagnostic {
            severity: DiagnosticSeverity::Warning,
            key: Some("WINMAC_METAL_SERIAL_COMPUTE".to_owned()),
            message: "WINMAC_METAL_BARRIER_AFTER_PIPES is empty; fell back to WINMAC_METAL_SERIAL_COMPUTE=direct to avoid white-screen exposure corruption".to_owned(),
        });
    }

    // 7. WINMAC_WAIT_FOR_CULL -> WINMAC_DRAIN_BEFORE coupling
    if values
        .get("WINMAC_WAIT_FOR_CULL")
        .is_some_and(|v| v.value == "1")
        && !explicit_keys.contains("WINMAC_DRAIN_BEFORE")
    {
        set_value(
            values,
            category_map,
            "WINMAC_DRAIN_BEFORE",
            "4fb41636".to_owned(),
            ValueSource::HardwarePolicy("wait-for-cull"),
        );
    }

    // 8. Known hazard checks
    if host.macos_major == Some(26)
        && values
            .get("WINMAC_METAL_MTL4_COMPILER")
            .is_some_and(|v| v.value == "1")
    {
        diagnostics.push(ConfigDiagnostic {
            severity: DiagnosticSeverity::Conflict,
            key: Some("WINMAC_METAL_MTL4_COMPILER".to_owned()),
            message: "WINMAC_METAL_MTL4_COMPILER=1 crashes at startup on macOS 26 (divide-by-zero inside Metal, #484); set 0 or use a declarative profile".to_owned(),
        });
    }
    if values
        .get("WINMAC_METAL_DIRECT_INDIRECT_COMPUTE")
        .is_some_and(|v| v.value == "1")
    {
        diagnostics.push(ConfigDiagnostic {
            severity: DiagnosticSeverity::Warning,
            key: Some("WINMAC_METAL_DIRECT_INDIRECT_COMPUTE".to_owned()),
            message: "WINMAC_METAL_DIRECT_INDIRECT_COMPUTE=1 causes distant scenery blinking with current defaults (main defaults to 0)".to_owned(),
        });
    }
}

fn is_non_16_9(output: &str) -> bool {
    let Some((w_s, h_s)) = output.split_once('x') else {
        return false;
    };
    let (Ok(w), Ok(h)) = (w_s.parse::<u64>(), h_s.parse::<u64>()) else {
        return false;
    };
    w > 0 && h > 0 && w * 9 != h * 16
}

fn compute_intent_hash(host: &HostCaps, values: &BTreeMap<String, ResolvedValue>) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"winmac-intent-v1\0");
    h.update(host.wine_runtime.as_str().as_bytes());
    h.update(b"\0");
    for rv in values
        .values()
        .filter(|v| v.category == SettingCategory::UserIntent)
    {
        h.update(rv.key.as_bytes());
        h.update(b"=");
        h.update(rv.value.as_bytes());
        h.update(b"\0");
    }
    h.finalize().to_hex()[..8].to_owned()
}

fn compute_effective_hash(host: &HostCaps, values: &BTreeMap<String, ResolvedValue>) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"winmac-effective-v1\0");
    h.update(host.wine_runtime.as_str().as_bytes());
    h.update(b"\0");
    for rv in values.values() {
        h.update(rv.key.as_bytes());
        h.update(b"=");
        h.update(rv.value.as_bytes());
        h.update(b"\0");
    }
    h.finalize().to_hex()[..8].to_owned()
}

fn is_known_key(key: &str) -> bool {
    if SCHEMA.iter().any(|s| s.key == key) || EXTRA_KNOWN_KEYS.contains(&key) {
        return true;
    }
    KNOWN_PREFIXES.iter().any(|p| key.starts_with(p))
}

fn closest_known_key(target: &str) -> Option<&'static str> {
    let mut best: Option<(&'static str, usize)> = None;
    for cand in SCHEMA
        .iter()
        .map(|s| s.key)
        .chain(EXTRA_KNOWN_KEYS.iter().copied())
    {
        let d = levenshtein(target, cand);
        if d <= 2 && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((cand, d));
        }
    }
    best.map(|(k, _)| k)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<u8> = a.bytes().collect();
    let b: Vec<u8> = b.bytes().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, &ac) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn sh_escape(s: &str) -> String {
    s.replace('\'', "'\\''")
}

fn toml_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(spec: &str) -> HostCaps {
        let mut h = HostCaps::default();
        h.apply_sim_spec(spec).unwrap();
        h
    }

    #[test]
    fn apple7_16gb_macos15_auto_policy_and_fg_fallback() {
        let input = ResolveInput {
            host: host("gpu=apple7,ram=16,macos=15,runtime=rosetta,fsr4=0"),
            ..Default::default()
        };
        let r = ResolvedRunConfig::resolve(&input);
        assert_eq!(r.get("WINMAC_METAL_GOVERNOR"), Some("1"));
        assert_eq!(r.get("WINMAC_METAL_BUF_HEAP_MB"), Some("64"));
        assert_eq!(r.get("WINMAC_KEPT_MIPS_MB"), Some("320"));
        assert_eq!(r.get("WINMAC_METAL_RT_POSITIONS_MB"), Some("256"));
        assert_eq!(r.get("WINMAC_METAL_BUDGET_GB"), Some("7.2"));
        assert_eq!(r.get("WINMAC_METAL_BOUNDS"), Some("1"));
        assert_eq!(r.get("WINMAC_METAL_IR_YIELD"), Some("1"));
        assert_eq!(r.get("WINMAC_NATIVE_ATOMICS"), Some("0"));
        assert_eq!(r.get("WINMAC_METALFX_FG"), Some("0"));
        assert_eq!(
            r.values["WINMAC_METALFX_FG"].source,
            ValueSource::Fallback("macos<26->fg-off")
        );
    }

    #[test]
    fn apple9_macos26_vs_macos27_and_intent_hash_stability() {
        let prof = RunProfile {
            name: "seriesx-1440p-rt".to_owned(),
            description: String::new(),
            intent: ProfileIntent {
                console: Some("series-x".to_owned()),
                output: Some("2560x1440".to_owned()),
                virtual_4k_ui: Some(true),
                upscaler: Some("metalfx".to_owned()),
                upscaler_mode: Some("balanced".to_owned()),
                frame_generation: Some(true),
                lighting: Some("hw".to_owned()),
                ..Default::default()
            },
            experimental_overrides: BTreeMap::new(),
        };
        let r26 = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=36,macos=26,runtime=rosetta"),
            profile: Some(prof.clone()),
            ..Default::default()
        });
        let r27 = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=64,macos=27,runtime=rosetta"),
            profile: Some(prof),
            ..Default::default()
        });
        assert_eq!(r26.get("WINMAC_METAL_MTL4_COMPILER"), Some("0"));
        assert_eq!(r27.get("WINMAC_METAL_MTL4_COMPILER"), Some("1"));
        assert!(r26.diagnostics.is_empty());
        assert!(r27.diagnostics.is_empty());
        assert_eq!(r26.intent_hash, r27.intent_hash);
        assert_ne!(r26.effective_hash, r27.effective_hash);
    }

    #[test]
    fn apple10_24gb_and_arm64_wine_policies() {
        let r = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple10,ram=24,macos=27,runtime=arm64-crossarch"),
            ..Default::default()
        });
        assert_eq!(r.get("WINMAC_METALFX_FG_SPACING"), Some("1"));
        assert_eq!(r.get("WINMAC_METAL_PRESENT_FILTER"), Some("metalfx"));
        assert_eq!(r.get("WINMAC_NATIVE_ATOMICS"), Some("1"));
        assert_eq!(r.get("WINMAC_METAL_BUDGET_GB"), Some("10.8"));
        assert_eq!(r.get("WINMAC_METAL_BUF_HEAP_MB"), Some("32"));
        assert_eq!(r.get("WINMAC_SLEEP_DIRECT"), Some("audio"));
        assert_eq!(r.get("WINMAC_AUDIO_CUSHION_MS"), Some("20"));
    }

    #[test]
    fn precedence_chain_and_settings_ini_between_profile_and_env() {
        let prof = RunProfile {
            name: "test".to_owned(),
            description: String::new(),
            intent: ProfileIntent {
                frame_generation: Some(true),
                upscaler_mode: Some("balanced".to_owned()),
                ..Default::default()
            },
            experimental_overrides: BTreeMap::new(),
        };
        let settings_ini = BTreeMap::from([
            ("WINMAC_METALFX_FG".to_owned(), "0".to_owned()),
            ("WINMAC_UPSCALER_MODE".to_owned(), "quality".to_owned()),
        ]);
        let env = BTreeMap::from([("WINMAC_UPSCALER_MODE".to_owned(), "55%".to_owned())]);
        let r = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=64,macos=27"),
            profile: Some(prof),
            settings_ini,
            env,
            ..Default::default()
        });
        assert_eq!(r.get("WINMAC_METALFX_FG"), Some("0"));
        assert_eq!(r.values["WINMAC_METALFX_FG"].source, ValueSource::SettingsIni);
        assert_eq!(r.get("WINMAC_UPSCALER_MODE"), Some("55%"));
        assert_eq!(r.values["WINMAC_UPSCALER_MODE"].source, ValueSource::ExplicitEnv);
        assert!(r.values["WINMAC_UPSCALER_MODE"].overridden.len() >= 2);
    }

    #[test]
    fn legacy_m4max_set_flags_macos26_crash_and_indirect_drift() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pairs = load_legacy_set("m4max-seriesx", Some(&root)).unwrap();
        let r = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=36,macos=26"),
            legacy_set: Some(("m4max-seriesx".to_owned(), pairs)),
            ..Default::default()
        });
        assert!(r.diagnostics.iter().any(|d| {
            d.severity == DiagnosticSeverity::Conflict
                && d.key.as_deref() == Some("WINMAC_METAL_MTL4_COMPILER")
        }));
        assert!(r.diagnostics.iter().any(|d| {
            d.key.as_deref() == Some("WINMAC_METAL_DIRECT_INDIRECT_COMPUTE")
        }));
    }

    #[test]
    fn unknown_env_var_suggests_close_match() {
        let env = BTreeMap::from([("WINMAC_METAL_BOUND".to_owned(), "0".to_owned())]);
        let r = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=64,macos=27"),
            env,
            ..Default::default()
        });
        assert!(r.diagnostics.iter().any(|d| {
            d.key.as_deref() == Some("WINMAC_METAL_BOUND")
                && d.message.contains("WINMAC_METAL_BOUNDS")
        }));
    }

    #[test]
    fn empty_barrier_pipes_falls_back_to_serial_direct() {
        let env = BTreeMap::from([("WINMAC_METAL_BARRIER_AFTER_PIPES".to_owned(), String::new())]);
        let r = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=64,macos=27"),
            env,
            ..Default::default()
        });
        assert_eq!(r.get("WINMAC_METAL_SERIAL_COMPUTE"), Some("direct"));
        assert_eq!(
            r.values["WINMAC_METAL_SERIAL_COMPUTE"].source,
            ValueSource::Fallback("empty-barrier-pipes->serial-direct")
        );
    }

    #[test]
    fn profile_schema_rejects_unknown_intent_fields() {
        let bad = r#"
name = "bad"
[intent]
console = "series-x"
metal_mtl4_compiler = true
"#;
        assert!(toml::from_str::<RunProfile>(bad).is_err());
    }

    #[test]
    fn allow_unknown_permits_pr_switch_while_still_catching_typos() {
        let base = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=64,macos=27"),
            ..Default::default()
        });
        let env = BTreeMap::from([("WINMAC_MY_PR_EXP".to_owned(), "1".to_owned())]);
        let r = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=64,macos=27"),
            env,
            allow_unknown: BTreeSet::from(["WINMAC_MY_PR_EXP".to_owned()]),
            ..Default::default()
        });
        assert!(r.diagnostics.is_empty());
        assert_eq!(r.get("WINMAC_MY_PR_EXP"), Some("1"));
        assert_eq!(r.override_count(), 1);
        assert_ne!(r.effective_hash, base.effective_hash);

        let with_typo = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=64,macos=27"),
            env: BTreeMap::from([
                ("WINMAC_MY_PR_EXP".to_owned(), "1".to_owned()),
                ("WINMAC_METAL_BOUND".to_owned(), "0".to_owned()),
            ]),
            allow_unknown: BTreeSet::from(["WINMAC_MY_PR_EXP".to_owned()]),
            ..Default::default()
        });
        assert_eq!(with_typo.diagnostics.len(), 1);
        assert_eq!(
            with_typo.diagnostics[0].key.as_deref(),
            Some("WINMAC_METAL_BOUND")
        );
    }

    #[test]
    fn allow_unknown_env_var_supports_comma_separated_keys() {
        let env = BTreeMap::from([
            ("WINMAC_ALLOW_UNKNOWN".to_owned(), "WINMAC_EXP_A, WINMAC_EXP_B".to_owned()),
            ("WINMAC_EXP_A".to_owned(), "1".to_owned()),
            ("WINMAC_EXP_B".to_owned(), "2".to_owned()),
        ]);
        let r = ResolvedRunConfig::resolve(&ResolveInput {
            host: host("gpu=apple9,ram=64,macos=27"),
            env,
            ..Default::default()
        });
        assert!(r.diagnostics.is_empty());
        assert_eq!(r.get("WINMAC_EXP_A"), Some("1"));
        assert_eq!(r.get("WINMAC_EXP_B"), Some("2"));
        assert_eq!(r.override_count(), 2);
    }

    #[test]
    fn committed_profiles_parse_cleanly() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let dir = root.join("tools/macos/profiles");
        if !dir.is_dir() {
            return;
        }
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                let p = RunProfile::load(path.to_str().unwrap(), Some(&root)).unwrap();
                assert!(!p.name.is_empty());
                count += 1;
            }
        }
        assert!(count >= 4, "expected at least 4 profiles, found {count}");
    }
}
