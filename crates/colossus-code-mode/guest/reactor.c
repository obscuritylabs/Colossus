/* Source-only QuickJS reactor. Each Wasm instance executes exactly one cell. */
#include "quickjs.h"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

__attribute__((import_module("colossus"), import_name("request")))
extern int broker_request(const char *request, int length, char *reply, int capacity);

#define LIMIT (1024 * 1024)
static char input[LIMIT + 1], reply[LIMIT + 1], output[64 * 1024 + 1];
static int output_size;

// QuickJS defaults to a zero-size hook for unknown freestanding targets. Wire
// the linked wasi-libc allocator's actual size into JS_SetMemoryLimit accounting.
extern size_t malloc_usable_size(void *ptr);
static void *heap_calloc(void *opaque, size_t n, size_t size) { return calloc(n, size); }
static void *heap_malloc(void *opaque, size_t size) { return malloc(size); }
static void heap_free(void *opaque, void *ptr) { free(ptr); }
static void *heap_realloc(void *opaque, void *ptr, size_t size) { return realloc(ptr, size); }
static size_t heap_size(const void *ptr) { return malloc_usable_size((void *)ptr); }
static const JSMallocFunctions heap = {heap_calloc, heap_malloc, heap_free, heap_realloc, heap_size};

__attribute__((export_name("source"))) char *source(void) { return input; }
__attribute__((export_name("output"))) char *output_pointer(void) { return output; }
__attribute__((export_name("output_size"))) int result_size(void) { return output_size; }

static JSValue request(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    size_t size = 0;
    if (argc != 1 || !JS_IsString(argv[0])) return JS_ThrowTypeError(ctx, "invalid request");
    const char *text = JS_ToCStringLen(ctx, &size, argv[0]);
    if (!text) return JS_EXCEPTION;
    if (size > LIMIT) {
        JS_FreeCString(ctx, text);
        return JS_ThrowRangeError(ctx, "request is too large");
    }
    int length = broker_request(text, size, reply, LIMIT);
    JS_FreeCString(ctx, text);
    if (length < 0 || length > LIMIT) return JS_ThrowInternalError(ctx, "invalid host reply");
    reply[length] = 0;
    return JS_ParseJSON(ctx, reply, length, "<tool reply>");
}

static int capture(JSContext *ctx, JSValue value, int status) {
    size_t size = 0;
    const char *text = JS_ToCStringLen(ctx, &size, value);
    if (!text || size > sizeof(output) - 1) return 2;
    memcpy(output, text, size);
    output_size = size;
    JS_FreeCString(ctx, text);
    return status;
}

__attribute__((export_name("run"))) int run(int length) {
    if (length < 0 || length > LIMIT) return 2;
    input[length] = 0;
    JSRuntime *rt = JS_NewRuntime2(&heap, NULL);
    if (!rt) return 2;
    JS_SetMemoryLimit(rt, 24 * 1024 * 1024);
    JS_SetMaxStackSize(rt, 128 * 1024);
    JSContext *ctx = JS_NewContext(rt);
    if (!ctx) return 2;
    JSValue global = JS_GetGlobalObject(ctx);
    if (JS_SetPropertyStr(ctx, global, "__codeModeRequest",
                          JS_NewCFunction(ctx, request, "__codeModeRequest", 1)) < 0) return 2;
    JSValue promise = JS_Eval(ctx, input, length, "<code cell>", JS_EVAL_TYPE_GLOBAL);
    if (JS_IsException(promise)) return capture(ctx, JS_GetException(ctx), 1);
    while (JS_PromiseState(ctx, promise) == JS_PROMISE_PENDING) {
        JSContext *job_ctx = NULL;
        int jobs = JS_ExecutePendingJob(rt, &job_ctx);
        if (jobs < 0) return capture(ctx, JS_GetException(job_ctx), 1);
        if (jobs == 0) return 3;
    }
    JSPromiseStateEnum state = JS_PromiseState(ctx, promise);
    if (state != JS_PROMISE_FULFILLED && state != JS_PROMISE_REJECTED) return 2;
    return capture(ctx, JS_PromiseResult(ctx, promise), state == JS_PROMISE_REJECTED ? 1 : 0);
}
