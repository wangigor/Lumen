import Darwin
import Foundation

struct RagCitationPayload: Codable, Equatable, Identifiable, Sendable {
    let index: Int
    let path: String
    let name: String
    let pdf_page: Int?
    let excerpt: String
    let matched_by: String
    var id: String { "\(index):\(path):\(pdf_page ?? 0)" }
}

struct RagContextPayload: Decodable, Equatable, Sendable {
    let citations: [RagCitationPayload]
    let prompt_context: String
    let skipped_cloud: Int
    let truncated: Bool
}

struct SearchHit: Decodable, Equatable, Identifiable {
    let path: String
    let name: String
    let kind: String
    let availability: String
    let matched_by: String
    let snippet: String?
    let document_stamp: String?
    let pdf_page: Int?

    init(
        path: String,
        name: String,
        kind: String,
        availability: String,
        matched_by: String,
        snippet: String?,
        document_stamp: String?,
        pdf_page: Int?
    ) {
        self.path = path
        self.name = name
        self.kind = kind
        self.availability = availability
        self.matched_by = matched_by
        self.snippet = snippet
        self.document_stamp = document_stamp
        self.pdf_page = pdf_page
    }

    var id: String { path }
    var isPlaceholder: Bool { availability == "placeholder" }
    var isResident: Bool { availability == "local" || availability == "provider_metadata_only" }
    var isLocal: Bool { isResident }
    var isCloudReference: Bool { availability == "placeholder" || availability == "provider_metadata_only" }
    var isImageMatch: Bool { matched_by == "image_embedding" }
    var isSemanticCandidate: Bool { matched_by == "semantic_candidate" }
    var isRelatedHit: Bool { isSemanticCandidate || isImageMatch }
    var hasPreview: Bool { isResident && snippet != nil }

    func mergingEvidence(from textHit: SearchHit) -> SearchHit {
        SearchHit(
            path: path,
            name: name,
            kind: kind,
            availability: availability,
            matched_by: matched_by,
            snippet: snippet ?? textHit.snippet,
            document_stamp: document_stamp ?? textHit.document_stamp,
            pdf_page: pdf_page ?? textHit.pdf_page
        )
    }

    func pathStamp() -> String? {
        Self.pathStamp(at: path, kind: kind, permitsDatalessLeaf: isCloudReference)
    }

    static func pathStamp(at path: String, kind: String, permitsDatalessLeaf: Bool = false) -> String? {
        pathAttributes(at: path, kind: kind, permitsDatalessLeaf: permitsDatalessLeaf).map(filesystemStamp)
    }

    static func existsOnDisk(at path: String, kind: String, permitsDatalessLeaf: Bool = false) -> Bool {
        statOnDisk(at: path, kind: kind, permitsDatalessLeaf: permitsDatalessLeaf) != nil
    }

    static func statOnDisk(at path: String, kind: String, permitsDatalessLeaf: Bool = false) -> stat? {
        guard path.hasPrefix("/"),
              !path.split(separator: "/").contains(where: { $0 == "." || $0 == ".." }) else { return nil }
        let policy = IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES
        let scope = IOPOL_SCOPE_THREAD
        let prior = getiopolicy_np(policy, scope)
        guard prior >= 0, setiopolicy_np(policy, scope, IOPOL_MATERIALIZE_DATALESS_FILES_OFF) == 0 else {
            return nil
        }
        defer { _ = setiopolicy_np(policy, scope, prior) }

        let expected: mode_t = kind == "directory" ? S_IFDIR : S_IFREG
        var info = Darwin.stat()
        guard lstat(path, &info) == 0 else { return nil }
        let mode = info.st_mode & S_IFMT
        if mode == S_IFLNK {
            var target = Darwin.stat()
            guard fstatat(AT_FDCWD, path, &target, 0) == 0,
                  target.st_mode & S_IFMT == expected,
                  permitsDatalessLeaf || (info.st_flags & UInt32(SF_DATALESS) == 0 && target.st_flags & UInt32(SF_DATALESS) == 0)
            else { return nil }
            return target
        }
        guard mode == expected,
              permitsDatalessLeaf || info.st_flags & UInt32(SF_DATALESS) == 0
        else { return nil }
        return info
    }

    static func pathAttributes(at path: String, kind: String, permitsDatalessLeaf: Bool = false) -> stat? {
        guard path.hasPrefix("/") else { return nil }
        let policy = IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES
        let scope = IOPOL_SCOPE_THREAD
        let prior = getiopolicy_np(policy, scope)
        guard prior >= 0, setiopolicy_np(policy, scope, IOPOL_MATERIALIZE_DATALESS_FILES_OFF) == 0 else {
            return nil
        }
        defer { _ = setiopolicy_np(policy, scope, prior) }

        // Check parents from the root so a replaced symlink or dataless directory cannot redirect the action.
        let components = path.split(separator: "/")
        var ancestor = ""
        for part in components.dropLast() {
            ancestor += "/" + part
            var stat = Darwin.stat()
            guard lstat(ancestor, &stat) == 0, stat.st_mode & S_IFMT == S_IFDIR,
                  stat.st_flags & UInt32(SF_DATALESS) == 0
            else { return nil }
        }
        var stat = Darwin.stat()
        guard lstat(path, &stat) == 0,
              stat.st_mode & S_IFMT == (kind == "directory" ? S_IFDIR : S_IFREG),
              permitsDatalessLeaf || stat.st_flags & UInt32(SF_DATALESS) == 0
        else { return nil }
        return stat
    }

    static func filesystemStamp(_ stat: stat) -> String {
        // Match the Rust document_state stamp, including the unsigned Unix device conversion.
        let device = UInt64(bitPattern: Int64(stat.st_dev))
        let size = UInt64(bitPattern: Int64(stat.st_size))
        let modified = stat.st_mtimespec
        return "\(device):\(stat.st_ino):\(size):\(modified.tv_sec):\(modified.tv_nsec)"
    }

    static func stampsMatch(_ stored: String, _ live: String) -> Bool {
        let left = stored.split(separator: ":", omittingEmptySubsequences: false)
        let right = live.split(separator: ":", omittingEmptySubsequences: false)
        guard left.count >= 5, right.count >= 5 else { return stored == live }
        return left.prefix(5).elementsEqual(right.prefix(5))
    }
}

struct IndexReport: Decodable, Equatable {
    let items: Int
    let entries_unreadable: Int?
    let placeholders: Int?
    let documents: Int?
    let documents_not_read: Int?
    let gemma: GemmaCoverage?
    let images: ImageCoverage?
    let scope: IndexScope?
    let content: ContentCoverage?
    let unverified: Int?
}

struct ContentCoverage: Decodable, Equatable {
    let pending: Int
    let checked: Int
    let total: Int
}

struct ContentBatch: Decodable {
    let processed: Int
    let indexed: Int
    let pending: Int
    let skipped: Int?

    init(processed: Int, indexed: Int, pending: Int, skipped: Int? = nil) {
        self.processed = processed
        self.indexed = indexed
        self.pending = pending
        self.skipped = skipped
    }
}

struct GemmaCoverage: Decodable, Equatable {
    let documents_enabled: Bool
    let embedded_chunks: Int
    let skipped_chunks: Int
    let pending: Bool
    let limited: Bool
    let chunk_limit: Int

    var hasResults: Bool { documents_enabled && embedded_chunks > 0 }
    var complete: Bool { hasResults && !pending }
}

struct ImageCoverage: Decodable, Equatable {
    let enabled: Bool
    let vectors: Int
    let pending: Bool
    let limited: Bool
    let vector_limit: Int

    var hasResults: Bool { enabled && vectors > 0 }
}

struct IndexProgress: Decodable, Equatable {
    let event: String
    let phase: String
    let entries: Int
    let elapsed_ms: Int
    let estimated_total: Int?
    let eta_seconds: Double?

    var fraction: Double? {
        guard let total = estimated_total, total > 0, total >= entries else { return nil }
        return Double(entries) / Double(total)
    }

    var eta: TimeInterval? {
        guard let seconds = eta_seconds, seconds.isFinite, seconds >= 0 else { return nil }
        return seconds
    }
}

/// Mirrors Rust `ContentFilter` (`#[serde(default)]`); missing keys decode to the engine defaults.
struct ContentFilter: Codable, Equatable, Sendable {
    var enable_pdf = true
    var enable_docx = true
    var enable_text = true
    var enable_images = true
    var enable_code = false
    var allow_extensions: [String] = []
    var deny_extensions: [String] = []
    var deny_folders: [String] = []

    init() {}

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let fallback = ContentFilter()
        enable_pdf = try values.decodeIfPresent(Bool.self, forKey: .enable_pdf) ?? fallback.enable_pdf
        enable_docx = try values.decodeIfPresent(Bool.self, forKey: .enable_docx) ?? fallback.enable_docx
        enable_text = try values.decodeIfPresent(Bool.self, forKey: .enable_text) ?? fallback.enable_text
        enable_images = try values.decodeIfPresent(Bool.self, forKey: .enable_images) ?? fallback.enable_images
        enable_code = try values.decodeIfPresent(Bool.self, forKey: .enable_code) ?? fallback.enable_code
        allow_extensions = try values.decodeIfPresent([String].self, forKey: .allow_extensions) ?? []
        deny_extensions = try values.decodeIfPresent([String].self, forKey: .deny_extensions) ?? []
        deny_folders = try values.decodeIfPresent([String].self, forKey: .deny_folders) ?? []
    }

    var json: String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return (try? encoder.encode(self)).map { String(decoding: $0, as: UTF8.self) } ?? "{}"
    }

    var arguments: [String] { ["--content-filter-json", json] }
}

/// Mirrors Rust `FilenameFilter` (`#[serde(default)]`); excludes matching extensions (files only)
/// and folder names (below the deepest matching scan root) from the entire index.
struct FilenameFilter: Codable, Equatable, Sendable {
    var deny_extensions: [String] = []
    var deny_folders: [String] = []

    init() {}

    init(deny_extensions: [String] = [], deny_folders: [String] = []) {
        self.deny_extensions = deny_extensions
        self.deny_folders = deny_folders
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        deny_extensions = try values.decodeIfPresent([String].self, forKey: .deny_extensions) ?? []
        deny_folders = try values.decodeIfPresent([String].self, forKey: .deny_folders) ?? []
    }

    var isEmpty: Bool { deny_extensions.isEmpty && deny_folders.isEmpty }
    var ruleCount: Int { deny_extensions.count + deny_folders.count }

    var json: String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return (try? encoder.encode(self)).map { String(decoding: $0, as: UTF8.self) } ?? "{}"
    }

    var arguments: [String] { ["--filename-filter-json", json] }
}

/// `lumen preview-content-scope` reply: a read-only breakdown of already-indexed files under candidate roots.
struct ContentScopePreview: Decodable, Equatable {
    struct Categories: Decodable, Equatable {
        var pdf = 0, docx = 0, text = 0, images = 0, code = 0

        init(from decoder: Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            pdf = try values.decodeIfPresent(Int.self, forKey: .pdf) ?? 0
            docx = try values.decodeIfPresent(Int.self, forKey: .docx) ?? 0
            text = try values.decodeIfPresent(Int.self, forKey: .text) ?? 0
            images = try values.decodeIfPresent(Int.self, forKey: .images) ?? 0
            code = try values.decodeIfPresent(Int.self, forKey: .code) ?? 0
        }

        private enum CodingKeys: String, CodingKey { case pdf, docx, text, images, code }
    }

    struct Subfolder: Decodable, Equatable, Identifiable {
        let path: String
        let name: String
        let count: Int
        let suggested_noise: Bool
        let noise_reason: String?

        var id: String { path }

        init(from decoder: Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            path = try values.decode(String.self, forKey: .path)
            name = try values.decodeIfPresent(String.self, forKey: .name) ?? (path as NSString).lastPathComponent
            count = try values.decodeIfPresent(Int.self, forKey: .count) ?? 0
            suggested_noise = try values.decodeIfPresent(Bool.self, forKey: .suggested_noise) ?? false
            noise_reason = try values.decodeIfPresent(String.self, forKey: .noise_reason)
        }

        private enum CodingKeys: String, CodingKey { case path, name, count, suggested_noise, noise_reason }
    }

    let total_files: Int
    let by_category: Categories
    let top_subfolders: [Subfolder]

    static func arguments(roots: [String], filter: ContentFilter?) -> [String] {
        ["preview-content-scope"] + roots.flatMap { ["--content-root", $0] } + (filter?.arguments ?? [])
    }
}

typealias ContentPreview = ContentScopePreview

struct IndexScope: Decodable, Equatable {
    var roots: [String] = []
    var allow: [String] = []
    var deny: [String] = []
    var documents = false
    var content_roots: [String]? = nil
    /// nil keeps the engine's saved/default filter; a value is sent with `--content-filter-json`.
    var content_filter: ContentFilter? = nil
    /// nil keeps the engine's saved filename exclusions; a value is sent with `--filename-filter-json`.
    var filename_filter: FilenameFilter? = nil

    var contentFolders: [String] {
        get { content_roots ?? [] }
        set { content_roots = newValue; documents = !newValue.isEmpty }
    }

    private var effectiveRoots: [String] { roots.isEmpty ? (allow.isEmpty ? ["/"] : allow) : roots }

    func sharesNameScope(with other: IndexScope) -> Bool {
        Set(effectiveRoots) == Set(other.effectiveRoots)
            && Set(allow) == Set(other.allow)
            && Set(deny) == Set(other.deny)
            && (filename_filter ?? FilenameFilter()) == (other.filename_filter ?? FilenameFilter())
    }

    var previouslyAuthorizedDocumentFolders: [String] {
        guard documents else { return [] }
        func contains(_ root: String, _ path: String) -> Bool {
            root == "/" || path == root || path.hasPrefix(root + "/")
        }
        let folders = allow.isEmpty ? effectiveRoots : effectiveRoots.flatMap { root in
            allow.compactMap { allowed in
                if contains(root, allowed) { return allowed }
                return contains(allowed, root) ? root : nil
            }
        }
        return Array(Set(folders.filter { $0.hasPrefix("/") && $0 != "/" })).sorted()
    }

    static func storedPaths(_ key: String, in defaults: UserDefaults?) -> [String] {
        if let paths = defaults?.stringArray(forKey: key + "Paths") { return paths }
        return (defaults?.string(forKey: key) ?? "").components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    static func folderPath(_ url: URL) -> String {
        let path = url.standardizedFileURL.path
        // Match the engine's spelling for macOS's two fixed aliases.
        if path == "/tmp" || path.hasPrefix("/tmp/") || path == "/var" || path.hasPrefix("/var/") {
            return "/private" + path
        }
        return path
    }

    var hasAbsolutePaths: Bool { (roots + allow + deny + contentFolders).allSatisfy { $0.hasPrefix("/") } }

    var arguments: [String] {
        let name = allow.flatMap { ["--allow", $0] } + deny.flatMap { ["--deny", $0] }
        let filter = content_filter?.arguments ?? []
        let filenameArgs = filename_filter?.arguments ?? []
        if let content_roots {
            return name + ["--separate-content"] + content_roots.flatMap { ["--content-root", $0] }
                + (content_roots.isEmpty ? [] : ["--bundled-pdf-helper"]) + filter + filenameArgs
        }
        return name + (documents ? ["--documents", "--bundled-pdf-helper"] : []) + filter + filenameArgs
    }

    var contentArguments: [String] {
        ["content-scope"] + contentFolders.flatMap { ["--content-root", $0] }
            + (contentFolders.isEmpty ? [] : ["--bundled-pdf-helper"]) + (content_filter?.arguments ?? [])
    }

}

struct EngineResponse {
    let exitStatus: Int32
    let output: Data
    let errors: Data
    var succeeded: Bool { exitStatus == 0 }
    var diagnostic: String {
        String(decoding: errors.isEmpty ? output : errors, as: UTF8.self)
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

@MainActor
final class LauncherEngine {
    // Coordinator: flip to true after merging rust-pipelines (--stream on embed / image-index).
    private static let streamIndexingEnabled = true

    let executable: URL
    let database: URL
    let usesCoreLibrary: Bool
    let supportsStreamingBatches: Bool
    private let root: URL?
    let core: CoreSearchConnection?
    private var semanticLane: CoreSemanticLane?
    private var imageLane: CoreSemanticLane?
    private var imageLaneProjector: URL?
    private let rpcQueue = DispatchQueue(label: "lumen.core.rpc", qos: .userInitiated, attributes: .concurrent)
    private var connection: SearchConnection?
    private var semanticConnection: SearchConnection?
    private var imageConnection: SearchConnection?
    private let gemmaHome: URL?
    private let requestTimeout: Duration
    private var nextID: UInt64 = 0
    private(set) var checksCachedHitAccess = false
    private(set) var textEmbeddingBackend = TextEmbeddingBackendConfig()

    func setTextEmbeddingBackend(_ config: TextEmbeddingBackendConfig) {
        guard textEmbeddingBackend != config else { return }
        textEmbeddingBackend = config
        closeSemantic()
    }

    func setCachedHitAccess(_ enabled: Bool) {
        guard checksCachedHitAccess != enabled else { return }
        checksCachedHitAccess = enabled
        // Subprocess servers accept access checking only at startup; keep the in-process core open.
        closeSubprocesses()
    }

    init(executable: URL, database: URL, syntheticRoot: URL? = nil, gemmaHome: URL? = nil,
         requestTimeout: Duration = .seconds(20), supportsStreamingBatches: Bool? = nil) {
        self.executable = executable
        self.database = database
        self.root = syntheticRoot
        self.gemmaHome = gemmaHome
        self.requestTimeout = requestTimeout
        let resources = Bundle.main.resourceURL ?? Bundle.main.bundleURL.appendingPathComponent("Contents/Resources")
        let bundled = resources.appendingPathComponent("lumen")
        let isBundled = executable.standardizedFileURL.path == bundled.standardizedFileURL.path
        self.usesCoreLibrary = isBundled
        self.supportsStreamingBatches = supportsStreamingBatches ?? (isBundled && Self.streamIndexingEnabled)
        self.core = isBundled ? CoreSearchConnection(database: database, root: syntheticRoot) : nil
    }

    var hasDatabase: Bool {
        FileManager.default.fileExists(atPath: database.path)
    }

    private var pendingScopeFile: URL {
        database.deletingLastPathComponent().appendingPathComponent(".\(database.lastPathComponent).scope-update-pending")
    }

    var hasPendingScope: Bool { FileManager.default.fileExists(atPath: pendingScopeFile.path) }

    // This marker only blocks resumption. The engine's database owns the scope values.
    func beginScopeUpdate() throws {
        let directory = database.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        try Data().write(to: pendingScopeFile, options: .atomic)
    }

    func finishScopeUpdate() throws {
        try FileManager.default.removeItem(at: pendingScopeFile)
    }

    private func arguments(_ command: [String]) -> [String] {
        let guarded = checksCachedHitAccess && ["query", "serve", "semantic-serve", "image-serve"].contains(command.first ?? "")
        let command = guarded ? Array(command.prefix(1)) + ["--check-access"] + command.dropFirst() : command
        return ["--db", database.path] + command
    }

    func indexArguments(scope: IndexScope) -> [String] {
        let roots = root.map { [$0.path] } ?? scope.roots
        return ["index"] + roots.flatMap { ["--root", $0] } + scope.arguments
    }


    func run(
        _ command: [String], onLine: ((Data) -> Void)? = nil,
        onProgress: ((IndexProgress) -> Void)? = nil, priority: DispatchQoS.QoSClass = .utility,
        complete: @escaping @MainActor (EngineResponse) -> Void
    ) -> Process? {
        let process = Process()
        let stdout = Pipe(), stderr = Pipe()
        process.executableURL = executable
        process.arguments = arguments(command)
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = stdout
        process.standardError = stderr
        do { try process.run() }
        catch {
            DispatchQueue.main.async {
                complete(EngineResponse(exitStatus: -1, output: Data(), errors: Data(error.localizedDescription.utf8)))
            }
            return nil
        }

        // Both pipes are drained while the child is running, including for long-lived watch.
        Self.drain(process, priority: priority, readOutput: {
            if let onLine {
                Self.readLines(stdout.fileHandleForReading) { data in
                    DispatchQueue.main.async { onLine(data) }
                }
                return Data()
            }
            return (try? stdout.fileHandleForReading.readToEnd()) ?? Data()
        }, readErrors: {
            var recent = Data()
            func remember(_ bytes: Data) {
                recent.append(bytes.suffix(65_536))
                if recent.count > 65_536 { recent.removeFirst(recent.count - 65_536) }
            }
            if let onProgress {
                Self.readLines(stderr.fileHandleForReading) { line in
                    if let progress = try? JSONDecoder().decode(IndexProgress.self, from: line),
                       progress.event == "progress", progress.entries >= 0, progress.elapsed_ms >= 0 {
                        DispatchQueue.main.async { onProgress(progress) }
                    } else {
                        remember(line)
                        remember(Data([10]))
                    }
                }
            } else {
                return Self.readTail(stderr.fileHandleForReading)
            }
            return recent
        }, complete: complete)
        return process
    }

    fileprivate static func drain(_ process: Process, priority: DispatchQoS.QoSClass,
                                  readOutput: @escaping () -> Data, readErrors: @escaping () -> Data,
                                  complete: @escaping @MainActor (EngineResponse) -> Void) {
        // Each child needs independent readers. In particular a long-lived watch/serve
        // cannot block stderr draining for other children or occupy a cooperative thread.
        let readers = DispatchGroup()
        var output = Data(), errors = Data()
        readers.enter()
        DispatchQueue(label: "lumen.pipe.stdout", qos: DispatchQoS(qosClass: priority, relativePriority: 0)).async {
            let data = readOutput()
            process.waitUntilExit()
            DispatchQueue.main.async {
                output = data
                readers.leave()
            }
        }
        readers.enter()
        DispatchQueue(label: "lumen.pipe.stderr", qos: .utility).async {
            let data = readErrors()
            DispatchQueue.main.async {
                errors = data
                readers.leave()
            }
        }
        // Both readers enqueue their final line ahead of completion.
        readers.notify(queue: .main) {
            complete(EngineResponse(exitStatus: process.terminationStatus, output: output, errors: errors))
        }
    }

    nonisolated fileprivate static func readTail(_ file: FileHandle) -> Data {
        var tail = Data()
        while case let chunk = file.availableData, !chunk.isEmpty {
            tail.append(chunk.suffix(65_536))
            if tail.count > 65_536 { tail.removeFirst(tail.count - 65_536) }
        }
        return tail
    }

    var nameSearchBusy: Bool { core?.isNameBusy == true || connection?.isBusy == true }

    @discardableResult
    func status(includeScope: Bool, includeLocalOpenAI: Bool = true,
                complete: @escaping @MainActor (EngineResponse) -> Void) -> Process? {
        if let core {
            nextID &+= 1
            let openAIURL: String?
            let openAIModel: String?
            if includeLocalOpenAI && textEmbeddingBackend.isValidLocalOpenAI {
                openAIURL = textEmbeddingBackend.trimmedBaseURL
                openAIModel = textEmbeddingBackend.trimmedModel
            } else {
                openAIURL = nil
                openAIModel = nil
            }
            core.status(
                SearchRequest(
                    id: nextID,
                    op: "status",
                    include_scope: includeScope,
                    openai_url: openAIURL,
                    openai_model: openAIModel
                ),
                complete: complete
            )
            return nil
        }
        return run(statusArguments(includeScope: includeScope, includeLocalOpenAI: includeLocalOpenAI), complete: complete)
    }

    func warmNameSearch() {
        if let core { core.warm() }
        else { _ = try? connect(\.connection, command: ["serve"]) }
    }

    func search(_ query: String, mode: String, complete: @escaping (Result<[SearchHit], SearchFailure>) -> Void) {
        submit(query, mode: mode, limit: mode == "text" ? 24 : 60, to: \.connection, command: ["serve"], complete: complete)
    }

    func recentFiles(limit: Int = 5, complete: @escaping (Result<[SearchHit], SearchFailure>) -> Void) {
        if let core {
            nextID &+= 1
            let request = SearchRequest(
                id: nextID,
                limit: limit,
                check_access: checksCachedHitAccess,
                op: "recent"
            )
            core.enqueue(request) { result in
                complete(result.flatMap { reply in
                    guard let hits = reply.hits else { return .failure(SearchFailure("Invalid response from lumen core")) }
                    return .success(hits)
                })
            }
            return
        }
        nextID &+= 1
        let request = SearchRequest(id: nextID, limit: limit, check_access: checksCachedHitAccess, op: "recent")
        submit(request, to: \.connection, command: ["serve"], idleTimeout: nil) { result in
            complete(result.flatMap { reply in
                guard let hits = reply.hits else { return .failure(SearchFailure("Invalid response from lumen")) }
                return .success(hits)
            })
        }
    }

    func migrateImport(path: URL, complete: @escaping @MainActor (EngineResponse) -> Void) {
        nextID &+= 1
        enqueueCoreRPC(RpcRequest(id: nextID, op: "migrate_import", path: path.path), requiresDatabase: false, complete: complete)
    }

    // nil means the server explicitly rejected the validation operation as unsupported.
    func validate(_ hits: [SearchHit], explicit: Bool = false,
                  complete: @escaping (Result<[Bool]?, SearchFailure>) -> Void) {
        if let core {
            nextID &+= 1
            core.enqueue(SearchRequest(id: nextID, op: "validate", hits: hits.map(ValidationHit.init)),
                         explicit: explicit) { result in
                complete(result.flatMap { reply in
                    guard let flags = reply.valid, flags.count == hits.count else {
                        return .failure(SearchFailure("Invalid validation response from lumen core"))
                    }
                    return .success(flags)
                })
            }
            return
        }
        do {
            let batches = try validationBatches(hits)
            let server = try connect(\.connection, command: ["serve"])
            validate(batches[...], on: server, explicit: explicit, valid: [], complete: complete)
        } catch let failure as SearchFailure {
            complete(.failure(failure))
        } catch {
            complete(.failure(SearchFailure(error.localizedDescription)))
        }
    }

    private func validationBatches(_ hits: [SearchHit]) throws -> [[ValidationHit]] {
        // Count the encoded JSON, not path characters. Reserve a full-width ID and newline.
        let budget = 12 * 1024
        let encoder = JSONEncoder()
        let overhead = try encoder.encode(SearchRequest(id: .max, op: "validate", hits: [])).count + 1
        var batches: [[ValidationHit]] = []
        var batch: [ValidationHit] = []
        var size = overhead
        for hit in hits {
            let entry = ValidationHit(hit)
            let bytes = try encoder.encode(entry).count
            guard overhead + bytes <= budget else { throw SearchFailure("Validation hit exceeds lumen serve frame budget") }
            if size + bytes + (batch.isEmpty ? 0 : 1) > budget {
                batches.append(batch)
                batch = []
                size = overhead
            }
            size += bytes + (batch.isEmpty ? 0 : 1)
            batch.append(entry)
        }
        batches.append(batch)
        return batches
    }

    private func validate(_ batches: ArraySlice<[ValidationHit]>, on server: SearchConnection, explicit: Bool,
                          valid: [Bool], complete: @escaping (Result<[Bool]?, SearchFailure>) -> Void) {
        guard let batch = batches.first else { complete(.success(valid)); return }
        guard server.isRunning else { complete(.failure(SearchFailure("lumen serve stopped during validation"))); return }
        nextID &+= 1
        let request = SearchRequest(id: nextID, op: "validate", hits: batch)
        // A reply clears the active request before calling us. Send continuations
        // ahead of unrelated queued work so only the first chunk can migrate on timeout.
        server.enqueue(request, explicit: explicit, aheadOfQueue: !valid.isEmpty) { [weak self] result in
            switch result {
            case .success(let reply):
                guard let flags = reply.valid, flags.count == batch.count else {
                    complete(.failure(SearchFailure("Invalid validation response from lumen serve")))
                    return
                }
                let remaining = batches.dropFirst()
                guard !remaining.isEmpty else { complete(.success(valid + flags)); return }
                // A queued request can be migrated before it runs if the previous
                // request times out. Continue on the connection that just replied.
                guard let self, let responder = self.connection else { return }
                self.validate(remaining, on: responder, explicit: explicit, valid: valid + flags, complete: complete)
            case .failure(let error):
                complete(.failure(error))
            }
        }
    }

    func searchSemantic(_ query: String, complete: @escaping (Result<[SearchHit], SearchFailure>) -> Void) {
        if usesCoreLibrary {
            enqueueCoreSemantic(query: query, mode: "semantic", limit: 12, complete: complete)
            return
        }
        submit(query, mode: "semantic", limit: 12, to: \.semanticConnection,
               command: semanticServeArguments(), idleTimeout: .seconds(300), complete: complete)
    }

    func searchSemanticImages(_ query: String, complete: @escaping (Result<[SearchHit], SearchFailure>) -> Void) {
        if usesCoreLibrary {
            enqueueCoreSemantic(query: query, mode: "image", limit: 3, complete: complete)
            return
        }
        submit(query, mode: "image", limit: 3, to: \.semanticConnection,
               command: semanticServeArguments(), idleTimeout: .seconds(300), complete: complete)
    }

    func excerpt(path: String, query: String?, snippet: String?, maxChars: Int = 1600) async -> String? {
        guard let core else { return nil }
        nextID &+= 1
        let request = SearchRequest(id: nextID, query: query, op: "excerpt", path: path,
                                    snippet: snippet, max_chars: maxChars)
        return await withCheckedContinuation { continuation in
            core.excerpt(request) { context in
                continuation.resume(returning: context)
            }
        }
    }

    func searchImages(_ query: String, projector: URL, limit: Int = 5,
                      complete: @escaping (Result<[SearchHit], SearchFailure>) -> Void) {
        if usesCoreLibrary {
            enqueueCoreImages(query: query, projector: projector, limit: limit, complete: complete)
            return
        }
        submit(query, mode: "semantic", limit: limit, to: \.imageConnection,
               command: imageServeArguments(projector: projector),
               idleTimeout: .seconds(45), complete: complete)
    }

    func closeImages() {
        imageLane?.stop()
        imageLane = nil
        imageLaneProjector = nil
        imageConnection?.stop()
        imageConnection = nil
    }

    func discardQueuedImages() {
        imageLane?.discardQueued()
        imageConnection?.discardQueued()
    }

    var gemmaOptions: [String] { gemmaHome.map { ["--gemma-home", $0.path] } ?? [] }

    func modelStatusArguments(verify: Bool) -> [String] {
        var args = ["model-status"]
        if textEmbeddingBackend.mode == .localOpenAI {
            args += textEmbeddingBackend.openAICliArguments
            if verify { args.append("--verify") }
            return args
        }
        args.append("--gemma")
        if verify { args.append("--verify") }
        return args + gemmaOptions
    }

    func contentArguments(stream: Bool, max: Int = 64) -> [String] {
        var args = ["content"]
        if stream { args.append("--stream") }
        args += ["--max", "\(max)"]
        return args
    }

    func embedArguments(stream: Bool, max: Int = 32) -> [String] {
        var args = ["embed"]
        if textEmbeddingBackend.mode == .localOpenAI {
            args += textEmbeddingBackend.openAICliArguments
            if stream { args.append("--stream") }
            args += ["--max", "\(max)"]
            return args
        }
        args.append("--gemma")
        if stream { args.append("--stream") }
        args += ["--max", "\(max)"]
        return args + gemmaOptions
    }

    func semanticServeArguments() -> [String] {
        // Always pass gemmaOptions so image recall in semantic-serve keeps using built-in Gemma 2.
        ["semantic-serve"] + textEmbeddingBackend.openAICliArguments + gemmaOptions
    }

    func statusArguments(includeScope: Bool, includeLocalOpenAI: Bool = true) -> [String] {
        var args = includeScope ? ["status", "--include-scope"] : ["status"]
        if includeLocalOpenAI {
            args += textEmbeddingBackend.openAICliArguments
        }
        return args
    }

    func diagnoseArguments(path: String) -> [String] {
        ["diagnose"] + textEmbeddingBackend.openAICliArguments + ["--", path]
    }

    func imageIndexArguments(projector: URL, after: String? = nil, stream: Bool, max: Int = 16) -> [String] {
        var args = ["image-index", "--projector", projector.path]
        if stream { args.append("--stream") }
        args += ["--max", "\(max)"] + gemmaOptions
        if let after { args += ["--after", after] }
        return args
    }

    func imageServeArguments(projector: URL) -> [String] {
        ["image-serve", "--projector", projector.path] + gemmaOptions
    }

    /// Where Gemma assets live for this engine: an explicit home, or the default install for the bundled engine.
    var installedGemmaHome: URL? { gemmaHome ?? (usesCoreLibrary ? GemmaAssetManager.defaultHome : nil) }

    /// Read-only pre-Apply breakdown; the engine answers from already-indexed rows without touching files.
    @discardableResult
    func previewContentScope(roots: [String], filter: ContentFilter?,
                             complete: @escaping @MainActor (ContentScopePreview?) -> Void) -> Process? {
        guard hasDatabase, !roots.isEmpty else {
            DispatchQueue.main.async { complete(nil) }
            return nil
        }
        if usesCoreLibrary {
            nextID &+= 1
            enqueueCoreRPC(
                RpcRequest(id: nextID, op: "content_preview", roots: roots, filter: filter),
                requiresDatabase: true
            ) { response in
                complete(response.succeeded ? try? JSONDecoder().decode(ContentScopePreview.self, from: response.output) : nil)
            }
            return nil
        }
        return run(ContentScopePreview.arguments(roots: roots, filter: filter), priority: .userInitiated) { response in
            complete(response.succeeded ? try? JSONDecoder().decode(ContentScopePreview.self, from: response.output) : nil)
        }
    }

    @discardableResult
    func diagnose(path: String, complete: @escaping @MainActor (EngineResponse) -> Void) -> Process? {
        if usesCoreLibrary {
            nextID &+= 1
            let validOpenAI = textEmbeddingBackend.isValidLocalOpenAI
            enqueueCoreRPC(
                RpcRequest(
                    id: nextID,
                    op: "diagnose",
                    path: path,
                    openai_url: validOpenAI ? textEmbeddingBackend.trimmedBaseURL : nil,
                    openai_model: validOpenAI ? textEmbeddingBackend.trimmedModel : nil
                ),
                requiresDatabase: true,
                complete: complete
            )
            return nil
        }
        return run(diagnoseArguments(path: path), complete: complete)
    }

    @discardableResult
    func fetchOpenAIModels(url: String, complete: @escaping @MainActor (EngineResponse) -> Void) -> Process? {
        if usesCoreLibrary {
            nextID &+= 1
            enqueueCoreRPC(
                RpcRequest(id: nextID, op: "openai_models", url: url),
                requiresDatabase: false,
                complete: complete
            )
            return nil
        }
        return run(["openai-models", "--url", url], priority: .userInitiated, complete: complete)
    }

    @discardableResult
    func volumes(complete: @escaping @MainActor (EngineResponse) -> Void) -> Process? {
        if usesCoreLibrary {
            nextID &+= 1
            enqueueCoreRPC(
                RpcRequest(id: nextID, op: "volumes"),
                requiresDatabase: true,
                complete: complete
            )
            return nil
        }
        return run(["volumes"], complete: complete)
    }

    @discardableResult
    func imageStatus(complete: @escaping @MainActor (EngineResponse) -> Void) -> Process? {
        if usesCoreLibrary {
            nextID &+= 1
            enqueueCoreRPC(
                RpcRequest(id: nextID, op: "image_status"),
                requiresDatabase: true,
                complete: complete
            )
            return nil
        }
        return run(["image-status"], complete: complete)
    }

    func folders(_ request: FolderAction, complete: @escaping @MainActor (SpaceCatalog?, String?) -> Void) {
        guard let data = try? JSONEncoder().encode(request) else { complete(nil, "Invalid request"); return }
        nextID &+= 1
        enqueueCoreRPC(RpcRequest(id: nextID, op: "knowledge_folders", query: String(decoding: data, as: UTF8.self)), requiresDatabase: true) { response in
            guard response.succeeded else { complete(nil, response.diagnostic); return }
            do { complete(try JSONDecoder().decode(SpaceCatalog.self, from: response.output), nil) }
            catch { complete(nil, error.localizedDescription) }
        }
    }

    func knowledge(_ request: KnowledgeRequest, spaces: [Int] = [], complete: @escaping @MainActor ([KnowledgeEntry]?, String?) -> Void) {
        guard let data = try? JSONEncoder().encode(ScopedAction(spaces:spaces, request:request)) else { complete(nil, "Invalid request"); return }
        nextID &+= 1
        enqueueCoreRPC(RpcRequest(id: nextID, op: "knowledge", query: String(decoding: data, as: UTF8.self)), requiresDatabase: true) { response in
            guard response.succeeded else { complete(nil, response.diagnostic); return }
            do { complete(try JSONDecoder().decode([KnowledgeEntry].self, from: response.output), nil) }
            catch { complete(nil, error.localizedDescription) }
        }
    }

    func retrieveRagContext(query: String, scopeDir: String?, files: [String],
                            complete: @escaping @MainActor (RagContextPayload?) -> Void) {
        guard usesCoreLibrary else {
            complete(nil)
            return
        }
        nextID &+= 1
        let hasDB = FileManager.default.fileExists(atPath: database.path)
        enqueueCoreRPC(
            RpcRequest(
                id: nextID,
                op: "rag_retrieve",
                query: query,
                scope_dir: scopeDir,
                files: files.isEmpty ? nil : files
            ),
            requiresDatabase: hasDB
        ) { response in
            guard response.succeeded else {
                complete(nil)
                return
            }
            complete(try? JSONDecoder().decode(RagContextPayload.self, from: response.output))
        }
    }

    private func enqueueCoreRPC(_ request: RpcRequest, requiresDatabase: Bool,
                                complete: @escaping @MainActor (EngineResponse) -> Void) {
        let dbPath = requiresDatabase ? IndexScope.folderPath(database) : nil
        rpcQueue.async {
            let response: EngineResponse
            do {
                let payload = try CoreFFI.decodeEnvelope(request, expectedID: request.id, payloadKey: "result") { json in
                    if let dbPath {
                        return dbPath.withCString { db in lumen_rpc_json(db, json) }
                    }
                    return lumen_rpc_json(nil, json)
                }
                response = EngineResponse(exitStatus: 0, output: payload, errors: Data())
            } catch {
                let message = (error as? SearchFailure)?.detail ?? error.localizedDescription
                response = EngineResponse(exitStatus: 1, output: Data(), errors: Data(message.utf8))
            }
            DispatchQueue.main.async { complete(response) }
        }
    }

    private func semanticConfig(projector: URL? = nil) -> SemanticHandleConfig {
        if let projector {
            return SemanticHandleConfig(
                database: database,
                gemmaHome: gemmaHome,
                openAIURL: nil,
                openAIModel: nil,
                projector: projector
            )
        }
        let validOpenAI = textEmbeddingBackend.isValidLocalOpenAI
        return SemanticHandleConfig(
            database: database,
            gemmaHome: gemmaHome,
            openAIURL: validOpenAI ? textEmbeddingBackend.trimmedBaseURL : nil,
            openAIModel: validOpenAI ? textEmbeddingBackend.trimmedModel : nil,
            projector: nil
        )
    }

    private var semanticIdleTimeoutOverride: TimeInterval?

    private var adaptiveSemanticIdleSeconds: TimeInterval {
        if let semanticIdleTimeoutOverride { return semanticIdleTimeoutOverride }
        return ProcessInfo.processInfo.physicalMemory <= 10 * 1024 * 1024 * 1024 ? 120 : 300
    }

    func setSemanticIdleTimeout(_ seconds: TimeInterval) {
        let clamped = max(30, seconds)
        guard semanticIdleTimeoutOverride != clamped else { return }
        semanticIdleTimeoutOverride = clamped
        semanticLane?.updateIdleTimeout(clamped)
    }

    private func enqueueCoreSemantic(query: String, mode: String, limit: Int,
                                     complete: @escaping SearchCompletion) {
        let lane = semanticLane ?? {
            let created = CoreSemanticLane(
                label: "lumen.core.semantic",
                config: semanticConfig(),
                idleTimeout: adaptiveSemanticIdleSeconds
            )
            semanticLane = created
            return created
        }()
        nextID &+= 1
        let request = SearchRequest(id: nextID, query: query, mode: mode, limit: limit,
                                    check_access: checksCachedHitAccess)
        lane.enqueue(request) { result in
            complete(result.flatMap { reply in
                reply.hits.map { .success($0) } ?? .failure(SearchFailure("Invalid search response from lumen"))
            })
        }
    }

    private func enqueueCoreImages(query: String, projector: URL, limit: Int,
                                   complete: @escaping SearchCompletion) {
        if imageLaneProjector != projector { closeImages() }
        let lane = imageLane ?? {
            let created = CoreSemanticLane(
                label: "lumen.core.image",
                config: semanticConfig(projector: projector),
                idleTimeout: 45
            )
            imageLane = created
            imageLaneProjector = projector
            return created
        }()
        nextID &+= 1
        let request = SearchRequest(id: nextID, query: query, mode: "image", limit: limit,
                                    check_access: checksCachedHitAccess)
        lane.enqueue(request) { result in
            complete(result.flatMap { reply in
                reply.hits.map { .success($0) } ?? .failure(SearchFailure("Invalid search response from lumen"))
            })
        }
    }

    private func submit(_ query: String, mode: String, limit: Int,
                        to lane: ReferenceWritableKeyPath<LauncherEngine, SearchConnection?>,
                        command: [String], idleTimeout: Duration? = nil, complete: @escaping SearchCompletion) {
        nextID &+= 1
        let request = SearchRequest(id: nextID, query: query, mode: mode, limit: limit,
                                    check_access: command.first == "serve" ? checksCachedHitAccess : nil)
        submit(request, to: lane, command: command, idleTimeout: idleTimeout) { result in
            complete(result.flatMap { reply in
                reply.hits.map { .success($0) } ?? .failure(SearchFailure("Invalid search response from lumen"))
            })
        }
    }

    private func submit(_ request: SearchRequest, to lane: ReferenceWritableKeyPath<LauncherEngine, SearchConnection?>,
                        command: [String], idleTimeout: Duration?, explicit: Bool = false,
                        complete: @escaping ServeCompletion) {
        if let core, command.first == "serve", request.mode == "name" || request.mode == "text" {
            core.enqueue(request, explicit: explicit, complete: complete)
            return
        }
        do {
            let server = try connect(lane, command: command, idleTimeout: idleTimeout)
            server.enqueue(request, explicit: explicit, complete: complete)
        } catch {
            DispatchQueue.main.async { complete(.failure(SearchFailure(error.localizedDescription))) }
        }
    }

    private func connect(_ lane: ReferenceWritableKeyPath<LauncherEngine, SearchConnection?>, command: [String],
                         idleTimeout: Duration? = nil) throws -> SearchConnection {
        if let connection = self[keyPath: lane], connection.isRunning { return connection }
        let started = SearchConnection(executable: executable, arguments: arguments(command),
                                       requestTimeout: requestTimeout, idleTimeout: idleTimeout) { [weak self] request, explicit, complete in
            self?.submit(request, to: lane, command: command, idleTimeout: idleTimeout,
                         explicit: explicit, complete: complete)
        }
        try started.start()
        self[keyPath: lane] = started
        return started
    }

    func discardQueuedSearch() {
        core?.discardQueued()
        connection?.discardQueued()
    }
    func discardQueuedSemantic() {
        semanticLane?.discardQueued()
        semanticConnection?.discardQueued()
    }

    func closeSemantic() {
        semanticLane?.stop()
        semanticLane = nil
        semanticConnection?.stop()
        semanticConnection = nil
    }

    private func closeSubprocesses() {
        connection?.stop()
        connection = nil
        semanticConnection?.stop()
        semanticConnection = nil
        imageConnection?.stop()
        imageConnection = nil
    }

    func close() {
        core?.close()
        closeSemantic()
        closeImages()
        closeSubprocesses()
    }

    nonisolated static func readLines(_ file: FileHandle, line: (Data) -> Void) {
        var pending = Data()
        while case let chunk = file.availableData, !chunk.isEmpty {
            pending.append(chunk)
            while let end = pending.firstIndex(of: 10) {
                line(Data(pending.prefix(upTo: end)))
                pending.removeSubrange(pending.startIndex...end)
            }
        }
        if !pending.isEmpty { line(pending) }
    }
}

struct SearchFailure: Error {
    let detail: String
    init(_ detail: String) { self.detail = detail }
}

private typealias SearchCompletion = (Result<[SearchHit], SearchFailure>) -> Void

typealias ServeCompletion = (Result<SearchReply, SearchFailure>) -> Void

struct SearchRequest: Encodable {
    let id: UInt64
    var query: String? = nil
    var mode: String? = nil
    var limit: Int? = nil
    var check_access: Bool? = nil
    var op: String? = nil
    var hits: [ValidationHit]? = nil
    var include_scope: Bool? = nil
    var openai_url: String? = nil
    var openai_model: String? = nil
    var path: String? = nil
    var snippet: String? = nil
    var max_chars: Int? = nil
}

private struct RpcRequest: Encodable {
    let id: UInt64
    let op: String
    var roots: [String]? = nil
    var filter: ContentFilter? = nil
    var path: String? = nil
    var openai_url: String? = nil
    var openai_model: String? = nil
    var url: String? = nil
    var query: String? = nil
    var scope_dir: String? = nil
    var files: [String]? = nil
    var max_excerpts: Int? = nil
}

private enum CoreFFI {
    static func decodeReply<Request: Encodable, Reply: Decodable>(
        _ request: Request,
        call: (UnsafePointer<CChar>?) -> UnsafeMutablePointer<CChar>?
    ) throws -> Reply {
        var bytes = try JSONEncoder().encode(request)
        bytes.append(0)
        let output = bytes.withUnsafeBytes { buffer in
            call(buffer.bindMemory(to: CChar.self).baseAddress)
        }
        guard let output else { throw SearchFailure("Missing response from lumen core") }
        defer { lumen_string_free(output) }
        let data = Data(bytesNoCopy: output, count: strlen(output), deallocator: .none)
        return try JSONDecoder().decode(Reply.self, from: data)
    }

    static func decodeEnvelope<Request: Encodable>(
        _ request: Request,
        expectedID: UInt64,
        payloadKey: String,
        call: (UnsafePointer<CChar>?) -> UnsafeMutablePointer<CChar>?
    ) throws -> Data {
        var bytes = try JSONEncoder().encode(request)
        bytes.append(0)
        let output = bytes.withUnsafeBytes { buffer in
            call(buffer.bindMemory(to: CChar.self).baseAddress)
        }
        guard let output else { throw SearchFailure("Missing response from lumen core") }
        defer { lumen_string_free(output) }
        let data = Data(bytesNoCopy: output, count: strlen(output), deallocator: .none)
        guard let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw SearchFailure("Invalid response from lumen core")
        }
        if let id = object["id"] as? NSNumber {
            guard id.uint64Value == expectedID else { throw SearchFailure("Invalid response from lumen core") }
        } else if object["error"] == nil {
            throw SearchFailure("Invalid response from lumen core")
        }
        if let error = object["error"] as? String { throw SearchFailure(error) }
        guard let payload = object[payloadKey] else {
            throw SearchFailure("Missing \(payloadKey) from lumen core")
        }
        return try JSONSerialization.data(withJSONObject: payload, options: [.fragmentsAllowed])
    }
}

struct FusedLexicalRef: Decodable, Equatable {
    let source: String
    let index: Int
    let merged_text_index: Int?
}

struct LexicalFusionOrder: Decodable, Equatable {
    let items: [FusedLexicalRef]
    let strong_count: Int
}

private struct LexicalFusionKeyInput: Encodable {
    let key: String
    let is_weak_path: Bool
}

private struct LexicalFusionRequest: Encodable {
    let name_hits: [LexicalFusionKeyInput]
    let text_hits: [LexicalFusionKeyInput]
    let include_weak_paths: Bool
    let limit: Int
}

private struct LexicalFusionReply: Decodable {
    let result: LexicalFusionOrder?
    let error: String?
}

extension LauncherEngine {
    static func fuseLexicalOrder(
        nameHits: [SearchHit],
        textHits: [SearchHit],
        includeWeakPaths: Bool,
        limit: Int
    ) -> LexicalFusionOrder? {
        guard limit > 0, (!nameHits.isEmpty || !textHits.isEmpty) else {
            return LexicalFusionOrder(items: [], strong_count: 0)
        }
        let request = LexicalFusionRequest(
            name_hits: nameHits.map {
                LexicalFusionKeyInput(key: $0.path, is_weak_path: $0.matched_by == "path")
            },
            text_hits: textHits.map {
                LexicalFusionKeyInput(key: $0.path, is_weak_path: false)
            },
            include_weak_paths: includeWeakPaths,
            limit: limit
        )
        guard let reply: LexicalFusionReply = try? CoreFFI.decodeReply(request, call: { ptr in
            lumen_fuse_lexical_lanes_json(ptr)
        }) else {
            return nil
        }
        return reply.result
    }
}

struct ValidationHit: Encodable {
    let path: String
    let kind: String
    let availability: String
    let document_stamp: String?
    let matched_by: String

    init(_ hit: SearchHit) {
        path = hit.path
        kind = hit.kind
        availability = hit.availability
        document_stamp = hit.document_stamp
        matched_by = hit.matched_by
    }
}

struct SearchReply: Decodable {
    let id: UInt64?
    let hits: [SearchHit]?
    let valid: [Bool]?
    let error: String?

    init(id: UInt64?, hits: [SearchHit]?, valid: [Bool]?, error: String?) {
        self.id = id
        self.hits = hits
        self.valid = valid
        self.error = error
    }
}

// The handle is confined to this serial queue until the worker's last reference
// is released. The main actor only schedules requests and delivers replies.
final class CoreSearchWorker: @unchecked Sendable {
    private static let initialBinBufferCapacity = 64 * 1024
    private static let maxBinBufferCapacity = 16 * 1024 * 1024

    let queue: DispatchQueue
    private let database: URL
    private let root: URL?
    private let withNameIndex: Bool
    private let handleLock = NSLock()
    private var handle: OpaquePointer?
    private var binBuffer: [UInt8] = [UInt8](repeating: 0, count: CoreSearchWorker.initialBinBufferCapacity)

    init(label: String, database: URL, root: URL?, withNameIndex: Bool = true) {
        self.queue = DispatchQueue(label: label, qos: .userInitiated)
        self.database = database
        self.root = root
        self.withNameIndex = withNameIndex
    }

    deinit {
        // Queued work retains the worker, so no call can still be using the handle.
        lumen_session_close(handle)
    }

    func open() -> OpaquePointer? {
        handleLock.lock()
        if let existing = handle {
            handleLock.unlock()
            return existing
        }
        handleLock.unlock()
        let opened = database.path.withCString { db in
            if let root { return root.path.withCString { lumen_session_open_lane(db, $0, withNameIndex) } }
            return lumen_session_open_lane(db, nil, withNameIndex)
        }
        handleLock.lock()
        handle = opened
        handleLock.unlock()
        return opened
    }

    func interrupt() {
        handleLock.lock()
        defer { handleLock.unlock() }
        if let handle {
            lumen_session_interrupt(handle)
        }
    }

    func close() {
        handleLock.lock()
        let old = handle
        handle = nil
        handleLock.unlock()
        lumen_session_close(old)
    }

    func request(_ request: SearchRequest) throws -> SearchReply {
        guard let handle = open() else { throw SearchFailure("no usable index; run lumen index first") }
        if request.op == "recent" {
            let limit = UInt32(max(0, request.limit ?? 0))
            let checkAccess = request.check_access ?? false
            let hits = try executeBinaryHitsCall { outBuf, outCap, outRequired in
                lumen_session_recent_bin(handle, limit, checkAccess, outBuf, outCap, outRequired)
            }
            return SearchReply(id: request.id, hits: hits, valid: nil, error: nil)
        }
        if request.op == nil || request.op == "search",
           let mode = request.mode,
           mode == "name" || mode == "text" {
            let modeCode = mode == "name" ? UInt32(LUMEN_MODE_NAME) : UInt32(LUMEN_MODE_TEXT)
            let limit = UInt32(max(0, request.limit ?? 0))
            let checkAccess = request.check_access ?? false
            let queryBytes = Array((request.query ?? "").utf8)
            let hits = try queryBytes.withUnsafeBufferPointer { queryBuf in
                try executeBinaryHitsCall { outBuf, outCap, outRequired in
                    lumen_session_search_bin(
                        handle,
                        queryBuf.baseAddress,
                        queryBuf.count,
                        modeCode,
                        limit,
                        checkAccess,
                        outBuf,
                        outCap,
                        outRequired
                    )
                }
            }
            return SearchReply(id: request.id, hits: hits, valid: nil, error: nil)
        }
        let reply: SearchReply = try CoreFFI.decodeReply(request) { json in
            if request.op == "validate" {
                return lumen_session_validate_json(handle, json)
            }
            return lumen_session_search_json(handle, json)
        }
        guard reply.id == request.id || reply.id == nil && reply.error != nil else {
            throw SearchFailure("Invalid response from lumen core")
        }
        if let error = reply.error { throw SearchFailure(error) }
        return reply
    }

    private func executeBinaryHitsCall(
        _ call: (UnsafeMutablePointer<UInt8>?, Int, UnsafeMutablePointer<Int>) -> Int32
    ) throws -> [SearchHit] {
        for attempt in 0..<2 {
            var required = 0
            let cap = binBuffer.count
            let status: Int32 = binBuffer.withUnsafeMutableBufferPointer { buf in
                call(buf.baseAddress, cap, &required)
            }
            if status == Int32(LUMEN_BIN_OK) {
                return try decodeBinaryHits(requiredBytes: required)
            }
            if status == Int32(LUMEN_BIN_ERR_BUFFER_SMALL),
               attempt == 0,
               required > binBuffer.count,
               required <= Self.maxBinBufferCapacity {
                let nextCap = min(Self.maxBinBufferCapacity, max(required, binBuffer.count * 2))
                binBuffer = [UInt8](repeating: 0, count: nextCap)
                continue
            }
            if status == Int32(LUMEN_BIN_ERR_INVALID_ARG) {
                throw SearchFailure("Invalid binary search request")
            }
            throw SearchFailure("lumen core binary search failed (status \(status))")
        }
        throw SearchFailure("lumen core binary search buffer overflow")
    }

    private func decodeBinaryHits(requiredBytes: Int) throws -> [SearchHit] {
        let headerSize = MemoryLayout<LumenBinHitsHeader>.size
        let recordSize = MemoryLayout<LumenBinHitRecord>.size
        guard requiredBytes >= headerSize, requiredBytes <= binBuffer.count else {
            throw SearchFailure("Truncated binary search reply")
        }
        return try binBuffer.withUnsafeBytes { raw in
            let header = raw.loadUnaligned(fromByteOffset: 0, as: LumenBinHitsHeader.self)
            guard header.magic == UInt32(LUMEN_BIN_MAGIC),
                  header.version == UInt16(LUMEN_BIN_VERSION) else {
                throw SearchFailure("Invalid binary search header")
            }
            let totalBytes = Int(header.total_bytes)
            let hitCount = Int(header.hit_count)
            guard totalBytes >= headerSize,
                  totalBytes <= requiredBytes,
                  hitCount >= 0 else {
                throw SearchFailure("Invalid binary search payload bounds")
            }
            let (recordsBytes, overflow) = hitCount.multipliedReportingOverflow(by: recordSize)
            guard !overflow, recordsBytes <= totalBytes - headerSize else {
                throw SearchFailure("Invalid binary search record table bounds")
            }

            func readUTF8(offset: UInt32, length: UInt32) throws -> String {
                let start = Int(offset)
                let len = Int(length)
                guard start >= 0, len >= 0, start <= totalBytes, len <= totalBytes - start else {
                    throw SearchFailure("Invalid binary search string slice")
                }
                guard len > 0 else { return "" }
                return String(decoding: raw[start..<(start + len)], as: UTF8.self)
            }

            var hits: [SearchHit] = []
            hits.reserveCapacity(hitCount)
            for idx in 0..<hitCount {
                let recOff = headerSize + idx * recordSize
                let rec = raw.loadUnaligned(fromByteOffset: recOff, as: LumenBinHitRecord.self)
                let path = try readUTF8(offset: rec.path_off, length: rec.path_len)
                let name = try readUTF8(offset: rec.name_off, length: rec.name_len)
                let kind = try readUTF8(offset: rec.kind_off, length: rec.kind_len)
                let availability = try readUTF8(offset: rec.availability_off, length: rec.availability_len)
                let matchedBy = try readUTF8(offset: rec.matched_by_off, length: rec.matched_by_len)
                let snippet: String? = (rec.flags & UInt32(LUMEN_HIT_FLAG_HAS_SNIPPET)) != 0
                    ? try readUTF8(offset: rec.snippet_off, length: rec.snippet_len)
                    : nil
                let documentStamp: String? = (rec.flags & UInt32(LUMEN_HIT_FLAG_HAS_DOCUMENT_STAMP)) != 0
                    ? try readUTF8(offset: rec.document_stamp_off, length: rec.document_stamp_len)
                    : nil
                let pdfPage: Int? = (rec.flags & UInt32(LUMEN_HIT_FLAG_HAS_PDF_PAGE)) != 0
                    ? Int(rec.pdf_page)
                    : nil
                hits.append(SearchHit(
                    path: path,
                    name: name,
                    kind: kind,
                    availability: availability,
                    matched_by: matchedBy,
                    snippet: snippet,
                    document_stamp: documentStamp,
                    pdf_page: pdfPage
                ))
            }
            return hits
        }
    }

    func requestStatus(_ request: SearchRequest) throws -> Data {
        guard let handle = open() else { throw SearchFailure("no usable index; run lumen index first") }
        return try CoreFFI.decodeEnvelope(request, expectedID: request.id, payloadKey: "status") { json in
            lumen_session_status_json(handle, json)
        }
    }

    func requestExcerpt(_ request: SearchRequest) throws -> String? {
        guard let handle = open() else { return nil }
        struct ExcerptReply: Decodable {
            let id: UInt64?
            let context: String?
            let error: String?
        }
        let reply: ExcerptReply = try CoreFFI.decodeReply(request) { json in
            lumen_session_excerpt_json(handle, json)
        }
        guard reply.id == request.id || reply.id == nil && reply.error != nil else {
            throw SearchFailure("Invalid response from lumen core")
        }
        if let error = reply.error { throw SearchFailure(error) }
        return reply.context
    }
}

@MainActor
final class CoreSearchLane {
    private static let cancelledStatus = EngineResponse(
        exitStatus: -1,
        output: Data(),
        errors: Data("lumen core session closed".utf8)
    )

    private enum Job {
        case rpc(SearchRequest, ServeCompletion)
        case status(SearchRequest, [@MainActor (EngineResponse) -> Void])
        case excerpt(SearchRequest, @MainActor (String?) -> Void)
    }

    private struct Pending {
        let job: Job
        let explicit: Bool
        let discardable: Bool

        var mode: String? {
            if case .rpc(let request, _) = job { return request.mode }
            return nil
        }

        var op: String? {
            if case .rpc(let request, _) = job { return request.op }
            return nil
        }
    }

    let worker: CoreSearchWorker
    private var generation: UInt64 = 0
    private var active: Pending?
    private var queued: [Pending] = []
    var isBusy: Bool { active != nil }

    init(label: String, database: URL, root: URL?, withNameIndex: Bool = true) {
        worker = CoreSearchWorker(label: label, database: database, root: root, withNameIndex: withNameIndex)
    }

    func warm() { worker.queue.async { [worker] in _ = worker.open() } }

    func enqueue(_ request: SearchRequest, explicit: Bool = false, complete: @escaping ServeCompletion) {
        let pending = Pending(job: .rpc(request, complete), explicit: explicit, discardable: !explicit)
        if explicit { queued.insert(pending, at: 0) }
        else {
            if let mode = request.mode {
                queued.removeAll { $0.mode == mode || (mode == "name" && $0.op == "recent") }
            } else if request.op == "recent" {
                queued.removeAll { $0.op == "recent" }
            }
            if request.mode == "text", active?.discardable == true, active?.mode == "text" {
                worker.interrupt()
            }
            queued.append(pending)
        }
        sendNext()
    }

    func enqueueStatus(_ request: SearchRequest, complete: @escaping @MainActor (EngineResponse) -> Void) {
        if let index = queued.firstIndex(where: {
            if case .status(let existing, _) = $0.job {
                return existing.include_scope == request.include_scope
                    && existing.openai_url == request.openai_url
                    && existing.openai_model == request.openai_model
            }
            return false
        }), case .status(_, let callbacks) = queued[index].job {
            queued[index] = Pending(job: .status(request, callbacks + [complete]), explicit: false, discardable: false)
        } else {
            queued.append(Pending(job: .status(request, [complete]), explicit: false, discardable: false))
        }
        sendNext()
    }

    func enqueueExcerpt(_ request: SearchRequest, complete: @escaping @MainActor (String?) -> Void) {
        var superseded: [@MainActor (String?) -> Void] = []
        queued.removeAll {
            if case .excerpt(_, let oldComplete) = $0.job {
                superseded.append(oldComplete)
                return true
            }
            return false
        }
        for callback in superseded { callback(nil) }
        queued.insert(Pending(job: .excerpt(request, complete), explicit: true, discardable: false), at: 0)
        sendNext()
    }

    func discardQueued() {
        queued.removeAll { $0.discardable }
        if active?.discardable == true, active?.mode == "text" {
            worker.interrupt()
        }
    }

    func close() {
        if active?.mode == "text" {
            worker.interrupt()
        }
        var settledStatusCallbacks: [@MainActor (EngineResponse) -> Void] = []
        var settledExcerptCallbacks: [@MainActor (String?) -> Void] = []
        if case .status(_, let callbacks) = active?.job {
            settledStatusCallbacks.append(contentsOf: callbacks)
        } else if case .excerpt(_, let callback) = active?.job {
            settledExcerptCallbacks.append(callback)
        }
        for pending in queued {
            if case .status(_, let callbacks) = pending.job {
                settledStatusCallbacks.append(contentsOf: callbacks)
            } else if case .excerpt(_, let callback) = pending.job {
                settledExcerptCallbacks.append(callback)
            }
        }
        generation &+= 1
        active = nil
        queued.removeAll()
        worker.queue.async { [worker] in worker.close() }
        if !settledStatusCallbacks.isEmpty || !settledExcerptCallbacks.isEmpty {
            let cancelled = Self.cancelledStatus
            DispatchQueue.main.async {
                for callback in settledStatusCallbacks { callback(cancelled) }
                for callback in settledExcerptCallbacks { callback(nil) }
            }
        }
    }

    private func sendNext() {
        guard !isBusy, !queued.isEmpty else { return }
        let next = queued.removeFirst(), generation = generation
        active = next
        worker.queue.async { [weak self, worker] in
            switch next.job {
            case .rpc(let request, let complete):
                let result = Result { try worker.request(request) }.mapError {
                    $0 as? SearchFailure ?? SearchFailure($0.localizedDescription)
                }
                DispatchQueue.main.async { [weak self] in
                    guard let self, self.generation == generation else { return }
                    self.active = nil
                    complete(result)
                    self.sendNext()
                }
            case .status(let request, let callbacks):
                let response: EngineResponse
                do {
                    let payload = try worker.requestStatus(request)
                    response = EngineResponse(exitStatus: 0, output: payload, errors: Data())
                } catch {
                    let message = (error as? SearchFailure)?.detail ?? error.localizedDescription
                    response = EngineResponse(exitStatus: 1, output: Data(), errors: Data(message.utf8))
                }
                DispatchQueue.main.async { [weak self] in
                    guard let self, self.generation == generation else { return }
                    self.active = nil
                    for complete in callbacks { complete(response) }
                    self.sendNext()
                }
            case .excerpt(let request, let complete):
                let context = try? worker.requestExcerpt(request)
                DispatchQueue.main.async { [weak self] in
                    guard let self, self.generation == generation else { return }
                    self.active = nil
                    complete(context)
                    self.sendNext()
                }
            }
        }
    }
}

@MainActor
final class CoreSearchConnection {
    let nameLane: CoreSearchLane
    let textLane: CoreSearchLane

    var isNameBusy: Bool { nameLane.isBusy }
    var isBusy: Bool { nameLane.isBusy || textLane.isBusy }

    init(database: URL, root: URL?) {
        nameLane = CoreSearchLane(label: "lumen.core.name", database: database, root: root, withNameIndex: true)
        textLane = CoreSearchLane(label: "lumen.core.text", database: database, root: root, withNameIndex: false)
    }

    func warm() { nameLane.warm() }

    func enqueue(_ request: SearchRequest, explicit: Bool = false, complete: @escaping ServeCompletion) {
        let target = (request.op == "recent" || request.mode == "name") ? nameLane : textLane
        target.enqueue(request, explicit: explicit, complete: complete)
    }

    func status(_ request: SearchRequest, complete: @escaping @MainActor (EngineResponse) -> Void) {
        textLane.enqueueStatus(request, complete: complete)
    }

    func excerpt(_ request: SearchRequest, complete: @escaping @MainActor (String?) -> Void) {
        textLane.enqueueExcerpt(request, complete: complete)
    }

    func discardQueued() {
        nameLane.discardQueued()
        textLane.discardQueued()
    }

    func close() {
        nameLane.close()
        textLane.close()
    }
}

struct SemanticHandleConfig: Equatable {
    let database: URL
    let gemmaHome: URL?
    let openAIURL: String?
    let openAIModel: String?
    let projector: URL?
}

// The handle is confined to this serial queue until the worker's last reference
// is released. The main actor only schedules requests, idle shutdowns, and replies.
final class CoreSemanticWorker: @unchecked Sendable {
    let queue: DispatchQueue
    private let config: SemanticHandleConfig
    private var handle: OpaquePointer?

    init(label: String, config: SemanticHandleConfig) {
        self.queue = DispatchQueue(label: label, qos: .userInitiated)
        self.config = config
    }

    deinit {
        lumen_semantic_close(handle)
    }

    func open() -> OpaquePointer? {
        if let handle { return handle }
        struct ConfigPayload: Encodable {
            let gemma_home: String?
            let openai_url: String?
            let openai_model: String?
            let projector: String?
        }
        let payload = ConfigPayload(
            gemma_home: config.gemmaHome?.path,
            openai_url: config.openAIURL,
            openai_model: config.openAIModel,
            projector: config.projector?.path
        )
        guard var bytes = try? JSONEncoder().encode(payload) else { return nil }
        bytes.append(0)
        handle = config.database.path.withCString { db in
            bytes.withUnsafeBytes { buffer in
                lumen_semantic_open_json(db, buffer.bindMemory(to: CChar.self).baseAddress)
            }
        }
        return handle
    }

    func trimIdle(maxIdleSeconds: UInt64 = 0) -> Bool {
        guard let handle else { return false }
        return lumen_semantic_trim_idle(handle, maxIdleSeconds) == 1
    }

    func close() {
        lumen_semantic_close(handle)
        handle = nil
    }

    func request(_ request: SearchRequest) throws -> SearchReply {
        guard let handle = open() else { throw SearchFailure("failed to open semantic search handle") }
        let reply: SearchReply = try CoreFFI.decodeReply(request) { json in
            lumen_semantic_search_json(handle, json)
        }
        guard reply.id == request.id || reply.id == nil && reply.error != nil else {
            throw SearchFailure("Invalid response from lumen core")
        }
        if let error = reply.error { throw SearchFailure(error) }
        return reply
    }
}

@MainActor
final class CoreSemanticLane {
    private struct Pending {
        let request: SearchRequest
        let explicit: Bool
        let complete: ServeCompletion
    }

    let worker: CoreSemanticWorker
    private var idleTimeout: TimeInterval
    private var generation: UInt64 = 0
    private var active: Pending?
    private var queued: [Pending] = []
    private var idleWorkItem: DispatchWorkItem?
    var isBusy: Bool { active != nil }

    init(label: String, config: SemanticHandleConfig, idleTimeout: TimeInterval) {
        self.worker = CoreSemanticWorker(label: label, config: config)
        self.idleTimeout = idleTimeout
    }

    func updateIdleTimeout(_ timeout: TimeInterval) {
        idleTimeout = timeout
        if active == nil && queued.isEmpty && idleWorkItem != nil {
            armIdleTimeout()
        }
    }

    func enqueue(_ request: SearchRequest, explicit: Bool = false, complete: @escaping ServeCompletion) {
        idleWorkItem?.cancel()
        idleWorkItem = nil
        let pending = Pending(request: request, explicit: explicit, complete: complete)
        if explicit {
            queued.insert(pending, at: 0)
        } else {
            if let mode = request.mode {
                queued.removeAll { !$0.explicit && $0.request.mode == mode }
            }
            queued.append(pending)
        }
        sendNext()
    }

    func discardQueued() {
        queued.removeAll { !$0.explicit }
    }

    func stop() {
        idleWorkItem?.cancel()
        idleWorkItem = nil
        generation &+= 1
        active = nil
        queued.removeAll()
        worker.queue.async { [worker] in worker.close() }
    }

    private func sendNext() {
        guard !isBusy, !queued.isEmpty else { return }
        idleWorkItem?.cancel()
        idleWorkItem = nil
        let next = queued.removeFirst(), generation = generation
        active = next
        worker.queue.async { [weak self, worker] in
            let result = Result { try worker.request(next.request) }.mapError {
                $0 as? SearchFailure ?? SearchFailure($0.localizedDescription)
            }
            DispatchQueue.main.async { [weak self] in
                guard let self, self.generation == generation else { return }
                self.active = nil
                next.complete(result)
                self.sendNext()
                if self.active == nil && self.queued.isEmpty {
                    self.armIdleTimeout()
                }
            }
        }
    }

    private func armIdleTimeout() {
        idleWorkItem?.cancel()
        let armedGeneration = generation
        // Two-stage idle eviction:
        // Stage 1 (short idle): release cached vector matrices via `trimIdle` while keeping the hot Gemma model loaded.
        // Stage 2 (long idle): close the full semantic handle to reclaim model memory.
        if idleTimeout >= 4 {
            let trimDelay = max(1, min(60, floor(idleTimeout * 0.35)))
            let closeDelay = max(1, idleTimeout - trimDelay)
            let trimTTL = UInt64(max(1, Int(trimDelay) - 1))
            let stage1 = DispatchWorkItem { [weak self] in
                MainActor.assumeIsolated {
                    guard let self, self.generation == armedGeneration,
                          self.active == nil, self.queued.isEmpty else { return }
                    self.worker.queue.async { [worker = self.worker] in
                        _ = worker.trimIdle(maxIdleSeconds: trimTTL)
                    }
                    let stage2 = DispatchWorkItem { [weak self] in
                        MainActor.assumeIsolated {
                            guard let self, self.generation == armedGeneration,
                                  self.active == nil, self.queued.isEmpty else { return }
                            self.idleWorkItem = nil
                            self.worker.queue.async { [worker = self.worker] in worker.close() }
                        }
                    }
                    self.idleWorkItem = stage2
                    DispatchQueue.main.asyncAfter(deadline: .now() + closeDelay, execute: stage2)
                }
            }
            idleWorkItem = stage1
            DispatchQueue.main.asyncAfter(deadline: .now() + trimDelay, execute: stage1)
            return
        }
        let item = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.generation == armedGeneration,
                      self.active == nil, self.queued.isEmpty else { return }
                self.idleWorkItem = nil
                self.worker.queue.async { [worker = self.worker] in worker.close() }
            }
        }
        idleWorkItem = item
        DispatchQueue.main.asyncAfter(deadline: .now() + idleTimeout, execute: item)
    }
}

@MainActor
private final class SearchConnection {
    private struct Pending {
        let request: SearchRequest
        let explicit: Bool
        let complete: ServeCompletion
    }

    private let process = Process()
    private let stdin = Pipe(), stdout = Pipe(), stderr = Pipe()
    private let inputQueue = DispatchQueue(label: "lumen.pipe.stdin", qos: .userInitiated)
    private var active: Pending?
    private var queued: [Pending] = []
    private let requestTimeout: Duration
    private let idleTimeout: Duration?
    private let restartWith: (SearchRequest, Bool, @escaping ServeCompletion) -> Void
    private var deadline: Task<Void, Never>?
    private var stopped = false

    var isRunning: Bool { !stopped && process.isRunning }
    var isBusy: Bool { active != nil }

    init(executable: URL, arguments: [String], requestTimeout: Duration, idleTimeout: Duration?,
         restartWith: @escaping (SearchRequest, Bool, @escaping ServeCompletion) -> Void) {
        self.requestTimeout = requestTimeout
        self.idleTimeout = idleTimeout
        self.restartWith = restartWith
        process.executableURL = executable
        process.arguments = arguments
        process.standardInput = stdin
        process.standardOutput = stdout
        process.standardError = stderr
    }

    func start() throws {
        // A child that exits while a request is written must not signal the launcher.
        _ = fcntl(stdin.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1)
        try process.run()
        let process = self.process
        let output = stdout.fileHandleForReading
        let errors = stderr.fileHandleForReading
        LauncherEngine.drain(process, priority: .userInitiated, readOutput: { [weak self] in
            LauncherEngine.readLines(output) { bytes in
                DispatchQueue.main.async { [weak self] in self?.reply(bytes) }
            }
            return Data()
        }, readErrors: { LauncherEngine.readTail(errors) }) { [weak self] response in
            self?.fail(SearchFailure(response.diagnostic))
        }
    }

    func enqueue(_ request: SearchRequest, explicit: Bool, aheadOfQueue: Bool = false,
                 complete: @escaping ServeCompletion) {
        let pending = Pending(request: request, explicit: explicit, complete: complete)
        if explicit || aheadOfQueue { queued.insert(pending, at: 0) }
        else {
            if let mode = request.mode { queued.removeAll { $0.request.mode == mode } }
            queued.append(pending)
        }
        sendNext()
    }

    func discardQueued() { queued.removeAll { !$0.explicit } }

    func stop() {
        guard !stopped else { return }
        stopped = true
        deadline?.cancel()
        deadline = nil
        active = nil
        queued.removeAll()
        if process.isRunning { process.terminate() }
        let input = stdin.fileHandleForWriting
        inputQueue.async { try? input.close() }
    }

    private func sendNext() {
        guard active == nil, !queued.isEmpty else { return }
        let next = queued.removeFirst()
        active = next
        armDeadline(requestID: next.request.id)
        let input = stdin.fileHandleForWriting
        let request = next.request
        inputQueue.async { [weak self] in
            do {
                var bytes = try JSONEncoder().encode(request)
                bytes.append(10)
                try input.write(contentsOf: bytes)
            } catch {
                DispatchQueue.main.async { [weak self] in
                    guard let self, self.active?.request.id == request.id else { return }
                    self.fail(SearchFailure(error.localizedDescription))
                }
            }
        }
    }

    private func reply(_ bytes: Data) {
        guard let active else { return }
        guard let reply = try? JSONDecoder().decode(SearchReply.self, from: bytes),
              reply.id == active.request.id || reply.id == nil && reply.error != nil
        else {
            fail(SearchFailure("Invalid response from lumen serve"))
            return
        }
        self.active = nil
        deadline?.cancel()
        deadline = nil
        if let error = reply.error { active.complete(.failure(SearchFailure(error))) }
        else { active.complete(.success(reply)) }
        if !stopped && self.active == nil && queued.isEmpty { armDeadline() }
        sendNext()
    }

    private func armDeadline(requestID: UInt64? = nil) {
        deadline?.cancel()
        guard let timeout = requestID == nil ? idleTimeout : requestTimeout else { return }
        deadline = Task { @MainActor [weak self] in
            try? await Task.sleep(for: timeout)
            guard !Task.isCancelled, let self, self.active?.request.id == requestID else { return }
            let active = self.active, queued = self.queued
            self.stop()
            guard let active else { return }
            // Install the replacement before notifying a caller that may submit again.
            for item in queued { self.restartWith(item.request, item.explicit, item.complete) }
            active.complete(.failure(SearchFailure("lumen search request timed out")))
        }
    }

    private func fail(_ error: SearchFailure) {
        let pending = [active].compactMap { $0 } + queued
        stop()
        pending.forEach { $0.complete(.failure(error)) }
    }
}
