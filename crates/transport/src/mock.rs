// SPDX-License-Identifier: GPL-3.0-or-later

//! Scripted transport for tests.

use std::collections::VecDeque;
use std::time::Duration;

use crate::{Transport, TransportError};

/// A transport that records what is written and replays queued reports.
///
/// A queued report stands for one that arrives while a read waits for it,
/// as the reply to a request does. A read that does not wait, with a
/// timeout of zero, gets only what was queued as waiting already.
#[derive(Debug, Default)]
pub struct MockTransport {
    written: Vec<Vec<u8>>,
    incoming: VecDeque<Incoming>,
    write_errors: VecDeque<TransportError>,
    disconnected: bool,
}

/// One queued result of a read.
#[derive(Debug)]
struct Incoming {
    /// Whether it is there before a read asks for it.
    waiting: bool,
    result: Result<Vec<u8>, TransportError>,
}

impl MockTransport {
    /// Creates a connected mock with nothing queued.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues a report that a later [`Transport::read_report`] returns.
    pub fn queue_report(&mut self, report: impl Into<Vec<u8>>) {
        self.incoming.push_back(Incoming {
            waiting: false,
            result: Ok(report.into()),
        });
    }

    /// Queues a report that is there before a read asks for it, as an
    /// event of a device is. A read that does not wait returns it too.
    pub fn queue_waiting_report(&mut self, report: impl Into<Vec<u8>>) {
        self.incoming.push_back(Incoming {
            waiting: true,
            result: Ok(report.into()),
        });
    }

    /// Queues a failure that a later [`Transport::read_report`] returns
    /// instead of a report.
    pub fn queue_read_error(&mut self, error: TransportError) {
        self.incoming.push_back(Incoming {
            waiting: false,
            result: Err(error),
        });
    }

    /// Queues a failure that also a read that does not wait returns.
    pub fn queue_waiting_read_error(&mut self, error: TransportError) {
        self.incoming.push_back(Incoming {
            waiting: true,
            result: Err(error),
        });
    }

    /// Makes one later [`Transport::write_report`] fail with `error`. The
    /// report of that call is not recorded.
    pub fn queue_write_error(&mut self, error: TransportError) {
        self.write_errors.push_back(error);
    }

    /// Reports written so far, oldest first.
    pub fn written(&self) -> &[Vec<u8>] {
        &self.written
    }

    /// Makes every later call fail with [`TransportError::Disconnected`].
    pub fn disconnect(&mut self) {
        self.disconnected = true;
    }
}

impl Transport for MockTransport {
    fn write_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        if self.disconnected {
            return Err(TransportError::Disconnected);
        }
        if let Some(error) = self.write_errors.pop_front() {
            return Err(error);
        }
        self.written.push(report.to_vec());
        Ok(())
    }

    fn read_report(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, TransportError> {
        if self.disconnected {
            return Err(TransportError::Disconnected);
        }
        if timeout.is_zero() && self.incoming.front().is_some_and(|next| !next.waiting) {
            return Ok(None);
        }
        match self.incoming.pop_front() {
            Some(next) => next.result.map(Some),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrylux_hidpp::{DEVICE_INDEX_DIRECT, Frame, ReportKind};

    const TIMEOUT: Duration = Duration::from_millis(10);

    #[test]
    fn records_writes_and_replays_reports_in_order() {
        let mut transport = MockTransport::new();
        transport.queue_report([1u8, 2]);
        transport.queue_report(vec![3u8]);

        transport.write_report(&[9, 8, 7]).unwrap();

        assert_eq!(transport.written(), &[vec![9u8, 8, 7]]);
        assert_eq!(transport.read_report(TIMEOUT).unwrap(), Some(vec![1, 2]));
        assert_eq!(transport.read_report(TIMEOUT).unwrap(), Some(vec![3]));
        assert_eq!(transport.read_report(TIMEOUT).unwrap(), None);
    }

    #[test]
    fn queued_read_error_is_returned_once() {
        let mut transport = MockTransport::new();
        transport.queue_read_error(TransportError::Io("failed".to_owned()));
        transport.queue_report([1u8]);

        assert_eq!(
            transport.read_report(TIMEOUT),
            Err(TransportError::Io("failed".to_owned()))
        );
        assert_eq!(transport.read_report(TIMEOUT).unwrap(), Some(vec![1]));
    }

    #[test]
    fn read_that_does_not_wait_gets_only_what_waits() {
        let mut transport = MockTransport::new();
        transport.queue_waiting_report([1u8]);
        transport.queue_report([2u8]);
        transport.queue_waiting_report([3u8]);
        transport.queue_waiting_read_error(TransportError::Io("failed".to_owned()));
        transport.queue_read_error(TransportError::Io("later".to_owned()));

        assert_eq!(
            transport.read_report(Duration::ZERO).unwrap(),
            Some(vec![1])
        );
        assert_eq!(transport.read_report(Duration::ZERO).unwrap(), None);
        // A read that waits gets all of it, in order.
        assert_eq!(transport.read_report(TIMEOUT).unwrap(), Some(vec![2]));
        assert_eq!(
            transport.read_report(Duration::ZERO).unwrap(),
            Some(vec![3])
        );
        assert_eq!(
            transport.read_report(Duration::ZERO),
            Err(TransportError::Io("failed".to_owned()))
        );
        assert_eq!(transport.read_report(Duration::ZERO).unwrap(), None);
        assert_eq!(
            transport.read_report(TIMEOUT),
            Err(TransportError::Io("later".to_owned()))
        );
        assert_eq!(transport.read_report(Duration::ZERO).unwrap(), None);
    }

    #[test]
    fn queued_write_error_fails_one_write() {
        let mut transport = MockTransport::new();
        transport.queue_write_error(TransportError::Io("failed".to_owned()));

        assert_eq!(
            transport.write_report(&[1]),
            Err(TransportError::Io("failed".to_owned()))
        );
        transport.write_report(&[2]).unwrap();

        assert_eq!(transport.written(), &[vec![2u8]]);
    }

    #[test]
    fn disconnect_fails_reads_and_writes() {
        let mut transport = MockTransport::new();
        transport.queue_report([1u8]);
        transport.disconnect();

        assert_eq!(
            transport.write_report(&[0]),
            Err(TransportError::Disconnected)
        );
        assert_eq!(
            transport.read_report(TIMEOUT),
            Err(TransportError::Disconnected)
        );
    }

    #[test]
    fn hidpp_request_and_reply_pass_through() {
        let mut transport = MockTransport::new();
        let request = Frame::request(
            ReportKind::Long,
            DEVICE_INDEX_DIRECT,
            0x00,
            0x0,
            0x0A,
            &[0x80, 0x81],
        )
        .unwrap();
        let mut reply = vec![0x11, 0xFF, 0x00, 0x0A, 0x09, 0x00, 0x02];
        reply.resize(20, 0);
        transport.queue_report(reply);

        transport.write_report(&request.to_bytes()).unwrap();
        let received = transport.read_report(TIMEOUT).unwrap().unwrap();
        let frame = Frame::parse(&received).unwrap();

        assert_eq!(transport.written(), &[request.to_bytes()]);
        assert!(frame.is_reply_to(&request));
        assert_eq!(frame.params().first(), Some(&0x09));
    }
}
