//! Incremental Server-Sent-Events framing for `GET /api/event`.
//!
//! The opencode server sends `data: {json}` frames separated by blank lines,
//! interleaved with `: heartbeat` comment lines. [`SseParser`] turns an
//! endless byte-chunk stream into parsed frames; it is pure logic over a
//! buffer, unit-testable without a server.

/// One complete SSE event (dispatched on its terminating blank line).
#[derive(Debug, Clone, PartialEq)]
pub struct SseFrame {
    pub data: String,
}

/// Stateful SSE parser: feed it the byte chunks as they arrive, hand it a
/// sink, and it emits every complete frame.
#[derive(Debug, Default)]
pub struct SseParser {
    /// Bytes of the current incomplete line.
    buf: Vec<u8>,
    /// `data:` payload accumulated for the event currently being received.
    pending: Option<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Consume newly received bytes; push every completed frame into `out`.
    pub fn feed(&mut self, bytes: &[u8], out: &mut std::collections::VecDeque<SseFrame>) {
        self.buf.extend_from_slice(bytes);
        loop {
            let Some(nl) = self.buf.iter().position(|b| *b == b'\n') else { break };
            let mut line: Vec<u8> = self.buf.drain(..=nl).collect();
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line).into_owned();

            if line.is_empty() {
                // Event boundary: dispatch whatever `data:` lines were seen.
                if let Some(data) = self.pending.take() {
                    out.push_back(SseFrame { data });
                }
                continue;
            }
            if line.starts_with(':') {
                continue; // comment / heartbeat
            }
            if let Some(value) = line.strip_prefix("data:") {
                // Per the SSE spec, one leading space after the colon is part
                // of the field syntax, not the value.
                let value = value.strip_prefix(' ').unwrap_or(value);
                match &mut self.pending {
                    Some(acc) => {
                        acc.push('\n');
                        acc.push_str(value);
                    }
                    None => self.pending = Some(value.to_string()),
                }
            }
            // `event:`, `id:`, `retry:` fields are ignored: the opencode
            // server only uses `data:` (plus `:` comments) on this endpoint.
        }
    }
}

/// Convenience for tests and one-shot parsing of a whole payload.
pub fn parse_all(bytes: &[u8]) -> Vec<SseFrame> {
    let mut parser = SseParser::new();
    let mut out = std::collections::VecDeque::new();
    parser.feed(bytes, &mut out);
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_live_style_stream() {
        // Shape captured from opencode 2.4.4 `GET /api/event`.
        let stream = b"data: {\"id\":\"evt_1\",\"type\":\"server.connected\",\"data\":{}}\n\
                      \n\
                      : heartbeat\n\
                      \n\
                      data: {\"id\":\"evt_2\",\"type\":\"session.text.delta\",\"data\":{\"delta\":\"hi\"}}\n\
                      \n";
        let frames = parse_all(stream);
        assert_eq!(frames.len(), 2);
        assert!(frames[0].data.contains("server.connected"));
        assert!(frames[1].data.contains("session.text.delta"));
    }

    #[test]
    fn crlf_and_split_chunks() {
        let mut parser = SseParser::new();
        let mut out = std::collections::VecDeque::new();
        // The same event delivered in awkward pieces, with CRLF endings.
        parser.feed(b"data: {\"a\":1}\r", &mut out);
        assert!(out.is_empty(), "no frame before the line ends");
        parser.feed(b"\n\r\n", &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, "{\"a\":1}");
    }

    #[test]
    fn event_survives_a_chunk_boundary_mid_frame() {
        let mut parser = SseParser::new();
        let mut out = std::collections::VecDeque::new();
        parser.feed(b"data: {\"partial\"", &mut out);
        assert!(out.is_empty());
        parser.feed(b":true}\n\ndata: {\"second\":2}\n\n", &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].data, "{\"partial\":true}");
        assert_eq!(out[1].data, "{\"second\":2}");
    }

    #[test]
    fn pending_data_survives_a_split_between_data_line_and_boundary() {
        // A TCP chunk may end right after `data: {...}` and before the
        // blank line that dispatches it: the accumulated payload lives in
        // `pending` and must survive the next feed() call, or the event
        // vanishes silently.
        let mut parser = SseParser::new();
        let mut out = std::collections::VecDeque::new();
        parser.feed(b"data: {\"type\":\"session.idle\"}\n", &mut out);
        assert!(out.is_empty(), "dispatch waits for the blank line");
        parser.feed(b"\ndata: {\"type\":\"second\"}\n\n", &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].data, "{\"type\":\"session.idle\"}");
        assert_eq!(out[1].data, "{\"type\":\"second\"}");
    }

    #[test]
    fn multi_line_event_survives_a_split_between_its_data_lines() {
        // Same for a multi-line (pretty-printed) event: a chunk boundary
        // between two data: lines must not drop the first line.
        let mut parser = SseParser::new();
        let mut out = std::collections::VecDeque::new();
        parser.feed(b"data: line1\n", &mut out);
        assert!(out.is_empty());
        parser.feed(b"data: line2\n\n", &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].data, "line1\nline2");
    }

    #[test]
    fn frames_do_not_bleed_across_boundaries() {
        // Regression: data of event N+1 must never append to event N.
        let stream = b"data: first\n\ndata: second\n\n";
        let frames = parse_all(stream);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].data, "first");
        assert_eq!(frames[1].data, "second");
    }

    #[test]
    fn multi_line_data_joins_with_newline() {
        let stream = b"data: line1\ndata: line2\n\ndata: solo\n\n";
        let frames = parse_all(stream);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].data, "line1\nline2");
        assert_eq!(frames[1].data, "solo");
    }

    #[test]
    fn heartbeats_and_comments_never_become_frames() {
        let stream = b": heartbeat\n\n:ping\n\ndata: x\n\n";
        let frames = parse_all(stream);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "x");
    }
}