//! How a provider is told who is asking, with a local server that stands in for it.
#![cfg(feature = "openai")]

#[path = "common/server.rs"]
mod server;

use std::error::Error as _;
use std::sync::atomic::{AtomicU32, Ordering};

use lang_api::protocol::{OpenAi, OpenAiChat};
use lang_api::{Auth, Client, EmbedRequest, Error, Event, Request};
use server::serve_each;

const MODELS: (&str, &str, &str) = ("200 OK", "", r#"{"data":[]}"#);

#[tokio::test]
async fn a_key_can_go_in_a_header_of_its_own() {
    let vector = r#"{"data":[{"embedding":[1],"index":0}],"model":"m","usage":{"prompt_tokens":1}}"#;
    let (url, server) = serve_each(vec![MODELS, ("200 OK", "", vector)]);
    let client = Client::new().provider_with("azure", OpenAi, Auth::header("api-key", "test-key"), url);

    client.list_models_raw("azure").await.unwrap();
    client.embed(&EmbedRequest::new("azure:m").text("hi")).await.unwrap();

    for request in server.join().unwrap() {
        assert!(request.contains("api-key: test-key"));
        assert!(!request.contains("authorization"));
    }
}

#[tokio::test]
async fn a_token_is_asked_for_before_each_request() {
    let (url, server) = serve_each(vec![MODELS, MODELS]);
    let count = AtomicU32::new(0);
    let auth = Auth::token(move || {
        let number = count.fetch_add(1, Ordering::Relaxed);
        async move { Ok::<_, std::io::Error>(format!("token-{number}")) }
    });
    let client = Client::new().provider_with("azure", OpenAi, auth, url);

    client.list_models_raw("azure").await.unwrap();
    client.clone().list_models_raw("azure").await.unwrap();

    let requests = server.join().unwrap();
    assert!(requests[0].contains("authorization: Bearer token-0"));
    assert!(requests[1].contains("authorization: Bearer token-1"));
}

#[tokio::test]
async fn a_failed_login_sends_nothing() {
    let auth = Auth::token(|| async { Err::<String, _>("signed out") });
    // Nothing listens there, so a request would fail in another way.
    let client = Client::new().provider_with("azure", OpenAi, auth, "http://127.0.0.1:1");

    let error = client.send(&Request::new("azure:m").user("hi")).await.unwrap_err();

    assert!(matches!(error, Error::Auth(_)));
    assert!(error.to_string().contains("signed out"));
    assert!(error.source().is_some());
}

// Made from Azure's documentation, not recorded: it reports on its content filter in a first chunk
// without choices, and beside the text.
#[tokio::test]
async fn reports_of_azures_content_filter_do_not_disturb_a_stream() {
    let stream = concat!(
        "data: {\"id\":\"\",\"model\":\"\",\"choices\":[],\"prompt_filter_results\":[{\"prompt_index\":0,\"content_filter_results\":{\"hate\":{\"filtered\":false}}}]}\n\n",
        "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"content_filter_results\":{},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let (url, server) = serve_each(vec![("200 OK", "", stream)]);
    let auth = Auth::header("api-key", "test-key");
    let client = Client::new().provider_with("azure-chat", OpenAiChat::default(), auth, url);

    let mut stream = client.stream(&Request::new("azure-chat:m").user("hi")).await.unwrap();

    assert_eq!(stream.next().await.unwrap(), Some(Event::Text("hi".into())));
    assert!(matches!(stream.next().await.unwrap(), Some(Event::Done(reply)) if reply.model == "m"));
    server.join().unwrap();
}
