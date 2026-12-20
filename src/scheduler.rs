// Code Mode MCP server for omp.
// Copyright (C) 2026 Benjamin James
//
// This program is free software; you can redistribute it and/or modify it
// under the terms of the GNU General Public License version 2 as published by
// the Free Software Foundation.
//
// This program is distributed in the hope that it will be useful, but WITHOUT
// ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or
// FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for
// more details.
//
// You should have received a copy of the GNU General Public License along
// with this program. If not, see <https://www.gnu.org/licenses/>.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use tokio::sync::oneshot;

/// Most async host calls that may run at the same time across all cells: one
/// per CPU core, clamped to 4..=64. Most calls wait on a process or the
/// network, so the minimum stays at 4 even on small machines.
pub fn max_concurrent_host_calls() -> usize {
    std::thread::available_parallelism()
        .map(|cores| cores.get())
        .unwrap_or(4)
        .clamp(4, 64)
}

/// Shares a fixed number of host-call slots between cells.
///
/// Host calls are async tasks, not threads: a call holds a slot only while it
/// runs a process or waits on the network. A chain of dependent calls starts
/// the next call after the previous one finishes, so the chain holds one slot
/// at a time and never needs a slot while it waits.
///
/// When slots run out, waiting calls queue per cell:
/// - A cell's "critical" calls go before its batch calls. A call is critical
///   when it is the only pending call of the cell, so a sequential call is not
///   stuck behind a big `Promise.all` batch.
/// - Cells take turns, so one cell with a large batch cannot starve another
///   cell. Calls inside one queue keep their start order, which is dependency
///   order.
pub struct HostScheduler {
    max_running: usize,
    state: Mutex<State>,
}

struct State {
    running: usize,
    /// Waiters per cell, in turn order. A granted cell moves to the back.
    cells: VecDeque<CellQueue>,
}

struct CellQueue {
    id: u64,
    critical: VecDeque<oneshot::Sender<HostSlot>>,
    batch: VecDeque<oneshot::Sender<HostSlot>>,
}

/// A granted host-call slot. The slot is free again when this guard drops.
pub struct HostSlot {
    scheduler: Option<Arc<HostScheduler>>,
}

impl HostSlot {
    fn idle() -> Self {
        Self { scheduler: None }
    }

    /// Stops the drop handler from releasing a slot that was never counted.
    fn disarm(&mut self) {
        self.scheduler = None;
    }
}

impl Drop for HostSlot {
    fn drop(&mut self) {
        if let Some(scheduler) = self.scheduler.take() {
            let mut state = scheduler.state.lock().unwrap();
            state.running -= 1;
            scheduler.fill(&mut state);
        }
    }
}

impl HostScheduler {
    pub fn new(max_running: usize) -> Self {
        Self {
            max_running: max_running.max(1),
            state: Mutex::new(State {
                running: 0,
                cells: VecDeque::new(),
            }),
        }
    }

    /// Waits for a slot for a call from `cell_id`. `critical` marks a call the
    /// cell is waiting on with no other call pending.
    pub async fn acquire(self: &Arc<Self>, cell_id: u64, critical: bool) -> HostSlot {
        let (slot_tx, slot_rx) = oneshot::channel();
        {
            let mut state = self.state.lock().unwrap();
            let cell = match state.cells.iter_mut().find(|cell| cell.id == cell_id) {
                Some(cell) => cell,
                None => {
                    state.cells.push_back(CellQueue {
                        id: cell_id,
                        critical: VecDeque::new(),
                        batch: VecDeque::new(),
                    });
                    state.cells.back_mut().expect("cell queue was just pushed")
                }
            };
            if critical {
                cell.critical.push_back(slot_tx);
            } else {
                cell.batch.push_back(slot_tx);
            }
            self.fill(&mut state);
        }
        // The scheduler lives in the host context, which outlives the call.
        // An idle guard keeps the call safe if the scheduler is gone.
        slot_rx.await.unwrap_or_else(|_| HostSlot::idle())
    }

    /// Grants free slots to waiting calls, rotating between cells.
    fn fill(self: &Arc<Self>, state: &mut State) {
        while state.running < self.max_running {
            state
                .cells
                .retain(|cell| !cell.critical.is_empty() || !cell.batch.is_empty());
            let Some(mut cell) = state.cells.pop_front() else {
                break;
            };
            let Some(slot_tx) = cell.critical.pop_front().or_else(|| cell.batch.pop_front()) else {
                continue;
            };
            if !cell.critical.is_empty() || !cell.batch.is_empty() {
                state.cells.push_back(cell);
            }
            state.running += 1;
            let slot = HostSlot {
                scheduler: Some(Arc::clone(self)),
            };
            if let Err(mut slot) = slot_tx.send(slot) {
                // The cell ended or the call was cancelled while it waited.
                state.running -= 1;
                slot.disarm();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HostScheduler, max_concurrent_host_calls};
    use std::sync::Arc;

    /// Runs `count` waiters for one cell and sends each label as it gets a slot.
    fn spawn_waiter(
        scheduler: &Arc<HostScheduler>,
        cell_id: u64,
        critical: bool,
        label: &'static str,
        tx: &tokio::sync::mpsc::UnboundedSender<&'static str>,
    ) {
        let scheduler = scheduler.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            let _slot = scheduler.acquire(cell_id, critical).await;
            let _ = tx.send(label);
        });
    }

    #[test]
    fn cap_has_a_minimum_and_a_maximum() {
        let cap = max_concurrent_host_calls();
        assert!((4..=64).contains(&cap), "cap was {cap}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn serves_critical_waiters_before_batch_waiters() {
        let scheduler = Arc::new(HostScheduler::new(1));
        let held = scheduler.acquire(1, true).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        spawn_waiter(&scheduler, 1, false, "batch-1", &tx);
        tokio::task::yield_now().await;
        spawn_waiter(&scheduler, 1, false, "batch-2", &tx);
        tokio::task::yield_now().await;
        spawn_waiter(&scheduler, 1, true, "critical", &tx);
        tokio::task::yield_now().await;

        drop(held);
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.push(rx.recv().await.unwrap());
        }
        assert_eq!(seen, ["critical", "batch-1", "batch-2"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn rotates_slots_between_cells() {
        let scheduler = Arc::new(HostScheduler::new(1));
        let held = scheduler.acquire(99, true).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        spawn_waiter(&scheduler, 1, false, "cell-1-first", &tx);
        tokio::task::yield_now().await;
        spawn_waiter(&scheduler, 1, false, "cell-1-second", &tx);
        tokio::task::yield_now().await;
        spawn_waiter(&scheduler, 2, true, "cell-2", &tx);
        tokio::task::yield_now().await;

        drop(held);
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.push(rx.recv().await.unwrap());
        }
        assert_eq!(seen, ["cell-1-first", "cell-2", "cell-1-second"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn waits_when_all_slots_are_busy() {
        let scheduler = Arc::new(HostScheduler::new(2));
        let _first = scheduler.acquire(1, true).await;
        let _second = scheduler.acquire(2, true).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        spawn_waiter(&scheduler, 3, true, "third", &tx);
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err(), "a third call ran with two slots");
    }
}
