//! Renders core events on stderr as human lines or JSON lines (`--log json`).

use serde_json::{Map, Value as Json};
use std::io::Write;
use weftcheck_core::events::{Event, EventSink};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Human,
    Json,
    Quiet,
}

pub struct StderrSink {
    pub format: LogFormat,
}

impl EventSink for StderrSink {
    fn emit(&mut self, event: Event) {
        let mut err = std::io::stderr().lock();
        match self.format {
            LogFormat::Quiet => {}
            LogFormat::Json => {
                let mut m = Map::new();
                m.insert("event".into(), Json::from(event.name));
                m.extend(event.fields);
                let _ = writeln!(err, "{}", Json::Object(m));
            }
            LogFormat::Human => {
                let fields: Vec<String> = event
                    .fields
                    .iter()
                    .map(|(k, v)| match v {
                        Json::String(s) => format!("{k}={s}"),
                        other => format!("{k}={other}"),
                    })
                    .collect();
                let _ = writeln!(err, "weftcheck: {} {}", event.name, fields.join(" "));
            }
        }
    }
}
