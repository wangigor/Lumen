import { List, Item, type LaunchProps } from "../index.tsx";
export default function Inspect({argument}: LaunchProps) {
  const count = [...argument].length;
  return <List>
    <Item title={count + " 个字符"} subtitle={argument.split(/\r?\n/).length + " 行"} copy={String(count)}/>
    <Item title="去除多余空白" subtitle={argument.trim().replace(/\s+/g, " ")} copy={argument.trim().replace(/\s+/g, " ")}/>
    <Item title="大写" subtitle={argument.toUpperCase()} copy={argument.toUpperCase()}/>
  </List>
}
