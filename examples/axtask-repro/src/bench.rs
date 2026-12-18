use super::{axconfig, axhal, axtask, println};
use axhal::{percpu::this_cpu_id, time::monotonic_time_nanos};
use axtask::{AxCpuMask, TaskInner, WaitQueue};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const ROUNDS: usize = 100;
static WAIT: WaitQueue = WaitQueue::new();
static SENT: AtomicU64 = AtomicU64::new(0);

pub fn run() {
    static STOP: AtomicBool = AtomicBool::new(false);
    println!("[bench] ticks_per_sec={}", axconfig::TICKS_PER_SEC);
    assert!(axtask::set_current_affinity(AxCpuMask::one_shot(0)));
    for start in 0..2 {
        measure("round-robin", start, false, false);
        measure("prefer-last", start, true, false);
    }
    measure("pinned-0", 0, false, true);
    measure("pinned-1", 1, false, true);

    // Keep CPU 1 scheduling instead of waiting for an interrupt in idle.
    let helper = TaskInner::new(
        || {
            while !STOP.load(Ordering::Acquire) {
                axtask::yield_now();
            }
        },
        "yield-loop".into(),
        axconfig::TASK_STACK_SIZE,
    );
    helper.set_cpumask(AxCpuMask::one_shot(1));
    let helper = axtask::spawn_task(helper);
    measure("pinned-1-yield", 1, false, true);
    STOP.store(true, Ordering::Release);
    assert_eq!(helper.join(), Some(0));
}

fn measure(name: &'static str, start: usize, prefer_last: bool, pinned: bool) {
    let mut worker = TaskInner::new(
        move || {
            let start_cpu = this_cpu_id();
            assert_eq!(start_cpu, start);
            if !pinned {
                // Both policies may use either CPU after the controlled first placement.
                let mut mask = AxCpuMask::one_shot(0);
                mask.set(1, true);
                assert!(axtask::set_current_affinity(mask));
            }
            let mut previous = start_cpu;
            let mut migrations = 0;
            let mut total_ns = 0;
            let mut cpu1_runs = 0;
            for _ in 0..ROUNDS {
                WAIT.wait();
                let now = monotonic_time_nanos();
                total_ns += now - SENT.load(Ordering::Acquire);
                let current = this_cpu_id();
                if pinned || prefer_last {
                    assert_eq!(current, start);
                }
                migrations += usize::from(current != previous);
                cpu1_runs += current;
                previous = current;
            }
            println!(
                "[bench] {name} start_cpu={start_cpu} rounds={ROUNDS} cpu1_runs={cpu1_runs} migrations={migrations} avg_ns={}",
                total_ns / ROUNDS as u64
            );
        },
        name.into(),
        axconfig::TASK_STACK_SIZE,
    );
    worker.set_cpumask(AxCpuMask::one_shot(start));
    worker.set_prefer_last_cpu(prefer_last);
    let worker = axtask::spawn_task(worker);
    for _ in 0..ROUNDS {
        while WAIT.is_empty() {
            axtask::yield_now();
        }
        SENT.store(monotonic_time_nanos(), Ordering::Release);
        assert!(WAIT.notify_one(false));
    }
    assert_eq!(worker.join(), Some(0));
}
