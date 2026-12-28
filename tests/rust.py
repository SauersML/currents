#!/usr/bin/env python3
"""The Rust tests of the workspace, all of them or one part of several, each part on a machine of its own.

  python3 tests/rust.py [--target TARGET] [--part K/N] [--passed FILE] [--threads N] [--times] [--list]

Builds them as `cargo test` does and asks each test program for its list. --part 1/3, 2/3 and 3/3 are all of them together: every
test goes to exactly one part, by the same reckoning on each machine. A part is right only if its programs count as many passed as it has.
The unit tests of the libraries run beside the programs of tests/, as most of their time is waiting on timers; the tests in the
documentation run in the first part. --passed notes the tests that passed and, in lines that begin with "all", every test there is;
tests/run.py --complete reads both. --times prints how long the slowest took.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Letters of names in one command: Windows takes 32,767 for a whole command line.
LINE = 30_000 if os.name == "nt" else 500_000

# Tests that take long, in seconds on GitHub's Windows machines (v0.5.10): the parts take about equally long. Any other counts 1.
SECONDS = {
    "net::tests::old_dates_of_a_third_node_come_between_no_two_others": 129,
    "stores_opened_at_once_in_a_new_process_all_open": 111,
    "node::tests::the_keys_of_a_history_cost_the_same_however_many_have_them": 79,
    "net::tests::a_guest_and_its_inviting_node_ask_only_whether_there_is_anything_new": 64,
    "guest::vouched_tests::a_guest_is_in_a_current_of_ours_only_if_one_that_is_in_it_or_ours_says_so": 52,
    "ui::tests::a_slow_sender_holds_a_place_only_with_a_live_view": 49,
    "reactions::tests::what_does_not_count_replaces_nothing_in_whatever_order_all_comes": 37,
    "net::tests::a_peer_that_is_off_is_lost_until_it_is_back": 33,
    "net::tests::relays_that_are_not_taken_over_do_not_stop_the_sync": 33,
    "net::tests::a_guest_in_a_quiet_sync_hears_of_a_newer_list_of_people": 32,
    "net::tests::a_relay_that_has_just_gone_does_not_close_the_network": 32,
    "a_node_that_is_alone_opens_nothing_to_the_outside": 31,
    "guest::vouched_tests::who_has_gone_changes_nothing_whatever_the_date_and_the_order": 31,
    "net::tests::a_node_that_reaches_nobody_opens_its_network_anew": 31,
    "net::tests::a_node_whose_threads_are_blocked_is_started_anew": 29,
    "guest::vouched_tests::many_adds_that_come_after_removals_without_a_list_are_read_in_time": 27,
    "net::tests::a_fetch_that_is_cut_off_is_not_charged_to_the_writer": 27,
    "node::tests::many_joins_at_once_are_one_add": 25,
    "net::tests::a_day_that_stays_different_is_compared_once": 22,
    "net::tests::a_join_says_which_port_of_this_computer_is_taken": 18,
    "net::tests::a_node_whose_sync_loop_is_blocked_is_started_anew": 18,
    "net::tests::where_no_relay_is_reached_the_proxy_is_tried": 18,
    "guest::vouched_tests::a_yes_is_not_for_a_later_guest_whose_names_overlap_the_first_ones": 17,
    "node::tests::many_waiting_adds_of_the_removed_one_stop_no_removal": 17,
    "api::tests::a_lent_key_is_for_the_page_alone": 16,
    "guest::vouched_tests::each_add_goes_by_the_next_removal_with_a_list_and_without": 16,
    "net::tests::a_peer_that_reads_nothing_has_two_answers_made_for_it_at_a_time": 16,
    "guard::tests::all_guests_together_wake_sixty_times_an_hour_and_whom_one_knows_never_waits": 15,
    "net::tests::fifty_joins_while_other_programs_have_the_trust_file_open": 15,
    "reactions::tests::it_counts_from_who_was_a_member_then_in_whatever_order_all_comes": 15,
    "guest::vouched_tests::what_was_known_is_the_same_for_all_at_once": 13,
    "net::tests::a_fetch_that_breaks_off_is_not_charged_to_the_writer": 13,
    "store::tests::a_search_reads_only_letters_that_may_have_the_words": 13,
    "an_invite_brings_two_lone_nodes_together_and_the_last_peer_gone_puts_one_to_rest": 12,
    "net::tests::a_join_is_tried_again_when_the_inviter_is_busy_or_the_connection_is_cut": 12,
    "node::tests::junk_slots_are_charged_by_the_slot_and_strangers_refused_unopened": 12,
    "people::tests::a_grant_that_came_first_brings_in_no_letter_of_somebody_else": 12,
    "guest::tests::key_records_of_those_only_vouched_for_leave_room_for_the_others": 11,
    "late::tests::a_new_post_costs_little_in_a_large_current": 11,
    "late::tests::nothing_is_sealed_for_a_late_one_once_it_is_not_who_was_added": 11,
    "net::tests::a_port_that_is_taken_for_a_while_is_tried_again": 11,
    "invite::tests::an_inviter_with_a_name_like_one_here_is_taken_only_by_name": 10,
    "invite::tests::the_join_handshake_spends_the_nonce_once_for_exactly_the_name": 10,
    "net::tests::a_post_to_many_says_how_many_have_not_got_it": 10,
    "people::tests::a_contact_on_an_invited_computer_ends_like_any_other": 10,
    "people::tests::a_name_like_one_known_here_waits_for_a_yes_that_means_it": 10,
    "current::tests::nobody_is_in_whom_the_last_release_keeps_out": 9,
    "net::tests::a_task_that_ended_or_stands_still_is_noticed": 9,
    "net::tests::fifty_joins_at_once_all_succeed_at_the_first_try": 9,
    "node::tests::a_batch_that_needs_more_than_an_hour_gets_everything_in_the_end": 9,
    "people::tests::whoever_turned_somebody_away_is_offered_nothing_by_them": 9,
    "reactions::tests::no_number_of_reactions_that_do_not_count_replaces_one_that_does": 9,
    "guest::vouched_tests::a_reaction_of_one_vouched_for_stands_beside_the_currents_posts_alone": 8,
    "guest::vouched_tests::one_that_is_only_vouched_for_reaches_the_currents_members_alone": 8,
    "net::tests::a_peer_with_too_many_days_ends_no_sync": 8,
    "net::tests::mail_missed_while_away_is_stored_in_the_order_it_was_written": 8,
    "people::tests::a_few_members_do_not_use_up_what_is_held_for_somebody": 8,
    "guest::vouched_tests::a_block_holds_for_membership_events_too": 7,
    "guest::vouched_tests::an_add_that_comes_late_is_for_whom_it_was_written": 7,
    "guest::vouched_tests::the_topic_stays_when_the_last_release_removes_who_set_it": 7,
    "held::tests::the_name_that_a_guest_gave_to_a_readers_key_decides_nothing": 7,
    "late::tests::many_without_a_key_hold_up_nobody": 7,
    "net::tests::who_wrote_a_refused_letter_reads_that_it_was_refused": 7,
    "node::tests::who_is_added_after_a_post_is_no_missing_receipt": 7,
    "people::tests::a_holder_that_takes_its_time_keeps_nobody_else_waiting": 7,
    "people::tests::what_is_held_for_others_has_limits": 7,
    "store::tests::a_stuck_wal_holds_up_one_call_not_each": 7,
    "people::tests::a_name_that_is_still_in_a_current_is_free_for_no_contact": 6,
}


def seconds(test):
    return SECONDS.get(test.split(" ", 1)[1], 1)


def programs(target):
    """The test programs, built: name -> (file, folder of its package)."""
    cmd = ["cargo", "test", "--locked", "--lib", "--bins", "--test", "*", "--no-run", "--message-format", "json-render-diagnostics"]
    out = subprocess.run(cmd + (["--target", target] if target else []), cwd=REPO, stdout=subprocess.PIPE, check=True).stdout
    found = {}
    for line in out.decode().splitlines():
        m = json.loads(line) if line.startswith("{") else {}
        if m.get("reason") == "compiler-artifact" and m["profile"]["test"] and m.get("executable"):
            folder = os.path.dirname(m["manifest_path"])
            name = "%s/%s/%s" % (os.path.basename(folder), m["target"]["kind"][0], m["target"]["name"])
            if name in found:
                sys.exit("two test programs are called %s" % name)
            found[name] = (m["executable"], folder)
    if not found:
        sys.exit("cargo built no test programs")
    return found


def tests_of(exe, folder):
    """The names of its tests, without those that are only run by hand."""
    def names(*more):
        out = subprocess.run([exe, "--list", "--format", "terse"] + list(more), cwd=folder, stdout=subprocess.PIPE, check=True).stdout.decode()
        return [x[:-len(": test")] for x in out.splitlines() if x.endswith(": test")]
    by_hand = set(names("--ignored"))
    return [n for n in names() if n not in by_hand]


def part_of(tests, k, n):
    """Part K of N: each test, longest first, goes to the part that has the least so far."""
    parts, sums = [[] for _ in range(n)], [0] * n
    for t in sorted(tests, key=lambda t: (-seconds(t), t)):
        i = sums.index(min(sums))
        parts[i].append(t)
        sums[i] += seconds(t)
    return parts[k - 1]


def commands(names):
    """The names in pieces that fit a command line."""
    pieces, size = [[]], 0
    for n in names:
        if size + len(n) + 1 > LINE:
            pieces.append([])
            size = 0
        pieces[-1].append(n)
        size += len(n) + 1
    return pieces


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--target")
    ap.add_argument("--part", default="1/1", metavar="K/N", help="only the K-th of N parts of the tests")
    ap.add_argument("--passed", metavar="FILE", help="write the names of the tests that passed here, and of all there are")
    ap.add_argument("--threads", type=int, default=0, help="tests at once in a program (as many as processors)")
    ap.add_argument("--times", action="store_true", help="print how long the slowest took")
    ap.add_argument("--list", action="store_true", help="only print which tests this part has")
    a = ap.parse_args()
    k, n = map(int, a.part.split("/"))
    if not 1 <= k <= n:
        ap.error("--part %s: K is 1 to N" % a.part)
    built = programs(a.target)
    every = ["%s %s" % (p, t) for p in sorted(built) for t in tests_of(*built[p])]
    mine = part_of(every, k, n)
    print("%d Rust tests, %d of them in part %d of %d" % (len(every), len(mine), k, n), flush=True)
    if a.list:
        print("\n".join(sorted(mine)))
        return
    passed, wrong, times, printing = set(), [], {}, threading.Lock()

    def run(what, cmd, folder, names=None):
        env = dict(os.environ)
        if names:
            env["CARGO_MANIFEST_DIR"] = folder   # as cargo does; given to cargo itself it would build everything anew
        if a.times and names:
            env["RUSTC_BOOTSTRAP"] = "1"
            cmd = cmd + ["-Z", "unstable-options", "--report-time"]
        start = time.time()
        # Into a file: a program that a test started and that goes on would hold a pipe open.
        with tempfile.TemporaryFile() as f:
            p = subprocess.run(cmd, cwd=folder, env=env, stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT)
            f.seek(0)
            said = f.read()
        out = said.decode(errors="replace")
        # The program's own count, as other output comes in the middle of the lines about single tests.
        count = re.findall(r"^test result: ok\. (\d+) passed; 0 failed; 0 ignored;", out, re.M)
        with printing:
            sys.stdout.buffer.write(b"\n==== %s\n" % what.encode() + said)
            sys.stdout.buffer.flush()
            good = p.returncode == 0 and count and (names is None or int(count[-1]) == len(names))
            print("== %s: %s in %.0f s" % (what, "ok" if good else "FAILED (exit %d)" % p.returncode, time.time() - start), flush=True)
            if not good:
                wrong.append("%s, %s" % (what, "exit %d" % p.returncode if p.returncode else "%s of %s tests passed" % (count[-1] if count else "none", "?" if names is None else len(names))))
                return
            passed.update("%s %s" % (what, t) for t in names or [])
            for name, took in re.findall(r"test (\S+)(?: - should panic)? \.\.\. ok <([\d.]+)s>", out):
                times["%s %s" % (what, name)] = float(took)

    def one_after_the_other(kinds):
        for p in sorted(built):
            names = sorted(t.split(" ", 1)[1] for t in mine if t.split(" ", 1)[0] == p)
            if names and p.split("/")[1] in kinds:
                pieces = commands(names)
                each = -(-(a.threads or os.cpu_count() or 4) // len(pieces))
                at_once = [threading.Thread(target=run, args=(p, [built[p][0], "--exact", "--test-threads", str(each)] + piece, built[p][1], piece)) for piece in pieces]
                for t in at_once:
                    t.start()
                for t in at_once:
                    t.join()

    kinds = {p.split("/")[1] for p in built}
    lanes = [threading.Thread(target=one_after_the_other, args=(kinds - {"test"},)), threading.Thread(target=one_after_the_other, args=({"test"},))]
    if k == 1:
        doc = ["cargo", "test", "--locked", "--doc"] + (["--target", a.target] if a.target else [])
        lanes.append(threading.Thread(target=run, args=("documentation", doc, REPO)))
    for t in lanes:
        t.start()
    for t in lanes:
        t.join()
    if a.times:
        for t in sorted(times, key=lambda t: -times[t])[:60]:
            print("%7.1f s  %s" % (times[t], t))
        print("%7.1f s  all together" % sum(times.values()))
    left = [t for t in mine if t not in passed]
    if a.passed and not wrong:
        with open(a.passed, "w", encoding="utf-8") as f:
            f.write("".join("all %s\n" % t for t in every) + "".join(t + "\n" for t in sorted(passed)))
    print("\n%d of %d tests passed%s" % (len(passed), len(mine), "".join("\nFAILED: " + w for w in wrong)))
    sys.exit(1 if wrong or left else 0)


if __name__ == "__main__":
    main()
