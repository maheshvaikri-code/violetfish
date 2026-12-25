//! D-222 and the owner's decision of 21 December 2026: `kh-receiver`
//! refuses to start when any address it would listen on, `--listen` or an
//! `--also-listen`, has a port in the system's ephemeral range, because it
//! holds a credential (`--credential-env` is required). A program that
//! listens without binding a port first is handed a free port from that
//! range, and Landlock's bind rule does not see it, so while the receiver
//! is stopped a contained agent could take its port and receive the calls
//! meant for it, with their credential and call token. Port 0 is refused
//! too: the system takes its port from the range. The refusal comes before
//! any socket listens.

mod common;

use std::net::{TcpListener, TcpStream};
use std::process::Output;
use std::time::Duration;

use common::{
    base_args, base_args_on, closed_check_address, ephemeral_range, free_port, port_in_range,
    random_string, run_to_exit, unique_id, Answer, Decoy, Running, Stub,
};

/// Where the receiver reads the range on Linux; elsewhere it says it
/// assumed one.
fn range_source() -> &'static str {
    if cfg!(target_os = "linux") {
        "/proc/sys/net/ipv4/ip_local_port_range"
    } else {
        "assumed"
    }
}

/// Asserts that the receiver refused to start because of `address`, and
/// said which address, the range, where the range came from, and why.
fn assert_refused(output: &Output, address: &str, credential: &str) {
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{said}");
    let (low, high) = ephemeral_range();
    for needed in [
        format!("refusing to listen on {address}"),
        format!("ephemeral port range, {low} to {high}"),
        range_source().to_string(),
        "contained agent".to_string(),
        "D-222".to_string(),
        format!("below {low}"),
    ] {
        assert!(said.contains(&needed), "{needed:?} not in: {said}");
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("listening on"), "{stdout}");
    assert!(!said.contains(credential) && !stdout.contains(credential));
}

#[test]
fn a_listen_address_in_the_ephemeral_range_is_refused() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    let address = format!("127.0.0.1:{}", port_in_range());
    let args = base_args_on(&address, &decoy.dir, &closed_check_address(), &address_file);
    let credential = random_string();
    let output = run_to_exit(&args, Some(&credential));
    assert_refused(&output, &address, &credential);
    assert!(!address_file.exists(), "it must not listen");
}

#[test]
fn port_0_is_refused_because_the_system_takes_it_from_the_range() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    for address in ["127.0.0.1:0", "[::1]:0"] {
        let args = base_args_on(address, &decoy.dir, &closed_check_address(), &address_file);
        let credential = random_string();
        let output = run_to_exit(&args, Some(&credential));
        assert_refused(&output, address, &credential);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("port 0"), "{said}");
        assert!(!address_file.exists(), "it must not listen");
    }
}

/// A listener this test holds, on a loopback port below the ephemeral
/// range. `free_port` tries a port with a bind and lets it go, and another
/// test running in parallel in this process can hold that port for a
/// moment before this test binds it again (issue #112), so a port that
/// cannot be bound is given up and another is drawn.
fn hold_port_below_range() -> TcpListener {
    for _ in 0..100 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", free_port())) {
            return listener;
        }
    }
    panic!("no port below the ephemeral range could be held");
}

#[test]
fn an_also_listen_address_in_the_range_is_refused_before_anything_listens() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    // The test holds the `--listen` port itself. A receiver that bound its
    // addresses before checking them would fail there, with "cannot listen
    // on", instead of refusing the `--also-listen` address.
    let held = hold_port_below_range();
    let listen = held.local_addr().unwrap().to_string();
    for also in [
        format!("127.0.0.1:{}", port_in_range()),
        "127.0.0.1:0".to_string(),
    ] {
        let mut args = base_args_on(&listen, &decoy.dir, &closed_check_address(), &address_file);
        args.extend(["--also-listen".to_string(), also.clone()]);
        let credential = random_string();
        let output = run_to_exit(&args, Some(&credential));
        assert_refused(&output, &also, &credential);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!said.contains("cannot listen on"), "{said}");
        assert!(!address_file.exists(), "it must not listen");
    }
    drop(held);
}

#[test]
fn a_listen_address_below_the_range_with_one_in_it_is_still_refused() {
    // The refusal is for any address, not only the first.
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    let mut args = base_args(&decoy.dir, &closed_check_address(), &address_file);
    let first = format!("127.0.0.1:{}", free_port());
    let second = format!("127.0.0.1:{}", port_in_range());
    args.extend([
        "--also-listen".to_string(),
        first,
        "--also-listen".to_string(),
        second.clone(),
    ]);
    let credential = random_string();
    let output = run_to_exit(&args, Some(&credential));
    assert_refused(&output, &second, &credential);
    assert!(!address_file.exists(), "it must not listen");
}

#[test]
fn every_address_below_the_range_starts() {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let (low, _) = ephemeral_range();
    let also = free_port();
    let receiver = Running::start(
        &decoy,
        &stub.check_address(),
        &["--also-listen", &format!("127.0.0.1:{also}")],
    );
    let addresses = receiver.addresses();
    assert_eq!(addresses.len(), 2, "{addresses:?}");
    assert!(addresses[0].port() < low, "{addresses:?}");
    assert_eq!(addresses[1].port(), also, "{addresses:?}");
    for address in addresses {
        assert!(
            TcpStream::connect_timeout(&address, Duration::from_secs(2)).is_ok(),
            "{address}"
        );
    }
}
