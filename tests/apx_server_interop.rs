//! Live integration tests against a real `apx-server` process over TCP and UNIX sockets.

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use apx::{Client, ReconnectConfig, Value};

static TEST_COUNTER: AtomicU32 = AtomicU32::new(1);

fn find_apx_server() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("APX_SERVER_BIN") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }
    for candidate in ["/usr/local/bin/apx-server", "/usr/bin/apx-server"] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn reserve_free_tcp_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

struct ApxServerGuard {
    child: Option<Child>,
    tcp_port: u16,
    unix_path: Option<PathBuf>,
}

impl ApxServerGuard {
    fn start(bin: &PathBuf, tcp_port: u16, unix_path: Option<PathBuf>) -> Self {
        if let Some(ref p) = unix_path {
            let _ = std::fs::remove_file(p);
        }

        let cfg = match &unix_path {
            Some(p) => format!(
                r#"{{"tcp-port": {}, "unix-file": "{}"}}"#,
                tcp_port,
                p.display()
            ),
            None => format!(r#"{{"tcp-port": {}}}"#, tcp_port),
        };

        let child = Command::new(bin)
            .args(["--socket-config", &cfg])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn apx-server");

        let guard = Self {
            child: Some(child),
            tcp_port,
            unix_path,
        };
        guard.wait_ready(Duration::from_secs(3));
        guard
    }

    fn wait_ready(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let addr = format!("127.0.0.1:{}", self.tcp_port).parse().unwrap();
        while Instant::now() < deadline {
            if TcpStream::connect_timeout(&addr, Duration::from_millis(50)).is_ok() {
                if let Some(ref p) = self.unix_path {
                    if p.exists() {
                        return;
                    }
                } else {
                    return;
                }
            }
            thread::sleep(Duration::from_millis(15));
        }
        panic!(
            "apx-server did not become ready on TCP port {} within {:?}",
            self.tcp_port, timeout
        );
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(ref p) = self.unix_path {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Drop for ApxServerGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

#[test]
fn tcp_client_to_client_signal_exchange_with_live_apx_server() {
    let Some(bin) = find_apx_server() else {
        eprintln!("skipping live apx-server test (apx-server not found)");
        return;
    };

    let tcp_port = reserve_free_tcp_port();
    let _server = ApxServerGuard::start(&bin, tcp_port, None);

    let provider_def = r#"APX/1.3
N"SpeedProvider"
P"VehicleSpeed"S:=0
R"IsVehicleMoving"b:=0
"#;
    let consumer_def = r#"APX/1.3
N"SimpleClient"
P"IsVehicleMoving"b:=0
R"VehicleSpeed"S:=0
"#;

    let provider = Client::new();
    provider.on_error(|code, name| eprintln!("provider NACK: code={code} node={name}"));
    provider.create_node(provider_def).unwrap();
    let consumer = Client::new();
    consumer.on_error(|code, name| eprintln!("consumer NACK: code={code} node={name}"));
    consumer.create_node(consumer_def).unwrap();

    // Consumer reacts to VehicleSpeed by updating IsVehicleMoving from inside callback!
    let (moving_tx, moving_rx) = mpsc::channel::<bool>();
    provider
        .on_port("IsVehicleMoving", move |val| {
            let _ = moving_tx.send(val.as_bool().unwrap());
        })
        .unwrap();

    let consumer_handle = consumer.handle();
    let observed_speed = Arc::new(AtomicU16::new(0));
    let observed_speed_cb = Arc::clone(&observed_speed);
    consumer
        .on_port("VehicleSpeed", move |val| {
            let speed = val.as_u16().unwrap();
            observed_speed_cb.store(speed, Ordering::SeqCst);
            let _ = consumer_handle.write("IsVehicleMoving", speed > 0);
        })
        .unwrap();

    provider.connect_tcp("127.0.0.1", tcp_port).unwrap();
    consumer.connect_tcp("127.0.0.1", tcp_port).unwrap();

    assert!(provider.wait_connected(Duration::from_secs(3)));
    assert!(consumer.wait_connected(Duration::from_secs(3)));
    assert!(provider.connection_id().is_some());
    assert!(consumer.connection_id().is_some());

    // Wait for apx-server to wire ports together (.cout / .cin)
    assert!(
        provider
            .wait_for_port("VehicleSpeed", Duration::from_secs(3))
            .unwrap()
    );
    assert!(
        consumer
            .wait_for_port("VehicleSpeed", Duration::from_secs(3))
            .unwrap()
    );
    assert_eq!(provider.get_port_count("VehicleSpeed").unwrap(), 1);
    assert_eq!(consumer.get_port_count("VehicleSpeed").unwrap(), 1);

    // Send speed = 85 -> consumer callback fires and replies IsVehicleMoving = true
    provider.write("VehicleSpeed", 85u16).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got_true = false;
    while Instant::now() < deadline {
        if let Ok(moving) = moving_rx.recv_timeout(Duration::from_millis(50))
            && moving
        {
            got_true = true;
            break;
        }
    }
    assert!(got_true, "provider did not receive IsVehicleMoving = true");
    assert_eq!(observed_speed.load(Ordering::SeqCst), 85);
    assert_eq!(consumer.read_as::<u16>("VehicleSpeed").unwrap(), 85);
    assert!(provider.read_as::<bool>("IsVehicleMoving").unwrap());
}

#[cfg(unix)]
#[test]
fn unix_socket_complex_types_exchange_with_live_apx_server() {
    let Some(bin) = find_apx_server() else {
        eprintln!("skipping live apx-server UNIX test (apx-server not found)");
        return;
    };

    let tcp_port = reserve_free_tcp_port();
    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let unix_path =
        std::env::temp_dir().join(format!("rs-apx-test-{}-{id}.socket", std::process::id()));
    let _server = ApxServerGuard::start(&bin, tcp_port, Some(unix_path.clone()));

    let provider_def = r#"APX/1.3
N"ComplexProvider"
T"DiagEvent_t"{"Code"S(0,9999)"Label"A[16*]"Severity"C(0,3)"Active"b}
P"Position"{"Coord"{"X"s(-1000,1000)"Y"s(-1000,1000)}"Heading"S(0,3599)}:={{0,0},0}
P"Event"T["DiagEvent_t"]:={0,"",0,0}
P"Blob"B[16*]:={}
"#;
    let consumer_def = r#"APX/1.3
N"ComplexConsumer"
T"DiagEvent_t"{"Code"S(0,9999)"Label"A[16*]"Severity"C(0,3)"Active"b}
R"Position"{"Coord"{"X"s(-1000,1000)"Y"s(-1000,1000)}"Heading"S(0,3599)}:={{0,0},0}
R"Event"T["DiagEvent_t"]:={0,"",0,0}
R"Blob"B[16*]:={}
"#;

    let provider = Client::new();
    provider.on_error(|code, name| eprintln!("provider NACK: code={code} node={name}"));
    provider.create_node(provider_def).unwrap();
    let consumer = Client::new();
    consumer.on_error(|code, name| eprintln!("consumer NACK: code={code} node={name}"));
    consumer.create_node(consumer_def).unwrap();

    let (ev_tx, ev_rx) = mpsc::channel::<Value>();
    let (pos_tx, pos_rx) = mpsc::channel::<Value>();
    let (blob_tx, blob_rx) = mpsc::channel::<Value>();

    consumer
        .on_port("Event", move |v| {
            let _ = ev_tx.send(v.clone());
        })
        .unwrap();
    consumer
        .on_port("Position", move |v| {
            let _ = pos_tx.send(v.clone());
        })
        .unwrap();
    consumer
        .on_port("Blob", move |v| {
            let _ = blob_tx.send(v.clone());
        })
        .unwrap();

    provider.connect_unix(&unix_path).unwrap();
    consumer.connect_unix(&unix_path).unwrap();

    assert!(provider.wait_connected(Duration::from_secs(3)));
    assert!(consumer.wait_connected(Duration::from_secs(3)));
    assert!(
        consumer
            .wait_for_port("Event", Duration::from_secs(3))
            .unwrap()
    );
    assert!(
        consumer
            .wait_for_port("Position", Duration::from_secs(3))
            .unwrap()
    );
    assert!(
        consumer
            .wait_for_port("Blob", Duration::from_secs(3))
            .unwrap()
    );

    let expected_event = Value::record([
        ("Code", Value::from(404u16)),
        ("Label", Value::from("Malmö OK")),
        ("Severity", Value::from(2u8)),
        ("Active", Value::from(true)),
    ]);
    let expected_pos = Value::record([
        ("Coord", Value::record([("X", -123i16), ("Y", 456i16)])),
        ("Heading", Value::from(1800u16)),
    ]);
    let expected_blob = Value::from([0xDE, 0xAD, 0xBE, 0xEF, 0x42]);

    provider.write("Event", expected_event.clone()).unwrap();
    provider.write("Position", expected_pos.clone()).unwrap();
    provider.write("Blob", expected_blob.clone()).unwrap();

    assert!(wait_for_value(
        &ev_rx,
        &expected_event,
        Duration::from_secs(3)
    ));
    assert!(wait_for_value(
        &pos_rx,
        &expected_pos,
        Duration::from_secs(3)
    ));
    assert!(wait_for_value(
        &blob_rx,
        &expected_blob,
        Duration::from_secs(3)
    ));
}

#[test]
fn tcp_client_auto_reconnects_after_server_restart() {
    let Some(bin) = find_apx_server() else {
        eprintln!("skipping live apx-server reconnect test (apx-server not found)");
        return;
    };

    let tcp_port = reserve_free_tcp_port();
    let mut server = ApxServerGuard::start(&bin, tcp_port, None);

    let client = Client::new();
    client
        .create_node("APX/1.3\nN\"ReconnectNode\"\nP\"Heartbeat\"L:=0\n")
        .unwrap();

    let (conn_tx, conn_rx) = mpsc::channel::<u32>();
    let (disc_tx, disc_rx) = mpsc::channel::<()>();
    client.on_connected(move |cid| {
        let _ = conn_tx.send(cid);
    });
    client.on_disconnected(move || {
        let _ = disc_tx.send(());
    });

    client
        .connect_tcp_with_config(
            "127.0.0.1",
            tcp_port,
            Duration::from_secs(2),
            true,
            ReconnectConfig::enabled(Duration::from_millis(50)),
        )
        .unwrap();

    assert!(conn_rx.recv_timeout(Duration::from_secs(3)).is_ok());

    // Stop server -> client receives Disconnected
    server.stop();
    assert!(disc_rx.recv_timeout(Duration::from_secs(3)).is_ok());
    assert!(!client.is_connected());

    // Restart server on same port -> client automatically reconnects!
    let _server2 = ApxServerGuard::start(&bin, tcp_port, None);
    assert!(conn_rx.recv_timeout(Duration::from_secs(5)).is_ok());
    assert!(client.is_connected());
    client.write("Heartbeat", 42u32).unwrap();
}

fn wait_for_value(rx: &mpsc::Receiver<Value>, expected: &Value, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(rem.min(Duration::from_millis(100))) {
            Ok(v) if &v == expected => return true,
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
    false
}
