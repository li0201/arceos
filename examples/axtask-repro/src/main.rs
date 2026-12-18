#![no_std]
#![no_main]

use axstd::os::arceos::modules::{axconfig, axhal, axtask};
use axstd::{format, println};
use core::sync::atomic::{AtomicBool, Ordering};

static ALL_TASKS_ENQUEUED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "bench")]
mod bench;

#[unsafe(no_mangle)]
fn main() {
    let cpu_count = axhal::cpu_num();
    println!("[repro] cpu_count={cpu_count}");
    assert_eq!(cpu_count, 2, "run this example with SMP=2");

    let tasks: [_; 4] = core::array::from_fn(|index| {
        let name = format!("free-{index}");
        axtask::spawn_raw(
            move || {
                // Keep task exits from waking the GC tasks during the placement sample.
                while !ALL_TASKS_ENQUEUED.load(Ordering::Acquire) {
                    axtask::yield_now();
                }
                let cpu = axhal::percpu::this_cpu_id();
                println!("[repro] free-{index} running_cpu={cpu}");
            },
            name,
            axconfig::TASK_STACK_SIZE,
        )
    });
    ALL_TASKS_ENQUEUED.store(true, Ordering::Release);

    for task in tasks {
        assert_eq!(task.join(), Some(0));
    }

    let pinned = axtask::TaskInner::new(
        || {
            let cpu = axhal::percpu::this_cpu_id();
            println!("[repro] pinned-1 running_cpu={cpu}");
            assert_eq!(cpu, 1, "the task must execute on CPU 1");
        },
        "pinned-1".into(),
        axconfig::TASK_STACK_SIZE,
    );
    pinned.set_cpumask(axtask::AxCpuMask::one_shot(1));
    assert_eq!(axtask::spawn_task(pinned).join(), Some(0));

    test_affinity();
    println!("[repro] PASS");
    #[cfg(feature = "bench")]
    bench::run();
}

fn test_affinity() {
    use axhal::percpu::this_cpu_id;
    use axtask::{AxCpuMask, WaitQueue};

    static WAIT: WaitQueue = WaitQueue::new();
    let mut task = axtask::TaskInner::new(
        || {
            assert_eq!(this_cpu_id(), 0);
            assert!(!axtask::set_current_affinity(AxCpuMask::new()));
            assert_eq!(axtask::current().cpumask(), AxCpuMask::one_shot(0));
            WAIT.wait();
            assert_eq!(this_cpu_id(), 1);
            println!("[repro] wakeup 0 -> 1");

            assert!(axtask::set_current_affinity(AxCpuMask::one_shot(0)));
            assert_eq!(this_cpu_id(), 0);
            println!("[repro] migration 1 -> 0");
        },
        "affinity".into(),
        axconfig::TASK_STACK_SIZE,
    );
    task.set_prefer_last_cpu(true);
    task.set_cpumask(axtask::AxCpuMask::one_shot(0));
    let task = axtask::spawn_task(task);
    while WAIT.is_empty() {
        axtask::yield_now();
    }
    task.set_cpumask(AxCpuMask::one_shot(1));
    assert!(WAIT.notify_one(true));
    assert_eq!(task.join(), Some(0));
}
