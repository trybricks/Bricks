//! Bounded in-memory wire trace buffer for provider requests and responses.

use bricks_types::{ContentBlock, StopReason, Usage};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

/// Default maximum number of wire trace records retained in a [`WireTraceBuffer`].
pub const DEFAULT_MAX_RECORDS: usize = 30;

/// Maximum number of SSE event chunks captured per traced response.
pub(crate) const MAX_SSE_CHUNKS: usize = 200;

/// Maximum total UTF-8 byte size of `sse_chunks` captured per traced response (64 KiB).
pub(crate) const MAX_SSE_BYTES: usize = 64 * 1024;

/// Single HTTP provider exchange captured for diagnostics and debugging.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireTraceRecord {
    pub turn: u32,
    pub timestamp_ms: u64,
    pub model: String,
    pub protocol: String,
    pub http_status: Option<u16>,
    pub latency_ms: u64,
    pub request_body: Value,
    pub response_blocks: Vec<ContentBlock>,
    pub stop_reason: Option<StopReason>,
    pub usage: Option<Usage>,
    pub error: Option<String>,
    pub sse_chunks: Vec<String>,
}

/// Thread-safe bounded ring buffer of [`WireTraceRecord`] entries.
pub struct WireTraceBuffer {
    capacity: usize,
    records: Mutex<VecDeque<WireTraceRecord>>,
}

impl WireTraceBuffer {
    pub const DEFAULT_MAX_RECORDS: usize = DEFAULT_MAX_RECORDS;

    /// Create a trace buffer retaining at most `capacity` most recent records.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            records: Mutex::new(VecDeque::with_capacity(capacity.min(DEFAULT_MAX_RECORDS))),
        }
    }

    /// Push a record, evicting the oldest entry if the buffer is at capacity.
    pub fn push(&self, record: WireTraceRecord) {
        if self.capacity == 0 {
            return;
        }
        let mut guard = self.records.lock();
        while guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(record);
    }

    /// Clone all currently retained records in chronological order.
    pub fn snapshot(&self) -> Vec<WireTraceRecord> {
        self.records.lock().iter().cloned().collect()
    }

    /// Remove all retained records.
    pub fn clear(&self) {
        self.records.lock().clear();
    }
}

impl Default for WireTraceBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_RECORDS)
    }
}

impl fmt::Debug for WireTraceBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self.records.try_lock().map(|g| g.len());
        f.debug_struct("WireTraceBuffer")
            .field("capacity", &self.capacity)
            .field("len", &len)
            .finish()
    }
}

/// Request-scoped handle instructing a provider to record its wire exchange.
#[derive(Clone)]
pub struct WireTraceCapture {
    pub turn: u32,
    pub buffer: Arc<WireTraceBuffer>,
}

impl fmt::Debug for WireTraceCapture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let buffered = self.buffer.records.try_lock().map(|g| g.len());
        f.debug_struct("WireTraceCapture")
            .field("turn", &self.turn)
            .field("buffered", &buffered)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(turn: u32) -> WireTraceRecord {
        WireTraceRecord {
            turn,
            timestamp_ms: 1_700_000_000_000 + u64::from(turn),
            model: "test-model".into(),
            protocol: "chat_completions".into(),
            http_status: Some(200),
            latency_ms: 12,
            request_body: json!({"model": "test-model"}),
            response_blocks: Vec::new(),
            stop_reason: Some(StopReason::EndTurn),
            usage: None,
            error: None,
            sse_chunks: Vec::new(),
        }
    }

    #[test]
    fn buffer_evicts_oldest_at_capacity_and_clears() {
        let buf = WireTraceBuffer::new(3);
        for turn in 1..=5 {
            buf.push(record(turn));
        }
        let turns: Vec<u32> = buf.snapshot().into_iter().map(|r| r.turn).collect();
        assert_eq!(turns, vec![3, 4, 5]);

        buf.clear();
        assert!(buf.snapshot().is_empty());
    }

    #[test]
    fn default_capacity_is_thirty_and_zero_capacity_drops_records() {
        let def = WireTraceBuffer::default();
        for turn in 1..=35 {
            def.push(record(turn));
        }
        let snap = def.snapshot();
        assert_eq!(snap.len(), DEFAULT_MAX_RECORDS);
        assert_eq!(snap.first().unwrap().turn, 6);
        assert_eq!(snap.last().unwrap().turn, 35);

        let zero = WireTraceBuffer::new(0);
        zero.push(record(1));
        assert!(zero.snapshot().is_empty());
    }
}
