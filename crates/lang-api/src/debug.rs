//! Request debugging helpers.

use reqwest::{Request, header};

/// Renders a request as a `curl` command. Credential headers are redacted.
///
/// The body is included as is, so do not log the result if the body is sensitive.
pub fn to_curl(req: &Request) -> String {
    let mut cmd = format!("curl -X {} {}", req.method(), quote(req.url().as_str()));

    for (name, value) in req.headers() {
        let value = if value.is_sensitive()
            || name == header::AUTHORIZATION
            || name == header::PROXY_AUTHORIZATION
            || name == header::COOKIE
            || name == "api-key"
            || name == "x-api-key"
            || name == "x-goog-api-key"
        {
            "<redacted>"
        } else {
            match value.to_str() {
                Ok(value) => value,
                Err(_) => continue,
            }
        };
        cmd.push_str(&format!(" \\\n  -H {}", quote(&format!("{name}: {value}"))));
    }

    if let Some(body) = req.body().and_then(|b| b.as_bytes()) {
        match std::str::from_utf8(body) {
            Ok(body) => cmd.push_str(&format!(" \\\n  -d {}", quote(body))),
            Err(_) => cmd.push_str(" \\\n  --data-binary '<binary data>'"),
        }
    }

    cmd
}

/// Single-quotes a string for a POSIX shell.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credentials_and_escapes_quotes() {
        let req = reqwest::Client::new()
            .post("https://example.com/v1/responses")
            .bearer_auth("secret-token")
            .header("x-api-key", "other-secret")
            .body("it's")
            .build()
            .unwrap();

        let curl = to_curl(&req);

        assert!(!curl.contains("secret"));
        assert!(curl.contains("authorization: <redacted>"));
        assert!(curl.contains(r"-d 'it'\''s'"));
    }
}
