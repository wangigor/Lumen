# Lumen 扩展 SDK 0.1

使用 Node.js 20 或更高版本。在 sdk 目录执行以下命令。

```sh
npm ci
npm test
node build.mjs example dist
```

将 dist 选作「脚本与指令」中的脚本文件夹，或将 dist/text-tools 复制到现有脚本目录，重新加载。macOS 入口脚本查找 PATH、Homebrew、/usr/local/bin 和 ~/.local/bin 下的 node。Windows 入口使用 PowerShell 和 PATH 中的 node。

## 创建命令

把插件目录作为第一个参数、输出根目录作为第二个参数传给 build.mjs。清单格式见 [example/package.json](example/package.json)。每个命令对应同名 .tsx 文件，默认导出可同步或异步执行的函数。构建时可用 @lumen/extension-api 导入组件。

```tsx
import { List, Item, type LaunchProps } from "@lumen/extension-api";

export default function Inspect({argument}: LaunchProps) {
  const value = argument.trim();
  return <List><Item title="整理后的文本" subtitle={value} copy={value}/></List>;
}
```

- view 命令返回 List、Item 或 Detail。Detail 接收 title 和 text。Item 的可选 copy 字符串会显示成复制按钮。前台命令应避免写入额外的标准输出。宿主只渲染版本 1 的声明式数据，最多 200 行、64 KB。
- no-view 命令在后台执行，打印结果后返回 null。异常会转成失败状态。开发时可直接执行 `node dist/text-tools/inspect-text.cjs "hello"` 检查数据。
- context.types 可选 text、url、files，多种类型取并集。context.apps 按来源应用名匹配。context.extensions 只用于文件，要求每个选中文件的扩展名都匹配，不加点。未声明 context 的命令只通过常规搜索触发。
- 点击推荐动作时文本进入 argument，选中的文件路径进入 files。文件路径通过换行分隔的 LUMEN_SELECTED_PATHS 传递，暂不支持文件名内的换行符。仅选择可信插件，脚本以当前用户权限执行。
- 本版使用 React 元素描述静态视图，不提供 DOM、Hooks、任意 React 组件、Raycast API 兼容层或插件沙箱。交互由宿主提供。工作目录为插件目录，运行时依赖 Node.js。分发包应附带 React 许可证。
