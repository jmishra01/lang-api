//! OpenAI's embeddings format, as a server needs it.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lang_api::{EmbedRequest, Embeddings, Error};
use serde::Serialize;
use serde_json::{Map, Value};

/// A decoded request.
pub(crate) struct Incoming {
    pub(crate) request: EmbedRequest,
    /// Whether the client wants vectors as encoded bytes, which OpenAI's own clients ask for.
    pub(crate) base64: bool,
    /// Fields that [`EmbedRequest`] has no place for.
    pub(crate) others: Map<String, Value>,
}

pub(crate) fn decode(body: Value) -> Result<Incoming, Error> {
    let wrong = |what: &str| Error::Decode(what.to_owned());
    let Value::Object(mut fields) = body else {
        return Err(wrong("the body is not an object"));
    };
    let Some(Value::String(model)) = fields.remove("model") else {
        return Err(wrong("missing string field \"model\""));
    };
    let mut request = EmbedRequest::new(model);
    request.input = match fields.remove("input") {
        Some(Value::String(text)) => vec![text],
        Some(Value::Array(items)) => items.into_iter().map(text).collect::<Result<_, _>>()?,
        _ => return Err(wrong("\"input\" must be a text or a list of texts")),
    };
    if request.input.is_empty() {
        return Err(wrong("\"input\" is empty"));
    }
    if let Some(dimensions) = fields.remove("dimensions").filter(|value| !value.is_null()) {
        let dimensions = dimensions.as_u64().and_then(|number| u32::try_from(number).ok());
        request.dimensions = Some(dimensions.ok_or_else(|| wrong("\"dimensions\" must be a whole number"))?);
    }
    let base64 = match fields.remove("encoding_format") {
        None | Some(Value::Null) => false,
        Some(format) if format == "float" => false,
        Some(format) if format == "base64" => true,
        Some(_) => return Err(wrong("\"encoding_format\" must be float or base64")),
    };
    Ok(Incoming {
        request,
        base64,
        others: fields,
    })
}

fn text(item: Value) -> Result<String, Error> {
    match item {
        Value::String(text) => Ok(text),
        // Their numbers mean other words to another model, which would go unnoticed.
        Value::Number(_) | Value::Array(_) => Err(Error::Unsupported("tokens as input; send text".to_owned())),
        _ => Err(Error::Decode("\"input\" must be a text or a list of texts".to_owned())),
    }
}

#[derive(Serialize)]
struct List<'a> {
    object: &'static str,
    data: Vec<Item<'a>>,
    model: &'a str,
    usage: Used,
}

#[derive(Serialize)]
struct Item<'a> {
    object: &'static str,
    index: usize,
    embedding: Vector<'a>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Vector<'a> {
    Numbers(&'a [f32]),
    Bytes(String),
}

#[derive(Serialize)]
struct Used {
    prompt_tokens: u64,
    total_tokens: u64,
}

pub(crate) fn encode(reply: &Embeddings, base64: bool) -> Result<String, Error> {
    let vector = |vector: &'_ Vec<f32>| {
        let bytes: Vec<u8> = vector.iter().flat_map(|number| number.to_le_bytes()).collect();
        STANDARD.encode(bytes)
    };
    let data = reply.vectors.iter().enumerate().map(|(index, numbers)| Item {
        object: "embedding",
        index,
        embedding: if base64 {
            Vector::Bytes(vector(numbers))
        } else {
            Vector::Numbers(numbers)
        },
    });
    let list = List {
        object: "list",
        data: data.collect(),
        model: &reply.model,
        usage: Used {
            prompt_tokens: reply.usage.input_tokens,
            total_tokens: reply.usage.input_tokens,
        },
    };
    serde_json::to_string(&list).map_err(|error| Error::Decode(error.to_string()))
}
