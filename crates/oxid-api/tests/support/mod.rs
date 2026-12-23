//! Stand-ins for a Redis that fails, and a way to read what the service logged.

use std::{
    io,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use oxid::configuration::CacheSettings;
use redis::aio::ConnectionManager;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};

const DEFAULT_REDIS: &str = "redis://127.0.0.1:6381";

fn redis_address() -> (String, u16) {
    let url = std::env::var("OXID_TEST_REDIS").unwrap_or_else(|_| DEFAULT_REDIS.to_owned());
    let url = url.strip_prefix("redis://").unwrap_or(&url);
    let (host, port) = url.rsplit_once(':').unwrap();

    (host.to_owned(), port.parse().unwrap())
}

async fn connect(host: String, port: u16) -> ConnectionManager {
    oxid::cache::connect(&CacheSettings {
        host,
        port,
        negative_ttl_seconds: 60,
        connect_timeout_seconds: 2,
    })
    .await
    .unwrap()
}

pub(super) async fn redis() -> ConnectionManager {
    let (host, port) = redis_address();
    connect(host, port).await
}

/// The same Redis through a local proxy. Stopping the task closes the port and
/// every connection, which is what an outage looks like from here.
pub(super) async fn redis_with_a_switch() -> (ConnectionManager, JoinHandle<()>) {
    let (host, port) = redis_address();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_port = listener.local_addr().unwrap().port();

    let proxy = tokio::spawn(async move {
        let mut links = JoinSet::new();
        while let Ok((mut client, _)) = listener.accept().await {
            let mut upstream = TcpStream::connect((host.as_str(), port)).await.unwrap();
            links.spawn(
                async move { tokio::io::copy_bidirectional(&mut client, &mut upstream).await },
            );
        }
    });

    (connect("127.0.0.1".to_owned(), local_port).await, proxy)
}

pub(super) async fn stop(proxy: JoinHandle<()>) {
    proxy.abort();
    assert!(proxy.await.is_err(), "the proxy must end by being stopped");
}

/// The same Redis through a proxy that drops the connection instead of passing
/// `command` on, so one operation fails while the ones before it work.
pub(super) async fn redis_dropping(command: &'static [u8]) -> ConnectionManager {
    let (host, port) = redis_address();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let mut upstream = TcpStream::connect((host.as_str(), port)).await.unwrap();
            tokio::spawn(async move {
                let (mut from_client, mut to_client) = client.split();
                let (mut from_redis, mut to_redis) = upstream.split();
                let requests = async {
                    let mut buffer = [0; 4096];
                    while let Ok(read @ 1..) = from_client.read(&mut buffer).await {
                        let chunk = buffer.get(..read).unwrap();
                        let refused = chunk.windows(command.len()).any(|part| part == command);
                        if refused || to_redis.write_all(chunk).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! {
                    () = requests => {}
                    _ = tokio::io::copy(&mut from_redis, &mut to_client) => {}
                }
            });
        }
    });

    connect("127.0.0.1".to_owned(), local_port).await
}

#[derive(Debug, Clone, Default)]
pub(super) struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    pub(super) fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }

    /// Messages logged for `address`, once the background sends have had a turn.
    pub(super) async fn messages_to(&self, address: &str) -> usize {
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.text().matches(&format!("to={address} ")).count()
    }
}

impl io::Write for Logs {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What this binary logs from the first call on, which is where the disabled mailer
/// puts its messages. The subscriber is global: a scoped one can miss a call site
/// that another test's thread reached first.
pub(super) fn logs() -> &'static Logs {
    static LOGS: OnceLock<Logs> = OnceLock::new();
    LOGS.get_or_init(|| {
        let logs = Logs::default();
        let writer = logs.clone();
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .init();
        logs
    })
}
