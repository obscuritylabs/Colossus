// This driver runs in the existing JS evaluator. Only the run owner interprets
// the reserved operations; user source is never interpolated into this script.
const input = await tools.call("@colossus/workspace.input", {});
const workspace = Object.freeze({
    exec: options => tools.call("@colossus/workspace.exec", options),
    readText: path => tools.call("@colossus/workspace.readText", { path }),
    writeText: (path, content, mode = "create") =>
        tools.call("@colossus/workspace.writeText", { path, content, mode }),
});
if (typeof input !== "string") return await workspace.exec(input);
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const body = new AsyncFunction("workspace", "tools", "load", "store", '"use strict";\n' + input);
return await body(workspace, tools, load, store);
