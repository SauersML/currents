//! Who has a port this node cannot have, as far as this computer tells.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::Duration;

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
