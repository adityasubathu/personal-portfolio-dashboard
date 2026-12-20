//! The `on_progress` callback of the Python services: one line of progress text at a time, for
//! an SSE stream (`sse.rs`) or, from stage 8, a background job's log.

use tokio::sync::mpsc;

/// A progress sink. Logging never blocks and never fails: lines sent after the reader has gone
/// are dropped. `Progress::silent()` is Python's `on_progress=None`.
#[derive(Clone, Debug, Default)]
pub struct Progress(Option<mpsc::UnboundedSender<String>>);

impl Progress {
    /// A sink and the receiver that reads its lines in order. The receiver ends when every
    /// clone of the sink has been dropped.
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<String>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (Self(Some(sender)), receiver)
    }

    pub fn silent() -> Self {
        Self(None)
    }

    pub fn log(&self, line: impl Into<String>) {
        if let Some(sender) = &self.0 {
            let _ = sender.send(line.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lines_arrive_in_order_and_end_with_the_last_sink() {
        let (progress, mut lines) = Progress::channel();
        let clone = progress.clone();
        progress.log("one");
        clone.log(String::from("two"));
        drop(progress);
        drop(clone);
        assert_eq!(lines.recv().await.as_deref(), Some("one"));
        assert_eq!(lines.recv().await.as_deref(), Some("two"));
        assert_eq!(lines.recv().await, None);
    }

    #[test]
    fn silent_and_orphaned_sinks_drop_lines() {
        Progress::silent().log("nobody listens");
        let (progress, lines) = Progress::channel();
        drop(lines);
        progress.log("reader gone");
    }
}
