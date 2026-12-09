// This driver runs in the existing JS evaluator. Only the run owner interprets
// the reserved operations; user source is never interpolated into this script.
const input = await tools.call("@colossus/workspace.input", {});
const workspace = Object.freeze({
    exec: options => tools.call("@colossus/workspace.exec", options),
    readText: path => tools.call("@colossus/workspace.readText", { path }),
    writeText: (path, content, mode = "create") => {
        if (typeof content !== "string") throw new TypeError("workspace.writeText requires complete text");
        return tools.call("@colossus/workspace.writeText", { path, content, mode });
    },
    importFile: (from, to, mode = "create") => tools.call("@colossus/workspace.importFile", { from, to, mode }),
    exportFile: (from, to, mode = "create") => tools.call("@colossus/workspace.exportFile", { from, to, mode }),
    ...(typeof input === "string" ? {} : { inputs: Object.freeze(input.inputs) }),
});
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const source = typeof input === "string" ? input : input.code;
const body = new AsyncFunction("workspace", "tools", "load", "store", '"use strict";\n' + source);
return await body(workspace, tools, load, store);
