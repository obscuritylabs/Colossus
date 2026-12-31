//! Independent cleanup survives cancellation and loss of the caller’s Tokio runtime.
use super::{Arc, AtomicBool, MacosBrowserCleanupOwner, Ordering};
use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
    thread,
    time::Duration,
};

struct Keeper {
    owners: Mutex<VecDeque<Arc<dyn MacosBrowserCleanupOwner>>>,
    running: AtomicBool,
}
static KEEPER: OnceLock<Keeper> = OnceLock::new();

fn keeper() -> &'static Keeper {
    KEEPER.get_or_init(|| Keeper {
        owners: Mutex::new(VecDeque::new()),
        running: AtomicBool::new(false),
    })
}

pub(super) fn retain(owner: Arc<dyn MacosBrowserCleanupOwner>) {
    let keeper = keeper();
    keeper
        .owners
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push_back(owner);
    if keeper
        .running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    if thread::Builder::new()
        .name("colossus-mac-browser-cleanup".into())
        .spawn(move || retry(keeper))
        .is_err()
    {
        // A failed thread spawn never drops the process-static owner.
        keeper.running.store(false, Ordering::Release);
    }
}

fn retry(keeper: &'static Keeper) {
    let runtime = loop {
        match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => break runtime,
            Err(_) => thread::sleep(Duration::from_secs(1)),
        }
    };
    loop {
        let owner = keeper
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front();
        if let Some(owner) = owner {
            if runtime.block_on(owner.shutdown()).is_err() {
                keeper
                    .owners
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push_back(owner);
                thread::sleep(Duration::from_secs(1));
            }
            continue;
        }
        keeper.running.store(false, Ordering::Release);
        if keeper
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
            || keeper
                .running
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
    }
}
