use crate::protocol::{FRAME_LIMIT, OUTPUT_LIMIT, SOURCE_LIMIT};
use colossus_ports::CodeModeOperation;
use sha2::{Digest, Sha256};
use wasmi::{
    Caller, Config, Engine, Error, Linker, Module, Store, StoreLimits, StoreLimitsBuilder,
};

const REACTOR: &[u8] = include_bytes!("../guest/quickjs-ng.wasm");
const DIGEST: &str = "828d41448acf46984e124903901944f8a2796832022de68efa5935216ac46e86";
const PRELUDE: &str = include_str!("../guest/prelude.js");
const MEMORY_LIMIT: usize = 32 * 1024 * 1024;
// The pinned guest uses ~444M fuel to parse and filter 500 ordinary CSV rows
// using a regex line separator. The limit applies once to the entire cell.
const FUEL_LIMIT: u64 = 512_000_000;

type Exchange = Box<dyn FnMut(CodeModeOperation) -> Result<Vec<u8>, Error>>;

struct Host {
    limits: StoreLimits,
    exchange: Exchange,
}

fn request(
    mut caller: Caller<'_, Host>,
    ptr: u32,
    len: u32,
    dest: u32,
    cap: u32,
) -> Result<u32, Error> {
    if len as usize > FRAME_LIMIT || cap as usize > FRAME_LIMIT {
        return Err(Error::new("code-mode frame limit exceeded"));
    }
    let memory = caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or_else(|| Error::new("code-mode guest memory is unavailable"))?;
    let mut bytes = vec![0; len as usize];
    memory.read(&caller, ptr as usize, &mut bytes)?;
    let operation =
        serde_json::from_slice(&bytes).map_err(|_| Error::new("invalid code-mode operation"))?;
    let reply = (caller.data_mut().exchange)(operation)?;
    if reply.len() > cap as usize {
        return Err(Error::new("code-mode tool response limit exceeded"));
    }
    memory.write(&mut caller, dest as usize, &reply)?;
    Ok(reply.len() as u32)
}

pub(super) fn run(source: &str, exchange: Exchange) -> Result<String, Error> {
    if source.len() > SOURCE_LIMIT || format!("{:x}", Sha256::digest(REACTOR)) != DIGEST {
        return Err(Error::new(
            "invalid code-mode source length or guest digest",
        ));
    }
    let mut config = Config::default();
    config
        .consume_fuel(true)
        .set_max_recursion_depth(512)
        .set_max_stack_height(512 * 1024);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, REACTOR)?;
    let limits = StoreLimitsBuilder::new()
        .memory_size(MEMORY_LIMIT)
        .instances(1)
        .memories(1)
        .tables(1)
        .table_elements(16_384)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(&engine, Host { limits, exchange });
    store.limiter(|host| &mut host.limits);
    store.set_fuel(FUEL_LIMIT)?;
    let mut linker = Linker::new(&engine);
    linker.func_wrap("env", "__rquickjs_host_now_us", || 0.0_f64)?;
    linker.func_wrap("colossus", "request", request)?;
    let instance = linker.instantiate_and_start(&mut store, &module)?;
    let memory = instance
        .get_memory(&store, "memory")
        .ok_or_else(|| Error::new("missing guest memory"))?;
    let input = instance
        .get_typed_func::<(), u32>(&store, "source")?
        .call(&mut store, ())?;
    let quoted = serde_json::to_string(source).map_err(|_| Error::new("invalid source"))?;
    let code = format!("{PRELUDE}({quoted}, globalThis.__codeModeRequest)");
    memory.write(&mut store, input as usize, code.as_bytes())?;
    let status = instance
        .get_typed_func::<u32, i32>(&store, "run")?
        .call(&mut store, code.len() as u32)?;
    if status == 3 {
        return Err(Error::new("unresolved promise with no pending jobs"));
    }
    if status != 0 && status != 1 {
        return Err(Error::new(
            "code-mode cell exceeded a resource or output limit",
        ));
    }
    let len = instance
        .get_typed_func::<(), u32>(&store, "output_size")?
        .call(&mut store, ())? as usize;
    if len > OUTPUT_LIMIT {
        return Err(Error::new("code-mode output limit exceeded"));
    }
    let ptr = instance
        .get_typed_func::<(), u32>(&store, "output")?
        .call(&mut store, ())?;
    let mut bytes = vec![0; len];
    memory.read(&store, ptr as usize, &mut bytes)?;
    let result =
        String::from_utf8(bytes).map_err(|_| Error::new("invalid UTF-8 from code-mode cell"))?;
    if status == 1 {
        return Err(Error::new(result));
    }
    Ok(result)
}
