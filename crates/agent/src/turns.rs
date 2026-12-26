//! Listening to several at once without letting any of them take over.

use std::future::poll_fn;
use std::pin::Pin;
use std::task::Poll;

use tokio::task::yield_now;

/// Whose turn it is.
#[derive(Default)]
pub(crate) struct Turns {
    next: usize,
}

impl Turns {
    /// The first news of any of them. Whoever gives it goes last the next time,
    /// so none waits for more than one from each of the others. The rest of the
    /// program gets a chance too, even if there are always news.
    ///
    /// They must be the same and in the same order each time, and lose nothing
    /// when they are dropped.
    pub async fn first<T, const N: usize>(
        &mut self,
        mut all: [Pin<&mut (dyn Future<Output = T> + Send)>; N],
    ) -> T {
        yield_now().await;
        poll_fn(|cx| {
            for at in (self.next..N).chain(0..self.next) {
                if let Poll::Ready(news) = all[at].as_mut().poll(cx) {
                    self.next = (at + 1) % N;
                    return Poll::Ready(news);
                }
            }
            Poll::Pending
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::pin::pin;
    use std::rc::Rc;

    use super::*;

    #[tokio::test]
    async fn everybody_has_a_turn() {
        let mut turns = Turns::default();
        let mut heard = Vec::new();
        for _ in 0..7 {
            // The second one has nothing to say.
            let (a, b, c) = (async { 'a' }, std::future::pending(), async { 'c' });
            let all = [
                pin!(a) as Pin<&mut (dyn Future<Output = _> + Send)>,
                pin!(b),
                pin!(c),
            ];
            heard.push(turns.first(all).await);
        }
        assert_eq!(heard, ['a', 'c', 'a', 'c', 'a', 'c', 'a']);
    }

    #[tokio::test]
    async fn the_rest_of_the_program_goes_on() {
        let others = Rc::new(Cell::new(0));
        let count = others.clone();
        let work = async move {
            loop {
                count.set(count.get() + 1);
                yield_now().await;
            }
        };
        let local = tokio::task::LocalSet::new();
        local.spawn_local(work);
        let mut turns = Turns::default();
        let flood = async {
            for _ in 0..100 {
                turns.first([pin!(async {})]).await;
            }
        };
        local.run_until(flood).await;
        assert!(others.get() >= 50, "{}", others.get());
    }
}
