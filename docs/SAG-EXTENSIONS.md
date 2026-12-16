# 目录问答与后台插件

## 试用任务抽屉

1. 在设置的「本地脚本与快捷指令」中选择 [examples/extensions](../examples/extensions) 目录，启用本地脚本。Windows 入口是「脚本与指令」。如果已有脚本目录，把整个 timer 子目录复制进去并重新载入即可。
2. 呼出主面板，搜索 `countdown` 并回车。任务抽屉会自动展开。再运行一次可看到两个独立任务。数字表示运行数和总数。
3. 点「后台任务」收起抽屉，搜索 `clock` 查看当前时间。收起面板不会取消倒计时。重新呼出后可查看结果、取消运行中的任务或移除已结束的记录。macOS 还可复制输出。

任务只在当前应用会话中保留。单个后台任务最长运行 30 分钟。超过 20 条记录时优先淘汰已结束的任务。Windows 的取消动作针对直接启动的 PowerShell 进程，独立子进程可能继续运行。

## 编写插件

每个插件是已启用的脚本目录下的一级子目录。参考 [Timer 清单](../examples/extensions/timer/package.json) 和 [Raycast Manifest](https://developers.raycast.com/information/manifest)。清单采用 UTF-8，最大 8 KiB。顶层包含 name、title、commands。每条命令提供 name、title、mode，可选 description 和一个 arguments 参数，例如 `[{"placeholder":"关键词"}]`。

- 命令名仅含小写英文字母、数字、短横线及下划线。macOS 入口为同名可执行文件，需有执行权限和正确的 shebang。Windows 入口为同名 .ps1 文件。工作目录为插件目录。
- `view` 在现有输出卡片显示文本。`no-view` 在后台执行，标准输出与错误会进入任务记录。当前未实现 Raycast 的 React 组件、@raycast/api、菜单栏模式及定时调度。
- 插件以当前用户权限执行，可访问本地数据。仅启用可信目录。沿用脚本宿主的选区传参规则，macOS 可能将当前选区作为参数，Windows 可能通过 LUMEN_SELECTED_PATHS 提供文件路径。

## 目录问答

在已建立内容索引的目录中使用 `ai` 提问。试验时可将两份文本分别写为「deadline Orion77 星河」和「Orion77 costs 42 credits」，在目录中查询 `deadline`。第二份资料通过共享的 Orion77 进入候选引用。

检索设计参考 [Zleap SAG](https://github.com/Zleap-AI/SAG/blob/main/README-CN.md)。本分支保留词法和向量召回，以前四条直接证据作为种子，按原文块组织事件。离线规则抽取名称、编号、长词和中文双字，SQLite 在查询时连接共享实体的事件。每个种子最多取 12 个实体，跳过命中超过 32 份资料的高频词，再按共享实体和种子数评分。关联原文以 sag_entity 标记并参与引用预算，保留最强直接证据与 PDF 页码。

这个轻量实现复用已有索引，无需新建服务或重新导入。实体提取没有使用模型消歧，可能漏掉别名或引入同名误匹配。明确选中的文件、目录概览及无索引资料沿用原有范围和回退策略。未接入 SAG 服务、图谱界面或 JEV 精排。
