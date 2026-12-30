use anyhow::Result;
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(target_os = "linux")]
pub use crate::service::Budget;

#[cfg(not(target_os = "linux"))]
pub struct Budget {
    pub threads: usize,
}

#[cfg(not(target_os = "linux"))]
impl Budget {
    pub fn acquire() -> Result<Self> {
        Ok(Self {
            threads: std::thread::available_parallelism().map_or(1, |n| n.get().min(8)),
        })
    }
}

pub fn parallel<S, T: Send>(
    budget: &Budget,
    items: usize,
    size: impl Fn(usize) -> u64,
    open: impl Fn() -> Result<S> + Sync,
    work: impl Fn(&S, usize) -> T + Sync,
) -> Result<Vec<T>> {
    let mut queue: Vec<usize> = (0..items).collect();
    queue.sort_by_cached_key(|i| std::cmp::Reverse(size(*i)));
    let next = AtomicUsize::new(0);
    let run = || -> Result<Vec<(usize, T)>> {
        let mut done = vec![];
        let mut state = None;
        while let Some(&i) = queue.get(next.fetch_add(1, Ordering::Relaxed)) {
            let state = match &mut state {
                Some(state) => state,
                none => none.insert(open()?),
            };
            done.push((i, work(state, i)));
        }
        Ok(done)
    };
    let mut all = std::thread::scope(|scope| -> Result<_> {
        let others: Vec<_> = (1..budget.threads.min(items))
            .map_while(|_| std::thread::Builder::new().spawn_scoped(scope, run).ok())
            .collect();
        let mut all = run()?;
        for thread in others {
            match thread.join() {
                Ok(done) => all.extend(done?),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(all)
    })?;
    all.sort_by_key(|(i, _)| *i);
    Ok(all.into_iter().map(|(_, done)| done).collect())
}
