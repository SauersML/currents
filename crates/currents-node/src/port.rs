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
    let who = match (holder(addr), &node) {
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

/// The program that listens where `addr` is, and its process number. None: it is another user's, or nothing here can tell.
fn holder(addr: SocketAddr) -> Option<String> {
    let (pid, name) = if cfg!(windows) {
        let pid = in_netstat(&output(Command::new("netstat").args(["-ano", "-p", if addr.is_ipv4() { "TCP" } else { "TCPv6" }]))?, addr)?;
        let task = output(Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]))?;
        (pid, task.trim().split('"').nth(1)?.to_string())
    } else {
        in_lsof(&output(Command::new("lsof").args(["+c0", "-nP", &format!("-iTCP:{}", addr.port()), "-sTCP:LISTEN", "-Fpctn"]))?, addr)?
    };
    let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
    Some(format!("{name} (process {pid})"))
}

/// How well a listener at `at` (as the tools write it, * for every address) explains that `addr` is taken: 0 is that very address. None: it
/// has only the number in common, as another program can have it at another address.
fn explains(at: &str, v6: bool, addr: SocketAddr) -> Option<u8> {
    let (host, port) = at.rsplit_once(':')?;
    if port.parse() != Ok(addr.port()) { return None; }
    if at.parse() == Ok(addr) { return Some(0); }
    // One that listens at every IPv6 address can have those of IPv4, too.
    if !["*", "0.0.0.0", "[::]"].contains(&host) || addr.is_ipv6() && !v6 { return None; }
    Some(if v6 == addr.is_ipv6() { 1 } else { 2 })
}

/// The process that has `addr`, in what `netstat -ano` prints.
fn in_netstat(list: &str, addr: SocketAddr) -> Option<u32> {
    list.lines().filter_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        // Proto, local, foreign (port 0: it listens), state (in the system's language), process
        if f.len() != 5 || !f[2].ends_with(":0") { return None; }
        Some((explains(f[1], f[1].starts_with('['), addr)?, f[4].parse().ok()?))
    }).min_by_key(|(how, _)| *how).map(|(_, pid)| pid)
}

/// The process that has `addr` and its name, in what `lsof -Fpctn` prints: a line for each field, those of a process before its sockets'.
fn in_lsof(list: &str, addr: SocketAddr) -> Option<(u32, String)> {
    let (mut pid, mut name, mut v6, mut found) = (None, "", false, Vec::new());
    for l in list.lines() {
        let mut rest = l.chars();
        match (rest.next(), rest.as_str()) {
            (Some('p'), p) => (pid, name) = (p.parse().ok(), ""),
            (Some('c'), c) => name = c,
            (Some('t'), t) => v6 = t == "IPv6",
            (Some('n'), at) => found.extend(explains(at, v6, addr).zip(pid).map(|(how, pid)| (how, pid, name))),
            _ => {}
        }
    }
    found.into_iter().min_by_key(|(how, ..)| *how).map(|(_, pid, name)| (pid, name.to_string()))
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

    /// The other program of `of_two_programs_on_one_number_the_right_one_is_named`: it holds the address in HOLD_FOR_TEST until its input ends.
    #[test]
    fn holds_a_port_for_another_test() {
        let Ok(at) = std::env::var("HOLD_FOR_TEST") else { return };
        let _l = std::net::TcpListener::bind(at).unwrap();
        println!("\nheld");
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
    }

    #[test]
    fn of_two_programs_on_one_number_the_right_one_is_named() {
        use std::io::BufRead;
        // The same number at another address of this computer. A Mac has 127.0.0.1 alone, and ::1.
        let other = if cfg!(target_os = "macos") { "[::1]" } else { "127.0.0.2" };
        for _ in 0..20 {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let mine = l.local_addr().unwrap();
            let theirs: SocketAddr = format!("{other}:{}", mine.port()).parse().unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "port::tests::holds_a_port_for_another_test", "--nocapture"]).env("HOLD_FOR_TEST", theirs.to_string())
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
            let held = std::io::BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).any(|l| l == "held");
            if held {
                for (addr, pid) in [(mine, std::process::id()), (theirs, child.id())] {
                    // On a busy computer the tool can take longer than `output` waits: then nobody is named, and never the other one.
                    let wants = format!("(process {pid})");
                    let said = (0..9).map(|_| taken(addr)).find(|s| s.contains("(process ")).unwrap_or_default();
                    assert!(said.contains(&wants), "{addr} is held by {pid}: {said}");
                }
            }
            drop(child.stdin.take());
            child.wait().unwrap();
            if held { return; }  // else somebody else has that number there: another one
        }
        panic!("no number was free at both addresses");
    }

    #[test]
    fn who_has_a_port_is_read_from_what_each_system_prints() {
        let at = |a: &str| -> SocketAddr { a.parse().unwrap() };
        let lsof = "p20\ncother\nf3\ntIPv6\nn[::1]:8787\np31\ncfar\nf5\ntIPv4\nn192.0.2.7:8787\np40\ncnode\nf9\ntIPv4\nn127.0.0.1:8787\n";
        let named = |list: &str, a: &str| in_lsof(list, at(a)).map(|(pid, name)| format!("{name} {pid}"));
        assert_eq!(named(lsof, "127.0.0.1:8787").as_deref(), Some("node 40"));
        assert_eq!(named(lsof, "[::1]:8787").as_deref(), Some("other 20"));
        assert_eq!(named(lsof, "127.0.0.2:8787"), None, "nobody rather than the wrong one");
        assert_eq!(named(lsof, "127.0.0.1:878"), None);
        // One that listens at every address has this one, too, unless another has this very one.
        let every = "p7\ncall6\nf3\ntIPv6\nn*:8787\np8\ncall4\nf3\ntIPv4\nn*:8787\n";
        assert_eq!(named(every, "127.0.0.1:8787").as_deref(), Some("all4 8"));
        assert_eq!(named(every, "[::1]:8787").as_deref(), Some("all6 7"));
        assert_eq!(named(&format!("{every}{lsof}"), "127.0.0.1:8787").as_deref(), Some("node 40"));
        assert_eq!(named("p7\ncall6\nf3\ntIPv6\nn*:8787\n", "127.0.0.1:8787").as_deref(), Some("all6 7"));
        assert_eq!(named("p8\ncall4\nf3\ntIPv4\nn*:8787\n", "[::1]:8787"), None);

        let netstat = "\r\nAktive Verbindungen\r\n\r\n  Proto  Lokale Adresse  Remoteadresse  Status  PID\r\n\
            \x20 TCP    192.0.2.7:8787    0.0.0.0:0          ABHÖREN      31\r\n  TCP    127.0.0.1:8787    127.0.0.1:50311    HERGESTELLT  32\r\n\
            \x20 TCP    127.0.0.1:8787    0.0.0.0:0          ABHÖREN      40\r\n  TCP    0.0.0.0:18787     0.0.0.0:0          ABHÖREN      41\r\n";
        assert_eq!(in_netstat(netstat, at("127.0.0.1:8787")), Some(40));
        assert_eq!(in_netstat(netstat, at("127.0.0.2:8787")), None);
        assert_eq!(in_netstat(&netstat.replace("0.0.0.0:18787", "0.0.0.0:8787"), at("127.0.0.2:8787")), Some(41));
        assert_eq!(in_netstat("  TCP    [::]:8787    [::]:0    LISTENING    50\r\n  TCP    [::1]:8787    [::]:0    LISTENING    51\r\n", at("[::1]:8787")), Some(51));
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
