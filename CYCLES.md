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