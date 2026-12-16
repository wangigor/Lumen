import {test} from "node:test";
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
function command(name,arg,files=""){
  return execFileSync(process.execPath,["dist/text-tools/"+name+".cjs",arg],{encoding:"utf8",env:{...process.env,LUMEN_SELECTED_PATHS:files}});
}
test("React list preserves Unicode and opaque user input",()=>{
  const view=JSON.parse(command("inspect-text","星河   a <b>"));
  assert.equal(view.lumenView,1);
  assert.equal(view.items[1].copy,"星河 a <b>");
});
test("file context and no-view result",()=>{
  assert.equal(JSON.parse(command("file-list","","/tmp/一.txt\n/tmp/two")).items[1].copy,"two");
  assert.match(command("brief","hello\nworld"),/2 行/);
});
