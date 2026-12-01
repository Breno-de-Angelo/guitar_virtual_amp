//! CPAL can keep a stream handle after the device disappears. Keep its
//! health and one pending diagnostic with that stream, never with its successor.

use crossbeam::queue::ArrayQueue;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct StreamIssues {
    unavailable: AtomicBool,
    message: ArrayQueue<cpal::Error>,
}

impl Default for StreamIssues {
    fn default() -> Self {
        Self {
            unavailable: AtomicBool::new(false),
            message: ArrayQueue::new(1),
        }
    }
}

impl StreamIssues {
    /// No formatting, logging, blocking or allocation on the error callback.
    pub fn report(&self, error: cpal::Error) {
        use cpal::ErrorKind::*;
        if matches!(
            error.kind(),
            DeviceNotAvailable | HostUnavailable | PermissionDenied | StreamInvalidated
        ) {
            self.unavailable.store(true, Ordering::Release);
            // An incidental warning must not hide a subsequent disconnect.
            let _ = self.message.force_push(error);
        } else if self.available() {
            let _ = self.message.push(error);
        }
    }

    pub fn available(&self) -> bool {
        !self.unavailable.load(Ordering::Acquire)
    }
    pub fn take(&self) -> Option<cpal::Error> {
        self.message.pop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::{Error, ErrorKind::*};

    #[test]
    fn onboarding_disconnect_wins_over_warnings_and_only_a_new_stream_recovers() {
        for end in [DeviceNotAvailable, HostUnavailable, PermissionDenied, StreamInvalidated] {
            let old = StreamIssues::default();
            for warning in [Xrun, RealtimeDenied, DeviceChanged] {
                old.report(Error::new(warning));
                assert!(old.available(), "{warning:?} doesn't mean unplugged");
            }
            old.report(Error::new(end));
            old.report(Error::new(Xrun));
            assert!(!old.available());
            assert_eq!(old.take().unwrap().kind(), end);
            assert!(old.take().is_none());
            assert!(!old.available(), "reading the message is not a repair");
            let replacement = StreamIssues::default();
            assert!(replacement.available() && replacement.take().is_none());
        }
    }
}
