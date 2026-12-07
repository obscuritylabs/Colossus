//! Bounded, credential-free loopback provider used by native Desktop acceptance.
use serde_json::{Value, json};
use std::{
    io::{Read as _, Write as _},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub(crate) struct Server {
    pub(crate) origin: String,
    stop: Arc<AtomicBool>,
    task: Option<JoinHandle<()>>,
}

impl Server {
    pub(crate) fn start(expected_calls: usize, completion: fn(&Value, usize) -> Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&stop);
        let task = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_mins(6);
            let mut calls = 0;
            while calls < expected_calls
                && !cancelled.load(Ordering::Acquire)
                && Instant::now() < deadline
            {
                let (mut stream, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(error) => panic!("loopback accept failed: {}", error.kind()),
                };
                configure_stream(&stream);
                let body = request(&mut stream);
                let reply = completion(&body, calls);
                let body = serde_json::to_vec(&reply).unwrap();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                stream.write_all(&body).unwrap();
                calls += 1;
            }
            assert_eq!(
                calls, expected_calls,
                "every expected provider request must reach the fixture"
            );
        });
        Self {
            origin,
            stop,
            task: Some(task),
        }
    }
    pub(crate) fn finish(mut self) {
        self.task
            .take()
            .unwrap()
            .join()
            .expect("provider discovery evidence");
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(task) = self.task.take() {
            let _ = task.join();
        }
    }
}

fn configure_stream(stream: &TcpStream) {
    // Winsock can inherit the listener's nonblocking mode. The request reader
    // uses bounded blocking reads, so reset it before applying socket timeouts.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
}

#[test]
fn discovery_request_waits_for_delayed_header_and_body_fragments() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    // Exercise inherited nonblocking mode explicitly, independent of whether
    // the current OS carries it from the listener onto the accepted socket.
    stream.set_nonblocking(true).unwrap();
    configure_stream(&stream);
    let (sent, received) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || sent.send(request(&mut stream)).unwrap());
    let pending = || {
        assert!(
            matches!(
                received.recv_timeout(Duration::from_millis(50)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "incomplete HTTP request must wait within the existing read deadline"
        );
    };
    pending();
    let body = br#"{"fixture":"fragmented discovery request"}"#;
    write!(
        client,
        "POST /v1/chat/completions HTTP/1.1\r\nContent-Length: {}\r\n",
        body.len()
    )
    .unwrap();
    pending();
    client.write_all(b"\r\n").unwrap();
    client.write_all(&body[..7]).unwrap();
    pending();
    client.write_all(&body[7..]).unwrap();
    assert_eq!(
        received.recv_timeout(Duration::from_secs(10)).unwrap(),
        json!({"fixture":"fragmented discovery request"})
    );
    reader.join().unwrap();
}

fn request(stream: &mut TcpStream) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        assert!(header.len() < 16 * 1024, "bounded HTTP headers");
        let mut byte = [0];
        read_bounded(stream, &mut byte, deadline);
        header.push(byte[0]);
    }
    let header = String::from_utf8(header).unwrap();
    assert!(header.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
    assert!(
        !header
            .lines()
            .any(|line| line.to_ascii_lowercase().starts_with("authorization:")),
        "fixture must not receive provider credentials"
    );
    let length = header
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .unwrap()
        .1
        .trim()
        .parse::<usize>()
        .unwrap();
    assert!(
        length <= 2 * 1024 * 1024,
        "bounded synthetic provider request"
    );
    let mut body = vec![0; length];
    read_bounded(stream, &mut body, deadline);
    serde_json::from_slice(&body).unwrap()
}

fn read_bounded(stream: &mut TcpStream, mut bytes: &mut [u8], deadline: Instant) {
    while !bytes.is_empty() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "synthetic request deadline exceeded");
        stream.set_read_timeout(Some(remaining)).unwrap();
        let count = stream.read(bytes).expect("bounded synthetic request read");
        assert!(count > 0, "synthetic request ended early");
        bytes = &mut bytes[count..];
    }
}
