use std::collections::BTreeMap;

use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeOwned, MapAccess, Visitor},
};
use serde_json::Value;

const PATCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch<Operations> {
    schemas: Option<[String; 1]>,
    #[serde(rename = "Operations")]
    operations: Operations,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PatchOperation {
    pub(super) op: String,
    pub(super) path: String,
    pub(super) value: Option<Value>,
}

#[cfg(test)]
impl PatchOperation {
    pub(super) fn parse(body: &[u8]) -> Option<Self> {
        let [operation] = parse_patch_operations(body)?;
        Some(operation)
    }
}

pub(super) fn parse_patch_operations<Operations: DeserializeOwned>(
    body: &[u8],
) -> Option<Operations> {
    let patch: Patch<Operations> = serde_json::from_slice(body).ok()?;
    if patch
        .schemas
        .is_some_and(|schemas| schemas[0] != PATCH_SCHEMA)
    {
        return None;
    }
    Some(patch.operations)
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Operation {
    WithPath(PatchOperation),
    WithoutPath(PathlessPatch),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PathlessPatch {
    pub(super) op: String,
    pub(super) value: OrderedAttributes,
}

pub(super) struct OrderedAttributes(pub(super) Vec<(String, Value)>);

impl OrderedAttributes {
    pub(super) fn order_custom(
        &mut self,
        fields: Option<&BTreeMap<String, String>>,
        order: Option<&[String]>,
    ) -> Option<()> {
        if self.0.is_empty() {
            return Some(());
        }
        let fields = fields?;
        if !self.0.iter().all(|(attribute, value)| {
            value.is_string() && fields.values().any(|name| name == attribute)
        }) {
            return None;
        }
        if self.0.len() > 1 {
            let order = order?;
            self.0
                .sort_by_key(|(attribute, _)| order.iter().position(|name| name == attribute));
        }
        Some(())
    }

    pub(super) fn custom_strings(&self) -> Option<Vec<(String, String)>> {
        self.0
            .iter()
            .map(|(attribute, value)| Some((attribute.clone(), value.as_str()?.to_owned())))
            .collect()
    }
}

impl<'de> Deserialize<'de> for OrderedAttributes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AttributesVisitor;

        impl<'de> Visitor<'de> for AttributesVisitor {
            type Value = OrderedAttributes;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("up to three ordered SCIM attributes")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                // django-scim2 expands a pathless object into operations in JSON key order.
                let mut attributes = Vec::new();
                while let Some(key) = map.next_key()? {
                    if attributes.len() == 3 || attributes.iter().any(|(name, _)| *name == key) {
                        return Err(de::Error::custom("Too many or duplicate SCIM attributes"));
                    }
                    attributes.push((key, map.next_value()?));
                }
                Ok(OrderedAttributes(attributes))
            }
        }

        deserializer.deserialize_map(AttributesVisitor)
    }
}
