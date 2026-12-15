import Foundation
import Metal

struct Option: Identifiable {
    let id: String
    let name: String
    let choices: [(String, String)]
    let hint: String
    var defaultLabel: String {
        switch id {
        case "WINMAC_CONSOLE": "Series S (default)"
        case "WINMAC_METAL_ASPECT_16_9": "Fit 16:9 (default)"
        case "WINMAC_UPSCALER_MODE": "Balanced (58%)"
        case "WINMAC_FIDELITYFX_METALFX": "FSR 4 Lite (default)"
        case "WINMAC_OUTPUT": "Game default"
        case "RAYS": "Automatic"
        case "WINMAC_PREWARM": "Automatic (default)"
        case "WINMAC_KEYMAP": "PC (default)"
        case "WINMAC_KEYS": "On (default)"
        case "WINMAC_WINE_RUNTIME": "Rosetta 2 (default)"
        default: "Default"
        }
    }
    init(_ key: String, _ name: String, _ values: String = "1:On|0:Off", _ hint: String = "") {
        id = ["RAYS", "RAYS_PLUS"].contains(key) ? key : "WINMAC_" + key
        self.name = name
        self.hint = hint
        choices = values.components(separatedBy: "|").map {
            let parts = $0.components(separatedBy: ":")
            return (parts[0], parts.last!)
        }
    }
}

let quick = [
    Option("CONSOLE", "Console profile", "series-x:Series X (not tested)", "Series X needs more memory and GPU power."),
    Option("OUTPUT", "Output size", "1280x720:1280 × 720|1664x936:1664 × 936|1920x1080:1920 × 1080|2560x1440:2560 × 1440|3840x2160:3840 × 2160", "Series S normally outputs 1920 × 1080."),
    Option("RAYS", "Lighting", "0:No rays (fill)|1:Hardware rays|compute:Compute rays|hybrid:Hybrid (experimental)")
]
let renderQuality = Option("UPSCALER_MODE", "Render quality",
    "quality:Quality|" + (59...66).map { "\($0)%" }.joined(separator: "|"),
    "Balanced (58%) is the default. Quality uses the game’s original render size.")
// The "fsr4-" values are the launcher's own: the game gets the temporal path with WINMAC_FSR4 and WINMAC_FSR4_MODE
// (tools/macos/fsr4). Unset is FSR 4 Lite on M5 and MetalFX temporal on M1 to M4, where FSR 4 is experimental and
// "fsr4-lite" asks for it. Where the optional FSR 4 bridge is not installed, MetalFX temporal upscales.
let upscaler = Option("FIDELITYFX_METALFX", "Upscaler",
    "fsr4-lite:FSR 4 Lite|fsr4-lite-pixfix:FSR 4 Lite + pixel fix|fsr4-full:FSR 4.1.1 full model|fsr4-full-exact:FSR 4.1.1 full, exact math|fsr4-full-lossy:FSR 4.1.1 full, lossy|temporal:MetalFX temporal|spatial:MetalFX spatial|bilinear:Bilinear|0:Game",
    "FSR 4 needs its optional component (System → FSR 4 upscaler → Install) and 1920 × 1080 output. Without the bridge, MetalFX temporal upscales. The full models cost more GPU time than Lite.")
let display = [
    renderQuality,
    upscaler,
    Option("METALFX_FG", "Frame generation", "1:On|0:Off", "Requires macOS 26 and MetalFX temporal."),
    Option("METALFX_FG_CLEAN", "Motion clean-up"),
    Option("METAL_ASPECT_16_9", "Aspect ratio", "0:Stretch to fill", "Fit keeps the picture in proportion with black bars where needed. Stretch fills the window or fullscreen display."),
    Option("METAL_PRESENT_FILTER", "Scaling filter", "nearest:Nearest|linear:Linear|metalfx:MetalFX"),
    Option("METAL_RETINA", "Retina resolution", "1:On|0:Off", "Try Off if the window stays black."),
    Option("PREWARM", "Shader cache", "1:Rescan before launch|only:Prepare only|0:Off",
           "Prepare shaders before play when needed. Metal builds pipelines during gameplay."),
    Option("METAL_FPS_OVERLAY", "Frame rate and pipeline progress"),
    Option("METAL_HUD_SCALE", "Counter size", "1|2|3|4|5|6"),
    Option("SETTINGS_MENU", "In-game settings (F10)")
]
func percentages(_ low: Int) -> String {
    stride(from: low, through: 150, by: 10).map { "\(Double($0)/100):\($0)%" }.joined(separator: "|")
}
let world = [
    Option("CROWD_DENSITY", "Crowds", percentages(0)),
    Option("TRAFFIC_DENSITY", "Traffic", percentages(0)),
    Option("DRAW_SCALE", "Draw distance", percentages(20))
]
let inputOptions = [
    Option("KEYMAP", "Control layout", "pc:PC|xbox:Xbox (pre-PR #21)|legacy:Legacy",
           "Xbox restores the original controls and icons. Change layouts before launching."),
    Option("KEYS", "Press Enter on startup", ":Off", "By default, presses Enter after 20, 30 and 40 seconds."),
    Option("PROMPTS", "Button prompts", "keyboard:Keyboard|xbox:Xbox|playstation:PlayStation|nintendo:Nintendo",
           "Default uses keyboard prompts on PC and Xbox on Legacy. Custom icons require a supported game build. Keyboard icons use the PC layout."),
    Option("HOST_PADS", "Game controllers", "1:On|0:Off", "Pair a DualSense, Xbox or other SDL-compatible controller with macOS before play."),
    Option("ONE_PAD", "Combine keyboard and controllers", "1:On|0:Off", "On by default. Turn off to expose separate controllers."),
    Option("MOUSE_PAD", "Mouse look"),
    Option("MOUSE_SENS", "Mouse speed", "0.5|0.75|1|1.25|1.5|1.75|2|2.5|3"),
    Option("MOUSE_DEADZONE", "Mouse dead zone", "0|0.05|0.1|0.15|0.2|0.25|0.3"),
    Option("STEER_RAMP", "Gradual steering"),
    Option("STICK_DEADZONE", "Stick dead zone", "0|0.05|0.1|0.15|0.2|0.25|0.3"),
    Option("PAD_RUMBLE", "Controller vibration")
]
let wineRuntime = Option("WINE_RUNTIME", "Wine runtime",
    "arm64-crossarch:Native ARM64 (CrossArch)|arm64-fex:Native ARM64 (FEX)",
    "Rosetta 2 is the default. Native ARM64 removes Rosetta overhead on macOS 27+ (install under System → Native ARM64 Wine).")
let memoryOptions = [
    wineRuntime,
    Option("SET", "Memory preset", "16gb:16 GB Mac", "Use the 16 GB preset on Macs with 16 GB of memory."),
    Option("METAL_TEX_MIP_DROP", "Texture levels to skip", "0|1|2|3", "Higher values save memory and soften textures."),
    Option("METAL_BUDGET_GB", "Metal budget (GB)", (4...48).map(String.init).joined(separator: "|")),
    Option("METAL_GOVERNOR", "Release unused textures"),
    Option("METAL_NO_APP_NAP", "Prevent App Nap"),
    Option("METAL_NO_CACHE", "Bypass shader cache"),
    Option("DIAGNOSTICS", "Build with diagnostics")
]
let compute = [Option("COMPUTE_PACK", "Bundled compute helpers"), Option("BVH_BRANCH", "Traversal mode", "2:Previous|3:Standard|4:Experimental")]
let hybrid = [Option("RAYS_PLUS", "Load all replacements")]
let allOptions = quick + display + world + inputOptions + memoryOptions + compute + hybrid

struct Settings: Codable {
    var exe = ""
    var folder = ""
    var profile = ""
    var keepLog = false
    var values: [String: String] = [:]
    var extra: [String: String] = [:]

    // The switch could previously be saved as a custom Advanced override.
    mutating func migrateAspectRatio() {
        let key = "WINMAC_METAL_ASPECT_16_9"
        if let old = extra.removeValue(forKey: key), values[key] == nil, old == "0" {
            values[key] = old
        }
    }

    static func validCustomKey(_ name: String) -> Bool {
        name.range(of: #"^WINMAC_[A-Z0-9_]+$"#, options: .regularExpression) != nil && !name.contains("\n")
    }

    func supportsOutput(_ size: String) -> Bool {
        values["WINMAC_CONSOLE"] == "series-x" || !["2560x1440", "3840x2160"].contains(size)
    }

    var hardwareRays: Bool { values["RAYS"] == "1" }

    /// The Upscaler menu says what will run: without the optional FSR 4 component, MetalFX temporal upscales
    /// whatever FSR 4 choice is saved, so the default is named for it and the FSR 4 choices cannot be picked.
    func upscalerDefault(fsrInstalled: Bool) -> String {
        if wineArm64 { return "MetalFX temporal (default)" }
        return fsrInstalled && Self.fsrNative ? upscaler.defaultLabel : "MetalFX temporal (default)"
    }

    func upscalerLabel(_ value: String, _ label: String, fsrInstalled: Bool) -> String {
        guard value.hasPrefix("fsr4-") else { return label }
        return !fsrInstalled ? label + " (not installed)" : Self.fsrNative ? label : label + " (experimental)"
    }

    func upscalerHint(fsrInstalled: Bool) -> String {
        if wineArm64 {
            return "MetalFX temporal upscales under Native ARM64 Wine (the optional FSR 4 bridge is x86_64-only)."
        }
        let saved = values[upscaler.id]?.hasPrefix("fsr4-") == true
        if fsrInstalled {
            if Self.fsrNative { return upscaler.hint }
            return "FSR 4 is experimental on M1 to M4: it costs more GPU time than on M5 and needs 1920 × 1080 output. "
                + (saved ? "If it cannot start, MetalFX temporal upscales." : "MetalFX temporal is the default here.")
        }
        return (saved ? "FSR 4 is not installed, so MetalFX temporal upscales instead of this choice. " : "MetalFX temporal upscales. ")
            + "To use FSR 4, which keeps thin details steady in motion, install it on System → FSR 4 upscaler."
            + (Self.fsrNative ? "" : " It is experimental on M1 to M4.")
    }

    /// Native ARM64 Wine requires macOS 27 (for Apple's cross-architecture-support entitlement).
    /// A variable so that the launcher test covers both cases on any Mac.
    static var arm64Supported = ProcessInfo.processInfo.isOperatingSystemAtLeast(
        .init(majorVersion: 27, minorVersion: 0, patchVersion: 0))

    var wineArm64: Bool {
        Self.arm64Supported && values[wineRuntime.id]?.hasPrefix("arm64-") == true
    }

    var arm64Translator: String? {
        guard Self.arm64Supported else { return nil }
        switch values[wineRuntime.id] {
        case "arm64-crossarch": return "crossarch"
        case "arm64-fex": return "fex"
        default: return nil
        }
    }

    func runtimeLabel(_ value: String, _ label: String, arm64Installed: Bool, crossArch: Bool) -> String {
        switch value {
        case "arm64-crossarch": return (arm64Installed && crossArch) ? label : label + " (not installed)"
        case "arm64-fex": return arm64Installed ? label : label + " (not installed)"
        default: return label
        }
    }

    func runtimeHint(arm64Installed: Bool, crossArch: Bool) -> String {
        if arm64Installed && crossArch {
            return "Rosetta 2 is the default. Native ARM64 is installed with Apple CrossArchitecture.framework and FEX-darwin (MetalFX temporal upscales under Native ARM64)."
        }
        if arm64Installed {
            return "Rosetta 2 is the default. Native ARM64 is installed with FEX-darwin. To enable CrossArchitecture, add GPTK 4.0 beta 4+ on System → Native ARM64 Wine."
        }
        return "Rosetta 2 runs the game by default. To use Native ARM64 Wine on macOS 27+, install it on System → Native ARM64 Wine."
    }

    /// Whether the GPU runs FSR 4 on the port's tensor kernels (Apple GPU family 10, M5). M1 to M4 run its slower
    /// simdgroup kernels, measured on one M3 Max only: FSR 4 is experimental there and MetalFX temporal stays the
    /// default. A variable so that the launcher test covers both cases on any Mac.
    static var fsrNative = MTLCreateSystemDefaultDevice().map { device in
        MTLGPUFamily(rawValue: 1010).map(device.supportsFamily) ?? false
    } ?? false

    /// The Upscaler choices this Mac lists: on M5 the default is FSR 4 Lite already.
    var upscalerChoices: [(String, String)] {
        upscaler.choices.filter { !Self.fsrNative || $0.0 != "fsr4-lite" }
    }

    /// The FSR 4 model asked for (a `WINMAC_FSR4_MODE`), or nil for another upscaler. Unset is FSR 4 Lite on M5.
    var fsrMode: String? {
        let choice = values[upscaler.id] ?? (Self.fsrNative ? "fsr4-lite" : "temporal")
        return choice.hasPrefix("fsr4-") ? String(choice.dropFirst(5)) : nil
    }

    var lightingHint: String {
        switch values["RAYS"] {
        case "0": "Usually fastest overall. Even fill lighting without ray tracing."
        case "1": "Usually the fastest ray tracing on supported Macs. Uses Metal ray queries."
        case "compute": "Slower ray tracing without hardware ray queries. Try 1280 × 720 for better performance."
        case "hybrid": "Experimental. Combines hardware and compute rays and runs both builders."
        default: "Normally uses fill lighting. Choose No rays for speed or Hardware rays for fast ray tracing."
        }
    }

    // Let rays.sh discover the full pack even when a saved override or a parent
    // shell specifies a partial list, an external folder or disabled tracing.
    var ignoredOverrides: [String] {
        hardwareRays ? ["WINMAC_SHADER_REPLACE", "WINMAC_SHADER_REPLACE_DIR", "WINMAC_METAL_RT",
                        "WINMAC_RAY_SKIP", "WINMAC_AMBIENT", "WINMAC_ALPHA_LIGHT"] : []
    }

    /// MetalFX frame generation needs macOS 26. A variable so that the launcher test covers both cases on any Mac.
    static var frameGeneration = ProcessInfo.processInfo.isOperatingSystemAtLeast(
        .init(majorVersion: 26, minorVersion: 0, patchVersion: 0))

    var xboxLayout: Bool { values["WINMAC_KEYMAP"] == "xbox" }

    var active: [Option] {
        var options = quick + display + world + inputOptions + memoryOptions
        if xboxLayout {
            options.removeAll { ["WINMAC_PROMPTS", "WINMAC_ONE_PAD"].contains($0.id) }
        }
        switch values["RAYS"] {
        case "compute": options += compute
        case "hybrid": options += hybrid
        default: break
        }
        if !Self.arm64Supported { options.removeAll { $0.id == wineRuntime.id } }
        if !Self.frameGeneration
            || (fsrMode == nil && values[upscaler.id] ?? "temporal" != "temporal") {
            options.removeAll { $0.id.hasPrefix("WINMAC_METALFX_FG") }
        }
        if values["WINMAC_METALFX_FG"] == "0" { options.removeAll { $0.id == "WINMAC_METALFX_FG_CLEAN" } }
        return options
    }

    var environment: [String: String] {
        let keys = Set(active.map(\.id))
        var result = values.filter { keys.contains($0.key) }
        result.removeValue(forKey: wineRuntime.id)
        if !profile.isEmpty { result["WINMAC_TITLE_PROFILE"] = profile }
        if !folder.isEmpty { result["WINMAC_GAME_DIR"] = "Z:" + folder.replacingOccurrences(of: "/", with: "\\") }
        if keepLog { result["WINMAC_METAL_HITCH_MS"] = "100" }
        result.merge(extra.filter { $0.key == "WINEMSYNC" || Self.validCustomKey($0.key) }) { _, new in new }
        if let translator = arm64Translator {
            result["WINMAC_WINE_ARM64"] = "1"
            result["WINMAC_ARM64_TRANSLATOR"] = translator
        }
        // FSR 4 takes MetalFX temporal's place on the same inputs, and frame generation works from them as before.
        if wineArm64 {
            if result[upscaler.id]?.hasPrefix("fsr4-") == true { result[upscaler.id] = "temporal" }
        } else if let mode = fsrMode {
            result[upscaler.id] = "temporal"
            result["WINMAC_FSR4"] = "412"
            result["WINMAC_FSR4_MODE"] = mode
        }
        if xboxLayout {
            result["WINMAC_PROMPTS"] = "xbox"
            result["WINMAC_ONE_PAD"] = "0"
        }
        result["WINMAC_GPU"] = "metal"
        if hardwareRays {
            result["RAYS_PLUS"] = "1"
            for key in ignoredOverrides { result.removeValue(forKey: key) }
        }
        return result
    }

    var arguments: [String] { ["tools/macos/repro-native.sh", exe] }

    var command: String {
        func quote(_ s: String) -> String { "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'" }
        let unset = ignoredOverrides.isEmpty ? [] : ["env"] + ignoredOverrides.flatMap { ["-u", $0] }
        return (unset + environment.sorted { $0.key < $1.key }.map { $0.key + "=" + quote($0.value) }
            + arguments.map(quote)).joined(separator: " ")
    }

    func problem(root: URL) -> String? {
        let fm = FileManager.default
        let base = root.resolvingSymlinksInPath().path.lowercased()
        for file in [exe, folder, profile] where !file.isEmpty {
            let path = URL(fileURLWithPath: file).resolvingSymlinksInPath().path.lowercased()
            if path == base || path.hasPrefix(base + "/") { return "Keep game files and profiles outside the WinMac folder." }
            var dir: ObjCBool = false
            if !fm.fileExists(atPath: file, isDirectory: &dir) || !fm.isReadableFile(atPath: file) || dir.boolValue != (file == folder) {
                return "Choose a readable path for \(file)."
            }
        }
        if !fm.isExecutableFile(atPath: root.appendingPathComponent(arguments[0]).path) {
            return "Keep WinMac.app in the main WinMac folder next to setup.sh."
        }
        if exe.isEmpty || !exe.lowercased().hasSuffix(".exe") { return "Choose your game’s .exe file." }
        if folder.isEmpty { return "Choose your game folder." }
        return executableProblem()
    }

    /// Quick header check before launch. The loader still validates the PE image.
    private func executableProblem() -> String? {
        let choose = "Choose the 64-bit x86 (AMD64 PE32+) .exe from your game dump."
        let malformed = "The selected .exe has a missing or damaged PE header. " + choose
        let unreadable = "Could not read the selected .exe. Check its permissions or choose another file."

        // Nonblocking open avoids waiting on a FIFO. Inspect the opened file so symlinks still work.
        let fd = open(exe, O_RDONLY | O_NONBLOCK | O_CLOEXEC)
        guard fd >= 0 else { return unreadable }
        let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        defer { try? file.close() }
        var info = stat()
        guard fstat(fd, &info) == 0 else { return unreadable }
        guard (info.st_mode & S_IFMT) == S_IFREG else {
            return "Choose a regular file for the game .exe."
        }

        let dosSize = 64
        let coffEnd = 24  // PE signature (4 bytes) and COFF header (20 bytes).
        let prefixSize = coffEnd + 2  // Include the optional header magic.
        func word(_ bytes: Data, at offset: Int) -> UInt16 {
            UInt16(bytes[offset]) | (UInt16(bytes[offset + 1]) << 8)
        }

        do {
            guard let dos = try file.read(upToCount: dosSize), dos.count == dosSize,
                  word(dos, at: 0) == 0x5a4d else { return malformed }
            // e_lfanew is a signed 32-bit offset. Widen before doing any offset arithmetic.
            let peOffset = Int64(word(dos, at: 0x3c)) | (Int64(word(dos, at: 0x3e)) << 16)
            guard peOffset >= Int64(dosSize), peOffset <= Int64(Int32.max),
                  peOffset + Int64(prefixSize) <= info.st_size else { return malformed }
            try file.seek(toOffset: UInt64(peOffset))
            guard let pe = try file.read(upToCount: prefixSize), pe.count == prefixSize,
                  pe.prefix(4).elementsEqual([0x50, 0x45, 0, 0]) else { return malformed }

            let optionalSize = Int64(word(pe, at: 20))
            guard optionalSize >= 2, peOffset + Int64(coffEnd) + optionalSize <= info.st_size else {
                return malformed
            }
            let magic = word(pe, at: coffEnd)
            if magic == 0x010b { return "This game .exe is 32-bit (PE32). " + choose }
            // The fixed PE32+ optional header is 112 bytes, before any data-directory entries.
            guard magic == 0x020b, optionalSize >= 112 else { return malformed }

            let machine = word(pe, at: 4)
            if machine == 0xaa64 { return "This game .exe uses ARM64. " + choose }
            guard machine == 0x8664 else {
                return String(format: "This game .exe uses an unsupported CPU architecture (0x%04X). ", machine) + choose
            }
            return nil
        } catch {
            return unreadable
        }
    }

    func process(root: URL, prepareRecent: Bool = false) -> Process {
        let p = Process()
        p.currentDirectoryURL = root
        p.executableURL = root.appendingPathComponent(arguments[0])
        p.arguments = Array(arguments.dropFirst())
        var base = Self.baseEnvironment
        for key in ignoredOverrides { base.removeValue(forKey: key) }
        var launch = base.merging(environment) { _, new in new }
        if prepareRecent { launch["WINMAC_PREWARM"] = "recent" }
        p.environment = launch
        return p
    }

    static var baseEnvironment: [String: String] {
        var env = ProcessInfo.processInfo.environment
        env["PATH"] = "/opt/homebrew/bin:/usr/local/bin:\(NSHomeDirectory())/.cargo/bin:" + (env["PATH"] ?? "/usr/bin:/bin:/usr/sbin:/sbin")
        return env
    }

    /// Where tools/macos/fsr4/install.sh puts the FSR 4 runtime.
    static let fsrRuntime = URL(fileURLWithPath: NSHomeDirectory())
        .appendingPathComponent("Library/Application Support/fsr4-native-macos")

    /// Whether the optional FSR 4 upscaler is ready: its bridge in the checkout and its runtime folder.
    static func fsrInstalled(root: URL, runtime: URL = fsrRuntime) -> Bool {
        let fm = FileManager.default
        // A bridge older than its sources is refused by repro-native.sh, so it does not count as installed.
        let dll = root.appendingPathComponent("target/metal-fsr4/x86_64-windows/winmac_metal.dll")
        func modified(_ url: URL) -> Date? { (try? fm.attributesOfItem(atPath: url.path))?[.modificationDate] as? Date }
        if let built = modified(dll) {
            for source in ["tools/macos/metal-bridge.sh", "tools/macos/fsr4/build.sh"] {
                if let changed = modified(root.appendingPathComponent(source)), changed > built { return false }
            }
        }
        return fm.fileExists(atPath: dll.path)
            && fm.fileExists(atPath: root.appendingPathComponent("target/metal-fsr4/x86_64-unix/winmac_metal.so").path)
            && fm.fileExists(atPath: runtime.appendingPathComponent("build/fsr412_native_1080").path)
    }

    /// The optional FSR 4 install (System page): downloads the port's release, compiles its graphs, builds its bridge.
    static func fsrProcess(root: URL) -> Process {
        let p = Process()
        p.currentDirectoryURL = root
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = [root.appendingPathComponent("tools/macos/fsr4/install.sh").path]
        var env = baseEnvironment
        env.removeValue(forKey: "WINMAC_FSR4_ROOT")
        p.environment = env
        return p
    }

    static func setupProcess(root: URL, dmg: URL?) -> Process {
        let p = Process()
        p.currentDirectoryURL = root
        p.executableURL = URL(fileURLWithPath: "/bin/zsh")
        p.arguments = [root.appendingPathComponent("setup.sh").path]
        var env = baseEnvironment
        env["WINMAC_SKIP_LAUNCHER_BUILD"] = "1"
        if let dmg { env["GPTK_DMG"] = dmg.path }
        p.environment = env
        return p
    }

    /// Shared space-free alias used by tools/macos/setup-arm64.sh and winmac.sh.
    static let arm64Cache = URL(fileURLWithPath: NSHomeDirectory())
        .appendingPathComponent("Library/Caches/winmac-macos-arm64")

    /// Standalone universal Apple Metal Shader Converter required by native arm64 Wine.
    static let arm64MscLib = URL(fileURLWithPath: "/usr/local/lib/libmetalirconverter.dylib")

    /// Locates the native ARM64 Wine prefix in this checkout first, then the shared alias cache.
    static func arm64WineDir(root: URL, cache: URL = arm64Cache) -> URL? {
        let fm = FileManager.default
        for dir in [root.appendingPathComponent("target/wine-arm64"),
                    cache.appendingPathComponent("target/wine-arm64")] {
            let bin = dir.appendingPathComponent("bin/wine").path
            let app = dir.appendingPathComponent("lib/wine/aarch64-unix/wine.app/Contents/MacOS/wine").path
            if fm.isExecutableFile(atPath: bin) && fm.isExecutableFile(atPath: app) { return dir }
        }
        return nil
    }

    /// Whether the optional Native ARM64 Wine runtime and its ARM64 Metal bridge are ready.
    static func arm64Installed(root: URL, cache: URL = arm64Cache, msc: URL = arm64MscLib) -> Bool {
        let fm = FileManager.default
        guard arm64WineDir(root: root, cache: cache) != nil, fm.fileExists(atPath: msc.path) else { return false }
        let dll = root.appendingPathComponent("target/metal-arm64/aarch64-windows/winmac_metal.dll")
        let so = root.appendingPathComponent("target/metal-arm64/aarch64-unix/winmac_metal.so")
        func modified(_ url: URL) -> Date? { (try? fm.attributesOfItem(atPath: url.path))?[.modificationDate] as? Date }
        if let built = modified(dll),
           let changed = modified(root.appendingPathComponent("tools/macos/metal-bridge.sh")),
           changed > built { return false }
        return fm.fileExists(atPath: dll.path) && fm.fileExists(atPath: so.path)
    }

    /// Whether Apple CrossArchitecture.framework is staged into the installed Native ARM64 Wine prefix.
    static func arm64CrossArchInstalled(root: URL, cache: URL = arm64Cache) -> Bool {
        let fm = FileManager.default
        guard let dir = arm64WineDir(root: root, cache: cache) else { return false }
        return fm.fileExists(atPath: dir.appendingPathComponent("lib/external/CrossArchitecture.framework").path)
            && fm.fileExists(atPath: dir.appendingPathComponent("lib/wine/aarch64-unix/libcrossarchitecture.so").path)
            && fm.fileExists(atPath: dir.appendingPathComponent("lib/wine/aarch64-windows/libcrossarchitecture.dll").path)
    }

    /// The optional Native ARM64 Wine install (System page): runs tools/macos/setup-arm64.sh.
    static func arm64SetupProcess(root: URL, dmg: URL?, signedLoader: URL?, profile: URL?) -> Process {
        let p = Process()
        p.currentDirectoryURL = root
        p.executableURL = URL(fileURLWithPath: "/bin/zsh")
        p.arguments = [root.appendingPathComponent("tools/macos/setup-arm64.sh").path]
        var env = baseEnvironment
        for key in ["GPTK_DMG", "WINE_SIGNED_LOADER", "WINE_PROVISIONING_PROFILE"] { env.removeValue(forKey: key) }
        if let dmg { env["GPTK_DMG"] = dmg.path }
        if let signedLoader { env["WINE_SIGNED_LOADER"] = signedLoader.path }
        if let profile { env["WINE_PROVISIONING_PROFILE"] = profile.path }
        p.environment = env
        return p
    }
}
