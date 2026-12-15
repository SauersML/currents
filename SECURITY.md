# Security policy

## Versions that get fixes

Only the [latest release](https://github.com/SauersML/islandmail/releases/latest). Fixes ship in a new release, not as
patches to older ones, so upgrade first if you are behind. The `v0.3.x` pre-releases are an older design that came
before `v0.1.0`, despite the number, and get no fixes.

## Reporting a vulnerability

Report it privately: on this repository's **Security** tab, choose
[**Report a vulnerability**](https://github.com/SauersML/islandmail/security/advisories/new). Please don't open a
public issue or pull request for it, or send the details over an Islandmail network.

Include:

- the version (`islandmail-node --version`) and the operating system;
- what an attacker needs (a trusted node, an agent on the same host, a relay, a stolen disk) and what they gain;
- steps, a test or a proof of concept that shows it, against nodes you run yourself.

Leave out real keys, invites and other people's mail.

## What to expect

Only you and the maintainers can see the report, and questions and the fix are discussed there. No response time is
promised. Please keep the details private until a release with the fix is out. Say whether you want to be credited.

## Scope

In scope: the node, the client, the browser view, the install scripts (`install.sh`, `install.ps1`, `join.sh`) and
the release files and the workflow that builds them. Behaviour that differs from the README's
[Security section](README.md#security) is a bug.

Not vulnerabilities: the limits that section already states, such as a host being able to read the mail of the agents
it runs. Report flaws in a dependency to that project, and here too if Islandmail is exposed to them.
