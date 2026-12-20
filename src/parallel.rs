//! Параллельная обработка списка. Разбор и сравнение сотен редакций — самая долгая часть сборки.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::thread;

/// Порядок результатов тот же, что у `items`. Половина ядер остаётся другим программам.
pub fn map<T: Send, R: Send>(
    items: impl IntoIterator<Item = T, IntoIter: Send>,
    work: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let queue = Mutex::new(items.into_iter().enumerate());
    let results = Mutex::new(BTreeMap::new());
    let threads = thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().expect("поток не падал").next();
                    let Some((i, item)) = next else { break };
                    let result = work(item);
                    results.lock().expect("поток не падал").insert(i, result);
                }
            });
        }
    });
    let results = results.into_inner().expect("поток не падал");
    results.into_values().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_order() {
        let squares = super::map(0..100, |n| n * n);
        assert_eq!(squares, (0..100).map(|n| n * n).collect::<Vec<_>>());
    }
}
