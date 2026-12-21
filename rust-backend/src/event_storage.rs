use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

#[derive(Clone)]
pub(crate) enum EventValue {
    Null,
    Bool(bool),
    Signed(i64),
    Unsigned(u64),
    Float(f64),
    Text(String),
    List(Vec<EventValue>),
    Object(Arc<EventFields>),
}

#[derive(Clone)]
pub(crate) struct EventFields(pub(crate) Vec<(String, EventValue)>);

impl EventFields {
    fn get(&self, name: &str) -> Option<&EventValue> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    fn text(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            EventValue::Text(value) => Some(value),
            _ => None,
        }
    }

    fn set(&mut self, name: &str, value: EventValue) {
        if let Some((_, previous)) = self.0.iter_mut().find(|(key, _)| key == name) {
            *previous = value;
        } else {
            self.0.push((name.to_owned(), value));
        }
    }

    fn remove(&mut self, name: &str) -> Option<EventValue> {
        let index = self.0.iter().position(|(key, _)| key == name)?;
        Some(self.0.remove(index).1)
    }
}

pub(crate) struct StoredEvent {
    id: i64,
    pub(crate) fields: EventFields,
}

impl StoredEvent {
    pub(crate) fn restore(fields: EventFields) -> Option<Self> {
        let EventValue::Signed(id) = fields.get("id")? else {
            return None;
        };
        fields.text("type")?;
        Some(Self { id: *id, fields })
    }

    pub(crate) fn omit_internal(&self) -> bool {
        self.fields.text("type") == Some("message")
    }
}

pub(crate) fn flag_event_key(all: bool, flag: &str, operation: &str) -> String {
    if all {
        format!("all_flags/{flag}/{operation}")
    } else {
        format!("flags/{operation}/{flag}")
    }
}

pub(crate) fn acknowledgment(newest: Option<i64>, through: i64) -> &'static str {
    if newest.is_some_and(|id| through != id) {
        "missing"
    } else {
        "accepted"
    }
}

pub(crate) struct EventStorage {
    pub(crate) next_id: i64,
    pub(crate) cursor: Option<i64>,
    pub(crate) queue: VecDeque<StoredEvent>,
    pub(crate) virtual_events: Vec<(String, StoredEvent)>,
}

impl EventStorage {
    pub(crate) fn push(&mut self, mut fields: EventFields) -> Option<()> {
        let id = self.next_id;
        let next_id = id.checked_add(1)?;
        let kind = fields.text("type")?;
        let key = if kind == "update_message_flags" {
            let EventValue::Bool(all) = fields.get("all")? else {
                return None;
            };
            flag_event_key(*all, fields.text("flag")?, fields.text("operation")?)
        } else {
            kind.to_owned()
        };
        fields.set("id", EventValue::Signed(id));

        if key.starts_with("flags/") && !key.starts_with("flags/remove/read") {
            if !matches!(fields.get("messages"), Some(EventValue::List(_))) {
                return None;
            }
            if let Some((_, previous)) = self
                .virtual_events
                .iter_mut()
                .find(|(name, _)| *name == key)
            {
                let Some((_, EventValue::List(messages))) = previous
                    .fields
                    .0
                    .iter_mut()
                    .find(|(name, _)| name == "messages")
                else {
                    return None;
                };
                let Some(EventValue::List(additional)) = fields.remove("messages") else {
                    return None;
                };
                messages.extend(additional);
                previous.id = id;
                previous.fields.set("id", EventValue::Signed(id));
                if let Some(timestamp) = fields.remove("timestamp") {
                    previous.fields.set("timestamp", timestamp);
                }
            } else {
                self.virtual_events.push((key, StoredEvent { id, fields }));
            }
        } else {
            self.queue.push_back(StoredEvent { id, fields });
        }
        self.next_id = next_id;
        Some(())
    }

    pub(crate) fn acknowledge(&mut self, through: i64) -> &'static str {
        if self.cursor.is_some_and(|id| through < id) {
            return "stale";
        }
        while let Some(event) = self.queue.front() {
            if event.id > through {
                break;
            }
            self.cursor = Some(event.id);
            self.queue.pop_front();
        }
        acknowledgment(self.cursor, through)
    }

    pub(crate) fn empty(&self) -> bool {
        self.queue.is_empty() && self.virtual_events.is_empty()
    }

    pub(crate) fn merge(&mut self) {
        if self.virtual_events.is_empty() {
            return;
        }
        // The last virtual event wins duplicate virtual IDs from old dumps.
        // A regular event with the same ID stays before the virtual event.
        let virtual_by_id: BTreeMap<_, _> = self
            .virtual_events
            .drain(..)
            .map(|(_, event)| (event.id, event))
            .collect();
        let mut merged = VecDeque::with_capacity(self.queue.len() + virtual_by_id.len());
        let mut pending = virtual_by_id.into_values().peekable();
        for event in self.queue.drain(..) {
            while pending.peek().is_some_and(|earlier| earlier.id < event.id) {
                if let Some(earlier) = pending.next() {
                    merged.push_back(earlier);
                }
            }
            merged.push_back(event);
        }
        merged.extend(pending);
        self.queue = merged;
    }
}
