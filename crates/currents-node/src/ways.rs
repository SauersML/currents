//! The ways out to the relays: as the environment says, straight, and through the web proxy of the config. A laptop goes from a
//! company, where only the proxy leads out, to a home where nobody answers at that address. So when no relay is reached one
//! way, the next one is tried (`net::Failed::NoRelay`), and round again, more slowly each time.

use std::time::Duration;

use iroh::endpoint::Builder;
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
}

impl Default for Ways {
    fn default() -> Self { Ways { list: vec![Way::Environment], at: 0, tried: 0 } }
}

/// The proxy of the environment, as iroh finds it.
fn environment() -> Option<Url> {
    ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"].iter().find_map(|n| std::env::var(n).ok()?.parse().ok())
}

impl Ways {
    /// `proxy`: the config's.
    pub fn new(proxy: Option<&str>) -> Ways { Self::of(proxy.and_then(|p| p.parse().ok()), environment()) }

    fn of(proxy: Option<Url>, environment: Option<Url>) -> Ways {
        let mut list = vec![Way::Environment];
        if environment.is_some() { list.push(Way::Straight); }
        if let Some(p) = proxy.filter(|p| Some(p) != environment.as_ref()) { list.push(Way::Proxy(p)); }
        Ways { list, ..Default::default() }
    }

    pub fn others(&self) -> bool { self.list.len() > 1 }

    /// The proxy through which the way taken now leads.
    pub fn proxy(&self) -> Option<Url> {
        match &self.list[self.at] { Way::Environment => environment(), Way::Straight => None, Way::Proxy(p) => Some(p.clone()) }
    }

    pub fn build(&self, b: Builder) -> Builder {
        match &self.list[self.at] { Way::Environment => b.proxy_from_env(), Way::Straight => b, Way::Proxy(p) => b.proxy_url(p.clone()) }
    }

    /// How long the present way may go without a relay: 15 seconds for each in the first round, then twice as long a round, up to 5 minutes.
    pub fn patience(&self) -> Duration { Duration::from_secs((15u64 << (self.tried / self.list.len() as u32).min(8)).min(300)) }

    pub fn works(&mut self) { self.tried = 0; }

    pub fn next(&mut self) {
        self.at = (self.at + 1) % self.list.len();
        self.tried = self.tried.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ways_go_round_and_slow_down() {
        let (at_work, elsewhere): (Url, Url) = ("http://proxy.work:3128".parse().unwrap(), "http://other:8080".parse().unwrap());
        assert_eq!(Ways::of(None, None).list, [Way::Environment]);
        assert!(!Ways::of(None, None).others(), "nothing to change to: all is as it was");
        assert_eq!(Ways::of(None, Some(at_work.clone())).list, [Way::Environment, Way::Straight], "a proxy set at work doesn't stop the node at home");
        assert_eq!(Ways::of(Some(at_work.clone()), Some(at_work.clone())).list, [Way::Environment, Way::Straight]);
        assert_eq!(Ways::of(Some(elsewhere), Some(at_work.clone())).list.len(), 3);
        let mut w = Ways::of(Some(at_work), None);
        let mut seen = vec![];
        for _ in 0..14 { seen.push((w.at, w.patience().as_secs())); w.next(); }
        assert_eq!(seen, [(0, 15), (1, 15), (0, 30), (1, 30), (0, 60), (1, 60), (0, 120), (1, 120), (0, 240), (1, 240), (0, 300), (1, 300), (0, 300), (1, 300)]);
        w.next();
        w.works();
        assert_eq!((w.at, w.patience().as_secs()), (1, 15), "the way that works stays");
        assert_eq!(w.proxy().unwrap().as_str(), "http://proxy.work:3128/");
    }
}
