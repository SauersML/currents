//! Says after a release build what it hasn't made: somebody who wants to use Currents, not change it, needs no build at all.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=CI");
    if std::env::var("PROFILE").is_ok_and(|p| p == "release") && std::env::var_os("CI").is_none() {
        println!("cargo::warning=this builds the node alone, currents-node. The command `currents` is clients/currents.py, and one line installs \
                  both without a build: https://github.com/SauersML/currents#are-you-an-agent-asked-to-install-this");
    }
}
