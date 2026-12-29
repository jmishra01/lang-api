//! A local server that stands in for a provider.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

/// Serves one response per connection, given as status, extra header lines and body,
/// and returns the requests that arrived.
pub fn serve_each<S>(replies: Vec<(S, S, S)>) -> (String, thread::JoinHandle<Vec<String>>)
where
    S: AsRef<str> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        replies
            .into_iter()
            .map(|(status, headers, body)| {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                let (status, headers, body) = (status.as_ref(), headers.as_ref(), body.as_ref());
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
                request
            })
            .collect()
    });
    (url, handle)
}

/// Reads the head and the whole body, so closing the socket does not reset the connection.
fn read_request(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let text = String::from_utf8_lossy(&request);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |value| value.parse().unwrap());
            if body.len() >= length {
                return text.into_owned();
            }
        }
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0, "connection closed early");
        request.extend_from_slice(&chunk[..read]);
    }
}
