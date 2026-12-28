//! Minimal APX client example in Rust (`SimpleClient`).
//!
//! Mirrors `c-apx`'s and `py-apx`'s `SimpleClient` with two ports:
//! * `R"VehicleSpeed"S:=0` (require port, `uint16`)
//! * `P"IsVehicleMoving"b:=0` (provide port, `bool`)
//!
//! Run with no arguments for a self-contained in-memory demo:
//! ```text
//! cargo run --example simple_client
//! ```
//!
//! Connect to a live `apx-server` over TCP or UNIX socket:
//! ```text
//! cargo run --example simple_client -- --connect 127.0.0.1:5000 --reconnect
//! cargo run --example simple_client -- --connect /tmp/apx.socket
//! ```

use std::env;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use apx::remotefile::protocol::{Command, FileInfo, PORT_COUNT_AREA_START_ADDRESS};
use apx::transport::{DEFAULT_CONNECT_TIMEOUT, ReconnectConfig, TestConnection, Transport};
use apx::{Client, NumHeaderFormat};

const DEFAULT_TCP_PORT: u16 = 5000;

const NODE_DEFINITION: &str = r#"APX/1.3
N"SimpleClient"
P"IsVehicleMoving"b:=0
R"VehicleSpeed"S:=0
"#;

fn build_simple_client() -> Client {
    let client = Client::new();
    client
        .create_node(NODE_DEFINITION)
        .expect("valid APX/1.3 definition");

    let is_moving = Arc::new(AtomicBool::new(false));
    let writer = client.handle();

    client
        .on_port("VehicleSpeed", move |val| {
            let speed = val.as_u16().unwrap_or(0);
            println!("[SimpleClient] VehicleSpeed = {speed}");
            let moving = speed > 0;
            if is_moving.swap(moving, Ordering::SeqCst) != moving {
                if let Err(err) = writer.write("IsVehicleMoving", moving) {
                    eprintln!("[SimpleClient] Failed to write IsVehicleMoving: {err}");
                } else {
                    println!("[SimpleClient] IsVehicleMoving -> {moving}");
                }
            }
        })
        .expect("VehicleSpeed require port exists");

    client
        .on_port_count("VehicleSpeed", |count| {
            println!("[SimpleClient] VehicleSpeed provider connections = {count}");
        })
        .expect("VehicleSpeed port exists");

    client
}

fn run_self_demo() {
    println!("Running self-contained in-memory SimpleClient demo...");
    let client = build_simple_client();
    let conn = TestConnection::shared(NumHeaderFormat::Bits32);

    client
        .connect(Arc::clone(&conn) as Arc<dyn Transport>)
        .expect("connect TestConnection");
    let _ = conn.pop_sent_greeting().expect("greeting sent");
    conn.receive_command(&Command::AcceptHeader { connection_id: 1 })
        .unwrap();

    // Simulate server opening .apx and .out
    let pub_cmds = [
        conn.pop_next_command().unwrap(),
        conn.pop_next_command().unwrap(),
    ];
    for cmd in pub_cmds {
        if let Command::PublishFile(info) = cmd {
            conn.receive_command(&Command::OpenFile {
                address: info.address,
            })
            .unwrap();
            let _ = conn.pop_next_message().unwrap();
        }
    }

    // Simulate server publishing .cin and .in
    let cin = FileInfo::new("SimpleClient.cin", 2)
        .unwrap()
        .with_address(PORT_COUNT_AREA_START_ADDRESS)
        .unwrap();
    let in_file = FileInfo::new("SimpleClient.in", 2)
        .unwrap()
        .with_address(0)
        .unwrap();
    conn.receive_command(&Command::PublishFile(cin)).unwrap();
    let _ = conn.pop_next_command().unwrap();
    conn.receive_command(&Command::PublishFile(in_file))
        .unwrap();
    let _ = conn.pop_next_command().unwrap();

    // Deliver provider connection + speed changes
    conn.receive_data(PORT_COUNT_AREA_START_ADDRESS, &1u16.to_le_bytes())
        .unwrap();
    conn.receive_data(0, &60u16.to_le_bytes()).unwrap();
    conn.receive_data(0, &0u16.to_le_bytes()).unwrap();
}

fn run_live(endpoint: &str, reconnect: bool) {
    let client = build_simple_client();
    let running = Arc::new(AtomicBool::new(true));

    client.on_connected(|conn_id| {
        println!("[SimpleClient] Connected to APX server (connection_id={conn_id})");
    });

    let running_disc = Arc::clone(&running);
    client.on_disconnected(move || {
        println!("[SimpleClient] Disconnected from APX server");
        if !reconnect {
            running_disc.store(false, Ordering::SeqCst);
        }
    });

    client.on_error(|code, name| {
        eprintln!("[SimpleClient] Remote NACK ({code}) on '{name}'");
    });

    let reconnect_cfg = if reconnect {
        ReconnectConfig::enabled(Duration::from_secs(1))
    } else {
        ReconnectConfig::disabled()
    };

    if endpoint.contains('/') {
        #[cfg(unix)]
        {
            println!("Connecting to APX server via UNIX socket {endpoint}...");
            client
                .connect_unix_with_config(endpoint, reconnect_cfg)
                .expect("UNIX socket connect failed");
        }
        #[cfg(not(unix))]
        {
            eprintln!("UNIX domain sockets are not supported on this platform");
            return;
        }
    } else {
        let (host, port) = match endpoint.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().expect("valid TCP port")),
            None => (endpoint, DEFAULT_TCP_PORT),
        };
        println!("Connecting to APX server via TCP {host}:{port}...");
        client
            .connect_tcp_with_config(host, port, DEFAULT_CONNECT_TIMEOUT, true, reconnect_cfg)
            .expect("TCP connect failed");
    }

    while running.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(50));
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let mut connect_endpoint: Option<String> = None;
    let mut reconnect = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--connect" => {
                connect_endpoint = args.next();
            }
            "--reconnect" => {
                reconnect = true;
            }
            "-h" | "--help" => {
                println!(
                    "Usage: simple_client [--connect <unix_path | host[:port]>] [--reconnect]"
                );
                return;
            }
            other => {
                eprintln!("Unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    match connect_endpoint {
        Some(endpoint) => run_live(&endpoint, reconnect),
        None => run_self_demo(),
    }
}
