//! Replies read into the caller's own types.

use schemars::{JsonSchema, SchemaGenerator, generate::SchemaSettings};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{Client, Error, FinishReason, Message, Request, Response, Usage};

impl Client {
    /// Asks for a `T` and returns it with the reply it came from.
    ///
    /// The schema is derived from `T`. A reply that does not deserialize is shown the error and
    /// asked again, as many times as [`Client::extract_retries`] says. To check more than the
    /// shape, make deserialization fail, for example with `#[serde(try_from)]`.
    ///
    /// `T` should be a struct, since some providers only take an object. The usage in the
    /// returned [`Response`] is the total over all attempts.
    ///
    /// ```no_run
    /// # async fn run() -> Result<(), lang_api::Error> {
    /// use lang_api::{Client, Request};
    /// use schemars::JsonSchema;
    /// use serde::Deserialize;
    ///
    /// #[derive(Deserialize, JsonSchema)]
    /// struct City {
    ///     name: String,
    ///     country: String,
    /// }
    ///
    /// let request = Request::new("openai:gpt-4o-mini").user("Where is Pune?");
    /// let (city, _) = Client::from_env().extract::<City>(&request).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Extract`] if no attempt gave a `T`, or a reply did not finish normally.
    /// [`Error::Unsupported`] if the request already has a schema.
    pub async fn extract<T: DeserializeOwned + JsonSchema>(&self, request: &Request) -> Result<(T, Response), Error> {
        if request.schema.is_some() {
            return Err(Error::Unsupported("a schema of your own with extract".to_owned()));
        }
        let mut request = request.clone().schema(schema::<T>());
        let mut spent = Usage::default();
        let mut retries = self.extract_retries;
        loop {
            let mut response = self.send(&request).await?;
            spent.input_tokens += response.usage.input_tokens;
            spent.output_tokens += response.usage.output_tokens;
            spent.cached_input_tokens += response.usage.cached_input_tokens;
            response.usage = spent;

            // Asking again would not help a refusal, a cut off reply or a tool call.
            if response.finish != FinishReason::Stop {
                let reason = format!("the reply ended with {:?}", response.finish);
                return Err(failed(reason, response));
            }
            let error = match serde_json::from_str(&response.text()) {
                Ok(value) => return Ok((value, response)),
                Err(error) => error,
            };
            if retries == 0 {
                return Err(failed(error.to_string(), response));
            }
            retries -= 1;
            request = request.message(response.message).message(Message::user(format!(
                "That reply did not match the schema: {error}. Reply again with the corrected JSON only."
            )));
        }
    }
}

fn failed(reason: String, response: Response) -> Error {
    Error::Extract {
        reason,
        response: Box::new(response),
    }
}

/// The schema of `T`, in the form that the strictest providers take.
fn schema<T: JsonSchema>() -> Value {
    let mut settings = SchemaSettings::default();
    settings.meta_schema = None;
    let mut schema = SchemaGenerator::new(settings).into_root_schema_for::<T>().to_value();
    tighten(&mut schema);
    schema
}

/// Closes every object, requires all of its properties, and drops what some providers reject.
fn tighten(schema: &mut Value) {
    let Value::Object(fields) = schema else {
        return;
    };
    if let Some(Value::Object(properties)) = fields.get("properties") {
        let names: Vec<Value> = properties.keys().cloned().map(Value::String).collect();
        fields.insert("required".to_owned(), Value::Array(names));
        fields.insert("additionalProperties".to_owned(), Value::Bool(false));
    }
    // Added for Rust's integer types; deserializing checks the range anyway.
    let sized = fields
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|format| format.starts_with("int") || format.starts_with("uint"));
    if sized {
        for key in ["format", "minimum", "maximum"] {
            fields.remove(key);
        }
    }
    // Enums with data come out as `oneOf`, which OpenAI does not take.
    if let Some(choices) = fields.remove("oneOf") {
        fields.insert("anyOf".to_owned(), choices);
    }
    for (key, value) in fields {
        match (key.as_str(), value) {
            // Maps from names to schemas: the names are not keywords.
            ("properties" | "$defs", Value::Object(named)) => named.values_mut().for_each(tighten),
            ("anyOf" | "allOf" | "prefixItems", Value::Array(list)) => list.iter_mut().for_each(tighten),
            ("items" | "additionalProperties", value) => tighten(value),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use schemars::JsonSchema;
    use serde_json::json;

    use super::schema;

    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct Inner {
        format: String,
    }

    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct Outer {
        count: u32,
        note: Option<String>,
        properties: Vec<Inner>,
        named: BTreeMap<String, Inner>,
    }

    #[test]
    fn every_object_is_closed_and_fully_required() {
        let schema = schema::<Outer>();

        assert!(schema.get("$schema").is_none());
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["count", "named", "note", "properties"]));
        assert_eq!(schema["properties"]["count"], json!({ "type": "integer" }));
        assert_eq!(schema["properties"]["note"]["type"], json!(["string", "null"]));
        assert_eq!(schema["$defs"]["Inner"]["additionalProperties"], false);
        // A field named like a keyword is left alone.
        assert_eq!(schema["$defs"]["Inner"]["required"], json!(["format"]));
    }
}
