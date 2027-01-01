//! One span for each model call, named as OpenTelemetry's GenAI conventions name it. Without the
//! `otel` feature this does nothing. Prompts and replies are never put in a span.

#[cfg(not(feature = "otel"))]
pub(crate) use off::Call;
#[cfg(feature = "otel")]
pub(crate) use on::Call;

#[cfg(not(feature = "otel"))]
mod off {
    use axum::http::HeaderMap;
    use lang_api::{Embeddings, Request, Response};

    pub(crate) struct Call;

    impl Call {
        pub(crate) fn start(_: &HeaderMap, _: &Request, _: bool) -> Self {
            Self
        }

        pub(crate) fn embed(_: &HeaderMap) -> Self {
            Self
        }

        pub(crate) fn sent_to(&mut self, _: &str, _: &'static str) {}

        pub(crate) fn replied(&mut self, _: &Response) {}

        pub(crate) fn embedded(&mut self, _: &Embeddings) {}

        pub(crate) fn failed(&mut self, _: &str) {}
    }
}

#[cfg(feature = "otel")]
mod on {
    use axum::http::HeaderMap;
    use lang_api::{Embeddings, FinishReason, Request, Response};
    use opentelemetry::global::{self, BoxedSpan};
    use opentelemetry::propagation::{Extractor, TextMapPropagator};
    use opentelemetry::trace::{Span, SpanKind, Status, Tracer};
    use opentelemetry::{Array, KeyValue, StringValue, Value};
    use opentelemetry_sdk::propagation::TraceContextPropagator;

    /// The span of one call, which ends when this is dropped.
    pub(crate) struct Call {
        span: BoxedSpan,
        operation: &'static str,
        /// The model and the kind of provider last tried.
        target: Option<(String, &'static str)>,
        stream: bool,
        ended: bool,
    }

    /// Reads `traceparent`, so that the span joins the caller's trace.
    struct Headers<'a>(&'a HeaderMap);

    impl Extractor for Headers<'_> {
        fn get(&self, key: &str) -> Option<&str> {
            self.0.get(key).and_then(|value| value.to_str().ok())
        }

        fn keys(&self) -> Vec<&str> {
            self.0.keys().map(|name| name.as_str()).collect()
        }
    }

    impl Call {
        pub(crate) fn start(headers: &HeaderMap, request: &Request, stream: bool) -> Self {
            let mut call = Self::begin(headers, "chat");
            let span = &mut call.span;
            span.set_attribute(KeyValue::new("gen_ai.request.stream", stream));
            if let Some(limit) = request.max_output_tokens {
                span.set_attribute(KeyValue::new("gen_ai.request.max_tokens", i64::from(limit)));
            }
            if let Some(temperature) = request.temperature {
                span.set_attribute(KeyValue::new("gen_ai.request.temperature", f64::from(temperature)));
            }
            call.stream = stream;
            call
        }

        pub(crate) fn embed(headers: &HeaderMap) -> Self {
            Self::begin(headers, "embeddings")
        }

        fn begin(headers: &HeaderMap, operation: &'static str) -> Self {
            let parent = TraceContextPropagator::new().extract(&Headers(headers));
            let tracer = global::tracer("lang-api-gateway");
            let mut span = tracer
                .span_builder(operation)
                .with_kind(SpanKind::Client)
                .start_with_context(&tracer, &parent);
            span.set_attribute(KeyValue::new("gen_ai.operation.name", operation));
            Self {
                span,
                operation,
                target: None,
                stream: false,
                ended: false,
            }
        }

        /// A target being tried, as `provider:model`, with the format its provider speaks.
        pub(crate) fn sent_to(&mut self, model: &str, format: &'static str) {
            let provider = match format {
                "anthropic-messages" => "anthropic",
                format if format.starts_with("gemini") => "gcp.gemini",
                _ => "openai",
            };
            let model = model.split_once(':').map_or(model, |(_, model)| model);
            self.target = Some((model.to_owned(), provider));
        }

        pub(crate) fn replied(&mut self, reply: &Response) {
            let finish = match &reply.finish {
                FinishReason::Stop => "stop".to_owned(),
                FinishReason::Length => "length".to_owned(),
                FinishReason::ToolCalls => "tool_call".to_owned(),
                FinishReason::Refusal => "content_filter".to_owned(),
                FinishReason::Other(other) => other.clone(),
                _ => "unknown".to_owned(),
            };
            let tokens = |count| i64::try_from(count).unwrap_or(i64::MAX);
            self.finish(finish);
            for attribute in [
                KeyValue::new("gen_ai.response.id", reply.id.clone()),
                KeyValue::new("gen_ai.response.model", reply.model.clone()),
                KeyValue::new("gen_ai.usage.input_tokens", tokens(reply.usage.input_tokens)),
                KeyValue::new("gen_ai.usage.output_tokens", tokens(reply.usage.output_tokens)),
                KeyValue::new(
                    "gen_ai.usage.cache_read.input_tokens",
                    tokens(reply.usage.cached_input_tokens),
                ),
                KeyValue::new(
                    "gen_ai.usage.cache_creation.input_tokens",
                    tokens(reply.usage.cache_write_tokens),
                ),
            ] {
                self.span.set_attribute(attribute);
            }
        }

        pub(crate) fn embedded(&mut self, reply: &Embeddings) {
            let tokens = i64::try_from(reply.usage.input_tokens).unwrap_or(i64::MAX);
            self.span
                .set_attribute(KeyValue::new("gen_ai.response.model", reply.model.clone()));
            self.span
                .set_attribute(KeyValue::new("gen_ai.usage.input_tokens", tokens));
            self.ended = true;
        }

        /// `kind` is a status, `login` or `transport`. The provider's message is left out, since it can
        /// repeat parts of the request.
        pub(crate) fn failed(&mut self, kind: &str) {
            self.span.set_attribute(KeyValue::new("error.type", kind.to_owned()));
            self.span.set_status(Status::error(""));
            self.ended = true;
        }

        fn finish(&mut self, reason: String) {
            let reasons = Value::Array(Array::String(vec![StringValue::from(reason)]));
            self.span
                .set_attribute(KeyValue::new("gen_ai.response.finish_reasons", reasons));
            self.ended = true;
        }
    }

    impl Drop for Call {
        fn drop(&mut self) {
            // A stream the client stopped reading.
            if !self.ended && self.stream {
                self.finish("interrupted".to_owned());
            }
            if let Some((model, provider)) = self.target.take() {
                self.span.update_name(format!("{} {model}", self.operation));
                self.span.set_attribute(KeyValue::new("gen_ai.request.model", model));
                self.span.set_attribute(KeyValue::new("gen_ai.provider.name", provider));
            }
        }
    }
}
