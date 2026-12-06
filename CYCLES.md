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