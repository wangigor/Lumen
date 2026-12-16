import { List, Item, type LaunchProps } from "../index.tsx";
import { basename } from "node:path";
export default function Files({files}: LaunchProps) {
  return <List>{files.length ? files.map(file =>
    <Item key={file} title={basename(file)} subtitle={file} copy={basename(file)}/>
  ) : <Item title="请在文件管理器中选中文件，再呼出 Lumen"/>}</List>;
}
