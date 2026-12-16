import AppKit
import ServiceManagement
import SwiftUI

enum SettingsPage: String, CaseIterable, Identifiable {
    case general, index, translation, quicklinks, snippets, scripts, advanced

    var id: Self { self }

    @MainActor func title(_ model: Launcher) -> String {
        switch self {
        case .general: return model.t("通用", "General")
        case .index: return model.t("索引", "Index")
        case .translation: return model.t("AI 与模型", "AI & Models")
        case .quicklinks: return model.t("快捷链接", "Quicklinks")
        case .snippets: return model.t("常用短语", "Snippets")
        case .scripts: return model.t("脚本与指令", "Scripts")
        case .advanced: return model.t("状态与关于", "Status & About")
        }
    }

    @MainActor func subtitle(_ model: Launcher) -> String {
        switch self {
        case .general: return model.t("快捷键、权限、外观与剪贴板", "Shortcut, permissions, appearance & clipboard")
        case .index: return model.t("目录范围、过滤与外置盘", "Folders, filters & volumes")
        case .translation: return model.t("语义、搜图与翻译服务", "Embeddings, images & AI")
        case .quicklinks: return model.t("搜索别名与常用网页", "Aliases & web shortcuts")
        case .snippets: return model.t("固定短语与变量模板", "Saved phrases & templates")
        case .scripts: return model.t("本地脚本与快捷指令", "Local scripts & Shortcuts")
        case .advanced: return model.t("监听、统计、更新与维护", "Watch, status & maintenance")
        }
    }

    var symbol: String {
        switch self {
        case .general: return "gearshape"
        case .index: return "folder.badge.gearshape"
        case .translation: return "sparkles"
        case .quicklinks: return "link"
        case .snippets: return "text.badge.plus"
        case .scripts: return "terminal"
        case .advanced: return "waveform.path.ecg"
        }
    }
}

enum ScopeFolders {
    case include, exclude, content

    var paths: WritableKeyPath<IndexScope, [String]> {
        switch self {
        case .include: return \.allow
        case .exclude: return \.deny
        case .content: return \.contentFolders
        }
    }

    @MainActor func title(_ model: Launcher) -> String {
        switch self {
        case .include: return model.t("仅包括", "Include Only")
        case .exclude: return model.t("排除", "Exclude")
        case .content: return model.t("内容目录", "Content Folders")
        }
    }
}

@MainActor
final class SettingsSession: ObservableObject {
    let model: Launcher
    let indexStatus: IndexStatusState
    private let pageChanged: (SettingsPage?, SettingsPage?) -> Void
    @Published var page: SettingsPage? = .general {
        didSet { if page != oldValue { pageChanged(oldValue, page) } }
    }
    @Published var pendingSnippetContent: String?
    @Published private(set) var draft: IndexScope?
    @Published private(set) var launchAtLogin = false
    @Published private(set) var loginItemNeedsApproval = false
    @Published private(set) var loginItemFailed = false
    @Published private(set) var contentPreview: ContentScopePreview?
    @Published private(set) var previewLoading = false
    let canManageLoginItem: Bool
    private var previewProcess: Process?
    private var previewGeneration = 0

    init(model: Launcher, indexStatus: IndexStatusState? = nil, manageLoginItem: Bool,
         pageChanged: @escaping (SettingsPage?, SettingsPage?) -> Void) {
        self.model = model
        self.indexStatus = indexStatus ?? model.indexStatus
        self.pageChanged = pageChanged
        canManageLoginItem = manageLoginItem && Bundle.main.bundleURL.pathExtension == "app"
    }

    func refreshLoginItem() {
        guard canManageLoginItem else { return }
        let status = SMAppService.mainApp.status
        loginItemNeedsApproval = status == .requiresApproval
        launchAtLogin = status == .enabled || loginItemNeedsApproval
    }

    func setLaunchAtLogin(_ enabled: Bool) {
        guard canManageLoginItem else { return }
        do {
            if enabled { try SMAppService.mainApp.register() }
            else { try SMAppService.mainApp.unregister() }
            loginItemFailed = false
        } catch { loginItemFailed = true }
        refreshLoginItem()
    }

    private var baseline: IndexScope {
        var scope = (!indexStatus.scopePending ? indexStatus.savedScope : nil) ?? indexStatus.scope
        // The engine materializes derived roots in the saved scope.
        if scope.roots == scope.allow || (scope.roots == ["/"] && scope.allow.isEmpty) { scope.roots = [] }
        return scope
    }

    var scope: IndexScope { draft ?? baseline }
    var hasChanges: Bool { draft.map { $0 != baseline } ?? false }

    var canEditScope: Bool {
        indexStatus.indexPhase != .checking && (indexStatus.savedScope != nil || model.needsScopeSetup)
    }
    var canApply: Bool { canEditScope && model.canApplyScope && (hasChanges || model.needsScopeSetup) }

    var canRebuild: Bool {
        model.canApplyScope && indexStatus.savedScope != nil && indexStatus.indexPhase == .ready && !indexStatus.scopePending
    }

    func setDocuments(_ enabled: Bool) {
        var next = scope
        next.documents = enabled
        draft = next
    }

    func add(_ urls: [URL], to group: ScopeFolders) {
        var next = scope
        var seen = Set(next[keyPath: group.paths])
        let paths = urls.filter(\.isFileURL).map(IndexScope.folderPath)
        next[keyPath: group.paths].append(contentsOf: paths.filter { seen.insert($0).inserted })
        if next != scope { draft = next }
        if group == .content { refreshContentPreview() }
    }

    func remove(_ path: String, from group: ScopeFolders) {
        var next = scope
        next[keyPath: group.paths].removeAll { $0 == path }
        if next != scope { draft = next }
        if group == .content { refreshContentPreview() }
    }

    func discard() {
        draft = nil
        refreshContentPreview()
    }

    var contentFilter: ContentFilter { scope.content_filter ?? ContentFilter() }

    func updateContentFilter(_ change: (inout ContentFilter) -> Void) {
        var filter = contentFilter
        change(&filter)
        var next = scope
        // Leave an untouched default unset so a saved scope without a filter shows no pending change.
        next.content_filter = filter == ContentFilter() && baseline.content_filter == nil ? nil : filter
        guard next != scope else { return }
        draft = next
        refreshContentPreview()
    }

    var filenameFilter: FilenameFilter { scope.filename_filter ?? FilenameFilter() }

    func updateFilenameFilter(_ change: (inout FilenameFilter) -> Void) {
        var filter = filenameFilter
        change(&filter)
        var next = scope
        // Keep an explicit empty filter when clearing a previously saved rule so `--filename-filter-json {}` is sent.
        next.filename_filter = filter.isEmpty && baseline.filename_filter == nil ? nil : filter
        guard next != scope else { return }
        draft = next
    }

    func excludeNoise(_ folder: ContentScopePreview.Subfolder) {
        updateContentFilter { filter in
            if !filter.deny_folders.contains(folder.path) { filter.deny_folders.append(folder.path) }
        }
    }

    /// Settings-only, read-only engine query; never runs on the launcher hot path.
    func refreshContentPreview() {
        previewGeneration &+= 1
        let generation = previewGeneration
        if previewProcess?.isRunning == true { previewProcess?.terminate() }
        previewProcess = nil
        let roots = scope.contentFolders
        guard !roots.isEmpty else {
            contentPreview = nil
            previewLoading = false
            return
        }
        previewLoading = true
        previewProcess = model.previewContentScope(roots: roots, filter: scope.content_filter) { [weak self] preview in
            guard let self, self.previewGeneration == generation else { return }
            self.previewProcess = nil
            self.previewLoading = false
            self.contentPreview = preview
        }
    }

    func apply() {
        guard canApply else { return }
        let requested = scope
        draft = nil
        model.applyScope(requested)
    }
}

struct LauncherSettings: View {
    @ObservedObject var model: Launcher
    @ObservedObject var indexStatus: IndexStatusState
    @ObservedObject var session: SettingsSession
    let translation: TranslationPanelModel
    let volumes: ExternalVolumeCatalog
    @ObservedObject var images: LauncherImageSearch
    let clipboard: ClipboardManager
    @ObservedObject var windowManagement: WindowManagement
    @ObservedObject var scriptCatalog: LauncherScriptCatalog
    let updates: UpdateSettings?
    let chooseScriptsFolder: () -> Void
    let chooseImageFolder: () -> Void
    let chooseImageProjector: () -> Void
    let chooseQuicklinkFolder: (@escaping (URL) -> Void) -> Void
    let recordShortcut: (NSEvent) -> Void
    let disableShortcut: () -> Void
    var onShortcutRecordingChanged: (Bool) -> Void = { _ in }
    let chooseDirectories: (ScopeFolders) -> Void
    let chooseDiagnosticFile: () -> Void
    var exportDiagnostics: () -> String? = { nil }
    @State private var confirmRebuild = false
    @State private var diagnosticsExportMessage: String?
    @State private var diagnosticsExportIsError = false
    @State private var advancedMaintenanceExpanded = false
    @State private var panelKeybindingsExpanded = false
    @State private var permissionsExpanded = false
    @State private var localEmbeddingAdvancedExpanded = false
    @State private var searchQuery = ""
    @State private var selectedSearchIndex = 0
    @State private var pendingScrollAnchorID: String?
    @State private var scrollRequestToken = 0
    @State private var highlightedAnchorID: String?
    @State private var highlightClearWorkItem: DispatchWorkItem?
    @FocusState private var sidebarFocus: SettingsPage?
    @FocusState private var searchFieldFocused: Bool

    private var page: SettingsPage { session.page ?? .general }
    private var trimmedSearchQuery: String { searchQuery.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var searchResults: [SettingsCatalogEntry] {
        guard !trimmedSearchQuery.isEmpty else { return [] }
        return SettingsCatalogStore.shared.search(trimmedSearchQuery)
    }

    static func aboutDisplayTitle() -> String { "Lumen" }

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            LumenSettingsHairline()
                .frame(width: 1)
                .frame(maxHeight: .infinity)
            VStack(spacing: 0) {
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: SettingsTheme.spacingLG) {
                            pageHeader
                            switch page {
                            case .general: general
                            case .index: indexAndPrivacy
                            case .quicklinks:
                                QuicklinksView(model: model, library: model.shortcuts, chooseFolder: chooseQuicklinkFolder)
                                    .settingsSearchAnchor("settings-sec-quicklinks", highlighted: highlightedAnchorID)
                            case .snippets:
                                SnippetSettingsView(
                                    model: model,
                                    library: model.snippets,
                                    clipboardPreviewText: { clipboard.currentPasteboardPreviewText() },
                                    prefillContent: $session.pendingSnippetContent
                                )
                                .settingsSearchAnchor("settings-sec-snippets", highlighted: highlightedAnchorID)
                            case .translation: aiAndModels
                            case .scripts: scriptsAndShortcuts
                            case .advanced: statusAndAbout
                            }
                        }
                        .frame(maxWidth: 640, alignment: .leading)
                        .padding(.horizontal, 28)
                        .padding(.vertical, 24)
                        .frame(maxWidth: .infinity)
                    }
                    .onAppear {
                        executePendingScroll(proxy: proxy)
                    }
                    .onChange(of: scrollRequestToken) { _, _ in
                        executePendingScroll(proxy: proxy)
                    }
                }
                .id(page)
                if page == .index { applyBar }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(SettingsTheme.canvasBackground)
        }
        .background {
            Button("") { searchFieldFocused = true }
                .keyboardShortcut("f", modifiers: .command)
                .frame(width: 0, height: 0)
                .opacity(0.001)
                .accessibilityHidden(true)
        }
        .environment(\.lumenSettingsZh, model.zh)
        .frame(minWidth: 740, minHeight: 560)
        .toggleStyle(.switch)
        .labeledContentStyle(SettingsValueStyle())
    }

    // MARK: - Sidebar (198pt Warm Editorial)

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Lumen")
                    .font(.system(size: 16, weight: .bold))
                    .foregroundStyle(LumenTheme.textPrimary)
                Text(model.t("偏好设置", "Preferences"))
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(LumenTheme.textTertiary)
            }
            .padding(.horizontal, 16)
            .padding(.top, 34)
            .padding(.bottom, 10)

            sidebarSearchField
                .padding(.horizontal, 10)
                .padding(.bottom, 10)

            ScrollView {
                if trimmedSearchQuery.isEmpty {
                    VStack(spacing: 3) {
                        ForEach(SettingsPage.allCases) { item in
                            navPill(item)
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.bottom, 12)
                    .onMoveCommand(perform: navigateSidebar)
                } else {
                    sidebarSearchResultsView
                        .padding(.horizontal, 10)
                        .padding(.bottom, 12)
                }
            }

            Spacer(minLength: 0)

            LumenSettingsHairline()
                .padding(.horizontal, 14)

            HStack(spacing: 7) {
                Image(nsImage: NSApp.applicationIconImage)
                    .resizable()
                    .interpolation(.high)
                    .frame(width: 18, height: 18)
                    .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
                    .accessibilityHidden(true)
                Text("v\(version)")
                    .font(.system(size: 11, weight: .medium).monospacedDigit())
                    .foregroundStyle(SettingsTheme.textSecondary)
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(model.t("设置页面", "Settings Pages"))
        .frame(width: 198)
        .background(SettingsTheme.sidebarBackground)
    }

    private func navPill(_ item: SettingsPage) -> some View {
        let selected = item == page
        let showUpdateDot = item == .advanced && updates?.release != nil
        return Button {
            session.page = item
        } label: {
            HStack(spacing: 9) {
                Image(systemName: item.symbol)
                    .font(.system(size: 13.5, weight: selected ? .semibold : .medium))
                    .foregroundStyle(selected ? LumenTheme.amber : LumenTheme.textSecondary)
                    .frame(width: 18, alignment: .center)
                    .accessibilityHidden(true)
                Text(item.title(model))
                    .font(.system(size: 13, weight: selected ? .semibold : .medium))
                    .foregroundStyle(selected ? LumenTheme.navActiveTitle : LumenTheme.textPrimary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 2)
                if showUpdateDot {
                    Circle()
                        .fill(LumenTheme.amber)
                        .frame(width: 6, height: 6)
                        .accessibilityHidden(true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.leading, 12)
            .padding(.trailing, 10)
            .padding(.vertical, 8)
            .background(
                RoundedRectangle(cornerRadius: LumenTheme.cornerMD, style: .continuous)
                    .fill(selected ? LumenTheme.navActiveBackground : Color.clear)
            )
            .overlay(alignment: .leading) {
                if selected {
                    RoundedRectangle(cornerRadius: 1.5, style: .continuous)
                        .fill(LumenTheme.navActiveIndicator)
                        .frame(width: 3, height: 18)
                        .padding(.leading, 3)
                        .accessibilityHidden(true)
                }
            }
            .lumenFocusRing(isFocused: sidebarFocus == item, cornerRadius: LumenTheme.cornerMD)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .focused($sidebarFocus, equals: item)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier("settings.page.\(item.rawValue)")
    }

    private func navigateSidebar(_ direction: MoveCommandDirection) {
        guard let current = sidebarFocus, let index = SettingsPage.allCases.firstIndex(of: current) else { return }
        let next: Int
        switch direction {
        case .up: next = index - 1
        case .down: next = index + 1
        default: return
        }
        guard SettingsPage.allCases.indices.contains(next) else { return }
        let destination = SettingsPage.allCases[next]
        sidebarFocus = destination
        session.page = destination
    }

    private var sidebarSearchField: some View {
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(searchFieldFocused ? LumenTheme.amber : LumenTheme.textTertiary)
                .accessibilityHidden(true)
            TextField(
                "",
                text: $searchQuery,
                prompt: Text(model.t("搜索设置…", "Search settings…"))
                    .foregroundStyle(LumenTheme.textTertiary)
            )
            .textFieldStyle(.plain)
            .font(.system(size: 12))
            .foregroundStyle(LumenTheme.textPrimary)
            .focused($searchFieldFocused)
            .accessibilityIdentifier("settings.search.input")
            .onChange(of: searchQuery) { _, _ in
                selectedSearchIndex = 0
            }
            .onKeyPress(.downArrow) {
                let count = searchResults.count
                guard count > 0 else { return .ignored }
                selectedSearchIndex = (selectedSearchIndex + 1) % count
                return .handled
            }
            .onKeyPress(.upArrow) {
                let count = searchResults.count
                guard count > 0 else { return .ignored }
                selectedSearchIndex = (selectedSearchIndex - 1 + count) % count
                return .handled
            }
            .onKeyPress(.return) {
                let matches = searchResults
                guard !matches.isEmpty else { return .ignored }
                let idx = min(max(0, selectedSearchIndex), matches.count - 1)
                jumpToSetting(matches[idx])
                return .handled
            }
            .onKeyPress(.escape) {
                guard !searchQuery.isEmpty else { return .ignored }
                searchQuery = ""
                selectedSearchIndex = 0
                searchFieldFocused = false
                return .handled
            }

            if !searchQuery.isEmpty {
                Button {
                    searchQuery = ""
                    selectedSearchIndex = 0
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 11.5))
                        .foregroundStyle(LumenTheme.textTertiary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(model.t("清除搜索", "Clear search"))
                .accessibilityIdentifier("settings.search.clear")
            } else {
                Text("⌘F")
                    .font(.system(size: 9.5, weight: .medium))
                    .foregroundStyle(LumenTheme.textTertiary.opacity(0.75))
                    .accessibilityHidden(true)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 5.5)
        .background(
            RoundedRectangle(cornerRadius: LumenTheme.cornerMD, style: .continuous)
                .fill(LumenTheme.inputBackground)
        )
        .overlay(
            RoundedRectangle(cornerRadius: LumenTheme.cornerMD, style: .continuous)
                .strokeBorder(LumenTheme.inputBorder(contrast: .standard), lineWidth: 0.75)
                .allowsHitTesting(false)
        )
        .lumenFocusRing(isFocused: searchFieldFocused, cornerRadius: LumenTheme.cornerMD)
    }

    @ViewBuilder
    private var sidebarSearchResultsView: some View {
        let matches = searchResults
        if matches.isEmpty {
            VStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 18))
                    .foregroundStyle(LumenTheme.textTertiary)
                    .padding(.top, 16)
                Text(model.t("未找到匹配设置", "No matching settings"))
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(LumenTheme.textSecondary)
                Text(model.t("试试中文、英文或拼音简称（如 kjj / cb / gemma）",
                             "Try English, Chinese, or keywords (e.g. shortcut / cb / gemma)"))
                    .font(.system(size: 10.5))
                    .foregroundStyle(LumenTheme.textTertiary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: .infinity)
            .padding(.horizontal, 6)
        } else {
            VStack(alignment: .leading, spacing: 4) {
                Text(model.t("找到 \(matches.count) 项设置", "\(matches.count) matching settings"))
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(LumenTheme.textTertiary)
                    .padding(.horizontal, 6)
                    .padding(.bottom, 2)

                ForEach(Array(matches.enumerated()), id: \.element.id) { idx, entry in
                    let isSelected = idx == min(max(0, selectedSearchIndex), matches.count - 1)
                    Button {
                        selectedSearchIndex = idx
                        jumpToSetting(entry)
                    } label: {
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 5) {
                                Text(entry.title(zh: model.zh))
                                    .font(.system(size: 12, weight: .semibold))
                                    .foregroundStyle(isSelected ? LumenTheme.navActiveTitle : LumenTheme.textPrimary)
                                    .lineLimit(1)
                                    .truncationMode(.tail)
                                Spacer(minLength: 2)
                                Text(entry.tab.badgeTitle(zh: model.zh))
                                    .font(.system(size: 9.5, weight: .medium))
                                    .foregroundStyle(LumenTheme.amber)
                                    .padding(.horizontal, 5)
                                    .padding(.vertical, 1.5)
                                    .background(Capsule().fill(LumenTheme.amber.opacity(0.12)))
                                    .fixedSize()
                            }
                            Text(entry.summary(zh: model.zh))
                                .font(.system(size: 10.5))
                                .foregroundStyle(LumenTheme.textSecondary)
                                .lineLimit(2)
                                .multilineTextAlignment(.leading)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.leading, 10)
                        .padding(.trailing, 8)
                        .padding(.vertical, 7)
                        .background(
                            RoundedRectangle(cornerRadius: LumenTheme.cornerMD, style: .continuous)
                                .fill(isSelected ? LumenTheme.navActiveBackground : Color.clear)
                        )
                        .overlay(alignment: .leading) {
                            if isSelected {
                                RoundedRectangle(cornerRadius: 1.5, style: .continuous)
                                    .fill(LumenTheme.navActiveIndicator)
                                    .frame(width: 3, height: 22)
                                    .padding(.leading, 3)
                                    .accessibilityHidden(true)
                            }
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("settings.search.result.\(entry.id)")
                }
            }
        }
    }

    private func jumpToSetting(_ entry: SettingsCatalogEntry) {
        if let expand = entry.expand_target {
            switch expand {
            case .panelKeybindings: panelKeybindingsExpanded = true
            case .systemPermissions: permissionsExpanded = true
            case .advancedMaintenance: advancedMaintenanceExpanded = true
            case .localEmbeddingEngine: localEmbeddingAdvancedExpanded = true
            }
        }
        pendingScrollAnchorID = entry.anchor_id
        session.page = entry.tab.page
        scrollRequestToken &+= 1
        triggerHighlightFlash(anchorID: entry.anchor_id)
    }

    private func executePendingScroll(proxy: ScrollViewProxy) {
        guard let anchorID = pendingScrollAnchorID else { return }
        pendingScrollAnchorID = nil
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.08) {
            if LumenMotion.prefersReducedMotion {
                proxy.scrollTo(anchorID, anchor: .center)
            } else {
                withAnimation(.easeOut(duration: 0.24)) {
                    proxy.scrollTo(anchorID, anchor: .center)
                }
            }
        }
    }

    private func triggerHighlightFlash(anchorID: String) {
        highlightClearWorkItem?.cancel()
        highlightedAnchorID = anchorID
        let clear = DispatchWorkItem {
            highlightedAnchorID = nil
        }
        highlightClearWorkItem = clear
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.6, execute: clear)
    }

    @ViewBuilder private var pageHeader: some View {
        switch page {
        case .general:
            LumenSettingsHeader(
                kicker: "GENERAL",
                title: model.t("通用", "General"),
                description: model.t("全局快捷键、外观主题、语言、文件打开方式与剪贴板历史。",
                                     "Global shortcut, appearance, language, default file action, and clipboard history.")
            )
        case .index:
            LumenSettingsHeader(
                kicker: "INDEX",
                title: model.t("索引与目录范围", "Index & Scope"),
                description: model.t("管理内容与语义目录、文件名搜索范围及外置存储。",
                                     "Manage content & semantic folders, filename scope, and external drives.")
            )
        case .translation:
            LumenSettingsHeader(
                kicker: "AI & MODELS",
                title: model.t("AI 与模型", "AI & Models"),
                description: model.t("配置文本语义嵌入引擎、以文搜图视觉模型与翻译问答提供商。",
                                     "Configure text embedding engines, visual image search models, and AI translation providers.")
            )
        case .quicklinks:
            LumenSettingsHeader(
                kicker: "QUICKLINKS",
                title: model.t("快捷链接", "Quicklinks"),
                description: model.t("自定义搜索别名、固定应用与网页直达命令。",
                                     "Custom search aliases, pinned apps, and web shortcuts.")
            )
        case .snippets:
            EmptyView()
        case .scripts:
            LumenSettingsHeader(
                kicker: "SCRIPTS & SHORTCUTS",
                title: model.t("脚本与指令", "Scripts & Shortcuts"),
                description: model.t("启用本地可执行脚本与 Apple 快捷指令。",
                                     "Enable local executable scripts and Apple Shortcuts.")
            )
        case .advanced:
            LumenSettingsHeader(
                kicker: "STATUS & ABOUT",
                title: model.t("状态与关于", "Status & About"),
                description: model.t("文件监听健康状态、索引统计、软件更新与高级维护。",
                                     "File watching health, index counts, software updates, and advanced maintenance.")
            )
        }
    }

    // MARK: - General

    @ViewBuilder private var general: some View {
        let prioritizePermissions = windowManagement.issue == .permissionRequired
        if prioritizePermissions {
            SystemPermissionsSettingsCard(
                model: model,
                windowManagement: windowManagement,
                indexStatus: indexStatus,
                detailsExpanded: $permissionsExpanded
            )
            .settingsSearchAnchor("settings-sec-permissions", highlighted: highlightedAnchorID)
        }

        LumenSettingsCard(title: model.t("启动与快捷键", "Startup & Shortcut"), icon: "command", helpID: "help.shortcuts") {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: 12) {
                    startupWell
                        .frame(width: 192)
                        .frame(maxHeight: .infinity, alignment: .topLeading)
                    shortcutWell
                        .frame(minWidth: 280, maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                }

                VStack(alignment: .leading, spacing: 10) {
                    startupWell
                    shortcutWell
                }
            }

            if let issue = model.hotKeyIssue {
                Label(issue.title(model), systemImage: "exclamationmark.circle")
                    .font(.system(size: 12))
                    .foregroundStyle(SettingsTheme.amber)
            }
            if model.hotKey?.cyclesMacWindows == true {
                note(model.t("macOS 也使用 ⌘` 切换窗口。", "macOS also uses ⌘` to cycle windows."))
            }
            note(model.t("菜单栏中的「打开搜索」始终可用。", "Open Search is always available in the menu bar."))
            LumenSettingsHairline()
            PanelKeybindingsSettingsSection(
                model: model,
                store: model.keybindings,
                expanded: $panelKeybindingsExpanded,
                onRecordingChanged: onShortcutRecordingChanged
            )
            .settingsSearchAnchor("settings-sec-keybindings", highlighted: highlightedAnchorID, cornerRadius: LumenTheme.cornerMD)
        }
        .settingsSearchAnchor("settings-sec-startup", highlighted: highlightedAnchorID)

        LumenSettingsCard(title: model.t("外观与行为", "Appearance & Behavior"), icon: "slider.horizontal.3") {
            HStack(alignment: .top, spacing: 12) {
                LumenSettingsWell(padding: 12) {
                    VStack(alignment: .leading, spacing: 8) {
                        wellKicker(model.t("外观主题", "Appearance"))
                        Picker(model.t("外观", "Appearance"),
                               selection: Binding(get: { model.appearanceMode }, set: { model.setAppearanceMode($0) })) {
                            Text(model.t("跟随系统", "System")).tag(AppearanceMode.system)
                            Text(model.t("浅色", "Light")).tag(AppearanceMode.light)
                            Text(model.t("深色", "Dark")).tag(AppearanceMode.dark)
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                        .accessibilityIdentifier("settings.appearance")
                    }
                }
                .frame(maxWidth: .infinity, alignment: .topLeading)

                LumenSettingsWell(padding: 12) {
                    VStack(alignment: .leading, spacing: 8) {
                        wellKicker(model.tr("settings.language.title"))
                        Picker(model.tr("settings.language.title"),
                               selection: Binding(
                                   get: { LumenLocale.normalizeSetting(model.language) },
                                   set: { model.set(\.language, to: $0) }
                               )) {
                            Text(model.tr("settings.language.system")).tag("system")
                            ForEach(LumenLocale.allCases) { loc in
                                Text(loc.nativeName).tag(loc.rawValue)
                            }
                        }
                        .labelsHidden()
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .accessibilityIdentifier("settings.language")
                    }
                }
                .frame(maxWidth: .infinity, alignment: .topLeading)
            }
            .settingsSearchAnchor("settings-sec-appearance", highlighted: highlightedAnchorID, cornerRadius: LumenTheme.cornerMD)

            LumenSettingsWell(padding: 12) {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 5) {
                        wellKicker(model.t("文件默认动作", "Default File Action"))
                        SettingsHelpButton(helpID: "help.file_default_action")
                    }
                    Picker(model.t("文件默认动作", "Default File Action"),
                           selection: Binding(get: { model.fileDefaultAction }, set: { model.setFileDefaultAction($0) })) {
                        Text(model.t("直接打开", "Open File")).tag(FileDefaultAction.open)
                        Text(model.t("在 Finder 中显示", "Show in Finder")).tag(FileDefaultAction.revealInFinder)
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .accessibilityIdentifier("settings.file-default-action")
                    let altKey = model.keybindings.label(for: .alternateAction) ?? model.t("备选快捷键", "the alternate shortcut")
                    Text(model.t("双击或按回车执行默认动作，\(altKey) 自动互换另一项；文件夹与应用始终直接打开。",
                                 "Return or double-click runs the default action, and \(altKey) swaps to the other. Folders and apps always open directly."))
                        .font(.system(size: 11.5))
                        .foregroundStyle(SettingsTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                    Divider().overlay(SettingsTheme.hairline)
                    HStack(alignment: .center, spacing: 10) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(model.tr("search.recent_toggle_title"))
                                .font(.system(size: 12.5, weight: .medium))
                                .foregroundStyle(SettingsTheme.textPrimary)
                            Text(model.tr("search.recent_toggle_desc"))
                                .font(.system(size: 11.5))
                                .foregroundStyle(SettingsTheme.textSecondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        Spacer(minLength: 8)
                        Toggle(model.tr("search.recent_toggle_title"), isOn: Binding(
                            get: { model.showRecentFiles },
                            set: { model.set(\.showRecentFiles, to: $0) }
                        ))
                        .labelsHidden()
                        .accessibilityIdentifier("settings.show-recent-files")
                    }
                }
            }
            .settingsSearchAnchor("settings-sec-file-action", highlighted: highlightedAnchorID, cornerRadius: LumenTheme.cornerMD)
        }

        LumenSettingsCard(title: model.t("剪贴板历史", "Clipboard History"), icon: "clipboard", helpID: "help.clipboard_privacy") {
            ClipboardSettingsView(clipboard: clipboard, chinese: model.zh)
        }
        .settingsSearchAnchor("settings-sec-clipboard", highlighted: highlightedAnchorID)
        .onAppear { clipboard.loadHistory() }

        if !prioritizePermissions {
            SystemPermissionsSettingsCard(
                model: model,
                windowManagement: windowManagement,
                indexStatus: indexStatus,
                detailsExpanded: $permissionsExpanded
            )
            .settingsSearchAnchor("settings-sec-permissions", highlighted: highlightedAnchorID)
        }

        SearchSourcesSettingsCard(
            model: model,
            bookmarkLibrary: model.bookmarkLibrary,
            currencyStore: model.currencyStore,
            personalDataStore: model.personalDataStore
        )
        .settingsSearchAnchor("settings-sec-sources", highlighted: highlightedAnchorID)

        MigrationSettingsCard(model: model)
            .settingsSearchAnchor("settings-sec-migration", highlighted: highlightedAnchorID)
    }

    private var startupWell: some View {
        LumenSettingsWell(padding: 10) {
            VStack(alignment: .leading, spacing: 8) {
                wellKicker(model.t("启动行为", "Startup"))
                HStack(spacing: 8) {
                    Text(model.t("登录时启动", "Launch at Login"))
                        .font(.system(size: 12.5))
                        .foregroundStyle(SettingsTheme.textPrimary)
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    Toggle(model.t("登录时启动", "Launch at Login"), isOn: Binding(
                        get: { session.launchAtLogin }, set: { session.setLaunchAtLogin($0) }
                    ))
                    .labelsHidden()
                    .disabled(!session.canManageLoginItem)
                    .accessibilityIdentifier("settings.launch-at-login")
                    .onAppear { session.refreshLoginItem() }
                }
                if session.loginItemNeedsApproval {
                    Button(model.t("打开登录项设置…", "Open Login Items Settings…")) {
                        SMAppService.openSystemSettingsLoginItems()
                    }
                    .buttonStyle(LumenSecondaryButtonStyle())
                }
                if session.loginItemFailed {
                    note(model.t("无法更改登录项。请检查 macOS 登录项设置。",
                                 "Could not change this login item. Check macOS Login Items settings."))
                }
            }
        }
    }

    private var shortcutWell: some View {
        LumenSettingsWell(padding: 10) {
            VStack(alignment: .leading, spacing: 8) {
                wellKicker(model.t("全局快捷键", "Global Shortcut"))
                HStack(spacing: 6) {
                    if let hotKey = model.hotKey {
                        ShortcutKeycaps(label: hotKey.label)
                            .fixedSize()
                            .accessibilityIdentifier("settings.shortcut.value")
                    } else {
                        Text(model.t("未设置", "Off"))
                            .font(.system(size: 12.5))
                            .foregroundStyle(SettingsTheme.textSecondary)
                            .accessibilityIdentifier("settings.shortcut.value")
                    }
                    Spacer(minLength: 4)
                    ShortcutControl(model: model, record: recordShortcut, onRecordingChanged: onShortcutRecordingChanged).fixedSize()
                    Button(model.t("停用", "Disable"), action: disableShortcut)
                        .buttonStyle(LumenSecondaryButtonStyle())
                        .fixedSize()
                        .disabled(model.hotKey == nil && model.hotKeyIssue == nil)
                }
            }
        }
    }

    // MARK: - Index & Scope

    @ViewBuilder private var fullDiskAccessGuidance: some View {
        let unreadable = indexStatus.indexReport?.entries_unreadable ?? 0
        let unverified = indexStatus.indexReport?.unverified ?? 0
        if unreadable > 0 || unverified > 0 {
            FullDiskAccessBanner(
                model: model,
                unreadableCount: unreadable,
                unverifiedCount: unverified,
                openSettings: { NSWorkspace.shared.open(FullDiskAccessBanner.settingsURL) }
            )
        }
    }

    @ViewBuilder private var indexAndPrivacy: some View {
        fullDiskAccessGuidance

        LumenSettingsCard(
            title: model.t("内容与语义目录", "Content & Semantic Folders"),
            icon: "doc.text.magnifyingglass",
            helpID: "help.content_index",
            trailing: { activeEngineBadgeLink }
        ) {
            VStack(alignment: .leading, spacing: 12) {
                folderRows(.content, empty: model.t("请选择要建立正文、语义和图像索引的目录。",
                                                    "Choose folders to index for text, semantic, and image search."))
                contentScopeSummary
                LumenSettingsWell(padding: 10) {
                    Toggle(model.t("包含源代码", "Include source code"), isOn: Binding(
                        get: { session.contentFilter.enable_code },
                        set: { value in session.updateContentFilter { $0.enable_code = value } }
                    ))
                    .accessibilityIdentifier("settings.content.code")
                }
                note(model.t("自动跳过 node_modules、dist、build、*.lock、*.min.* 等开发产物；仅在线占位文件只索引名称。",
                             "Dev artifacts such as node_modules, dist, build, *.lock, and *.min.* are skipped automatically. Online-only placeholders stay name-only."))
                DisclosureGroup(model.t("高级过滤规则…", "Advanced filter rules…")) {
                    advancedContentFilters
                }
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(SettingsTheme.textSecondary)
                .accessibilityIdentifier("settings.content.advanced")
            }
            .disabled(!session.canEditScope)

            LumenSettingsHairline()
            contentProgress
        }
        .settingsSearchAnchor("settings-sec-content-index", highlighted: highlightedAnchorID)
        .onAppear { session.refreshContentPreview() }

        LumenSettingsCard(title: model.t("文件名搜索范围", "Filename Search Scope"), icon: "folder.badge.gearshape") {
            note(model.t("只扫描 macOS 允许访问的位置。排除规则优先，包括已添加的子目录。",
                         "Lumen scans locations macOS allows it to access. Exclusions take priority, including over included subfolders."))
            if !session.scope.roots.isEmpty {
                LumenSettingsWell(padding: 10) {
                    Text(model.t("现有扫描根目录", "Existing Scan Roots"))
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(SettingsTheme.textPrimary)
                    ForEach(Array(Set(session.scope.roots)).sorted(), id: \.self) { path in
                        pathLabel(path)
                    }
                    note(model.t("下列规则在这些根目录内生效。", "The rules below apply within these scan roots."))
                }
            }
            folderRows(.include, empty: model.t("留空时索引启动盘的可访问位置。", "Leave empty to include accessible locations on the startup disk."),
                       constrainedEmpty: model.t("当前扫描根目录内的所有可访问位置。", "All accessible locations within the current scan roots."))
            LumenSettingsHairline()
            folderRows(.exclude, empty: model.t("没有手动排除的目录。", "No folders excluded manually."))
            LumenSettingsHairline()
            DisclosureGroup {
                advancedFilenameExclusions
            } label: {
                HStack(spacing: 6) {
                    Text(model.t("高级排除规则…", "Advanced exclusion rules…"))
                    if session.filenameFilter.ruleCount > 0 {
                        LumenStatusPill(
                            text: model.t("已配置 \(session.filenameFilter.ruleCount) 项", "\(session.filenameFilter.ruleCount) active"),
                            color: SettingsTheme.amber
                        )
                    }
                }
            }
            .font(.system(size: 12.5, weight: .medium))
            .foregroundStyle(SettingsTheme.textSecondary)
            .accessibilityIdentifier("settings.filename.advanced")
        }
        .settingsSearchAnchor("settings-sec-filename-scope", highlighted: highlightedAnchorID)
        .disabled(!session.canEditScope)

        LumenSettingsCard(title: model.t("外置卷与网络共享", "External & Network Volumes"), icon: "externaldrive.connected.to.line.below", helpID: "help.external_volumes") {
            LauncherExternalVolumes(launcher: model, catalog: volumes, changed: model.externalVolumesChanged)
                .accessibilityIdentifier("settings.external-volumes")
        }
        .settingsSearchAnchor("settings-sec-volumes", highlighted: highlightedAnchorID)

        if let notice = indexStatus.indexNotice {
            NoticeView(model: model, notice: notice)
        }
    }

    private var activeEngineBadgeLink: some View {
        let cfg = model.textEmbeddingBackend
        let label: String
        let color: Color
        if cfg.mode == .localOpenAI {
            let shortModel = cfg.trimmedModel.isEmpty ? model.t("未选模型", "Unconfigured") : cfg.trimmedModel
            label = model.t("本机服务 · \(shortModel)", "Local · \(shortModel)")
            color = model.localModelState == .ready ? SettingsTheme.green : SettingsTheme.amber
        } else {
            switch model.localModelState {
            case .ready:
                label = "Gemma 2 · \(model.t("已就绪", "Ready"))"
                color = SettingsTheme.green
            case .available:
                label = "Gemma 2 · \(model.t("已安装", "Installed"))"
                color = SettingsTheme.green
            case .checking:
                label = "Gemma 2 · \(model.t("校验中", "Checking"))"
                color = SettingsTheme.amber
            case .unchecked, .unavailable:
                label = "Gemma 2 · \(model.t("前往配置", "Configure"))"
                color = SettingsTheme.textTertiary
            }
        }
        return Button {
            session.page = .translation
        } label: {
            HStack(spacing: 5) {
                LumenStatusPill(text: label, color: color)
                Image(systemName: "chevron.right")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(SettingsTheme.textTertiary)
                    .accessibilityHidden(true)
            }
        }
        .buttonStyle(.plain)
        .help(model.t("前往「AI 与模型」配置文本语义与图像模型", "Open AI & Models to configure text and image models"))
    }

    @ViewBuilder private var contentScopeSummary: some View {
        if let preview = session.contentPreview {
            let counts = preview.by_category
            note(model.t("约 \(preview.total_files.formatted()) 个文件 · PDF \(counts.pdf.formatted()) · Office \(counts.docx.formatted()) · 文本 \(counts.text.formatted()) · 图片 \(counts.images.formatted()) · 代码 \(counts.code.formatted())",
                         "About \(preview.total_files.formatted()) files · PDF \(counts.pdf.formatted()) · Office \(counts.docx.formatted()) · Text \(counts.text.formatted()) · Images \(counts.images.formatted()) · Code \(counts.code.formatted())"))
                .accessibilityIdentifier("settings.content.preview")
            let noise = preview.top_subfolders.filter { $0.suggested_noise && !session.contentFilter.deny_folders.contains($0.path) }
            if !noise.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        Text(model.t("排除噪音子目录", "Exclude noisy subfolders"))
                            .font(.system(size: 11.5))
                            .foregroundStyle(SettingsTheme.textTertiary)
                        ForEach(noise) { folder in
                            Button {
                                session.excludeNoise(folder)
                            } label: {
                                if let reason = Self.noiseReasonLabel(folder.noise_reason, zh: model.zh) {
                                    Label("\(folder.name) · \(reason) · \(folder.count.formatted())", systemImage: "minus.circle")
                                } else {
                                    Label("\(folder.name) · \(folder.count.formatted())", systemImage: "minus.circle")
                                }
                            }
                            .buttonStyle(LumenSecondaryButtonStyle())
                            .help(folder.path)
                        }
                    }
                }
            }
        } else if session.previewLoading {
            ProgressView().controlSize(.small)
        }
    }

    static func noiseReasonLabel(_ reason: String?, zh: Bool) -> String? {
        switch reason {
        case "ai_runtime": return zh ? "AI 运行时" : "AI Runtime"
        case "image_dump": return zh ? "高图占比" : "Image Dump"
        case "sequential_frames": return zh ? "序列帧" : "Frame Dump"
        case "high_volume": return zh ? "高频" : "High Volume"
        case "noise_dir": return zh ? "噪声" : "Noise"
        default: return nil
        }
    }

    @ViewBuilder private var advancedContentFilters: some View {
        LumenSettingsWell(padding: 12) {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 14) {
                    filterToggle("PDF", \.enable_pdf)
                    filterToggle("Office", \.enable_docx)
                        .help("DOCX / XLSX / PPTX / DOC / XLS / PPT / RTF")
                    filterToggle(model.t("文本", "Text"), \.enable_text)
                    filterToggle(model.t("图片", "Images"), \.enable_images)
                }
                .toggleStyle(.checkbox)
                CommaListField(title: model.t("额外包含扩展名", "Also include extensions"), prompt: "swift, json",
                               values: session.contentFilter.allow_extensions) { values in
                    session.updateContentFilter { $0.allow_extensions = values.map(Self.extensionToken) }
                }
                CommaListField(title: model.t("排除扩展名", "Exclude extensions"), prompt: "log, csv",
                               values: session.contentFilter.deny_extensions) { values in
                    session.updateContentFilter { $0.deny_extensions = values.map(Self.extensionToken) }
                }
                CommaListField(title: model.t("排除目录", "Exclude folders"), prompt: "/Users/me/Archive",
                               values: session.contentFilter.deny_folders) { values in
                    session.updateContentFilter { $0.deny_folders = values }
                }
            }
        }
        .padding(.top, 6)
        .font(.system(size: 12.5))
    }

    @ViewBuilder private var advancedFilenameExclusions: some View {
        LumenSettingsWell(padding: 12) {
            VStack(alignment: .leading, spacing: 10) {
                CommaListField(
                    title: model.t("排除扩展名（不进入文件名搜索）", "Exclude extensions (hidden from filename search)"),
                    prompt: "meta, byte, tmp",
                    values: session.filenameFilter.deny_extensions
                ) { values in
                    session.updateFilenameFilter { $0.deny_extensions = values.map(Self.extensionToken).filter { !$0.isEmpty } }
                }
                CommaListField(
                    title: model.t("排除目录名（扫描根目录内任意层级）", "Exclude folder names (at any depth below scan root)"),
                    prompt: "generated-cache, Temp",
                    values: session.filenameFilter.deny_folders
                ) { values in
                    session.updateFilenameFilter {
                        $0.deny_folders = values.map { Self.folderNameToken($0) }.filter { !$0.isEmpty }
                    }
                }
                note(model.t(
                    "匹配的扩展名（仅文件）与同名目录将从整个文件名及正文索引中彻底排除（例如 Unity 的 .meta 文件）。",
                    "Matching file extensions and folder names are excluded from both filename and content search (e.g. Unity .meta sidecars)."
                ))
            }
        }
        .padding(.top, 6)
        .font(.system(size: 12.5))
    }

    private static func extensionToken(_ value: String) -> String {
        var token = value.lowercased()
        while token.hasPrefix(".") || token.hasPrefix("*") { token.removeFirst() }
        return token
    }

    private static func folderNameToken(_ value: String) -> String {
        var token = value.trimmingCharacters(in: .whitespacesAndNewlines)
        while token.hasSuffix("/") || token.hasSuffix("\\") { token.removeLast() }
        return token.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func filterToggle(_ title: String, _ key: WritableKeyPath<ContentFilter, Bool>) -> some View {
        Toggle(title, isOn: Binding(
            get: { session.contentFilter[keyPath: key] },
            set: { value in session.updateContentFilter { $0[keyPath: key] = value } }
        ))
    }

    private var contentActive: Bool {
        indexStatus.contentRunning
            || (indexStatus.contentCoverage?.pending ?? 0) > 0 && !indexStatus.contentPaused && !indexStatus.contentFailed
    }

    private var embeddingActive: Bool {
        [.verifying, .running, .pausing].contains(indexStatus.embeddingState)
    }

    private var contentResumable: Bool {
        (indexStatus.contentCoverage?.pending ?? 0) > 0 && (indexStatus.contentPaused || indexStatus.contentFailed)
    }

    private var embeddingResumable: Bool {
        indexStatus.gemmaCoverage?.pending == true && indexStatus.gemmaCoverage?.limited == false && model.canBuildEmbeddings
    }

    private var imagePending: Bool {
        indexStatus.imageCoverage?.pending == true && indexStatus.imageCoverage?.limited == false
    }

    private var imageResumable: Bool {
        images.projector != nil && session.contentFilter.enable_images && !(indexStatus.savedScope?.contentFolders ?? []).isEmpty
            && !images.loading && model.canSearch && !indexStatus.scopePending && indexStatus.indexWork == nil
    }

    /// One unified progress block and one Pause/Resume for content extraction, text embeddings, and image embeddings.
    @ViewBuilder private var contentProgress: some View {
        LumenSettingsWell(padding: 12) {
            VStack(alignment: .leading, spacing: 8) {
                if let coverage = indexStatus.contentCoverage, coverage.total > 0 {
                    let textPaused = indexStatus.contentPaused && coverage.pending > 0
                    let textLabel = textPaused
                        ? (indexStatus.contentRunning
                            ? model.t("正文：正在暂停 · 已处理 \(coverage.checked) / \(coverage.total) 份文档",
                                      "Text: pausing · \(coverage.checked) of \(coverage.total) documents checked")
                            : model.t("正文：已暂停 · 已处理 \(coverage.checked) / \(coverage.total) 份文档",
                                      "Text: paused · \(coverage.checked) of \(coverage.total) documents checked"))
                        : model.t("正文：已处理 \(coverage.checked) / \(coverage.total) 份文档",
                                  "Text: \(coverage.checked) of \(coverage.total) documents checked")
                    ProgressView(value: Double(coverage.checked), total: Double(coverage.total)) {
                        Text(textLabel)
                            .font(.system(size: 12.5))
                            .foregroundStyle(textPaused ? SettingsTheme.textSecondary : SettingsTheme.textPrimary)
                    }
                    .tint(textPaused ? SettingsTheme.textTertiary : SettingsTheme.amber)
                }
                semanticIndexStatus
                    .font(.system(size: 12.5))
                if images.projector != nil || (indexStatus.imageCoverage?.vectors ?? 0) > 0 || images.building {
                    LauncherImageSettings(launcher: model, images: images)
                        .font(.system(size: 12.5))
                }
                if indexStatus.powerDeferred && (embeddingResumable || imagePending) {
                    note(model.t("低电量模式或机身偏热时已暂缓后台语义与图像索引，恢复供电或降温后将自动继续。",
                                 "Background semantic and image indexing is paused during Low Power Mode or high thermal load and will resume automatically."))
                }
                if let notice = indexStatus.embeddingNotice {
                    NoticeView(model: model, notice: notice)
                }
                HStack(spacing: 10) {
                    if contentActive || embeddingActive || images.building {
                        Button(model.t("暂停索引", "Pause Indexing")) {
                            model.setContentPaused(true)
                            model.pauseEmbeddings(userInitiated: true)
                            if images.building {
                                images.stop()
                                model.setEmbeddingIndexingPaused(true)
                            }
                        }
                        .buttonStyle(LumenSecondaryButtonStyle())
                        .disabled(indexStatus.embeddingState == .pausing)
                        .accessibilityIdentifier("settings.content.pause")
                    } else if contentResumable || embeddingResumable || (imageResumable && imagePending) {
                        Button(model.t("继续索引", "Resume Indexing")) {
                            model.setEmbeddingIndexingPaused(false)
                            if contentResumable { model.setContentPaused(false) }
                            if embeddingResumable {
                                model.buildEmbeddings()
                            } else if model.embeddingState != .running && imageResumable && imagePending {
                                images.clearFailure()
                                images.build(existingVectors: indexStatus.imageCoverage?.vectors)
                            }
                        }
                        .buttonStyle(LumenPrimaryButtonStyle())
                        .accessibilityIdentifier("settings.content.resume")
                    } else if imageResumable {
                        Button(model.t("建立或刷新图像索引", "Build or Refresh Image Index")) {
                            images.build(existingVectors: indexStatus.imageCoverage?.vectors)
                        }
                            .buttonStyle(LumenSecondaryButtonStyle())
                            .accessibilityIdentifier("settings.content.images")
                    }
                    if indexStatus.embeddingState == .pausing {
                        note(model.t("正在完成当前批次，随后暂停。", "Indexing will pause after the current batch."))
                    }
                }
            }
        }
    }

    private func folderRows(_ group: ScopeFolders, empty: String, constrainedEmpty: String? = nil) -> some View {
        let title = group.title(model)
        let paths = Array(Set(session.scope[keyPath: group.paths])).sorted()
        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(title)
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(SettingsTheme.textPrimary)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                Button {
                    chooseDirectories(group)
                } label: {
                    Label(model.t("添加目录…", "Add Folder…"), systemImage: "plus")
                }
                .buttonStyle(LumenSecondaryButtonStyle())
                .accessibilityLabel(model.t("添加目录到「\(title)」", "Add Folder to \(title)"))
                .accessibilityIdentifier(group == .content ? "settings.content.add" : "settings.scope.add")
            }

            LumenSettingsWell(padding: 10) {
                if paths.isEmpty {
                    HStack(spacing: 8) {
                        Image(systemName: "folder")
                            .foregroundStyle(SettingsTheme.textTertiary)
                            .accessibilityHidden(true)
                        Text(!session.scope.roots.isEmpty ? constrainedEmpty ?? empty : empty)
                            .font(.system(size: 12))
                            .foregroundStyle(SettingsTheme.textSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(.vertical, 2)
                } else {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(Array(paths.enumerated()), id: \.element) { index, path in
                            if index > 0 { LumenSettingsHairline() }
                            HStack(spacing: 8) {
                                pathLabel(path)
                                Button {
                                    session.remove(path, from: group)
                                } label: {
                                    Image(systemName: "minus.circle")
                                        .foregroundStyle(SettingsTheme.textTertiary)
                                }
                                .buttonStyle(.borderless)
                                .help(model.t("移除目录", "Remove Folder"))
                                .accessibilityLabel(model.t("移除目录 \(path)", "Remove Folder \(path)"))
                            }
                            .padding(.vertical, 2)
                        }
                    }
                }
            }
        }
    }

    private func pathLabel(_ path: String) -> some View {
        Label {
            Text(path)
                .lineLimit(1)
                .truncationMode(.middle)
        } icon: {
            Image(systemName: "folder")
                .foregroundStyle(SettingsTheme.amber)
        }
        .font(.system(size: 12.5))
        .foregroundStyle(SettingsTheme.textPrimary)
        .frame(maxWidth: .infinity, alignment: .leading)
        .help(path)
    }

    private var applyBar: some View {
        HStack(spacing: 12) {
            if session.hasChanges {
                LumenStatusPill(text: model.t("有未应用的更改", "Unapplied changes"), color: SettingsTheme.amber)
                Button(model.t("还原", "Revert")) { session.discard() }
                    .buttonStyle(LumenSecondaryButtonStyle())
            } else if model.isIndexing {
                note(model.activityTitle)
            } else if !session.canEditScope && indexStatus.indexPhase == .ready {
                note(model.t("当前索引的已保存范围不可用。", "The saved scope for this index is unavailable."))
            }
            Spacer()
            Button(indexStatus.indexPhase == .needsIndex ? model.t("建立索引", "Build Index")
                   : model.t("应用并更新索引", "Apply and Update Index")) { session.apply() }
                .buttonStyle(LumenPrimaryButtonStyle())
                .disabled(!session.canApply)
                .accessibilityIdentifier("settings.index.apply")
        }
        .padding(.horizontal, 28)
        .padding(.vertical, 13)
        .background(SettingsTheme.cardBackground)
        .overlay(alignment: .top) { LumenSettingsHairline() }
    }

    // MARK: - AI & Models (.translation)

    @ViewBuilder private var aiAndModels: some View {
        TextEmbeddingEngineCard(
            model: model,
            assets: GemmaAssetManager.shared,
            showAdvanced: $localEmbeddingAdvancedExpanded
        ) { _ in
            model.verifyLocalModel()
            images.adoptInstalledProjector()
            model.refreshCoverageAfterImageBuild()
        }
        .settingsSearchAnchor("settings-sec-local-ai", highlighted: highlightedAnchorID)

        imageModelCard

        LumenSettingsCard(title: model.t("翻译与问答提供商", "Translation & Q&A Providers"), icon: "character.bubble", helpID: "help.ai_providers") {
            TranslationSettingsView(model: translation, chinese: model.zh)
        }
        .settingsSearchAnchor("settings-sec-ai-providers", highlighted: highlightedAnchorID)
    }

    private var imageModelCard: some View {
        let assets = GemmaAssetManager.shared
        let vectors = indexStatus.imageCoverage?.enabled == true
            ? (indexStatus.imageCoverage?.vectors ?? 0)
            : (images.scope?.vectors ?? indexStatus.imageCoverage?.vectors ?? 0)
        let ready = images.projector != nil && assets.textInstalled
        let installedInDefaultHome = assets.imageInstalled && assets.textInstalled
        return LumenSettingsCard(
            title: model.t("以文搜图模型", "Image Search Model"),
            icon: "photo.on.rectangle.angled",
            trailing: {
                if images.building {
                    LumenStatusPill(text: images.progressPillText(reportedVectors: vectors, chinese: model.zh),
                                    color: SettingsTheme.amber)
                } else if ready {
                    LumenStatusPill(text: model.t("已就绪", "Ready"), color: SettingsTheme.green)
                } else if installedInDefaultHome {
                    LumenStatusPill(text: model.t("已安装", "Installed"), color: SettingsTheme.green)
                } else if images.projector != nil {
                    LumenStatusPill(text: model.t("需基础模型", "Needs Base Model"), color: SettingsTheme.amber)
                } else {
                    LumenStatusPill(text: model.t("未安装", "Not Installed"), color: SettingsTheme.textTertiary)
                }
            }
        ) {
            GemmaAssetSettings(
                launcher: model,
                assets: GemmaAssetManager.shared,
                scope: .imageOnly,
                showAdvancedDisclosure: false
            ) { _ in
                model.verifyLocalModel()
                images.adoptInstalledProjector()
                model.refreshCoverageAfterImageBuild()
            }

            LumenSettingsWell(padding: 10) {
                let liveVectors = images.liveVectors(reported: vectors)
                LumenSettingsRow(
                    label: model.t("已索引图像向量", "Indexed Images"),
                    value: images.building
                        ? images.progressDescription(reportedVectors: vectors, chinese: model.zh)
                        : model.t("\(vectors.formatted()) 张", "\(vectors.formatted()) images"),
                    statusColor: liveVectors > 0 ? SettingsTheme.green : SettingsTheme.textSecondary
                )
            }

            DisclosureGroup(model.tr("gemma.advanced_short")) {
                VStack(alignment: .leading, spacing: 10) {
                    GemmaAdvancedControls(
                        launcher: model,
                        assets: GemmaAssetManager.shared,
                        scope: .imageOnly
                    ) { _ in
                        model.verifyLocalModel()
                        images.adoptInstalledProjector()
                        model.refreshCoverageAfterImageBuild()
                    }
                    LumenSettingsHairline()
                    HStack(spacing: 10) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(model.t("自定义视觉投影模型 (.gguf)", "Custom Image Projector (.gguf)"))
                                .font(.system(size: 12.5, weight: .medium))
                                .foregroundStyle(SettingsTheme.textPrimary)
                            Text(images.projector?.lastPathComponent ?? model.t("使用默认内置 mmproj", "Default built-in mmproj"))
                                .font(.system(size: 11.5))
                                .foregroundStyle(SettingsTheme.textTertiary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                        Spacer(minLength: 8)
                        Button(model.t("选择…", "Choose…"), action: chooseImageProjector)
                            .buttonStyle(LumenSecondaryButtonStyle())
                            .disabled(images.building)
                    }
                }
                .padding(.top, 8)
            }
            .font(.system(size: 12, weight: .medium))
            .foregroundStyle(SettingsTheme.textSecondary)

            if images.failed {
                Text(model.t("图像索引失败。请检查目录和图像模型后重试。",
                             "Image indexing failed. Check the folders and image model, then retry."))
                    .font(.system(size: 12))
                    .foregroundStyle(SettingsTheme.red)
            }

            note(model.t("以文搜图始终使用本机 Gemma 2 多模态模型（mmproj），与上方文本语义引擎相互独立。",
                         "Image search is always powered locally by built-in Gemma 2 multimodal (mmproj), independent of the text embedding engine above."))
        }
    }

    // MARK: - Scripts & Shortcuts

    @ViewBuilder private var scriptsAndShortcuts: some View {
        LumenSettingsCard(title: model.t("本地脚本", "Local Scripts"), icon: "terminal", helpID: "help.scripts") {
            LumenSettingsWell(padding: 12) {
                Toggle(model.t("启用本地脚本", "Enable Local Scripts"), isOn: Binding(
                    get: { scriptCatalog.scriptsEnabled }, set: { scriptCatalog.setScriptsEnabled($0) }
                ))
                .disabled(scriptCatalog.folder == nil)
                .accessibilityIdentifier("settings.scripts.enabled")

                if let folder = scriptCatalog.folder {
                    LumenSettingsHairline()
                    LumenSettingsRow(
                        label: model.t("脚本文件夹", "Scripts Folder"),
                        value: (folder as NSString).abbreviatingWithTildeInPath
                    )
                }
            }

            HStack(spacing: 8) {
                Button(model.t("选择文件夹…", "Choose Folder…"), action: chooseScriptsFolder)
                    .buttonStyle(LumenSecondaryButtonStyle())
                    .accessibilityIdentifier("settings.scripts.choose")
                if scriptCatalog.folder == nil {
                    Button(model.t("创建默认文件夹并启用", "Create Default Folder & Enable"), action: scriptCatalog.createAndEnable)
                        .buttonStyle(LumenPrimaryButtonStyle())
                        .disabled(scriptCatalog.scriptLoading)
                }
                Button(model.t("重新载入脚本", "Reload Scripts"), action: scriptCatalog.reloadScripts)
                    .buttonStyle(LumenSecondaryButtonStyle())
                    .disabled(!scriptCatalog.scriptsEnabled || scriptCatalog.scriptLoading)
            }

            if scriptCatalog.scriptLoading { note(model.t("正在读取脚本…", "Loading scripts…")) }
            else if scriptCatalog.scriptFailed {
                Text(model.t("无法读取该文件夹。请选择本机非链接目录。", "Could not read the folder. Choose a resident folder that is not a link."))
                    .font(.system(size: 12))
                    .foregroundStyle(SettingsTheme.red)
            } else {
                note(model.t("\(scriptCatalog.scripts.count) 个脚本", "Scripts available: \(scriptCatalog.scripts.count)"))
            }

            note(model.t("支持顶层可执行脚本和子目录中的 package.json 插件。后台命令可在主面板的任务抽屉中管理。脚本与插件拥有您的权限，请只启用可信目录。",
                         "Use executable scripts or plugin folders with package.json. Manage background commands in the launcher task drawer. Only enable trusted folders. Commands run with your permissions."))
        }
        .settingsSearchAnchor("settings-sec-scripts", highlighted: highlightedAnchorID)

        LumenSettingsCard(title: model.t("Apple 快捷指令", "Apple Shortcuts"), icon: "square.stack.3d.up") {
            LumenSettingsWell(padding: 12) {
                Toggle(model.t("启用 Apple 快捷指令", "Enable Apple Shortcuts"), isOn: Binding(
                    get: { scriptCatalog.shortcutsEnabled }, set: { scriptCatalog.setShortcutsEnabled($0) }
                ))
                .accessibilityIdentifier("settings.apple-shortcuts.enabled")
            }

            HStack(spacing: 10) {
                Button(model.t("刷新快捷指令", "Refresh Shortcuts"), action: scriptCatalog.refreshShortcuts)
                    .buttonStyle(LumenSecondaryButtonStyle())
                    .disabled(!scriptCatalog.shortcutsEnabled || scriptCatalog.shortcutLoading)
                if scriptCatalog.shortcutLoading { note(model.t("正在读取快捷指令…", "Loading Shortcuts…")) }
                else if scriptCatalog.shortcutFailed {
                    Text(model.t("无法读取快捷指令。", "Could not list Shortcuts."))
                        .font(.system(size: 12))
                        .foregroundStyle(SettingsTheme.red)
                } else {
                    note(model.t("\(scriptCatalog.shortcuts.count) 个快捷指令", "Shortcuts available: \(scriptCatalog.shortcuts.count)"))
                }
            }
        }
    }

    // MARK: - Status & About (.advanced)

    @ViewBuilder private var statusAndAbout: some View {
        let health = Self.indexHealthStatus(model: model, indexStatus: indexStatus)
        LumenSettingsCard(
            title: model.t("索引健康与统计", "Index Health & Counts"),
            icon: "waveform.path.ecg",
            trailing: {
                LumenStatusPill(text: health.badge, color: health.color)
            }
        ) {
            Text(health.summary)
                .font(.system(size: 12.5))
                .foregroundStyle(SettingsTheme.textPrimary)

            if let metrics = model.activityMetrics {
                if let progress = model.activeProgress, let fraction = progress.fraction {
                    ProgressView(metrics, value: fraction)
                        .tint(SettingsTheme.amber)
                } else {
                    Text(metrics)
                        .font(.system(size: 12).monospacedDigit())
                        .foregroundStyle(SettingsTheme.textSecondary)
                }
            } else if model.isIndexing {
                ProgressView().controlSize(.small)
            }

            if let notice = indexStatus.watchNotice {
                NoticeView(model: model, notice: notice)
            }

            if indexStatus.watchState == .failed, !model.scopePending, model.indexWork == nil {
                HStack {
                    Button(model.t("重新启动监听", "Restart Watching")) {
                        model.restartWatcher()
                    }
                    .buttonStyle(LumenSecondaryButtonStyle())
                    Spacer(minLength: 0)
                }
            }

            if let report = indexStatus.indexReport {
                let columns = [
                    GridItem(.flexible(), spacing: 10),
                    GridItem(.flexible(), spacing: 10),
                ]
                LazyVGrid(columns: columns, spacing: 10) {
                    LumenSettingsMetricTile(
                        label: model.t("索引项目", "Indexed Items"),
                        value: report.items.formatted(),
                        subtitle: model.t("名称与路径目录", "Names & paths"),
                        accent: SettingsTheme.green
                    )
                    LumenSettingsMetricTile(
                        label: model.t("已索引正文", "Indexed Documents"),
                        value: (report.documents ?? 0).formatted(),
                        subtitle: "PDF · Office · Text",
                        accent: SettingsTheme.amber
                    )
                    LumenSettingsMetricTile(
                        label: model.t("语义向量", "Semantic Chunks"),
                        value: (indexStatus.gemmaCoverage?.embedded_chunks ?? 0).formatted(),
                        subtitle: activeSemanticTileSubtitle,
                        accent: SettingsTheme.amber
                    )
                    LumenSettingsMetricTile(
                        label: model.t("仅在线文件", "Online-Only Files"),
                        value: (report.placeholders ?? 0).formatted(),
                        subtitle: model.t("图像 \((indexStatus.imageCoverage?.vectors ?? 0).formatted()) 张",
                                          "\((indexStatus.imageCoverage?.vectors ?? 0).formatted()) images"),
                        accent: SettingsTheme.textTertiary
                    )
                }

                let warnings = [
                    (model.t("无法访问", "Inaccessible Entries"), report.entries_unreadable ?? 0),
                    (model.t("暂不可访问", "Unavailable Items"), report.unverified ?? 0),
                    (model.t("正文未读取", "Documents Without Readable Text"), report.documents_not_read ?? 0),
                ].filter { $0.1 > 0 }
                if !warnings.isEmpty {
                    LumenSettingsWell(padding: 10) {
                        ForEach(Array(warnings.enumerated()), id: \.offset) { index, item in
                            if index > 0 { LumenSettingsHairline() }
                            LumenSettingsRow(label: item.0, value: item.1.formatted(), statusColor: SettingsTheme.amber)
                        }
                    }
                }
                fullDiskAccessGuidance
            } else {
                LumenSettingsWell(padding: 10) {
                    Text(indexStatus.indexPhase == .checking ? model.activityTitle
                         : model.t("尚无索引统计。", "Index counts are unavailable."))
                        .font(.system(size: 12))
                        .foregroundStyle(SettingsTheme.textSecondary)
                }
            }
        }

        about
    }

    private var activeSemanticTileSubtitle: String {
        let cfg = model.textEmbeddingBackend
        if cfg.mode == .localOpenAI {
            return cfg.trimmedModel.isEmpty ? model.t("本机服务", "Local Server") : cfg.trimmedModel
        }
        return indexStatus.gemmaCoverage?.documents_enabled == true ? "EmbeddingGemma 2" : model.t("未开启正文", "Documents off")
    }

    private var diagnosticsContent: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .center, spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(model.t("单文件排查诊断", "File Diagnostics"))
                        .font(.system(size: 12.5, weight: .semibold))
                        .foregroundStyle(SettingsTheme.textPrimary)
                    note(model.t("检查所选文件的名称、正文和语义索引状态。",
                                 "Check the name, text, and semantic coverage of a selected file."))
                }
                Spacer(minLength: 12)
                Button(model.t("选取文件…", "Choose File…"), action: chooseDiagnosticFile)
                    .buttonStyle(LumenSecondaryButtonStyle())
                    .disabled(indexStatus.scopePending)
                    .accessibilityIdentifier("settings.diagnostics.choose")
            }
            switch indexStatus.fileDiagnosis {
            case .idle:
                EmptyView()
            case .checking(let name):
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(name)
                        .font(.system(size: 12.5))
                        .foregroundStyle(SettingsTheme.textSecondary)
                        .lineLimit(1)
                }
            case .failed(let name):
                LumenSettingsWell(padding: 10) {
                    Text(name).font(.system(size: 12.5, weight: .medium)).lineLimit(1).truncationMode(.middle)
                    Text(model.t("无法获取此文件的诊断结果。", "Could not read diagnostics for this file."))
                        .font(.system(size: 12))
                        .foregroundStyle(SettingsTheme.red)
                }
            case .result(let name, let result):
                LumenSettingsWell(padding: 12) {
                    HStack {
                        Text(name)
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(SettingsTheme.textPrimary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Spacer()
                        Button(model.t("清除", "Clear")) { model.clearFileDiagnosis() }
                            .buttonStyle(.borderless)
                            .font(.system(size: 12))
                            .foregroundStyle(SettingsTheme.textSecondary)
                    }
                    LumenSettingsHairline()
                    LumenSettingsRow(label: model.t("名称", "Name"), value: diagnosisText(result.name),
                                     statusColor: diagnosisColor(result.name))
                    LumenSettingsRow(label: model.t("正文", "Document Text"), value: diagnosisText(result.text),
                                     statusColor: diagnosisColor(result.text))
                    LumenSettingsRow(label: model.t("语义", "Semantic"), value: diagnosisText(result.semantic),
                                     statusColor: diagnosisColor(result.semantic))
                }
            }
            LumenSettingsHairline()
            VStack(alignment: .leading, spacing: 6) {
                HStack(alignment: .center, spacing: 12) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(model.t("导出脱敏诊断报告", "Export Redacted Diagnostics"))
                            .font(.system(size: 12.5, weight: .semibold))
                            .foregroundStyle(SettingsTheme.textPrimary)
                        note(model.t("导出版本、硬件架构、状态计数与脱敏错误日志（不含文件名、搜索词、剪贴板或密钥），方便提交 Issue 排查。",
                                     "Save version, hardware/arch, status counts, and redacted runtime error logs (no file names, queries, clipboard, or keys)."))
                    }
                    Spacer(minLength: 12)
                    Button(model.t("导出日志…", "Export Logs…")) {
                        if let feedback = exportDiagnostics() {
                            diagnosticsExportIsError = feedback.hasPrefix("error:")
                            diagnosticsExportMessage = feedback.hasPrefix("error:")
                                ? String(feedback.dropFirst("error:".count))
                                : feedback
                        }
                    }
                    .buttonStyle(LumenSecondaryButtonStyle())
                    .accessibilityIdentifier("settings.diagnostics.export")
                }
                if let msg = diagnosticsExportMessage {
                    Text(msg)
                        .font(.system(size: 11.5))
                        .foregroundStyle(diagnosticsExportIsError ? SettingsTheme.red : SettingsTheme.green)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }

    @ViewBuilder private var about: some View {
        LumenSettingsCard(title: model.t("关于 Lumen", "About Lumen"), icon: "sparkles") {
            HStack(spacing: 14) {
                Image(nsImage: NSApp.applicationIconImage)
                    .resizable()
                    .interpolation(.high)
                    .frame(width: 56, height: 56)
                    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .shadow(color: .black.opacity(0.16), radius: 3, y: 1.5)
                VStack(alignment: .leading, spacing: 4) {
                    Text(Self.aboutDisplayTitle())
                        .font(.system(size: 17, weight: .bold))
                        .foregroundStyle(SettingsTheme.textPrimary)
                    Text(model.t("版本 \(version)", "Version \(version)"))
                        .font(.system(size: 12.5).monospacedDigit())
                        .foregroundStyle(SettingsTheme.textSecondary)
                    LumenStatusPill(text: model.activityTitle, color: aboutStatusColor)
                }
                Spacer(minLength: 0)
            }
            .padding(.vertical, 2)

            LumenSettingsHairline()

            LumenSettingsWell(padding: 12) {
                LumenSettingsRow(label: model.t("平台", "Platform"), value: "macOS 14+")
                LumenSettingsHairline()
                LumenSettingsRow(label: model.t("许可证", "License"), value: "MIT")
            }

            if let updates {
                LumenSettingsHairline()
                LauncherUpdateControls(updates: updates, model: model)
                    .settingsSearchAnchor("settings-sec-updates", highlighted: highlightedAnchorID, cornerRadius: LumenTheme.cornerMD)
            } else {
                Color.clear
                    .frame(height: 0)
                    .settingsSearchAnchor("settings-sec-updates", highlighted: highlightedAnchorID, cornerRadius: LumenTheme.cornerMD)
            }

            LumenSettingsHairline()

            DisclosureGroup(isExpanded: $advancedMaintenanceExpanded) {
                VStack(alignment: .leading, spacing: 12) {
                    diagnosticsContent
                    LumenSettingsHairline()
                    VStack(alignment: .leading, spacing: 8) {
                        note(model.t("按当前已生效的范围重新扫描，保留未应用的设置草稿。",
                                     "Rescan the currently saved scope. Unapplied edits stay in their draft."))
                        Button(model.t("重建索引…", "Rebuild Index…")) { confirmRebuild = true }
                            .buttonStyle(LumenSecondaryButtonStyle())
                            .disabled(!session.canRebuild)
                            .confirmationDialog(model.t("按当前范围重建索引？", "Rebuild the Index Using the Saved Scope?"),
                                                isPresented: $confirmRebuild, titleVisibility: .visible) {
                                Button(model.t("重建", "Rebuild")) { model.rebuildSavedIndex() }
                                Button(model.t("取消", "Cancel"), role: .cancel) {}
                            }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, 8)
            } label: {
                HStack(spacing: 6) {
                    Text(model.t("高级维护", "Advanced Maintenance"))
                    SettingsHelpButton(helpID: "help.diagnostics")
                }
            }
            .font(.system(size: 12.5, weight: .medium))
            .foregroundStyle(SettingsTheme.textSecondary)
            .settingsSearchAnchor("settings-sec-diagnostics", highlighted: highlightedAnchorID, cornerRadius: LumenTheme.cornerMD)
            .onChange(of: indexStatus.fileDiagnosis) { _, next in
                if case .idle = next { return }
                advancedMaintenanceExpanded = true
            }

            LumenSettingsHairline()

            aboutColophon
        }
    }

    static func aboutColophonText(chinese: Bool) -> String {
        chinese ? "用爱和 Gemini 打造" : "Built with love and Gemini"
    }

    private var aboutColophon: some View {
        HStack {
            Spacer(minLength: 0)
            HStack(spacing: 6) {
                Image(systemName: "heart.fill")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(Color(red: 0.86, green: 0.33, blue: 0.40))
                HStack(spacing: 3.5) {
                    if model.zh {
                        Text("用爱和")
                            .foregroundStyle(SettingsTheme.textSecondary)
                        Text("Gemini")
                            .fontWeight(.semibold)
                            .foregroundStyle(SettingsTheme.amber)
                        Text("打造")
                            .foregroundStyle(SettingsTheme.textSecondary)
                    } else {
                        Text("Built with love and")
                            .foregroundStyle(SettingsTheme.textSecondary)
                        Text("Gemini")
                            .fontWeight(.semibold)
                            .foregroundStyle(SettingsTheme.amber)
                    }
                }
                Image(systemName: "sparkles")
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(SettingsTheme.amber.opacity(0.85))
            }
            .font(.system(size: 11.5, weight: .medium))
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
            .background(
                Capsule(style: .continuous)
                    .fill(
                        LinearGradient(
                            colors: [
                                Color(red: 0.86, green: 0.33, blue: 0.40).opacity(0.08),
                                SettingsTheme.amber.opacity(0.09),
                            ],
                            startPoint: .leading,
                            endPoint: .trailing
                        )
                    )
            )
            .overlay(
                Capsule(style: .continuous)
                    .strokeBorder(SettingsTheme.wellBorder, lineWidth: 1)
            )
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Self.aboutColophonText(chinese: model.zh))
            .accessibilityIdentifier("settings.about.colophon")
            Spacer(minLength: 0)
        }
        .padding(.top, 2)
    }

    // MARK: - Helpers

    private func diagnosisColor(_ reason: String) -> Color {
        switch reason {
        case "indexed": return SettingsTheme.green
        case "stale", "unverified", "pending_gemma": return SettingsTheme.amber
        case "index_unavailable", "unreadable", "missing", "gemma_limited": return SettingsTheme.red
        default: return SettingsTheme.textSecondary
        }
    }

    private func diagnosisText(_ reason: String) -> String {
        switch reason {
        case "indexed": return model.t("已索引", "Indexed")
        case "not_indexed": return model.t("尚未索引", "Not yet indexed")
        case "stale": return model.t("文件已变化，等待更新", "File changed, waiting for an update")
        case "unverified": return model.t("等待验证访问权限", "Awaiting access verification")
        case "index_unavailable": return model.t("索引不可用", "Index unavailable")
        case "scope_unknown": return model.t("已保存的索引范围不可用", "Saved scope unavailable")
        case "excluded": return model.t("已被范围或隐私规则排除", "Excluded by scope or privacy rules")
        case "outside_scope": return model.t("不在索引范围内", "Outside the index scope")
        case "missing": return model.t("文件已不存在", "File missing")
        case "unreadable": return model.t("无法访问文件", "File is inaccessible")
        case "symlink": return model.t("符号链接", "Symbolic link")
        case "not_file": return model.t("非常规文件", "Not a regular file")
        case "cloud_ancestor": return model.t("所在云端目录尚未下载", "The containing cloud folder is online-only")
        case "cloud_name_only": return model.t("云端项目，仅索引名称和路径", "Online-only, indexed by name and path")
        case "outside_content_scope": return model.t("不在所选正文目录内", "Outside the selected document folders")
        case "text_disabled": return model.t("正文索引已关闭", "Document indexing is off")
        case "unsupported": return model.t("文件类型不受支持", "Unsupported file type")
        case "pdf_helper_unconfigured": return model.t("PDF 文本提取不可用", "PDF text extraction is unavailable")
        case "pending_gemma": return model.t("等待建立语义索引", "Awaiting semantic indexing")
        case "gemma_limited": return model.t("语义索引已达到存储上限", "Semantic index storage limit reached")
        case "gemma_skipped": return model.t("语义索引已跳过此文件", "Skipped during semantic indexing")
        default: return model.t("无法确认", "Unknown")
        }
    }

    private var version: String {
        let bundle = Bundle.main
        let version = bundle.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "—"
        guard let build = bundle.object(forInfoDictionaryKey: "CFBundleVersion") as? String else { return version }
        return "\(version) (\(build))"
    }

    private func wellKicker(_ title: String) -> some View {
        Text(title)
            .font(.system(size: 11.5, weight: .semibold))
            .foregroundStyle(LumenTheme.textSecondary)
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundStyle(SettingsTheme.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
    }

    static func indexHealthStatus(model: Launcher, indexStatus: IndexStatusState) -> (badge: String, color: Color, summary: String) {
        if model.isIndexing {
            return (model.t("索引中", "Indexing"), SettingsTheme.amber, model.activityTitle)
        }
        if (indexStatus.watchState == .starting || indexStatus.watchState == .running) && indexStatus.watchProgress != nil {
            return (model.t("同步中", "Syncing"), SettingsTheme.amber, model.activityTitle)
        }
        switch indexStatus.watchState {
        case .running:
            return (model.t("监听中", "Watching"), SettingsTheme.green,
                    model.t("正在监听文件变化。", "Lumen is watching for file changes."))
        case .paused:
            return (model.t("已暂停", "Paused"), SettingsTheme.amber,
                    model.t("索引范围应用成功后恢复文件监听。", "File watching resumes after the scope is applied."))
        case .failed:
            return (model.t("已停止", "Stopped"), SettingsTheme.amber,
                    model.t("文件监听未运行。", "File watching is stopped."))
        case .starting:
            return (model.t("检查中", "Checking"), SettingsTheme.textTertiary,
                    model.t("正在核对索引与访问权限…", "Checking the saved index and file access…"))
        case .checking:
            return (model.t("检查中", "Checking"), SettingsTheme.textTertiary,
                    model.t("正在检查文件监听支持…", "Checking file watching support…"))
        case .needsSetup:
            return (model.t("待配置", "Setup Needed"), SettingsTheme.textTertiary,
                    model.t("在「索引」中应用范围后可监听文件变化。", "Apply a scope in Index to watch for file changes."))
        case .unavailable:
            return (model.t("手动", "Manual"), SettingsTheme.textTertiary,
                    model.t("当前版本请手动更新索引。", "Use manual index updates in this version."))
        }
    }

    private var aboutStatusColor: Color {
        if indexStatus.watchState == .failed { return SettingsTheme.amber }
        if indexStatus.watchState == .running || model.canSearch { return SettingsTheme.green }
        return SettingsTheme.textTertiary
    }

    @ViewBuilder private var semanticIndexStatus: some View {
        if let coverage = indexStatus.gemmaCoverage {
            let count = coverage.embedded_chunks.formatted()
            let limit = coverage.chunk_limit.formatted()
            let partial = coverage.documents_enabled && !coverage.complete && !coverage.limited && coverage.pending
            let semanticPaused = (indexStatus.embeddingState == .paused || indexStatus.embeddingPaused || model.isEmbeddingIndexingPaused) && !embeddingActive
            if !coverage.documents_enabled {
                Text(model.t("启用正文索引才能生成语义索引。", "Enable document indexing to build a semantic index."))
                    .foregroundStyle(SettingsTheme.textSecondary)
            } else if coverage.limited && coverage.hasResults {
                Text(model.t("已达到 \(limit) 段的存储上限。已建立索引的 \(count) 段仍可检索。",
                             "Storage limit reached (\(limit) chunks). The \(count) indexed chunks are still searchable."))
                    .foregroundStyle(SettingsTheme.textSecondary)
            } else if coverage.limited {
                Text(model.t("已达到语义索引存储上限。", "The semantic index reached its storage limit."))
                    .foregroundStyle(SettingsTheme.textSecondary)
            } else if coverage.complete {
                Text(model.t("语义索引已就绪，包含 \(count) 段。", "Semantic index ready with \(count) chunks."))
                    .foregroundStyle(SettingsTheme.green)
            } else if partial && [.verifying, .running, .pausing].contains(indexStatus.embeddingState) {
                let label = indexStatus.embeddingState == .pausing
                    ? model.t("语义向量：正在暂停 · 已完成 \(count) / \(limit) 段", "Semantic vectors: pausing · \(count) / \(limit) chunks")
                    : model.t("语义向量：正在后台生成 · \(count) / \(limit) 段", "Semantic vectors: indexing in background · \(count) / \(limit) chunks")
                if coverage.chunk_limit > 0 {
                    ProgressView(value: Double(min(coverage.embedded_chunks, coverage.chunk_limit)),
                                 total: Double(coverage.chunk_limit)) {
                        Text(label).font(.system(size: 12.5))
                    }
                    .tint(SettingsTheme.amber)
                } else {
                    ProgressView { Text(label).font(.system(size: 12.5)) }
                }
            } else if partial && semanticPaused {
                Text(coverage.hasResults
                     ? model.t("语义向量：已暂停 · 已有 \(count) / \(limit) 段可检索",
                               "Semantic vectors: paused · \(count) / \(limit) chunks searchable")
                     : model.t("语义向量：已暂停", "Semantic vectors: paused"))
                    .foregroundStyle(SettingsTheme.textSecondary)
            } else if coverage.hasResults {
                Text(model.t("已有 \(count) / \(limit) 段可检索，仍有正文待处理。",
                             "Partial semantic index: \(count) / \(limit) searchable chunks, with more documents to process."))
                    .foregroundStyle(SettingsTheme.textSecondary)
            } else if indexStatus.indexWork == .embeddings || indexStatus.embeddingState == .verifying {
                Text(model.t("正在准备语义索引…", "Preparing the semantic index…"))
                    .foregroundStyle(SettingsTheme.textSecondary)
            } else if coverage.pending {
                Text(model.t("正文可用于生成本机语义索引。", "Documents are ready for local semantic indexing."))
                    .foregroundStyle(SettingsTheme.textSecondary)
            } else if coverage.skipped_chunks > 0 {
                let skipped = coverage.skipped_chunks.formatted()
                Text(model.t("已跳过 \(skipped) 段无法索引的正文。", "Skipped \(skipped) chunks that could not be indexed."))
                    .foregroundStyle(SettingsTheme.textSecondary)
            } else {
                Text(model.t("当前范围还没有可建立语义索引的正文。", "There is no document text to index in this scope yet."))
                    .foregroundStyle(SettingsTheme.textSecondary)
            }
        }
    }
}

/// Comma-separated list editor that commits on Return or focus loss, so typing a comma never re-parses mid-edit.
private struct CommaListField: View {
    let title: String
    let prompt: String
    let values: [String]
    let commit: ([String]) -> Void
    @State private var text = ""
    @FocusState private var focused: Bool

    var body: some View {
        LabeledContent(title) {
            TextField(title, text: $text, prompt: Text(prompt))
                .labelsHidden()
                .lumenWellField()
                .frame(maxWidth: 260)
                .focused($focused)
                .onSubmit(apply)
                .onChange(of: focused) { _, now in if !now { apply() } }
        }
        .onAppear { text = values.joined(separator: ", ") }
        .onChange(of: values) { _, now in if !focused { text = now.joined(separator: ", ") } }
    }

    private func apply() {
        let parsed = text.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        var seen = Set<String>()
        let unique = parsed.filter { seen.insert($0).inserted }
        if unique != values { commit(unique) }
    }
}

private struct LauncherUpdateControls: View {
    @ObservedObject var updates: UpdateSettings
    let model: Launcher

    private static let checkDateFormatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.dateStyle = .short
        formatter.timeStyle = .short
        return formatter
    }()

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Toggle(model.t("每 24 小时自动检查更新", "Automatically check for updates every 24 hours"),
                   isOn: $updates.autoCheckUpdates)
                .toggleStyle(.switch)
                .accessibilityIdentifier("settings.updates.autoCheck")
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(model.t("更新通道", "Update Channel"))
                        .font(.system(size: 13))
                        .foregroundStyle(SettingsTheme.textPrimary)
                    SettingsHelpButton(helpID: "help.updates")
                    Spacer(minLength: 8)
                    Picker(model.t("更新通道", "Update Channel"), selection: $updates.updateChannel) {
                        Text(model.t("仅正式版", "Stable Only")).tag(UpdateChannel.stable)
                        Text(model.t("包含测试版 (RC / Beta)", "Include Pre-releases (RC / Beta)")).tag(UpdateChannel.prerelease)
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .fixedSize()
                    .accessibilityIdentifier("settings.updates.channel")
                    .disabled(updates.busy)
                }
                Text(model.t("正式版仅接收稳定发布；测试版通道包含 RC / Beta 等测试构建。",
                             "Stable follows GA releases; Pre-release includes RC and Beta test builds."))
                    .font(.system(size: 11.5))
                    .foregroundStyle(SettingsTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let backup = updates.backup {
                Text(model.t("更新已安装。正在重新打开 Lumen；若未自动重启，请手动退出并重开。",
                             "Update installed. Relaunching Lumen; quit and reopen manually if needed."))
                    .font(.system(size: 12.5))
                Text(model.t("旧版本备份：\(backup.path)", "Previous app backup: \(backup.path)"))
                    .font(.system(size: 12))
                    .foregroundStyle(SettingsTheme.textSecondary)
                    .textSelection(.enabled)
            } else {
                HStack(spacing: 8) {
                    Button(model.t("检查更新", "Check for Updates"), action: updates.check)
                        .buttonStyle(LumenSecondaryButtonStyle())
                        .accessibilityIdentifier("settings.updates.check")
                    if let release = updates.release {
                        if updates.canInstallInPlace {
                            Button(model.t("安装并重启 \(release.version)", "Install & Relaunch \(release.version)"),
                                   action: updates.installAndRelaunch)
                                .buttonStyle(LumenPrimaryButtonStyle())
                                .accessibilityIdentifier("settings.updates.install")
                        } else {
                            Button(model.t("打开下载页 \(release.version)", "Open Download \(release.version)"),
                                   action: updates.openReleasePage)
                                .buttonStyle(LumenPrimaryButtonStyle())
                                .accessibilityIdentifier("settings.updates.download")
                        }
                    }
                    if updates.busy { ProgressView().controlSize(.small) }
                }
                .disabled(updates.busy)

                if let error = updates.error {
                    Text(model.t("更新失败：\(error)", "Update failed: \(error)"))
                        .font(.system(size: 12))
                        .foregroundStyle(SettingsTheme.red)
                        .textSelection(.enabled)
                } else if let release = updates.release {
                    if !release.notes.isEmpty {
                        LumenSettingsWell(padding: 10) {
                            Text(release.notes)
                                .font(.system(size: 12))
                                .foregroundStyle(SettingsTheme.textSecondary)
                                .textSelection(.enabled)
                        }
                    }
                } else if updates.checked {
                    Text(model.t("当前已是最新版本。", "Lumen is up to date."))
                        .font(.system(size: 12))
                        .foregroundStyle(SettingsTheme.green)
                }

                if updates.isAdHocBuild {
                    Text(model.t("自动更新会原地替换当前应用，不会产生重复副本；若希望更新后免重复授予文件夹权限，可在终端运行一次 scripts/setup-local-signing.sh 绑定本机签名证书。",
                                 "Updates replace this app in place without creating duplicates. Run scripts/setup-local-signing.sh once if you want macOS to preserve folder permissions across ad-hoc updates."))
                        .font(.system(size: 11.5))
                        .foregroundStyle(SettingsTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }

                if let lastCheck = updates.lastUpdateCheckAt {
                    Text(model.t("上次检查：\(Self.checkDateFormatter.string(from: lastCheck))",
                                 "Last checked: \(Self.checkDateFormatter.string(from: lastCheck))"))
                        .font(.system(size: 11))
                        .foregroundStyle(SettingsTheme.textTertiary)
                }
            }
        }
    }
}

struct ShortcutKeycaps: View {
    private let tokens: [String]
    private let accessibilityLabelText: String

    init(label: String) {
        self.accessibilityLabelText = label
        let modifiers: Set<Character> = ["⌃", "⌥", "⇧", "⌘"]
        var parts: [String] = []
        var remainder = Substring(label)
        while let first = remainder.first, modifiers.contains(first) {
            parts.append(String(first))
            remainder = remainder.dropFirst()
        }
        if !remainder.isEmpty {
            let key = String(remainder)
            parts.append(key == "␣" ? "Space" : key)
        }
        self.tokens = parts.isEmpty ? [label] : parts
    }

    init(tokens: [String], accessibilityLabel: String) {
        self.tokens = tokens
        self.accessibilityLabelText = accessibilityLabel
    }

    var body: some View {
        HStack(spacing: 4) {
            ForEach(Array(tokens.enumerated()), id: \.offset) { _, token in
                Text(token)
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(SettingsTheme.textPrimary)
                    .padding(.horizontal, 6.5)
                    .frame(minWidth: 23, minHeight: 22)
                    .background(SettingsTheme.cardBackground, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .overlay {
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .strokeBorder(SettingsTheme.cardBorder, lineWidth: 0.9)
                    }
                    .shadow(color: .black.opacity(0.06), radius: 0.5, y: 1)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibilityLabelText)
    }
}

private struct SettingsValueStyle: LabeledContentStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            configuration.label
            Spacer(minLength: 8)
            configuration.content.multilineTextAlignment(.trailing)
        }
    }
}

private struct NoticeView: View {
    @ObservedObject var model: Launcher
    let notice: LauncherNotice

    var body: some View {
        LumenSettingsWell(padding: 10) {
            VStack(alignment: .leading, spacing: 4) {
                Label(model.title(for: notice), systemImage: "info.circle")
                    .foregroundStyle(SettingsTheme.amber)
                if !notice.detail.isEmpty {
                    DisclosureGroup(model.t("技术详情", "Technical Details")) {
                        Text(notice.detail)
                            .font(.caption.monospaced())
                            .foregroundStyle(SettingsTheme.textSecondary)
                            .textSelection(.enabled)
                            .lineLimit(5)
                    }
                }
            }
            .font(.system(size: 12))
        }
    }
}

struct ShortcutControl: NSViewRepresentable {
    @ObservedObject var model: Launcher
    let record: (NSEvent) -> Void
    var onRecordingChanged: ((Bool) -> Void)? = nil

    func makeNSView(context: Context) -> HotKeyRecorder {
        let button = HotKeyRecorder(title: "", target: context.coordinator, action: #selector(Coordinator.begin(_:)))
        button.bezelStyle = .rounded
        return button
    }

    func updateNSView(_ button: HotKeyRecorder, context: Context) {
        let title = model.t("录制…", "Record…")
        let prompt = model.t("按下组合键（Esc 取消）", "Press Shortcut (Esc Cancels)")
        if !button.recording { button.title = title }
        button.toolTip = model.t("按一个含 ⌘、⌃ 或 ⌥ 的组合键，或使用 F1–F12。",
                                 "Press a shortcut that includes Command, Control, or Option, or F1–F12.")
        button.stopRecording = { [weak button] in
            let wasRecording = button?.recording == true
            button?.recording = false
            button?.title = title
            if wasRecording { onRecordingChanged?(false) }
        }
        button.record = { [weak button] event in
            button?.stopRecording?()
            record(event)
        }
        context.coordinator.prompt = prompt
        context.coordinator.onRecordingChanged = onRecordingChanged
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    @MainActor final class Coordinator: NSObject {
        var prompt = ""
        var onRecordingChanged: ((Bool) -> Void)?
        @objc func begin(_ button: HotKeyRecorder) {
            if button.recording { button.stopRecording?(); return }
            guard button.window?.makeFirstResponder(button) == true else { return }
            button.recording = true
            button.title = prompt
            onRecordingChanged?(true)
        }
    }
}

@MainActor
private extension IndexWork {
    func label(_ model: Launcher) -> String {
        switch self {
        case .names: return model.t("正在建立名称与拼音索引…", "Indexing names and pinyin…")
        case .documents: return model.t("正在建立文档正文索引…", "Indexing document text…")
        case .embeddings: return model.t("正在生成本机语义索引…", "Preparing local semantic embeddings…")
        }
    }
}

@MainActor
private extension HotKeyIssue {
    func title(_ model: Launcher) -> String {
        switch self {
        case .invalid: return model.t("请将 ⌘、⌃ 或 ⌥ 与字母、数字、符号或空格组合。",
                                      "Combine Command, Control, or Option with a letter, number, symbol, or Space.")
        case .system: return model.t("此快捷键由 macOS 保留。请录制其他组合。",
                                     "macOS reserves this shortcut. Choose another combination.")
        case .app: return model.t("⌘, 用于打开 Lumen 设置。请选择其他快捷键。",
                                  "⌘, opens Lumen Settings. Choose a different shortcut.")
        case .panelConflict(let actionName):
            return model.t("此快捷键已用于面板内「\(actionName)」。请选择其他快捷键或先修改该面板快捷键。",
                           "This shortcut is already used by “\(actionName)”. Choose another or rebind that action first.")
        case .occupied: return model.t("此快捷键已被注册。请录制其他组合。",
                                       "This shortcut is already registered. Choose another combination.")
        case .registration(let status):
            return model.t("无法注册快捷键（系统状态 \(status)）。",
                           "Could not register the shortcut (system status \(status)).")
        }
    }
}

@MainActor
private struct SystemPermissionsSettingsCard: View {
    @ObservedObject var model: Launcher
    @ObservedObject var windowManagement: WindowManagement
    @ObservedObject var indexStatus: IndexStatusState
    @Binding var detailsExpanded: Bool

    private var accessibilityGranted: Bool {
        windowManagement.isTrusted == true
    }

    private var fullDiskAccessGranted: Bool {
        windowManagement.isFullDiskAccessGranted == true
    }

    private var hasUnreadableIndexItems: Bool {
        (indexStatus.indexReport?.entries_unreadable ?? 0) > 0
            || (indexStatus.indexReport?.unverified ?? 0) > 0
    }

    private var needsPermissionAttention: Bool {
        !accessibilityGranted || hasUnreadableIndexItems
    }

    var body: some View {
        LumenSettingsCard(
            title: model.t("系统权限", "System Permissions"),
            icon: "checkmark.shield",
            helpID: "help.permissions",
            trailing: {
                HStack(spacing: 8) {
                    LumenStatusPill(
                        text: accessibilityGranted
                            ? model.t("核心权限就绪", "Core Ready")
                            : model.t("需授权辅助功能", "Accessibility Needed"),
                        color: accessibilityGranted ? SettingsTheme.green : SettingsTheme.amber
                    )
                    Button {
                        windowManagement.refreshPermissions()
                    } label: {
                        Image(systemName: "arrow.clockwise")
                            .font(.system(size: 11, weight: .semibold))
                    }
                    .buttonStyle(LumenSecondaryButtonStyle())
                    .help(model.t("重新检测系统权限状态", "Refresh permission status"))
                    .accessibilityLabel(model.t("刷新系统权限", "Refresh system permissions"))
                    .accessibilityIdentifier("settings.permissions.refresh")
                }
            }
        ) {
            DisclosureGroup(isExpanded: $detailsExpanded) {
                LumenSettingsWell(padding: 12) {
                    VStack(alignment: .leading, spacing: 12) {
                        // 1. Accessibility Permission
                        VStack(alignment: .leading, spacing: 8) {
                            HStack(alignment: .center, spacing: 12) {
                                Image(systemName: accessibilityGranted ? "checkmark.circle.fill" : "exclamationmark.circle.fill")
                                    .font(.system(size: 16))
                                    .foregroundStyle(accessibilityGranted ? SettingsTheme.green : SettingsTheme.amber)
                                    .accessibilityHidden(true)

                                VStack(alignment: .leading, spacing: 3) {
                                    HStack(spacing: 6) {
                                        Text(model.t("辅助功能", "Accessibility"))
                                            .font(.system(size: 13, weight: .semibold))
                                            .foregroundStyle(SettingsTheme.textPrimary)
                                        LumenStatusPill(
                                            text: accessibilityGranted
                                                ? model.t("已授权", "Granted")
                                                : model.t("未授权", "Not Granted"),
                                            color: accessibilityGranted ? SettingsTheme.green : SettingsTheme.amber
                                        )
                                    }
                                    Text(model.t(
                                        "用于划词感知（⌘1–⌘4 翻译/问 AI/总结）、选词原地替换、剪贴板自动粘贴、窗口分屏与文件弹窗速切。",
                                        "Enables selection capture (⌘1–⌘4 Translate/Ask AI/Summarize), in-place replace, clipboard auto-paste, window tiling, and File Dialog Quick Switch."
                                    ))
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(SettingsTheme.textSecondary)
                                    .fixedSize(horizontal: false, vertical: true)
                                }

                                Spacer(minLength: 8)

                                if accessibilityGranted {
                                    Button(model.t("系统设置", "System Settings")) {
                                        windowManagement.openAccessibilitySettings()
                                    }
                                    .buttonStyle(LumenSecondaryButtonStyle())
                                    .fixedSize()
                                    .accessibilityIdentifier("settings.permissions.accessibility.open")
                                } else {
                                    Button(model.t("去授权", "Grant Access")) {
                                        windowManagement.requestAccessibilityAccess()
                                    }
                                    .buttonStyle(.borderedProminent)
                                    .tint(SettingsTheme.amber)
                                    .fixedSize()
                                    .background(SettingsControlAnchor(identifier: "window-accessibility-settings"))
                                    .accessibilityIdentifier("window-accessibility-settings")
                                }
                            }

                            if !accessibilityGranted {
                                HStack(alignment: .top, spacing: 6) {
                                    Image(systemName: "info.circle")
                                        .font(.system(size: 11))
                                        .foregroundStyle(SettingsTheme.amber)
                                        .padding(.top, 1)
                                        .accessibilityHidden(true)
                                    Text(model.t(
                                        "更新版本后若系统列表中 Lumen 开关已开但此处仍显示「未授权」，请选中 Lumen 点左下角「-」移除，再点「+」重新添加 /Applications/Lumen.app（授权后切回本窗口自动刷新）。",
                                        "After updating a community-signed build, toggling the switch off/on is not enough — select Lumen, click '-' to remove it, then click '+' to re-add /Applications/Lumen.app. Status refreshes automatically when you return."
                                    ))
                                    .font(.system(size: 11))
                                    .foregroundStyle(SettingsTheme.textSecondary)
                                    .fixedSize(horizontal: false, vertical: true)
                                }
                                .padding(.horizontal, 10)
                                .padding(.vertical, 7)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(SettingsTheme.amber.opacity(0.08), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                                        .strokeBorder(SettingsTheme.amber.opacity(0.24), lineWidth: 0.75)
                                )
                            }
                        }

                        LumenSettingsHairline()

                        // 2. Full Disk Access Permission (Optional)
                        HStack(alignment: .center, spacing: 12) {
                            Image(systemName: fullDiskAccessGranted ? "checkmark.circle.fill" : (hasUnreadableIndexItems ? "exclamationmark.circle.fill" : "lock.shield"))
                                .font(.system(size: 16))
                                .foregroundStyle(fullDiskAccessGranted ? SettingsTheme.green : (hasUnreadableIndexItems ? SettingsTheme.amber : SettingsTheme.textTertiary))
                                .accessibilityHidden(true)

                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(model.t("完全磁盘访问", "Full Disk Access"))
                                        .font(.system(size: 13, weight: .semibold))
                                        .foregroundStyle(SettingsTheme.textPrimary)
                                    LumenStatusPill(
                                        text: fullDiskAccessGranted
                                            ? model.t("已授权", "Granted")
                                            : model.t("可选 · 未开启", "Optional · Off"),
                                        color: fullDiskAccessGranted ? SettingsTheme.green : (hasUnreadableIndexItems ? SettingsTheme.amber : SettingsTheme.textSecondary)
                                    )
                                }
                                Text(model.t(
                                    "可选：用于检索 Safari 书签、微信/QQ 容器等受系统保护目录；日常文件名与普通文档检索无需开启。",
                                    "Optional: indexes Safari bookmarks and protected app containers; standard filename and document search work without it."
                                ))
                                .font(.system(size: 11.5))
                                .foregroundStyle(SettingsTheme.textSecondary)
                                .fixedSize(horizontal: false, vertical: true)
                            }

                            Spacer(minLength: 8)

                            Button(fullDiskAccessGranted
                                   ? model.t("系统设置", "System Settings")
                                   : model.t("前往设置", "Open Settings")) {
                                windowManagement.openFullDiskAccessSettings()
                            }
                            .buttonStyle(LumenSecondaryButtonStyle())
                            .fixedSize()
                            .accessibilityIdentifier("settings.permissions.full-disk-access.open")
                        }
                        .accessibilityElement(children: .contain)
                        .accessibilityIdentifier("settings.permissions.full-disk-access")
                    }
                }
                .padding(.top, 8)
            } label: {
                Text(needsPermissionAttention
                     ? model.t("存在未授权或受限项，展开查看排障与快捷入口", "Action recommended — expand permission troubleshooting & shortcuts")
                     : model.t("权限详情与排障入口（辅助功能 / 完全磁盘访问）", "Permission details & troubleshooting (Accessibility / Full Disk Access)"))
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(needsPermissionAttention ? SettingsTheme.amber : SettingsTheme.textSecondary)
            }
            .onAppear {
                if needsPermissionAttention {
                    detailsExpanded = true
                }
            }
            .onChange(of: needsPermissionAttention) { _, needs in
                if needs {
                    detailsExpanded = true
                }
            }
        }
    }
}

@MainActor
private struct SearchSourcesSettingsCard: View {
    @ObservedObject var model: Launcher
    @ObservedObject var bookmarkLibrary: BookmarkLibrary
    @ObservedObject var currencyStore: CurrencyRateStore
    @ObservedObject var personalDataStore: PersonalDataStore

    var body: some View {
        LumenSettingsCard(title: model.t("搜索来源与汇率", "Search Sources & Currency"), icon: "sparkles.rectangle.stack") {
            LumenSettingsWell(padding: 12) {
                VStack(alignment: .leading, spacing: 10) {
                    HStack(alignment: .center, spacing: 12) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(model.t("浏览器书签", "Browser Bookmarks"))
                                .font(.system(size: 13, weight: .medium))
                                .foregroundStyle(SettingsTheme.textPrimary)
                            Text(bookmarkSubtitle)
                                .font(.system(size: 11.5))
                                .foregroundStyle(SettingsTheme.textSecondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        Spacer(minLength: 8)
                        Toggle(model.t("浏览器书签", "Browser Bookmarks"), isOn: Binding(
                            get: { bookmarkLibrary.enabled },
                            set: { bookmarkLibrary.setEnabled($0) }
                        ))
                        .labelsHidden()
                        .accessibilityIdentifier("settings.bookmarks.enabled")
                    }

                    LumenSettingsHairline()

                    HStack(alignment: .center, spacing: 12) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(model.t("每日缓存汇率", "Daily Cached Currency Rates"))
                                .font(.system(size: 13, weight: .medium))
                                .foregroundStyle(SettingsTheme.textPrimary)
                            Text(currencySubtitle)
                                .font(.system(size: 11.5))
                                .foregroundStyle(SettingsTheme.textSecondary)
                                .fixedSize(horizontal: false, vertical: true)
                            if let error = currencyStore.lastError, !error.isEmpty {
                                Text(model.t("更新失败：\(error)", "Refresh failed: \(error)"))
                                    .font(.system(size: 11))
                                    .foregroundStyle(SettingsTheme.amber)
                                    .lineLimit(2)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        Spacer(minLength: 8)
                        HStack(spacing: 8) {
                            if currencyStore.refreshing {
                                ProgressView()
                                    .controlSize(.small)
                            }
                            Button(model.t("刷新", "Refresh")) {
                                Task { await currencyStore.refreshNow() }
                            }
                            .buttonStyle(LumenSecondaryButtonStyle())
                            .disabled(currencyStore.refreshing)
                            .accessibilityIdentifier("settings.currency.refresh")

                            Toggle(model.t("每日缓存汇率", "Daily Cached Currency Rates"), isOn: Binding(
                                get: { currencyStore.autoRefreshEnabled },
                                set: { currencyStore.setAutoRefreshEnabled($0) }
                            ))
                            .labelsHidden()
                            .accessibilityIdentifier("settings.currency.auto-refresh")
                        }
                        .fixedSize()
                    }

                    LumenSettingsHairline()

                    Text(model.t("隐私数据来源（默认关闭，仅在授权后本机检索）",
                                 "Personal Sources (Off by default; searched locally after access is granted)"))
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(SettingsTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)

                    personalRow(
                        scope: .contacts,
                        title: model.t("通讯录", "Contacts"),
                        auth: personalDataStore.contactsAuth,
                        count: personalDataStore.contactsCount,
                        countUnitZh: "位联系人",
                        isEnabled: personalDataStore.contactsEnabled,
                        setEnabled: { await personalDataStore.setContactsEnabled($0) }
                    )

                    LumenSettingsHairline()

                    personalRow(
                        scope: .calendar,
                        title: model.t("日历日程", "Calendar Events"),
                        auth: personalDataStore.calendarAuth,
                        count: personalDataStore.eventsCount,
                        countUnitZh: "条日程",
                        isEnabled: personalDataStore.calendarEnabled,
                        setEnabled: { await personalDataStore.setCalendarEnabled($0) }
                    )

                    LumenSettingsHairline()

                    personalRow(
                        scope: .reminders,
                        title: model.t("提醒事项", "Reminders"),
                        auth: personalDataStore.remindersAuth,
                        count: personalDataStore.remindersCount,
                        countUnitZh: "条提醒",
                        isEnabled: personalDataStore.remindersEnabled,
                        setEnabled: { await personalDataStore.setRemindersEnabled($0) }
                    )
                }
            }
        }
        .onAppear { personalDataStore.refreshAuthorizationStatuses() }
    }

    private var bookmarkSubtitle: String {
        if bookmarkLibrary.enabled {
            return model.t("Chrome / Safari / Arc / Edge / Brave 等（\(bookmarkLibrary.count) 条书签）",
                           "Chrome / Safari / Arc / Edge / Brave... (\(bookmarkLibrary.count) indexed)")
        }
        return model.t("支持 Chrome / Safari / Arc / Edge / Brave 等本地书签",
                       "Chrome / Safari / Arc / Edge / Brave & more")
    }

    private var currencySubtitle: String {
        if currencyStore.snapshot.isFallback {
            return model.t("当前快照：Built-in（内置基准汇率）", "Snapshot: Built-in baseline rates")
        }
        return model.t("当前快照：\(currencyStore.snapshot.updatedDate)",
                       "Snapshot: \(currencyStore.snapshot.updatedDate)")
    }

    @ViewBuilder
    private func personalRow(
        scope: PersonalDataScope,
        title: String,
        auth: PersonalDataAuthStatus,
        count: Int,
        countUnitZh: String,
        isEnabled: Bool,
        setEnabled: @escaping (Bool) async -> Void
    ) -> some View {
        let blocked = auth == .denied || auth == .restricted
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(SettingsTheme.textPrimary)
                if blocked {
                    Label(model.t("系统权限未开启，无法本机检索", "Permission required in System Settings"),
                          systemImage: "exclamationmark.triangle.fill")
                        .font(.system(size: 11.5))
                        .foregroundStyle(SettingsTheme.amber)
                        .fixedSize(horizontal: false, vertical: true)
                } else if auth == .authorized {
                    Text(isEnabled
                         ? model.t("已授权 · 已索引 \(count) \(countUnitZh)", "Authorized · \(count) indexed")
                         : model.t("已授权 · 开启后可搜索", "Authorized · Toggle on to search"))
                        .font(.system(size: 11.5))
                        .foregroundStyle(SettingsTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                } else {
                    Text(model.t("默认关闭 · 开启时按需请求权限", "Off by default · Requests access only when enabled"))
                        .font(.system(size: 11.5))
                        .foregroundStyle(SettingsTheme.textSecondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            HStack(spacing: 8) {
                if blocked {
                    Button(model.t("前往系统设置", "Open System Settings")) {
                        PersonalDataStore.openPrivacySettings(for: scope)
                    }
                    .buttonStyle(LumenSecondaryButtonStyle())
                    .accessibilityIdentifier("settings.personal.\(scope.rawValue).privacy")
                }
                Toggle(title, isOn: Binding(
                    get: { isEnabled },
                    set: { value in Task { await setEnabled(value) } }
                ))
                .labelsHidden()
                .accessibilityIdentifier("settings.personal.\(scope.rawValue)")
            }
            .fixedSize()
        }
    }
}
