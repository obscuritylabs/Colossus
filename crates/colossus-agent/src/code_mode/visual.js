// These methods call the ordinary broker with the original tool arguments.
const { code, namespaces } = await tools.describe("@colossus/visual.input");
const scoped = { ...tools };
for (const [namespace, methods] of Object.entries(namespaces)) {
    const bindings = {};
    for (const method of methods) {
        bindings[method] = async (args = {}) => {
            const result = await tools.call(`${namespace}.${method}`, args);
            if (result.exit_code === 0 && typeof result.output === "string") {
                try {
                    return { ...result, data: JSON.parse(result.output) };
                } catch {
                    // Keep the ordinary result if the tool did not return JSON.
                }
            }
            return result;
        };
    }
    scoped[namespace] = Object.freeze(bindings);
}
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const body = new AsyncFunction("tools", "load", "store", '"use strict";\n' + code);
return await body(Object.freeze(scoped), load, store);
