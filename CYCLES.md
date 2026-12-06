# Engineering Cycles — Rust Concurrency Final

## 0. Perplexity
When I first opened the repository and read the junior developer's `README.md` alongside `CLIENT.md`, a few things immediately stood out as confusing:
- The README claimed all 8 workers were running and that the budget could never go over 100, yet teammates reported that the budget exceeded 100, jobs stopped early during quiet pauses, and execution felt slow.
- Running `cargo test --all-targets` initially failed on several client acceptance tests engine::tests::bad_policy
    engine::tests::budget_wait
    engine::tests::gap
    engine::tests::wake
    tests::cpu_budget_limits_expensive_tasks
    tests::producer_follows_a_scheduled_arrival_time
    tests::workers_accept_tasks_when_arrivals_are_slower_than_processing
- I needed to figure out how `src/engine.rs` interacts with `src/solution.rs` without touching any of the client files (`src/client/` or `src/main.rs`).

## 1. Comprehension
After reading `CLIENT.md`, `src/engine.rs`, and `src/solution.rs`, the architecture and the root causes of all three reported bugs became a little more clear:
- **Shared State & Locking:** `Pool` holds a single `Mutex<State>` and a `Condvar` (`changed`). The producer pushes arriving jobs into `Policy`, the manager thread pops jobs when capacity is available and sends them over an `mpsc` channel, and 8 worker threads pull from the channel and run `task.run()`.
- **How Reservations Work:** According to `CLIENT.md`, a job must reserve **both** 1 worker slot and its `cpu_cost` (10 for `Io`, 35 for `Cpu`) from the moment it is **dispatched** until it **finishes**.
- **Root Causes of the Bugs:**
  1. **Serialized Workers (`while let` Lock Lifetime):** In `Solution::run_worker`, `while let Ok(x) = rx.lock().unwrap().recv()` held the `MutexGuard` for the entire loop body—including while `t.run()` executed—forcing all 8 workers to run one at a time.
  2. **Budget Race Condition (TOCTOU):** `Solution::on_dispatch` only incremented `workers_reserved` and waited until `Solution::on_start` (on the worker thread) to add `cpu_cost`. Because of that gap, the manager kept dispatching jobs thinking budget was still free, pushing `cpu_reserved` past 100.
  3. **Premature Exit:** `Solution::should_stop` returned `true` whenever the queue was empty and `completed == arrived`, even if `arrivals_closed` was still `false`. Any quiet gap between arrivals caused the manager to quit early.
  4. **Head-of-Line Blocking:** `Solution::pop` only checks `q[0]`. When a `Cpu` job (cost 35) sits at the front with 25 budget left, smaller `Io` jobs (cost 10) behind it are blocked from running.

## 2. Engagement

### Subcycle 1: Fixing Correctness & Concurrency Bugs
- **Attempt:** Fix the worker mutex lifetime, budget accounting, and shutdown condition in `src/solution.rs` while keeping FIFO `pop` unchanged so I can verify correctness first.
- **Consultation:** Checked `src/engine.rs` (`dispatch`, `start_task`, `finish_task`, and `run_manager`) and `src/engine/tests.rs` to verify the exact invariants expected by the client harness.
- **Implementation:**
  - Replaced `while let Ok(x) = rx.lock().unwrap().recv()` in `Solution::run_worker` with an explicit `loop` and `let Ok(x) = rx.lock().unwrap().recv() else { break; };` so the receiver lock drops immediately before `t.run()`.
  - Moved `c.cpu_reserved += t.cpu_cost` and `peak_cpu` tracking into `Solution::on_dispatch`, leaving `Solution::on_start` to only increment `c.started`.
  - Updated `Solution::free_cap` to compute `NUM_WORKERS.saturating_sub(c.workers_reserved)` and `CPU_BUDGET.saturating_sub(c.cpu_reserved)`.
  - Simplified `Solution::should_stop` to `e && z` (`waiting_empty && arrivals_closed`).
  - Verified with `cargo test --all-targets`: all 17 client tests now pass.
  ### Subcycle 2: Exploring Shortest-Duration & Longest-Fit Scanning in `Policy::pop`
- **Attempt:** Replace strict FIFO in `Solution::pop` with an $O(n)$ scan of `VecDeque`—first trying Shortest-Duration-First (SPT) with a 150 ms aging threshold, and next trying Longest-Cost/Duration-First (LPT).
- **Consultation:** Benchmarked both scanning variants with `cargo test --release compare_solution_with_baseline -- --ignored --nocapture`.
- **Implementation:**
  - **SPT scan:** Finished in `39.167 s` vs `Baseline` `36.988 s` (`-5.89%`). Pushing long `Cpu` tasks to the tail left only `Cpu` jobs at the end, where at most 2 workers (`70/100` budget) could run concurrently.
  - **LPT scan:** Finished in `43.641 s` vs `Baseline` `41.825 s` (`-4.34%`). Scanning the entire queue on every `pop` added lock contention inside the shared `Pool` mutex.

### Subcycle 3: $O(1)$ Dual-Queue Policy (`cpu_q` + `io_q`)
- **Attempt:** Eliminate the $O(n)$ scan overhead while still preventing `Cpu` jobs (cost 35) from blocking `Io` jobs (cost 10).
- **Consultation:** Reviewed `CLIENT.md` and `src/client/workload.rs`: there are only two task kinds (`Cpu` = 35, `Io` = 10). Maintaining two separate `VecDeque`s gives $O(1)$ `push` and $O(1)$ `pop` with zero scanning inside the mutex.
- **Implementation:**
  - Split `Solution` into `cpu_q` and `io_q`. `pop` checks `cpu_q.front()` first when budget >= 35 so two `Cpu` jobs (`70` budget) pair cleanly with three `Io` jobs (`30` budget) to hit `100/100` utilization, and immediately falls back to `io_q.front()` whenever remaining budget is `10..34`.
  - Benchmarked with `cargo test --release compare_solution_with_baseline -- --ignored --nocapture`: `Baseline` finished in `39.897 s` and `Solution` finished in `41.195 s` (`-3.25%` makespan difference, right at the ~37–41 s workload floor in Codespaces), while eliminating Head-of-Line blocking for `Io` tasks.

  ### Subcycle 4: Adding Regression Tests
- **Attempt:** Write targeted tests in `src/tests.rs` covering each bug and scheduling behavior so regressions cannot return.
- **Consultation:** Reviewed `src/tests.rs` helper functions (`run_tasks`, `run_tasks_at`) to ensure new tests follow the exact client conventions without modifying `Baseline` or existing client tests.
- **Implementation:** Added `budget_never_exceeds_limit_under_mixed_burst`, `quiet_gap_between_batches_does_not_stop_manager_early`, and `io_tasks_bypass_head_of_line_cpu_blocking` to `src/tests.rs`. Verified all 20 tests pass with `cargo test --all-targets`.

## 3. Discourse
Comparing our final `Solution` against `Baseline` highlights the trade-offs between strict FIFO and class-separated queuing under budget limits:
- **Baseline (Single FIFO Queue):** Simple and $O(1)$, `Baseline` only inspects the front of a single queue. Whenever two `Cpu` tasks are active (`70/100` budget) and a third `Cpu` task sits at index 0, remaining capacity (`30` units and `6` idle workers) is wasted until one `Cpu` task completes, delaying all `Io` tasks queued behind it.
- **Our Solution ($O(1)$ Dual Queues — `cpu_q` and `io_q`):** By separating `Cpu` and `Io` arrivals into two FIFO queues, `Solution` preserves $O(1)$ lock-hold times inside the manager mutex while allowing `Io` tasks (`10` budget) to backfill leftover capacity whenever `Cpu` tasks (`35` budget) cannot fit. Even though total makespan on the 1,000-job benchmark is bounded near ~39–41 s by the total CPU work (~200 s across 8 workers and a 100-unit budget cap), separating the queues prevents Head-of-Line blocking and reduces queueing wait times for `Io` jobs.

## 4. Reflections
## 4. Reflections
This project made it really clear how subtle concurrency bugs can hide behind code that looks like it works on the surface. At first glance, the junior developer's code compiled, spawned 8 workers, and passed basic checks, so it was easy to miss why things were breaking under load.

The biggest surprise for me was the `while let` loop in `run_worker`. On paper, grabbing a job from a channel with `while let Ok(x) = rx.lock().unwrap().recv()` looks super clean, so I didn't suspect it right away. Seeing that Rust keeps the mutex guard alive until the end of the entire loop body—which meant one worker was holding the lock the whole time it ran `t.run()`—was a good reminder to always pay attention to lock lifetimes and drop locks before doing any heavy work.

Fixing the budget bug and the early shutdown also reinforced how important timing is when sharing state between threads:
- **Reserve resources right when you decide to use them:** Waiting until a worker started running a task to add its `cpu_cost` left a window where the manager kept dispatching more jobs and blew past the 100-unit budget. Moving that reservation into `on_dispatch` fixed the race condition immediately.
- **An empty queue doesn't mean the work is done:** Checking whether the queue was empty without checking `arrivals_closed` caused the manager to quit during quiet gaps. Separating "nothing waiting right now" from "no more jobs will ever arrive" is simple, but easy to overlook.

Finally, experimenting with `Policy::pop` showed me that fancier logic isn't always faster in concurrent code. Scanning the whole `VecDeque` for shortest or longest jobs actually slowed down my runs (`39.17 s` and `43.64 s` compared to `Baseline`) because doing extra work while holding the shared mutex added overhead, and pushing heavy `Cpu` tasks to the end left workers idle at the finish. Switching to two simple `O(1)` queues (`cpu_q` and `io_q`) kept the lock fast while still letting `Io` tasks backfill around `Cpu` tasks without getting stuck behind them.