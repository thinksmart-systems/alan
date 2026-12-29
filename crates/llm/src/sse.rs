use std::borrow::Cow;
use std::convert::Infallible;

/// Incremental server-sent event data shared by provider and MCP transports.
#[derive(Debug, Default)]
pub struct SseEventParser {
    line: Vec<u8>,
    data_lines: Vec<String>,
    started: bool,
    after_cr: bool,
}

impl SseEventParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Providers tolerate incomplete character encodings in generated text.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        let Ok(events) = self.push_with(chunk, |line| {
            Ok::<_, Infallible>(String::from_utf8_lossy(line))
        });
        events
    }

    /// Protocol clients require valid UTF-8 and a blank line before dispatch.
    /// Discard this parser on error.
    pub fn try_push(&mut self, chunk: &[u8]) -> Result<Vec<String>, std::str::Utf8Error> {
        self.push_with(chunk, |line| std::str::from_utf8(line).map(Cow::Borrowed))
    }

    fn push_with<E>(
        &mut self,
        chunk: &[u8],
        decode: impl Fn(&[u8]) -> Result<Cow<'_, str>, E>,
    ) -> Result<Vec<String>, E> {
        let mut events = Vec::new();
        let mut line = std::mem::take(&mut self.line);
        for &byte in chunk {
            // A CR completes its line immediately, even at a chunk boundary.
            let after_cr = std::mem::replace(&mut self.after_cr, byte == b'\r');
            if byte == b'\n' && after_cr {
                continue;
            }
            if matches!(byte, b'\r' | b'\n') {
                self.process_line(&decode(&line)?, &mut events);
                line.clear();
            } else {
                line.push(byte);
            }
        }
        self.line = line;
        Ok(events)
    }

    /// Providers also accept a final event without a terminating blank line.
    pub fn finish(&mut self) -> Vec<String> {
        let mut events = Vec::new();
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.process_line(&String::from_utf8_lossy(&line), &mut events);
        }
        self.flush_event(&mut events);
        events
    }

    fn process_line(&mut self, mut line: &str, events: &mut Vec<String>) {
        if !self.started {
            self.started = true;
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        if line.is_empty() {
            self.flush_event(events);
        } else if line == "data" {
            self.data_lines.push(String::new());
        } else if let Some(value) = line.strip_prefix("data:") {
            self.data_lines
                .push(value.strip_prefix(' ').unwrap_or(value).to_owned());
        }
    }

    fn flush_event(&mut self, events: &mut Vec<String>) {
        if !self.data_lines.is_empty() {
            events.push(self.data_lines.join("\n"));
            self.data_lines.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SseEventParser;

    #[test]
    fn test_sse_parser_parses_single_event() {
        let mut parser = SseEventParser::new();
        let events = parser.push(
            br#"data: {"ok":true}

"#,
        );
        assert_eq!(events, vec![r#"{"ok":true}"#.to_string()]);
    }

    #[test]
    fn test_sse_parser_parses_multiline_data() {
        let mut parser = SseEventParser::new();
        let events = parser.push(b"event: message\ndata: first\ndata: second\n\n");
        assert_eq!(events, vec!["first\nsecond".to_string()]);
    }

    #[test]
    fn test_sse_parser_handles_utf8_split_across_chunks() {
        let mut parser = SseEventParser::new();
        let full = "data: 😀\n\n".as_bytes();
        let split_index = "data: ".len() + 1;

        let first = parser.push(&full[..split_index]);
        assert!(first.is_empty());

        let second = parser.push(&full[split_index..]);
        assert_eq!(second, vec!["😀".to_string()]);
    }

    #[test]
    fn test_sse_parser_handles_crlf() {
        let mut parser = SseEventParser::new();
        let events = parser.push(b"data: hello\r\n\r\n");
        assert_eq!(events, vec!["hello".to_string()]);
    }

    #[test]
    fn test_sse_parser_finish_flushes_last_event_without_terminator() {
        let mut parser = SseEventParser::new();
        assert!(parser.push(b"data: tail").is_empty());
        assert_eq!(parser.finish(), vec!["tail".to_string()]);
    }

    #[test]
    fn complete_events_are_independent_of_chunk_boundaries() {
        let body =
            "\u{feff}data: 项目\r\ndata\r\ndata: 二\r\n\r\n: keepalive\rdata: OK\r\rdata: tail";
        for cut in 0..=body.len() {
            let mut parser = SseEventParser::new();
            let mut got = parser.try_push(&body.as_bytes()[..cut]).unwrap();
            got.extend(parser.try_push(&body.as_bytes()[cut..]).unwrap());
            assert_eq!(got, ["项目\n\n二", "OK"]);
            assert_eq!(parser.finish(), ["tail"]);
        }
    }

    #[test]
    fn rpc_requires_valid_utf8_while_provider_text_keeps_replacement_behavior() {
        let body = b"data: \xff\n\n";
        assert!(SseEventParser::new().try_push(body).is_err());
        assert_eq!(SseEventParser::new().push(body), ["\u{fffd}"]);
    }
}
