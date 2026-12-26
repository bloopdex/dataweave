//! Structured events (docs/architecture.md § Observability). The core emits; the CLI renders them as
//! human lines or JSON lines on stderr. Events never carry row values — only names, counts and durations.

use serde_json::{Map, Value as Json};

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: &'static str,
    pub fields: Map<String, Json>,
}

impl Event {
    pub fn new(name: &'static str) -> Self {
        Event {
            name,
            fields: Map::new(),
        }
    }
    pub fn field(mut self, key: &str, value: impl Into<Json>) -> Self {
        self.fields.insert(key.to_string(), value.into());
        self
    }
}

pub trait EventSink {
    fn emit(&mut self, event: Event);
}

/// Discards events.
pub struct NullSink;

impl EventSink for NullSink {
    fn emit(&mut self, _: Event) {}
}

/// Keeps events in memory (used by tests and by reports).
#[derive(Default)]
pub struct VecSink(pub Vec<Event>);

impl EventSink for VecSink {
    fn emit(&mut self, event: Event) {
        self.0.push(event);
    }
}
