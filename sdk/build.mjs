import { build } from "esbuild";
import { readFile, mkdir, writeFile, chmod, copyFile } from "node:fs/promises";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
const root = fileURLToPath(new URL(".", import.meta.url));
const source = resolve(process.argv[2] || "example");
const manifest = JSON.parse(await readFile(resolve(source, "package.json"), "utf8"));
const valid = name => /^[a-z0-9_-]+$/.test(name);
if (!valid(manifest.name)) throw new Error("Invalid package name");
const dest = resolve(process.argv[3] || "dist", manifest.name);
await mkdir(dest, {recursive:true});
for (const {name, mode} of manifest.commands) {
  if (!valid(name) || !["view","no-view"].includes(mode)) throw new Error("Invalid command");
  await build({
    stdin:{contents:`import {run} from "./index.tsx";import command from ${JSON.stringify(resolve(source,name+".tsx"))};run(command).catch(e=>{ console.error(e.message); process.exitCode=1; });`,resolveDir:root,loader:"tsx"},
    bundle:true, platform:"node", target:"node20",jsx:"automatic", minify:true,
    alias:{"@lumen/extension-api":resolve(root,"index.tsx")},
    nodePaths:[resolve(root,"node_modules")],
    define:{"process.env.NODE_ENV":'"production"'}, outfile:resolve(dest,name+".cjs")
  });
  await writeFile(resolve(dest,name),`#!/bin/sh
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin"
exec node "./${name}.cjs" "$@"
`);
  await chmod(resolve(dest,name),0o755);
  await writeFile(resolve(dest,name+".ps1"),`[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
& node "$PSScriptRoot/${name}.cjs" @args
exit $LASTEXITCODE
`);
}
await copyFile(resolve(source,"package.json"),resolve(dest,"package.json"));
await copyFile(resolve(root, "node_modules/react/LICENSE"), resolve(dest, "REACT-LICENSE.txt"));
