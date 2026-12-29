/// Splits a server-sent event stream into the `data` of each event.
///
/// Bytes may be fed in any sizes. Event names are ignored: both providers repeat the type in the data.
#[derive(Default)]
pub(crate) struct Sse {
    buffer: Vec<u8>,
    data: Option<String>,
}

impl Sse {
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next complete event, if the bytes fed so far hold one.
    pub(crate) fn next_data(&mut self) -> Option<String> {
        while let Some(end) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            // Only whole lines are decoded, so a character split across chunks stays intact.
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if let Some(data) = self.data.take() {
                    return Some(data);
                }
            } else if let Some(value) = line.strip_prefix("data:") {
                let value = value.strip_prefix(' ').unwrap_or(value);
                match &mut self.data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(value);
                    }
                    None => self.data = Some(value.to_owned()),
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::Sse;

    #[test]
    fn reassembles_events_fed_one_byte_at_a_time() {
        let input = "event: a\r\ndata: {\"t\":\"é\"}\r\n\r\n: comment\n\ndata: one\ndata:two\n\ndata: unfinished\n";
        let mut sse = Sse::default();
        let mut events = Vec::new();
        for byte in input.as_bytes() {
            sse.feed(&[*byte]);
            events.extend(sse.next_data());
        }
        assert_eq!(events, ["{\"t\":\"é\"}", "one\ntwo"]);
    }
}
