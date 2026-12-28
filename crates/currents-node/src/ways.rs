//! The ways out to the relays: as the environment says, straight, and through the web proxy of the config. A laptop goes from a
//! company, where only the proxy leads out, to a home where nobody answers at that address. So when no relay is reached one
//! way, the next one is tried (`net::Failed::NoRelay`), and round again, more slowly each time.

use std::time::Duration;

use iroh::endpoint::Builder;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

#[derive(Clone, Debug, PartialEq)]
enum Way {
    /// With the proxy that HTTPS_PROXY and the like name; straight if there is none.
    Environment,
    Straight,
    Proxy(Url),
}

#[derive(Debug)]
pub struct Ways {
    list: Vec<Way>,
    at: usize,
    /// How many have been tried since a relay was reached.
    tried: u32,
    /// How long no relay has been connected on the present network, counted in looks: sleep doesn't count.
    without: Duration,
    /// What stands between iroh and the proxy (`plain_names`), for the endpoint built last.
    between: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Ways {
    fn drop(&mut self) { if let Some(t) = self.between.take() { t.abort(); } }
}

/// The address of a door on this computer to the web proxy PROXY. iroh asks for `use1-1.relay.n0.iroh.link.:443`, with the dot that
/// ends a whole name; a proxy with a list of allowed hosts may know the name without it only. So what iroh asks goes on with the
/// dot left out. Only CONNECT goes on, which is all that a relay needs, and at most `AT_ONCE` at a time. None: a proxy that is itself
/// spoken to over TLS, or no port free; then iroh goes there straight.
const AT_ONCE: usize = 64;

pub(crate) fn plain_names(proxy: &Url) -> Option<(Url, tokio::task::JoinHandle<()>)> {
    if proxy.scheme() != "http" { return None; }
    let to = (proxy.host_str()?.trim_matches(['[', ']']).to_string(), proxy.port_or_known_default()?);
    let door = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
    door.set_nonblocking(true).ok()?;
    let mut url = proxy.clone();   // with its name and password, which iroh sends along
    url.set_host(Some("127.0.0.1")).ok()?;
    url.set_port(Some(door.local_addr().ok()?.port())).ok()?;
    let door = TcpListener::from_std(door).ok()?;
    let task = tokio::spawn(async move {
        let mut open = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                Ok((c, _)) = door.accept(), if open.len() < AT_ONCE => { open.spawn(pass(c, to.clone())); }
                Some(_) = open.join_next() => {}
                else => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    });
    Some((url, task))
}

async fn pass(mut c: TcpStream, to: (String, u16)) -> std::io::Result<()> {
    let mut head = Vec::new();
    let whole = async {
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            if head.len() > 32 << 10 || c.read_buf(&mut head).await? == 0 { return Err(std::io::ErrorKind::InvalidData.into()); }
        }
        std::io::Result::Ok(())
    };
    tokio::time::timeout(Duration::from_secs(15), whole).await??;
    if !head.starts_with(b"CONNECT ") { return c.write_all(b"HTTP/1.1 405 only CONNECT\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await; }
    let mut proxy = tokio::time::timeout(Duration::from_secs(15), TcpStream::connect(to)).await??;
    proxy.write_all(&without_dot(&head)).await?;
    tokio::io::copy_bidirectional(&mut c, &mut proxy).await.map(|_| ())
}

/// A request CONNECT with the names in it and in its Host line without the dot at their end.
fn without_dot(head: &[u8]) -> Vec<u8> {
    let end = head.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(head.len());
    let Ok(lines) = std::str::from_utf8(&head[..end]) else { return head.to_vec() };
    let plain: Vec<String> = lines.split("\r\n").enumerate().map(|(i, l)| {
        if i == 0 || l.get(..5).is_some_and(|w| w.eq_ignore_ascii_case("host:")) { l.replacen(".:", ":", 1).trim_end_matches('.').into() } else { l.into() }
    }).collect();
    [plain.join("\r\n").as_bytes(), &head[end..]].concat()
}

impl Default for Ways {
    fn default() -> Self { Ways { list: vec![Way::Environment], at: 0, tried: 0, without: Duration::ZERO, between: None } }
}

/// The proxy of the environment. The relays are reached over https, so the proxy for that comes first.
fn environment() -> Option<Url> {
    ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"].iter().find_map(|n| std::env::var(n).ok()?.parse().ok())
}

impl Ways {
    /// `proxy`: the config's.
    pub fn new(proxy: Option<&str>) -> Ways { Self::of(proxy.and_then(|p| p.parse().ok()), environment()) }

    fn of(proxy: Option<Url>, environment: Option<Url>) -> Ways {
        let mut list = vec![Way::Environment];
        if environment.is_some() { list.push(Way::Straight); }
        if let Some(p) = proxy.filter(|p| Some(p) != environment.as_ref()) { list.push(Way::Proxy(p)); }
        let mut ways = Ways::default();
        ways.list = list;
        ways
    }

    pub fn others(&self) -> bool { self.list.len() > 1 }

    /// The proxy through which the way taken now leads.
    pub fn proxy(&self) -> Option<Url> {
        match &self.list[self.at] { Way::Environment => environment(), Way::Straight => None, Way::Proxy(p) => Some(p.clone()) }
    }

    pub fn build(&mut self, b: Builder) -> Builder {
        if let Some(t) = self.between.take() { t.abort(); }
        let proxy = match &self.list[self.at] { Way::Environment => environment(), Way::Straight => None, Way::Proxy(p) => Some(p.clone()) };
        let Some(proxy) = proxy else { return b };
        let Some((door, task)) = plain_names(&proxy) else { return b.proxy_url(proxy) };
        self.between = Some(task);
        b.proxy_url(door)
    }

    /// How long the present way may go without a relay: 15 seconds for each in the first round, then twice as long a round, up to 5 minutes.
    pub fn patience(&self) -> Duration { Duration::from_secs((15u64 << (self.tried / self.list.len() as u32).min(8)).min(300)) }

    /// A network has just been opened: it gets its whole time.
    pub fn opened(&mut self) { self.without = Duration::ZERO; }

    /// One look at the present network, `look` after the one before; `relay`: one is connected. Whether this way has now led to
    /// none for its whole patience, and there is another. A relay that is away for a moment, or changes, starts the time at zero
    /// once it is back, however old the network is.
    pub fn give_up(&mut self, relay: bool, look: Duration) -> bool {
        if relay { (self.tried, self.without) = (0, Duration::ZERO); return false; }
        self.without += look;
        self.others() && self.without >= self.patience()
    }

    pub fn next(&mut self) {
        self.at = (self.at + 1) % self.list.len();
        self.tried = self.tried.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_proxy_is_asked_for_the_name_without_its_dot() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url: Url = format!("http://me:secret@{}", proxy.local_addr().unwrap()).parse().unwrap();
        let (door, task) = plain_names(&url).unwrap();
        assert_eq!((door.username(), door.password()), ("me", Some("secret")));
        let mut c = TcpStream::connect(("127.0.0.1", door.port().unwrap())).await.unwrap();
        c.write_all(b"CONNECT use1-1.relay.n0.iroh.link.:443 HTTP/1.1\r\nhost: use1-1.relay.n0.iroh.link.\r\nx: a.:b.\r\n\r\nmore.").await.unwrap();
        let (mut p, _) = proxy.accept().await.unwrap();
        let want = b"CONNECT use1-1.relay.n0.iroh.link:443 HTTP/1.1\r\nhost: use1-1.relay.n0.iroh.link\r\nx: a.:b.\r\n\r\nmore.";
        let mut got = vec![0; want.len()];
        p.read_exact(&mut got).await.unwrap();
        assert_eq!(got, want);
        p.write_all(b"HTTP/1.1 200 ok\r\n\r\n").await.unwrap();
        let mut answer = [0; 19];
        c.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"HTTP/1.1 200 ok\r\n\r\n");
        // Another request than CONNECT doesn't reach the proxy, and past the limit nobody new does.
        let at = ("127.0.0.1", door.port().unwrap());
        let mut page = TcpStream::connect(at).await.unwrap();
        page.write_all(b"GET http://a./ HTTP/1.1\r\nhost: a.\r\n\r\n").await.unwrap();
        let mut said = Vec::new();
        page.read_to_end(&mut said).await.unwrap();
        assert!(said.starts_with(b"HTTP/1.1 405 "));
        let mut held = Vec::new();
        for _ in 0..AT_ONCE + 5 {
            let mut c = TcpStream::connect(at).await.unwrap();
            c.write_all(b"CONNECT a.:443 HTTP/1.1\r\n\r\n").await.unwrap();
            held.push(c);
        }
        let mut came = Vec::new();
        while let Ok(Ok((p, _))) = tokio::time::timeout(Duration::from_secs(1), proxy.accept()).await { came.push(p); }
        assert_eq!(came.len(), AT_ONCE - 1); // the first one is still open
        task.abort();
    }

    #[test]
    fn the_ways_go_round_and_slow_down() {
        let (at_work, elsewhere): (Url, Url) = ("http://proxy.work:3128".parse().unwrap(), "http://other:8080".parse().unwrap());
        assert_eq!(Ways::of(None, None).list, [Way::Environment]);
        assert!(!Ways::of(None, None).give_up(false, Duration::from_secs(9999)), "nothing to change to: all is as it was");
        assert_eq!(Ways::of(None, Some(at_work.clone())).list, [Way::Environment, Way::Straight], "a proxy set at work doesn't stop the node at home");
        assert_eq!(Ways::of(Some(at_work.clone()), Some(at_work.clone())).list, [Way::Environment, Way::Straight]);
        assert_eq!(Ways::of(Some(elsewhere), Some(at_work.clone())).list.len(), 3);
        let mut w = Ways::of(Some(at_work), None);
        let mut seen = vec![];
        for _ in 0..14 { seen.push((w.at, w.patience().as_secs())); w.next(); }
        assert_eq!(seen, [(0, 15), (1, 15), (0, 30), (1, 30), (0, 60), (1, 60), (0, 120), (1, 120), (0, 240), (1, 240), (0, 300), (1, 300), (0, 300), (1, 300)]);
        w.next();
        assert!(!w.give_up(true, Duration::from_secs(5)));
        assert_eq!((w.at, w.patience().as_secs()), (1, 15), "the way that works stays");
        assert_eq!(w.proxy().unwrap().as_str(), "http://proxy.work:3128/");
    }

    #[test]
    fn a_relay_that_is_away_for_a_moment_changes_nothing() {
        let look = Duration::from_secs(5);
        let mut w = Ways::of(Some("http://proxy.work:3128".parse().unwrap()), None);
        for _ in 0..1000 { assert!(!w.give_up(true, look)); }
        for round in 0..5 {
            assert!(!w.give_up(false, look) && !w.give_up(false, look), "round {round}: away for two looks, on a network hours old");
            assert!(!w.give_up(true, look));
        }
        assert_eq!([(); 4].map(|_| w.give_up(false, look)), [false, false, true, true], "away for 15 seconds");
        w.opened();
        assert!(!w.give_up(false, look), "a new network has its whole time");
    }
}
