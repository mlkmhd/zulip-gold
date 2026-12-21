use std::{
    collections::{HashMap, HashSet},
    io::{self, Read, Write},
    sync::Arc,
};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::event_storage::{EventFields, EventStorage, EventValue, StoredEvent};

const MAX_FRAME: u32 = 128 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Restore {
        queue: String,
        snapshot: Value,
    },
    Push {
        queue: String,
        event: Map<String, Value>,
    },
    PushMany {
        queues: Vec<String>,
        event: Map<String, Value>,
    },
    Acknowledge {
        queue: String,
        cursor: i64,
    },
    Empty {
        queue: String,
    },
    Contents {
        queue: String,
        include_internal: bool,
    },
    Snapshot {
        queue: String,
    },
    Drop {
        queues: Vec<String>,
    },
}

#[derive(Deserialize)]
struct Snapshot {
    next_event_id: i64,
    newest_pruned_id: Option<i64>,
    queue: Vec<Map<String, Value>>,
    #[serde(default)]
    virtual_events: Map<String, Value>,
}

fn from_json(value: Value) -> EventValue {
    match value {
        Value::Null => EventValue::Null,
        Value::Bool(value) => EventValue::Bool(value),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                EventValue::Signed(value)
            } else if let Some(value) = number.as_u64() {
                EventValue::Unsigned(value)
            } else {
                EventValue::Float(number.as_f64().expect("JSON float"))
            }
        }
        Value::String(value) => EventValue::Text(value),
        Value::Array(values) => EventValue::List(values.into_iter().map(from_json).collect()),
        Value::Object(object) => EventValue::Object(Arc::new(fields_from_json(object))),
    }
}

fn fields_from_json(object: Map<String, Value>) -> EventFields {
    EventFields(
        object
            .into_iter()
            .map(|(key, value)| (key, from_json(value)))
            .collect(),
    )
}

fn to_json(value: &EventValue) -> Value {
    match value {
        EventValue::Null => Value::Null,
        EventValue::Bool(value) => json!(value),
        EventValue::Signed(value) => json!(value),
        EventValue::Unsigned(value) => json!(value),
        EventValue::Float(value) => json!(value),
        EventValue::Text(value) => json!(value),
        EventValue::List(values) => Value::Array(values.iter().map(to_json).collect()),
        EventValue::Object(fields) => fields_to_json(fields, false),
    }
}

fn fields_to_json(fields: &EventFields, omit_internal: bool) -> Value {
    Value::Object(
        fields
            .0
            .iter()
            .filter(|(key, _)| !omit_internal || key != "internal_data")
            .map(|(key, value)| (key.clone(), to_json(value)))
            .collect(),
    )
}

impl Snapshot {
    fn restore(self) -> Option<EventStorage> {
        let mut virtual_ids = HashSet::new();
        for event in self.virtual_events.values() {
            let id = event.get("id")?.as_i64()?;
            if id >= self.next_event_id || !virtual_ids.insert(id) {
                return None;
            }
        }
        let queue = self
            .queue
            .into_iter()
            .map(|event| StoredEvent::restore(fields_from_json(event)))
            .collect::<Option<_>>()?;
        let virtual_events = self
            .virtual_events
            .into_iter()
            .map(|(name, event)| {
                let Value::Object(event) = event else {
                    return None;
                };
                Some((name, StoredEvent::restore(fields_from_json(event))?))
            })
            .collect::<Option<_>>()?;
        Some(EventStorage {
            next_id: self.next_event_id,
            cursor: self.newest_pruned_id,
            queue,
            virtual_events,
        })
    }
}

fn contents(storage: &EventStorage, include_internal: bool) -> Value {
    Value::Array(
        storage
            .queue
            .iter()
            .map(|event| fields_to_json(&event.fields, !include_internal && event.omit_internal()))
            .collect(),
    )
}

fn snapshot(queue: &str, storage: &EventStorage) -> Value {
    let mut snapshot = json!({
        "id": queue,
        "next_event_id": storage.next_id,
        "queue": contents(storage, true),
        "virtual_events": storage.virtual_events.iter().map(|(name, event)| {
            (name.clone(), fields_to_json(&event.fields, false))
        }).collect::<Map<_, _>>(),
    });
    if let Some(cursor) = storage.cursor {
        snapshot["newest_pruned_id"] = json!(cursor);
    }
    snapshot
}

fn store<'a>(
    queues: &'a mut HashMap<String, EventStorage>,
    queue: &str,
) -> io::Result<&'a mut EventStorage> {
    queues
        .get_mut(queue)
        .ok_or_else(|| invalid("Unknown event queue"))
}

fn process(queues: &mut HashMap<String, EventStorage>, request: Request) -> io::Result<Value> {
    Ok(match request {
        Request::Restore { queue, snapshot } => {
            if let Some(storage) = serde_json::from_value::<Snapshot>(snapshot)
                .ok()
                .and_then(Snapshot::restore)
            {
                queues.insert(queue, storage);
                json!(true)
            } else {
                json!(false)
            }
        }
        Request::Push { queue, event } => {
            json!(
                store(queues, &queue)?
                    .push(fields_from_json(event))
                    .is_some()
            )
        }
        Request::PushMany {
            queues: targets,
            event,
        } => {
            if targets.iter().any(|id| !queues.contains_key(id)) {
                return Err(invalid("Unknown event queue"));
            }
            let event = fields_from_json(event);
            let stored: Vec<_> = targets
                .iter()
                .map(|id| {
                    queues
                        .get_mut(id)
                        .expect("validated event queue")
                        .push(event.clone())
                        .is_some()
                })
                .collect();
            json!(stored)
        }
        Request::Acknowledge { queue, cursor } => json!(store(queues, &queue)?.acknowledge(cursor)),
        Request::Empty { queue } => json!(store(queues, &queue)?.empty()),
        Request::Contents {
            queue,
            include_internal,
        } => {
            let storage = store(queues, &queue)?;
            storage.merge();
            contents(storage, include_internal)
        }
        Request::Snapshot { queue } => snapshot(&queue, store(queues, &queue)?),
        Request::Drop { queues: removed } => {
            for queue in removed {
                queues.remove(&queue);
            }
            Value::Null
        }
    })
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn serve(mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    output.write_all(b"ZES1")?;
    output.flush()?;
    let mut queues = HashMap::new();
    let mut payload = Vec::new();
    loop {
        let mut header = [0; 4];
        if input.read(&mut header[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut header[1..])?;
        let size = u32::from_be_bytes(header);
        if !(1..=MAX_FRAME).contains(&size) {
            return Err(invalid("Invalid event storage request size"));
        }
        payload.resize(size as usize, 0);
        input.read_exact(&mut payload)?;
        let request = serde_json::from_slice(&payload)
            .map_err(|_| invalid("Invalid event storage request"))?;
        let reply = serde_json::to_vec(&process(&mut queues, request)?)
            .map_err(|_| invalid("Invalid event storage reply"))?;
        let size =
            u32::try_from(reply.len()).map_err(|_| invalid("Event storage reply too large"))?;
        output.write_all(&size.to_be_bytes())?;
        output.write_all(&reply)?;
        output.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_validates_targets_before_storing_in_any_queue() {
        let empty = || EventStorage {
            next_id: 0,
            cursor: None,
            queue: Default::default(),
            virtual_events: Vec::new(),
        };
        let mut queues = HashMap::from([
            ("first".to_owned(), empty()),
            ("second".to_owned(), empty()),
        ]);
        let event = || serde_json::from_value(json!({"type":"broadcast","value":"hello"})).unwrap();
        let failed = process(
            &mut queues,
            Request::PushMany {
                queues: vec!["first".to_owned(), "absent".to_owned()],
                event: event(),
            },
        );
        assert!(failed.is_err() && queues["first"].empty());
        let delivered = process(
            &mut queues,
            Request::PushMany {
                queues: vec!["first".to_owned(), "second".to_owned()],
                event: event(),
            },
        )
        .unwrap();
        assert_eq!(delivered, json!([true, true]));
        assert_eq!(
            contents(&queues["first"], false),
            contents(&queues["second"], false)
        );
        assert_eq!(queues["first"].next_id, 1);
        assert_eq!(queues["second"].next_id, 1);
    }

    #[test]
    fn stores_merges_prunes_and_releases_a_queue_over_frames() {
        let queue = "test-queue";
        let snapshot = json!({"queue":[], "next_event_id":0});
        let requests = [
            json!({"op":"restore", "queue":queue, "snapshot":snapshot}),
            json!({"op":"push", "queue":queue, "event":{
                "type":"message", "message":{"content":"سلام"}, "internal_data":{"ignored":true}
            }}),
            json!({"op":"push", "queue":queue, "event":{
                "type":"update_message_flags", "operation":"add", "flag":"read", "all":false, "messages":[1]
            }}),
            json!({"op":"push", "queue":queue, "event":{
                "type":"update_message_flags", "operation":"add", "flag":"read", "all":false, "messages":[2]
            }}),
            json!({"op":"contents", "queue":queue, "include_internal":false}),
            json!({"op":"acknowledge", "queue":queue, "cursor":0}),
            json!({"op":"snapshot", "queue":queue}),
            json!({"op":"drop", "queues":[queue]}),
            json!({"op":"restore", "queue":queue, "snapshot":snapshot}),
            json!({"op":"empty", "queue":queue}),
        ];
        let mut input = Vec::new();
        for request in requests {
            let frame = serde_json::to_vec(&request).unwrap();
            input.extend((frame.len() as u32).to_be_bytes());
            input.extend(frame);
        }
        let mut output = Vec::new();
        serve(input.as_slice(), &mut output).unwrap();
        assert_eq!(&output[..4], b"ZES1");
        let mut output = &output[4..];
        let mut replies = Vec::<Value>::new();
        while !output.is_empty() {
            let size = u32::from_be_bytes(output[..4].try_into().unwrap()) as usize;
            replies.push(serde_json::from_slice(&output[4..size + 4]).unwrap());
            output = &output[size + 4..];
        }
        assert_eq!(
            &replies[..4],
            [json!(true), json!(true), json!(true), json!(true)]
        );
        assert_eq!(
            replies[4],
            json!([
                {"id":0,"type":"message","message":{"content":"سلام"}},
                {"id":2,"type":"update_message_flags","operation":"add","flag":"read","all":false,"messages":[1,2]},
            ])
        );
        assert_eq!(replies[5], "accepted");
        assert_eq!(replies[6]["id"], queue);
        assert_eq!(replies[6]["next_event_id"], 3);
        assert_eq!(replies[6]["newest_pruned_id"], 0);
        assert_eq!(replies[6]["queue"], json!([replies[4][1]]));
        assert_eq!(&replies[7..], [Value::Null, json!(true), json!(true)]);
    }
}
