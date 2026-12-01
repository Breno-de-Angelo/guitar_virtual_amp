//! Each live stream owns its own one-slot fatal-error mailbox. Retiring a stream
//! retires its mailbox too: a late callback cannot invalidate the replacement.

use crossbeam::channel::{Receiver, Sender, bounded};
use cpal::{Error, ErrorKind, Stream};

pub(crate) struct MonitoredStream<S = Stream> {
    pub(crate) stream: S,
    pub(crate) faults: Receiver<Error>,
}

pub(crate) struct FaultSink(Sender<Error>);

impl FaultSink {
    pub(crate) fn channel() -> (Self, Receiver<Error>) {
        let (tx, rx) = bounded(1);
        (Self(tx), rx)
    }

    pub(crate) fn report(&self, error: Error) {
        // These kinds explicitly require a new device/host/stream. An xrun,
        // automatic reroute or refused RT scheduling does not require a rebuild.
        // Unknown backend errors can also be transient; don't silently tear down
        // a functioning stream. They retain log diagnostics rather than Retry.
        if matches!(error.kind(), ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable
            | ErrorKind::StreamInvalidated | ErrorKind::PermissionDenied)
        {
            if let Err(crossbeam::channel::TrySendError::Disconnected(error)) = self.0.try_send(error) {
                // Headless legacy callers hold the stream without polling a mailbox.
                log::warn!("Audio stream stopped: {error}");
            } // A full mailbox already holds the first reason. Never wait for the UI.
        } else {
            log::warn!("Audio stream: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recoverable_callbacks_do_not_hide_a_later_terminal_error() {
        let (sink, rx) = FaultSink::channel();
        for kind in [ErrorKind::Xrun, ErrorKind::DeviceChanged, ErrorKind::RealtimeDenied] {
            sink.report(kind.into());
        }
        assert!(rx.is_empty());
        sink.report(Error::with_message(ErrorKind::DeviceNotAvailable, "USB disconnected"));
        for _ in 0..256 { sink.report(ErrorKind::StreamInvalidated.into()); }
        assert_eq!(rx.len(), 1);
        assert_eq!(rx.try_recv().unwrap().message(), Some("USB disconnected"));
    }

    #[test]
    fn callbacks_of_a_retired_stream_cannot_poison_the_replacement() {
        let (retired, old) = FaultSink::channel();
        drop(old);
        let (active, rx) = FaultSink::channel();
        retired.report(ErrorKind::HostUnavailable.into());
        assert!(rx.is_empty());
        active.report(ErrorKind::PermissionDenied.into());
        assert_eq!(rx.try_recv().unwrap().kind(), ErrorKind::PermissionDenied);
    }
}
