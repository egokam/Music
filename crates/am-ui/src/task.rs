use std::future::Future;
use std::pin::Pin;

use futures_util::{Stream, StreamExt};
use tokio::sync::mpsc::UnboundedSender;

type TaskFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
type TaskStream<T> = Pin<Box<dyn Stream<Item = T> + Send + 'static>>;

/// A batch of asynchronous messages to run on the UI's Tokio runtime.
pub struct Task<T> {
    futures: Vec<TaskFuture<T>>,
    streams: Vec<TaskStream<T>>,
}

impl<T: Send + 'static> Task<T> {
    pub fn none() -> Self {
        Self {
            futures: Vec::new(),
            streams: Vec::new(),
        }
    }

    pub fn done(message: T) -> Self {
        Self {
            futures: vec![Box::pin(std::future::ready(message))],
            streams: Vec::new(),
        }
    }

    pub fn perform<A, Fut, F>(future: Fut, map: F) -> Self
    where
        A: Send + 'static,
        Fut: Future<Output = A> + Send + 'static,
        F: FnOnce(A) -> T + Send + 'static,
    {
        Self {
            futures: vec![Box::pin(async move { map(future.await) })],
            streams: Vec::new(),
        }
    }

    /// Runs a stream and delivers every item as soon as it is ready.
    ///
    /// This is used for artwork: a slow CDN response must not hold back all the
    /// other thumbnails in the same search.
    pub fn stream<S>(stream: S) -> Self
    where
        S: Stream<Item = T> + Send + 'static,
    {
        Self {
            futures: Vec::new(),
            streams: vec![Box::pin(stream)],
        }
    }

    pub fn batch(tasks: impl IntoIterator<Item = Self>) -> Self {
        let mut futures = Vec::new();
        let mut streams = Vec::new();
        for task in tasks {
            futures.extend(task.futures);
            streams.extend(task.streams);
        }
        Self { futures, streams }
    }

    /// Starts every future and stream, sending their messages to `output`.
    pub fn spawn(self, output: UnboundedSender<T>) {
        for future in self.futures {
            let output = output.clone();
            tokio::spawn(async move {
                let _ = output.send(future.await);
            });
        }
        for mut stream in self.streams {
            let output = output.clone();
            tokio::spawn(async move {
                while let Some(message) = stream.next().await {
                    if output.send(message).is_err() {
                        break;
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Task;
    use futures_util::StreamExt;

    #[tokio::test]
    async fn batch_sends_each_task_result() {
        let (output, mut messages) = tokio::sync::mpsc::unbounded_channel();
        Task::batch([Task::done(2), Task::perform(async { 3 }, |value| value * 2)]).spawn(output);

        let mut received = [
            messages.recv().await.unwrap(),
            messages.recv().await.unwrap(),
        ];
        received.sort_unstable();
        assert_eq!(received, [2, 6]);
    }

    #[tokio::test]
    async fn stream_sends_every_item() {
        let (output, mut messages) = tokio::sync::mpsc::unbounded_channel();
        Task::stream(futures_util::stream::iter([1, 2, 3])).spawn(output);

        let mut received = [
            messages.recv().await.unwrap(),
            messages.recv().await.unwrap(),
            messages.recv().await.unwrap(),
        ];
        received.sort_unstable();
        assert_eq!(received, [1, 2, 3]);
    }

    #[tokio::test]
    async fn a_slow_stream_item_does_not_hold_back_the_next_one() {
        let (output, mut messages) = tokio::sync::mpsc::unbounded_channel();
        let pending = futures_util::stream::iter([("slow", 200), ("fast", 0)]).map(
            |(name, delay_ms)| async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                name
            },
        );
        Task::stream(pending.buffer_unordered(2)).spawn(output);

        let first = tokio::time::timeout(std::time::Duration::from_millis(100), messages.recv())
            .await
            .expect("fast item was blocked")
            .unwrap();
        assert_eq!(first, "fast");
        assert_eq!(messages.recv().await.unwrap(), "slow");
    }
}
