# ArceOS `axtask` 多核运行时任务分配

`axtask` 管理任务的创建、阻塞、唤醒和退出。启用 SMP 后，`axtask` 为任务选择目标 CPU 的运行队列，各核的 `axsched` 调度器从本核队列选出下一个任务。CPU 数量和当前 CPU 编号由 `axhal` 提供。

## 配置

`multitask` 启用下文的任务管理接口，`smp` 启用跨核选队列。启用 `multitask` 时，核内默认使用 FIFO，`sched-rr` 和 `sched-cfs` 可选择其他核内调度策略，并启用抢占。`irq` 提供定时唤醒所需的中断支持。参见 [Cargo features](../modules/axtask/Cargo.toml) 和 [调度器选择](../modules/axtask/src/api.rs)。

## 接口与数据结构

| 接口 | 行为 |
| --- | --- |
| `spawn` / `spawn_raw` | 创建任务并提交。前者使用默认名称和栈大小，后者允许调用者指定两者。 |
| `TaskInner::new` / `spawn_task` | 分开创建和提交任务，便于在首次入队前设置 CPU 掩码。 |
| `TaskInner::set_cpumask` | 直接保存掩码，在下次选核时生效。已入队的任务留在原队列。 |
| `TaskInner::set_prefer_last_cpu(true)` | 提交前开启软亲和性，默认关闭。SMP 下等待队列或定时器唤醒任务时，优先选择上次运行核。若该核已不可用或被掩码排除，则按掩码轮转选核。 |
| `set_current_affinity` | 更新当前任务的掩码。空掩码返回 `false`，原掩码保留。SMP 下，新掩码排除当前 CPU 时触发迁移，任务恢复执行后返回 `true`。 |
| `WaitQueue::notify_one(resched)` | 队列为空时返回 `false`，取出一个任务并尝试唤醒时返回 `true`。`resched` 对重调度的影响见下文。 |
| `join` | 等待任务退出并取得退出码。 |

SMP 下，调用者应确保掩码至少包含一个实际启用的 CPU。通过 `set_cpumask` 写入空掩码会在下次选核时触发断言。非空掩码若只包含未启用的 CPU，轮转选核会持续遍历候选，无法返回。

提交任务的接口返回 `AxTaskRef`，即调度器任务对象的 `Arc` 引用。`TaskInner` 保存任务状态和亲和性掩码 `cpumask`。掩码容量由 `MAX_CPU_NUM` 决定，新任务默认允许在实际启用的全部 CPU 上运行。SMP 下，`switch_to` 在任务开始运行时记录 CPU 编号，供阻塞后选核使用。观察任务的实际执行核时，应在任务体中调用 `this_cpu_id()`。

每个 CPU 初始化自己的 `RUN_QUEUE`，并在 `RUN_QUEUES` 中按 CPU 编号登记该队列。每个 `AxRunQueue` 保存 CPU 编号和受自旋锁保护的本核调度器。参见 [任务结构](../modules/axtask/src/task.rs) 和 [运行队列](../modules/axtask/src/run_queue.rs)。

## 选核与入队

SMP 下，`select_run_queue_index` 递增一个共享原子计数器，对实际 CPU 数取模得到候选编号，跳过掩码未允许的 CPU。`select_run_queue` 用选中的编号从 `RUN_QUEUES` 取队列。这种轮转分配不读取各核运行队列的长度或负载。单核配置直接使用本核运行队列。

### 新任务首次入队

`spawn_task` 读取处于 `Ready` 状态的新任务的掩码，选出目标队列，再调用 `add_task`。目标核下一次执行 `resched` 时，会调用本核调度器的 `pick_next_task` 选择要运行的任务。

### 阻塞任务唤醒

`notify_one` 取出等待任务后，`unblock_one_task` 根据任务掩码重新选核。有效的定时唤醒也走选队列和 `unblock_task` 这条路径。入队前先尝试以原子操作将任务从 `Blocked` 改为 `Ready`，只有转换成功的一方才能入队。SMP 下，任务变为 `Ready` 后还要等旧核清除 `on_cpu` 才能入队。

启用 `preempt` 时，成功唤醒并入队到本核，且传入 `resched=true`，会设置本核的待抢占标志。远端入队时，这条路径不发送核间中断（IPI）。任务要等目标核下一次调度时才有机会运行。

### 当前任务修改亲和性

`set_current_affinity` 更新掩码后，如果当前 CPU 仍在允许范围内，任务继续执行。SMP 下，如果新掩码排除了当前 CPU，`migrate_current` 将原任务标为 `Ready` 并切换到迁移任务。迁移任务通过 `migrate_entry` 重新选核，将原任务放入目标队列。原任务恢复执行时，接口检查当前 CPU 是否符合新掩码。参见 [亲和性接口](../modules/axtask/src/api.rs)、[等待队列](../modules/axtask/src/wait_queue.rs) 和 [定时唤醒](../modules/axtask/src/timers.rs)。

## 使用约束与示例

选核前，各目标 CPU 的运行队列应已初始化。

以 `spawn_task` 为例，`NoPreemptIrqSave` 保护调用核的中断与抢占状态，运行队列内的自旋锁串行化多核对同一个调度器的访问。

以下代码在双核系统上创建一个只允许在 CPU 1 上运行的任务。掩码在 `spawn_task` 之前设置，使它在首次选核时生效。

```rust
use axstd::os::arceos::modules::{axconfig, axhal, axtask};

let task = axtask::TaskInner::new(
    || assert_eq!(axhal::percpu::this_cpu_id(), 1),
    "pinned-1".into(),
    axconfig::TASK_STACK_SIZE,
);
task.set_cpumask(axtask::AxCpuMask::one_shot(1));
assert_eq!(axtask::spawn_task(task).join(), Some(0));
```

运行完整的双核示例时，构建参数使用 `A=examples/axtask-repro ARCH=riscv64 SMP=2 LOG=debug`。同一个任务的 `on run_queue X` 日志记录入队目标，`running_cpu=X` 日志记录实际执行核。参见 [双核示例](../examples/axtask-repro/src/main.rs)。
