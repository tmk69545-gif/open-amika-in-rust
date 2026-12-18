//! OpenAmika personal-agent MCP library (`servers/openamika-agents/`, `D43`).

pub mod adapters;
pub mod jobs;
pub mod sse;

#[cfg(test)]
mod tests {
    use crate::adapters::hermes::looks_like_question;
    use crate::adapters::shown_url;
    use crate::jobs::JobStore;
    use crate::sse::parse_sse_chunks;

    #[test]
    fn shown_url_strips_credentials_paths_and_queries() {
        assert_eq!(
            shown_url("http://user:secret@127.0.0.1:8642/v1?k=1"),
            "http://127.0.0.1:8642"
        );
        assert_eq!(shown_url("https://[::1]:8787/api"), "https://[::1]:8787");
        assert_eq!(shown_url("not a url"), "its configured address");
    }

    #[test]
    fn job_store_evicts_oldest_terminal_jobs() {
        let store = JobStore::new(2);
        let j1 = store.create("hermes", "t1", "");
        j1.set_state("done", Some("ok".into()), None);
        let _j2 = store.create("hermes", "t2", "");
        let _j3 = store.create("hermes", "t3", "");
        assert!(store.get(&j1.id()).is_none());
        assert_eq!(store.all().len(), 2);
    }

    #[test]
    fn sse_parser_joins_multiline_data_and_skips_comments() {
        let chunks = parse_sse_chunks([
            ": keepalive",
            "event: message.interim",
            "data: line1",
            "data: line2",
            "",
        ]);
        assert_eq!(
            chunks,
            vec![(Some("message.interim".into()), "line1\nline2".into())]
        );
    }

    #[test]
    fn question_detector_checks_last_non_empty_line() {
        assert!(looks_like_question("Done looking.\nShould I proceed?"));
        assert!(looks_like_question("准备好了。\n现在继续吗？\n"));
        assert!(!looks_like_question("Was that clear?\nYes it was."));
    }
}
