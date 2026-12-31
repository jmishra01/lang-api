use serde_json::{Value, json};

use super::openai_chat::check_error;
use super::{EmbedProtocol, array, index, string};
use crate::{EmbedRequest, Embeddings, Error};

/// OpenAI's embeddings, which belong to neither of its other APIs and which most compatible
/// servers also have.
pub(super) struct OpenAiEmbed;

impl EmbedProtocol for OpenAiEmbed {
    fn path(&self, _model: &str) -> String {
        "/embeddings".to_owned()
    }

    fn encode(&self, model: &str, request: &EmbedRequest) -> Result<Value, Error> {
        let mut body = json!({ "model": model, "input": request.input });
        if let Some(dimensions) = request.dimensions {
            body["dimensions"] = json!(dimensions);
        }
        for (key, value) in &request.extra {
            body[key.as_str()] = value.clone();
        }
        Ok(body)
    }

    fn decode(&self, body: Value) -> Result<Embeddings, Error> {
        check_error(&body)?;
        let mut vectors = array(&body, "data")?
            .iter()
            .map(|item| Ok((index(item, "index")?, vector(item)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        vectors.sort_by_key(|&(index, _)| index);
        // A vector must not end up with another text.
        if vectors.iter().enumerate().any(|(at, &(index, _))| at != index) {
            return Err(Error::Decode("embeddings are missing or repeated".to_owned()));
        }
        let vectors = vectors.into_iter().map(|(_, vector)| vector).collect();
        let mut embeddings = Embeddings::new(string(&body, "model")?, vectors);
        embeddings.usage.input_tokens = body["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
        Ok(embeddings)
    }
}

#[allow(clippy::cast_possible_truncation)] // Models compute in no more than an f32 holds.
fn vector(item: &Value) -> Result<Vec<f32>, Error> {
    array(item, "embedding")?
        .iter()
        .map(|number| number.as_f64().map(|number| number as f32))
        .collect::<Option<_>>()
        .ok_or_else(|| Error::Decode("an embedding holds something other than numbers".to_owned()))
}
