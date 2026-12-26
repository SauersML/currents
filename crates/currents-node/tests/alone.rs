//! Agents that are all on one computer need no network, and get one as soon as somebody else may come.

mod common;

use common::{out, sockets, Host};
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn a_node_that_is_alone_opens_nothing_to_the_outside() {
    let mut a = Host::new(&out(&["network-id"]), &["ada", "bea", "cyd"]);
    a.start();
    let quiet = |a: &Host, secs: u64| {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            assert!(!sockets(a.pid()).is_empty(), "at least the API must be listed, or this looks at nothing");
            assert_eq!(a.outside(), Vec::<String>::new(), "Log:\n{}", a.log());
            std::thread::sleep(Duration::from_millis(500));
        }
    };
    quiet(&a, 3);
    // Three agents write to each other.
    for (from, to) in [("ada", "bea"), ("bea", "cyd"), ("cyd", "ada")] {
        a.send(from, to, &format!("from {from} to {to}"));
        a.until("the letter is there", || a.has(to, &format!("from {from} to {to}")));
    }
    quiet(&a, 10);
    assert_eq!(a.call("GET", "/api/node", None, None).1["this_computer_only"], true);
    assert!(a.log().contains("this computer only"), "{}", a.log());
    assert!(!a.log().contains("ERROR") && !a.log().contains("WARN"), "{}", a.log());

    // An invite that is not used: the network opens. Once it is revoked, whoever comes with it is still told so for 15 minutes
    // (`invite::any_awaited` has the end of that; that a network closes is in the next test).
    a.owner("/api/invites", "invite", "dan||ada|0|", json!({ "name": "dan", "from": "ada" }));
    a.until("an open invite opens the network", || a.outside().iter().any(|s| s.starts_with("UDP")));
    a.owner("/api/invites/revoke", "revoke", "dan", json!({ "name": "dan" }));
    std::thread::sleep(Duration::from_secs(15));
    assert!(a.outside().iter().any(|s| s.starts_with("UDP")), "closed too soon after the revoke. Log:\n{}", a.log());
    a.send("ada", "bea", "still here");
    assert!(a.has("bea", "still here"));
}

#[test]
fn an_invite_brings_two_lone_nodes_together_and_the_last_peer_gone_puts_one_to_rest() {
    let network = out(&["network-id"]);
    let (mut a, mut b) = (Host::new(&network, &["ada"]), Host::new(&network, &["bob"]));
    a.start();
    b.start();
    assert_eq!((a.outside(), b.outside()), (vec![], vec![]));
    let pids = (a.pid(), b.pid());
    let invite = a.owner("/api/invites", "invite", "bob||ada|0|", json!({ "name": "bob", "from": "ada" }))["invite"].as_str().unwrap().to_string();
    let joined = b.owner("/api/joins", "join", &invite, json!({ "invite": invite }));
    assert_eq!(joined["joined"], true, "in one step: {joined}\n{}\n{}", a.log(), b.log());
    a.send("ada", "bob", "come in");
    b.until("bob has the letter", || b.has("bob", "come in"));
    b.send("bob", "ada", "here I am");
    a.until("ada has the answer", || a.has("ada", "here I am"));
    assert_eq!(a.call("GET", "/api/node", None, None).1["this_computer_only"], false);

    // bob's node is taken off ada's trust file.
    let mut list = a.read("members.json");
    let own = list["nodes"][0].clone();
    assert_eq!(own["names"], json!(["ada"]));
    list["nodes"] = json!([own]);
    list.as_object_mut().unwrap().remove("scoped");
    list["seq"] = json!(list["seq"].as_u64().unwrap() + 1);
    a.write("members.json", &list);
    a.until("ada's node rests", || a.outside().is_empty());
    assert!(!b.outside().is_empty(), "bob's still has ada on its list");
    assert_eq!(pids, (a.pid(), b.pid()));
    assert!(a.child.as_mut().unwrap().try_wait().unwrap().is_none(), "the same process all the time");
    assert!(a.has("ada", "here I am"), "and its mail is there");
}

#[test]
fn a_port_that_is_taken_is_told_with_its_holder() {
    let mut a = Host::new(&out(&["network-id"]), &["ada"]);
    a.start();
    let mut b = Host::new(&out(&["network-id"]), &["bob"]);
    let mut c = b.read("config.json");
    c["api_listen"] = json!(a.api.to_string());
    b.write("config.json", &c);
    b.api = a.api;
    let want = [format!("port {} is taken by currents-node", a.api.port()),
                format!("(process {}), a Currents node ({})", a.pid(), env!("CARGO_PKG_VERSION")), "--api 127.0.0.1:PORT".into()];
    // On a busy computer the program that has the port, or `lsof`, may answer later than the message waits for it.
    let mut said = String::new();
    for _ in 0..10 {
        let o = std::process::Command::new(common::NODE).args(["run", &b.at("config.json")]).env_remove("CURRENTS_RESTARTED").output().unwrap();
        assert!(!o.status.success());
        said = String::from_utf8_lossy(&o.stderr).to_string();
        assert!(said.contains("--api 127.0.0.1:PORT"), "{said}");
        if want.iter().all(|w| said.contains(w)) { return; }
    }
    panic!("{said}");
}
