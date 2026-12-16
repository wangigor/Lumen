import { Children, isValidElement, type ReactNode } from "react";

export interface LaunchProps { argument: string; files: string[] }
export interface ItemProps { title: string; subtitle?: string; copy?: string }
export function List({children}: {children: ReactNode}) { return <>{children}</> }
export function Item(_props: ItemProps) { return null }
export function Detail(_props: {title: string; text: string}) { return null }
type Command = (props: LaunchProps) => ReactNode | Promise<ReactNode>;

function rows(tree: ReactNode, output: ItemProps[] = []): ItemProps[] {
  Children.forEach(tree, element => {
    if (element == null) return;
    if (!isValidElement(element)) throw new Error("Use List, Item or Detail");
    if (element.type === List) {
      rows((element.props as {children: ReactNode}).children, output);
    } else if (element.type === Item) {
      const { title, subtitle, copy } = element.props as ItemProps;
      output.push({title, subtitle, copy});
    } else if (element.type === Detail) {
      const { title, text } = element.props as {title: string; text: string};
      output.push({title, subtitle: text, copy: text});
    } else throw new Error("Unsupported view component");
  });
  return output;
}

export async function run(command: Command) {
  const argument = process.argv[2] ?? "";
  const files = (process.env.LUMEN_SELECTED_PATHS ?? "").split("\n").filter(Boolean);
  const view = await command({argument, files});
  if (view == null) return;
  const payload = JSON.stringify({lumenView: 1, items: rows(view)});
  if (Buffer.byteLength(payload) > 64000) throw new Error("View exceeds 64 KB");
  process.stdout.write(payload);
}
