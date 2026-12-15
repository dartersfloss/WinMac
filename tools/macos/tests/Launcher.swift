// swiftc tools/macos/{launcher/Launch,tests/Launcher}.swift -o target/test-launcher && target/test-launcher
import Foundation

@main
struct LauncherTests {
    // Build just the DOS, COFF and fixed optional headers for the launcher preflight.
    static func peHeader(machine: UInt16 = 0x8664, magic: UInt16 = 0x020b,
                         offset: UInt32 = 0x80, optionalSize: UInt16 = 112) -> Data {
        let pe = 0x80
        var bytes = Data(repeating: 0, count: pe + 24 + 112)
        func put<T: FixedWidthInteger>(_ value: T, at start: Int) {
            withUnsafeBytes(of: value.littleEndian) {
                bytes.replaceSubrange(start..<(start + $0.count), with: $0)
            }
        }
        bytes.replaceSubrange(0..<2, with: [0x4d, 0x5a])
        put(offset, at: 0x3c)
        bytes.replaceSubrange(pe..<(pe + 4), with: [0x50, 0x45, 0, 0])
        put(machine, at: pe + 4)
        put(optionalSize, at: pe + 20)
        put(magic, at: pe + 24)
        return bytes
    }

    static func main() throws {
        precondition(Settings.validCustomKey("WINMAC_OVERRIDE_2"))
        precondition(!Settings.validCustomKey("WINMAC_BAD; echo"))
        precondition(!Settings.validCustomKey("PATH"))
        let fm = FileManager.default
        let temp = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let repo = temp.appendingPathComponent("Test repo")
        let scripts = repo.appendingPathComponent("tools/macos")
        try fm.createDirectory(at: scripts, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: temp) }
        for file in ["repro-native.sh", "play-main-mac.sh", "rays-compute.sh", "rays.sh"] {
            try fm.copyItem(at: URL(fileURLWithPath: "tools/macos/" + file), to: scripts.appendingPathComponent(file))
        }
        let stub = scripts.appendingPathComponent("winmac.sh")
        try """
        #!/bin/bash
        printf '%s\\n' "$@" "$WINMAC_GAME_DIR" "$WINMAC_KEYS" "$WINMAC_BVH_BRANCH" "$WINMAC_METAL_HITCH_MS"
        """.write(to: stub, atomically: true, encoding: .utf8)
        try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: stub.path)
        let exe = temp.appendingPathComponent("Player's Game.exe")
        try peHeader().write(to: exe)
        var settings = Settings(exe: exe.path, folder: temp.path)
        precondition(settings.environment["WINMAC_PREWARM"] == nil)
        settings.values["WINMAC_PREWARM"] = "only"
        precondition(settings.process(root: repo).environment?["WINMAC_PREWARM"] == "only")
        let recent = settings.process(root: repo, prepareRecent: true)
        precondition(recent.environment?["WINMAC_PREWARM"] == "recent")
        precondition(settings.process(root: repo).environment?["WINMAC_PREWARM"] == "only")
        settings.values["WINMAC_PREWARM"] = nil
        let aspect = "WINMAC_METAL_ASPECT_16_9"
        precondition(settings.environment[aspect] == nil)
        settings.extra[aspect] = "0"
        settings.migrateAspectRatio()
        precondition(settings.extra[aspect] == nil && settings.values[aspect] == "0")
        precondition(settings.process(root: repo).environment?[aspect] == "0")
        precondition(settings.command.contains("WINMAC_METAL_ASPECT_16_9='0'"))
        settings.values[aspect] = nil
        settings.extra[aspect] = "1"
        settings.migrateAspectRatio()
        precondition(settings.extra[aspect] == nil && settings.environment[aspect] == nil)
        precondition(settings.problem(root: repo) == nil)
        var candidate = settings
        let link = temp.appendingPathComponent("Player's Game Link.EXE")
        try fm.createSymbolicLink(at: link, withDestinationURL: exe)
        candidate.exe = link.path
        precondition(candidate.problem(root: repo) == nil)

        var invalidSignature = peHeader()
        invalidSignature[0x82] = 1
        let malformed = "The selected .exe has a missing or damaged PE header."
        let invalidCases: [(String, Data, String)] = [
            ("PE32", peHeader(machine: 0x014c, magic: 0x010b, optionalSize: 96),
             "This game .exe is 32-bit (PE32)."),
            ("ARM64", peHeader(machine: 0xaa64), "This game .exe uses ARM64."),
            ("unknown machine", peHeader(machine: 0x1234), "This game .exe uses an unsupported CPU architecture"),
            ("empty", Data(), malformed),
            ("non-PE", Data((0..<160).map { UInt8(truncatingIfNeeded: $0 * 73 + 11) }), malformed),
            ("truncated DOS header", Data(peHeader().prefix(63)), malformed),
            ("truncated COFF header", Data(peHeader().prefix(0x80 + 23)), malformed),
            ("truncated optional header", Data(peHeader().dropLast()), malformed),
            ("oversized optional header", peHeader(optionalSize: .max), malformed),
            ("undersized optional header", peHeader(optionalSize: 2), malformed),
            ("unknown optional magic", peHeader(magic: 0), malformed),
            ("overlapping PE offset", peHeader(offset: 63), malformed),
            ("offset past EOF", peHeader(offset: 4096), malformed),
            ("extreme PE offset", peHeader(offset: .max), malformed),
            ("invalid PE signature", invalidSignature, malformed)
        ]
        let invalid = temp.appendingPathComponent("Invalid.exe")
        candidate.exe = invalid.path
        var failures: [String] = []
        for (label, bytes, expected) in invalidCases {
            try bytes.write(to: invalid)
            let problem = candidate.problem(root: repo)
            if problem?.hasPrefix(expected) != true {
                failures.append("\(label) reported \(problem ?? "no error")")
            }
        }
        let fifo = temp.appendingPathComponent("Pipe.exe")
        precondition(mkfifo(fifo.path, 0o600) == 0)
        candidate.exe = fifo.path
        if candidate.problem(root: repo)?.contains("regular file") != true {
            failures.append("named pipe did not report a regular-file error")
        }
        if !failures.isEmpty {
            throw NSError(domain: "Launcher executable preflight", code: 1,
                          userInfo: [NSLocalizedDescriptionKey: failures.joined(separator: "; ")])
        }
        print("Launcher executable preflight passed (2 valid and \(invalidCases.count + 1) rejected)")
        settings.folder = repo.path
        precondition(settings.problem(root: repo) != nil)
        settings.folder = temp.path
        settings.values = ["WINMAC_KEYS": "", "RAYS": "compute", "WINMAC_CONSOLE": "series-x",
                           "WINMAC_BVH_BRANCH": "4", "WINMAC_FIDELITYFX_METALFX": "spatial", "WINMAC_METALFX_FG": "1"]
        settings.keepLog = true
        settings = try JSONDecoder().decode(Settings.self, from: JSONEncoder().encode(settings))
        precondition(settings.environment["WINMAC_METALFX_FG"] == nil)
        func run(_ p: Process) throws -> String {
            let pipe = Pipe()
            p.standardOutput = pipe
            try p.run()
            let output = pipe.fileHandleForReading.readDataToEndOfFile()
            p.waitUntilExit()
            precondition(p.terminationStatus == 0)
            return String(decoding: output, as: UTF8.self)
        }
        var controls = settings
        controls.values["WINMAC_PROMPTS"] = "playstation"
        controls.values["WINMAC_ONE_PAD"] = "1"
        controls.values["WINMAC_KEYMAP"] = "xbox"
        let xbox = controls.process(root: repo).environment!
        precondition(xbox["WINMAC_KEYMAP"] == "xbox")
        precondition(xbox["WINMAC_PROMPTS"] == "xbox" && xbox["WINMAC_ONE_PAD"] == "0")
        controls.values["WINMAC_KEYMAP"] = "pc"
        precondition(controls.environment["WINMAC_PROMPTS"] == "playstation")
        precondition(controls.environment["WINMAC_ONE_PAD"] == "1")
        let setup = repo.appendingPathComponent("setup.sh")
        try """
        [[ -f ./tools/macos/winmac.sh ]] || exit 1
        printf '%s\\n' "$GPTK_DMG" "$WINMAC_SKIP_LAUNCHER_BUILD"
        """.write(to: setup, atomically: true, encoding: .utf8)
        let image = temp.appendingPathComponent("Player's Toolkit.dmg")
        let install = try run(Settings.setupProcess(root: repo, dmg: image))
        precondition(install == "\(image.path)\n1\n", install)
        let actual = try run(settings.process(root: repo))
        let wine = "Z:" + exe.path.replacingOccurrences(of: "/", with: "\\")
        precondition(actual == "run\n--execute\n\(wine)\n--console\nseries-x\n\(settings.environment["WINMAC_GAME_DIR"]!)\n\n4\n100\n", actual)
        let copy = Process()
        copy.currentDirectoryURL = repo
        copy.executableURL = URL(fileURLWithPath: "/bin/bash")
        copy.arguments = ["-c", settings.command]
        let pasted = try run(copy)
        precondition(actual == pasted)
        // Old preferences may still select the retired launcher backend.
        var legacy = try JSONSerialization.jsonObject(with: JSONEncoder().encode(settings)) as! [String: Any]
        legacy["metal"] = false
        legacy["extra"] = ["WINMAC_GPU": "d3dmetal"]
        let restored = try JSONDecoder().decode(Settings.self, from: JSONSerialization.data(withJSONObject: legacy))
        precondition(restored.arguments == ["tools/macos/repro-native.sh", exe.path])
        precondition(restored.process(root: repo).environment?["WINMAC_GPU"] == "metal")
        precondition(restored.command.contains("WINMAC_GPU='metal'"))
        precondition(restored.environment["RAYS"] == "compute" && restored.keepLog)
        // Exercise real shader discovery with the project sources and a stub game.
        let pack = URL(fileURLWithPath: "shaders/replace", isDirectory: true)
        try fm.createDirectory(at: repo.appendingPathComponent("shaders"), withIntermediateDirectories: true)
        try fm.createSymbolicLink(at: repo.appendingPathComponent("shaders/replace"), withDestinationURL: pack)
        try """
        #!/bin/bash
        printf '%s\\n' "$RAYS" "$RAYS_PLUS" "$WINMAC_METAL_RT" "$WINMAC_RAY_SKIP" "$WINMAC_SHADER_REPLACE"
        """.write(to: stub, atomically: false, encoding: .utf8)
        settings.values["RAYS"] = "1"
        settings.values["RAYS_PLUS"] = "0"
        settings.extra = ["WINMAC_SHADER_REPLACE": "off", "WINMAC_SHADER_REPLACE_DIR": "/missing",
                          "WINMAC_METAL_RT": "0", "WINMAC_RAY_SKIP": "shadow"]
        let hardware = try run(settings.process(root: repo))
        let lines = hardware.components(separatedBy: "\n")
        precondition(Array(lines.prefix(4)) == ["1", "1", "only", "0"])
        let hashes = Set(lines[4].components(separatedBy: ","))
        for dir in [pack, pack.appendingPathComponent("rt")] {
            for name in try fm.contentsOfDirectory(atPath: dir.path) where name.hasSuffix(".compute.hlsl") {
                precondition(hashes.contains(String(name.prefix(16))))
            }
        }
        precondition(hashes.count >= 72)
        let hardwareCopy = Process()
        hardwareCopy.currentDirectoryURL = repo
        hardwareCopy.executableURL = URL(fileURLWithPath: "/bin/bash")
        hardwareCopy.arguments = ["-c", settings.command]
        hardwareCopy.environment = Settings.baseEnvironment.merging(settings.extra) { _, override in override }
        let copiedHardware = try run(hardwareCopy)
        precondition(copiedHardware == hardware)
        settings.values["RAYS"] = "0"
        precondition(settings.environment["RAYS_PLUS"] == nil)
        precondition(settings.environment["WINMAC_SHADER_REPLACE"] == "off")
        settings.extra = [:]
        let fill = try run(settings.process(root: repo))
        precondition(fill == "0\n\n\nactivate,shadow\n\n")
        settings.values["RAYS"] = "compute"
        let compute = try run(settings.process(root: repo))
        precondition(compute.hasPrefix("compute\n\n\n0\n") && compute.split(separator: ",").count == 8)
        try """
        #!/bin/bash
        echo "$WINMAC_UPSCALER_MODE"
        """.write(to: stub, atomically: false, encoding: .utf8)
        settings = Settings(exe: exe.path, folder: temp.path)
        let cases: [(String?, String)] = [(nil, "balanced"), ("", "balanced"), ("quality", "quality"), ("62%", "62%")]
        for (inherited, expected) in cases {
            let launch = settings.process(root: repo)
            launch.environment?[renderQuality.id] = inherited
            let mode = try run(launch)
            precondition(mode == expected + "\n")
        }
        for override in ["quality", "60%"] {
            settings.values[renderQuality.id] = override
            let explicit = try run(settings.process(root: repo))
            precondition(explicit == override + "\n")
        }
        // FSR 4 is the launcher's own choice and its default: the game gets the temporal path and the FSR 4 switches.
        // Frame generation stays the launcher's own setting.
        try """
        #!/bin/bash
        printf '%s\\n' "$WINMAC_FIDELITYFX_METALFX" "$WINMAC_FSR4" "$WINMAC_FSR4_MODE" "$WINMAC_METALFX_FG"
        """.write(to: stub, atomically: false, encoding: .utf8)
        settings = Settings(exe: exe.path, folder: temp.path)
        settings.values["WINMAC_METALFX_FG"] = "0"
        Settings.fsrNative = true
        // Before macOS 26 there is no frame generation: its setting is neither shown nor passed on.
        Settings.frameGeneration = false
        precondition(settings.active.allSatisfy { !$0.id.hasPrefix("WINMAC_METALFX_FG") })
        precondition(settings.environment["WINMAC_METALFX_FG"] == nil)
        let fsrOlder = try run(settings.process(root: repo))
        precondition(fsrOlder.hasPrefix("temporal\n412\nlite\n"))
        Settings.frameGeneration = true
        precondition(settings.active.contains { $0.id == "WINMAC_METALFX_FG" })
        let fsrDefault = try run(settings.process(root: repo))
        precondition(fsrDefault == "temporal\n412\nlite\n0\n")
        settings.values[upscaler.id] = "fsr4-full-lossy"
        settings = try JSONDecoder().decode(Settings.self, from: JSONEncoder().encode(settings))
        precondition(!settings.command.contains("fsr4-"))
        let fsrLossy = try run(settings.process(root: repo))
        precondition(fsrLossy == "temporal\n412\nfull-lossy\n0\n")
        for choice in upscaler.choices.map(\.0) where choice.hasPrefix("fsr4-") {
            settings.values[upscaler.id] = choice
            precondition(["lite", "lite-pixfix", "full", "full-exact", "full-lossy"].contains(settings.environment["WINMAC_FSR4_MODE"]!))
        }
        settings.values[upscaler.id] = "temporal"
        precondition(settings.environment["WINMAC_FSR4"] == nil)
        precondition(settings.environment["WINMAC_METALFX_FG"] == "0")
        precondition(settings.active.contains { $0.id == "WINMAC_METALFX_FG" })
        // Without the FSR 4 component the Upscaler menu names what runs.
        precondition(settings.upscalerDefault(fsrInstalled: true) == "FSR 4 Lite (default)")
        precondition(settings.upscalerDefault(fsrInstalled: false) == "MetalFX temporal (default)")
        precondition(settings.upscalerLabel("fsr4-full", "FSR 4.1.1 full model", fsrInstalled: false).hasSuffix("(not installed)"))
        precondition(settings.upscalerLabel("temporal", "MetalFX temporal", fsrInstalled: false) == "MetalFX temporal")
        settings.values[upscaler.id] = "fsr4-full"
        precondition(settings.upscalerHint(fsrInstalled: false).hasPrefix("FSR 4 is not installed"))
        precondition(settings.upscalerHint(fsrInstalled: true) == upscaler.hint)
        // On M1 to M4 FSR 4 is experimental: MetalFX temporal is the default, with frame generation as before, and
        // FSR 4 runs only when it is chosen. A saved choice is kept.
        precondition(!settings.upscalerChoices.contains { $0.0 == "fsr4-lite" })
        Settings.fsrNative = false
        settings.values[upscaler.id] = nil
        precondition(settings.fsrMode == nil && settings.environment["WINMAC_FSR4"] == nil)
        precondition(settings.environment[upscaler.id] == nil && settings.environment["WINMAC_METALFX_FG"] == "0")
        precondition(settings.upscalerDefault(fsrInstalled: true) == "MetalFX temporal (default)")
        precondition(settings.upscalerChoices.first?.0 == "fsr4-lite")
        precondition(settings.upscalerLabel("fsr4-lite", "FSR 4 Lite", fsrInstalled: true) == "FSR 4 Lite (experimental)")
        precondition(settings.upscalerLabel("fsr4-lite", "FSR 4 Lite", fsrInstalled: false) == "FSR 4 Lite (not installed)")
        precondition(settings.upscalerLabel("temporal", "MetalFX temporal", fsrInstalled: true) == "MetalFX temporal")
        precondition(settings.upscalerHint(fsrInstalled: true).hasPrefix("FSR 4 is experimental on M1 to M4"))
        settings.values[upscaler.id] = "fsr4-lite"
        let fsrExperimental = try run(settings.process(root: repo))
        precondition(fsrExperimental == "temporal\n412\nlite\n0\n")
        Settings.fsrNative = true
        // The System page's optional FSR 4 step: installed means the bridge and the runtime folder, and the
        // install runs the checkout's own script from its folder (a path with a space and a quote here).
        let runtime = temp.appendingPathComponent("fsr runtime")
        precondition(!Settings.fsrInstalled(root: repo, runtime: runtime))
        for part in ["x86_64-windows/winmac_metal.dll", "x86_64-unix/winmac_metal.so"] {
            let file = repo.appendingPathComponent("target/metal-fsr4/" + part)
            try fm.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data().write(to: file)
        }
        precondition(!Settings.fsrInstalled(root: repo, runtime: runtime))
        try fm.createDirectory(at: runtime.appendingPathComponent("build/fsr412_native_1080"), withIntermediateDirectories: true)
        precondition(Settings.fsrInstalled(root: repo, runtime: runtime))
        // A bridge older than its source does not count.
        let bridgeSource = scripts.appendingPathComponent("metal-bridge.sh")
        try Data().write(to: bridgeSource)
        try fm.setAttributes([.modificationDate: Date().addingTimeInterval(60)], ofItemAtPath: bridgeSource.path)
        precondition(!Settings.fsrInstalled(root: repo, runtime: runtime))
        try fm.removeItem(at: bridgeSource)
        try fm.createDirectory(at: scripts.appendingPathComponent("fsr4"), withIntermediateDirectories: true)
        try """
        [ -f ./setup.sh ] || exit 1
        printf '%s\\n' "$0" "${WINMAC_FSR4_ROOT-unset}"
        """.write(to: scripts.appendingPathComponent("fsr4/install.sh"), atomically: true, encoding: .utf8)
        let fsrInstall = try run(Settings.fsrProcess(root: repo))
        precondition(fsrInstall == "\(scripts.path)/fsr4/install.sh\nunset\n", fsrInstall)

        // Optional Native ARM64 Wine runtime (macOS 27+): hidden and ignored on older macOS,
        // Rosetta 2 stays the default on macOS 27+, and selecting CrossArch or FEX translates
        // into WINMAC_WINE_ARM64 + WINMAC_ARM64_TRANSLATOR while preserving FSR 4 support.
        settings = Settings(exe: exe.path, folder: temp.path)
        Settings.arm64Supported = false
        settings.values[wineRuntime.id] = "arm64-crossarch"
        precondition(!settings.active.contains { $0.id == wineRuntime.id })
        precondition(!settings.wineArm64 && settings.arm64Translator == nil)
        precondition(settings.environment["WINMAC_WINE_ARM64"] == nil)
        precondition(settings.environment[wineRuntime.id] == nil)

        Settings.arm64Supported = true
        Settings.fsrNative = true
        precondition(settings.active.contains { $0.id == wineRuntime.id })
        precondition(settings.wineArm64 && settings.arm64Translator == "crossarch")
        precondition(settings.environment["WINMAC_WINE_ARM64"] == "1")
        precondition(settings.environment["WINMAC_ARM64_TRANSLATOR"] == "crossarch")
        precondition(settings.environment[wineRuntime.id] == nil)
        precondition(settings.environment["WINMAC_FSR4"] == "412" && settings.environment["WINMAC_FSR4_MODE"] == "lite")
        precondition(settings.environment[upscaler.id] == "temporal")
        precondition(settings.upscalerDefault(fsrInstalled: true) == "FSR 4 Lite (default)")

        settings.values[wineRuntime.id] = "arm64-fex"
        precondition(settings.arm64Translator == "fex")
        precondition(settings.environment["WINMAC_WINE_ARM64"] == "1")
        precondition(settings.environment["WINMAC_ARM64_TRANSLATOR"] == "fex")

        settings.values[wineRuntime.id] = nil
        precondition(!settings.wineArm64 && settings.environment["WINMAC_WINE_ARM64"] == nil)
        precondition(settings.runtimeLabel("arm64-crossarch", "Native ARM64 (CrossArch)", arm64Installed: false, crossArch: false).hasSuffix("(not installed)"))
        precondition(settings.runtimeLabel("arm64-crossarch", "Native ARM64 (CrossArch)", arm64Installed: true, crossArch: false).hasSuffix("(not installed)"))
        precondition(settings.runtimeLabel("arm64-crossarch", "Native ARM64 (CrossArch)", arm64Installed: true, crossArch: true) == "Native ARM64 (CrossArch)")
        precondition(settings.runtimeLabel("arm64-fex", "Native ARM64 (FEX)", arm64Installed: true, crossArch: false) == "Native ARM64 (FEX)")
        precondition(settings.runtimeHint(arm64Installed: false, crossArch: false).contains("System → Native ARM64 Wine"))
        precondition(settings.runtimeHint(arm64Installed: true, crossArch: false).contains("FEX-darwin"))
        precondition(settings.runtimeHint(arm64Installed: true, crossArch: true).contains("CrossArchitecture.framework"))

        // Detection of installed ARM64 Wine, CrossArchitecture.framework, stale bridge, and setup process env.
        let arm64Cache = temp.appendingPathComponent("arm64-cache")
        let fakeMsc = temp.appendingPathComponent("libmetalirconverter.dylib")
        precondition(!Settings.arm64Installed(root: repo, cache: arm64Cache, msc: fakeMsc))
        try Data().write(to: fakeMsc)
        let arm64Wine = arm64Cache.appendingPathComponent("target/wine-arm64")
        for exeRel in ["bin/wine", "lib/wine/aarch64-unix/wine.app/Contents/MacOS/wine"] {
            let f = arm64Wine.appendingPathComponent(exeRel)
            try fm.createDirectory(at: f.deletingLastPathComponent(), withIntermediateDirectories: true)
            try "#!/bin/sh\n".write(to: f, atomically: true, encoding: .utf8)
            try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: f.path)
        }
        precondition(!Settings.arm64Installed(root: repo, cache: arm64Cache, msc: fakeMsc))
        for part in ["aarch64-windows/winmac_metal.dll", "aarch64-unix/winmac_metal.so"] {
            let f = repo.appendingPathComponent("target/metal-arm64/" + part)
            try fm.createDirectory(at: f.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data().write(to: f)
        }
        precondition(Settings.arm64Installed(root: repo, cache: arm64Cache, msc: fakeMsc))
        precondition(!Settings.arm64CrossArchInstalled(root: repo, cache: arm64Cache))
        try fm.createDirectory(at: arm64Wine.appendingPathComponent("lib/external/CrossArchitecture.framework"), withIntermediateDirectories: true)
        for part in ["lib/wine/aarch64-unix/libcrossarchitecture.so", "lib/wine/aarch64-windows/libcrossarchitecture.dll"] {
            let f = arm64Wine.appendingPathComponent(part)
            try fm.createDirectory(at: f.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data().write(to: f)
        }
        precondition(Settings.arm64CrossArchInstalled(root: repo, cache: arm64Cache))
        try Data().write(to: bridgeSource)
        try fm.setAttributes([.modificationDate: Date().addingTimeInterval(60)], ofItemAtPath: bridgeSource.path)
        precondition(!Settings.arm64Installed(root: repo, cache: arm64Cache, msc: fakeMsc))
        try fm.removeItem(at: bridgeSource)

        // Native ARM64 FSR 4 bridge detection (target/metal-arm64-fsr4).
        precondition(!Settings.fsrInstalled(root: repo, runtime: runtime, arm64: true))
        for part in ["aarch64-windows/winmac_metal.dll", "aarch64-unix/winmac_metal.so"] {
            let f = repo.appendingPathComponent("target/metal-arm64-fsr4/" + part)
            try fm.createDirectory(at: f.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data().write(to: f)
        }
        precondition(Settings.fsrInstalled(root: repo, runtime: runtime, arm64: true))
        try Data().write(to: bridgeSource)
        try fm.setAttributes([.modificationDate: Date().addingTimeInterval(60)], ofItemAtPath: bridgeSource.path)
        precondition(!Settings.fsrInstalled(root: repo, runtime: runtime, arm64: true))
        try fm.removeItem(at: bridgeSource)

        let arm64Setup = scripts.appendingPathComponent("setup-arm64.sh")
        try """
        [[ -f ./setup.sh ]] || exit 1
        printf '%s\\n' "${GPTK_DMG-unset}" "${WINE_SIGNED_LOADER-unset}" "${WINE_PROVISIONING_PROFILE-unset}"
        """.write(to: arm64Setup, atomically: true, encoding: .utf8)
        let fakeLoader = temp.appendingPathComponent("wine.app")
        let fakeProf = temp.appendingPathComponent("test.provisionprofile")
        let arm64Run = try run(Settings.arm64SetupProcess(root: repo, dmg: image, signedLoader: fakeLoader, profile: fakeProf))
        precondition(arm64Run == "\(image.path)\n\(fakeLoader.path)\n\(fakeProf.path)\n", arm64Run)
        print("Launcher tests passed with \(hashes.count) hardware replacements")
    }
}
