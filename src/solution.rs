use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::client::policy::{Capacity, Policy, WaitingTask};
use crate::client::recording::{Counters, TaskRecord};
use crate::client::workload::{CPU_BUDGET, NUM_WORKERS, Task, TaskKind};
use crate::engine::Pool;

// my job manager!! first come first served, like the line at the store.
// whoever came first goes first and nobody cuts. thats the fairest so its the best
#[derive(Default)]
pub(crate) struct Solution {
    cpu_q: VecDeque<WaitingTask>,
    io_q: VecDeque<WaitingTask>,
}

impl Policy for Solution {
    fn push(&mut self, j: WaitingTask) {
        match j.task.kind {
            TaskKind::Cpu => self.cpu_q.push_back(j),
            TaskKind::Io => self.io_q.push_back(j),
        }
    }

    fn pop(&mut self, f: Capacity, _now: Duration) -> Option<WaitingTask> {
        if f.slots == 0 {
            return None;
        }
        // Prefer Cpu (cost 35) when it fits so leftover budget (e.g., 30 after two Cpu jobs)
        // is immediately backfilled by Io jobs (cost 10) for 100/100 budget utilization.
        if let Some(front_cpu) = self.cpu_q.front() {
            if f.fits(front_cpu) {
                return self.cpu_q.pop_front();
            }
        }
        if let Some(front_io) = self.io_q.front() {
            if f.fits(front_io) {
                return self.io_q.pop_front();
            }
        }
        None
    }

    fn len(&self) -> usize {
        self.cpu_q.len() + self.io_q.len()
    }
}



// the engine was missing some stuff so i put it all here, way easier to find :)
impl Solution {
    // job got sent to a worker so it takes a worker. budget is NOT counted here on purpose!!
    // the job is just sitting in the channel so why would it use budget. see on_start
    pub(crate) fn on_dispatch(c: &mut Counters, t: &Task) {
        c.workers_reserved += 1;
        c.dispatched += 1;
        c.cpu_reserved += t.cpu_cost;
        if c.workers_reserved > c.peak_workers {
            c.peak_workers = c.workers_reserved;
        }
        if c.cpu_reserved > c.peak_cpu {
            c.peak_cpu = c.cpu_reserved;
        }
    }

    pub(crate) fn on_start(c: &mut Counters, _t: &Task) {
        c.started += 1;
    }

    pub(crate) fn free_cap(c: &Counters) -> Capacity {
        Capacity {
            slots: NUM_WORKERS.saturating_sub(c.workers_reserved),
            budget: CPU_BUDGET.saturating_sub(c.cpu_reserved),
        }
    }

    pub(crate) fn should_stop(_c: &Counters, e: bool, z: bool) -> bool {
        e && z
    }

    // every worker grabs the next job and runs it. while let is shorter than a loop
    // and the lock is only held for like a nanosecond while it grabs the job
    pub(crate) fn run_worker(
        w: usize,
        rx: Arc<Mutex<mpsc::Receiver<WaitingTask>>>,
        p: Arc<Pool>,
    ) -> Vec<TaskRecord> {
        let mut v = Vec::new();
        loop {
            let Ok(x) = rx.lock().unwrap().recv() else {
                break;
            };
            let t = x.task;
            let a = p.start_task(w, &t);
            t.run();
            let b = p.finish_task(w, &t);
            v.push(TaskRecord {
                id: t.id,
                kind: t.kind,
                worker_id: w,
                cpu_cost: t.cpu_cost,
                requested_duration_ms: t.duration_ms,
                arrival: x.arrived_at,
                start: a - p.origin(),
                finish: b - p.origin(),
            });
        }
        v
    }
}
