import type { LaunchProps } from "../index.tsx";
export default function Brief({argument}: LaunchProps) {
  const lines = argument.trim().split(/\r?\n/).filter(Boolean);
  console.log(lines.length + " 行 · " + [...argument].length + " 字符\n" + lines.slice(0,3).join("\n"));
  return null;
}
