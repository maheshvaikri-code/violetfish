//! D-156: `--also-listen` adds named addresses beside the loopback one, so
//! that a container can reach the receiver on Docker's bridge address. By
//! default it listens on loopback only.

mod common;

use std::net::{IpAddr, TcpStream, UdpSocket};
use std::time::Duration;

use common::{free_port, random_string, run_to_exit, send, Answer, Decoy, Running, Stub};

const PLAIN_ENV: &str = "KHR_TEST_PLAIN_CREDENTIAL";

/// This machine's address on its default route: not loopback, the kind of
/// address a bridge gives. Connecting a UDP socket sends nothing.
fn host_address() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket
        .connect("192.0.2.1:9")
        .expect("this test needs a route other than loopback");
    let ip = socket.local_addr().unwrap().ip();
    assert!(!ip.is_loopback() && !ip.is_unspecified(), "{ip}");
    ip
}

fn plain_receiver(decoy: &Decoy, stub: &Stub, plain: &str, extra: &[&str]) -> Running {
    let mut args = vec!["--plain-credential-env", PLAIN_ENV];
    args.extend_from_slice(extra);
    Running::start_with_env(decoy, &stub.check_address(), &args, &[(PLAIN_ENV, plain)])
}

#[test]
fn it_also_listens_on_a_named_address_and_still_on_loopback() {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let plain = random_string();
    let host = host_address();
    // A port below the ephemeral range: port 0 is refused (D-222).
    let receiver = plain_receiver(
        &decoy,
        &stub,
        &plain,
        &["--also-listen", &format!("{host}:{}", free_port())],
    );
    let addresses = receiver.addresses();
    assert_eq!(addresses.len(), 2, "{addresses:?}");
    assert!(addresses[0].ip().is_loopback(), "{addresses:?}");
    assert_eq!(addresses[1].ip(), host, "{addresses:?}");
    let bearer = format!("Bearer {plain}");
    for (i, address) in addresses.iter().enumerate() {
        let response = send(
            *address,
            "POST",
            "/append",
            &[("authorization", &bearer)],
            format!("line {i}\n").as_bytes(),
        );
        assert_eq!(response.status, 200, "{address}");
    }
    assert_eq!(decoy.lines(), "line 0\nline 1\n");
}

#[test]
fn without_the_option_it_listens_on_loopback_only() {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let receiver = plain_receiver(&decoy, &stub, &random_string(), &[]);
    let addresses = receiver.addresses();
    assert_eq!(addresses.len(), 1, "{addresses:?}");
    assert!(addresses[0].ip().is_loopback());
    // The same port on the machine's other address is not open.
    let elsewhere = (host_address(), addresses[0].port()).into();
    assert!(TcpStream::connect_timeout(&elsewhere, Duration::from_secs(2)).is_err());
}

#[test]
fn an_address_it_cannot_bind_stops_it_at_start() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(common::unique_id("kh-receiver-addr"));
    let mut args = common::base_args(&decoy.dir, "http://127.0.0.1:9/check", &address_file);
    // An address of the documentation range, which this machine does not
    // hold, on a port below the ephemeral range (D-222).
    let unheld = format!("192.0.2.1:{}", free_port());
    args.extend(["--also-listen".to_string(), unheld.clone()]);
    let output = run_to_exit(&args, Some(&random_string()));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        said.contains(&format!("cannot listen on {unheld}")),
        "{said}"
    );
    assert!(!address_file.exists(), "the address file was written");
}
