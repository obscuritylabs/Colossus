(async function (source, exchange) {
    "use strict";
    delete globalThis.__codeModeRequest;
    const request = async (operation) => {
        const reply = exchange(JSON.stringify(operation));
        if (!reply.ok) throw new Error(reply.message);
        return reply.value;
    };
    const tools = Object.freeze({
        search: (query) => request({op: "search", query}),
        describe: (name) => request({op: "describe", name}),
        call: (name, args) => request({op: "call", name, arguments: args}),
    });
    const load = (key) => request({op: "load", key});
    const store = (key, value) => request({op: "store", key, value});
    const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
    const body = new AsyncFunction("tools", "load", "store", '"use strict";\n' + source);
    const value = await body(tools, load, store);
    if (value === undefined) return "";
    if (typeof value === "string") return value;
    const output = JSON.stringify(value);
    if (output === undefined) throw new TypeError("Return a JSON value or string");
    return output;
})
