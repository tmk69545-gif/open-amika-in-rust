//! Minimal Server-Sent Events line parser (`servers/openamika-agents/openamika_agents/sse.py`).

pub fn parse_sse_chunks<'a>(
    lines: impl IntoIterator<Item = &'a str>,
) -> Vec<(Option<String>, String)> {
    let mut out = Vec::new();
    let mut event: Option<String> = None;
    let mut data: Vec<&str> = Vec::new();
    for raw in lines {
        let line = raw.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if !data.is_empty() {
                out.push((event.take(), data.join("\n")));
                data.clear();
            } else {
                event = None;
            }
            continue;
        }
        if line.starts_with(':') {
            continue;
        }
        if let Some(ev) = line.strip_prefix("event:") {
            event = Some(ev.trim().to_string());
        } else if let Some(d) = line.strip_prefix("data:") {
            data.push(d.trim_start());
        }
    }
    if !data.is_empty() {
        out.push((event, data.join("\n")));
    }
    out
}

#[derive(Default)]
pub struct SseDecoder {
    event: Option<String>,
    data: Vec<String>,
}

impl SseDecoder {
    pub fn feed_line(&mut self, raw: &str) -> Option<(Option<String>, String)> {
        let line = raw.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if !self.data.is_empty() {
                let ev = self.event.take();
                let payload = self.data.join("\n");
                self.data.clear();
                return Some((ev, payload));
            }
            self.event = None;
            return None;
        }
        if line.starts_with(':') {
            return None;
        }
        if let Some(ev) = line.strip_prefix("event:") {
            self.event = Some(ev.trim().to_string());
        } else if let Some(d) = line.strip_prefix("data:") {
            self.data.push(d.trim_start().to_string());
        }
        None
    }

    pub fn finish(&mut self) -> Option<(Option<String>, String)> {
        if self.data.is_empty() {
            return None;
        }
        let ev = self.event.take();
        let payload = self.data.join("\n");
        self.data.clear();
        Some((ev, payload))
    }
}
