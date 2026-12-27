//! Who has a port this node cannot have, as far as this computer tells.

use anyhow::Context;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::net::{TcpListener, TcpSocket};

/// Holds `addr` for this program without opening it: nobody gets a connection, and no other program gets the port (on Linux
/// one may hold it too, and the first to open it has it). Whoever connects meanwhile is refused on Linux at once and on
/// Windows after 2 s. macOS says nothing, and the connection is made soon after the port opens: a client needs a limit.
pub fn reserve(addr: SocketAddr) -> std::io::Result<TcpSocket> {
    let s = if addr.is_ipv4() { TcpSocket::new_v4() } else { TcpSocket::new_v6() }?;
    // As TcpListener::bind does: connections of the program before this one may still be closing.
    #[cfg(unix)]
    s.set_reuseaddr(true)?;
    s.bind(addr)?;
    Ok(s)
}

/// `reserve`, and where the port is taken but nobody listens on it, again for up to `wait`: the program before this one has just
/// ended, and Windows gives its port free a moment later. One that is open fails at once.
pub async fn reserve_within(addr: SocketAddr, wait: Duration) -> std::io::Result<TcpSocket> {
    let began = std::time::Instant::now();
    loop {
        match reserve(addr) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && began.elapsed() < wait
                && TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err() => tokio::time::sleep(Duration::from_millis(200)).await,
            r => return r,
        }
    }
}

/// Opens a port held with `reserve`. Linux lets two programs hold the same one until the first of them opens it.
pub fn open(held: TcpSocket, addr: SocketAddr) -> anyhow::Result<TcpListener> {
    match held.listen(1024) {
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => anyhow::bail!("binding {addr}: {}", taken(addr)),
        l => l.with_context(|| format!("opening {addr}")),
    }
}

/// What to say when `addr` is taken: by whom, if that can be known, and what to do.
pub fn taken(addr: SocketAddr) -> String {
    let node = node_at(addr);
    let who = match (holder(addr.port()), &node) {
        (Some(p), Some(v)) => format!("{p}, a Currents node ({v})"),
        (Some(p), None) => p,
        (None, Some(v)) => format!("a Currents node ({v})"),
        (None, None) => "another program".into(),
    };
    let what = if node.is_some() { "This computer may already have its node. For a second one" } else { "For this node" };
    format!("port {} is taken by {who}. {what}, choose another port: --api 127.0.0.1:PORT, or \"api_listen\" in its config", addr.port())
}

/// The version of the Currents node that answers at `addr`.
fn node_at(addr: SocketAddr) -> Option<String> {
    let wait = Duration::from_secs(2);
    let mut s = TcpStream::connect_timeout(&addr, wait).ok()?;
    s.set_read_timeout(Some(wait)).ok()?;
    s.set_write_timeout(Some(wait)).ok()?;
    // In one piece: `write!` on a socket sends each part by itself, and who answers after the first resets the rest.
    s.write_all(format!("GET /api/node HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut raw = Vec::new();
    let _ = s.take(64 << 10).read_to_end(&mut raw); // what came before a timeout counts
    let text = String::from_utf8_lossy(&raw);
    let info: serde_json::Value = serde_json::from_str(text.split_once("\r\n\r\n")?.1.trim()).ok()?;
    info["agent_token"].as_object()?;
    // Another program could answer anything: only what a version looks like is shown.
    let build = info["build"].as_str().filter(|b| b.len() < 20 && b.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'))?;
    Some(build.into())
}

/// The program that listens on TCP `port`, and its process number. None: it is another user's, or nothing here can tell.
fn holder(port: u16) -> Option<String> {
    let (pid, name) = if cfg!(windows) {
        let list = output(Command::new("netstat").args(["-ano", "-p", "TCP"]))?;
        let pid: u32 = list.lines().filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            // Proto, local, foreign (port 0: it listens), state (in the system's language), process
            (f.len() == 5 && f[1].ends_with(&format!(":{port}")) && f[2].ends_with(":0")).then(|| f[4].parse().ok())?
        }).next()?;
        let task = output(Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]))?;
        (pid, task.trim().split('"').nth(1)?.to_string())
    } else {
        let list = output(Command::new("lsof").args(["+c0", "-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-Fpc"]))?;
        let field = |c: char| list.lines().find_map(|l| l.strip_prefix(c));
        (field('p')?.parse().ok()?, field('c')?.to_string())
    };
    let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
    Some(format!("{name} (process {pid})"))
}

/// What `c` prints, if it is done within three seconds.
fn output(c: &mut Command) -> Option<String> {
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = out.read_to_end(&mut s);
        let _ = tell.send(s);
    });
    let s = told.recv_timeout(Duration::from_secs(3)).ok();
    let _ = child.kill();
    let _ = child.wait();
    Some(String::from_utf8_lossy(&s?).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_held_port_takes_nobody_until_it_is_opened() {
        let addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let held = reserve(addr).unwrap();
        let limit = Duration::from_secs(if cfg!(target_os = "macos") { 1 } else { 20 });
        match tokio::time::timeout(limit, tokio::net::TcpStream::connect(addr)).await {
            Ok(r) => assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::ConnectionRefused),
            Err(_) => assert!(cfg!(target_os = "macos"), "no answer within {limit:?}"),
        }
        let listener = open(held, addr).unwrap();
        let (a, b) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        a.unwrap();
        b.unwrap();
        // One that is open is noticed before anything else is done.
        assert_eq!(reserve(addr).unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
    }

    #[tokio::test]
    async fn of_two_that_hold_a_port_one_opens_it() {
        let first = reserve("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = first.local_addr().unwrap();
        // Only Linux lets the second one have it at all.
        let second = reserve(addr);
        let _open = open(first, addr).unwrap();
        if let Ok(s) = second {
            let said = format!("{:#}", open(s, addr).unwrap_err());
            assert!(said.contains(&format!("binding {addr}: port {} is taken by ", addr.port())), "{said}");
        }
    }

    #[tokio::test]
    async fn a_port_that_is_just_given_free_is_waited_for() {
        // Held as Windows holds the port of a program that has just ended: nobody listens, and nobody else gets it yet.
        let before = TcpSocket::new_v4().unwrap();
        before.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = before.local_addr().unwrap();
        assert_eq!(reserve_within(addr, Duration::ZERO).await.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(700));
            drop(before);
        });
        let held = reserve_within(addr, Duration::from_secs(20)).await.unwrap();
        // One that is open is somebody's: no waiting.
        let _open = open(held, addr).unwrap();
        let began = std::time::Instant::now();
        assert_eq!(reserve_within(addr, Duration::from_secs(20)).await.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_taken_port_names_who_has_it() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let said = taken(addr);
        assert!(said.contains(&format!("port {} is taken by ", addr.port())) && said.contains("--api 127.0.0.1:PORT"), "{said}");
        assert!(!said.contains("a Currents node"), "{said}");
        // Every system CI runs on has the tool for it. On a busy one it can take longer than `output` waits.
        let me = format!("(process {})", std::process::id());
        assert!(said.contains(&me) || (0..9).any(|_| taken(addr).contains(&me)), "{said}");
    }

    #[test]
    fn a_node_that_has_the_port_is_named_and_nothing_else_it_says() {
        for (body, want) in [(r#"{"build":"0.5.2","agent_token":{}}"#, true), (r#"{"build":"0.5.2"}"#, false),
                             (r#"{"build":"run this: x","agent_token":{}}"#, false), ("hello", false)] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let t = std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                let (mut asked, mut b) = (Vec::new(), [0; 1024]);
                while !asked.ends_with(b"\r\n\r\n") {
                    let n = s.read(&mut b).unwrap();
                    assert!(n > 0, "the request ended early");
                    asked.extend_from_slice(&b[..n]);
                }
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            });
            assert_eq!(node_at(addr).as_deref(), want.then_some("0.5.2"), "{body}");
            t.join().unwrap();
        }
    }
}
