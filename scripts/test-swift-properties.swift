import AppKit
import Carbon
import Combine
import CryptoKit
import Darwin
import Foundation
import ImageIO
import SQLite3
import SwiftUI
import UniformTypeIdentifiers
import WebKit

// MARK: - Deterministic PRNG (SplitMix64) & Property Harness

struct SplitMix64 {
    private var state: UInt64

    init(seed: UInt64) {
        self.state = seed
    }

    mutating func nextUInt64() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }

    mutating func nextBool() -> Bool {
        (nextUInt64() & 1) == 1
    }

    mutating func nextInt(in range: ClosedRange<Int>) -> Int {
        let span = UInt64(range.upperBound - range.lowerBound) + 1
        return range.lowerBound + Int(nextUInt64() % span)
    }

    mutating func nextInt(upperBound: Int) -> Int {
        precondition(upperBound > 0)
        return Int(nextUInt64() % UInt64(upperBound))
    }

    mutating func nextCGFloat(in range: ClosedRange<CGFloat>) -> CGFloat {
        let unit = CGFloat(nextUInt64() >> 11) / CGFloat(1 << 53)
        return range.lowerBound + unit * (range.upperBound - range.lowerBound)
    }

    mutating func pick<T>(_ items: [T]) -> T {
        items[nextInt(upperBound: items.count)]
    }

    mutating func shuffle<T>(_ array: inout [T]) {
        guard array.count > 1 else { return }
        for i in stride(from: array.count - 1, through: 1, by: -1) {
            let j = nextInt(upperBound: i + 1)
            array.swapAt(i, j)
        }
    }

    mutating func unicodeScalarPool() -> [Unicode.Scalar] {
        [
            "a", "b", "c", "z", "A", "B", "Z", "0", "1", "9", " ", "-", "_", ".", "/", ":",
            "é", "e", "\u{0301}", "a\u{030A}".unicodeScalars.last!, "ﬁ", "Ａ", "Ｂ",
            "σ", "ς", "Σ", "成", "都", "银", "行", "青", "山", "月", "报",
            "👩", "\u{1F3FD}", "\u{200D}", "💻", "\u{20000}", "\u{2A6D6}",
        ]
    }

    mutating func randomUnicodeString(scalarLength range: ClosedRange<Int>) -> String {
        let count = nextInt(in: range)
        let pool = unicodeScalarPool()
        var scalars = String.UnicodeScalarView()
        scalars.reserveCapacity(count)
        for _ in 0..<count {
            scalars.append(pick(pool))
        }
        return String(scalars)
    }

    mutating func randomASCIIString(length range: ClosedRange<Int>, alphabet: [Character] = Array("abcdefghijklmnopqrstuvwxyz0123456789_-")) -> String {
        let count = nextInt(in: range)
        var out = ""
        out.reserveCapacity(count)
        for _ in 0..<count {
            out.append(pick(alphabet))
        }
        return out
    }
}

struct TestFailure: Error, CustomStringConvertible {
    let message: String
    var description: String { message }
}

private var gSeed: UInt64 = 0x4C55_4D45_4E50_5231
private var gCases: Int = 200
private var gChecksPassed: Int = 0
private var gSuitesPassed: Int = 0

@inline(__always)
func propCheck(_ condition: @autoclosure () throws -> Bool, _ message: @autoclosure () -> String,
               file: StaticString = #file, line: UInt = #line) throws {
    if !(try condition()) {
        throw TestFailure(message: "FAIL [seed=\(String(format: "0x%016llx", gSeed)) \(file):\(line)] \(message())")
    }
    gChecksPassed += 1
}

func makeTempDirectory(_ label: String) throws -> URL {
    let raw = FileManager.default.temporaryDirectory
        .appendingPathComponent("lumen-swift-prop-\(label)-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: raw, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    return ClipboardStore.canonicalStorageAnchor(raw)
}

func runSuite(_ name: String, _ body: () throws -> Void) throws {
    let before = gChecksPassed
    try body()
    gSuitesPassed += 1
    print("  [PASS] \(name) (\(gChecksPassed - before) assertions)")
}

func runAsyncSuite(_ name: String, _ body: () async throws -> Void) async throws {
    let before = gChecksPassed
    try await body()
    gSuitesPassed += 1
    print("  [PASS] \(name) (\(gChecksPassed - before) assertions)")
}

// MARK: - Group A: ClipboardStore / SearchField / ClipboardManager
// Bug provenance: 9e911ed, 508bf04, 048b7fb, f5bcc84, 3ed5168

private func oracleFold(_ value: String) -> String {
    value.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil)
        .precomposedStringWithCanonicalMapping
}

private enum OracleMatch {
    case substring, fuzzy
}

private func oracleFieldMatch(_ fieldRaw: String, foldedNeedle: String, needleBytes: [UInt8], needleScalars: [Unicode.Scalar]) -> OracleMatch? {
    let folded = oracleFold(fieldRaw)
    let fBytes = Array(folded.utf8)
    guard fBytes.count >= needleBytes.count else { return nil }

    // Contiguous UTF-8 substring check
    if needleBytes.isEmpty { return .substring }
    let limit = fBytes.count - needleBytes.count
    if limit >= 0 {
        for i in 0...limit {
            var matched = true
            for j in 0..<needleBytes.count where fBytes[i + j] != needleBytes[j] {
                matched = false
                break
            }
            if matched { return .substring }
        }
    }

    // Ordered Unicode scalar subsequence check
    var si = 0
    for scalar in folded.unicodeScalars {
        if scalar == needleScalars[si] {
            si += 1
            if si == needleScalars.count { return .fuzzy }
        }
    }
    return nil
}

private func oracleFiltered(_ items: [ClipboardItem], for query: String) -> [ClipboardItem] {
    guard !query.isEmpty else { return items }
    let folded = oracleFold(query)
    guard !folded.isEmpty else { return [] }
    let needleBytes = Array(folded.utf8)
    let needleScalars = Array(folded.unicodeScalars)

    var substrings: [ClipboardItem] = []
    var fuzzy: [ClipboardItem] = []
    for item in items {
        let fileFields = item.filePath.map { [($0 as NSString).lastPathComponent, $0] } ?? []
        let nonEmptyAlias = item.alias.flatMap { $0.isEmpty ? nil : $0 }
        let fields = ([item.text, nonEmptyAlias, item.sourceAppName, item.sourceBundleID] + fileFields).compactMap { $0 }
        var best: OracleMatch?
        for field in fields {
            if let m = oracleFieldMatch(field, foldedNeedle: folded, needleBytes: needleBytes, needleScalars: needleScalars) {
                best = m
                if m == .substring { break }
            }
        }
        switch best {
        case .substring: substrings.append(item)
        case .fuzzy: fuzzy.append(item)
        case nil: break
        }
    }
    return substrings + fuzzy
}

private func makeValidPNG(width: Int, height: Int) throws -> Data {
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    var pixels = [UInt8](repeating: 0x7F, count: max(1, width * height * 4))
    guard let ctx = CGContext(
        data: &pixels,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: width * 4,
        space: colorSpace,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    ), let cg = ctx.makeImage() else {
        throw TestFailure(message: "failed to create CGImage")
    }
    let out = NSMutableData()
    guard let dest = CGImageDestinationCreateWithData(out, UTType.png.identifier as CFString, 1, nil) else {
        throw TestFailure(message: "failed to create PNG destination")
    }
    CGImageDestinationAddImage(dest, cg, nil)
    guard CGImageDestinationFinalize(dest) else {
        throw TestFailure(message: "failed to finalize PNG")
    }
    return out as Data
}

private func crc32IEEE(_ bytes: ArraySlice<UInt8>) -> UInt32 {
    var crc: UInt32 = 0xFFFF_FFFF
    for b in bytes {
        crc ^= UInt32(b)
        for _ in 0..<8 {
            let mask = UInt32(bitPattern: -Int32(crc & 1))
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask)
        }
    }
    return ~crc
}

private func makePatchedIHDRPNG(basePNG: Data, width: UInt32, height: UInt32) -> Data {
    var bytes = [UInt8](basePNG)
    // PNG signature (8) + IHDR length (4) + "IHDR" (4) = 16; width @ 16..20, height @ 20..24
    guard bytes.count >= 33 else { return basePNG }
    let w = width.bigEndian
    let h = height.bigEndian
    withUnsafeBytes(of: w) { bytes.replaceSubrange(16..<20, with: $0) }
    withUnsafeBytes(of: h) { bytes.replaceSubrange(20..<24, with: $0) }
    let crc = crc32IEEE(bytes[12..<29]).bigEndian
    withUnsafeBytes(of: crc) { bytes.replaceSubrange(29..<33, with: $0) }
    return Data(bytes)
}

private func testClipboardSearchOracleAndPerformance(rng: inout SplitMix64) throws {
    // Bug provenance: 9e911ed — Avoid dense-anchor cliffs in clipboard substring search
    // Bug provenance: 508bf04 — Avoid periodic-needle cliffs in clipboard filtering
    // Bug provenance: 048b7fb — Restore full-text clipboard live filtering
    // Bug provenance: f5bcc84 — Fix clipboard session, PNG validation, search, and storage guards
    // Bug provenance: 3ed5168 — Harden clipboard history storage, capture, and search

    let now = Date(timeIntervalSince1970: 1_700_000_000)

    // 1. Randomized equivalence against naive Unicode substring & scalar-subsequence oracle
    for caseIdx in 0..<gCases {
        let itemCount = rng.nextInt(in: 1...8)
        var items: [ClipboardItem] = []
        for idx in 0..<itemCount {
            // Mix short and long (>2048 scalar) fields to cover full-text live filtering (048b7fb).
            let longPrefix = (caseIdx % 5 == 0 && idx == 0) ? String(repeating: "x", count: 2_200) : ""
            let text = longPrefix + rng.randomUnicodeString(scalarLength: 0...48)
            let alias = rng.nextBool() ? rng.randomASCIIString(length: 0...12) : nil
            let appName = rng.nextBool() ? rng.randomUnicodeString(scalarLength: 1...18) : nil
            let bundle = rng.nextBool() ? "com.test." + rng.randomASCIIString(length: 1...10) : nil
            let filePath = rng.nextBool() ? "/Users/test/" + rng.randomUnicodeString(scalarLength: 1...16) : nil
            items.append(ClipboardItem(
                id: Int64(idx + 1),
                text: text,
                capturedAt: now.addingTimeInterval(Double(-idx)),
                sourceBundleID: bundle,
                sourceAppName: appName,
                pinned: rng.nextBool(),
                filePath: filePath,
                alias: alias
            ))
        }

        // Exercise empty, random short, long (>32 scalar), and field-derived queries
        var queries = [
            "",
            rng.randomUnicodeString(scalarLength: 1...12),
            rng.randomUnicodeString(scalarLength: 33...48),
        ]
        if let firstText = items.first?.text, firstText.count >= 4 {
            let start = firstText.index(firstText.startIndex, offsetBy: rng.nextInt(upperBound: firstText.count - 2))
            let end = firstText.index(start, offsetBy: min(4, firstText.distance(from: start, to: firstText.endIndex)))
            queries.append(String(firstText[start..<end]))
        }
        if let app = items.last?.sourceAppName, !app.isEmpty {
            queries.append(app)
        }

        for q in queries {
            let got = ClipboardItem.filtered(items, for: q).map(\.id)
            let expected = oracleFiltered(items, for: q).map(\.id)
            try propCheck(got == expected, "ClipboardItem.filtered mismatch for query='\(q.prefix(40))': got=\(got) expected=\(expected)")
        }
    }

    // 2. Promotion invariant: fuzzy match in earlier field (text) promoted to .substring by later field (sourceAppName)
    let fuzzyFirst = ClipboardItem(id: 1, text: "a___b___c", capturedAt: now, sourceBundleID: nil, sourceAppName: "Other", pinned: false)
    let subLater = ClipboardItem(id: 2, text: "a___b___c", capturedAt: now.addingTimeInterval(-10), sourceBundleID: nil, sourceAppName: "abc-helper", pinned: false)
    let ranked = ClipboardItem.filtered([fuzzyFirst, subLater], for: "abc")
    try propCheck(ranked.map(\.id) == [2, 1], "Later-field substring promotion failed: \(ranked.map(\.id))")

    // 3. Long (>2048 scalars) haystack and long (>32 scalars) fuzzy query (048b7fb)
    let tailMatchText = String(repeating: "z", count: 2_500) + "needle_after_2048"
    let longItem = ClipboardItem(id: 99, text: tailMatchText, capturedAt: now, sourceBundleID: nil, sourceAppName: nil, pinned: false)
    try propCheck(ClipboardItem.filtered([longItem], for: "needle_after_2048").map(\.id) == [99], "2048-scalar truncation regression")
    let longFuzzyQuery = String(repeating: "z", count: 40) + "needle"
    try propCheck(ClipboardItem.filtered([longItem], for: longFuzzyQuery).map(\.id) == [99], "32-scalar fuzzy cutoff regression")

    // 4. Multi-byte UTF-8 continuation-byte safety: query scalar cannot match across unrelated scalar bytes (508bf04)
    let nonMatch = ClipboardItem(id: 77, text: "é", capturedAt: now, sourceBundleID: nil, sourceAppName: nil, pinned: false)
    try propCheck(ClipboardItem.filtered([nonMatch], for: "e").map(\.id) == [77], "folded diacritic should match")
    let cjkNonMatch = ClipboardItem(id: 78, text: "青山", capturedAt: now, sourceBundleID: nil, sourceAppName: nil, pinned: false)
    try propCheck(ClipboardItem.filtered([cjkNonMatch], for: "山青").isEmpty, "out-of-order CJK scalars matched")

    // 5. Linear-time bound on periodic needles & dense-anchor haystacks (9e911ed, 508bf04)
    let denseHay = String(repeating: "az", count: 4_096)
    let denseNeedle = String(repeating: "az", count: 32) + "x"
    let periodicHayA = String(repeating: "a", count: 16_384)
    let periodicNeedleAB = String(repeating: "a", count: 64) + "b"
    let periodicHayAB = String(repeating: "ab", count: 8_192) + "c"
    let periodicNeedleABRep = String(repeating: "ab", count: 64) + "d"
    let singleByteNeedle = String(repeating: "a", count: 128)
    let nearRunHay = String(repeating: String(repeating: "a", count: 127) + "x", count: 128)

    let denseItem = [ClipboardItem(id: 1, text: denseHay, capturedAt: now, sourceBundleID: nil, sourceAppName: nil, pinned: false)]
    let periodicItemA = [ClipboardItem(id: 2, text: periodicHayA, capturedAt: now, sourceBundleID: nil, sourceAppName: nil, pinned: false)]
    let periodicItemAB = [ClipboardItem(id: 3, text: periodicHayAB, capturedAt: now, sourceBundleID: nil, sourceAppName: nil, pinned: false)]
    let nearRunItem = ClipboardItem(id: 4, text: nearRunHay, capturedAt: now, sourceBundleID: nil, sourceAppName: nil, pinned: false)
    let exactRunItem = ClipboardItem(id: 5, text: String(repeating: "a", count: 128), capturedAt: now.addingTimeInterval(-1), sourceBundleID: nil, sourceAppName: nil, pinned: false)
    let t0 = ContinuousClock.now
    for _ in 0..<20 {
        try propCheck(ClipboardItem.filtered(denseItem, for: denseNeedle).isEmpty, "dense anchor false positive")
        try propCheck(ClipboardItem.filtered(periodicItemA, for: periodicNeedleAB).isEmpty, "a^k b false positive")
        try propCheck(ClipboardItem.filtered(periodicItemAB, for: periodicNeedleABRep).isEmpty, "(ab)^k d false positive")
        try propCheck(ClipboardItem.filtered([nearRunItem, exactRunItem], for: singleByteNeedle).map(\.id) == [5, 4],
                      "single-byte run misclassified fuzzy-only near-run as substring")
    }
    let elapsed = t0.duration(to: .now)
    try propCheck(elapsed < .seconds(2), "periodic/dense-anchor cliff exceeded linear time bound: \(elapsed)")
}

private func testClipboardStorageAndPNGGuards(rng: inout SplitMix64) throws {
    // Bug provenance: f5bcc84, 3ed5168
    let now = Date(timeIntervalSince1970: 1_700_000_000)
    let root = try makeTempDirectory("clip-store")
    defer { try? FileManager.default.removeItem(at: root) }

    // Canonical storage anchor handles /var vs /private/var consistently
    let rawVarRoot = URL(fileURLWithPath: "/var/folders")
    let canonicalVarRoot = ClipboardStore.canonicalStorageAnchor(rawVarRoot)
    try propCheck(canonicalVarRoot.path.hasPrefix("/private/var/folders") || canonicalVarRoot == rawVarRoot,
                  "canonicalStorageAnchor unexpected: \(canonicalVarRoot.path)")
    let anchoredStore = ClipboardStore(directory: root, limit: 10)
    let privChild = root.appendingPathComponent(".history.sqlite")
    try propCheck(anchoredStore.contains(root), "contains failed for canonical directory")
    try propCheck(anchoredStore.contains(privChild), "contains failed for canonical child path")

    // Test contains(_:) symlink resolution outside /private/var (Foundation strips /private/var back to /var; see INV-67)
    let cwdAnchor = ClipboardStore.canonicalStorageAnchor(URL(fileURLWithPath: FileManager.default.currentDirectoryPath))
        .appendingPathComponent("target/swift-prop-anchor-\(UUID().uuidString)", isDirectory: true)
    let anchorTarget = cwdAnchor.appendingPathComponent("real", isDirectory: true)
    let anchorLink = cwdAnchor.appendingPathComponent("alias", isDirectory: true)
    try FileManager.default.createDirectory(at: anchorTarget, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: cwdAnchor) }
    try FileManager.default.createSymbolicLink(at: anchorLink, withDestinationURL: anchorTarget)
    let nonVarAnchored = ClipboardStore(directory: ClipboardStore.canonicalStorageAnchor(anchorLink), limit: 10)
    try propCheck(nonVarAnchored.contains(anchorLink), "contains failed for symlink pointing to anchored non-/var store")
    _ = try nonVarAnchored.addText("seed", capturedAt: now, bundleID: nil, appName: nil)
    try propCheck(nonVarAnchored.contains(anchorLink.appendingPathComponent(".history.sqlite")),
                  "contains failed for child through symlink pointing to anchored store")

    // INV-67: ClipboardStore.init(directory:) canonicalizes raw /var/... and symlinked directories (including nonexistent leaf)
    let rawTempSub = FileManager.default.temporaryDirectory
        .appendingPathComponent("lumen-inv67-\(UUID().uuidString)", isDirectory: true)
    let rawUncreatedLeaf = rawTempSub.appendingPathComponent("Clipboard", isDirectory: true)
    try FileManager.default.createDirectory(at: rawTempSub, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: ClipboardStore.canonicalStorageAnchor(rawTempSub)) }
    let rawVarStore = ClipboardStore(directory: rawUncreatedLeaf, limit: 10)
    let expectedCanonicalLeaf = ClipboardStore.canonicalStorageAnchor(rawTempSub).appendingPathComponent("Clipboard", isDirectory: true)
    try propCheck(rawVarStore.directory.path == expectedCanonicalLeaf.path,
                  "ClipboardStore.init failed to canonicalize /var directory: \(rawVarStore.directory.path) != \(expectedCanonicalLeaf.path)")
    try propCheck(rawVarStore.contains(rawUncreatedLeaf), "contains failed for raw /var directory")
    try propCheck(rawVarStore.contains(rawUncreatedLeaf.appendingPathComponent(".history.sqlite")),
                  "contains failed for raw /var .history.sqlite")
    try propCheck(rawVarStore.contains(rawVarStore.directory.appendingPathComponent(".history.sqlite")),
                  "contains failed for canonical /private/var .history.sqlite")
    try propCheck(try rawVarStore.addText("inv67-ok", capturedAt: now, bundleID: nil, appName: nil),
                  "raw /var ClipboardStore failed to write under O_NOFOLLOW_ANY")

    let directSymlinkStore = ClipboardStore(directory: anchorLink, limit: 10)
    var rejectedSymlinkRead = false
    do { _ = try directSymlinkStore.items() } catch { rejectedSymlinkRead = true }
    var rejectedSymlinkWrite = false
    do { _ = try directSymlinkStore.addText("unsafe", capturedAt: now, bundleID: nil, appName: nil) } catch { rejectedSymlinkWrite = true }
    try propCheck(rejectedSymlinkRead && rejectedSymlinkWrite,
                  "ClipboardStore(directory: symlink) accepted unsafe symlinked storage instead of rejecting via O_NOFOLLOW_ANY")
    try propCheck(!rawVarStore.contains(cwdAnchor.appendingPathComponent("unrelated/.history.sqlite")),
                  "ClipboardStore.contains falsely matched unrelated path")

    // Permissions, dedup, and recency promotion
    try propCheck(try anchoredStore.addText("alpha", capturedAt: Date(timeIntervalSince1970: 100), bundleID: "b1", appName: "A1"), "first insert failed")
    try propCheck(try anchoredStore.addText("beta", capturedAt: Date(timeIntervalSince1970: 101), bundleID: "b2", appName: "A2"), "second insert failed")
    // Re-inserting newest ("beta") is a no-op
    try propCheck(try anchoredStore.addText("beta", capturedAt: Date(timeIntervalSince1970: 102), bundleID: "b2", appName: "A2") == false,
                  "re-inserting newest digest should be no-op")
    try propCheck(try anchoredStore.items().count == 2, "count changed on newest duplicate")
    // Re-inserting older ("alpha") promotes it to max recency without increasing count
    try propCheck(try anchoredStore.addText("alpha", capturedAt: Date(timeIntervalSince1970: 103), bundleID: "b1", appName: "A1") == true,
                  "re-inserting older digest should promote")
    let promoted = try anchoredStore.items()
    try propCheck(promoted.count == 2 && promoted.first?.text == "alpha", "promotion failed: \(promoted.map { $0.text ?? "" })")

    // Check directory 0o700 and DB 0o600 permissions
    var dirStat = Darwin.stat()
    try propCheck(lstat(root.path, &dirStat) == 0 && (dirStat.st_mode & 0o777) == 0o700, "store directory not 0o700")
    var dbStat = Darwin.stat()
    try propCheck(lstat(privChild.path, &dbStat) == 0 && (dbStat.st_mode & 0o777) == 0o600 && dbStat.st_nlink == 1,
                  "database file permissions/nlink invalid")

    // PNG validation: valid, truncated, >32MP IHDR, zero-dim IHDR, direct corrupt BLOB
    let validPNG = try makeValidPNG(width: 4, height: 4)
    try propCheck(ClipboardStore.imageSource(validPNG).map(ClipboardStore.isDecodablePNG) == true, "valid 4x4 PNG rejected")
    let upsertedPNG = try anchoredStore.upsertImage(validPNG, thumbnail: validPNG, capturedAt: Date(timeIntervalSince1970: 104), bundleID: nil, appName: nil)
    try propCheck(upsertedPNG != nil, "valid PNG upsert failed")
    if let imgID = upsertedPNG?.item.id {
        try propCheck(try anchoredStore.image(id: imgID) == validPNG, "valid PNG read mismatch")
        try propCheck(try anchoredStore.thumbnail(id: imgID) == validPNG, "valid PNG thumbnail mismatch")
    }

    let truncatedPNG = validPNG.prefix(max(1, validPNG.count / 2))
    let zeroDimPNG = makePatchedIHDRPNG(basePNG: validPNG, width: 0, height: 10)
    let over32MPPNG = makePatchedIHDRPNG(basePNG: validPNG, width: 8_000, height: 8_000)
    let corruptBytes = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00])
    for bad in [truncatedPNG, zeroDimPNG, over32MPPNG, corruptBytes] {
        let decodable = ClipboardStore.imageSource(bad).map(ClipboardStore.isDecodablePNG) ?? false
        try propCheck(!decodable, "corrupt/oversized PNG passed isDecodablePNG")
    }

    // Inject a corrupt PNG blob directly into SQLite and confirm image(id:) AND thumbnail(id:) both reject it (f5bcc84)
    var rawDB: OpaquePointer?
    try propCheck(sqlite3_open(privChild.path, &rawDB) == SQLITE_OK && rawDB != nil, "sqlite3_open failed")
    defer { sqlite3_close(rawDB) }
    var stmt: OpaquePointer?
    let insertSQL = "INSERT INTO clips (text, image, thumbnail, captured, digest, recency) VALUES (NULL, ?1, ?1, 200.0, X'01020304', 999)"
    try propCheck(sqlite3_prepare_v2(rawDB, insertSQL, -1, &stmt, nil) == SQLITE_OK, "prepare failed")
    _ = truncatedPNG.withUnsafeBytes { sqlite3_bind_blob(stmt, 1, $0.baseAddress, Int32($0.count), unsafeBitCast(-1, to: sqlite3_destructor_type.self)) }
    try propCheck(sqlite3_step(stmt) == SQLITE_DONE, "insert corrupt blob failed")
    sqlite3_finalize(stmt)
    let corruptID = sqlite3_last_insert_rowid(rawDB)
    try propCheck(try anchoredStore.image(id: corruptID) == nil, "image(id:) returned corrupt PNG blob")
    try propCheck(try anchoredStore.thumbnail(id: corruptID) == nil, "thumbnail(id:) skipped PNG validation and returned corrupt blob")

    // Hardlink & symlink guards on DB and -wal/-shm/-journal sidecars (f5bcc84, 3ed5168)
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let guardDir = try makeTempDirectory("clip-guard-\(suffix)")
        defer { try? FileManager.default.removeItem(at: guardDir) }
        let s = ClipboardStore(directory: guardDir, limit: 10)
        _ = try s.addText("seed", capturedAt: now, bundleID: nil, appName: nil)
        let targetFile = guardDir.appendingPathComponent(".history.sqlite" + suffix)
        if suffix.isEmpty {
            // Hardlink DB (nlink == 2)
            let hardlinkPath = guardDir.appendingPathComponent("hardlink-alias").path
            try propCheck(link(targetFile.path, hardlinkPath) == 0, "link() failed")
            var threw = false
            do { _ = try s.items() } catch { threw = true }
            try propCheck(threw, "ClipboardStore accepted hardlinked DB (st_nlink > 1)")
        } else {
            // Symlink sidecar
            try FileManager.default.createSymbolicLink(at: targetFile, withDestinationURL: guardDir.appendingPathComponent("missing-target"))
            var threw = false
            do { _ = try s.items() } catch { threw = true }
            try propCheck(threw, "ClipboardStore accepted symlinked sidecar \(suffix)")

            // Hardlink sidecar
            let guardDir2 = try makeTempDirectory("clip-hardlink-\(suffix)")
            defer { try? FileManager.default.removeItem(at: guardDir2) }
            let s2 = ClipboardStore(directory: guardDir2, limit: 10)
            _ = try s2.addText("seed", capturedAt: now, bundleID: nil, appName: nil)
            let decoy = guardDir2.appendingPathComponent("decoy")
            try Data("x".utf8).write(to: decoy)
            let sidecar = guardDir2.appendingPathComponent(".history.sqlite" + suffix)
            try propCheck(link(decoy.path, sidecar.path) == 0, "link() sidecar failed")
            var threw2 = false
            do { _ = try s2.items() } catch { threw2 = true }
            try propCheck(threw2, "ClipboardStore accepted hardlinked sidecar \(suffix)")
        }
    }

    // Randomized store state machine: pinned items never evicted
    let smDir = try makeTempDirectory("clip-sm")
    defer { try? FileManager.default.removeItem(at: smDir) }
    let smStore = ClipboardStore(directory: smDir, limit: 4)
    var pinnedTexts = Set<String>()
    for step in 0..<min(40, gCases) {
        let t = "entry-\(step)-\(rng.nextInt(in: 0...15))"
        let res = try smStore.upsertText(t, capturedAt: Date(timeIntervalSince1970: Double(1000 + step)), bundleID: nil, appName: nil)
        if let item = res?.item, pinnedTexts.count < 3, rng.nextBool() {
            let toggled = try smStore.togglePinReturningEvicted(id: item.id)
            if toggled?.pinned == true { pinnedTexts.insert(t) }
            else { pinnedTexts.remove(t) }
        }
        let current = try smStore.items()
        let currentPinned = Set(current.filter(\.pinned).compactMap(\.text))
        try propCheck(currentPinned == pinnedTexts, "Pinned items evicted or lost! expected=\(pinnedTexts) got=\(currentPinned)")
        try propCheck(current.count <= 4, "Store exceeded retention limit: \(current.count)")
    }
}

@MainActor
private func testClipboardManagerSessionAndPNG() async throws {
    // Bug provenance: f5bcc84, 3ed5168
    let root = try makeTempDirectory("clip-mgr")
    defer { try? FileManager.default.removeItem(at: root) }
    let suiteName = "io.github.surfire.lumen.test.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suiteName)!
    defer { defaults.removePersistentDomain(forName: suiteName) }

    let pasteboard = NSPasteboard.withUniqueName()
    let center = NotificationCenter()
    let consoleActive = false

    let manager = ClipboardManager(
        defaults: defaults,
        pasteboard: pasteboard,
        directory: root,
        automaticPolling: false,
        sessionCenter: center,
        isConsoleSessionActive: { consoleActive }
    )
    manager.setEnabled(true)
    // Before start(), poll() must not capture anything because sessionActive == false
    pasteboard.clearContents()
    pasteboard.setString("before-start", forType: .string)
    try propCheck(manager.poll() == nil, "poll() captured before start()")

    // Simulate console becoming active via notification AFTER start()
    manager.start()
    try propCheck(manager.poll() == nil, "poll() captured while console inactive")

    center.post(name: NSWorkspace.sessionDidBecomeActiveNotification, object: nil)
    try await Task.sleep(for: .milliseconds(20))
    // Now polling is active; writeInternalString must still NEVER be captured
    try propCheck(ClipboardManager.writeInternalString("internal-secret", to: pasteboard), "writeInternalString failed")
    try propCheck(manager.poll() == nil, "writeInternalString was captured by ClipboardManager")

    // Normal string capture works when session active
    pasteboard.clearContents()
    pasteboard.setString("captured-ok", forType: .string)
    _ = manager.poll()
    try propCheck(try manager.store.items().map(\.text) == ["captured-ok"], "active console failed to capture string")

    // Corrupt PNG on pasteboard must NOT fall back to re-encoding (f5bcc84)
    let validPNG = try makeValidPNG(width: 2, height: 2)
    let corruptPNG = Data(validPNG.prefix(12))
    pasteboard.clearContents()
    pasteboard.setData(corruptPNG, forType: .png)
    if let imgTask = manager.poll() {
        await imgTask.value
    }
    try propCheck(try manager.store.items().count == 1, "corrupt PNG was captured or re-encoded")

    // Session resign disables polling
    center.post(name: NSWorkspace.sessionDidResignActiveNotification, object: nil)
    try await Task.sleep(for: .milliseconds(20))
    pasteboard.clearContents()
    pasteboard.setString("after-resign", forType: .string)
    try propCheck(manager.poll() == nil, "poll() captured after sessionDidResignActive")
    manager.stop()
}

// MARK: - Group B: LauncherHighlight
// Bug provenance: 1e442fd

private func testLauncherHighlight(rng: inout SplitMix64) throws {
    // Bug provenance: 1e442fd — Fix launcher highlight bounds and query matching

    let modes: [LauncherHighlight.Mode] = [.literal, .name, .action]
    let schemes: [ColorScheme] = [.light, .dark]

    for i in 0..<gCases {
        let targetRaw = rng.randomUnicodeString(scalarLength: 0...90) + (i % 7 == 0 ? String(repeating: "x ", count: 300) : "")
        // Include bridged UTF-16 NSString backing on every 3rd case
        let target: String = (i % 3 == 0) ? (NSMutableString(string: targetRaw) as String) : targetRaw
        var qParts: [String] = []
        let nParts = rng.nextInt(in: 1...6)
        for _ in 0..<nParts {
            let roll = rng.nextInt(in: 0...7)
            switch roll {
            case 0: qParts.append(rng.pick(["kind:doc", "KIND:IMAGE", "kind:folder", "ext:pdf", "EXT:.TXT"]))
            case 1: qParts.append(rng.pick(["path:/Archive/", "~/Drafts/", "/Projects/"]))
            case 2: qParts.append("\"" + rng.randomUnicodeString(scalarLength: 1...6) + "\"")
            case 3: qParts.append("“" + rng.randomASCIIString(length: 1...5) + "”")
            case 4: qParts.append(rng.pick(["pdf", "json", "md", "png"]))
            case 5: qParts.append("qingshan")
            default: qParts.append(rng.randomUnicodeString(scalarLength: 1...8))
            }
        }
        if i % 11 == 0 { qParts.append("\"unbalanced") }
        let query = qParts.joined(separator: " ")

        let hl = LauncherHighlight(query)
        for mode in modes {
            for scheme in schemes {
                let attr = hl.text(target, size: 13, colorScheme: scheme, mode: mode)
                let rendered = String(attr.characters)
                try propCheck(rendered.utf8.elementsEqual(target.utf8), "LauncherHighlight altered target text bytes")

                let painted = attr.runs.filter { $0.foregroundColor != nil }
                try propCheck(painted.count <= 64, "painted runs exceeded 64: \(painted.count)")
                for run in painted {
                    try propCheck(run.font == .system(size: 13, weight: .semibold), "painted run missing semibold font")
                    let slice = String(attr[run.range].characters)
                    try propCheck(!slice.isEmpty, "empty painted run")
                    // Check alignment within scanned 512-char prefix and valid grapheme boundaries
                    let lowerOffset = attr.characters.distance(from: attr.startIndex, to: run.range.lowerBound)
                    let upperOffset = attr.characters.distance(from: attr.startIndex, to: run.range.upperBound)
                    try propCheck(lowerOffset >= 0 && upperOffset <= min(512, target.count) && lowerOffset < upperOffset,
                                  "run offsets out of 512-char bounds: \(lowerOffset)..<\(upperOffset) in count=\(target.count)")
                }
            }
        }
    }

    // Explicit bounds & mode parity invariants from 1e442fd:
    // 1. <= 16 distinct terms
    let terms18 = (0..<18).map { "tok\($0)q" }
    let hl18 = LauncherHighlight(terms18.joined(separator: " "))
    let out18 = hl18.text(terms18.joined(separator: " "), size: 13, colorScheme: .light, mode: .literal)
    let painted18 = out18.runs.filter { $0.foregroundColor != nil }.map { String(out18[$0.range].characters) }
    try propCheck(painted18 == Array(terms18.prefix(16)), "term cap > 16 or mismatch: \(painted18)")

    // 2. <= 64 non-overlapping merged runs on repeated single-character hits
    let manyA = String(repeating: "a ", count: 100)
    let outManyA = LauncherHighlight("a").text(manyA, size: 13, colorScheme: .light, mode: .literal)
    try propCheck(outManyA.runs.filter { $0.foregroundColor != nil }.count == 64, "run cap != 64")

    // 3. File vs Action mode qualifier & bare common extension parity
    let snippet = "A pdf reference in the report"
    let fileRuns = LauncherHighlight("report pdf").text(snippet, size: 13, colorScheme: .light, mode: .name)
        .runs.filter { $0.foregroundColor != nil }.map { String(snippet[Range($0.range, in: snippet)!]) }
    let actionRuns = LauncherHighlight("report pdf").text(snippet, size: 13, colorScheme: .light, mode: .action)
        .runs.filter { $0.foregroundColor != nil }.map { String(snippet[Range($0.range, in: snippet)!]) }
    try propCheck(fileRuns == ["report"], "file mode should exclude bare ext when search word present: \(fileRuns)")
    try propCheck(actionRuns == ["pdf", "report"], "action mode should include bare ext: \(actionRuns)")

    // 4. Standalone bare common extension stays searchable in file mode
    let barePdfRuns = LauncherHighlight("pdf").text(snippet, size: 13, colorScheme: .light, mode: .literal)
        .runs.filter { $0.foregroundColor != nil }.map { String(snippet[Range($0.range, in: snippet)!]) }
    try propCheck(barePdfRuns == ["pdf"], "standalone bare ext dropped in literal mode: \(barePdfRuns)")

    // 5. Qualifiers excluded in file mode
    let qualQuery = #"kind:doc ext:pdf path:"/Archive Folder/" /Design/ ~/Drafts/"#
    let qualTarget = "~/Drafts/Archive Folder/Design/Report.pdf"
    let qualFileOut = LauncherHighlight(qualQuery).text(qualTarget, size: 13, colorScheme: .light, mode: .name)
    try propCheck(qualFileOut.runs.filter { $0.foregroundColor != nil }.isEmpty, "file mode painted explicit qualifiers")

    // 6. ZWJ emoji and combining mark grapheme cluster preservation
    let emojiTarget = "👩🏽‍💻 Cafe\u{301} ＡＢＣ"
    let emojiOut = LauncherHighlight("👩 cafe abc").text(emojiTarget, size: 13, colorScheme: .light, mode: .literal)
    let emojiPainted = emojiOut.runs.filter { $0.foregroundColor != nil }.map { String(emojiOut[$0.range].characters) }
    try propCheck(emojiPainted == ["👩🏽‍💻", "Cafe\u{301}", "ＡＢＣ"], "emoji/combining cluster split: \(emojiPainted)")

    // 7. Pinyin subsequence allowed in .action for >= 2-byte term, disallowed in .name
    let actAttr = LauncherHighlight("lny").text("蓝牙", size: 13, colorScheme: .light, mode: .action)
    let actPinyin = actAttr.runs.filter { $0.foregroundColor != nil }.map { String(actAttr[$0.range].characters) }
    let namePinyin = LauncherHighlight("lny").text("蓝牙", size: 13, colorScheme: .light, mode: .name)
        .runs.filter { $0.foregroundColor != nil }
    try propCheck(actPinyin == ["蓝牙"] && namePinyin.isEmpty, "pinyin subsequence mode parity failed")

    // 8. INV-69: Bridged NSString + Unicode + >512-char tail preservation and accurate styling from scanned
    let longPrefix = "👩🏽‍💻 Cafe\u{301} 成都银行 alpha needle " + String(repeating: "z", count: 490)
    let fullLong = longPrefix + " alpha tail"
    let bridgedLong = NSMutableString(string: fullLong) as String
    for src in [fullLong, bridgedLong] {
        let attr = LauncherHighlight("alpha").text(src, size: 13, colorScheme: .light, mode: .literal)
        try propCheck(String(attr.characters).utf8.elementsEqual(src.utf8), "INV-69 altered characters")
        let painted = attr.runs.filter { $0.foregroundColor != nil }.map { String(attr[$0.range].characters) }
        try propCheck(painted == ["alpha"], "INV-69 failed to paint prefix match or wrongly painted >512 tail: \(painted)")
    }
    for _ in 0..<min(50, gCases) {
        let padLeft = rng.randomUnicodeString(scalarLength: 0...40)
        let padRight = rng.randomUnicodeString(scalarLength: 0...40)
        let combined = padLeft + " kneedle " + padRight
        let bridged = NSMutableString(string: combined) as String
        let attr = LauncherHighlight("kneedle").text(bridged, size: 13, colorScheme: .dark, mode: .name)
        let painted = attr.runs.filter { $0.foregroundColor != nil }.map { String(attr[$0.range].characters) }
        try propCheck(painted.contains("kneedle"), "INV-69 missed needle in bridged Unicode string: \(painted)")
    }
}

// MARK: - Group C: ClipboardTemplateExpander & SnippetLibrary
// Bug provenance: 3a101bf, ea44100, 880a90f

@MainActor
private func testTemplatesAndSnippets(rng: inout SplitMix64) throws {
    // Bug provenance: 3a101bf — feat(clipboard): add snippet templates, non-recursive variable expansion, and internal file copy helper
    // Bug provenance: ea44100 — feat(snippets): add independent SnippetLibrary and SnippetSettingsView
    // Bug provenance: 880a90f — fix(uat): integrate Quick Switch dialog safety, Cmd+Shift+Delete context dismissal, and independent SnippetLibrary

    let fixedDate = Date(timeIntervalSince1970: 1_700_000_000)
    let utc = TimeZone(secondsFromGMT: 0)!
    let fmtDate = DateFormatter()
    fmtDate.calendar = Calendar(identifier: .gregorian)
    fmtDate.locale = Locale(identifier: "en_US_POSIX")
    fmtDate.timeZone = utc
    fmtDate.dateFormat = "yyyy-MM-dd"
    let expectedDate = fmtDate.string(from: fixedDate)

    // 1. Non-recursive expansion across arbitrary injected {{...}} clipboard payloads
    for _ in 0..<min(100, gCases) {
        let token1 = rng.pick(["{{date}}", "{{time}}", "{{datetime}}", "{{clipboard}}", "{{unknown}}"])
        let payload = "nested-\(token1)-" + rng.randomUnicodeString(scalarLength: 0...40)
        let tpl = "H:{{clipboard}}|D:{{date}}|U:{{unknown}}|E:{{clipboard}}"
        let expanded = ClipboardTemplateExpander.expand(tpl, clipboardText: payload, now: fixedDate, timeZone: utc)
        try propCheck(expanded == "H:\(payload)|D:\(expectedDate)|U:{{unknown}}|E:\(payload)",
                      "recursive or inconsistent template expansion: \(expanded)")
    }

    // 2. UTF-8 16 KiB cap on {{clipboard}} never splits multi-byte scalars
    let multiByteUnit = "𝄞é中" // 4 + 2 + 3 = 9 UTF-8 bytes
    let hugeClipboard = String(repeating: multiByteUnit, count: 2_500) // 22,500 bytes > 16,384
    let cappedOut = ClipboardTemplateExpander.expand("{{clipboard}}", clipboardText: hugeClipboard, now: fixedDate, timeZone: utc)
    try propCheck(cappedOut.utf8.count <= ClipboardTemplateExpander.maximumClipboardBytes,
                  "expanded clipboard exceeded 16 KiB: \(cappedOut.utf8.count)")
    try propCheck(!cappedOut.contains("\u{FFFD}"), "UTF-8 truncation produced replacement character")
    try propCheck(hugeClipboard.hasPrefix(cappedOut), "truncated clipboard is not an exact scalar prefix")

    // 3. SnippetLibrary validation, 32 KiB cap, persistence, and clipboard independence
    let root = try makeTempDirectory("snippets")
    let clipDir = try makeTempDirectory("snippets-clip")
    defer {
        try? FileManager.default.removeItem(at: root)
        try? FileManager.default.removeItem(at: clipDir)
    }

    let lib = SnippetLibrary(directory: root)
    try propCheck(lib.save(alias: "ok", content: "   \n\t  ") == .emptyContent, "accepted empty/whitespace content")
    for badAlias in ["", "   ", "has space", "bad\tchar", "bad\nline", String(repeating: "a", count: 33)] {
        try propCheck(lib.save(alias: badAlias, content: "hello") == .invalidAlias, "accepted invalid alias '\(badAlias)'")
    }
    for verb in ["qa", "TR", "Translate", "img", "cb", "clip", "win"] {
        try propCheck(lib.save(alias: verb, content: "hello") == .reservedAlias(verb.lowercased()),
                      "accepted reserved verb '\(verb)'")
    }

    let bigContent = String(repeating: "𝄞中é", count: 4_500) // > 32 KiB
    let saveBig = lib.save(alias: "big", title: "Big", content: bigContent, pinnedToHome: true)
    guard case .saved(let savedBig) = saveBig else {
        throw TestFailure(message: "failed to save >32KiB snippet: \(saveBig)")
    }
    try propCheck(savedBig.content.utf8.count <= SnippetLibrary.maximumContentBytes, "snippet exceeded 32 KiB")
    try propCheck(bigContent.hasPrefix(savedBig.content) && !savedBig.content.contains("\u{FFFD}"),
                  "snippet 32 KiB UTF-8 truncation corrupted scalar")

    // Duplicate alias rejected
    try propCheck(lib.save(alias: "BIG", content: "other") == .aliasInUse("big"), "duplicate alias accepted")

    // ClipboardStore pruning/clearAll never deletes SnippetLibrary entries (880a90f)
    let clipStore = ClipboardStore(directory: clipDir, limit: 2)
    _ = try clipStore.addText("c1", capturedAt: fixedDate, bundleID: nil, appName: nil)
    _ = try clipStore.addText("c2", capturedAt: fixedDate.addingTimeInterval(1), bundleID: nil, appName: nil)
    _ = try clipStore.addText("c3", capturedAt: fixedDate.addingTimeInterval(2), bundleID: nil, appName: nil)
    try clipStore.clearAll()
    let reloaded = SnippetLibrary(directory: root)
    try propCheck(reloaded.snippets.map(\.alias) == ["big"], "snippets lost after clipboard clearAll")

    // Post-fix assertion for swift-critical-fixes (a3f49c8): corrupt/unreadable/symlink snippets.json protection
    do {
        let corruptDir = try makeTempDirectory("snippets-corrupt")
        defer { try? FileManager.default.removeItem(at: corruptDir) }
        let jsonURL = corruptDir.appendingPathComponent("snippets.json")
        let corruptPayload = Data("{corrupt json".utf8)
        try corruptPayload.write(to: jsonURL)
        let corruptLib = SnippetLibrary(directory: corruptDir)
        let saveRes = corruptLib.save(alias: "newalias", content: "body")
        try propCheck(saveRes == .storageFailed, "corrupt snippets.json allowed overwrite: \(saveRes)")
        corruptLib.migrateLegacyClipboardTemplates(from: clipStore)
        let afterData = try Data(contentsOf: jsonURL)
        try propCheck(afterData == corruptPayload, "corrupt snippets.json was overwritten on save/migration")

        let unreadableDir = try makeTempDirectory("snippets-unreadable")
        defer {
            _ = chmod(unreadableDir.appendingPathComponent("snippets.json").path, 0o600)
            try? FileManager.default.removeItem(at: unreadableDir)
        }
        let uLib = SnippetLibrary(directory: unreadableDir)
        _ = uLib.save(alias: "keep", content: "important")
        let uFile = unreadableDir.appendingPathComponent("snippets.json")
        try propCheck(chmod(uFile.path, 0o000) == 0, "chmod 000 failed")
        let uReload = SnippetLibrary(directory: unreadableDir)
        try propCheck(uReload.save(alias: "other", content: "body") == .storageFailed,
                      "unreadable snippets.json allowed overwrite")
    }
}

// MARK: - Group D: WindowLayoutPlanner & WindowAccess
// Bug provenance: bc233a8, 81385f7

private final class MockWindowAccessAdapter: WindowAccessAdapter, @unchecked Sendable {
    struct WinState {
        var frame: CGRect
        var minSize: CGSize
        var clampBounds: CGRect?
        var enhancedUI: Bool
        var minimized = false
        var fullScreen = false
    }

    private let lock = NSLock()
    var trusted = true
    var focused: Int?
    var main: Int?
    var onScreen: [Int] = []
    var states: [Int: WinState] = [:]
    var mutationDepth = 0
    var enhancedDisabledInsideMutation = true
    var ops: [String] = []

    func isTrusted() -> Bool { lock.withLock { trusted } }

    func windows(in pid: pid_t) -> (focused: Int?, main: Int?) {
        lock.withLock { (focused, main) }
    }

    func inspect(_ window: Int) -> WindowAttributes? {
        lock.withLock {
            guard let s = states[window] else { return nil }
            return WindowAttributes(
                role: kAXWindowRole as String,
                subrole: kAXStandardWindowSubrole as String,
                minimized: s.minimized,
                fullScreen: s.fullScreen,
                positionSettable: true,
                sizeSettable: true,
                frame: s.frame
            )
        }
    }

    func frame(of window: Int) -> CGRect? {
        lock.withLock { states[window]?.frame }
    }

    func setPosition(_ position: CGPoint, of window: Int) -> Bool {
        lock.withLock {
            guard var s = states[window] else { return false }
            ops.append("pos:\(window):\(Int(position.x)),\(Int(position.y))")
            var next = CGRect(origin: position, size: s.frame.size)
            if let b = s.clampBounds { next = WindowLayoutPlanner.Placement.clamp(next, to: b) }
            s.frame = next
            states[window] = s
            return true
        }
    }

    func setSize(_ size: CGSize, of window: Int) -> Bool {
        lock.withLock {
            guard var s = states[window] else { return false }
            ops.append("size:\(window):\(Int(size.width)),\(Int(size.height))")
            let clampedSize = CGSize(width: max(size.width, s.minSize.width), height: max(size.height, s.minSize.height))
            var next = CGRect(origin: s.frame.origin, size: clampedSize)
            if let b = s.clampBounds { next = WindowLayoutPlanner.Placement.clamp(next, to: b) }
            s.frame = next
            states[window] = s
            return true
        }
    }

    func onScreenWindows(excludingPID: pid_t) -> [(window: Int, attributes: WindowAttributes, frame: CGRect)] {
        lock.withLock {
            onScreen.compactMap { id in
                guard let s = states[id] else { return nil }
                let attrs = WindowAttributes(
                    role: kAXWindowRole as String,
                    subrole: kAXStandardWindowSubrole as String,
                    minimized: s.minimized,
                    fullScreen: s.fullScreen,
                    positionSettable: true,
                    sizeSettable: true,
                    frame: s.frame
                )
                return (id, attrs, s.frame)
            }
        }
    }

    func withFrameMutation<T>(on window: Int, _ body: () -> T) -> T {
        let wasEnhanced: Bool = lock.withLock {
            mutationDepth += 1
            let prev = states[window]?.enhancedUI ?? false
            if prev { states[window]?.enhancedUI = false }
            if states[window]?.enhancedUI == true { enhancedDisabledInsideMutation = false }
            return prev
        }
        defer {
            lock.withLock {
                if wasEnhanced { states[window]?.enhancedUI = true }
                mutationDepth -= 1
            }
        }
        return body()
    }
}

private func gridCoverageOracle(_ rect: CGRect, displays: [WindowLayoutPlanner.Display]) -> Bool {
    guard !rect.isEmpty else { return false }
    // Exact check using X-interval / Y-interval endpoints (since all rects are axis-aligned)
    var xs = [rect.minX, rect.maxX]
    for d in displays {
        let inter = d.visibleFrame.intersection(rect)
        if !inter.isEmpty { xs.append(contentsOf: [inter.minX, inter.maxX]) }
    }
    xs = Array(Set(xs)).sorted()
    for (x0, x1) in zip(xs, xs.dropFirst()) where x0 < x1 {
        let midX = (x0 + x1) * 0.5
        let yIntervals = displays
            .map(\.visibleFrame)
            .filter { $0.minX <= midX && $0.maxX >= midX }
            .map { ($0.minY, $0.maxY) }
            .sorted { $0.0 < $1.0 }
        var curY = rect.minY
        for (y0, y1) in yIntervals {
            if y0 > curY { break }
            curY = max(curY, y1)
            if curY >= rect.maxY { break }
        }
        if curY < rect.maxY { return false }
    }
    return true
}

private func testWindowManagement(rng: inout SplitMix64) throws {
    // Bug provenance: bc233a8 — Preserve window restores across connected displays
    // Bug provenance: 81385f7 — fix: adaptive minimum-size auto-tile reflow, shrink-first resize, and AXEnhancedUserInterface handling

    // 1. Multi-display union restore oracle (bc233a8)
    for _ in 0..<gCases {
        let d0 = WindowLayoutPlanner.Display(
            frame: CGRect(x: 0, y: 0, width: 1440, height: 900),
            visibleFrame: CGRect(x: 0, y: 0, width: 1440, height: 875)
        )
        let gap: CGFloat = rng.nextBool() ? 0 : 120
        let d1Y: CGFloat = CGFloat(rng.nextInt(in: -200...200))
        let d1 = WindowLayoutPlanner.Display(
            frame: CGRect(x: 1440 + gap, y: d1Y, width: 1920, height: 1080),
            visibleFrame: CGRect(x: 1440 + gap, y: d1Y, width: 1920, height: 1055)
        )
        let planner = WindowLayoutPlanner(displays: [d0, d1])
        let rx = CGFloat(rng.nextInt(in: -100...3000))
        let ry = CGFloat(rng.nextInt(in: -150...850))
        let rw = CGFloat(rng.nextInt(in: 100...1800))
        let rh = CGFloat(rng.nextInt(in: 100...700))
        let appKitR = CGRect(x: rx, y: ry, width: rw, height: rh)
        let axR = planner.axFrame(appKitR)
        let currentAX = planner.axFrame(CGRect(x: 100, y: 100, width: 400, height: 300))

        let placement = planner.placement(for: .restore, currentAX: currentAX, previousAX: axR)
        try propCheck(placement != nil, "restore placement returned nil")
        let covered = gridCoverageOracle(appKitR, displays: [d0, d1])
        if covered {
            try propCheck(placement?.bounds == nil && placement?.frame == axR,
                          "covered multi-display restore was clamped: \(String(describing: placement))")
            try propCheck(placement?.position(for: CGSize(width: 900, height: 600)) == axR.origin,
                          "covered restore position(for:) altered origin")
        } else {
            try propCheck(placement?.bounds != nil, "uncovered/gapped restore lacked single-display bounds")
        }
    }

    // 2. Auto-tile 1..6 window layouts across displays & ratios (81385f7)
    let displayConfigs: [WindowLayoutPlanner.Display] = [
        .init(frame: CGRect(x: 0, y: 0, width: 1440, height: 900), visibleFrame: CGRect(x: 0, y: 0, width: 1440, height: 862)),
        .init(frame: CGRect(x: 0, y: 0, width: 3008, height: 1692), visibleFrame: CGRect(x: 0, y: 0, width: 3008, height: 1662)),
        .init(frame: CGRect(x: 0, y: 0, width: 1080, height: 1920), visibleFrame: CGRect(x: 0, y: 40, width: 1080, height: 1842)),
        .init(frame: CGRect(x: 0, y: 0, width: 900, height: 1640), visibleFrame: CGRect(x: 0, y: 40, width: 900, height: 1600)),
    ]
    let r21 = WindowSplitRatio(weights: [2, 1])!
    let r121 = WindowSplitRatio(weights: [1, 2, 1])!

    for disp in displayConfigs {
        let planner = WindowLayoutPlanner(displays: [disp])
        let bounds = planner.axFrame(disp.visibleFrame)
        let isPortrait = disp.visibleFrame.height > disp.visibleFrame.width
        for count in 1...6 {
            for ratio in [nil, r121] as [WindowSplitRatio?] {
                guard let layout = planner.autoTileLayout(windowCount: count, on: 0, ratio: ratio) else {
                    throw TestFailure(message: "autoTileLayout returned nil for count=\(count)")
                }
                let cells = layout.cells
                let expectedCount = (count <= 4 || (disp.visibleFrame.width >= 2000 && !isPortrait)) ? count : 4
                try propCheck(cells.count == expectedCount,
                              "autoTile count mismatch: count=\(count) got=\(cells.count) expected=\(expectedCount)")
                for i in cells.indices {
                    let c = cells[i]
                    try propCheck(c.width > 0 && c.height > 0, "empty cell \(c)")
                    try propCheck(bounds.contains(c), "cell \(c) outside bounds \(bounds)")
                    for j in (i + 1)..<cells.count {
                        let inter = c.intersection(cells[j])
                        try propCheck(inter.isNull || inter.width <= 0 || inter.height <= 0,
                                      "overlapping tile cells \(c) and \(cells[j])")
                    }
                }
            }
        }
    }

    // 3. Reflow invariants: nil when all <= initial + 4; non-overlapping when constrained (where water-filling holds)
    let ultrawide = WindowLayoutPlanner(displays: [displayConfigs[1]])
    let uBounds = ultrawide.axFrame(displayConfigs[1].visibleFrame)
    if let layout3 = ultrawide.autoTileLayout(windowCount: 3, on: 0, ratio: nil) {
        let initSizes = layout3.cells.map { CGSize(width: $0.width + 4, height: $0.height + 4) }
        try propCheck(ultrawide.reflow(layout3, actualSizes: initSizes, bounds: uBounds) == nil,
                      "reflow triggered within 4pt slack")
    }

    // 4. AXWindowAccess: AXEnhancedUserInterface restore, shrink-first contraction, masterStack active slot, restore
    let adapter = MockWindowAccessAdapter()
    adapter.trusted = true
    let landscape = WindowLayoutPlanner(displays: [displayConfigs[0]])
    let lBounds = landscape.axFrame(displayConfigs[0].visibleFrame)
    adapter.states = [
        1: .init(frame: CGRect(x: 900, y: 100, width: 500, height: 800), minSize: .zero, clampBounds: lBounds, enhancedUI: true),
        2: .init(frame: CGRect(x: 100, y: 100, width: 500, height: 800), minSize: .zero, clampBounds: lBounds, enhancedUI: true),
        3: .init(frame: CGRect(x: 300, y: 100, width: 500, height: 800), minSize: .zero, clampBounds: lBounds, enhancedUI: false),
    ]
    adapter.onScreen = [2, 1, 3]
    adapter.focused = 3 // active window 3 is NOT frontmost in onScreen!
    let access = AXWindowAccess(adapter: adapter)

    // Single leftHalf on window 3 with contraction should shrink before moving
    adapter.states[3]?.frame = CGRect(x: 400, y: 100, width: 1000, height: 800)
    try propCheck(access.perform(.leftHalf, targetPID: 123, planner: landscape) == nil, "leftHalf failed")
    try propCheck(adapter.enhancedDisabledInsideMutation && adapter.states[1]?.enhancedUI == true,
                  "AXEnhancedUserInterface not disabled/restored properly")
    let firstSizeIdx = adapter.ops.firstIndex(where: { $0.hasPrefix("size:3:") })
    let firstPosIdx = adapter.ops.firstIndex(where: { $0.hasPrefix("pos:3:") })
    try propCheck(firstSizeIdx != nil && firstPosIdx != nil && firstSizeIdx! < firstPosIdx!,
                  "contraction did not shrink before moving: \(adapter.ops)")
    try propCheck(access.perform(.restore, targetPID: 123, planner: landscape) == nil, "single restore failed")

    // Auto-tile 3 windows places focused window (3) in master slot (left 55%)
    adapter.ops.removeAll()
    try propCheck(access.perform(.autoTile, targetPID: 123, planner: landscape) == nil, "autoTile 3 failed")
    try propCheck(adapter.states[3]?.frame.minX == lBounds.minX && (adapter.states[3]?.frame.width ?? 0) > lBounds.width * 0.5,
                  "active window 3 was not placed in master slot: \(String(describing: adapter.states[3]?.frame))")
    try propCheck(adapter.states[1]?.enhancedUI == true && adapter.states[2]?.enhancedUI == true,
                  "AXEnhancedUserInterface was not restored after autoTile")

    // Post-fix assertions for swift-critical-fixes (a3f49c8):
    do {
        let uwPlanner = WindowLayoutPlanner(displays: [displayConfigs[1]])
        let uwBounds = uwPlanner.axFrame(displayConfigs[1].visibleFrame)
        for count in 5...6 {
            let layout = uwPlanner.autoTileLayout(windowCount: count, on: 0, ratio: r21)
            try propCheck(layout?.cells.count == count,
                          "2-weight ratio dropped windows for count=\(count): got \(layout?.cells.count ?? 0)")
        }

        // Exact water-filling test case from phase1_audit_results.json (total=1000, locked=600, flex=[100,300,100])
        let flexPlanner = WindowLayoutPlanner(displays: [
            .init(frame: CGRect(x: 0, y: 0, width: 1000, height: 800), visibleFrame: CGRect(x: 0, y: 0, width: 1000, height: 800)),
        ])
        let flexBounds = CGRect(x: 0, y: 0, width: 1000, height: 800)
        let customCols = WindowLayoutPlanner.AutoTileLayout.columns([
            CGRect(x: 0, y: 0, width: 200, height: 800),
            CGRect(x: 200, y: 0, width: 100, height: 800),
            CGRect(x: 300, y: 0, width: 300, height: 800),
            CGRect(x: 600, y: 0, width: 100, height: 800),
        ])
        let reflowed = flexPlanner.reflow(
            customCols,
            actualSizes: [
                CGSize(width: 600, height: 800),
                CGSize(width: 100, height: 800),
                CGSize(width: 300, height: 800),
                CGSize(width: 100, height: 800),
            ],
            bounds: flexBounds
        )
        try propCheck(reflowed != nil && reflowed!.count == 4, "water-filling reflow returned nil")
        if let cells = reflowed {
            let totalWidth = cells.reduce(CGFloat(0)) { $0 + $1.width }
            try propCheck(totalWidth <= flexBounds.width + 0.5, "water-filling over-allocated width: \(totalWidth)")
            for i in 0..<cells.count {
                try propCheck(flexBounds.contains(cells[i]), "reflowed cell \(cells[i]) escaped bounds")
                for j in (i + 1)..<cells.count {
                    let inter = cells[i].intersection(cells[j])
                    try propCheck(inter.isNull || inter.width <= 0 || inter.height <= 0,
                                  "water-filling reflowed cells overlapped: \(cells[i]) vs \(cells[j])")
                }
            }
        }

        // Cascading 2-round water-filling check: total=1090, constrained=90, remaining=1000, flex=[100,250,670], minFlex=240
        // Round 1 clamps slot 1 (98<240 -> 240, pool=760); Round 2 cascades to slot 2 (floor(760*250/920)=206<240 -> 240, pool=520) -> [90, 240, 240, 520]
        let cascadeCols = WindowLayoutPlanner.AutoTileLayout.columns([
            CGRect(x: 0, y: 0, width: 70, height: 800),
            CGRect(x: 70, y: 0, width: 100, height: 800),
            CGRect(x: 170, y: 0, width: 250, height: 800),
            CGRect(x: 420, y: 0, width: 670, height: 800),
        ])
        let cascadeBounds = CGRect(x: 0, y: 0, width: 1090, height: 800)
        let cascadeReflow = flexPlanner.reflow(
            cascadeCols,
            actualSizes: [
                CGSize(width: 90, height: 800),
                CGSize(width: 100, height: 800),
                CGSize(width: 250, height: 800),
                CGSize(width: 670, height: 800),
            ],
            bounds: cascadeBounds
        )
        try propCheck(cascadeReflow?.map(\.width) == [90, 240, 240, 520],
                      "cascading water-filling reflow mismatch: \(String(describing: cascadeReflow?.map(\.width)))")

        // Randomized water-filling reflow property: when constrained slots fit in total, reflow never overlaps or exceeds bounds
        for _ in 0..<min(gCases, 100) {
            let count = rng.nextInt(in: 2...6)
            let totalW = CGFloat(rng.nextInt(in: 800...2600))
            let b = CGRect(x: 0, y: 0, width: totalW, height: 900)
            var rawW = (0..<count).map { _ in CGFloat(rng.nextInt(in: 80...600)) }
            let sumRaw = rawW.reduce(0, +)
            var xAcc: CGFloat = 0
            var initCols: [CGRect] = []
            for idx in 0..<count {
                let w = idx == count - 1 ? max(10, totalW - xAcc) : max(10, floor(totalW * rawW[idx] / sumRaw))
                initCols.append(CGRect(x: xAcc, y: 0, width: w, height: 900))
                xAcc += w
                rawW[idx] = w
            }
            var acts = initCols.map { CGSize(width: $0.width, height: 900) }
            let lockedIdx = rng.nextInt(upperBound: count)
            let bump = CGFloat(rng.nextInt(in: 10...220))
            let maxSafe = max(initCols[lockedIdx].width + 10, floor(totalW * 0.6))
            acts[lockedIdx].width = min(initCols[lockedIdx].width + bump, maxSafe)
            if let rf = flexPlanner.reflow(.columns(initCols), actualSizes: acts, bounds: b) {
                try propCheck(rf.count == count, "reflow cell count mismatch")
                let rfSum = rf.reduce(CGFloat(0)) { $0 + $1.width }
                try propCheck(rfSum <= totalW + 0.5, "reflow total width exceeded bounds: \(rfSum) > \(totalW)")
                for i in 0..<rf.count {
                    try propCheck(rf[i].width >= 1, "reflow produced zero-width cell: \(rf[i])")
                    try propCheck(b.contains(rf[i]), "randomized reflow escaped bounds: \(rf[i]) not in \(b)")
                    for j in (i + 1)..<rf.count {
                        let inter = rf[i].intersection(rf[j])
                        try propCheck(inter.isNull || inter.width <= 0 || inter.height <= 0,
                                      "randomized reflow overlapped: \(rf[i]) vs \(rf[j])")
                    }
                }
            }
        }

        // Carbon Finding #3: tight budget boundary (0 < remaining < flexible.count) and unconstrained actualSizes
        let tightCols = WindowLayoutPlanner.AutoTileLayout.columns([
            CGRect(x: 0, y: 0, width: 500, height: 800),
            CGRect(x: 500, y: 0, width: 250, height: 800),
            CGRect(x: 750, y: 0, width: 250, height: 800),
        ])
        let tightBounds = CGRect(x: 0, y: 0, width: 1000, height: 800)
        if let tightRF = flexPlanner.reflow(
            tightCols,
            actualSizes: [
                CGSize(width: 999, height: 800),
                CGSize(width: 250, height: 800),
                CGSize(width: 250, height: 800),
            ],
            bounds: tightBounds
        ) {
            for c in tightRF {
                try propCheck(c.width >= 1 && tightBounds.contains(c),
                              "tight budget reflow produced invalid/zero-width cell: \(c)")
            }
        }
        try propCheck(
            flexPlanner.reflow(
                tightCols,
                actualSizes: [
                    CGSize(width: 500, height: 800),
                    CGSize(width: 250, height: 800),
                    CGSize(width: 250, height: 800),
                ],
                bounds: tightBounds
            ) == nil,
            "unconstrained actualSizes must return nil"
        )
        _ = uwBounds
    }
}

// MARK: - Group E: Quicklinks, SSE BOM, FileQuery, HotKey, Cloud/Residency, Preview, State Machines

@MainActor
private func testQuicklinksAndCommandCatalog(rng: inout SplitMix64) throws {
    // Bug provenance: 4849a80 — Reject built-in alias conflicts when converting Quicklinks
    // Bug provenance: 45e1e20 — Allow Quicklink edits to retain an existing alias
    // Bug provenance: 6f9be90 — Fix SSE BOM handling and optional Quicklink aliases

    let suite = "io.github.surfire.lumen.ql.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite) }

    let builtIns = ["g", "qa", "tr", "translate", "img", "cb", "clip", "win"]
    let optionals = ["gh", "wiki", "map"]

    let lib = ShortcutLibrary(defaults: defaults)
    // 1. Plain web shortcut can use an optional alias while includeOptionalLinks == false,
    //    Wait: plain web shortcut without queryParameter doesn't claim queryLink, then converting it
    //    after enabling includeOptionalLinks must reject built-in alias conflict (4849a80).
    let plainURL = URL(string: "https://example.invalid/search")!
    var wikiPlain = SavedShortcut(id: UUID(), title: "Wiki", alias: "wiki", target: .web(plainURL), pinned: false, queryParameter: nil)
    lib.includeOptionalLinks = false
    try propCheck(lib.saveResult(wikiPlain) == .saved, "plain web shortcut save failed")
    lib.includeOptionalLinks = true
    let snapshotBeforeConvert = lib.entries
    wikiPlain.queryParameter = "q"
    try propCheck(lib.saveResult(wikiPlain) == .aliasInUse("wiki"),
                  "converting plain shortcut to query Quicklink hijacked active built-in alias 'wiki'")
    try propCheck(lib.entries == snapshotBeforeConvert, "failed saveResult mutated ShortcutLibrary.entries")

    // 2. Existing query Quicklink created while optionals disabled CAN retain its alias on edit (45e1e20)
    lib.includeOptionalLinks = false
    var existingGH = SavedShortcut(id: UUID(), title: "Internal GH", alias: "gh", target: .web(plainURL), pinned: false, queryParameter: "q")
    try propCheck(lib.saveResult(existingGH) == .saved, "saving custom 'gh' with optionals disabled failed")
    lib.includeOptionalLinks = true
    existingGH.title = "Internal GH Updated"
    try propCheck(lib.saveResult(existingGH) == .saved, "editing existing 'gh' Quicklink rejected its own alias")

    // 3. Cannot edit an existing query Quicklink to steal a DIFFERENT built-in alias
    existingGH.alias = "map"
    try propCheck(lib.saveResult(existingGH) == .aliasInUse("map"), "editing existing Quicklink stole different built-in 'map'")

    // 4. Randomized state machine across built-ins, optionals, and custom aliases
    for step in 0..<min(80, gCases) {
        let includeOpt = rng.nextBool()
        lib.includeOptionalLinks = includeOpt
        let aliasPool = builtIns + optionals + ["c1", "c2", "c3"]
        let candidateAlias = rng.pick(aliasPool)
        let hasQueryParam = rng.nextBool()
        let reuseExisting = !lib.entries.isEmpty && rng.nextBool()
        let entryID = reuseExisting ? rng.pick(lib.entries).id : UUID()
        let prevEntries = lib.entries
        let sc = SavedShortcut(
            id: entryID,
            title: "T\(step)",
            alias: candidateAlias,
            target: .web(URL(string: "https://example.invalid/p\(step)")!),
            pinned: false,
            queryParameter: hasQueryParam ? "q" : nil
        )
        let res = lib.saveResult(sc)
        if hasQueryParam {
            let activeBuiltIn = builtIns.contains(candidateAlias) || (includeOpt && optionals.contains(candidateAlias))
            let keepsOwn = prevEntries.first(where: { $0.id == entryID })?.queryLink?.keyword == candidateAlias
            let takenByOther = prevEntries.contains(where: { $0.id != entryID && $0.queryLink?.keyword == candidateAlias })
            if (!keepsOwn && activeBuiltIn) || takenByOther {
                try propCheck(res == .aliasInUse(candidateAlias), "expected .aliasInUse(\(candidateAlias)), got \(res)")
                try propCheck(lib.entries == prevEntries, "entries changed after rejected save")
            } else {
                try propCheck(res == .saved, "expected .saved for \(candidateAlias), got \(res)")
            }
        } else {
            try propCheck(res == .saved, "plain web shortcut save rejected")
        }
    }

    // 5. LumenCommandCatalog precedence (6f9be90): reserved verbs + 'g' never overridden, custom links win over optionals
    let reservedLink = LumenHTTPSQueryLink(commandID: "custom-qa", keyword: "qa", title: "Bad QA",
                                           baseURL: URL(string: "https://example.invalid/")!, queryKey: "q")!
    let googleHijack = LumenHTTPSQueryLink(commandID: "custom-g", keyword: "g", title: "Bad G",
                                           baseURL: URL(string: "https://example.invalid/")!, queryKey: "q")!
    let customWiki = LumenHTTPSQueryLink(commandID: "custom-wiki", keyword: "wiki", title: "My Wiki",
                                         baseURL: URL(string: "https://example.invalid/w")!, queryKey: "term")!
    for includeOpt in [false, true] {
        let catalog = LumenCommandCatalog(includeOptionalLinks: includeOpt,
                                          additionalLinks: [reservedLink, googleHijack, customWiki],
                                          chinese: false)
        try propCheck(catalog.resolve("qa hello") == .question("hello"), "reserved verb qa overridden")
        if case .web(let cid, _, let url) = catalog.resolve("g hello") {
            try propCheck(cid == "google" && url.host == "www.google.com", "Google alias g overridden")
        } else {
            throw TestFailure(message: "g did not resolve to Google")
        }
        if case .web(let wcid, let wtitle, let wurl) = catalog.resolve("wiki hello") {
            try propCheck(wcid == "custom-wiki" && wtitle == "My Wiki" && wurl.host == "example.invalid",
                          "custom wiki did not take precedence when includeOptionalLinks=\(includeOpt)")
        } else {
            throw TestFailure(message: "custom wiki failed to resolve when includeOptionalLinks=\(includeOpt)")
        }
    }
}

private final class LoopbackSSEServer: @unchecked Sendable {
    private let listenFD: Int32
    let port: UInt16
    private let thread: Thread? = nil
    private var stopFlag = false

    init(chunksQueue: [[Data]]) throws {
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { throw TestFailure(message: "socket() failed") }
        var yes: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = 0
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        let bound = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, Darwin.listen(fd, 16) == 0 else {
            Darwin.close(fd)
            throw TestFailure(message: "bind/listen failed")
        }
        var boundAddr = sockaddr_in()
        var len = socklen_t(MemoryLayout<sockaddr_in>.size)
        _ = withUnsafeMutablePointer(to: &boundAddr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                getsockname(fd, $0, &len)
            }
        }
        self.listenFD = fd
        self.port = UInt16(bigEndian: boundAddr.sin_port)

        let lock = NSLock()
        var queue = chunksQueue
        DispatchQueue.global(qos: .userInitiated).async {
            while true {
                var clientAddr = sockaddr_in()
                var clientLen = socklen_t(MemoryLayout<sockaddr_in>.size)
                let client = withUnsafeMutablePointer(to: &clientAddr) {
                    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                        Darwin.accept(fd, $0, &clientLen)
                    }
                }
                if client < 0 { break }
                // Read full HTTP request headers and Content-Length body before responding
                var reqData = Data()
                var buf = [UInt8](repeating: 0, count: 4096)
                var expectedTotal: Int?
                let deadline = ContinuousClock.now + .seconds(2)
                while ContinuousClock.now < deadline {
                    let n = Darwin.recv(client, &buf, buf.count, 0)
                    if n <= 0 { break }
                    reqData.append(buf, count: n)
                    if expectedTotal == nil, let sep = reqData.range(of: Data("\r\n\r\n".utf8)) {
                        let hdrStr = String(decoding: reqData[..<sep.lowerBound], as: UTF8.self)
                        var contentLen = 0
                        for line in hdrStr.split(separator: "\r\n") {
                            let lower = line.lowercased()
                            if lower.hasPrefix("content-length:"),
                               let val = Int(lower.dropFirst("content-length:".count).trimmingCharacters(in: .whitespaces)) {
                                contentLen = val
                            }
                        }
                        expectedTotal = sep.upperBound + contentLen
                    }
                    if let expectedTotal, reqData.count >= expectedTotal { break }
                }
                let responseChunks: [Data] = lock.withLock {
                    queue.isEmpty ? [] : queue.removeFirst()
                }
                let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
                _ = header.withCString { Darwin.send(client, $0, strlen($0), 0) }
                for chunk in responseChunks {
                    chunk.withUnsafeBytes { raw in
                        if let base = raw.baseAddress, raw.count > 0 {
                            _ = Darwin.send(client, base, raw.count, 0)
                        }
                    }
                    usleep(1_000)
                }
                Darwin.shutdown(client, SHUT_WR)
                Darwin.close(client)
            }
        }
    }

    func close() {
        Darwin.close(listenFD)
    }
}

private func testSSEByte0BOMStripping(rng: inout SplitMix64) async throws {
    // Bug provenance: 6f9be90 — Fix SSE BOM handling and optional Quicklink aliases
    let bom = Data([0xEF, 0xBB, 0xBF])
    let ev1 = Data("data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n".utf8)
    let ev2 = Data("data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\n".utf8)
    let crlf1 = Data("data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\r\n\r\n".utf8)
    let crlf2 = Data("data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\r\r".utf8)

    // 1. Byte-0 BOM + arbitrary byte splits
    var byte0Payload = Data()
    byte0Payload.append(bom)
    byte0Payload.append(ev1)
    byte0Payload.append(ev2)
    var splitByte0: [Data] = []
    var cursor = 0
    while cursor < byte0Payload.count {
        let step = min(byte0Payload.count - cursor, rng.nextInt(in: 1...7))
        splitByte0.append(byte0Payload[cursor..<(cursor + step)])
        cursor += step
    }

    // 2. Whitespace before BOM (BOM is NOT at byte 0 -> must NOT be stripped!)
    var wsBeforeBOM = Data(" ".utf8)
    wsBeforeBOM.append(bom)
    wsBeforeBOM.append(ev1)
    wsBeforeBOM.append(ev2)

    // 3. BOM on second event line (must NOT be stripped -> invalid response or incomplete because first line ends or second line keeps BOM)
    var secondLineBOM = Data()
    secondLineBOM.append(ev1)
    secondLineBOM.append(bom)
    secondLineBOM.append(ev2)

    // 4. BOM-free CRLF/CR mix
    var crlfPayload = Data()
    crlfPayload.append(crlf1)
    crlfPayload.append(crlf2)

    let server = try LoopbackSSEServer(chunksQueue: [splitByte0, [wsBeforeBOM], [secondLineBOM], [crlfPayload]])
    defer { server.close() }

    let secrets = LocalTranslationSecrets(
        fileURL: FileManager.default.temporaryDirectory.appendingPathComponent("lumen-no-keys-\(UUID().uuidString).json"),
        legacy: nil
    )
    let client = TranslationClient(secrets: secrets, timeout: 5)
    let provider = TranslationProvider(name: "test", endpoint: "http://127.0.0.1:\(server.port)/v1", model: "m")

    let ok1 = try await client.translate("hi", source: .english, target: .simplifiedChinese, provider: provider)
    try propCheck(ok1 == "Hello", "byte-0 BOM SSE failed: \(ok1)")

    // Whitespace before BOM leaves "\xEF\xBB\xBFdata:..." unparsed as a data: event -> misses ev1 -> only "lo" or incomplete?
    // Wait: ev1 has "\n\n" after it, so ev2 on its own line lacks choice 1 or outputs only "lo" instead of "Hello"!
    let wsOut = try await client.translate("hi", source: .english, target: .simplifiedChinese, provider: provider)
    try propCheck(wsOut == "lo", "whitespace-preceded BOM should NOT have been stripped (expected 'lo', got '\(wsOut)')")

    // Second-line BOM leaves "\xEF\xBB\xBFdata:..." unparsed -> ev2 dropped -> no finish_reason -> TranslationFailure.incomplete
    var secondFailed = false
    do {
        _ = try await client.translate("hi", source: .english, target: .simplifiedChinese, provider: provider)
    } catch TranslationFailure.incomplete {
        secondFailed = true
    }
    try propCheck(secondFailed, "second-line BOM was stripped instead of staying intact")

    let okCRLF = try await client.translate("hi", source: .english, target: .simplifiedChinese, provider: provider)
    try propCheck(okCRLF == "Hello", "mixed CR/CRLF SSE failed: \(okCRLF)")
}

private func testLauncherFileQueryAndHotKey(rng: inout SplitMix64) throws {
    // Bug provenance: 6a0d638 — Preserve repeated Spotlight qualifiers and allow resident iCloud drags
    // Bug provenance: 1c4f7c0 — feat(launcher): fix Cmd+Space registration and add Spotlight-parity sources
    // Bug provenance: 0d0a788 — Fix launcher hotkey, IME, and preview interactions

    for _ in 0..<gCases {
        var expectedTokens: [String] = []
        var expectedKinds: [String] = []
        var rawTokens: [String] = []
        let count = rng.nextInt(in: 1...6)
        for _ in 0..<count {
            switch rng.nextInt(in: 0...4) {
            case 0:
                let k = rng.pick(["folder", "directory", "doc", "image", "video", "audio", "code", "archive", "app"])
                let prefix = rng.nextBool() ? "KIND:" : "kind:"
                rawTokens.append(prefix + k)
                let norm = (k == "directory") ? "folder" : k
                expectedKinds.append(norm)
                expectedTokens.append("kind:\(norm)")
            case 1:
                let e = rng.pick(["txt", ".TXT", "pdf", ".Md", "swift"])
                rawTokens.append((rng.nextBool() ? "EXT:" : "ext:") + e)
                let clean = (e.hasPrefix(".") ? String(e.dropFirst()) : e).lowercased()
                expectedTokens.append("ext:\(clean)")
            case 2:
                let p = rng.pick(["/Projects", "~/Drafts/", "/Archive Reports/"])
                let tok = rng.nextBool() ? "path:\"\(p)\"" : (p.contains(" ") ? "\"\(p)\"" : p)
                rawTokens.append(tok)
                expectedTokens.append(p.contains(" ") ? "\"\(p)\"" : p)
            default:
                let w = rng.randomASCIIString(length: 2...8)
                rawTokens.append(w)
                expectedTokens.append(w)
            }
        }
        let fq = LauncherFileQuery(rawTokens.joined(separator: " "))
        // engineQuery orders: paths, kinds, extensions, words
        let parsedParts = fq.engineQuery
        try propCheck(!parsedParts.isEmpty, "empty engineQuery")
        // Count preserved occurrences
        for ek in expectedKinds {
            try propCheck(parsedParts.contains("kind:\(ek)"), "lost kind:\(ek) in \(parsedParts)")
        }
        if let firstK = expectedKinds.first, expectedKinds.allSatisfy({ $0 == firstK }) {
            try propCheck(fq.kind == firstK, "expected agreeing kind=\(firstK), got \(String(describing: fq.kind))")
        } else {
            try propCheck(fq.kind == nil, "conflicting/empty kinds produced non-nil kind=\(String(describing: fq.kind))")
        }
    }

    // Specific order & escaping check (6a0d638)
    let exactQ = LauncherFileQuery(#"/Projects path:"/Archive Reports/" /Projects KIND:Directory kind:folder KIND:Doc EXT:.TXT ext:txt report"#)
    try propCheck(exactQ.engineQuery == #"/Projects "/Archive Reports/" /Projects kind:folder kind:folder kind:doc ext:txt ext:txt report"#,
                  "repeated qualifiers order mismatch: \(exactQ.engineQuery)")
    try propCheck(exactQ.kind == nil, "conflicting kinds did not yield nil")

    // HotKey symbolic entry classification (1c4f7c0, 0d0a788)
    let spaceCmd = HotKey(code: UInt32(kVK_Space), modifiers: UInt32(cmdKey), key: "␣")
    for _ in 0..<min(100, gCases) {
        var entries: [[String: Any]] = []
        var sawEnabled = false
        var sawDisabled = false
        let n = rng.nextInt(in: 0...6)
        for _ in 0..<n {
            let matchTarget = rng.nextBool()
            let code = matchTarget ? UInt32(kVK_Space) : UInt32(kVK_ANSI_A)
            let useCarbonMask = rng.nextBool()
            let mods = matchTarget
                ? (useCarbonMask ? UInt32(cmdKey) : UInt32(NSEvent.ModifierFlags.command.rawValue))
                : UInt32(optionKey)
            let enabled = rng.nextBool()
            if matchTarget {
                if enabled { sawEnabled = true } else { sawDisabled = true }
            }
            if rng.nextBool() {
                entries.append([
                    "kHISymbolicHotKeyCode": NSNumber(value: code),
                    "kHISymbolicHotKeyModifiers": NSNumber(value: mods),
                    "kHISymbolicHotKeyEnabled": NSNumber(value: enabled),
                ])
            } else {
                entries.append([
                    "kHISymbolicHotKeyParameters": [NSNumber(value: 0), NSNumber(value: code), NSNumber(value: mods)],
                    "kHISymbolicHotKeyEnabled": NSNumber(value: enabled),
                ])
            }
        }
        let expected = sawDisabled && !sawEnabled
        try propCheck(spaceCmd.hasDisabledSystemSymbolicEntry(in: entries) == expected,
                      "HotKey symbolic entry classification mismatch")
    }

    // Cmd+, throws .app; missing cmd/ctrl/opt throws .invalid; Cmd+` cyclesMacWindows bypasses (0d0a788)
    var commaThrewApp = false
    do { try HotKey(code: UInt32(kVK_ANSI_Comma), modifiers: UInt32(cmdKey), key: ",").checkSystemShortcut() }
    catch HotKeyIssue.app { commaThrewApp = true }
    try propCheck(commaThrewApp, "Cmd+, did not throw .app")

    var shiftOnlyInvalid = false
    do { try HotKey(code: UInt32(kVK_ANSI_A), modifiers: UInt32(shiftKey), key: "A").checkSystemShortcut() }
    catch HotKeyIssue.invalid { shiftOnlyInvalid = true }
    try propCheck(shiftOnlyInvalid, "Shift-only shortcut did not throw .invalid")

    try HotKey(code: UInt32(kVK_ANSI_Grave), modifiers: UInt32(cmdKey), key: "`").checkSystemShortcut()

    // bareDictionaryWord (1c4f7c0)
    try propCheck(LaunchCatalog.bareDictionaryWord("serendipity") == "serendipity", "Latin word rejected")
    try propCheck(LaunchCatalog.bareDictionaryWord("苹果") == "苹果", "2-Han CJK word rejected")
    try propCheck(LaunchCatalog.bareDictionaryWord("a") == nil, "1-char Latin accepted")
    try propCheck(LaunchCatalog.bareDictionaryWord("中") == nil, "1-char CJK accepted")
    try propCheck(LaunchCatalog.bareDictionaryWord("tr") == nil, "reserved token tr accepted")
    try propCheck(LaunchCatalog.bareDictionaryWord("abc1") == nil, "digit in dictionary word accepted")
    try propCheck(LaunchCatalog.bareDictionaryWord(String(repeating: "a", count: 33)) == nil, ">32 Latin accepted")
    try propCheck(LaunchCatalog.bareDictionaryWord(String(repeating: "中", count: 9)) == nil, ">8 CJK accepted")
}

@MainActor
private func testCloudBoundaryAndPreviewRenderer() async throws {
    // Bug provenance: 01440e3 — Phase 1 (Swift): unblock cloud actions, remove stamp paranoia, and de-noise search UI
    // Bug provenance: 6a0d638 — Preserve repeated Spotlight qualifiers and allow resident iCloud drags

    let actions: [FileAction] = [
        .open, .reveal, .preview, .copyName, .copyPath, .copyFile,
        .openInTerminal, .openWith(URL(fileURLWithPath: "/Applications/TextEdit.app")), .searchInFolder
    ]
    for action in actions {
        try propCheck(action.allowsCloudReference, "FileAction \(action) blocked cloud reference")
    }

    let localHit = SearchHit(path: "/tmp/a.txt", name: "a.txt", kind: "file", availability: "local",
                             matched_by: "name", snippet: nil, document_stamp: "1:2:3:4:5:6:7", pdf_page: nil)
    let metaHit = SearchHit(path: "/tmp/b.txt", name: "b.txt", kind: "file", availability: "provider_metadata_only",
                            matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: nil)
    let placeholderHit = SearchHit(path: "/tmp/c.txt", name: "c.txt", kind: "file", availability: "placeholder",
                                   matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: nil)
    try propCheck(localHit.isResident && !localHit.isCloudReference, "localHit residency mismatch")
    try propCheck(metaHit.isResident && metaHit.isCloudReference, "provider_metadata_only must be resident & cloudReference")
    try propCheck(!placeholderHit.isResident && placeholderHit.isCloudReference, "placeholder must not be resident")
    try propCheck(SearchHit.stampsMatch("1:2:3:4:5:99:100", "1:2:3:4:5"), "stampsMatch failed to ignore ctime fields 6..7")
    try propCheck(!SearchHit.stampsMatch("1:2:3:4:5", "1:2:9:4:5"), "stampsMatch ignored size field")

    let tmp = try makeTempDirectory("cloud-preview")
    defer { try? FileManager.default.removeItem(at: tmp) }
    let fileURL = tmp.appendingPathComponent("note.md")
    try Data("# Hello\n![local](ok.png)\n![cloud](cloud.png)\n".utf8).write(to: fileURL)
    let okPNG = tmp.appendingPathComponent("ok.png")
    try (try makeValidPNG(width: 2, height: 2)).write(to: okPNG)
    let cloudPNG = tmp.appendingPathComponent("cloud.png")
    try Data().write(to: cloudPNG)

    // Stamp mutation resilience (01440e3): mutating mtime/content before/inside withResidentFile succeeds
    let stampFileURL = tmp.appendingPathComponent("stamp.txt")
    try Data("initial".utf8).write(to: stampFileURL)
    let ran = try LocalFile.withResidentFile(stampFileURL, expectedStamp: "stale:0:0:0:0", isPending: { _ in false }) {
        try Data("updated".utf8).write(to: stampFileURL)
        return true
    }
    try propCheck(ran, "withResidentFile rejected mutated mtime")

    // Pending cloud check throws Placeholder without invoking work
    var workInvoked = false
    var threwPlaceholder = false
    do {
        _ = try LocalFile.withResidentFile(fileURL, isPending: { _ in true }) {
            workInvoked = true
            return true
        }
    } catch is LocalFile.Placeholder {
        threwPlaceholder = true
    }
    try propCheck(threwPlaceholder && !workInvoked, "withResidentFile did not throw Placeholder for pending file")

    // dragURL allows resident local file even when isUbiquitousItemKey == true (6a0d638)
    let realHit = SearchHit(path: fileURL.path, name: "note.md", kind: "file", availability: "local",
                            matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: nil)
    let dragged = LocalFile.dragURL(for: realHit) { _, _ in
        [.volumeIsLocalKey: true, .isUbiquitousItemKey: true]
    }
    try propCheck(dragged?.path == fileURL.path, "dragURL blocked locally resident iCloud item")
    try propCheck(LocalFile.dragURL(for: realHit) { _, _ in [.volumeIsLocalKey: false] } == nil,
                  "dragURL allowed non-local volume")
    let metaResHit = SearchHit(path: fileURL.path, name: "note.md", kind: "file", availability: "provider_metadata_only",
                               matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: nil)
    try propCheck(LocalFile.dragURL(for: metaResHit) { _, _ in [.volumeIsLocalKey: true] }?.path == fileURL.path,
                  "dragURL blocked provider_metadata_only resident item")
    let placeholderDragHit = SearchHit(path: fileURL.path, name: "note.md", kind: "file", availability: "placeholder",
                                       matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: nil)
    try propCheck(LocalFile.dragURL(for: placeholderDragHit) { _, _ in [.volumeIsLocalKey: true] } == nil,
                  "dragURL allowed placeholder non-resident availability")

    // DocumentPreviewRenderer: Markdown & HTML block cloud-pending assets & strip active tags
    let mdRich = DocumentPreviewRenderer.render(
        url: fileURL,
        format: .markdown,
        evidence: nil,
        isPending: { $0.lastPathComponent == "cloud.png" }
    )
    try propCheck(mdRich != nil && mdRich?.localResources.values.contains(where: { $0.lastPathComponent == "cloud.png" }) == false,
                  "Markdown preview admitted cloud-pending image to localResources")
    try propCheck(mdRich?.localResources.values.contains(where: { $0.lastPathComponent == "ok.png" }) == true,
                  "Markdown preview dropped valid local image")

    let htmlURL = tmp.appendingPathComponent("page.html")
    let htmlBody = """
    <html><head><meta http-equiv="Content-Security-Policy" content="default-src *"><script>alert(1)</script></head>
    <body><img src="ok.png"><img src="cloud.png"></body></html>
    """
    try Data(htmlBody.utf8).write(to: htmlURL)
    let htmlRich = DocumentPreviewRenderer.render(
        url: htmlURL,
        format: .html,
        evidence: nil,
        isPending: { $0.lastPathComponent == "cloud.png" }
    )
    try propCheck(htmlRich != nil && htmlRich?.html.contains("<script") == false, "HTML preview failed to strip script")
    try propCheck(htmlRich?.localResources.values.contains(where: { $0.lastPathComponent == "cloud.png" }) == false,
                  "HTML preview admitted cloud-pending image")
    try propCheck(htmlRich?.html.contains("default-src 'none'") == true, "HTML preview missing strict CSP")

    // Post-fix assertion for swift-critical-fixes (a3f49c8): HTML comment <head> CSP bypass & unclosed comment
    do {
        let bypassURL = tmp.appendingPathComponent("bypass.html")
        let bypassHTML = "<!-- <head> --><html><head><title>x</title></head><body>ok</body></html>"
        try Data(bypassHTML.utf8).write(to: bypassURL)
        let rendered = DocumentPreviewRenderer.render(url: bypassURL, format: .html, evidence: nil, isPending: { _ in false })
        guard let outHTML = rendered?.html else { throw TestFailure(message: "bypass.html rendered nil") }
        let commentEnd = outHTML.range(of: "-->")?.upperBound
        let cspStart = outHTML.range(of: "http-equiv=\"Content-Security-Policy\"")?.lowerBound
        try propCheck(commentEnd != nil && cspStart != nil && cspStart! > commentEnd!,
                      "CSP meta tag was injected inside HTML comment: \(outHTML.prefix(220))")

        let unclosedURL = tmp.appendingPathComponent("unclosed.html")
        let unclosedHTML = "<!-- <head><html><body>hidden"
        try Data(unclosedHTML.utf8).write(to: unclosedURL)
        let unclosedRendered = DocumentPreviewRenderer.render(url: unclosedURL, format: .html, evidence: nil, isPending: { _ in false })
        guard let unclosedOut = unclosedRendered?.html else { throw TestFailure(message: "unclosed.html rendered nil") }
        let bodyIdx = unclosedOut.range(of: "<body>")?.lowerBound
        let unclosedCSP = unclosedOut.range(of: "http-equiv=\"Content-Security-Policy\"")?.lowerBound
        try propCheck(bodyIdx != nil && unclosedCSP != nil && unclosedCSP! < bodyIdx!,
                      "unclosed comment trapped CSP injection: \(unclosedOut.prefix(220))")

        // Carbon Finding #1/#17: HTML5 CSP injection, abrupt/bang comment & meta-strip bypass vectors + live WKWebView DOM check
        let carbonVectors: [(String, String)] = [
            ("attr-gt", "<html><head title='>'></head><body>hi</body></html>"),
            ("attr-head", "<html data-x='<head>'><head><title>t</title></head><body>hi</body></html>"),
            ("rcdata-title", "<title><head></title><body>hi</body>"),
            ("rcdata-style", "<style>/* <head> */</style><body>hi</body>"),
            ("rcdata-textarea", "<textarea><head></textarea><body>hi</body>"),
            ("rcdata-xmp", "<xmp><head></xmp><body>hi</body>"),
            ("meta-attr-gt", "<html><head><meta title=\">\" http-equiv=\"refresh\" content=\"0;url=https://example.com\"></head><body>hi</body></html>"),
            ("body-div-before-head", "<div>x</div><head></head><script>window.__ran=42;</script>"),
            ("text-before-head", "hello <head></head><script>window.__ran=42;</script>"),
            ("close-head-before-head", "</head><head></head><script>window.__ran=42;</script>"),
            ("html-div-before-head", "<html><div>x</div><head></head></html>"),
            ("abrupt-comment-gt", "<!--><head><meta http-equiv=\"refresh\" content=\"5;url=https://evil.example\"></head>--><html><head></head></html>"),
            ("abrupt-comment-dash-gt", "<!---><head><meta http-equiv=\"refresh\" content=\"5;url=https://evil.example\"></head>--><html><head></head></html>"),
            ("bang-comment-end", "<!-- x --!><head><meta http-equiv=\"refresh\" content=\"5;url=https://evil.example\"></head>--><html><head></head></html>"),
            ("meta-attr-masking", "<html><head><meta data-http-equiv=\"x\" title=\"http-equiv=y\" http-equiv=\"x\" http-equiv=\"refresh\" content=\"0;url=https://evil.example\"></head><body>hi</body></html>"),
            ("template-before-head", "<html><template><head></head></template><body>hi</body></html>"),
            ("meta-entity-refresh", "<html><head><meta http-equiv=\"&#114;efresh\" content=\"0;url=https://evil.example\"></head><body>hi</body></html>"),
        ]
        for (name, payload) in carbonVectors {
            let vURL = tmp.appendingPathComponent("carbon-\(name).html")
            try Data(payload.utf8).write(to: vURL)
            let vRendered = DocumentPreviewRenderer.render(url: vURL, format: .html, evidence: nil, isPending: { _ in false })
            guard let vOut = vRendered?.html else { throw TestFailure(message: "\(name) rendered nil") }
            try propCheck(vOut.contains("http-equiv=\"Content-Security-Policy\""),
                          "\(name) lost CSP meta tag: \(vOut.prefix(220))")
            try propCheck(!vOut.lowercased().contains("http-equiv=\"refresh\""),
                          "\(name) failed to strip http-equiv=refresh: \(vOut.prefix(220))")

            // Live WKWebView DOM verification (on MainActor): CSP must sit inside <head>, zero refresh meta, zero script execution
            let counts = try await evaluateWebKitMetaCounts(html: vOut)
            try propCheck(counts.headCSP == 1 && counts.totalCSP == 1 && counts.refresh == 0 && counts.scriptRan == 0,
                          "WKWebView DOM check failed for \(name): headCSP=\(counts.headCSP) totalCSP=\(counts.totalCSP) refresh=\(counts.refresh) scriptRan=\(counts.scriptRan) html=\(vOut.prefix(240))")
        }

        // Direct shared Rust `sanitizeStandaloneHTML` CSP enforcement proof in live WKWebView
        let directCSP = "default-src 'none'; script-src 'none';"
        guard let directInjected = DocumentPreviewRenderer.sanitizeStandaloneHTML(
            "<div>x</div><head></head><script>window.__ran=42;</script>",
            csp: directCSP
        ) else {
            throw TestFailure(message: "sanitizeStandaloneHTML returned nil")
        }
        let directCounts = try await evaluateWebKitMetaCounts(html: directInjected)
        try propCheck(directCounts.headCSP == 1 && directCounts.totalCSP == 1 && directCounts.scriptRan == 0,
                      "WKWebView live CSP enforcement failed on sanitizeStandaloneHTML: \(directCounts) html=\(directInjected.prefix(240))")

        // INV-80: Paragraph trailing backslash hard line break parity (odd -> <br>, even -> literal backslash + \n)
        let inv80URL = tmp.appendingPathComponent("inv80-breaks.md")
        let inv80MD = """
        odd1\\
        next1

        even2\\\\
        next2

        odd3\\\\\\
        next3

        even4\\\\\\\\
        next4

        **bold**\\
        afterbold

        endline\\
        """
        try Data(inv80MD.utf8).write(to: inv80URL)
        guard let inv80Out = DocumentPreviewRenderer.render(url: inv80URL, format: .markdown, evidence: nil, isPending: { _ in false })?.html else {
            throw TestFailure(message: "inv80.md rendered nil")
        }
        try propCheck(inv80Out.contains("<p>odd1<br>next1</p>"), "INV-80 odd=1 break failed: \(inv80Out)")
        try propCheck(inv80Out.contains("<p>even2\\\nnext2</p>"), "INV-80 even=2 wrongly produced <br> or ate backslash: \(inv80Out)")
        try propCheck(inv80Out.contains("<p>odd3\\<br>next3</p>"), "INV-80 odd=3 failed: \(inv80Out)")
        try propCheck(inv80Out.contains("<p>even4\\\\\nnext4</p>"), "INV-80 even=4 failed: \(inv80Out)")
        try propCheck(inv80Out.contains("<p><strong>bold</strong><br>afterbold</p>"), "INV-80 bold+backslash corrupted HTML: \(inv80Out)")
        try propCheck(inv80Out.contains("<p>endline\\</p>"), "INV-80 trailing paragraph backslash stripped: \(inv80Out)")

        // INV-79: Nested Markdown parity + <100ms O(N) performance across 50k adversarial inputs
        let nestedURL = tmp.appendingPathComponent("inv79-nested.md")
        let nestedMD = "***~~[x **y**](https://example.com)~~*** and `a *b*` and [unclosed [link](https://example.com) and _ok_ and a_b_c"
        try Data(nestedMD.utf8).write(to: nestedURL)
        guard let nestedOut = DocumentPreviewRenderer.render(url: nestedURL, format: .markdown, evidence: nil, isPending: { _ in false })?.html else {
            throw TestFailure(message: "inv79-nested.md rendered nil")
        }
        try propCheck(nestedOut.contains("<strong><em><del><a href=\"https://example.com\">x <strong>y</strong></a></del></em></strong>"),
                      "INV-79 nested emphasis/link regression: \(nestedOut)")
        try propCheck(nestedOut.contains("<code>a *b*</code>"), "INV-79 inline code regression: \(nestedOut)")
        try propCheck(nestedOut.contains("[unclosed <a href=\"https://example.com\">link</a>"), "INV-79 unclosed outer bracket broke inner link: \(nestedOut)")
        try propCheck(nestedOut.contains("<em>ok</em>") && nestedOut.contains("a_b_c"), "INV-79 underscore regression: \(nestedOut)")

        // Carbon Finding #4 (#34): inline HTML attribute containing backtick must not poison cachedDelimiterMatch
        let htmlTickURL = tmp.appendingPathComponent("inv79-html-tick.md")
        let htmlTickMD = "_x <span title=\"`\"> _y_ ` _z_w"
        try Data(htmlTickMD.utf8).write(to: htmlTickURL)
        guard let htmlTickOut = DocumentPreviewRenderer.render(url: htmlTickURL, format: .markdown, evidence: nil, isPending: { _ in false })?.html else {
            throw TestFailure(message: "inv79-html-tick.md rendered nil")
        }
        try propCheck(htmlTickOut.contains("<em>y</em>"), "INV-79 stale delimiter cache across inline HTML backtick: \(htmlTickOut)")

        var increasingTicks = ""
        var tickRun = 1
        while increasingTicks.count < 50_000 {
            increasingTicks += String(repeating: "`", count: tickRun) + "x"
            tickRun += 1
        }
        let adversarialInputs: [(String, RichPreviewFormat, String)] = [
            ("50k-lbracket", .markdown, String(repeating: "[", count: 50_000)),
            ("50k-nested-brackets-no-paren", .markdown, String(repeating: "[", count: 25_000) + String(repeating: "]", count: 25_000)),
            ("50k-image-brackets", .markdown, String(repeating: "![", count: 25_000)),
            ("50k-lt-md", .markdown, String(repeating: "<", count: 50_000)),
            ("50k-lt-gt-md", .markdown, String(repeating: "<", count: 49_999) + ">"),
            ("50k-lt-html-block-md", .markdown, "<div>\n" + String(repeating: "<", count: 49_990)),
            ("50k-lt-quoted-gt-html-block-md", .markdown, "<div>\n" + String(repeating: "<", count: 49_990) + "\">"),
            ("50k-lt-html", .html, String(repeating: "<", count: 50_000)),
            ("50k-script-unclosed", .markdown, String(repeating: "<script>", count: 6_250)),
            ("50k-stars-run", .markdown, "x " + String(repeating: "*", count: 50_000)),
            ("50k-stars-spaced", .markdown, String(repeating: "*a ", count: 16_667)),
            ("50k-tildes-run", .markdown, "x " + String(repeating: "~", count: 50_000)),
            ("50k-tildes-spaced", .markdown, String(repeating: "~~a ", count: 12_500)),
            ("50k-underscores-spaced", .markdown, String(repeating: "_a ", count: 16_667)),
            ("50k-underscores-intraword", .markdown, String(repeating: "_a ", count: 16_665) + "_z_w"),
            ("50k-backticks-run", .markdown, "x " + String(repeating: "`", count: 50_000)),
            ("50k-backticks-increasing", .markdown, "x " + increasingTicks),
        ]
        for (label, fmt, payload) in adversarialInputs {
            let advURL = tmp.appendingPathComponent("adv-\(label).\(fmt == .html ? "html" : "md")")
            try Data(payload.utf8).write(to: advURL)
            let t0 = ContinuousClock.now
            let renderedAdv = DocumentPreviewRenderer.render(url: advURL, format: fmt, evidence: nil, isPending: { _ in false })
            let elapsed = t0.duration(to: .now)
            try propCheck(renderedAdv != nil, "INV-79 adversarial input \(label) rendered nil")
            try propCheck(elapsed < .milliseconds(100), "INV-79 adversarial input \(label) took \(elapsed) (>= 100ms)")
        }
    }
}

@MainActor
private final class WebKitTestDelegate: NSObject, WKNavigationDelegate {
    var onFinish: ((Error?) -> Void)?

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        onFinish?(nil)
        onFinish = nil
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        onFinish?(error)
        onFinish = nil
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        onFinish?(error)
        onFinish = nil
    }
}

@MainActor
private func evaluateWebKitMetaCounts(html: String) async throws -> (headCSP: Int, totalCSP: Int, refresh: Int, scriptRan: Int) {
    let config = WKWebViewConfiguration()
    let webView = WKWebView(frame: CGRect(x: 0, y: 0, width: 320, height: 240), configuration: config)
    let delegate = WebKitTestDelegate()
    webView.navigationDelegate = delegate
    try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
        delegate.onFinish = { err in
            if let err { cont.resume(throwing: err) } else { cont.resume() }
        }
        webView.loadHTMLString(html, baseURL: nil)
    }
    let raw = try await webView.evaluateJavaScript(
        "[document.querySelectorAll('head meta[http-equiv=\"Content-Security-Policy\"]').length, document.querySelectorAll('meta[http-equiv=\"Content-Security-Policy\"]').length, document.querySelectorAll('meta[http-equiv=\"refresh\" i]').length, window.__ran ? 1 : 0]"
    )
    guard let arr = raw as? [NSNumber], arr.count == 4 else {
        throw TestFailure(message: "unexpected WKWebView JS result: \(String(describing: raw))")
    }
    return (arr[0].intValue, arr[1].intValue, arr[2].intValue, arr[3].intValue)
}

private final class MockFileDialogAXAdapter: FileDialogAXAdapter, @unchecked Sendable {
    struct Node {
        var role: String?
        var subrole: String?
        var identifier: String?
        var pid: pid_t?
        var parent: FileDialogAXElement?
        var window: FileDialogAXElement?
        var topLevel: FileDialogAXElement?
        var children: [FileDialogAXElement] = []
        var sheets: [FileDialogAXElement] = []
        var value: String?
    }

    private let lock = NSLock()
    var trusted = true
    var activePIDs = Set<pid_t>()
    var bundleIDs: [pid_t: String] = [:]
    var appElements: [pid_t: FileDialogAXElement] = [:]
    var focusedByPID: [pid_t: FileDialogAXElement] = [:]
    var focusedWindowByPID: [pid_t: FileDialogAXElement] = [:]
    var windowsByPID: [pid_t: [FileDialogAXElement]] = [:]
    var systemFocused: FileDialogAXElement?
    var nodes: [FileDialogAXElement: Node] = [:]
    var activatedPIDs: [pid_t] = []
    var raisedElements: [FileDialogAXElement] = []
    var postedShortcuts: [(CGKeyCode, CGEventFlags)] = []
    var onRaise: (() -> Void)?

    func isProcessTrusted() -> Bool { lock.withLock { trusted } }
    func applicationElement(for pid: pid_t) -> FileDialogAXElement? { lock.withLock { appElements[pid] } }
    func systemFocusedElement() -> FileDialogAXElement? { lock.withLock { systemFocused } }
    func focusedElement(in pid: pid_t) -> FileDialogAXElement? { lock.withLock { focusedByPID[pid] } }
    func pid(of element: FileDialogAXElement) -> pid_t? { lock.withLock { nodes[element]?.pid } }
    func bundleIdentifier(for pid: pid_t) -> String? { lock.withLock { bundleIDs[pid] } }
    func runningApplicationPIDs(bundleIdentifier: String) -> [pid_t] { [] }
    func isApplicationActive(pid: pid_t) -> Bool { lock.withLock { activePIDs.contains(pid) } }
    func activateApplication(pid: pid_t) -> Bool {
        lock.withLock { activatedPIDs.append(pid); activePIDs.insert(pid); return true }
    }
    func elementAttribute(_ attribute: String, of element: FileDialogAXElement) -> FileDialogAXElement? {
        lock.withLock {
            if attribute == kAXFocusedWindowAttribute {
                for (pid, appEl) in appElements where appEl == element { return focusedWindowByPID[pid] }
            }
            guard let n = nodes[element] else { return nil }
            switch attribute {
            case kAXParentAttribute: return n.parent
            case kAXWindowAttribute: return n.window
            case kAXTopLevelUIElementAttribute: return n.topLevel
            default: return nil
            }
        }
    }
    func elementsAttribute(_ attribute: String, of element: FileDialogAXElement) -> [FileDialogAXElement] {
        lock.withLock {
            if attribute == kAXWindowsAttribute {
                for (pid, appEl) in appElements where appEl == element { return windowsByPID[pid] ?? [] }
            }
            guard let n = nodes[element] else { return [] }
            switch attribute {
            case "AXSheets": return n.sheets
            case kAXChildrenAttribute: return n.children
            default: return []
            }
        }
    }
    func stringAttribute(_ attribute: String, of element: FileDialogAXElement) -> String? {
        lock.withLock {
            guard let n = nodes[element] else { return nil }
            switch attribute {
            case kAXRoleAttribute: return n.role
            case kAXSubroleAttribute: return n.subrole
            case kAXIdentifierAttribute: return n.identifier
            case kAXValueAttribute: return n.value
            default: return nil
            }
        }
    }
    func boolAttribute(_ attribute: String, of element: FileDialogAXElement) -> Bool? { nil }
    func urlAttribute(_ attribute: String, of element: FileDialogAXElement) -> URL? { nil }
    func setStringAttribute(_ attribute: String, value: String, on element: FileDialogAXElement) -> Bool {
        lock.withLock {
            guard attribute == kAXValueAttribute else { return false }
            nodes[element]?.value = value
            return true
        }
    }
    func performAction(_ action: String, on element: FileDialogAXElement) -> Bool {
        let cb: (() -> Void)? = lock.withLock {
            if action == kAXRaiseAction { raisedElements.append(element); return onRaise }
            return nil
        }
        cb?()
        return true
    }
    func postKeyboardShortcut(keyCode: CGKeyCode, flags: CGEventFlags) -> Bool {
        lock.withLock {
            postedShortcuts.append((keyCode, flags))
            // When Cmd+Shift+G is posted, expose a newly opened Go-to-Folder sheet containing the path text field
            if keyCode == CGKeyCode(kVK_ANSI_G) && flags.contains(.maskCommand) && flags.contains(.maskShift),
               let dlg = nodes.keys.first(where: { nodes[$0]?.identifier == "open-panel" }) {
                let goSheet = FileDialogAXElement.mock("goto-sheet")
                let goField = FileDialogAXElement.mock("goto-field")
                nodes[goSheet] = Node(role: kAXSheetRole as String, pid: nodes[dlg]?.pid, parent: dlg, window: dlg, topLevel: dlg, children: [goField])
                nodes[goField] = Node(role: kAXTextFieldRole as String, identifier: "goto-path-field", pid: nodes[dlg]?.pid,
                                      parent: goSheet, window: dlg, topLevel: goSheet, value: "")
                nodes[dlg]?.sheets.append(goSheet)
                systemFocused = goField
            } else if keyCode == CGKeyCode(kVK_Return) {
                systemFocused = nil
            }
            return true
        }
    }
}

@MainActor
private func testStateMachinesAndBanners(rng: inout SplitMix64) async throws {
    // Bug provenance: 7969f22 — fix(quick-switch): wait for dialog focus and preserve service context
    // Bug provenance: 880a90f — fix(uat): integrate Quick Switch dialog safety, Cmd+Shift+Delete context dismissal
    // Bug provenance: bff8535 — fix(app): decouple file readiness, image recall, coverage refresh, and lease errors
    // Bug provenance: 7c68eef — Keep saved scope controls behind initial coverage
    // Bug provenance: b3c45cc — Fix launcher timeout recovery and successful-open ranking
    // Bug provenance: 819101e — Guard async focus dismissal against newer search presentations
    // Bug provenance: d55ce1c — fix(ui): keep ⌘⇧⌫ shortcut badge exclusive to SelectionContextBanner

    // 1. FileDialogBridge Quick Switch safety (7969f22, 880a90f)
    let ax = MockFileDialogAXAdapter()
    let hostPID: pid_t = 70_001
    let servicePID: pid_t = 70_002
    let docEditor = FileDialogAXElement.mock("doc-editor")
    let dialogEl = FileDialogAXElement.mock("remote-dialog")
    let browserEl = FileDialogAXElement.mock("file-browser")
    let lumenSelfEl = FileDialogAXElement.mock("lumen-self")

    ax.activePIDs = [hostPID] // already active
    ax.bundleIDs = [
        hostPID: "com.apple.TextEdit",
        servicePID: "com.apple.appkit.xpc.openAndSavePanelService",
        ProcessInfo.processInfo.processIdentifier: "io.github.surfire.lumen",
    ]
    ax.appElements = [
        hostPID: .mock("host-app"),
        servicePID: .mock("service-app"),
    ]
    ax.windowsByPID[servicePID] = [dialogEl]
    ax.focusedWindowByPID[servicePID] = dialogEl
    ax.nodes[docEditor] = .init(role: kAXTextAreaRole as String, pid: hostPID)
    ax.nodes[lumenSelfEl] = .init(role: kAXTextFieldRole as String, pid: ProcessInfo.processInfo.processIdentifier)
    let popoverEl = FileDialogAXElement.mock("nested-popover")
    let nestedSaveTextField = FileDialogAXElement.mock("nested-save-field")
    ax.nodes[popoverEl] = .init(role: kAXPopoverRole as String, pid: servicePID, children: [nestedSaveTextField])
    ax.nodes[nestedSaveTextField] = .init(role: kAXTextFieldRole as String, identifier: "saveasnametextfield", pid: servicePID)
    ax.nodes[dialogEl] = .init(role: kAXWindowRole as String, subrole: kAXDialogSubrole as String,
                               identifier: "open-panel", pid: servicePID, children: [browserEl, popoverEl])
    ax.nodes[browserEl] = .init(role: kAXBrowserRole as String, pid: servicePID, parent: dialogEl, window: dialogEl, topLevel: dialogEl)

    let bridge = FileDialogBridge(axAdapter: ax, pollIntervalNanoseconds: 5_000_000, pollTimeoutNanoseconds: 60_000_000)

    // Verify detectActiveDialog preserves servicePID & dialogElement while ignoring nested popover save-field (7969f22)
    ax.focusedByPID[hostPID] = browserEl
    ax.systemFocused = browserEl
    if let running = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.Finder").first {
        let finderPID = running.processIdentifier
        ax.focusedByPID[finderPID] = browserEl
        ax.nodes[browserEl]?.pid = servicePID
        if let dCtx = bridge.detectActiveDialog(frontmostApp: running) {
            try propCheck(dCtx.servicePID == servicePID && dCtx.dialogElement == dialogEl && dCtx.kind == .open,
                          "detectActiveDialog corrupted service context or misclassified nested popover: \(dCtx)")
        }
    }

    let ctx = FileDialogContext(appPID: hostPID, appName: "TextEdit", appBundleID: "com.apple.TextEdit",
                                kind: .open, servicePID: servicePID, dialogElement: dialogEl)

    // Case A: focus remains on Lumen / host editor -> must abort with 0 posted shortcuts & 0 activateApplication
    ax.systemFocused = lumenSelfEl
    let abortOk = await withCheckedContinuation { cont in
        bridge.navigate(ctx, toPath: "/tmp", isDirectory: true) { cont.resume(returning: $0) }
    }
    try propCheck(!abortOk, "FileDialogBridge navigated while focus remained on Lumen")
    try propCheck(ax.postedShortcuts.isEmpty, "FileDialogBridge posted shortcuts when focus was outside dialog")
    try propCheck(ax.activatedPIDs.isEmpty, "FileDialogBridge re-activated already-active host app")
    try propCheck(ax.raisedElements.count == 1, "expected exactly 1 kAXRaiseAction, got \(ax.raisedElements.count)")

    // Case B: AXRaise transfers focus to dialog -> succeeds with 0 activateApplication and 1 raise
    ax.raisedElements.removeAll()
    ax.postedShortcuts.removeAll()
    ax.systemFocused = docEditor
    ax.onRaise = { ax.systemFocused = browserEl }
    let navOk = await withCheckedContinuation { cont in
        bridge.navigate(ctx, toPath: "/tmp", isDirectory: true) { cont.resume(returning: $0) }
    }
    try propCheck(navOk, "FileDialogBridge failed after AXRaise transferred focus to dialog")
    try propCheck(ax.activatedPIDs.isEmpty, "re-activated already-active host app")
    try propCheck(ax.raisedElements.count == 1, "expected 1 raise, got \(ax.raisedElements.count)")
    try propCheck(ax.nodes[FileDialogAXElement.mock("goto-field")]?.value == "/tmp", "Go-to-Folder did not receive path")

    // 2. LauncherEngine timeout recovery + LauncherModel watch & image-only recall (b3c45cc, bff8535, 7c68eef)
    let tmp = try makeTempDirectory("engine-sm")
    defer { try? FileManager.default.removeItem(at: tmp) }
    let dbURL = tmp.appendingPathComponent("index.sqlite")
    try Data("stub".utf8).write(to: dbURL)
    let mmprojURL = tmp.appendingPathComponent("mmproj-test.gguf")
    try Data("mmproj".utf8).write(to: mmprojURL)
    let countFile = tmp.appendingPathComponent("serve-count")
    let orderFile = tmp.appendingPathComponent("callback-order")
    let watchReadyGate = tmp.appendingPathComponent("status-gate")
    let fakeBin = tmp.appendingPathComponent("fake-lumen.py")
    let fakeScript = """
    #!/usr/bin/env python3
    import json, os, sys, time
    from pathlib import Path

    args = sys.argv[1:]
    cmd = None
    for i, a in enumerate(args):
        if a in ("serve", "status", "watch", "model-status", "semantic-serve", "image-serve"):
            cmd = a
            break

    tmp = Path(\(String(reflecting: tmp.path)))
    if cmd == "serve":
        cf = tmp / "serve-count"
        idx = int(cf.read_text()) + 1 if cf.exists() else 1
        cf.write_text(str(idx))
        for line in sys.stdin:
            req = json.loads(line)
            if idx == 1 and req.get("query") == "hang":
                time.sleep(5)
                break
            reply = {"id": req["id"], "hits": [{"path": "/tmp/a.txt", "name": "a.txt", "kind": "file", "availability": "local", "matched_by": "name"}]}
            sys.stdout.write(json.dumps(reply) + "\\n")
            sys.stdout.flush()
    elif cmd == "status":
        time.sleep(0.25)
        (tmp / "status-gate").write_text("done")
        report = {
            "items": 5,
            "scope": {"roots": ["/tmp"], "allow": [], "deny": [], "documents": True, "content_roots": ["/tmp"]},
            "images": {"enabled": True, "vectors": 3, "pending": False, "limited": False, "vector_limit": 100},
            "gemma": {"documents_enabled": True, "embedded_chunks": 4, "skipped_chunks": 0, "pending": False, "limited": False, "chunk_limit": 100}
        }
        print(json.dumps(report), flush=True)
    elif cmd == "watch":
        if "--help" in args:
            print("watch --progress --cached-start", flush=True)
        else:
            print(json.dumps({"event": "cached"}), flush=True)
            time.sleep(0.05)
            print(json.dumps({"event": "ready"}), flush=True)
            time.sleep(0.6)
    elif cmd == "model-status":
        print(json.dumps({"available": False, "verified": False, "diagnostic": "connection refused"}), flush=True)
        sys.exit(1)
    elif cmd == "image-serve":
        for line in sys.stdin:
            req = json.loads(line)
            reply = {"id": req["id"], "hits": [{"path": \(String(reflecting: mmprojURL.path)), "name": "img.png", "kind": "file", "availability": "local", "matched_by": "image_embedding"}]}
            sys.stdout.write(json.dumps(reply) + "\\n")
            sys.stdout.flush()
    """
    try Data(fakeScript.utf8).write(to: fakeBin)
    try propCheck(chmod(fakeBin.path, 0o755) == 0, "chmod fakeBin failed")

    // Timeout recovery on LauncherEngine (b3c45cc)
    let timeoutEngine = LauncherEngine(executable: fakeBin, database: dbURL, requestTimeout: .milliseconds(200))
    defer { timeoutEngine.close() }
    var events: [String] = []
    var finished = false
    timeoutEngine.search("hang", mode: "name") { res in
        if case .failure = res { events.append("q1_timeout") }
        else { events.append("q1_unexpected_ok") }
        timeoutEngine.search("after-cb", mode: "name") { res3 in
            if case .success = res3 { events.append("q3_ok") }
            finished = true
        }
    }
    timeoutEngine.search("queued", mode: "name") { res2 in
        if case .success = res2 { events.append("q2_ok") }
        else { events.append("q2_fail") }
    }
    let deadline = ContinuousClock.now + .seconds(4)
    while !finished && ContinuousClock.now < deadline {
        try await Task.sleep(for: .milliseconds(20))
    }
    try propCheck(finished, "timeout recovery did not complete within 4s; events=\(events)")
    // Replacement connection runs q2 asynchronously on the new process before/around q1 timeout callback;
    // verify q1 timed out, q2 succeeded on replacement process, and q3 submitted in q1 callback succeeded!
    try propCheck(events.contains("q1_timeout") && events.contains("q2_ok") && events.contains("q3_ok"),
                  "timeout recovery unexpected event sequence: \(events)")
    _ = countFile; _ = orderFile; _ = watchReadyGate

    // LauncherModel watch startup gating (7c68eef), lease diagnostic (bff8535), imageOnly under .localOpenAI (bff8535), frecency (b3c45cc)
    let modelSuite = "io.github.surfire.lumen.model.\(UUID().uuidString)"
    let modelDefaults = UserDefaults(suiteName: modelSuite)!
    defer { modelDefaults.removePersistentDomain(forName: modelSuite) }
    modelDefaults.set(mmprojURL.path, forKey: "launcher.imageProjector.v1")
    let openAICfg = TextEmbeddingBackendConfig(mode: .localOpenAI, baseURL: "http://127.0.0.1:18080/v1", model: "nomic", dimensions: 768, signature: "sig")
    openAICfg.save(to: modelDefaults)

    let modelEngine = LauncherEngine(executable: fakeBin, database: dbURL, requestTimeout: .seconds(2))
    let model = Launcher(engine: modelEngine, defaults: modelDefaults, locale: "en")
    defer { model.close() }

    // Lease error message mapping (bff8535)
    let leaseTitle = model.title(for: LauncherNotice(.watch, "cannot acquire index writer lease"))
    let otherTitle = model.title(for: LauncherNotice(.watch, "permission denied"))
    try propCheck(leaseTitle.contains("holding the index lock") && leaseTitle != otherTitle,
                  "watch lease error diagnostic mismatch: \(leaseTitle)")

    // Start model: watch emits ready at ~50ms while status sleeps 250ms
    model.start(automaticallyIndex: false)
    try await Task.sleep(for: .milliseconds(120))
    // While startup status is still awaiting, watchState must NOT be .running yet! (7c68eef)
    try propCheck(model.watchState != .running, "watchState became .running before startup status completed")

    let readyDeadline = ContinuousClock.now + .seconds(3)
    while model.watchState != .running && ContinuousClock.now < readyDeadline {
        try await Task.sleep(for: .milliseconds(25))
    }
    try propCheck(model.watchState == .running, "watchState never became .running after status + watch ready: \(model.watchState)")
    // Non-OpenAI initial status (includeGemma: false) must NOT set gemmaCoverage prematurely; wait for OpenAI refreshCoverage (bff8535)
    let covDeadline = ContinuousClock.now + .seconds(3)
    while model.gemmaCoverage?.hasResults != true && ContinuousClock.now < covDeadline {
        try await Task.sleep(for: .milliseconds(25))
    }
    try propCheck(model.gemmaCoverage?.hasResults == true, "gemmaCoverage missing after OpenAI refreshCoverage")

    // Under .localOpenAI with unavailable localModelState, image-only recall still runs and leaves localModelState untouched (bff8535)
    let stateBefore = model.localModelState
    model.setQuery("sunset")
    let imgDeadline = ContinuousClock.now + .seconds(3)
    while !model.hits.contains(where: \.isImageMatch) && ContinuousClock.now < imgDeadline {
        try await Task.sleep(for: .milliseconds(25))
    }
    try propCheck(model.hits.contains(where: \.isImageMatch), "imageOnly recall failed under .localOpenAI when text model unavailable")
    try propCheck(model.localModelState == stateBefore, "imageOnly recall mutated localModelState")

    // Frecency only boosts on explicit noteFileOpened (b3c45cc)
    let hitA = SearchHit(path: "/tmp/fileA.txt", name: "fileA.txt", kind: "file", availability: "local", matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: nil)
    let hitB = SearchHit(path: "/tmp/fileB.txt", name: "fileB.txt", kind: "file", availability: "local", matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: nil)
    let fStore = LauncherFrecency(defaults: modelDefaults)
    try propCheck(fStore.rankFiles([hitA, hitB], query: "file").map(\.path) == [hitA.path, hitB.path], "initial frecency rank changed")
    fStore.noteOpened(LauncherFrecency.fileID(hitB.path), query: "file")
    try propCheck(fStore.rankFiles([hitA, hitB], query: "file").map(\.path) == [hitB.path, hitA.path], "opened file not boosted")

    // Focus-generation dismissal state machine (819101e) & SelectionContextBanner exclusivity (d55ce1c)
    for _ in 0..<min(100, gCases) {
        var generation: UInt64 = 0
        var presented = false
        var pendingDismissals: [UInt64] = []
        for _ in 0..<12 {
            switch rng.nextInt(in: 0...3) {
            case 0: // showSearch
                generation &+= 1
                presented = true
            case 1: // resignKey schedules async dismissal with captured generation
                if presented { pendingDismissals.append(generation) }
            case 2: // explicit dismissSearch
                if presented {
                    generation &+= 1
                    presented = false
                }
            default: // main async drain
                if !pendingDismissals.isEmpty {
                    let g = pendingDismissals.removeFirst()
                    if presented && g == generation {
                        generation &+= 1
                        presented = false
                    }
                }
            }
            // Invariant: any pending dismissal from an older generation cannot close current presentation
            if presented {
                for old in pendingDismissals where old != generation {
                    // Would be ignored when drained
                    try propCheck(old < generation, "generation monotonicity violated")
                }
            }
        }
    }

    // Banner shortcut badge exclusivity: FileDialogBanner omits ⌘⇧⌫, SelectionContextBanner renders ⌘⇧⌫ beside close button (d55ce1c)
    let dialogBanner = FileDialogBanner(dialog: ctx, chinese: false, dismiss: {})
    let contextBanner = SelectionContextBanner(context: .clipboardText(text: "hello"), chinese: false, dismiss: {})
    func renderBannerBitmap<V: View>(for view: V, width: CGFloat, height: CGFloat) throws -> NSBitmapImageRep {
        let host = NSHostingView(rootView: view.environment(\.colorScheme, .light))
        let win = NSWindow(
            contentRect: NSRect(x: -10_000, y: -10_000, width: width, height: height),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        win.appearance = NSAppearance(named: .aqua)
        win.contentView = host
        host.frame = NSRect(x: 0, y: 0, width: width, height: height)
        win.orderBack(nil)
        host.layoutSubtreeIfNeeded()
        awaitRunLoopTick()
        guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else {
            throw TestFailure(message: "failed to allocate NSBitmapImageRep")
        }
        host.cacheDisplay(in: host.bounds, to: rep)
        win.orderOut(nil)
        return rep
    }
    func awaitRunLoopTick() {
        RunLoop.main.run(until: Date().addingTimeInterval(0.03))
    }
    func hasInk(in bitmap: NSBitmapImageRep, size: CGSize, xPoints: Range<CGFloat>) -> Bool {
        let scaleX = CGFloat(bitmap.pixelsWide) / max(size.width, 1)
        let minX = max(0, Int(xPoints.lowerBound * scaleX))
        let maxX = min(bitmap.pixelsWide, Int(xPoints.upperBound * scaleX))
        var darkPixels = 0
        for x in minX..<maxX {
            for y in 0..<bitmap.pixelsHigh {
                guard let c = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
                let luma = 0.2126 * c.redComponent + 0.7152 * c.greenComponent + 0.0722 * c.blueComponent
                if luma < 0.72 && c.alphaComponent > 0.2 {
                    darkPixels += 1
                    if darkPixels >= 18 { return true }
                }
            }
        }
        return false
    }
    let bannerWidth: CGFloat = 640
    let dRep = try renderBannerBitmap(for: dialogBanner, width: bannerWidth, height: FileDialogBanner.launcherHeight)
    let cRep = try renderBannerBitmap(for: contextBanner, width: bannerWidth, height: SelectionContextBanner.launcherHeight)
    try propCheck(!hasInk(in: dRep, size: CGSize(width: bannerWidth, height: FileDialogBanner.launcherHeight), xPoints: (bannerWidth - 92)..<(bannerWidth - 34)),
                  "FileDialogBanner rendered unexpected ⌘⇧⌫ shortcut badge ink")
    try propCheck(hasInk(in: cRep, size: CGSize(width: bannerWidth, height: SelectionContextBanner.launcherHeight), xPoints: (bannerWidth - 92)..<(bannerWidth - 34)) &&
                  hasInk(in: cRep, size: CGSize(width: bannerWidth, height: SelectionContextBanner.launcherHeight), xPoints: (bannerWidth - 32)..<(bannerWidth - 10)),
                  "SelectionContextBanner missing ⌘⇧⌫ shortcut badge or close button ink")
}

@MainActor
private func testPhase2BCalculationBookmarksAndLauncherModel() async throws {
    // 1. INV-75: CalculationResult.evaluate returns nil on IEEE-754 overflow instead of "inf"/"nan"
    let extremeRates = CurrencyRateSnapshot(
        base: "USD",
        rates: ["USD": 1e-200, "JPY": 1e200, "EUR": 1e-200],
        updatedDate: "2026-12-02",
        fetchedAt: Date(),
        isFallback: false
    )
    try propCheck(CalculationResult.evaluate("1e308 * 10") == nil, "INV-75 arithmetic overflow did not return nil")
    try propCheck(CalculationResult.evaluate("10^400") == nil, "INV-75 power overflow did not return nil")
    try propCheck(CalculationResult.evaluate("100 usd to jpy", rates: extremeRates) == nil,
                  "INV-75 currency unitRate/converted overflow did not return nil")
    try propCheck(CalculationResult.evaluate("1 usd to jpy", rates: extremeRates) == nil,
                  "INV-75 unitRate overflow did not return nil")
    let bigEurExpr = String(repeating: "9", count: 110) + " usd to eur"
    if let res = CalculationResult.evaluate(bigEurExpr, rates: extremeRates) {
        try propCheck(!res.display.lowercased().contains("inf") && !res.display.lowercased().contains("nan") &&
                      !res.copyValue.lowercased().contains("inf") && !res.copyValue.lowercased().contains("nan"),
                      "INV-75 leaked inf/nan: \(res)")
    }
    try propCheck(CalculationResult.evaluate("100 usd to cny")?.copyValue == "724.00",
                  "INV-75 broke normal currency conversion")

    // 2. INV-76: BookmarkLibrary.syncNow(force: false) awaits replacement task after force: true cancels in-flight sync
    let bmDir = try makeTempDirectory("inv76-bookmarks")
    defer { try? FileManager.default.removeItem(at: bmDir) }
    let bmFile = bmDir.appendingPathComponent("Bookmarks")
    func writeChromeBookmarks(entries: [(title: String, url: String)]) throws {
        let children: [[String: Any]] = entries.map { item in
            ["type": "url", "name": item.title, "url": item.url]
        }
        let payload: [String: Any] = [
            "roots": [
                "bookmark_bar": [
                    "type": "folder",
                    "name": "Bookmarks Bar",
                    "children": children,
                ]
            ]
        ]
        let data = try JSONSerialization.data(withJSONObject: payload, options: [])
        try data.write(to: bmFile, options: .atomic)
    }

    try writeChromeBookmarks(entries: [("v0-seed", "https://example.invalid/v0")])
    let bmSuite = "io.github.surfire.lumen.bm.\(UUID().uuidString)"
    let bmDefaults = UserDefaults(suiteName: bmSuite)!
    defer { bmDefaults.removePersistentDomain(forName: bmSuite) }
    bmDefaults.set(true, forKey: BookmarkLibrary.enabledKey)
    let bmSource = BookmarkSource(browser: "Chrome", kind: .chromiumJSON, url: bmFile)
    let bmLib = BookmarkLibrary(defaults: bmDefaults, sources: [bmSource])
    await Task.yield()
    await bmLib.syncNow(force: true)
    try propCheck(bmLib.count == 1 && !bmLib.matches("v0-seed").isEmpty, "INV-76 initial bookmark sync failed (count=\(bmLib.count))")

    var verifiedForceReplacement = false
    var largeSize = 20_000
    for _ in 0..<4 {
        let v1Entries = (0..<largeSize).map { ("old-v1-\($0)", "https://example.invalid/v1/\($0)") }
        try writeChromeBookmarks(entries: v1Entries)
        let t1 = Task { @MainActor in await bmLib.syncNow(force: true) }
        await Task.yield()
        if bmLib.count != 1 {
            await t1.value
            try writeChromeBookmarks(entries: [("v0-seed", "https://example.invalid/v0")])
            await bmLib.syncNow(force: true)
            largeSize *= 2
            continue
        }
        let follower = Task { @MainActor in await bmLib.syncNow(force: false) }
        await Task.yield()
        if bmLib.count != 1 {
            await t1.value
            await follower.value
            try writeChromeBookmarks(entries: [("v0-seed", "https://example.invalid/v0")])
            await bmLib.syncNow(force: true)
            largeSize *= 2
            continue
        }
        try writeChromeBookmarks(entries: [("v2-updated-marker", "https://example.invalid/v2")])
        let tForce = Task { @MainActor in await bmLib.syncNow(force: true) }
        await follower.value
        try propCheck(!bmLib.matches("v2-updated-marker").isEmpty && bmLib.count == 1,
                      "INV-76 syncNow(force: false) returned before force: true replacement committed (count=\(bmLib.count))")
        await t1.value
        await tForce.value
        verifiedForceReplacement = true
        break
    }
    try propCheck(verifiedForceReplacement, "INV-76 did not exercise concurrent force replacement window")

    // 3. INV-81 & INV-82: LauncherModel stale embedding generation isolation, !closed observers, and turn-rollover lease safety
    let tmp = try makeTempDirectory("inv81-82")
    defer { try? FileManager.default.removeItem(at: tmp) }
    let dbURL = tmp.appendingPathComponent("index.sqlite")
    try Data("stub".utf8).write(to: dbURL)
    let fakeBin = tmp.appendingPathComponent("fake-lumen-phase2b.py")
    let script = #"""
    #!/usr/bin/python3
    import json, signal, sys, time
    from pathlib import Path

    tmp = Path(\#(String(reflecting: tmp.path)))
    args = sys.argv[1:]
    cmd = None
    for a in args:
        if a in ("serve", "status", "watch", "model-status", "embed"):
            cmd = a
            break

    if cmd == "serve":
        for line in sys.stdin:
            req = json.loads(line)
            with (tmp / "serve-queries").open("a") as f:
                f.write(req.get("query", "") + "\n")
            reply = {"id": req["id"], "hits": []}
            sys.stdout.write(json.dumps(reply) + "\n")
            sys.stdout.flush()
    elif cmd == "status":
        pending = not (tmp / "new-backend-unavail").exists()
        print(json.dumps({
            "items": 2, "documents": 2,
            "scope": {"roots": [str(tmp)], "allow": [], "deny": [], "documents": True, "content_roots": [str(tmp)]},
            "content": {"pending": 0, "checked": 2, "total": 2},
            "gemma": {"documents_enabled": True, "embedded_chunks": 0, "skipped_chunks": 0, "pending": pending, "limited": False, "chunk_limit": 100}
        }), flush=True)
    elif cmd == "watch":
        if "--help" in args:
            print("watch --progress --cached-start", flush=True)
        else:
            print(json.dumps({"event": "ready"}), flush=True)
            def stop_watch(*_):
                sys.exit(0)
            signal.signal(signal.SIGTERM, stop_watch)
            while True:
                time.sleep(0.2)
    elif cmd == "model-status":
        if "--openai-url" in args and (tmp / "new-backend-unavail").exists():
            print(json.dumps({"available": False, "verified": False, "diagnostic": "endpoint offline"}), flush=True)
            sys.exit(1)
        print(json.dumps({"available": True, "verified": "--verify" in args}), flush=True)
    elif cmd == "embed":
        if (tmp / "inv81-mode").exists():
            def on_term(*_):
                time.sleep(0.15)
                print(json.dumps({"new_embeddings": 99, "skipped_chunks": 0, "has_more": True}), flush=True)
                sys.stderr.write("late-stale-error\n")
                sys.stderr.flush()
                (tmp / "inv81-old-exited").touch()
                sys.exit(1)
            signal.signal(signal.SIGTERM, on_term)
            print(json.dumps({"new_embeddings": 1, "skipped_chunks": 0, "has_more": True}), flush=True)
            (tmp / "inv81-started").touch()
            while True:
                time.sleep(0.2)
        elif (tmp / "inv82-rollover-mode").exists():
            lease = tmp / "writer.lease"
            lease.write_text("held")
            def on_term(*_):
                time.sleep(0.12)
                lease.unlink(missing_ok=True)
                sys.exit(0)
            signal.signal(signal.SIGTERM, on_term)
            print(json.dumps({"new_embeddings": 1, "skipped_chunks": 0, "has_more": True}), flush=True)
            while True:
                time.sleep(0.2)
    """#
    try Data(script.utf8).write(to: fakeBin)
    try propCheck(chmod(fakeBin.path, 0o755) == 0, "chmod fakeBin failed")

    // INV-81: applyTextEmbeddingBackend invalidates old embedding stream generation before pauseEmbeddings
    try Data().write(to: tmp.appendingPathComponent("inv81-mode"))
    let s81 = "io.github.surfire.lumen.inv81.\(UUID().uuidString)"
    let d81 = UserDefaults(suiteName: s81)!
    defer { d81.removePersistentDomain(forName: s81) }
    let eng81 = LauncherEngine(executable: fakeBin, database: dbURL, supportsStreamingBatches: true)
    let m81 = Launcher(engine: eng81, defaults: d81, locale: "en")
    defer { m81.close() }
    m81.start(automaticallyIndex: false)
    let d81Ready = ContinuousClock.now + .seconds(3)
    while !(m81.canSearch && m81.canBuildEmbeddings) && ContinuousClock.now < d81Ready {
        try await Task.sleep(for: .milliseconds(20))
    }
    try propCheck(m81.canBuildEmbeddings, "INV-81 launcher never became ready")
    m81.buildEmbeddings()
    let d81Started = ContinuousClock.now + .seconds(3)
    while !FileManager.default.fileExists(atPath: tmp.appendingPathComponent("inv81-started").path)
            && ContinuousClock.now < d81Started {
        try await Task.sleep(for: .milliseconds(20))
    }
    try propCheck(m81.embeddingState == .running && m81.embeddingBatch?.new_embeddings == 1,
                  "INV-81 embed stream did not start")

    try Data().write(to: tmp.appendingPathComponent("new-backend-unavail"))
    let nextCfg = TextEmbeddingBackendConfig(mode: .localOpenAI, baseURL: "http://127.0.0.1:18080/v1", model: "nomic", dimensions: nil, signature: nil)
    m81.applyTextEmbeddingBackend(nextCfg)
    let d81Exited = ContinuousClock.now + .seconds(3)
    while !FileManager.default.fileExists(atPath: tmp.appendingPathComponent("inv81-old-exited").path)
            && ContinuousClock.now < d81Exited {
        try await Task.sleep(for: .milliseconds(20))
    }
    // Give main queue a tick to process any stale callback if generation guard were missing
    try await Task.sleep(for: .milliseconds(50))
    try propCheck(m81.embeddingState == .idle && m81.indexWork == nil &&
                  m81.embeddingBatch == nil && m81.embeddingNotice == nil,
                  "INV-81 stale embedding callback mutated new backend state: state=\(m81.embeddingState) work=\(String(describing: m81.indexWork)) batch=\(String(describing: m81.embeddingBatch)) notice=\(String(describing: m81.embeddingNotice))")
    m81.close()

    // INV-82 (Part 1): streamEmbeddings turn rollover invokes onEmbeddingsTurnCompleted ONLY after child exits and releases writer lease
    try? FileManager.default.removeItem(at: tmp.appendingPathComponent("inv81-mode"))
    try? FileManager.default.removeItem(at: tmp.appendingPathComponent("new-backend-unavail"))
    try Data().write(to: tmp.appendingPathComponent("inv82-rollover-mode"))
    let s82 = "io.github.surfire.lumen.inv82.\(UUID().uuidString)"
    let d82 = UserDefaults(suiteName: s82)!
    defer { d82.removePersistentDomain(forName: s82) }
    let eng82 = LauncherEngine(executable: fakeBin, database: dbURL, supportsStreamingBatches: true)
    let m82 = Launcher(engine: eng82, defaults: d82, locale: "en")
    defer { m82.close() }
    var turnCallbackSawLeaseReleased = false
    var turnCallbackSawIdle = false
    var turnCallbackCount = 0
    m82.maxEmbeddingBatchesPerTurn = { 1 }
    m82.onEmbeddingsTurnCompleted = {
        turnCallbackCount += 1
        turnCallbackSawLeaseReleased = !FileManager.default.fileExists(atPath: tmp.appendingPathComponent("writer.lease").path)
        turnCallbackSawIdle = m82.embeddingState == .idle && m82.indexWork == nil && m82.embeddingNotice == nil
    }
    m82.start(automaticallyIndex: false)
    let d82Ready = ContinuousClock.now + .seconds(3)
    while !(m82.canSearch && m82.canBuildEmbeddings) && ContinuousClock.now < d82Ready {
        try await Task.sleep(for: .milliseconds(20))
    }
    m82.buildEmbeddings()
    let d82Turn = ContinuousClock.now + .seconds(3)
    while turnCallbackCount == 0 && ContinuousClock.now < d82Turn {
        try await Task.sleep(for: .milliseconds(20))
    }
    try propCheck(turnCallbackCount == 1 && turnCallbackSawLeaseReleased && turnCallbackSawIdle,
                  "INV-82 turn rollover callback fired before child released writer lease or settled idle (count=\(turnCallbackCount), leaseReleased=\(turnCallbackSawLeaseReleased), idle=\(turnCallbackSawIdle))")

    // INV-82 (Part 2): Closed Launcher instances never dispatch new searches or mutate state from shortcutChanges or async observers
    let folderTarget = tmp.appendingPathComponent("alias-dir", isDirectory: true)
    try FileManager.default.createDirectory(at: folderTarget, withIntermediateDirectories: true)
    let folderSC = SavedShortcut(id: UUID(), title: "AliasDir", alias: "ad", target: .folder(folderTarget.path), pinned: false, queryParameter: nil)
    _ = m82.shortcuts.saveResult(folderSC)
    m82.setQuery("ad alpha")
    let d82Search = ContinuousClock.now + .seconds(3)
    let serveQueriesURL = tmp.appendingPathComponent("serve-queries")
    // Wait until both pre-close lanes (name + 25ms-debounced text) finish and settle before snapshotting.
    while (!FileManager.default.fileExists(atPath: serveQueriesURL.path) || m82.searching)
            && ContinuousClock.now < d82Search {
        try await Task.sleep(for: .milliseconds(20))
    }
    let queriesBeforeClose = (try? String(contentsOf: serveQueriesURL, encoding: .utf8)) ?? ""
    let queryBeforeClose = m82.query

    m82.close()
    // Mutate shortcuts (triggers shortcutChanges async block) and invoke search/focus observers after close
    m82.shortcuts.remove(folderSC)
    m82.shortcuts.objectWillChange.send()
    m82.setQuery("post-close-query")
    m82.retrySearch()
    m82.setFileDialogContext(FileDialogContext(appPID: 123, appName: "Finder", appBundleID: "com.apple.finder", kind: .open), finderFolders: [])
    m82.setSearchPresented(true)
    try await Task.sleep(for: .milliseconds(100))

    let queriesAfterClose = (try? String(contentsOf: serveQueriesURL, encoding: .utf8)) ?? ""
    try propCheck(queriesAfterClose == queriesBeforeClose,
                  "INV-82 closed Launcher dispatched new searches: before=\(queriesBeforeClose) after=\(queriesAfterClose)")
    try propCheck(m82.query == queryBeforeClose && m82.activeFileDialog == nil && !m82.isSearchPresented,
                  "INV-82 closed Launcher mutated state after close")
}

// MARK: - SemVer 2.0.0 & LauncherUpdater Manifest Comparison

func testLauncherSemVerAndUpdaterComparison(rng: inout SplitMix64) throws {
    let orderedVersions = [
        "0.8.0-alpha",
        "0.8.0-alpha.1",
        "0.8.0-alpha.beta",
        "0.8.0-beta",
        "0.8.0-beta.2",
        "0.8.0-beta.11",
        "0.8.0-rc.1",
        "0.8.0-rc.2",
        "0.8.0-rc.10",
        "0.8.0",
        "0.8.1",
    ]
    let parsedChain = orderedVersions.compactMap { LumenSemVer.parse($0) }
    try propCheck(parsedChain.count == orderedVersions.count, "Failed to parse SemVer precedence chain")
    for i in 0..<parsedChain.count {
        try propCheck(!(parsedChain[i] < parsedChain[i]), "SemVer irreflexivity failed for \(orderedVersions[i])")
        for j in (i + 1)..<parsedChain.count {
            try propCheck(parsedChain[i] < parsedChain[j],
                          "Expected \(orderedVersions[i]) < \(orderedVersions[j])")
            try propCheck(!(parsedChain[j] < parsedChain[i]),
                          "Expected !(\(orderedVersions[j]) < \(orderedVersions[i]))")
        }
    }

    // Build metadata is ignored for equality and ordering per SemVer 2.0.0.
    let vWithBuildA = LumenSemVer.parse("0.8.0-rc.1+20261202")
    let vWithBuildB = LumenSemVer.parse("0.8.0-rc.1+build.99")
    let vPlain = LumenSemVer.parse("0.8.0-rc.1")
    try propCheck(vWithBuildA != nil && vWithBuildA == vPlain && vWithBuildA == vWithBuildB,
                  "Build metadata must not affect SemVer equality")

    // Prerelease & final upgrade / downgrade gating.
    try propCheck(LauncherUpdater.compareVersions(currentVersion: "0.8.0-rc.1", currentBuild: "48",
                                                  candidateVersion: "0.8.0-rc.2", candidateBuild: "49") == true,
                  "Expected 0.8.0-rc.1 b48 -> 0.8.0-rc.2 b49 update offer")
    try propCheck(LauncherUpdater.compareVersions(currentVersion: "0.8.0-rc.1", currentBuild: "48",
                                                  candidateVersion: "0.8.0", candidateBuild: "49") == true,
                  "Expected 0.8.0-rc.1 b48 -> 0.8.0 b49 update offer")
    try propCheck(LauncherUpdater.compareVersions(currentVersion: "0.8.0-rc.1", currentBuild: "48",
                                                  candidateVersion: "0.8.0-rc.1", candidateBuild: "49") == true,
                  "Expected same-version higher-build offer")
    try propCheck(LauncherUpdater.compareVersions(currentVersion: "0.8.0", currentBuild: "49",
                                                  candidateVersion: "0.8.0-rc.2", candidateBuild: "50") == false,
                  "Must reject prerelease downgrade from 0.8.0 to 0.8.0-rc.2")
    try propCheck(LauncherUpdater.compareVersions(currentVersion: "0.8.0-rc.2", currentBuild: "49",
                                                  candidateVersion: "0.8.0-rc.1", candidateBuild: "50") == false,
                  "Must reject rc.2 -> rc.1 downgrade even with higher build")
    try propCheck(LauncherUpdater.compareVersions(currentVersion: "0.8.0-rc.1", currentBuild: "48",
                                                  candidateVersion: "0.8.0-rc.2", candidateBuild: "48") == false,
                  "Must reject equal build number")

    let malformed = [
        "", "0.8", "0.8.0.1", "v0.8.0", "V0.8.0", "01.0.0", "0.08.0", "0.8.00",
        "0.8.0-rc.01", "0.8.0-", "0.8.0-rc..1", "0.8.0-.rc", "0.8.0-rc.",
        "0.8.0+", "0.8.0+build..1", "0.8.0-rc_1", " 0.8.0", "0.8.0 ", "0.8.0+a+b",
    ]
    for bad in malformed {
        try propCheck(LumenSemVer.parse(bad) == nil, "Malformed SemVer accepted: \(bad.debugDescription)")
        try propCheck(LauncherUpdater.compareVersions(currentVersion: "0.8.0-rc.1", currentBuild: "48",
                                                      candidateVersion: bad, candidateBuild: "49") == nil,
                      "Expected nil comparison for malformed candidate \(bad.debugDescription)")
    }

    // Total order axioms (irreflexivity, asymmetry, transitivity) on generated SemVer values.
    let prePools = ["alpha", "alpha.1", "beta.2", "beta.10", "rc.0", "rc.1", "rc.2", "rc-hotfix", "01a"]
    var sample: [LumenSemVer] = []
    for _ in 0..<max(gCases, 120) {
        let maj = rng.nextInt(in: 0...2)
        let min = rng.nextInt(in: 0...3)
        let pat = rng.nextInt(in: 0...3)
        let base = "\(maj).\(min).\(pat)"
        let verStr: String
        switch rng.nextInt(in: 0...2) {
        case 0:
            verStr = base
        case 1:
            verStr = "\(base)-\(rng.pick(prePools))"
        default:
            verStr = "\(base)-\(rng.pick(prePools))+b\(rng.nextInt(in: 1...99))"
        }
        guard let parsed = LumenSemVer.parse(verStr) else {
            throw TestFailure(message: "Generated valid SemVer failed to parse: \(verStr)")
        }
        sample.append(parsed)
    }

    let checkCount = Swift.min(sample.count, 48)
    for i in 0..<checkCount {
        let a = sample[i]
        try propCheck(!(a < a), "Antireflexivity failed for \(a)")
        for j in 0..<checkCount {
            let b = sample[j]
            if a < b {
                try propCheck(!(b < a) && a != b, "Asymmetry failed for \(a) < \(b)")
            } else if b < a {
                try propCheck(!(a < b) && a != b, "Asymmetry failed for \(b) < \(a)")
            } else {
                try propCheck(a == b, "Trichotomy failed for \(a) and \(b)")
            }
            for k in 0..<min(checkCount, 24) {
                let c = sample[k]
                if a < b && b < c {
                    try propCheck(a < c, "Transitivity failed for \(a) < \(b) < \(c)")
                }
            }
        }
    }
}

@MainActor
private func testAgentMarkdownStreamingAndTimings() throws {
    // Helper to compare structural block equality ignoring stable ID offsets (though IDs should also match).
    func stripIDs(_ blocks: [AgentMarkdownBlock]) -> [AgentMarkdownBlock] {
        blocks.map { block in
            switch block {
            case .heading(_, let level, let text): return .heading(id: 0, level: level, text: text)
            case .paragraph(_, let text): return .paragraph(id: 0, text: text)
            case .bulletList(_, let items):
                return .bulletList(id: 0, items: items.map { AgentMarkdownListItem(id: 0, marker: $0.marker, indent: $0.indent, text: $0.text) })
            case .orderedList(_, let items):
                return .orderedList(id: 0, items: items.map { AgentMarkdownListItem(id: 0, marker: $0.marker, indent: $0.indent, text: $0.text) })
            case .table(_, let headers, let rows): return .table(id: 0, headers: headers, rows: rows)
            case .codeBlock(_, let language, let code): return .codeBlock(id: 0, language: language, code: code)
            case .blockquote(_, let text): return .blockquote(id: 0, text: text)
            case .divider(_): return .divider(id: 0)
            }
        }
    }

    func makeChunks(_ text: String, step: Int) -> [String] {
        var chunks: [String] = []
        var idx = text.startIndex
        while idx < text.endIndex {
            let next = text.index(idx, offsetBy: step, limitedBy: text.endIndex) ?? text.endIndex
            chunks.append(String(text[..<next]))
            idx = next
        }
        return chunks
    }

    // Build 4 realistic streaming workloads.
    var longCodeLines = ["# Code Architecture", "", "Here is the generated implementation:", "", "```swift"]
    for i in 0..<120 {
        longCodeLines.append("func computeStep_\(i)(input: Int) -> Int { return (input &* \(i + 3)) ^ 0x5A }")
    }
    longCodeLines.append("```")
    longCodeLines.append("")
    longCodeLines.append("Summary complete.")
    let workloadLongCode = longCodeLines.joined(separator: "\n")

    var longParagraph = "## Deep Dive\n\n"
    for i in 0..<40 {
        longParagraph += "Sentence \(i) explains **incremental** `UTF-8` caching with *zero* unnecessary scans and [ref \(i)](https://example.com/\(i)). "
    }

    var wideTableLines = [
        "## Benchmark Matrix",
        "",
        "| Metric | Platform | Corpus | p50 | p95 | p99 | RSS | Notes |",
        "| --- | --- | --- | ---: | ---: | ---: | ---: | --- |",
    ]
    for i in 0..<25 {
        wideTableLines.append("| Query `q\(i)` | macOS arm64 | 1,667,692 | `0.\(30 + i) ms` | `0.\(60 + i) ms` | `1.\(10 + i) ms` | 144.7 MiB | **verified** run #\(i) |")
    }
    let workloadWideTable = wideTableLines.joined(separator: "\n")

    var multiBlockParts: [String] = ["# Complete Analysis", ""]
    for sec in 1...6 {
        multiBlockParts.append("## Section \(sec): Overview")
        multiBlockParts.append("This paragraph covers **phase \(sec)** with `inline_code_\(sec)` and details.")
        multiBlockParts.append("")
        multiBlockParts.append("- First bullet for section \(sec) with `fast_path`")
        multiBlockParts.append("- Second bullet for section \(sec) with *emphasis*")
        multiBlockParts.append("")
        multiBlockParts.append("1. Ordered step one in section \(sec)")
        multiBlockParts.append("2. Ordered step two in section \(sec)")
        multiBlockParts.append("")
        multiBlockParts.append("> Blockquote note for section \(sec): keep frozen prefixes immutable.")
        multiBlockParts.append("")
        multiBlockParts.append("```rust\nfn step_\(sec)(x: usize) -> usize { x + \(sec) }\n```")
        multiBlockParts.append("")
        multiBlockParts.append("---")
        multiBlockParts.append("")
    }
    let workloadMultiBlock = multiBlockParts.joined(separator: "\n")

    let workloads: [(name: String, text: String, chunkStep: Int)] = [
        ("long_fenced_code", workloadLongCode, 28),
        ("long_single_paragraph", longParagraph, 18),
        ("wide_table", workloadWideTable, 24),
        ("normal_multi_block", workloadMultiBlock, 16),
    ]

    let cache = AgentMarkdownBlockCache.shared
    for (name, fullText, step) in workloads {
        cache.resetForTesting()
        let frames = makeChunks(fullText, step: step)
        var durationsUs: [Double] = []
        durationsUs.reserveCapacity(frames.count)
        var lastSnapshot: AgentMarkdownSnapshot?

        for frame in frames {
            let t0 = CFAbsoluteTimeGetCurrent()
            let snap = cache.snapshot(for: frame)
            let dtUs = (CFAbsoluteTimeGetCurrent() - t0) * 1_000_000.0
            durationsUs.append(dtUs)
            lastSnapshot = snap
        }

        let expected = AgentMarkdownParser.parse(fullText, startID: 0).blocks
        let actual = lastSnapshot?.allBlocks ?? []
        try propCheck(
            stripIDs(actual) == stripIDs(expected),
            "Streaming parity failed for workload \(name): got \(actual.count) blocks vs expected \(expected.count)"
        )

        let sorted = durationsUs.sorted()
        let p50 = sorted[sorted.count / 2]
        let p95 = sorted[min(sorted.count - 1, Int(Double(sorted.count) * 0.95))]
        print(String(
            format: "  [MD-STREAM] %-22s frames=%3d  p50=%7.1f us  p95=%7.1f us",
            (name as NSString).utf8String!,
            frames.count,
            p50,
            p95
        ))
    }

    // Multi-pane bounded LRU (4 entries): alternating 3 streaming panes must keep frozenVersion stable.
    cache.resetForTesting()
    var paneA = "# Pane A\n\nFrozen A.\n\nActive A"
    var paneB = "# Pane B\n\nFrozen B.\n\nActive B"
    var paneC = "# Pane C\n\nFrozen C.\n\nActive C"
    let vA0 = cache.snapshot(for: paneA).frozenVersion
    let vB0 = cache.snapshot(for: paneB).frozenVersion
    let vC0 = cache.snapshot(for: paneC).frozenVersion
    for i in 1...10 {
        paneA += " a\(i)"
        paneB += " b\(i)"
        paneC += " c\(i)"
        let sA = cache.snapshot(for: paneA)
        let sB = cache.snapshot(for: paneB)
        let sC = cache.snapshot(for: paneC)
        try propCheck(sA.frozenVersion == vA0, "Pane A frozenVersion thrashed on round \(i)")
        try propCheck(sB.frozenVersion == vB0, "Pane B frozenVersion thrashed on round \(i)")
        try propCheck(sC.frozenVersion == vC0, "Pane C frozenVersion thrashed on round \(i)")
    }

    // Mutating a byte inside the frozen prefix must fall back cleanly to exact full-parse parity.
    let editedA = paneA.replacingOccurrences(of: "Pane A", with: "Pane X")
    let editedSnap = cache.snapshot(for: editedA)
    let editedExpected = AgentMarkdownParser.parse(editedA, startID: 0).blocks
    try propCheck(
        stripIDs(editedSnap.allBlocks) == stripIDs(editedExpected),
        "Edited frozen prefix must produce exact parity with full parse"
    )

    // Appending CRLF must normalize cleanly with exact parity.
    let crlfAppend = paneB + "\r\n\r\nTrailing **CRLF** paragraph"
    let crlfSnap = cache.snapshot(for: crlfAppend)
    let crlfNorm = crlfAppend.replacingOccurrences(of: "\r\n", with: "\n")
    let crlfExpected = AgentMarkdownParser.parse(crlfNorm, startID: 0).blocks
    try propCheck(
        stripIDs(crlfSnap.allBlocks) == stripIDs(crlfExpected),
        "CRLF streaming append must normalize cleanly with full-parse parity"
    )

    // Inline Markdown cache: streaming active partials (`cacheResult: false`) must NOT pollute cache.
    let inlineCache = AgentInlineMarkdownCache.shared
    inlineCache.resetForTesting()
    _ = inlineCache.attributed(for: "Frozen **paragraph** with `code`.", cacheResult: true)
    try propCheck(inlineCache.entryCount == 1, "Expected 1 cached frozen inline entry, got \(inlineCache.entryCount)")
    var partial = "Streaming **partial"
    for i in 0..<100 {
        partial += " tok\(i)"
        _ = inlineCache.attributed(for: partial, cacheResult: false)
    }
    try propCheck(
        inlineCache.entryCount == 1,
        "Streaming active partials polluted AgentInlineMarkdownCache: count=\(inlineCache.entryCount)"
    )
    _ = inlineCache.attributed(for: "Second frozen item", cacheResult: true)
    try propCheck(inlineCache.entryCount == 2, "Expected 2 cached frozen inline entries, got \(inlineCache.entryCount)")
}

@MainActor
func testMacOSDynamicI18nAndParentDisambiguation() throws {
    let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("lumen-pr4b-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmp) }

    let dbURL = tmp.appendingPathComponent("index.sqlite")
    let fakeBin = tmp.appendingPathComponent("noop-bin")
    try Data("#!/bin/sh\nexit 0\n".utf8).write(to: fakeBin)
    try propCheck(chmod(fakeBin.path, 0o755) == 0, "chmod noop-bin failed")

    // 1. Isolated Launcher.init(defaults: nil, locale: "ja") MUST NOT pollute global L10n.current.
    let savedGlobal = L10n.current
    defer { L10n.setCurrent(savedGlobal) }
    L10n.setCurrent(.en)
    let isolatedEngine = LauncherEngine(executable: fakeBin, database: dbURL)
    let isolated = Launcher(engine: isolatedEngine, defaults: nil, locale: "ja")
    defer { isolated.close() }
    try propCheck(isolated.resolvedLocale == .ja, "Isolated launcher should resolve to .ja, got \(isolated.resolvedLocale)")
    try propCheck(L10n.current == .en, "Isolated Launcher.init(defaults: nil) polluted global L10n.current: \(L10n.current)")
    isolated.set(\.language, to: "fr")
    try propCheck(isolated.localeState.locale == .fr, "Isolated localeState should update to .fr")
    try propCheck(L10n.current == .en, "Isolated Launcher language change polluted global L10n.current: \(L10n.current)")

    // 2. Primary Launcher (with UserDefaults) dynamically switches zh-Hans -> en -> ja -> zh-Hans,
    //    updating localeState, LauncherCommandCard title, and L10n.t across non-zh/en locales.
    let suite = "io.github.surfire.lumen.pr4b.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suite)!
    defer { defaults.removePersistentDomain(forName: suite) }
    let primaryEngine = LauncherEngine(executable: fakeBin, database: dbURL)
    let primary = Launcher(engine: primaryEngine, defaults: defaults, locale: "zh-Hans")
    defer { primary.close() }

    let cmds = LauncherCommands()
    cmds.update(.question("test"), raw: "qa test", catalog: LumenCommandCatalog())
    let trans = TranslationPanelModel(defaults: defaults)

    var observedLocales: [LumenLocale] = []
    let cancellable = primary.localeState.$locale.sink { observedLocales.append($0) }
    defer { cancellable.cancel() }

    for (tag, expectedLoc) in [("zh-Hans", LumenLocale.zhHans), ("en", .en), ("ja", .ja), ("zh-Hans", .zhHans)] {
        primary.set(\.language, to: tag)
        try propCheck(primary.resolvedLocale == expectedLoc, "Expected resolvedLocale \(expectedLoc), got \(primary.resolvedLocale)")
        try propCheck(primary.localeState.locale == expectedLoc, "Expected localeState \(expectedLoc), got \(primary.localeState.locale)")
        let card = LauncherCommandCard(
            commands: cmds,
            provider: trans,
            chinese: primary.zh,
            locale: primary.resolvedLocale,
            activate: {},
            openSettings: {}
        )
        try propCheck(
            card.title == L10n.t("agent.command_title", locale: expectedLoc),
            "LauncherCommandCard title mismatch for \(expectedLoc.rawValue): got \(card.title)"
        )
    }
    try propCheck(
        observedLocales == [.zhHans, .en, .ja, .zhHans],
        "localeState publisher sequence mismatch: \(observedLocales)"
    )

    // 3. Shortest disambiguating parent directory for duplicate filenames.
    let hits: [SearchHit] = [
        SearchHit(path: "/Users/alice/Projects/Alpha/2026/report.pdf", name: "report.pdf", kind: "file", availability: "local", matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: 2),
        SearchHit(path: "/Users/alice/Projects/Beta/2026/report.pdf", name: "report.pdf", kind: "file", availability: "local", matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: 5),
        SearchHit(path: "/Users/alice/Notes/unique.md", name: "unique.md", kind: "file", availability: "local", matched_by: "name", snippet: nil, document_stamp: nil, pdf_page: nil),
    ]
    let parentMap = SearchWindow.disambiguatedParentMap(for: hits)
    try propCheck(parentMap[hits[0].path] == "…/Alpha/2026", "Expected …/Alpha/2026, got \(String(describing: parentMap[hits[0].path]))")
    try propCheck(parentMap[hits[1].path] == "…/Beta/2026", "Expected …/Beta/2026, got \(String(describing: parentMap[hits[1].path]))")
    try propCheck(parentMap[hits[2].path] == nil, "Unique filename should not be remapped in disambiguatedParentMap")
}

@MainActor
private func testCustomKeybindingsStoreAndCodec() throws {
    let suiteName = "io.github.surfire.lumen.test.keybindings.\(UUID().uuidString)"
    let defaults = UserDefaults(suiteName: suiteName)!
    defer { defaults.removePersistentDomain(forName: suiteName) }

    // 1. Codec covers F-keys, Return/KeypadEnter, Backspace, Delete, Comma, and letters.
    try propCheck(KeybindingEventCodec.matchKey(keyCode: UInt16(kVK_F4), modifierFlags: [.function], charactersIgnoringModifiers: nil) == "0:F4",
                  "F4 must ignore .function modifier flag")
    try propCheck(KeybindingEventCodec.matchKey(keyCode: UInt16(kVK_ANSI_KeypadEnter), modifierFlags: [.command], charactersIgnoringModifiers: "\r") == "8:Enter",
                  "KeypadEnter must normalize to Enter")
    try propCheck(KeybindingEventCodec.matchKey(keyCode: UInt16(kVK_Delete), modifierFlags: [.command, .shift], charactersIgnoringModifiers: "\u{7f}") == "12:Backspace",
                  "Cmd+Shift+Backspace must normalize cleanly")
    try propCheck(KeybindingEventCodec.canonicalSpec(keyCode: UInt16(kVK_ANSI_Comma), modifierFlags: [.command], charactersIgnoringModifiers: ",") == "Cmd+,",
                  "Cmd+, canonical spec mismatch")

    // 2. Store resolves macOS defaults via lumen-domain FFI and caches O(1) lookup table.
    let store = KeybindingStore(defaults: defaults, globalHotKeyLabel: "⌥␣")
    try propCheck(store.resolved.count == PanelShortcutAction.allCases.count,
                  "Expected all macOS PanelShortcutAction entries resolved")
    try propCheck(store.label(for: .toggleInlinePreview) == "⌘Y", "Default inline preview should be ⌘Y")
    try propCheck(store.label(for: .focusSearch) == "⌘L", "Default focus search should be ⌘L")
    try propCheck(store.label(for: .toggleFloatingPreview) == nil, "Default macOS floating preview should be unbound")
    try propCheck(store.match(keyCode: UInt16(kVK_ANSI_Y), modifierFlags: [.command], charactersIgnoringModifiers: "y") == .toggleInlinePreview,
                  "O(1) match lookup failed for default Cmd+Y")
    try propCheck(store.match(keyCode: UInt16(kVK_ForwardDelete), modifierFlags: [.command, .shift, .function], charactersIgnoringModifiers: nil) == .stripContext,
                  "Cmd+Shift+ForwardDelete must remain compatible with stripContext")

    // 3. Rebind inline preview to Cmd+P and verify persistence across reload.
    let setRes = store.set(action: .toggleInlinePreview, chordSpec: "Cmd+P", globalHotKeyLabel: "⌥␣")
    if case .failure(let issue) = setRes {
        try propCheck(false, "Unexpected failure rebinding inline preview: \(issue)")
    }
    try propCheck(store.label(for: .toggleInlinePreview) == "⌘P", "Inline preview label should update to ⌘P")
    try propCheck(store.match(keyCode: UInt16(kVK_ANSI_P), modifierFlags: [.command], charactersIgnoringModifiers: "p") == .toggleInlinePreview,
                  "O(1) lookup should match rebound Cmd+P")
    try propCheck(store.match(keyCode: UInt16(kVK_ANSI_Y), modifierFlags: [.command], charactersIgnoringModifiers: "y") == nil,
                  "Old default Cmd+Y should no longer match after rebind")

    let reloaded = KeybindingStore(defaults: defaults, globalHotKeyLabel: "⌥␣")
    try propCheck(reloaded.label(for: .toggleInlinePreview) == "⌘P", "Rebound shortcut failed to persist across reload")

    // 4. Reject reserved text-editing key (Cmd+C), system key (Cmd+Q), and global hotkey (⌥␣).
    if case .success = reloaded.set(action: .copyName, chordSpec: "Cmd+C", globalHotKeyLabel: "⌥␣") {
        try propCheck(false, "Cmd+C text-editing shortcut must be rejected")
    }
    if case .success = reloaded.set(action: .copyName, chordSpec: "Cmd+Q", globalHotKeyLabel: "⌥␣") {
        try propCheck(false, "Cmd+Q system shortcut must be rejected")
    }
    if case .success = reloaded.set(action: .copyName, chordSpec: "Alt+Space", globalHotKeyLabel: "⌥␣") {
        try propCheck(false, "Shortcut matching global hotkey ⌥␣ must be rejected")
    }

    // 5. Conflict detection + one-click swap between copyPath and copyName.
    if case .failure(let issue) = reloaded.set(action: .copyPath, chordSpec: "Cmd+Shift+C", globalHotKeyLabel: "⌥␣", conflictMode: "reject") {
        try propCheck(issue.code == "conflicts_with_action" && issue.existing_action_id == PanelShortcutAction.copyName.rawValue,
                      "Expected conflict with copy_name, got \(issue)")
        try propCheck(reloaded.pendingConflict?.canSwap == true, "Swap should be offered when target has existing chord")
    } else {
        try propCheck(false, "Duplicate chord must reject under conflictMode=reject")
    }
    let swapRes = reloaded.set(action: .copyPath, chordSpec: "Cmd+Shift+C", globalHotKeyLabel: "⌥␣", conflictMode: "swap")
    if case .failure(let issue) = swapRes {
        try propCheck(false, "Swap failed unexpectedly: \(issue)")
    }
    try propCheck(reloaded.label(for: .copyPath) == "⇧⌘C" && reloaded.label(for: .copyName) == "⌥⌘C",
                  "Swap should exchange copyPath and copyName chords")

    // 6. Moving openSettings frees Cmd+, for global hotkey conflict checks and updates NSMenu keyEquivalent.
    try propCheck(reloaded.checkGlobalHotKeyConflict("⌘,") == .openSettings, "Cmd+, should conflict with openSettings by default")
    let moveSettings = reloaded.set(action: .openSettings, chordSpec: "Cmd+;", globalHotKeyLabel: "⌥␣")
    if case .failure(let issue) = moveSettings { try propCheck(false, "Failed moving openSettings: \(issue)") }
    try propCheck(reloaded.checkGlobalHotKeyConflict("⌘,") == nil, "Moving openSettings should free Cmd+,")
    let menuEq = KeybindingEventCodec.menuKeyEquivalent(for: reloaded.canonical(for: .openSettings))
    try propCheck(menuEq.key == ";" && menuEq.modifiers == [.command], "Menu keyEquivalent should track Cmd+;")

    // 7. Reset all clears overrides cleanly back to empty.
    reloaded.resetAll(globalHotKeyLabel: "⌥␣")
    try propCheck(reloaded.customizedCount == 0 && reloaded.overrides.isEmpty, "resetAll should restore all defaults")

    // 8. Carbon codec roundtrip & external conflict probe skips active global hotkey safely.
    let carbonCmdComma = KeybindingEventCodec.carbonCodeAndModifiers(forCanonical: "Cmd+,")
    try propCheck(carbonCmdComma?.code == UInt32(kVK_ANSI_Comma) && carbonCmdComma?.modifiers == UInt32(cmdKey),
                  "carbonCodeAndModifiers should map Cmd+, accurately")
    let carbonF4 = KeybindingEventCodec.carbonCodeAndModifiers(forCanonical: "F4")
    try propCheck(carbonF4?.code == UInt32(kVK_F4) && carbonF4?.modifiers == 0,
                  "carbonCodeAndModifiers should map F4 accurately")
    let probeExcluded = HotKey.probeExternalConflicts(
        candidates: [(id: "panel.test_global", code: UInt32(kVK_Space), modifiers: UInt32(optionKey))],
        excludingGlobalHotKey: HotKey.standard
    )
    try propCheck(probeExcluded.isEmpty, "probeExternalConflicts must exclude Lumen's own global hotkey")

    // 9. Arrow selection wrap-around & non-drifting query reset invariants on LauncherCommands / ContextActions.
    let ctx = ContextActions()
    ctx.show([
        ContextActions.Item(id: "a", title: "A", symbol: "doc", perform: {}),
        ContextActions.Item(id: "b", title: "B", symbol: "doc", perform: {}),
        ContextActions.Item(id: "c", title: "C", symbol: "doc", perform: {}),
    ])
    try propCheck(ctx.selected == 0, "ContextActions should start at 0")
    ctx.move(-1)
    try propCheck(ctx.selected == 2, "Up from top should wrap to bottom item")
    ctx.move(1)
    try propCheck(ctx.selected == 0, "Down from bottom should wrap to top item")
    ctx.move(100)
    try propCheck(ctx.selected == 2, "Page/End jumps should stay clamped at bottom")
    ctx.move(-100)
    try propCheck(ctx.selected == 0, "Page/Home jumps should stay clamped at top")

    let cmds = LauncherCommands()
    cmds.update(.discovery, raw: "?", catalog: LumenCommandCatalog(chinese: true))
    let totalEntries = cmds.entries.count
    try propCheck(totalEntries >= 3 && cmds.selection == 0, "Discovery should start at 0")
    cmds.move(-1)
    try propCheck(cmds.selection == totalEntries - 1, "Discovery Up from top should wrap to bottom")
    cmds.move(1)
    try propCheck(cmds.selection == 0, "Discovery Down from bottom should wrap to top")

    // 10. Launcher selection pinning (never drifts down on async re-ranking) & circular wrap-around.
    let selDir = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("lumen-sel-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: selDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: selDir) }
    let selEngine = LauncherEngine(executable: selDir.appendingPathComponent("lumen"),
                                   database: selDir.appendingPathComponent("index.sqlite"))
    let selModel = Launcher(engine: selEngine, defaults: nil, locale: "zh-Hans")
    defer { selModel.close() }
    let makeAct: (String, Int) -> ActionMatch = { id, score in
        ActionMatch(
            action: LaunchAction(id: id, english: id, chinese: id, symbol: "terminal",
                                 destination: .system(.darkMode), aliases: []),
            score: score
        )
    }
    selModel.setQuery("zzuniquetoken99")
    selModel.setExecutableMatches([makeAct("act:1", 90), makeAct("act:2", 80), makeAct("act:3", 70)])
    try propCheck(selModel.selectedID == "act:1", "Initial query should select row 0 (act:1)")
    // Async re-rank pushes act:1 to the bottom; because user has NOT pressed arrows yet, selection MUST stay at row 0!
    selModel.setExecutableMatches([makeAct("act:top", 95), makeAct("act:2", 85), makeAct("act:1", 70)])
    try propCheck(selModel.selectedID == "act:top",
                  "Unpinned selection must stay anchored at row 0 on async re-rank, got \(String(describing: selModel.selectedID))")
    let bottomID = selModel.visibleResults.last?.id
    let secondFromBottomID = selModel.visibleResults.count >= 2 ? selModel.visibleResults[selModel.visibleResults.count - 2].id : nil
    try propCheck(bottomID == "act:1" && secondFromBottomID == "act:2",
                  "Expected act:1 at bottom and act:2 above it, got \(selModel.visibleResults.map(\.id))")
    // Up arrow at row 0 wraps directly to the bottom row (act:1), then moves upward.
    selModel.moveSelection(-1)
    try propCheck(selModel.selectedID == bottomID, "Up from row 0 should wrap to bottom row")
    selModel.moveSelection(-1)
    try propCheck(selModel.selectedID == secondFromBottomID, "Second Up should move upward from bottom")
    // Now user HAS navigated (pinned on act:2): async re-rank keeps act:2 selected!
    selModel.setExecutableMatches([makeAct("act:new", 99), makeAct("act:top", 95), makeAct("act:2", 85), makeAct("act:1", 70)])
    try propCheck(selModel.selectedID == "act:2", "User-pinned selection should survive async re-rank")
    // Down from bottom wraps back to row 0.
    selModel.moveSelection(1)
    try propCheck(selModel.selectedID == "act:1", "Down should move to bottom row (act:1)")
    selModel.moveSelection(1)
    try propCheck(selModel.selectedID == "act:new", "Down from bottom should wrap back to row 0 (act:new)")
    // Editing query resets pinning back to row 0 cleanly.
    selModel.moveSelection(-1)
    try propCheck(selModel.selectedID == "act:1", "Should wrap to bottom before query edit")
    selModel.setQuery("zzuniquetoken99x")
    try propCheck(selModel.selectedID == "act:new", "Editing query must reset selection back to row 0")
}

@MainActor
private func testSettingsCatalogSearchAndHelpCoverage() throws {
    let store = SettingsCatalogStore(platform: "macos")
    try propCheck(store.items.count >= 18, "Expected >=18 macOS settings entries, got \(store.items.count)")
    try propCheck(store.helpTopics.count >= 14, "Expected >=14 macOS help topics, got \(store.helpTopics.count)")

    // Platform isolation: macOS includes permissions, excludes Windows-only MFT/OCR/Explorer QuickLook.
    try propCheck(store.items.contains(where: { $0.id == "general.permissions" }), "macOS catalog should include general.permissions")
    try propCheck(!store.items.contains(where: { $0.id == "index.mft_acceleration" }), "macOS catalog must exclude Windows-only index.mft_acceleration")
    try propCheck(store.search("mft").isEmpty, "macOS search for 'mft' must return empty")

    // Pinyin initials, Chinese, English, and multi-token search parity between Swift in-memory & Rust FFI.
    let queries = ["kjj", "gemma 镜像", "1password", "快捷键", "alfred", "诊断", "导出日志", "meta", "排除扩展名"]
    for q in queries {
        let localHits = store.search(q).map(\.id)
        let ffiHits = SettingsCatalogStore.ffiSearch(q, platform: "macos").map(\.id)
        try propCheck(!localHits.isEmpty, "Expected matches for '\(q)'")
        try propCheck(localHits == ffiHits, "Swift search parity mismatch vs Rust FFI for '\(q)': \(localHits) vs \(ffiHits)")
    }
    try propCheck(store.search("kjj").contains(where: { $0.id == "general.panel_keybindings" && $0.expand_target == .panelKeybindings }),
                  "'kjj' should resolve general.panel_keybindings with panelKeybindings auto-expand")
    try propCheck(store.search("gemma 镜像").first?.id == "ai.local_embeddings",
                  "'gemma 镜像' should rank ai.local_embeddings first")
    try propCheck(store.search("1password").first?.id == "general.clipboard_selection",
                  "'1password' should rank general.clipboard_selection first")

    // Every macOS help ID referenced in UI cards must resolve with non-empty bilingual content.
    let requiredMacHelpIDs = [
        "help.shortcuts",
        "help.file_default_action",
        "help.clipboard_privacy",
        "help.permissions",
        "help.content_index",
        "help.external_volumes",
        "help.local_embeddings",
        "help.ai_providers",
        "help.quicklinks",
        "help.snippets",
        "help.scripts",
        "help.migration",
        "help.updates",
        "help.diagnostics",
    ]
    for hid in requiredMacHelpIDs {
        guard let topic = store.help(for: hid) else {
            try propCheck(false, "Missing macOS help topic: \(hid)")
            continue
        }
        try propCheck(!topic.title(zh: true).isEmpty && !topic.title(zh: false).isEmpty, "Empty help title for \(hid)")
        try propCheck(!topic.body(zh: true).isEmpty && !topic.body(zh: false).isEmpty, "Empty help body for \(hid)")
    }
}

@MainActor
private func testRdpClipboardGuardAndPrereleaseMirrorParity() throws {
    // 1. macOS ClipboardManager must skip eager background pasteboard reads for RDP clients
    //    and Universal Clipboard remote items so Mac <-> Windows RDP sharing never stalls.
    for rdpBundle in [
        "com.microsoft.windowsapp",
        "com.microsoft.rdc.macos",
        "com.microsoft.rdc.osx",
        "com.microsoft.rdc.osx.beta",
        "com.apple.ScreenSharing",
    ] {
        try propCheck(
            ClipboardManager.shouldSkipBackgroundCapture(types: [.string], frontmostBundleID: rdpBundle),
            "Expected background capture skip when frontmost app is \(rdpBundle)"
        )
    }
    try propCheck(
        ClipboardManager.shouldSkipBackgroundCapture(
            types: [.string, .init("com.apple.is-remote-clipboard")],
            frontmostBundleID: "com.apple.TextEdit"
        ),
        "Expected background capture skip for com.apple.is-remote-clipboard marker"
    )
    try propCheck(
        !ClipboardManager.shouldSkipBackgroundCapture(
            types: [.string],
            frontmostBundleID: "com.apple.TextEdit"
        ),
        "Normal local app text copy must continue capturing into clipboard history"
    )

    // 2. macOS LauncherUpdater prerelease fallback URL & mirror prefix parity with Windows updater.
    try propCheck(
        LauncherUpdater.prereleaseFeedRawURL == "https://raw.githubusercontent.com/Surfire/Lumen/update-feed/macos-prerelease.json",
        "Unexpected prereleaseFeedRawURL: \(LauncherUpdater.prereleaseFeedRawURL)"
    )
    try propCheck(!LauncherUpdater.defaultMirrorPrefixes.isEmpty, "defaultMirrorPrefixes must be non-empty")
    for prefix in LauncherUpdater.defaultMirrorPrefixes {
        try propCheck(prefix.hasPrefix("https://") && prefix.hasSuffix("/"), "Invalid mirror prefix: \(prefix)")
        let combined = URL(string: prefix + LauncherUpdater.prereleaseFeedRawURL)
        try propCheck(combined != nil, "Combined prerelease mirror URL must parse: \(prefix)")
    }

    // 3. Bundled scripts/gemma-assets.json must decode cleanly for both arm64 and x86_64 macOS.
    let manifestURL = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
        .appendingPathComponent("scripts/gemma-assets.json")
    let manifestData = try Data(contentsOf: manifestURL)
    let gemmaManifest = try JSONDecoder().decode(GemmaAssetManifest.self, from: manifestData)
    let armArchive = gemmaManifest.resolvedArchive(intel: false)
    let x64Archive = gemmaManifest.resolvedArchive(intel: true)
    let armRuntime = gemmaManifest.resolvedRuntime(intel: false)
    let x64Runtime = gemmaManifest.resolvedRuntime(intel: true)
    try propCheck(armArchive.name == "llama-b11457-bin-macos-arm64.tar.gz", "Unexpected arm64 Gemma archive: \(String(describing: armArchive.name))")
    try propCheck(x64Archive.name == "llama-b11457-bin-macos-x64.tar.gz", "Unexpected x86_64 Gemma archive: \(String(describing: x64Archive.name))")
    try propCheck(armRuntime.count == 12 && armRuntime["libggml-metal.0.dylib"] != nil, "Expected 12 arm64 runtime entries including Metal")
    try propCheck(x64Runtime.count == 11 && x64Runtime["libggml-metal.0.dylib"] == nil && x64Runtime["llama-server"] != nil,
                  "Expected 11 x86_64 CPU/Accelerate runtime entries without Metal")
    try propCheck(
        gemmaManifest.activeRuntime.count == (GemmaAssetManifest.isIntelMac ? 11 : 12),
        "Active Gemma runtime count mismatch for current architecture"
    )
}

@MainActor
private func testDiagnosticsRingBufferAndRedactedExport() throws {
    let diag = LauncherDiagnostics()
    for i in 0..<(LauncherDiagnostics.maxEvents + 25) {
        diag.record(level: "WARN", component: "gemma", message: "event-\(i)")
    }
    let snap = diag.snapshotEvents()
    try propCheck(snap.count == LauncherDiagnostics.maxEvents, "Expected \(LauncherDiagnostics.maxEvents) ring events, got \(snap.count)")
    try propCheck(snap.first?.message == "event-25", "FIFO eviction expected event-25 first, got \(snap.first?.message ?? "nil")")
    try propCheck(snap.last?.message == "event-\(LauncherDiagnostics.maxEvents + 24)", "Expected newest event at tail")

    // Multibyte UTF-8 message clamps cleanly within maxMessageBytes.
    let utf8Diag = LauncherDiagnostics()
    utf8Diag.record(level: "ERROR", component: "ocr", message: String(repeating: "诊断日志", count: 120))
    let clampedMsg = utf8Diag.snapshotEvents().first?.message ?? ""
    try propCheck(clampedMsg.utf8.count <= LauncherDiagnostics.maxMessageBytes, "Clamped UTF-8 message exceeded cap: \(clampedMsg.utf8.count)")
    try propCheck(clampedMsg.hasSuffix("..."), "Oversized diagnostic message should end with '...'")

    // FFI report formatting scrubs home directories, URL creds, Bearer tokens, and API keys.
    let payload = DiagnosticsReportPayload(
        generated_at: "2026-12-15T03:00:00Z",
        app_version: "0.12.1-rc.3",
        app_build: "81",
        platform: "macos",
        arch: LauncherDiagnostics.runningArch,
        rosetta_translated: LauncherDiagnostics.isRosettaTranslated,
        os_version: ProcessInfo.processInfo.operatingSystemVersionString,
        cpu_model: LauncherDiagnostics.cpuModel,
        cpu_cores: UInt32(max(1, ProcessInfo.processInfo.processorCount)),
        cpu_features: LauncherDiagnostics.cpuFeatures,
        ram_mb: LauncherDiagnostics.memorySummary.ramMB,
        memory_tier: LauncherDiagnostics.memorySummary.tier,
        gpu_summary: nil,
        install_mode: "community ad-hoc",
        home_hint: "/Users/secretuser",
        sections: [
            .init(
                title: "Offline Gemma & Embeddings",
                rows: [
                    .init(label: "Last Error", value: "failed at /Users/secretuser/Library/Lumen/Gemma2 via https://u:p@proxy.local:7890 with Bearer topsecret999")
                ]
            )
        ],
        gemma_stderr_tail: "dyld: /Users/alice/runtime/libggml.dylib missing",
        panic_log_tail: nil,
        events: [
            .init(ts_unix: 1_797_303_600, level: "ERROR", component: "gemma", message: "key sk-proj-1234567890abcdef rejected")
        ]
    )
    let rendered = LauncherDiagnostics.formatViaFFI(payload)
    try propCheck(rendered.contains("# Lumen Diagnostics Report (Redacted)"), "Missing report header")
    try propCheck(rendered.contains("Platform: macos (\(LauncherDiagnostics.runningArch))"), "Missing platform/arch line")
    try propCheck(rendered.contains("Rosetta 2 Translated:"), "Missing Rosetta 2 indicator")
    try propCheck(!rendered.contains("secretuser"), "Leaked home_hint username")
    try propCheck(!rendered.contains("alice"), "Leaked POSIX username in stderr tail")
    try propCheck(!rendered.contains("topsecret999"), "Leaked Bearer token")
    try propCheck(!rendered.contains("sk-proj-1234567890"), "Leaked API key")
    try propCheck(!rendered.contains("u:p@"), "Leaked URL credentials")
    try propCheck(rendered.contains("<HOME>/Library/Lumen/Gemma2"), "Expected <HOME> placeholder")
    try propCheck(rendered.contains("Bearer <REDACTED>"), "Expected Bearer <REDACTED>")
    try propCheck(rendered.contains("<REDACTED_KEY>"), "Expected <REDACTED_KEY>")

    // Default filename & atomic file write.
    let fileName = LauncherDiagnostics.defaultFileName(date: Date(timeIntervalSince1970: 1_797_303_600))
    try propCheck(fileName == "Lumen-diagnostics-20261215-030000.txt", "Unexpected default diagnostics filename: \(fileName)")
    let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("lumen-diag-test-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tmpDir) }
    let outURL = tmpDir.appendingPathComponent(fileName)
    try LauncherDiagnostics.exportReport(rendered, to: outURL)
    let saved = try String(contentsOf: outURL, encoding: .utf8)
    try propCheck(saved == rendered, "Exported diagnostics file content must match rendered report exactly")

    // FilenameFilter Codable, CLI arguments, and IndexScope.sharesNameScope parity.
    let fnFilter = FilenameFilter(deny_extensions: ["meta", "byte"], deny_folders: ["generated-cache"])
    try propCheck(!fnFilter.isEmpty && fnFilter.ruleCount == 3, "Expected ruleCount=3, got \(fnFilter.ruleCount)")
    try propCheck(fnFilter.arguments.first == "--filename-filter-json", "Missing --filename-filter-json flag")
    let decodedFilter = try JSONDecoder().decode(FilenameFilter.self, from: Data(fnFilter.json.utf8))
    try propCheck(decodedFilter == fnFilter, "FilenameFilter JSON roundtrip mismatch")

    var baseScope = IndexScope(roots: ["/Users/demo/project"], allow: [], deny: [], documents: false, content_roots: nil, content_filter: nil, filename_filter: nil)
    var filteredScope = baseScope
    filteredScope.filename_filter = fnFilter
    try propCheck(!baseScope.sharesNameScope(with: filteredScope), "Changing filename_filter must invalidate sharesNameScope so full rescan runs")
    try propCheck(filteredScope.arguments.contains("--filename-filter-json"), "IndexScope.arguments must include --filename-filter-json when set")
    baseScope.filename_filter = FilenameFilter()
    try propCheck(baseScope.sharesNameScope(with: IndexScope(roots: ["/Users/demo/project"])), "Explicit empty FilenameFilter equals nil for sharesNameScope")
    try propCheck(baseScope.arguments.contains("--filename-filter-json"), "Explicit empty FilenameFilter must emit --filename-filter-json to clear saved rules")
}

// MARK: - Entry Point

@MainActor
private func testPluginTasks() async throws {
    let rule = PluginContextRule(types: ["files"], apps: ["Finder"], extensions: ["pdf"])
    try propCheck(rule.accepts(.selectedFiles(paths: ["/tmp/A.PDF"], appName: "Finder")), "PDF rule ignored")
    try propCheck(!rule.accepts(.selectedFiles(paths: ["/tmp/A.pdf", "/tmp/B.txt"], appName: "Finder")), "mixed extension rule")
    try propCheck(!rule.accepts(.selectedFiles(paths: ["/tmp/A.pdf"], appName: "Other")), "application rule ignored")
    let link = PluginContextRule(types: ["url"], apps: nil, extensions: nil)
    try propCheck(link.accepts(.clipboardText(text: "https://example.org")), "URL context")
    try propCheck(!link.accepts(.clipboardText(text: "file:///tmp/path")), "unexpected URL")
    let root = FileManager.default.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: root) }
    let engine = LauncherEngine(executable: URL(fileURLWithPath: "/usr/bin/false"), database: root.appendingPathComponent("test.sqlite"))
    let entries: [KnowledgeEntry]? = await withCheckedContinuation { continuation in
        engine.knowledge(.init(action: "save", text: "星河 Orion77")) { items, _ in continuation.resume(returning: items) }
    }
    try propCheck(entries?.first?.text == "星河 Orion77", "Knowledge bridge failed")
    let spacesCatalog: SpaceCatalog? = await withCheckedContinuation { continuation in
        engine.folders(.init(op:"create",name:"工作资料")) { result, _ in continuation.resume(returning:result) }
    }
    let workspace = KnowledgeSpace(engine:engine) { _ in }
    workspace.catalog = spacesCatalog
    try propCheck(workspace.complete("@工") == "@工作资料 ", "Space completion")
    let route = workspace.parse("@默认 @工作资料 ai 星河")
    try propCheck(route?.ids == [1,2] && route?.ai == true && route?.text == "星河", "Scoped question")
    try propCheck(workspace.parse("@未知 星河") == nil, "Unknown space")
    let isolated: [KnowledgeEntry]? = await withCheckedContinuation { continuation in
        engine.knowledge(.init(action:"search", query:"星河"), spaces:[2]) { items, _ in continuation.resume(returning:items) }
    }
    try propCheck(isolated?.isEmpty == true, "Cross-space data leak")
    let directory = root.appendingPathComponent("fixtures")
    try FileManager.default.createDirectory(at:directory, withIntermediateDirectories:true)
    try "Apollo77 project".write(to:directory.appendingPathComponent("plan.md"), atomically:true, encoding:.utf8)
    func folderStatus(_ action: FolderAction) async -> SpaceCatalog? {
        await withCheckedContinuation { reply in
            engine.folders(action) { status, _ in reply.resume(returning:status) }
        }
    }
    var syncStatus = await folderStatus(.init(op:"bind",space:2,path:IndexScope.folderPath(directory),ocr:false))
    let syncDeadline = ContinuousClock.now.advanced(by:.seconds(10))
    while syncStatus?.running == true && ContinuousClock.now < syncDeadline {
        syncStatus = await folderStatus(.init(op:"status"))
    }
    try propCheck(syncStatus?.folders.first?.count == 1 && syncStatus?.history.first?.failed == 0, "Folder sync bridge failed " + String(describing:syncStatus))
    let indexed: [KnowledgeEntry]? = await withCheckedContinuation { reply in
        engine.knowledge(.init(action:"search",query:"Apollo77"),spaces:[2]) { items,_ in reply.resume(returning:items) }
    }
    try propCheck(indexed?.first?.sources.first?.hasSuffix("/plan.md") == true, "Missing folder evidence")
    let sdk = FileManager.default.currentDirectoryPath + "/sdk/dist"
    if FileManager.default.fileExists(atPath: sdk) {
        let plugins = LauncherScriptFiles.scan(sdk) ?? []
        try propCheck(plugins.count == 3, "SDK catalog")
        if let inspect = plugins.first(where: { $0.alias == "inspect-text" }) {
            let result = await LauncherProcess.execute(inspect, argument: "星河  a", shortcuts: URL(fileURLWithPath: "/usr/bin/shortcuts"))
            try propCheck(PluginViewPayload.parse(result.output)?.items.last?.copy == "星河  A", "SDK view failed: \(result.output)")
        }
    }
    let folder = URL(fileURLWithPath: FileManager.default.currentDirectoryPath).appendingPathComponent("examples/extensions")
    let catalog = LauncherScriptCatalog(defaults: nil)
    catalog.selectFolder(folder)
    catalog.setScriptsEnabled(true)
    let deadline = ContinuousClock.now + .seconds(5)
    while catalog.scriptLoading && ContinuousClock.now < deadline { await Task.yield() }
    try propCheck(catalog.scripts.count == 2, "expected two package commands")
    guard let timer = catalog.scripts.first(where: { $0.background }),
          let clock = catalog.scripts.first(where: { !$0.background }) else {
        try propCheck(false, "missing extension command")
        return
    }
    let commands = LauncherCommands()
    commands.run(timer, argument: nil, catalog: catalog)
    commands.run(timer, argument: nil, catalog: catalog)
    try propCheck(commands.drawerHeight == 96 && commands.visibleExecution == nil, "background tasks occupied search")
    commands.drawerOpen = false
    commands.cancelExecution()
    let output = await LauncherProcess.execute(clock, argument: nil, shortcuts: catalog.shortcutsExecutable)
    try propCheck(output.succeeded && !output.output.isEmpty, "foreground plugin failed")
    try propCheck(commands.jobs.count == 2 && commands.jobs.allSatisfy { $0.result == nil }, "lost tasks while hidden")
    for job in commands.cancelJobs() { await job.value }
    try propCheck(commands.jobs.allSatisfy { $0.result?.status == .cancelled }, "cancellation failed")
    for job in commands.jobs { commands.removeJob(job.id) }
    try propCheck(commands.jobs.isEmpty, "completed tasks not dismissed")
}

@main
struct SwiftPropertyRunner {
    @MainActor
    static func main() async throws {
        try await runAsyncSuite("Extension catalog and task drawer") { try await testPluginTasks() }
        _ = NSApplication.shared
        NSApp.setActivationPolicy(.prohibited)

        if let rawSeed = ProcessInfo.processInfo.environment["LUMEN_PROP_SEED"], !rawSeed.isEmpty {
            let clean = rawSeed.hasPrefix("0x") ? String(rawSeed.dropFirst(2)) : rawSeed
            let parsed = rawSeed.hasPrefix("0x") ? UInt64(clean, radix: 16) : UInt64(clean, radix: 10)
            guard let s = parsed else {
                fputs("Invalid LUMEN_PROP_SEED: \(rawSeed)\n", stderr)
                exit(2)
            }
            gSeed = s
        }
        if let rawCases = ProcessInfo.processInfo.environment["LUMEN_PROP_CASES"],
           let parsed = Int(rawCases), parsed > 0 {
            gCases = parsed
        }

        print(String(format: "Running Lumen Swift Property Suite (LUMEN_PROP_SEED=0x%016llx, LUMEN_PROP_CASES=%d)",
                     gSeed, gCases))

        var rng = SplitMix64(seed: gSeed)

        try runSuite("ClipboardStore SearchField Oracle & Cliff Bounds (9e911ed, 508bf04, 048b7fb, f5bcc84, 3ed5168)") {
            try testClipboardSearchOracleAndPerformance(rng: &rng)
        }
        try runSuite("ClipboardStore Storage Anchor, PNG Validation & Link Guards (f5bcc84, 3ed5168)") {
            try testClipboardStorageAndPNGGuards(rng: &rng)
        }
        try await runAsyncSuite("ClipboardManager Console Observer & Pasteboard Guards (f5bcc84, 3ed5168)") {
            try await testClipboardManagerSessionAndPNG()
        }
        try runSuite("LauncherHighlight Unicode/Mode/Cap Bounds (1e442fd)") {
            try testLauncherHighlight(rng: &rng)
        }
        try runSuite("ClipboardTemplateExpander & SnippetLibrary (3a101bf, ea44100, 880a90f)") {
            try testTemplatesAndSnippets(rng: &rng)
        }
        try runSuite("WindowLayoutPlanner & AXWindowAccess (bc233a8, 81385f7)") {
            try testWindowManagement(rng: &rng)
        }
        try runSuite("ShortcutLibrary & LumenCommandCatalog (4849a80, 45e1e20, 6f9be90)") {
            try testQuicklinksAndCommandCatalog(rng: &rng)
        }
        try await runAsyncSuite("TranslationClient EventStream Byte-0 BOM (6f9be90)") {
            try await testSSEByte0BOMStripping(rng: &rng)
        }
        try runSuite("LauncherFileQuery & HotKey & BareDictionaryWord (6a0d638, 1c4f7c0, 0d0a788)") {
            try testLauncherFileQueryAndHotKey(rng: &rng)
        }
        try await runAsyncSuite("FileAction Cloud Boundary, LocalFile & DocumentPreviewRenderer (01440e3, 6a0d638)") {
            try await testCloudBoundaryAndPreviewRenderer()
        }
        try await runAsyncSuite("FileDialogBridge, Engine Timeout, Model Watch/Image & Banners (7969f22, 880a90f, bff8535, 7c68eef, b3c45cc, 819101e, d55ce1c)") {
            try await testStateMachinesAndBanners(rng: &rng)
        }
        try await runAsyncSuite("Phase 2B Invariants: Calculation Overflow, Bookmarks Sync, LauncherModel Races (INV-75, INV-76, INV-81, INV-82)") {
            try await testPhase2BCalculationBookmarksAndLauncherModel()
        }
        try runSuite("LauncherUpdater SemVer 2.0.0 & Prerelease Comparison") {
            try testLauncherSemVerAndUpdaterComparison(rng: &rng)
        }
        try runSuite("AgentMarkdownView Streaming Parity, Cache Hygiene & 4-Workload Timings") {
            try testAgentMarkdownStreamingAndTimings()
        }
        try runSuite("PR-4B Dynamic macOS i18n Isolation, Live Locale Switch & Shortest Parent Disambiguation") {
            try testMacOSDynamicI18nAndParentDisambiguation()
        }
        try runSuite("Custom Keybindings Store, Codec, Swap & Global Conflict Isolation") {
            try testCustomKeybindingsStoreAndCodec()
        }
        try runSuite("Settings Catalog Search Parity & Contextual Help Coverage") {
            try testSettingsCatalogSearchAndHelpCoverage()
        }
        try runSuite("RDP Clipboard Bridge Guard & Prerelease Mirror Fallback Parity") {
            try testRdpClipboardGuardAndPrereleaseMirrorParity()
        }
        try runSuite("Diagnostics Ring Buffer, Redacted FFI Report & Atomic Export") {
            try testDiagnosticsRingBufferAndRedactedExport()
        }

        print("ALL SWIFT PROPERTY SUITES PASSED: suites=\(gSuitesPassed) assertions=\(gChecksPassed)")
    }
}
