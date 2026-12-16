import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct SearchWindow: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Namespace private var selectionNamespace
    @ObservedObject var model: Launcher
    @ObservedObject var applicationIcons: ResultIconDisplay
    @ObservedObject var contextActions: ContextActions
    @ObservedObject var translation: TranslationPanelModel
    @ObservedObject var commands: LauncherCommands
    @ObservedObject var windowManagement: WindowManagement
    @ObservedObject var inlinePreview: LauncherInlinePreview
    @ObservedObject var imageSearch: LauncherImageSearch
    let clipboard: ClipboardManager
    let selectClipboard: (Int64) -> Void
    let previewClipboard: (ClipboardItem) -> Void
    let activateCommand: () -> Void
    let activateExecution: () -> Void
    let copyOutput: () -> Void
    let cancelExecution: () -> Void
    let copyDefinition: () -> Void
    let closeDefinition: () -> Void
    let searchCommandAsFiles: () -> Void
    let closeInlinePreview: () -> Void
    let activateTranslation: () -> Void
    let toggleContextActions: () -> Void
    let showSettings: () -> Void
    let openSnippets: (String?) -> Void
    let beginIndex: () -> Void
    let open: (LauncherResult) -> Void
    let selectRow: (LauncherResult, Bool) -> Void
    let moveSelection: (Int) -> Void
    let fileAction: (FileAction, SearchHit) -> Void
    let contextItemsForResult: (LauncherResult) -> [ContextActions.Item]
    let dismissFileDialog: () -> Void
    let dismissContext: () -> Void
    let replaceTranslationSelection: () -> Void
    var openCitation: (RagCitationPayload) -> Void = { _ in }
    var applyFilterHint: (String) -> Void = { _ in }
    var openAgentWindow: () -> Void = {}
    var openKnowledge: () -> Void = {}
    var recommendations: (CapturedContext) -> [LauncherExecutable] = { _ in [] }
    var runRecommended: (LauncherExecutable) -> Void = { _ in }
    var retryJob: (LauncherCommands.PluginJob) -> Void = { _ in }
    var manageActivity: (LauncherCommands.Activity) -> Void = { _ in }
    var runContextQuickAction: (ContextQuickAction) -> Void = { _ in }
    var toggleFileSelection: (String) -> Void = { _ in }
    var askAIWithSelectedFiles: () -> Void = {}
    var clearSelectedFiles: () -> Void = {}

    static let headerHeight: CGFloat = PanelGeometry.headerHeight
    static let footerHeight: CGFloat = PanelGeometry.footerHeight
    static let maximumVisibleRows = PanelGeometry.maximumVisibleRows

    private static func rowHeight(_ hit: SearchHit) -> CGFloat { hit.hasPreview ? PanelGeometry.previewRowHeight : PanelGeometry.standardRowHeight }

    private var showsResults: Bool { model.showsResults }

    var body: some View {
        let state = PanelState.resolve(
            model: model,
            commands: commands,
            translation: translation,
            contextActions: contextActions,
            inlinePreview: inlinePreview
        )
        VStack(spacing: 0) {
            if let dialog = model.activeFileDialog {
                FileDialogBanner(dialog: dialog, chinese: model.zh, locale: model.resolvedLocale, dismiss: dismissFileDialog)
                    .frame(height: FileDialogBanner.launcherHeight)
            }
            if let context = model.activeContext {
                SelectionContextBanner(context: context, chinese: model.zh, dismiss: dismissContext)
                    .frame(height: SelectionContextBanner.launcherHeight)
                if state.mode == .search, case .none = state.overlay, !model.hasQuery {
                    ContextQuickActionsBar(
                        context: context,
                        chinese: model.zh,
                        shortcutLabels: [
                            model.keybindings.label(for: .quickAction1),
                            model.keybindings.label(for: .quickAction2),
                            model.keybindings.label(for: .quickAction3),
                            model.keybindings.label(for: .quickAction4),
                        ],
                        suggestions: recommendations(context),
                        runPlugin: runRecommended,
                        onAction: runContextQuickAction
                    )
                    .frame(height: ContextQuickActionsBar.launcherHeight)
                }
            }
            if state.mode == .search, case .none = state.overlay, !model.selectedFilePaths.isEmpty {
                MultiSelectActionBar(
                    count: model.selectedFilePaths.count,
                    chinese: model.zh,
                    askAIShortcutLabel: model.keybindings.label(for: .askAiSelected),
                    onAskAI: askAIWithSelectedFiles,
                    onClear: clearSelectedFiles
                )
                .frame(height: MultiSelectActionBar.launcherHeight)
            }
            if state.mode == .search,
               case .none = state.overlay,
               let hints = QueryFilterHints.suggestions(for: model.query), !hints.isEmpty {
                QueryFilterHintBar(hints: hints, apply: applyFilterHint)
                    .frame(height: QueryFilterHintBar.launcherHeight)
            }
            switch (state.mode, state.overlay) {
            case (.scriptOutput(let execution), _):
                LauncherCommandOutputCard(commands: commands, execution: execution, chinese: model.zh, locale: model.resolvedLocale,
                                          run: activateExecution, copy: copyOutput, cancel: cancelExecution)
            case (.translation(let command), _):
                TranslationResultCard(
                    model: translation,
                    command: command,
                    chinese: model.zh,
                    activate: activateTranslation,
                    contextBadge: model.activeContext?.textPayload != nil
                        ? model.activeContext?.badgeTitle(chinese: model.zh)
                        : nil,
                    canReplaceSelection: model.activeContext?.canReplaceInPlace == true,
                    onReplaceSelection: replaceTranslationSelection
                )
            case (.imageSetup, _):
                VStack(alignment: .leading, spacing: 8) {
                    Label(model.t("图像搜索", "Image Search"), systemImage: "photo")
                        .font(.headline)
                    Text(imageSearch.loading
                         ? model.t("正在读取图像设置…", "Checking image settings…")
                         : model.t("在「索引与隐私」选择本地目录和图像模型，再建立图像索引。",
                                   "Choose a local folder and image model in Index & Privacy, then build the image index."))
                        .foregroundStyle(.secondary)
                    Button(model.t("打开图像设置…", "Open Image Settings…"), action: showSettings)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 16).padding(.vertical, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
            case (.clipboard, .contextMenu):
                contextRows
            case (.clipboard, _):
                ClipboardHistoryView(commands: commands, clipboard: clipboard, chinese: model.zh,
                                     select: selectClipboard, copy: activateCommand, openSettings: showSettings,
                                     onOpenPreview: previewClipboard, onOpenSnippets: openSnippets)
            case (.window, _):
                windowRowsView
            case (.commandCard, .inlinePreview):
                HStack(spacing: 0) {
                    LauncherCommandCard(
                        commands: commands,
                        provider: translation,
                        chinese: model.zh,
                        locale: model.resolvedLocale,
                        activate: activateCommand,
                        openSettings: showSettings,
                        contextBadge: commandContextBadge,
                        onOpenCitation: openCitation,
                        onOpenAgentWindow: openAgentWindow
                    )
                    Divider()
                    inlinePreviewColumn(for: state)
                }
            case (.commandCard, _):
                LauncherCommandCard(
                    commands: commands,
                    provider: translation,
                    chinese: model.zh,
                    locale: model.resolvedLocale,
                    activate: activateCommand,
                    openSettings: showSettings,
                    contextBadge: commandContextBadge,
                    onOpenCitation: openCitation,
                    onOpenAgentWindow: openAgentWindow
                )
            case (.definition(let word, let text, let loading), _):
                LauncherDefinitionCard(commands: commands, word: word, text: text, loading: loading,
                                       chinese: model.zh, locale: model.resolvedLocale, copy: copyDefinition, close: closeDefinition)
            case (.search, .contextMenu):
                contextRows
            case (.search, .inlinePreview), (.search, .inlinePreviewStandby):
                HStack(spacing: 0) {
                    results
                    Divider()
                    inlinePreviewColumn(for: state)
                }
            case (.search, .localQuickLook), (.search, .none):
                if showsResults {
                    results.overlay {
                        if model.visibleResults.isEmpty {
                            Text(emptyResultsLabel)
                                .font(.callout).foregroundStyle(.secondary)
                                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                                .padding(16)
                        }
                    }
                }
            }
            if windowManagement.issue == .permissionRequired {
                WindowAccessibilityBanner(model: model, openSettings: windowManagement.openAccessibilitySettings)
                    .frame(height: WindowAccessibilityBanner.launcherHeight)
            }
            footer(for: state)
            if commands.drawerOpen {
                pluginDrawer.transition(.move(edge: .top).combined(with: .opacity))
            }
        }
        .overlay(alignment: .top) {
            Rectangle()
                .fill(LumenTheme.hairline(contrast: colorSchemeContrast))
                .frame(height: 0.5)
                .allowsHitTesting(false)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
    }

    private var pluginDrawer: some View {
        ScrollView {
            VStack(spacing: 0) {
                ForEach(commands.activities) { activity in
                    let info = activityInfo(activity)
                    HStack(spacing: 12) {
                        if activity.paused { Image(systemName: "pause.circle") }
                        else { ProgressView().controlSize(.small) }
                        Text(info.0).font(.callout.weight(.medium))
                        Spacer()
                        Button(info.1) { manageActivity(activity) }
                    }.padding(.horizontal,18).frame(height:48)
                }
                ForEach(commands.jobs) { job in
                    HStack(spacing: 12) {
                        if let result = job.result {
                            Image(systemName: result.succeeded ? "checkmark.circle.fill" : "exclamationmark.circle")
                                .foregroundStyle(result.succeeded ? Color.green : Color.orange)
                        } else {
                            ProgressView().controlSize(.small)
                        }
                        VStack(alignment: .leading, spacing: 2) {
                            Text(job.title).font(.callout.weight(.medium))
                            Text(jobStatus(job.result)).font(.caption).foregroundStyle(.secondary)
                                .help(job.result?.output ?? "")
                        }.lineLimit(1)
                        Spacer()
                        if let result = job.result, !result.output.isEmpty {
                            Button(model.t("复制输出", "Copy output")) {
                                _ = ClipboardManager.writeInternalString(result.output, to: .general)
                            }
                        }
                        if let result = job.result {
                            if !result.succeeded { Button(model.t("重试", "Retry")) { retryJob(job) } }
                        } else { Text(job.started, style: .timer).monospacedDigit().font(.caption).fixedSize() }
                        Button(job.result == nil ? model.t("取消", "Cancel") : model.t("移除", "Dismiss")) {
                            commands.removeJob(job.id)
                        }
                    }.padding(.horizontal, 18).frame(height: 48)
                }
            }
        }
        .frame(height: commands.drawerHeight)
        .background(.regularMaterial)
    }

    private func activityInfo(_ row: LauncherCommands.Activity) -> (String, String) {
        let pause = row.paused ? model.t("继续","Resume") : model.t("暂停","Pause")
        switch row {
        case .agent: return (model.t("AI 助手","AI Agent"), model.t("停止","Stop"))
        case .quick: return (model.t("AI 快答","Quick answer"), model.t("停止","Stop"))
        case .scan(let count): return (model.t("文件索引","File index") + " · \(count)", model.t("设置","Settings"))
        case .content(let done, let total, _): return (model.t("正文索引","Contents") + " · \(done)/\(total)", pause)
        case .embedding(let count, _): return (model.t("语义索引","Embeddings") + " · \(count)", pause)
        case .folders(let done, let total, _): return (model.t("目录同步","Folder sync") + " · \(done)/\(total)", pause)
        case .library: return (model.t("知识空间","Knowledge"), model.t("查看","View"))
        }
    }

    private func jobStatus(_ result: LauncherProcess.Result?) -> String {
        guard let result else { return model.t("运行中", "Running") }
        let label: String
        switch result.status {
        case .cancelled: label = model.t("已取消", "Cancelled")
        case .timedOut: label = model.t("超时", "Timed out")
        case .unavailable: label = model.t("无法启动", "Unavailable")
        case .exited(let code): label = code == 0 ? model.t("已完成", "Done") : model.t("失败", "Failed") + " (\(code))"
        }
        return label + (result.output.isEmpty ? "" : " · " + String(result.output.prefix(160)))
    }

    private var commandContextBadge: String? {
        if let scope = model.activeScopedDirectory {
            let folderName = (scope as NSString).lastPathComponent
            return L10n.t("rag.scope_prefix", locale: model.resolvedLocale, ["scope": folderName.isEmpty ? scope : folderName])
        }
        if let files = model.activeContext?.filePaths, !files.isEmpty {
            return L10n.t("rag.selected_files_prefix", locale: model.resolvedLocale, ["count": "\(files.count)"])
        }
        if model.activeContext?.textPayload != nil {
            return model.activeContext?.badgeTitle(chinese: model.zh)
        }
        return nil
    }

    @ViewBuilder
    private func inlinePreviewColumn(for state: PanelState) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            HStack(spacing: 6) {
                let previewTitle: String = {
                    switch state.overlay {
                    case .inlinePreview(let hit): return hit.name
                    case .inlinePreviewStandby(let title): return title
                    default: return ""
                    }
                }()
                Text(previewTitle).font(.headline).lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 2)
                Button(action: closeInlinePreview) {
                    keyHint(model.keybindings.label(for: .toggleInlinePreview) ?? "", model.t("收起", "Hide"))
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.borderless)
                .accessibilityLabel(model.t("关闭预览", "Close Preview"))
            }
            if case .inlinePreview = state.overlay {
                MacInlinePreviewView(
                    state: inlinePreview.state,
                    image: inlinePreview.image,
                    language: model.zh ? .simplifiedChinese : .english,
                    onWebContainerReady: { [weak inlinePreview] container in
                        inlinePreview?.activeWebContainer = container
                    }
                )
            } else {
                Spacer(minLength: 0)
                Text(model.t("此条目不支持内嵌预览", "Inline preview is not available for this item."))
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .center)
                Spacer(minLength: 0)
            }
        }
        .padding(12)
        .frame(width: 550)
    }

    private func footer(for state: PanelState) -> some View {
        let isTranslation: Bool
        if case .translation = state.mode { isTranslation = true }
        else { isTranslation = false }
        return HStack(spacing: 12) {
            if state.mode == .search && !model.hasQuery {
                Button(action: openKnowledge) {
                    Label(model.t("知识空间","Knowledge"), systemImage:"books.vertical")
                }.buttonStyle(.plain).fixedSize().font(.caption.weight(.medium))
            }
            if commands.taskCount > 0 {
                Button {
                    withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) { commands.drawerOpen.toggle() }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: commands.drawerOpen ? "chevron.up" : "chevron.down")
                        Text(model.t("后台任务", "Tasks") + " \(commands.runningCount)/\(commands.taskCount)")
                    }.font(.caption.weight(.medium))
                }.buttonStyle(.plain).fixedSize()
            }
            switch state.mode {
            case .scriptOutput(let execution):
                keyHint("esc", execution.running ? model.t("取消", "Cancel") : model.t("关闭结果", "Close Result"))
                if execution.command.mode == .fullOutput && execution.hasOutput {
                    keyHint("PgUp/PgDn", model.t("翻页", "Scroll"))
                }
                Spacer(minLength: 8)
            case .translation:
                if translation.activity == .translating {
                    keyHint("esc", model.t("取消", "Cancel"))
                } else if !translation.output.isEmpty {
                    keyHint("↵", model.t("复制", "Copy"))
                    if model.activeContext?.canReplaceInPlace == true,
                       let altLabel = model.keybindings.label(for: .alternateAction) {
                        keyHint(altLabel, model.t("替换原文本", "Replace Selection"))
                    }
                    if translation.copied { Text(model.t("已复制", "Copied")).accessibilityIdentifier("translation-copied") }
                } else if translation.canTranslate {
                    keyHint("↵", model.t("翻译", "Translate"))
                }
                Spacer(minLength: 8)
            case .definition(_, let text, let loading):
                keyHint("esc", model.t("关闭", "Close"))
                if !loading, let text, !text.isEmpty {
                    keyHint("↵", model.t("复制", "Copy"))
                    keyHint("PgUp/PgDn", model.t("翻页", "Scroll"))
                    if commands.definitionCopied { Text(model.t("已复制", "Copied")) }
                }
                Spacer(minLength: 8)
            case .imageSetup, .clipboard, .window, .commandCard:
                commandFooter(overlay: state.overlay)
            case .search:
                searchFooter(overlay: state.overlay)
            }
            Button(action: showSettings) {
                Image(systemName: "gearshape").font(.system(size: 12))
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(model.t("设置", "Settings"))
            .help(isTranslation ? model.t("翻译设置", "Translation Settings")
                  : model.t("设置与索引详情", "Settings and index details"))
        }
        .font(.system(size: 11, weight: .medium))
        .foregroundStyle(.secondary)
        .padding(.horizontal, 15)
        .frame(height: Self.footerHeight)
        .background(.primary.opacity(0.035))
        .overlay(alignment: .top) { Divider() }
    }

    @ViewBuilder private func commandFooter(overlay: PanelOverlay) -> some View {
        switch commands.resolution {
        case .discovery:
            keyHint("↑↓", model.t("选择", "Select"))
            keyHint("↵", model.t("填入命令", "Fill Command"))
        case .clipboard:
            if case .contextMenu = overlay {
                keyHint("↑↓", model.t("选择操作", "Select Action"))
                keyHint("↵", model.t("执行", "Run"))
            } else if let item = commands.selectedClipboardItem {
                keyHint("↑↓", model.t("选择", "Select"))
                keyHint("↵", model.t("复制", "Copy"))
                if item.text == nil {
                    keyHint(model.t("空格", "Space"), model.t("预览", "Preview"))
                }
                Button(action: toggleContextActions) {
                    keyHint(model.keybindings.label(for: .toggleContextMenu) ?? "", model.t("操作", "Actions"))
                }
                    .buttonStyle(.borderless)
            }
        case .window:
            keyHint("↑↓", model.t("选择", "Select"))
            keyHint("↵", model.t("应用布局", "Apply"))
        case .question:
            switch commands.answer {
            case .loading: keyHint("esc", model.t("取消", "Cancel"))
            case .answer:
                keyHint("↵", model.t("复制", "Copy"))
                keyHint("PgUp/PgDn", model.t("翻页", "Scroll"))
                if commands.copied { Text(model.t("已复制", "Copied")) }
            case .failed: keyHint("↵", model.t("重试", "Retry"))
            case .idle: EmptyView()
            }
        default: EmptyView()
        }
        Spacer(minLength: 8)
        Button(model.t("搜索文件", "Search Files"), action: searchCommandAsFiles)
            .buttonStyle(.borderless)
    }

    @ViewBuilder private func searchFooter(overlay: PanelOverlay) -> some View {
        if model.isImageSearch {
            Label(model.t("图像内容", "Image Content"), systemImage: "photo")
        }
        if showsResults {
            if let dialog = model.activeFileDialog {
                switch model.selectedResult {
                case .file(let file):
                    let isDir = file.kind == "directory"
                    let enterLabel = (isDir || dialog.kind == .save)
                        ? model.t("跳转此目录", "Jump to Folder")
                        : model.t("在弹窗中选中", "Select in Dialog")
                    keyHint("↵", enterLabel)
                    if isDir && !file.name.lowercased().hasSuffix(".app") {
                        keyHint("⇥", model.t("目录内搜索", "Search Inside"))
                    }
                case .finderFolder:
                    keyHint("↵", model.t("跳转此目录", "Jump to Folder"))
                    keyHint("⇥", model.t("目录内搜索", "Search Inside"))
                case .shortcut(let shortcut):
                    if case .folder = shortcut.target {
                        keyHint("↵", model.t("跳转此目录", "Jump to Folder"))
                        keyHint("⇥", model.t("目录内搜索", "Search Inside"))
                    } else {
                        keyHint("↵", fileActionTitle(.open))
                    }
                case .snippet:
                    keyHint("↵", model.t("粘贴", "Paste"))
                case .calculation:
                    keyHint("↵", model.t("复制", "Copy"))
                case .dictionary:
                    keyHint("↵", model.t("查看释义", "Define"))
                case .bookmark:
                    keyHint("↵", model.t("打开链接", "Open"))
                case .calendarEvent(let event):
                    keyHint("↵", event.meetingURL != nil ? model.t("入会", "Join") : model.t("打开", "Open"))
                case .reminder:
                    keyHint("↵", model.t("完成", "Complete"))
                case .askAI:
                    keyHint("↵", model.t("问本机 AI", "Ask Local AI"))
                case .contact, .action, .none:
                    keyHint("↵", fileActionTitle(.open))
                }
            } else {
                switch model.selectedResult {
                case .file(let file):
                    keyHint("↵", fileActionTitle(model.primaryFileAction(for: file)))
                    if file.kind == "directory", !file.name.lowercased().hasSuffix(".app") {
                        keyHint("⇥", model.t("目录内搜索", "Search Inside"))
                    } else if file.kind == "file" {
                        if let previewLabel = model.keybindings.label(for: .toggleInlinePreview) {
                            keyHint(previewLabel, model.t("预览", "Preview"))
                        }
                        keyHint("⇧↓", model.t("多选", "Multi-Select"))
                    }
                case .finderFolder:
                    keyHint("↵", fileActionTitle(.open))
                    keyHint("⇥", model.t("目录内搜索", "Search Inside"))
                case .shortcut(let shortcut):
                    keyHint("↵", fileActionTitle(.open))
                    if case .folder = shortcut.target {
                        keyHint("⇥", model.t("目录内搜索", "Search Inside"))
                    }
                case .snippet:
                    keyHint("↵", model.t("粘贴", "Paste"))
                case .calculation:
                    keyHint("↵", model.t("复制", "Copy"))
                case .dictionary:
                    keyHint("↵", model.t("查看释义", "Define"))
                case .bookmark:
                    keyHint("↵", model.t("打开链接", "Open"))
                case .calendarEvent(let event):
                    keyHint("↵", event.meetingURL != nil ? model.t("入会", "Join") : model.t("打开", "Open"))
                case .reminder:
                    keyHint("↵", model.t("完成", "Complete"))
                case .askAI:
                    keyHint("↵", model.t("问本机 AI", "Ask Local AI"))
                case .contact, .action, .none:
                    keyHint("↵", fileActionTitle(.open))
                }
            }
        }
        if !model.canSearch {
            Label(model.t("索引启动盘上的可访问文件", "Index accessible files on this Mac"), systemImage: "internaldrive")
                .lineLimit(1)
        }
        if let issue = windowManagement.issue, issue != .permissionRequired {
            Text(issue.title(model)).lineLimit(1).help(issue.title(model))
        } else if let notice = model.searchNotice, !model.visibleResults.isEmpty {
            Text(model.title(for: notice)).lineLimit(1).help(model.title(for: notice))
                .accessibilityIdentifier("launcher-notice")
        }
        Spacer(minLength: 8)
        Button(action: { applyFilterHint("?") }) {
            keyHint("?", showsResults ? model.t("命令", "Help") : model.t("命令与筛选", "Commands & Filters"))
        }
        .buttonStyle(.borderless)
        .help(model.t("输入 ? 查看全部命令与筛选语法（s: 大小、m: 时间、kind: 类型、ext: 扩展名）",
                      "Type ? to browse commands & filters (s: size, m: modified, kind:, ext:)"))
        .accessibilityIdentifier("query-filter-hints")
        if !model.canSearch {
            Button(model.t("在后台建立索引", "Build in Background"), action: beginIndex)
                .buttonStyle(.borderless).fontWeight(.semibold)
                .accessibilityIdentifier("build-index")
        } else {
            keyHint("esc", escapeHintLabel(overlay: overlay))
        }
        if model.selectedResult != nil {
            Button(action: toggleContextActions) {
                keyHint(model.keybindings.label(for: .toggleContextMenu) ?? "", model.t("操作", "Actions"))
            }
            .buttonStyle(.borderless)
        }
    }

    private func escapeHintLabel(overlay: PanelOverlay) -> String {
        if overlay.isInlinePreview { return model.t("关闭预览", "Close Preview") }
        if case .contextMenu = overlay { return model.t("关闭操作", "Close Actions") }
        if model.activeScopedDirectory != nil && model.query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return model.t("退出目录", "Exit Folder")
        }
        if model.hasQuery { return model.t("清除", "Clear") }
        return model.t("关闭", "Close")
    }

    private func keyHint(_ key: String, _ action: String) -> some View {
        HStack(spacing: 4) {
            if !key.isEmpty {
                Text(key).font(.system(size: 10, weight: .semibold, design: .monospaced))
                    .padding(.horizontal, 4.5).padding(.vertical, 1.5)
                    .background(.primary.opacity(0.065), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
                    .overlay {
                        RoundedRectangle(cornerRadius: 4, style: .continuous)
                            .strokeBorder(.primary.opacity(0.11), lineWidth: 0.75)
                    }
            }
            Text(action)
        }
        .fixedSize()
        .accessibilityElement(children: .combine)
    }

    private var results: some View {
        let highlight = LauncherHighlight(model.activeHighlightQuery)
        let selection = model.selectedID
        let fileHits = model.visibleResults.compactMap { result -> SearchHit? in
            if case .file(let hit) = result { return hit }
            return nil
        }
        let disambiguatedParents = Self.disambiguatedParentMap(for: fileHits)
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(model.visibleResults) { result in
                        let selected = selection == result.id
                        switch result {
                        case .file(let hit):
                            resultRow(hit, parentLabel: disambiguatedParents[hit.path], highlight: highlight, selected: selected).id(result.id)
                        case .action(let action): actionRow(action, highlight: highlight, selected: selected).id(result.id)
                        case .shortcut(let shortcut):
                            utilityRow(result, title: shortcut.title, detail: shortcut.detail, symbol: shortcut.symbol,
                                       highlight: highlight, selected: selected,
                                       badge: (model.t("快捷链接", "Quicklink"), "bolt", false)).id(result.id)
                        case .calculation(let calculation):
                            utilityRow(result, title: calculation.display,
                                       detail: calculation.detail ?? model.t("回车复制", "Return to Copy"),
                                       symbol: "plus.forwardslash.minus", highlight: nil, selected: selected,
                                       badge: calculation.detail != nil ? (model.t("汇率", "FX"), "banknote", false) : nil)
                            .id(result.id)
                        case .dictionary(let dict):
                            utilityRow(result, title: dict.word, detail: dict.summary, symbol: "book.closed",
                                       highlight: highlight, highlightDetail: false, selected: selected,
                                       detailTruncation: .tail,
                                       badge: (model.t("词典", "Dict"), "book.closed", false)).id(result.id)
                        case .bookmark(let bookmark):
                            utilityRow(result, title: bookmark.title.isEmpty ? bookmark.domain : bookmark.title,
                                       detail: bookmark.domain.isEmpty ? bookmark.browser : "\(bookmark.domain) · \(bookmark.browser)",
                                       symbol: "safari", highlight: highlight, selected: selected,
                                       badge: (model.t("书签", "Bookmark"), "bookmark", false)).id(result.id)
                        case .contact(let contact):
                            utilityRow(result, title: contact.fullName, detail: contact.subtitle,
                                       symbol: "person.crop.circle", highlight: highlight, selected: selected,
                                       detailTruncation: .tail,
                                       badge: (model.t("通讯录", "Contact"), "person.crop.circle", false)).id(result.id)
                        case .calendarEvent(let event):
                            utilityRow(result, title: event.title, detail: "\(event.dateSummary) · \(event.calendarTitle)",
                                       symbol: "calendar", highlight: highlight, selected: selected,
                                       detailTruncation: .tail,
                                       badge: event.meetingURL != nil
                                           ? (model.t("入会", "Join"), "video", true)
                                           : (model.t("日程", "Event"), "calendar", false)).id(result.id)
                        case .reminder(let reminder):
                            utilityRow(result, title: reminder.title, detail: "\(reminder.dueSummary) · \(reminder.listTitle)",
                                       symbol: reminder.isCompleted ? "checkmark.circle.fill" : "checklist",
                                       highlight: highlight, selected: selected, detailTruncation: .tail,
                                       badge: (model.t("提醒", "Reminder"), "checklist", false)).id(result.id)
                        case .snippet(let snippet):
                            snippetRow(snippet, highlight: highlight, selected: selected).id(result.id)
                        case .finderFolder(let folder):
                            utilityRow(result, title: folder.name,
                                       detail: (folder.path as NSString).abbreviatingWithTildeInPath,
                                       symbol: "folder.fill", highlight: highlight, selected: selected,
                                       badge: (model.t("访达窗口", "Finder"), "macwindow", true)).id(result.id)
                        case .askAI(let prompt):
                            utilityRow(result, title: prompt,
                                       detail: model.t("↵ 问本机 AI（智能问答）", "↵ Ask Local AI"),
                                       symbol: "sparkles", highlight: nil, highlightDetail: false, selected: selected,
                                       detailTruncation: .tail,
                                       badge: (model.t("AI 问答", "Ask AI"), "sparkles", true)).id(result.id)
                        }
                    }
                }
                .padding(.horizontal, 10)
                .animation(LumenMotion.selectionSpring(reduceMotion: reduceMotion), value: selection)
            }
            .onChange(of: selection) { _, value in
                guard let value else { return }
                if value == model.visibleResults.first?.id {
                    proxy.scrollTo(value, anchor: .top)
                } else if value == model.visibleResults.last?.id {
                    proxy.scrollTo(value, anchor: .bottom)
                } else {
                    proxy.scrollTo(value)
                }
            }
            .onChange(of: model.scrollResetToken) { _, _ in
                if let first = model.visibleResults.first?.id {
                    proxy.scrollTo(first, anchor: .top)
                }
            }
            .onKeyPress(.upArrow) { moveSelection(-1); return .handled }
            .onKeyPress(.downArrow) { moveSelection(1); return .handled }
            .onKeyPress(keys: [.return]) { press in
                guard press.modifiers.isEmpty, let result = model.selectedResult else { return .ignored }
                open(result)
                return .handled
            }
        }
    }

    private var windowRowsView: some View {
        let filterQuery: String = {
            if case .window(let payload) = commands.resolution { return payload }
            return ""
        }()
        let highlight = LauncherHighlight(filterQuery)
        let selection = commands.windowSelection
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(Array(commands.windowRows.enumerated()), id: \.element.id) { index, action in
                        actionRow(action, highlight: highlight, selected: selection == index)
                            .id(action.id)
                    }
                }
                .padding(.horizontal, 10)
                .animation(LumenMotion.selectionSpring(reduceMotion: reduceMotion), value: selection)
            }
            .onChange(of: selection) { _, index in
                if commands.windowRows.indices.contains(index) {
                    proxy.scrollTo(commands.windowRows[index].id)
                }
            }
        }
    }

    private var contextRows: some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(Array(contextActions.items.enumerated()), id: \.element.id) { index, item in
                    Button {
                        contextActions.run(index)
                    } label: {
                        Label(item.title, systemImage: item.symbol)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 10)
                            .frame(height: 44)
                            .modifier(ResultRowChrome(selected: contextActions.selected == index,
                                                      namespace: selectionNamespace, groupID: "context"))
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(contextActions.selected == index ? .isSelected : [])
                }
            }.padding(.horizontal, 8)
        }
    }

    private func snippetRow(_ snippet: SavedSnippet, highlight: LauncherHighlight, selected: Bool) -> some View {
        let expanded = model.snippets.expand(snippet, liveClipboardText: clipboard.currentPasteboardPreviewText())
        let titleText = snippet.displayTitle
        let expandedSingleLine = expanded
            .split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
            .joined(separator: " ")
        let rawSingleLine = snippet.content
            .split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
            .joined(separator: " ")
        let detailText: String = {
            if !expandedSingleLine.isEmpty && expandedSingleLine != titleText {
                return expandedSingleLine
            }
            if ClipboardTemplateExpander.containsVariables(snippet.content) {
                return rawSingleLine
            }
            return model.t("常用短语", "Snippet")
        }()

        return HStack(spacing: 10) {
            Image(systemName: "text.quote").frame(width: 28, height: 28)
                .foregroundStyle(selected ? Color.accentColor : .secondary)
                .background(.primary.opacity(0.055), in: RoundedRectangle(cornerRadius: 6))
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(highlight.text(titleText, size: 13, colorScheme: colorScheme, mode: .action, selected: selected))
                    .font(.system(size: 13, weight: .medium)).lineLimit(1).truncationMode(.tail)
                Text(verbatim: detailText)
                    .font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(1).truncationMode(.tail)
                    .help(expanded)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 6) {
                if snippet.pinnedToHome {
                    Image(systemName: "pin.fill")
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                        .accessibilityLabel(model.t("首页置顶", "Pinned to Home"))
                }
                Text(verbatim: snippet.alias)
                    .font(.system(size: 10.5, weight: .medium, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 6).padding(.vertical, 2)
                    .background(Color.primary.opacity(0.075), in: Capsule())
                    .lineLimit(1)
            }
            .fixedSize()
        }
        .padding(.horizontal, 8)
        .frame(height: 44)
        .modifier(ResultRowChrome(selected: selected, namespace: selectionNamespace))
        .overlay { ActionRowClickView { selectRow(.snippet(snippet), $0 == 2) }.accessibilityHidden(true) }
        .contextMenu {
            ForEach(contextItemsForResult(.snippet(snippet))) { actionItem in
                Button {
                    actionItem.perform()
                } label: {
                    Label(actionItem.title, systemImage: actionItem.symbol)
                }
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityAction(named: Text(model.t("粘贴", "Paste"))) { open(.snippet(snippet)) }
    }

    private func utilityRow(_ result: LauncherResult, title: String, detail: String, symbol: String,
                            highlight: LauncherHighlight?, highlightDetail: Bool = true, selected: Bool,
                            detailTruncation: Text.TruncationMode = .middle,
                            badge: (title: String, symbol: String, emphasized: Bool)? = nil) -> some View {
        return HStack(spacing: 10) {
            if case .shortcut(let shortcut) = result, let action = model.application(for: shortcut) {
                ActionResultIcon(action: action, image: ApplicationIcons.Key(action).flatMap { applicationIcons.images[$0] },
                                 selected: selected)
            } else {
                Image(systemName: symbol).frame(width: 28, height: 28)
                    .foregroundStyle(selected ? Color.accentColor : .secondary)
                    .background(.primary.opacity(0.055), in: RoundedRectangle(cornerRadius: 6))
                    .accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(highlight?.text(title, size: 13, colorScheme: colorScheme, mode: .action, selected: selected) ?? AttributedString(title))
                    .font(.system(size: 13, weight: .medium)).lineLimit(1).truncationMode(.tail)
                Text((highlightDetail ? highlight?.text(detail, size: 11, colorScheme: colorScheme, selected: selected) : nil) ?? AttributedString(detail))
                    .font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(1).truncationMode(detailTruncation)
                    .help(detail)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if let badge {
                ResultCategory(title: badge.title, symbol: badge.symbol, emphasized: badge.emphasized)
            }
        }
        .padding(.horizontal, 8)
        .frame(height: 44)
        .modifier(ResultRowChrome(selected: selected, namespace: selectionNamespace))
        .overlay { ActionRowClickView { selectRow(result, $0 == 2) }.accessibilityHidden(true) }
        .contextMenu {
            ForEach(contextItemsForResult(result)) { item in
                Button {
                    item.perform()
                } label: {
                    Label(item.title, systemImage: item.symbol)
                }
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityAction(named: Text(model.t("执行", "Run"))) { open(result) }
    }

    private var emptyResultsLabel: String {
        if let notice = model.searchNotice {
            if model.isImageSearch {
                return model.t("图像搜索失败。请检查本机图像模型。", "Image search failed. Check the local image model.")
            }
            return model.title(for: notice)
        }
        if !model.canSearch {
            if model.isIndexing || model.watchState == .starting {
                return model.t("正在建立本地文件索引，完成后即可搜索文件…", "Building local file index — file results will appear shortly…")
            }
            switch model.indexPhase {
            case .checking:
                return model.t("正在检查本地索引…", "Checking local index…")
            case .needsIndex:
                return model.t("尚未建立文件索引，点击底部「在后台建立索引」后即可搜索本机文件。", "File index not built yet — click “Build in Background” below to index this Mac.")
            case .unreadable:
                return model.t("本地索引暂不可读，请在设置中更新或重建索引。", "Local index is temporarily unreadable — update or rebuild it in Settings.")
            case .ready:
                break
            }
        }
        if model.searching {
            return model.t("正在搜索…", "Searching…")
        }
        if model.semanticBusy {
            return model.t("未找到字面匹配，正在查找相关原文…", "No literal matches — checking related excerpts…")
        }
        return model.isImageSearch ? model.t("没有足够接近的图像", "No close image matches")
            : model.t("没有匹配结果", "No matches")
    }

    private func actionRow(_ action: LaunchAction, highlight: LauncherHighlight, selected: Bool) -> some View {
        let category: ResultCategory
        let detail: String?
        switch action.destination {
        case .application(let url, _):
            category = ResultCategory(title: model.t("应用", "App"), symbol: "app")
            detail = (url.path as NSString).abbreviatingWithTildeInPath
        case .settings:
            category = ResultCategory(title: model.t("系统设置", "System Settings"), symbol: "gearshape")
            detail = nil
        case .system(let operation):
            category = ResultCategory(title: model.t("系统操作", "System Action"), symbol: "bolt")
            if case .define(let word) = operation { detail = word }
            else { detail = nil }
        case .window:
            category = ResultCategory(title: model.t("窗口管理", "Window Management"), symbol: "macwindow")
            detail = nil
        case .executable(let command):
            switch command.source {
            case .script(_, _, let name, _):
                category = ResultCategory(title: model.t("本地脚本", "Local Script"), symbol: "terminal")
                detail = command.description.isEmpty ? (command.alias.isEmpty ? name : command.alias) : command.description
            case .shortcut:
                category = ResultCategory(title: model.t("快捷指令", "Apple Shortcut"), symbol: "square.stack")
                detail = nil
            }
        }
        let title = action.title(chinese: model.zh)
        return HStack(spacing: 10) {
            ActionResultIcon(action: action, image: ApplicationIcons.Key(action).flatMap { applicationIcons.images[$0] },
                             selected: selected)
            VStack(alignment: .leading, spacing: 2) {
                Text(highlight.text(title, size: 13, colorScheme: colorScheme, mode: .action, selected: selected))
                    .font(.system(size: 13, weight: .medium)).lineLimit(1)
                if let detail {
                    Text(highlight.text(detail, size: 11, colorScheme: colorScheme, selected: selected))
                        .font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(1)
                        .truncationMode(.middle).help(detail)
                }
            }
            Spacer(minLength: 2)
            category
        }
        .padding(.horizontal, 8)
        .frame(height: 44)
        .modifier(ResultRowChrome(selected: selected, namespace: selectionNamespace))
        .overlay { ActionRowClickView { selectRow(.action(action), $0 == 2) }.accessibilityHidden(true) }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityAction(named: Text(model.t("打开", "Open"))) { open(.action(action)) }
        .accessibilityIdentifier(action.id)
    }

    static func disambiguatedParentMap(for hits: [SearchHit]) -> [String: String] {
        var groups: [String: [SearchHit]] = [:]
        for hit in hits {
            groups[hit.name.lowercased(), default: []].append(hit)
        }
        var result: [String: String] = [:]
        for (_, siblings) in groups where siblings.count >= 2 {
            let parents = siblings.map { (($0.path as NSString).deletingLastPathComponent as NSString).abbreviatingWithTildeInPath }
            let segLists = parents.map { $0.split(separator: "/").map(String.init) }
            let maxDepth = segLists.map(\.count).max() ?? 0
            guard maxDepth > 0 else { continue }
            var chosenDepth = maxDepth
            for depth in 1...maxDepth {
                var seen = Set<String>()
                var allUnique = true
                for segs in segLists {
                    let start = max(0, segs.count - depth)
                    let tail = segs[start...].joined(separator: "/").lowercased()
                    if !seen.insert(tail).inserted {
                        allUnique = false
                        break
                    }
                }
                if allUnique {
                    chosenDepth = depth
                    break
                }
            }
            for (idx, hit) in siblings.enumerated() {
                let segs = segLists[idx]
                if segs.isEmpty || chosenDepth >= segs.count {
                    result[hit.path] = parents[idx]
                } else {
                    let tail = segs[(segs.count - chosenDepth)...].joined(separator: "/")
                    result[hit.path] = "…/\(tail)"
                }
            }
        }
        return result
    }

    private func resultRow(_ hit: SearchHit, parentLabel: String? = nil, highlight: LauncherHighlight, selected: Bool) -> some View {
        fileRow(hit, parentLabel: parentLabel, highlight: highlight, selected: selected).onDrag {
            guard hit.isResident, model.containsCurrentFile(hit), let url = LocalFile.dragURL(for: hit) else {
                return NSItemProvider()
            }
            return NSItemProvider(object: url as NSURL)
        }
    }

    private func fileRow(_ hit: SearchHit, parentLabel: String? = nil, highlight: LauncherHighlight, selected: Bool) -> some View {
        let folder = hit.kind == "directory"
        let isMultiSelected = model.isFileSelected(hit.path)
        return HStack(spacing: 10) {
            if isMultiSelected || !model.selectedFilePaths.isEmpty {
                Button {
                    toggleFileSelection(hit.path)
                } label: {
                    Image(systemName: isMultiSelected ? "checkmark.circle.fill" : "circle")
                        .font(.system(size: 14))
                        .foregroundStyle(isMultiSelected ? LumenTheme.amber : LumenTheme.textTertiary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(isMultiSelected
                                    ? model.t("取消勾选 \(hit.name)", "Deselect \(hit.name)")
                                    : model.t("勾选 \(hit.name) 用于 AI 问答", "Select \(hit.name) for AI"))
            }
            FileTypeIcon(hit: hit, directory: folder, size: hit.hasPreview ? 32 : 28)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 8) {
                    Text(highlight.text(hit.name, size: 13, colorScheme: colorScheme, mode: .name, selected: selected))
                        .font(.system(size: 13, weight: .medium)).lineLimit(1)
                    if hit.isResident, let category = fileCategory(hit, folder: folder) {
                        Spacer(minLength: 2)
                        category
                    }
                }
                let parent = parentLabel ?? ((hit.path as NSString).deletingLastPathComponent as NSString).abbreviatingWithTildeInPath
                Text(highlight.text(parent, size: 11, colorScheme: colorScheme, selected: selected))
                    .font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                    .help(hit.path)
                if hit.hasPreview, let snippet = hit.snippet {
                    let cleanSnippet = Self.cleanedSnippet(snippet)
                    HStack(spacing: 6) {
                        if let page = hit.pdf_page {
                            Text(model.t("第 \(page) 页", "Page \(page)")).fontWeight(.medium).fixedSize()
                        }
                        Text(highlight.text(cleanSnippet, size: 11, colorScheme: colorScheme, selected: selected)).lineLimit(1)
                    }.font(.system(size: 11)).foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if hit.isPlaceholder {
                Label(model.t("仅在线", "Online only"), systemImage: "icloud")
                    .font(.caption).foregroundStyle(.secondary).fixedSize()
            }
        }
        .padding(.horizontal, 8)
        .frame(height: Self.rowHeight(hit))
        .modifier(ResultRowChrome(selected: selected, namespace: selectionNamespace))
        .onTapGesture { selectRow(.file(hit), false) }
        .simultaneousGesture(TapGesture(count: 2).onEnded { selectRow(.file(hit), true) })
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityAction(named: Text(fileActionTitle(.open))) { fileAction(.open, hit) }
        .accessibilityAction(named: Text(fileActionTitle(.reveal))) { fileAction(.reveal, hit) }
        .accessibilityActions {
            if hit.kind == "file" && !hit.name.lowercased().hasSuffix(".app") {
                Button(model.t("内嵌预览", "Inline Preview")) { fileAction(.preview, hit) }
            }
            Button(model.t("复制名称", "Copy Name")) { fileAction(.copyName, hit) }
            Button(model.t("复制路径", "Copy Path")) { fileAction(.copyPath, hit) }
        }
        .contextMenu {
            let primary = model.primaryFileAction(for: hit)
            let secondary = model.secondaryFileAction(for: hit)
            Button("\(fileActionTitle(primary)) · ↵") { fileAction(primary, hit) }
            Button("\(fileActionTitle(secondary)) · ⌘↵") { fileAction(secondary, hit) }
            Button(model.t("内嵌预览 · ⌘Y", "Inline Preview · ⌘Y")) { fileAction(.preview, hit) }
                .disabled(hit.kind != "file" || hit.name.lowercased().hasSuffix(".app"))
            if hit.kind == "file" {
                Button(fileActionTitle(.searchInFolder)) { fileAction(.searchInFolder, hit) }
            }
            Divider()
            Button(isMultiSelected
                   ? model.t("取消勾选（多选）", "Deselect File")
                   : model.t("勾选用于 AI 问答 · ⇧↓", "Select for AI · ⇧↓")) {
                toggleFileSelection(hit.path)
            }
            Button(model.t("复制名称 · ⇧⌘C", "Copy Name · ⇧⌘C")) { fileAction(.copyName, hit) }
            Button(model.t("复制路径 · ⌥⌘C", "Copy Path · ⌥⌘C")) { fileAction(.copyPath, hit) }
            Button(fileActionTitle(.copyFile)) { fileAction(.copyFile, hit) }
            Button(fileActionTitle(.openInTerminal)) { fileAction(.openInTerminal, hit) }
            Menu(model.t("在 AI 工具中打开", "Open in AI Tool")) {
                let aiTools = LauncherAITools.discoverInstalled()
                if aiTools.isEmpty {
                    Text(model.t("未检测到已安装的 AI 工具", "No AI tools detected"))
                } else {
                    ForEach(aiTools) { tool in
                        Button(tool.displayName) { fileAction(.openInAITool(tool), hit) }
                    }
                }
            }
        }
    }

    private func fileActionTitle(_ action: FileAction) -> String {
        switch action {
        case .open: return model.t("打开", "Open")
        case .reveal: return model.t("在 Finder 中显示", "Show in Finder")
        case .preview: return model.t("内嵌预览", "Inline Preview")
        case .copyName: return model.t("复制名称", "Copy Name")
        case .copyPath: return model.t("复制路径", "Copy Path")
        case .copyFile: return model.t("复制文件", "Copy File")
        case .openInTerminal: return model.t("在终端中打开", "Open in Terminal")
        case .openInAITool(let tool): return tool.displayName
        case .openWith: return model.t("打开方式…", "Open With…")
        case .searchInFolder: return model.t("在所在文件夹中搜索", "Search in Parent Folder")
        }
    }

    private func fileCategory(_ hit: SearchHit, folder: Bool) -> ResultCategory? {
        if hit.isSemanticCandidate {
            return ResultCategory(title: model.relatedExcerptsLabel, symbol: "text.quote", emphasized: true)
        }
        if hit.isImageMatch { return ResultCategory(title: model.t("图像内容", "Image Content"), symbol: "photo") }
        return nil
    }

    /// Strips raw Markdown formatting markers (`**`, `__`, `` ` ``, `#` headings) for clean single-line row excerpts.
    private static func cleanedSnippet(_ raw: String) -> String {
        var s = raw
            .replacingOccurrences(of: "**", with: "")
            .replacingOccurrences(of: "__", with: "")
            .replacingOccurrences(of: "`", with: "")
        // Strip leading or inline Markdown heading markers (# , ## , ### ...)
        var out = String()
        out.reserveCapacity(s.count)
        let chars = Array(s)
        var i = 0
        while i < chars.count {
            if chars[i] == "#", i == 0 || chars[i - 1].isWhitespace {
                var j = i
                while j < chars.count && chars[j] == "#" { j += 1 }
                if j < chars.count && chars[j].isWhitespace {
                    i = j + 1
                    continue
                }
            }
            out.append(chars[i])
            i += 1
        }
        s = out.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        return s.isEmpty ? raw : s
    }
}

private struct ResultCategory: View {
    let title: String
    let symbol: String
    var emphasized = false

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: symbol).accessibilityHidden(true)
            Text(title)
        }
        .font(.system(size: 10, weight: .medium))
        .foregroundStyle(emphasized ? .primary : .secondary)
        .padding(.horizontal, 6).padding(.vertical, 2)
        .background(emphasized ? Color.accentColor.opacity(0.13) : Color.primary.opacity(0.055), in: Capsule())
        .fixedSize()
    }
}

private struct ResultRowChrome: ViewModifier {
    let selected: Bool
    var namespace: Namespace.ID? = nil
    var groupID: String = "results"
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var hovered = false

    func body(content: Content) -> some View {
        content
            .background {
                let shape = RoundedRectangle(cornerRadius: 9, style: .continuous)
                ZStack {
                    if selected {
                        let pill = shape
                            .fill(Color.accentColor.opacity(colorScheme == .dark ? 0.17 : 0.13))
                            .overlay(
                                shape.strokeBorder(
                                    Color.accentColor.opacity(
                                        contrast == .increased ? 0.55 : (colorScheme == .dark ? 0.30 : 0.18)
                                    ),
                                    lineWidth: contrast == .increased ? 1.25 : 1
                                )
                            )
                        if let namespace, !reduceMotion {
                            pill.matchedGeometryEffect(id: groupID, in: namespace)
                        } else {
                            pill
                        }
                    } else if hovered {
                        shape.fill(.primary.opacity(0.06))
                    }
                }
                .padding(.vertical, 1)
            }
            .contentShape(Rectangle())
            .onHover { hovered = $0 }
    }
}

@MainActor
private struct ActionRowClickView: NSViewRepresentable {
    let click: (Int) -> Void

    func makeNSView(context: Context) -> ActionRowClickTarget { ActionRowClickTarget() }
    func updateNSView(_ view: ActionRowClickTarget, context: Context) { view.click = click }
}

// Launch actions are not draggable. Use the native mouseUp click count rather than
// inferring a double click from SwiftUI gesture timing or NSApp.currentEvent.
final class ActionRowClickTarget: NSView {
    var click: ((Int) -> Void)?

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) {}
    override func mouseUp(with event: NSEvent) {
        if bounds.contains(convert(event.locationInWindow, from: nil)) { click?(event.clickCount) }
    }
}

private actor FileIconCache {
    static let shared = FileIconCache()

    private enum Entry {
        case image(CGImage), unavailable
    }

    private let capacity = 128
    private var entries: [String: Entry] = [:]
    private var recent: [String] = []

    func icon(for path: String, directory: Bool) async -> CGImage? {
        if let existing = entries[path] {
            touch(path)
            if case .image(let image) = existing { return image }
            return nil
        }
        guard !Task.isCancelled else { return nil }
        let loaded: CGImage? = await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .utility).async {
                let image = withNoDatalessMaterialization { () -> CGImage? in
                    guard SearchHit.existsOnDisk(at: path, kind: directory ? "directory" : "file",
                                                 permitsDatalessLeaf: false) else { return nil }
                    let url = URL(fileURLWithPath: path, isDirectory: directory)
                    guard !LocalFile.isUbiquitousPlaceholder(url) else { return nil }
                    let icon = NSWorkspace.shared.icon(forFile: path)
                    var rect = NSRect(x: 0, y: 0, width: 64, height: 64)
                    return icon.cgImage(forProposedRect: &rect, context: nil, hints: nil)
                }
                continuation.resume(returning: image)
            }
        }
        guard !Task.isCancelled else { return nil }
        entries[path] = loaded.map(Entry.image) ?? .unavailable
        touch(path)
        return loaded
    }

    private func touch(_ path: String) {
        recent.removeAll { $0 == path }
        recent.append(path)
        if recent.count > capacity {
            entries.removeValue(forKey: recent.removeFirst())
        }
    }
}

// Render instant UTType artwork first; resolve native icons asynchronously only for resident files under NoMaterialization.
@MainActor
private struct FileTypeIcon: View {
    let hit: SearchHit
    let directory: Bool
    var size: CGFloat = 28
    @State private var resolved: CGImage?
    private static var icons: [UTType: NSImage] = [:]

    private var artwork: NSImage {
        let ext = (hit.name as NSString).pathExtension
        let type: UTType = directory ? .folder
            : (ext.isEmpty ? .data : UTType(filenameExtension: ext) ?? .data)
        if let cached = Self.icons[type] { return cached }
        let icon = NSWorkspace.shared.icon(for: type)
        if Self.icons.count < 96 { Self.icons[type] = icon }
        return icon
    }

    private var canLoadNativeIcon: Bool { hit.isResident && !hit.isPlaceholder }

    var body: some View {
        Group {
            if let resolved {
                Image(decorative: resolved, scale: 2)
                    .renderingMode(.original).resizable().interpolation(.high).scaledToFit()
            } else {
                Image(nsImage: artwork).resizable().scaledToFit()
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
        .task(id: canLoadNativeIcon ? hit.path : "") {
            guard canLoadNativeIcon else { resolved = nil; return }
            resolved = await FileIconCache.shared.icon(for: hit.path, directory: directory)
        }
    }
}

private struct ActionResultIcon: View {
    let action: LaunchAction
    let image: CGImage?
    let selected: Bool

    var body: some View {
        let isApplication = ApplicationIcons.Key(action) != nil
        Group {
            if let image {
                Image(decorative: image, scale: 1).renderingMode(.original).resizable().interpolation(.high).scaledToFit()
                    .frame(width: 28, height: 28)
            } else {
                Group {
                    if let symbol = NSImage(systemSymbolName: action.symbol, accessibilityDescription: nil)
                        ?? NSImage(systemSymbolName: isApplication ? "app" : "gearshape", accessibilityDescription: nil) {
                        Image(nsImage: symbol)
                            .renderingMode(.template).resizable().scaledToFit()
                            .frame(width: 16, height: 16)
                    } else {
                        Text(isApplication ? "▣" : "⚙").font(.system(size: 14, weight: .medium))
                    }
                }
                .foregroundStyle(selected ? Color.accentColor : .secondary)
                .frame(width: 28, height: 28)
                .background(.primary.opacity(0.055), in: RoundedRectangle(cornerRadius: 6))
            }
        }
        .frame(width: 28, height: 28)
        .accessibilityHidden(true)
    }
}

@MainActor
extension Launcher {
    var canStartIndexFromLauncher: Bool {
        indexWork == nil && (indexPhase == .needsIndex || indexPhase == .unreadable || scopePending ||
                             (indexPhase == .ready && watchState == .needsSetup))
    }

    var launcherActivityTitle: String? {
        guard !canSearch else { return nil }
        return activityTitle
    }

    var activityTitle: String {
        if isIndexing || watchProgress != nil || watchState == .starting {
            switch activeProgress?.phase {
            case "preparing": return t("正在准备索引…", "Preparing index…")
            case "finalizing", "done": return t("正在保存索引…", "Saving index…")
            case "scanning": return t("正在扫描文件…", "Scanning files…")
            default: return t("正在后台更新索引…", "Indexing in background…")
            }
        }
        if contentRunning { return t("正在索引文档内容…", "Indexing document content…") }
        if indexWork == .embeddings { return t("正在生成语义索引…", "Building semantic index…") }
        if scopePending || indexPhase == .unreadable { return t("索引需要更新", "Index needs attention") }
        switch indexPhase {
        case .checking: return t("正在检查索引…", "Checking index…")
        case .needsIndex: return t("索引启动盘上的可访问文件", "Index accessible files on this Mac")
        case .ready, .unreadable:
            if watchState == .running { return t("正在监听文件变化", "Watching file changes") }
            if watchState == .failed { return t("文件监听已停止", "File watching stopped") }
            if watchState == .needsSetup { return t("重建后可开启实时更新", "Rebuild to enable live updates") }
            return t("索引就绪", "Index ready")
        }
    }

    var activityMetrics: String? {
        guard let progress = activeProgress else { return nil }
        let elapsed = durationText(Double(progress.elapsed_ms) / 1_000)
        let entries = progress.entries.formatted()
        let eta = progress.eta.map {
            let duration = durationText($0)
            return t("约余 \(duration)", "About \(duration) left")
        } ?? t("剩余时间待估", "ETA unavailable")
        return t("\(entries) 项 · 已用 \(elapsed) · \(eta)", "\(entries) entries · \(elapsed) elapsed · \(eta)")
    }

    private func durationText(_ seconds: TimeInterval) -> String {
        Duration.seconds(seconds.rounded()).formatted(.units(allowed: [.hours, .minutes, .seconds],
                                                            width: .abbreviated, maximumUnitCount: 2)
            .locale(resolvedLocale.foundationLocale))
    }
}

struct FileDialogBanner: View {
    static let launcherHeight: CGFloat = 34
    let dialog: FileDialogContext
    let chinese: Bool
    var locale: LumenLocale? = nil
    let dismiss: () -> Void

    private var effectiveLocale: LumenLocale { locale ?? (chinese ? .zhHans : .en) }

    var body: some View {
        let modeLabel = L10n.pick(dialog.kind == .save ? "保存" : "打开", dialog.kind == .save ? "Save" : "Open", locale: effectiveLocale)
        let title = L10n.pick(
            "文件弹窗快速切换 · \(dialog.appName)「\(modeLabel)」",
            "Quick Switch · \(dialog.appName) “\(modeLabel)”",
            locale: effectiveLocale
        )
        HStack(spacing: 8) {
            Image(systemName: "folder.badge.gearshape")
                .font(.system(size: 11.5))
                .foregroundStyle(Color.accentColor)
                .accessibilityHidden(true)
            Text(verbatim: title)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(.primary)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 8)
            Button(action: dismiss) {
                Image(systemName: "xmark.circle.fill")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(chinese ? "关闭快速切换" : "Dismiss Quick Switch")
            .accessibilityIdentifier("file-dialog-banner-close")
        }
        .padding(.horizontal, 14)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.accentColor.opacity(0.09))
        .overlay(alignment: .bottom) { Divider() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("file-dialog-banner")
    }
}

struct SelectionContextBanner: View {
    static let launcherHeight: CGFloat = 30
    let context: CapturedContext
    let chinese: Bool
    let dismiss: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: context.filePaths.isEmpty ? "text.quote" : "doc.on.doc")
                .font(.system(size: 11))
                .foregroundStyle(Color.accentColor)
                .accessibilityHidden(true)
            Text(verbatim: context.badgeTitle(chinese: chinese))
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(.primary)
                .lineLimit(1)
                .fixedSize()
            if let preview = previewSnippet {
                Text(verbatim: preview)
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            Spacer(minLength: 8)
            Text("⌘⇧⌫")
                .font(.system(size: 10, weight: .semibold, design: .monospaced))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 4.5)
                .padding(.vertical, 1.5)
                .background(.primary.opacity(0.065), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
                .overlay {
                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                        .strokeBorder(.primary.opacity(0.11), lineWidth: 0.75)
                }
                .fixedSize()
                .accessibilityIdentifier("selection-context-banner-shortcut")
            Button(action: dismiss) {
                Image(systemName: "xmark.circle.fill")
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(chinese ? "清除附带上下文" : "Clear Attached Context")
            .accessibilityIdentifier("selection-context-banner-close")
        }
        .padding(.horizontal, 14)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.primary.opacity(0.045))
        .overlay(alignment: .bottom) { Divider() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("selection-context-banner")
    }

    private var previewSnippet: String? {
        if let text = context.textPayload {
            let singleLine = text
                .split(whereSeparator: \.isNewline)
                .map { $0.trimmingCharacters(in: .whitespaces) }
                .filter { !$0.isEmpty }
                .joined(separator: " ")
            return singleLine.isEmpty ? nil : singleLine
        }
        guard !context.filePaths.isEmpty else { return nil }
        return context.filePaths.map { ($0 as NSString).lastPathComponent }.joined(separator: ", ")
    }
}

struct DirectoryScopeHeaderChip: View {
    let breadcrumbs: [String]
    let chinese: Bool
    let clear: () -> Void

    var body: some View {
        let displayed = breadcrumbs.count > 2
            ? ["…"] + Array(breadcrumbs.suffix(2))
            : breadcrumbs
        HStack(spacing: 4) {
            Image(systemName: "folder.fill")
                .font(.system(size: 11))
                .foregroundStyle(Color.accentColor)
                .accessibilityHidden(true)
            Text(verbatim: displayed.joined(separator: " › "))
                .font(.system(size: 12, weight: .medium))
                .lineLimit(1)
                .truncationMode(.middle)
            Button(action: clear) {
                Image(systemName: "xmark.circle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(chinese ? "退出目录范围" : "Clear Directory Scope")
            .accessibilityIdentifier("directory-scope-chip-clear")
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .frame(maxWidth: 260)
        .background(Color.accentColor.opacity(0.12), in: Capsule())
        .overlay(Capsule().strokeBorder(Color.accentColor.opacity(0.24), lineWidth: 0.75))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("directory-scope-chip")
    }
}

struct FolderAliasHeaderPill: View {
    let title: String
    let alias: String

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: "folder.fill")
                .font(.system(size: 10.5))
                .foregroundStyle(Color.accentColor)
                .accessibilityHidden(true)
            Text(verbatim: title.isEmpty ? alias : title)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.tail)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 3.5)
        .frame(maxWidth: 165)
        .background(Color.primary.opacity(0.06), in: Capsule())
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("folder-alias-pill")
    }
}

struct WindowAccessibilityBanner: View {
    static let launcherHeight: CGFloat = 66
    let model: Launcher
    let openSettings: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "accessibility").font(.title2).foregroundStyle(Color.accentColor)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                Text(WindowActionIssue.permissionRequired.title(model)).font(.callout.weight(.semibold))
                Text(model.t("请在「隐私与安全性」→「辅助功能」中启用 Lumen（更新或重签后如已开启，请先选中点「-」移除再重新添加）。",
                             "Enable Lumen in Privacy & Security → Accessibility (if already enabled after an update, remove with '-' and re-add)."))
                    .font(.caption).foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
            Button(model.t("打开辅助功能设置…", "Open Accessibility Settings…"), action: openSettings)
                .accessibilityIdentifier("window-accessibility-settings")
        }
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 8))
        .padding(.horizontal, 12)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("window-accessibility-banner")
    }
}

struct FullDiskAccessBanner: View {
    static let settingsURL = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")!
    let model: Launcher
    let unreadableCount: Int
    let unverifiedCount: Int
    let openSettings: () -> Void

    private var detailText: String {
        var parts: [String] = []
        if unreadableCount > 0 {
            parts.append(model.t("\(unreadableCount.formatted()) 个目录无法读取",
                                 "\(unreadableCount.formatted()) folders could not be read"))
        }
        if unverifiedCount > 0 {
            parts.append(model.t("\(unverifiedCount.formatted()) 个项目暂不可访问",
                                 "\(unverifiedCount.formatted()) items currently unavailable"))
        }
        let summary = parts.joined(separator: model.zh ? "，" : ", ")
        let prefix = summary.isEmpty ? "" : "\(summary)\(model.zh ? "。" : ". ")"
        return prefix + model.t(
            "如需检索微信/QQ 容器等受系统保护的位置，请在「系统设置 → 隐私与安全性 → 完全磁盘访问权限」中启用 Lumen（更新后如已开启，请先选中点「-」移除再重新添加，并按提示重新打开 Lumen）。",
            "To index protected locations such as sandboxed app containers, enable Lumen in System Settings → Privacy & Security → Full Disk Access (after an update, remove with '-' and re-add if already enabled, then reopen Lumen)."
        )
    }

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: "lock.shield")
                .font(.title3)
                .foregroundStyle(SettingsTheme.amber)
                .padding(.top, 2)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Text(model.t("部分受保护目录需要「完全磁盘访问权限」",
                             "Some protected folders need Full Disk Access"))
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(SettingsTheme.textPrimary)
                Text(detailText)
                    .font(.system(size: 12))
                    .foregroundStyle(SettingsTheme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            Button(model.t("打开完全磁盘访问权限…", "Open Full Disk Access…"), action: openSettings)
                .buttonStyle(LumenSecondaryButtonStyle())
                .fixedSize()
                .accessibilityIdentifier("settings.full-disk-access.open")
        }
        .padding(12)
        .background(SettingsTheme.amber.opacity(0.08), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(SettingsTheme.amber.opacity(0.28), lineWidth: 1)
        )
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("settings.full-disk-access.banner")
    }
}

struct QueryFilterHint: Identifiable, Equatable {
    let code: String
    let desc: String
    let replacement: String
    let primary: Bool
    var id: String { code + "|" + replacement }
}

enum QueryFilterHints {
    static func suggestions(for raw: String) -> [QueryFilterHint]? {
        guard !raw.isEmpty, raw.last?.isWhitespace == false else { return nil }
        let lastSpace = raw.lastIndex(where: \.isWhitespace)
        let prefixBase = lastSpace.map { String(raw[...$0]) } ?? ""
        let token = lastSpace.map { String(raw[raw.index(after: $0)...]) } ?? raw
        let lower = token.lowercased()
        guard !lower.isEmpty else { return nil }

        let sizeLabel = "\(L10n.t("filter.hint_size")) (s:)"
        let modLabel = "\(L10n.t("filter.hint_modified")) (m:)"
        let kindLabel = L10n.t("filter.hint_kind")
        let extLabel = L10n.t("filter.hint_ext")

        switch lower {
        case "s", "si", "siz", "size", "sz":
            return [
                QueryFilterHint(code: "size:", desc: sizeLabel, replacement: "\(prefixBase)size:", primary: true),
                QueryFilterHint(code: "size:>10mb", desc: "", replacement: "\(prefixBase)size:>10mb ", primary: false),
                QueryFilterHint(code: "size:>100mb", desc: "", replacement: "\(prefixBase)size:>100mb ", primary: false),
                QueryFilterHint(code: "size:<1mb", desc: "", replacement: "\(prefixBase)size:<1mb ", primary: false),
            ]
        case "m", "mo", "mod", "modi", "modif", "modifi", "modifie", "modified", "mt", "mti", "mtim", "mtime":
            return [
                QueryFilterHint(code: "modified:", desc: modLabel, replacement: "\(prefixBase)modified:", primary: true),
                QueryFilterHint(code: "modified:today", desc: "", replacement: "\(prefixBase)modified:today ", primary: false),
                QueryFilterHint(code: "modified:week", desc: "", replacement: "\(prefixBase)modified:week ", primary: false),
                QueryFilterHint(code: "modified:7d", desc: "", replacement: "\(prefixBase)modified:7d ", primary: false),
                QueryFilterHint(code: "modified:30d", desc: "", replacement: "\(prefixBase)modified:30d ", primary: false),
            ]
        case "k", "ki", "kin", "kind":
            return [
                QueryFilterHint(code: "kind:", desc: kindLabel, replacement: "\(prefixBase)kind:", primary: true),
                QueryFilterHint(code: "kind:folder", desc: "", replacement: "\(prefixBase)kind:folder ", primary: false),
                QueryFilterHint(code: "kind:doc", desc: "", replacement: "\(prefixBase)kind:doc ", primary: false),
                QueryFilterHint(code: "kind:image", desc: "", replacement: "\(prefixBase)kind:image ", primary: false),
                QueryFilterHint(code: "kind:code", desc: "", replacement: "\(prefixBase)kind:code ", primary: false),
            ]
        case "e", "ex", "ext":
            return [
                QueryFilterHint(code: "ext:", desc: extLabel, replacement: "\(prefixBase)ext:", primary: true),
                QueryFilterHint(code: "ext:pdf", desc: "", replacement: "\(prefixBase)ext:pdf ", primary: false),
                QueryFilterHint(code: "ext:md", desc: "", replacement: "\(prefixBase)ext:md ", primary: false),
                QueryFilterHint(code: "ext:docx", desc: "", replacement: "\(prefixBase)ext:docx ", primary: false),
                QueryFilterHint(code: "ext:xlsx", desc: "", replacement: "\(prefixBase)ext:xlsx ", primary: false),
            ]
        default:
            break
        }

        guard let colon = lower.firstIndex(of: ":"), colon > lower.startIndex else { return nil }
        let key = String(lower[..<colon])
        let val = String(lower[lower.index(after: colon)...])
        let rawPrefix = String(token[...token.index(token.startIndex, offsetBy: lower.distance(from: lower.startIndex, to: colon))])
        let presets: [String]
        switch key {
        case "size", "sz", "s":
            presets = [">10mb", ">100mb", "<1mb", "1mb..50mb"]
        case "modified", "mtime", "date", "mod", "m":
            presets = ["today", "yesterday", "week", "7d", "30d"]
        case "kind":
            presets = ["folder", "doc", "image", "video", "code", "archive"]
        case "ext":
            presets = ["pdf", "md", "docx", "xlsx", "png"]
        default:
            return nil
        }
        let matches = presets.filter { $0.hasPrefix(val) && $0 != val }
        guard !matches.isEmpty else { return nil }
        return matches.enumerated().map { idx, preset in
            QueryFilterHint(
                code: "\(rawPrefix)\(preset)",
                desc: "",
                replacement: "\(prefixBase)\(rawPrefix)\(preset) ",
                primary: idx == 0
            )
        }
    }
}

struct QueryFilterHintBar: View {
    static let launcherHeight: CGFloat = 30
    let hints: [QueryFilterHint]
    let apply: (String) -> Void

    var body: some View {
        HStack(spacing: 6) {
            Text(L10n.t("filter.hint_label"))
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(.secondary)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 5) {
                    ForEach(Array(hints.enumerated()), id: \.element.id) { idx, hint in
                        Button {
                            apply(hint.replacement)
                        } label: {
                            HStack(spacing: 4) {
                                Text(verbatim: hint.code)
                                    .font(.system(size: 11, weight: .medium, design: .monospaced))
                                    .foregroundStyle(Color.accentColor)
                                if !hint.desc.isEmpty {
                                    Text(verbatim: hint.desc)
                                        .font(.system(size: 10.5))
                                        .foregroundStyle(.secondary)
                                }
                                if idx == 0 {
                                    Text(verbatim: "Tab")
                                        .font(.system(size: 9.5, weight: .medium, design: .monospaced))
                                        .foregroundStyle(.secondary)
                                        .padding(.horizontal, 4)
                                        .padding(.vertical, 1)
                                        .background(Color.primary.opacity(0.08), in: RoundedRectangle(cornerRadius: 4))
                                }
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(
                                Capsule().fill(hint.primary ? Color.accentColor.opacity(0.12) : Color.primary.opacity(0.05))
                            )
                            .overlay(
                                Capsule().strokeBorder(
                                    hint.primary ? Color.accentColor.opacity(0.32) : Color.primary.opacity(0.10),
                                    lineWidth: 0.75
                                )
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
        .padding(.horizontal, 14)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.primary.opacity(0.035))
        .overlay(alignment: .bottom) { Divider() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("query-filter-hint-bar")
    }
}

enum ContextQuickAction: Equatable {
    case translate
    case askAI
    case summarize
    case saveAsSnippet
    case saveKnowledge
}

/// Proactive 1-click & shortcut-bound action pills rendered inside the empty-state body
/// whenever `activeContext` (selected text / Finder files / fresh clipboard) is present.
struct ContextQuickActionsBar: View {
    static let launcherHeight: CGFloat = 42
    @Environment(\.colorSchemeContrast) private var contrast
    let context: CapturedContext
    let chinese: Bool
    var shortcutLabels: [String?] = ["⌘1", "⌘2", "⌘3", "⌘4"]
    var suggestions: [LauncherExecutable] = []
    var runPlugin: (LauncherExecutable) -> Void = { _ in }
    let onAction: (ContextQuickAction) -> Void

    private func slotLabel(_ idx: Int) -> String? {
        shortcutLabels.indices.contains(idx) ? shortcutLabels[idx] : nil
    }

    private var pills: [(action: ContextQuickAction, title: String, symbol: String, shortcut: String?)] {
        if context.textPayload != nil {
            return [
                (.translate, t("翻译", "Translate"), "translate", slotLabel(0)),
                (.askAI, t("问 AI", "Ask AI"), "sparkles", slotLabel(1)),
                (.summarize, t("总结要点", "Summarize"), "text.alignleft", slotLabel(2)),
                (.saveAsSnippet, t("存为短语", "Save as Snippet"), "text.badge.plus", slotLabel(3)),
                (.saveKnowledge, t("存入知识空间", "Save to Knowledge"), "books.vertical", nil),
            ]
        }
        return [
            (.askAI, t("用这些文件问 AI", "Ask AI"), "sparkles", slotLabel(0)),
            (.summarize, t("总结这些文件", "Summarize"), "doc.text.magnifyingglass", slotLabel(1)),
            (.saveKnowledge, t("导入知识空间", "Import to Knowledge"), "books.vertical", nil),
        ]
    }

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(suggestions.prefix(4), id: \.action.id) { command in
                    Button { runPlugin(command) } label: {
                        Label(command.title, systemImage: "puzzlepiece.extension")
                            .lineLimit(1).font(.caption.weight(.medium)).padding(.horizontal, 9).padding(.vertical, 5)
                            .background(Color.accentColor.opacity(0.12), in: Capsule())
                    }.buttonStyle(.plain)
                }
                ForEach(Array(pills.enumerated()), id: \.offset) { _, pill in
                    Button {
                        onAction(pill.action)
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: pill.symbol)
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(LumenTheme.amber)
                                .accessibilityHidden(true)
                            Text(verbatim: pill.title)
                                .font(.system(size: 11.5, weight: .medium))
                                .foregroundStyle(LumenTheme.textPrimary)
                            if let shortcut = pill.shortcut, !shortcut.isEmpty {
                                Text(verbatim: shortcut)
                                    .font(.system(size: 9.5, weight: .semibold, design: .monospaced))
                                    .foregroundStyle(LumenTheme.textTertiary)
                                    .padding(.horizontal, 4)
                                    .padding(.vertical, 1)
                                    .background(LumenTheme.wellBackground, in: RoundedRectangle(cornerRadius: 4, style: .continuous))
                            }
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(LumenTheme.cardBackground.opacity(0.82), in: Capsule())
                        .overlay(Capsule().strokeBorder(LumenTheme.cardBorder(contrast: contrast), lineWidth: 0.75))
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(pill.shortcut.map { "\(pill.title) (\($0))" } ?? pill.title)
                }
            }
            .padding(.horizontal, 14)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(LumenTheme.wellBackground.opacity(0.35))
        .overlay(alignment: .bottom) { Divider() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("context-quick-actions-bar")
    }

    private func t(_ zh: String, _ en: String) -> String { L10n.pick(zh, en, chinese: chinese) }
}

/// Multi-select action bar enabling 1-key handoff of N selected files directly into `AgentStore`.
struct MultiSelectActionBar: View {
    static let launcherHeight: CGFloat = 34
    let count: Int
    let chinese: Bool
    var askAIShortcutLabel: String? = "⇧⌘A"
    let onAskAI: () -> Void
    let onClear: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 12))
                .foregroundStyle(LumenTheme.amber)
                .accessibilityHidden(true)
            Text(t("已选择 \(count) 个文件", "\(count) \(count == 1 ? "file" : "files") selected"))
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(LumenTheme.textPrimary)
            Spacer(minLength: 8)
            Button(action: onAskAI) {
                HStack(spacing: 4) {
                    Image(systemName: "sparkles")
                        .font(.system(size: 10.5, weight: .semibold))
                        .accessibilityHidden(true)
                    Text(t("用已选 \(count) 个文件问 AI", "Ask AI with \(count) selected \(count == 1 ? "file" : "files")"))
                        .font(.system(size: 11.5, weight: .semibold))
                    if let askAIShortcutLabel, !askAIShortcutLabel.isEmpty {
                        Text(verbatim: askAIShortcutLabel)
                            .font(.system(size: 9.5, weight: .semibold, design: .monospaced))
                            .opacity(0.85)
                    }
                }
                .foregroundStyle(Color.white)
                .padding(.horizontal, 10)
                .padding(.vertical, 3.5)
                .background(LumenTheme.primaryCtaFill, in: Capsule())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("multi-select-ask-ai")

            Button(action: onClear) {
                Image(systemName: "xmark.circle.fill")
                    .font(.system(size: 12))
                    .foregroundStyle(LumenTheme.textSecondary)
            }
            .buttonStyle(.borderless)
            .accessibilityLabel(t("清除多选", "Clear selection"))
        }
        .padding(.horizontal, 14)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(LumenTheme.amber.opacity(0.09))
        .overlay(alignment: .bottom) { Divider() }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("multi-select-action-bar")
    }

    private func t(_ zh: String, _ en: String) -> String { L10n.pick(zh, en, chinese: chinese) }
}
