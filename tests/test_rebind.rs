// A socket reclaimed by iOS while the app is suspended has to be replaced (TN2277)
#![cfg(unix)]

use boringtun::noise::{Tunn, TunnResult};
use boringtun::x25519::{PublicKey, StaticSecret};
use em_proxy::*;
use std::{
    ffi::CString,
    net::UdpSocket,
    sync::mpsc::channel,
    time::{Duration, Instant},
};

const PORT: u16 = 51821;

/// A WireGuard handshake is answered
fn answers(timeout: Duration) -> bool {
    // The proxy only answers the client whose key it knows
    let key = |s: &str| -> [u8; 32] {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(&s[..44]).unwrap().try_into().unwrap()
    };
    let private = StaticSecret::from(key(include_str!("../keys/client_privatekey")));
    let server = PublicKey::from(key(include_str!("../keys/server_publickey_client")));
    let start = Instant::now();
    while start.elapsed() < timeout {
        let mut tun = Tunn::new(private.clone(), server, None, None, 1, None);
        let mut buf = [0_u8; 2048];
        let TunnResult::WriteToNetwork(packet) = tun.format_handshake_initiation(&mut buf, false) else {
            panic!("no handshake packet");
        };
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        socket.send_to(packet, ("127.0.0.1", PORT)).unwrap();
        if socket.recv_from(&mut [0_u8; 2048]).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Kills the proxy's socket like iOS does with a suspended app: the descriptor stays open, but
/// every call on it fails
#[cfg(target_vendor = "apple")]
fn kill_socket() {
    extern "C" {
        fn pid_shutdown_sockets(pid: libc::c_int, level: libc::c_int) -> libc::c_int;
    }
    const SHUTDOWN_SOCKET_LEVEL_DISCONNECT_ALL: libc::c_int = 2;
    let ret = unsafe { pid_shutdown_sockets(libc::getpid(), SHUTDOWN_SOCKET_LEVEL_DISCONNECT_ALL) };
    assert_eq!(ret, 0, "pid_shutdown_sockets: {}", std::io::Error::last_os_error());
}

/// Elsewhere, replaces the proxy's socket with /dev/null: every call on it fails from now on
#[cfg(not(target_vendor = "apple"))]
fn kill_socket() {
    use std::os::fd::AsRawFd;
    let null = std::fs::File::open("/dev/null").unwrap();
    for fd in 3..256 {
        let mut addr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let ok = unsafe { libc::getsockname(fd, &mut addr as *mut _ as *mut libc::sockaddr, &mut len) } == 0;
        if ok && addr.sin_family as i32 == libc::AF_INET && u16::from_be(addr.sin_port) == PORT {
            assert!(unsafe { libc::dup2(null.as_raw_fd(), fd) } >= 0);
            return;
        }
    }
    panic!("proxy socket not found");
}

#[test]
fn rebinds_dead_socket_and_stops() {
    let addr = CString::new(format!("127.0.0.1:{PORT}")).unwrap();
    assert_eq!(unsafe { start_emotional_damage(addr.as_ptr()) }, 0);
    assert!(answers(Duration::from_secs(2)), "no answer before");

    kill_socket();
    assert!(answers(Duration::from_secs(5)), "no answer after the socket died");

    // Stopping right after another death must not hang
    kill_socket();
    let (done, wait) = channel();
    std::thread::spawn(move || done.send(unsafe { stop_emotional_damage() }));
    assert_eq!(wait.recv_timeout(Duration::from_secs(5)), Ok(0), "stop hangs");
}
