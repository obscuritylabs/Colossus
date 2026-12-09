//! Repeatable local protocol benchmark using the real CLI and a scripted loopback provider.
//! Run on a host with the restricted Code Mode worker and loopback networking available.
//! Set COLOSSUS_CODE_MODE_MEASUREMENT_SAMPLES to 1–30 to override the five samples per case.
//! COLOSSUS_CODE_MODE_BENCHMARK_BINARY can select an installed or independently staged CLI.
//! `cargo test --locked -p colossus-cli --test approval_smoke code_mode::measurements::record_code_mode_beta_measurements -- --ignored --exact --nocapture`

use super::*;
use colossus_contracts::ToolInterface;
use serde::Serialize;
use std::collections::HashSet;

const LOOKUP: (&str, &str) = ("lookup.txt", "lookup-result-87");
const BATCH: [(&str, &str); 3] = [
    ("alpha.txt", "alpha-result-39"),
    ("beta.txt", "beta-result-53"),
    ("gamma.txt", "gamma-result-21"),
];
const PAGES: [(&str, &str); 3] = [
    ("page-start.json", "page-item-11"),
    ("page-next-a17.json", "page-item-67"),
    ("page-next-b43.json", "page-item-91"),
];
const WRITE_PATH: &str = "measurement-written.txt";
const WRITE_TEXT: &str = "conditional fixture output";
const DONE: &str = "fixture task succeeded";

#[derive(Clone, Copy)]
enum Workload {
    Lookup,
    Batch,
    Pagination,
    ConditionalWrite(bool),
}

impl Workload {
    fn name(self) -> &'static str {
        match self {
            Self::Lookup => "lookup",
            Self::Batch => "batched_reads",
            Self::Pagination => "dependent_pagination",
            Self::ConditionalWrite(true) => "conditional_write_enabled",
            Self::ConditionalWrite(false) => "conditional_write_disabled",
        }
    }

    fn use_cell(self, interface: ToolInterface) -> bool {
        match interface {
            ToolInterface::Direct => false,
            ToolInterface::Hybrid => matches!(self, Self::Pagination | Self::ConditionalWrite(_)),
            ToolInterface::CodeOnly => true,
            ToolInterface::WorkspaceOnly => unreachable!("this suite measures the tool catalog"),
        }
    }

    fn turns(self, use_cell: bool) -> usize {
        match (use_cell, self) {
            (false, Self::Pagination) => PAGES.len() + 1,
            (false, Self::ConditionalWrite(true)) => 3,
            _ => 2,
        }
    }

    fn files(self, root: &Path) {
        let write = |(path, content): (&str, &str)| {
            fs::write(root.join(path), content).expect("write isolated fixture");
        };
        match self {
            Self::Lookup => write(LOOKUP),
            Self::Batch => BATCH.into_iter().for_each(write),
            Self::Pagination => {
                for (index, (path, item)) in PAGES.iter().enumerate() {
                    let next = PAGES.get(index + 1).map(|(path, _)| path);
                    write((path, &json!({"item":item, "next":next}).to_string()));
                }
            }
            Self::ConditionalWrite(write_enabled) => {
                write((
                    "condition.txt",
                    if write_enabled { "enabled" } else { "disabled" },
                ));
            }
        }
    }

    fn source(self) -> &'static str {
        match self {
            Self::Lookup => {
                r#"return (await tools.call("filesystem.read", {path:"lookup.txt"})).output;"#
            }
            Self::Batch => {
                r#"
                const items = [];
                for (const path of ["alpha.txt", "beta.txt", "gamma.txt"]) {
                    items.push((await tools.call("filesystem.read", {path})).output);
                }
                return items;
            "#
            }
            Self::Pagination => {
                r#"
                const items = [];
                let path = "page-start.json";
                while (path !== null) {
                    const {output} = await tools.call("filesystem.read", {path});
                    const page = JSON.parse(output);
                    items.push(page.item);
                    path = page.next;
                }
                return items;
            "#
            }
            Self::ConditionalWrite(_) => {
                r#"
                const {output} = await tools.call("filesystem.read", {path:"condition.txt"});
                if (output === "enabled") {
                    await tools.call("filesystem.write", {
                        path:"measurement-written.txt", content:"conditional fixture output", mode:"create"
                    });
                    return "write-performed";
                }
                return "write-skipped";
            "#
            }
        }
    }

    fn reply_for_cell(self, turn: usize, request: &Value) -> Value {
        if turn == 0 {
            return cell_call("measurement-cell", self.source());
        }
        let content = result_text(request, "measurement-cell");
        let expected: Vec<_> = match self {
            Self::Lookup => vec![LOOKUP.1],
            Self::Batch => BATCH.into_iter().map(|(_, item)| item).collect(),
            Self::Pagination => PAGES.into_iter().map(|(_, item)| item).collect(),
            Self::ConditionalWrite(true) => vec!["write-performed"],
            Self::ConditionalWrite(false) => vec!["write-skipped"],
        };
        for value in expected {
            assert!(content.contains(value), "expected {value:?} in {content:?}");
        }
        provider_answer(DONE)
    }

    fn reply_for_direct_tools(self, turn: usize, request: &Value) -> Value {
        match (self, turn) {
            (Self::Lookup, 0) => read_file("lookup", LOOKUP.0),
            (Self::Lookup, _) => {
                assert!(result_text(request, "lookup").contains(LOOKUP.1));
                provider_answer(DONE)
            }
            (Self::Batch, 0) => provider_calls(
                BATCH
                    .iter()
                    .enumerate()
                    .map(|(index, (path, _))| {
                        function_call(
                            index,
                            &format!("batch-{index}"),
                            "filesystem_read",
                            json!({"path":path}),
                        )
                    })
                    .collect(),
            ),
            (Self::Batch, _) => {
                for (index, &(_, content)) in BATCH.iter().enumerate() {
                    assert!(result_text(request, &format!("batch-{index}")).contains(content));
                }
                provider_answer(DONE)
            }
            (Self::Pagination, 0) => read_file("page-0", PAGES[0].0),
            (Self::Pagination, page) => {
                let observation = result_text(request, &format!("page-{}", page - 1));
                assert!(observation.contains(PAGES[page - 1].1), "{observation}");
                let next = PAGES
                    .iter()
                    .skip(page)
                    .find(|(path, _)| observation.contains(*path));
                match next {
                    Some((next, _)) => read_file(&format!("page-{page}"), next),
                    None if page == PAGES.len() => provider_answer(DONE),
                    None => panic!("page {page} omitted its successor: {observation}"),
                }
            }
            (Self::ConditionalWrite(_), 0) => read_file("condition", "condition.txt"),
            (Self::ConditionalWrite(write_enabled), 1) => {
                let observation = result_text(request, "condition");
                let enabled = observation.contains("enabled");
                assert_eq!(enabled, write_enabled);
                if enabled {
                    provider_calls(vec![function_call(
                        0,
                        "write",
                        "filesystem_write",
                        json!({"path":WRITE_PATH, "content":WRITE_TEXT, "mode":"create"}),
                    )])
                } else {
                    assert!(observation.contains("disabled"));
                    provider_answer(DONE)
                }
            }
            (Self::ConditionalWrite(true), 2) => {
                assert!(result_text(request, "write").contains(WRITE_PATH));
                provider_answer(DONE)
            }
            _ => panic!("unexpected provider turn {turn} for {}", self.name()),
        }
    }

    fn verify_files(self, root: &Path) {
        let output = root.join(WRITE_PATH);
        if matches!(self, Self::ConditionalWrite(true)) {
            assert_eq!(
                fs::read_to_string(output).expect("approved write"),
                WRITE_TEXT
            );
        } else {
            assert!(
                !output.exists(),
                "the fixture performed an unexpected write"
            );
        }
    }
}

fn read_file(id: &str, path: &str) -> Value {
    provider_calls(vec![function_call(
        0,
        id,
        "filesystem_read",
        json!({"path":path}),
    )])
}

fn result_text(request: &Value, call_id: &str) -> String {
    let messages = request["messages"].as_array().expect("model messages");
    let message = messages
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == call_id)
        .unwrap_or_else(|| panic!("provider did not receive tool result {call_id}"));
    message["content"]
        .as_str()
        .map_or_else(|| message["content"].to_string(), str::to_owned)
}

fn check_catalog(request: &Value, interface: ToolInterface) {
    let tools = request["tools"].as_array().expect("published tool catalog");
    let offers = |name| tools.iter().any(|tool| tool["function"]["name"] == name);
    match interface {
        ToolInterface::Direct => assert!(offers("filesystem_read") && !offers("code_exec")),
        ToolInterface::Hybrid => assert!(offers("filesystem_read") && offers("code_exec")),
        ToolInterface::CodeOnly => only_cell_tool(request),
        ToolInterface::WorkspaceOnly => unreachable!("this suite measures the tool catalog"),
    }
}

#[derive(Serialize)]
struct Sample {
    provider_rounds: usize,
    wall_ms: f64,
    cold_start_ms: f64,
    peak_rss_kib: Option<u64>,
    process_tree_peak_rss_kib: Option<u64>,
}

fn run_sample(binary: &Path, workload: Workload, interface: ToolInterface) -> Sample {
    let directory = tempdir().expect("isolated measurement workspace");
    let root = directory.path();
    workload.files(root);
    let use_cell = workload.use_cell(interface);
    let turns = workload.turns(use_cell);
    let (origin, provider) = scripted_provider(turns, move |turn, request| {
        check_catalog(request, interface);
        if use_cell {
            workload.reply_for_cell(turn, request)
        } else {
            workload.reply_for_direct_tools(turn, request)
        }
    });
    let config = workspace_tool_config(root, &origin);
    let mut cli = command(binary, &config);
    cli.current_dir(root)
        .args([
            "--tool-interface",
            interface.as_str(),
            "--approval-mode",
            "ask",
            "run",
            "Run the local measurement fixture.",
            "--max-turns",
            "4",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut child = cli.spawn().expect("measurement CLI");
    let memory = proc_memory_sampler(child.id());
    child
        .stdin
        .take()
        .expect("approval input")
        .write_all(b"yes\n")
        .expect("fixture approval");
    let output = child.wait_with_output().expect("measurement CLI result");
    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
    let memory = memory.map_or_else(MemoryPeaks::default, |(finished, sampler)| {
        let _ = finished.send(());
        sampler.join().expect("memory sampler")
    });
    let result: Value = successful_json(&output);
    assert_eq!(result["output"], DONE);
    workload.verify_files(root);
    let requests = provider.join().expect("fixture provider rounds");
    let cold_start_ms = requests[0].received.duration_since(started).as_secs_f64() * 1000.0;
    Sample {
        provider_rounds: requests.len(),
        wall_ms,
        cold_start_ms,
        peak_rss_kib: memory.cli_kib,
        process_tree_peak_rss_kib: memory.tree_kib,
    }
}

#[derive(Default)]
struct MemoryPeaks {
    cli_kib: Option<u64>,
    tree_kib: Option<u64>,
}

type MemorySampler = (mpsc::Sender<()>, thread::JoinHandle<MemoryPeaks>);

fn proc_value_kib(contents: &str, field: &str) -> Option<u64> {
    contents.lines().find_map(|line| {
        let kib = line.strip_prefix(field)?.split_whitespace().next()?;
        kib.parse::<u64>().ok().filter(|value| *value > 0)
    })
}

fn process_tree_rss_kib(root: u32, root_rss: u64) -> u64 {
    let mut pending = vec![root];
    let mut visited = HashSet::from([root]);
    let mut total = root_rss;
    while let Some(pid) = pending.pop() {
        let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        // The CLI can spawn a code worker from any runtime thread.
        for task in tasks.flatten() {
            let Ok(children) = fs::read_to_string(task.path().join("children")) else {
                continue;
            };
            for child in children
                .split_whitespace()
                .filter_map(|id| id.parse::<u32>().ok())
            {
                if visited.insert(child) {
                    pending.push(child);
                    if let Ok(status) = fs::read_to_string(format!("/proc/{child}/status"))
                        && let Some(rss) = proc_value_kib(&status, "VmRSS:")
                    {
                        total += rss;
                    }
                }
            }
        }
    }
    total
}

fn proc_memory_sampler(pid: u32) -> Option<MemorySampler> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let (finished, receive) = mpsc::channel();
    let sampler = thread::spawn(move || {
        let status_path = format!("/proc/{pid}/status");
        let mut peaks = MemoryPeaks::default();
        loop {
            if let Ok(status) = fs::read_to_string(&status_path) {
                peaks.cli_kib = peaks.cli_kib.max(proc_value_kib(&status, "VmHWM:"));
                if let Some(root_rss) = proc_value_kib(&status, "VmRSS:") {
                    let tree_rss = process_tree_rss_kib(pid, root_rss);
                    peaks.tree_kib = peaks.tree_kib.max(Some(tree_rss));
                }
            }
            if receive.recv_timeout(Duration::from_millis(5))
                != Err(mpsc::RecvTimeoutError::Timeout)
            {
                return peaks;
            }
        }
    });
    Some((finished, sampler))
}

fn percentiles(samples: &[Sample], metric: impl Fn(&Sample) -> f64) -> Value {
    let mut values = samples.iter().map(metric).collect::<Vec<_>>();
    values.sort_by(f64::total_cmp);
    let at = |percent: usize| values[(values.len() * percent).div_ceil(100) - 1];
    json!({"p50":at(50), "p95":at(95)})
}

#[test]
#[ignore = "opt-in local measurement with separate fixture processes for each sample"]
fn record_code_mode_beta_measurements() {
    let binary = std::env::var_os("COLOSSUS_CODE_MODE_BENCHMARK_BINARY");
    let staged_cli = binary.is_some();
    let binary = fs::canonicalize(
        binary
            .as_deref()
            .unwrap_or_else(|| std::ffi::OsStr::new(env!("CARGO_BIN_EXE_colossus"))),
    )
    .expect("resolve CLI used by the measurement");
    let sample_count = std::env::var("COLOSSUS_CODE_MODE_MEASUREMENT_SAMPLES").map_or(5, |value| {
        value
            .parse::<usize>()
            .expect("positive fixture sample count")
    });
    assert!((1..=30).contains(&sample_count));
    let mut results = Vec::new();
    for workload in [
        Workload::Lookup,
        Workload::Batch,
        Workload::Pagination,
        Workload::ConditionalWrite(true),
        Workload::ConditionalWrite(false),
    ] {
        for interface in ToolInterface::DEFAULT_ALLOWED {
            let samples = (0..sample_count)
                .map(|_| run_sample(&binary, workload, interface))
                .collect::<Vec<_>>();
            results.push(json!({
                "task":workload.name(),
                "interface":interface.as_str(),
                "fixture_selected_route":if workload.use_cell(interface) { "code_cell" } else { "direct_calls" },
                "provider_rounds":samples[0].provider_rounds,
                "wall_ms":percentiles(&samples, |sample| sample.wall_ms),
                "cold_start_ms":percentiles(&samples, |sample| sample.cold_start_ms),
                "peak_rss_kib":samples.iter().filter_map(|sample| sample.peak_rss_kib).max(),
                "process_tree_peak_rss_kib":samples.iter().filter_map(|sample| sample.process_tree_peak_rss_kib).max(),
                "successes":samples.len(),
                "samples":samples
            }));
        }
    }
    println!("{}", serde_json::to_string_pretty(&json!({
        "fixture":"CLI Code Mode with a loopback OpenAI-compatible SSE endpoint",
        "host":format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
            "cli":if staged_cli { "operator-supplied binary" } else { "Cargo-built test binary" },
        "sample_count_per_task_and_interface":sample_count,
        "cold_start":"process spawn to the first provider HTTP request in a fresh process and workspace, using ambient OS caches",
            "peak_rss":"Linux /proc VmHWM of the CLI process sampled at 5 ms polling intervals. Null when unavailable.",
            "process_tree_peak_rss":"Maximum over 5 ms polls of a single traversal's sum of Linux VmRSS for the CLI and its current descendants. Shared pages may count in each process. Null when unavailable.",
        "provider_cost_usd":0,
        "provider_cost_scope":"scripted responses with no inference; real-provider model choices, cost, and latency are unmeasured",
        "results":results,
    })).expect("serialize fixture measurements"));
}
