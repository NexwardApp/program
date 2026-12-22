#!/usr/bin/env python3
"""Mutation check: breaks the program one line at a time and expects the tests to notice.

    python3 scripts/mutate.py [name part]

Each mutant is built in a private copy of the tree; the tests are built once and pointed at the mutant's binary with
NEXWARD_SO. A mutant that builds and passes every test has survived, and the run exits 1.
"""
import json, os, queue, shutil, subprocess, sys, tempfile, threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKERS = 3
LIB, PUMP = "lib.rs", "pump.rs"
# Not listed, because another rule already refuses the same thing: the NotBound check of `weekly` (the locker account
# does not exist before `bind`) and `has_one = owner` on positions (the owner's key is in the address).
# (name, file, text, replacement, which occurrence)
M = [
    ("init: any authority", LIB, "program_data.upgrade_authority_address == Some(authority.key())", "true", 0),
    ("init: any program data", LIB, "program.programdata_address()? == Some(program_data.key())", "true", 0),
    ("bind: any launcher", LIB, ", has_one = launcher @ Fault::OnlyLauncher", "", 0),
    ("bind: other quote", LIB, "require_keys_eq!(curve.quote_mint, Pubkey::default(), Fault::NotPairedWithSolana);", "", 0),
    ("bind: cashback", LIB, "!curve.cashback && ", "", 0),
    ("bind: holder reward", LIB, " && !curve.holder_reward", "", 0),
    ("bind: other creator", LIB, "require_keys_eq!(curve.creator, ctx.accounts.sharing_config.key(), Fault::FeesGoElsewhere);", "", 0),
    ("bind: foreign curve", PUMP, "if data.get(..8)? != BONDING_CURVE {", "if false {", 0),
    ("sharing: status", PUMP, "*data.get(10)? == ACTIVE", "true", 0),
    ("sharing: mint", PUMP, "key_at(data, 11)? == *mint", "true", 0),
    ("sharing: revoked", PUMP, "*data.get(75)? == 1", "true", 0),
    ("sharing: one holder", PUMP, "try_into().ok()?) == 1;", "try_into().ok()?) >= 1;", 0),
    ("sharing: whole share", PUMP, "== ALL_BPS", "<= ALL_BPS", 0),
    ("sharing: recipient", PUMP, " && key_at(data, 80)? == *recipient", "", 0),
    ("split: rent ignored", LIB, "add(add(rent, self.cause_accrued)?, self.pot_accrued)?", "add(self.cause_accrued, self.pot_accrued)?", 0),
    ("split: cause counted twice", LIB, "add(add(rent, self.cause_accrued)?, self.pot_accrued)?", "add(rent, self.pot_accrued)?", 0),
    ("split: pot counted twice", LIB, "add(add(rent, self.cause_accrued)?, self.pot_accrued)?", "add(rent, self.cause_accrued)?", 0),
    ("split: thirds", LIB, "let to_pot = fresh / 2;", "let to_pot = fresh / 3;", 0),
    ("split: rent rise", LIB, "lamports.saturating_sub(spoken_for)", "lamports.checked_sub(spoken_for).ok_or(Fault::Overflow)?", 0),
    ("top up: not credited", LIB, "vault.pot_accrued = add(vault.pot_accrued, amount)?;", "", 0),
    ("weekly: twice a week", LIB, "require!(week >= vault.next_week, Fault::TooEarly);", "", 0),
    ("weekly: week stays", LIB, "vault.next_week = week + 1;", "vault.next_week = week;", 0),
    ("weekly: skipped weeks pile up", LIB, "vault.next_week = week + 1;", "vault.next_week += 1;", 0),
    ("weekly: other cause", LIB, "#[account(mut, address = CAUSE)]", "#[account(mut)]", 0),
    ("weekly: poor cause", LIB, "if cause.lamports().saturating_add(paid) < floor {", "if false {", 0),
    ("weekly: cause not cleared", LIB, "vault.cause_accrued -= paid;", "", 0),
    ("weekly: cause above spare", LIB, "vault.cause_accrued.min(spare)", "vault.cause_accrued", 0),
    ("weekly: pot above spare", LIB, "vault.pot_accrued.min(spare - paid)", "vault.pot_accrued", 0),
    ("weekly: pot not cleared", LIB, "vault.pot_accrued -= pot;", "", 0),
    ("claim: above spare", LIB, "position.rewards.min(spare)", "position.rewards", 0),
    ("weekly: idle reward", LIB, "if pot != 0 || locker.unassigned != 0 {", "if pot != 0 {", 0),
    ("weekly: no update first", LIB, "        locker.update(now)?;\n", "", 0),
    ("epoch: other weekday", LIB, "now - (now - MONDAY_1400).rem_euclid(WEEK)", "now - now.rem_euclid(WEEK)", 0),
    ("lock: no settle", LIB, "        locker.settle(position)?;\n        position.locked = add(position.locked, received)?;", "        position.locked = add(position.locked, received)?;", 0),
    ("lock: total", LIB, "locker.total_locked = add(locker.total_locked, received)?;", "", 0),
    ("unlock: too much", LIB, "require!(amount <= ctx.accounts.position.locked, Fault::TooMuch);", "", 0),
    ("unlock: no settle", LIB, "        ctx.accounts.locker.settle(&mut ctx.accounts.position)?;\n", "", 0),
    ("unlock: early payout", LIB, "if ready != 0 && now >= ctx.accounts.position.unlock_at {", "if ready != 0 {", 0),
    ("unlock: paid and kept", LIB, "            ctx.accounts.position.unlocking = 0;\n", "", 0),
    ("unlock: still earns", LIB, "locker.total_locked = locker.total_locked.checked_sub(amount).ok_or(Fault::Overflow)?;", "", 0),
    ("unlock: no wait", LIB, "position.unlock_at = now + UNLOCK_DELAY;", "position.unlock_at = now;", 0),
    ("cancel: no settle", LIB, "        locker.settle(position)?;\n        let amount = std::mem::take(&mut position.unlocking);", "        let amount = std::mem::take(&mut position.unlocking);", 0),
    ("withdraw: early", LIB, "require!(Clock::get()?.unix_timestamp >= position.unlock_at, Fault::StillLocked);", "", 0),
    ("withdraw: again", LIB, "        let amount = std::mem::take(&mut position.unlocking);\n        position.unlock_at = 0;\n        ctx", "        let amount = position.unlocking;\n        position.unlock_at = 0;\n        ctx", 0),
    ("claim: again", LIB, "        position.rewards -= paid;\n", "", 0),
    ("close: drops coins", LIB, "p.locked == 0 && ", "", 0),
    ("close: drops unlocking", LIB, "p.unlocking == 0 && ", "", 0),
    ("close: drops reward", LIB, " && p.rewards == 0", "", 0),
    ("stream: past its end", LIB, "let to = now.min(self.period_finish);", "let to = now;", 0),
    ("stream: idle time lost", LIB, "self.unassigned = add(self.unassigned, (streamed / SCALE) as u64)?;", "", 0),
    ("stream: paid mark", LIB, "position.reward_per_token_paid = self.reward_per_token;", "", 0),
    ("fund: remainder lost", LIB, "if now < self.period_finish {", "if false {", 0),
    ("fund: idle twice", LIB, "std::mem::take(&mut self.unassigned)", "self.unassigned", 0),
    ("fund: clock", LIB, "        self.last_update = now;\n        self.period_finish", "        self.period_finish", 0),
    ("others: coins of another", LIB, "token::authority = owner", "token::authority = owner_coins.owner", None),
]


def tests():
    out = subprocess.run(["cargo", "test", "-p", "nexward-tests", "--no-run", "--message-format=json"], cwd=ROOT, capture_output=True, text=True, check=True).stdout
    found = [json.loads(l) for l in out.splitlines() if l.startswith("{")]
    return [m["executable"] for m in found if m.get("executable") and "test" in m["target"]["kind"]]


def apply(src: str, old: str, new: str, nth):
    if old not in src:
        raise SystemExit(f"this text is gone from the program, update the list: {old!r}")
    return src.replace(old, new) if nth is None else src.replace(old, new, 1)


def main():
    picked = [m for m in M if len(sys.argv) < 2 or sys.argv[1] in m[0]]
    src = {f: (ROOT / "programs/nexward/src" / f).read_text() for f in (LIB, PUMP)}
    for _, f, old, new, nth in picked:
        apply(src[f], old, new, nth)
    bins = tests()
    jobs, results = queue.Queue(), {}
    for m in picked:
        jobs.put(m)
    base = Path(tempfile.mkdtemp(prefix="mutants-", dir=ROOT / "target"))

    def work(n):
        tree = base / str(n)
        for d in ("programs", "tests"):
            shutil.copytree(ROOT / d, tree / d)
        for f in ("Cargo.toml", "Cargo.lock"):
            shutil.copy(ROOT / f, tree / f)
        while True:
            try:
                name, f, old, new, nth = jobs.get_nowait()
            except queue.Empty:
                return
            for g in src:
                (tree / "programs/nexward/src" / g).write_text(src[g])
            (tree / "programs/nexward/src" / f).write_text(apply(src[f], old, new, nth))
            build = subprocess.run(
                ["cargo", "build-sbf", "--tools-version", "v1.57", "--arch", "v3", "--manifest-path", "programs/nexward/Cargo.toml", "--sbf-out-dir", "deploy", "--", "--target-dir", str(tree / "target")],
                cwd=tree, capture_output=True, text=True,
            )
            if build.returncode:
                results[name] = ("NO BUILD", build.stderr[-600:])
            else:
                env = {**os.environ, "NEXWARD_SO": str(tree / "deploy/nexward.so")}
                caught = None
                for b in bins:
                    r = subprocess.run([b], cwd=ROOT / "tests", env=env, capture_output=True, text=True)
                    if r.returncode:
                        caught = next((l for l in r.stdout.splitlines() if l.endswith("FAILED")), "failed")
                        break
                results[name] = ("caught", caught) if caught else ("SURVIVED", "")
            print(f"{results[name][0]:9} {name} {results[name][1]}", flush=True)

    try:
        threads = [threading.Thread(target=work, args=(n,)) for n in range(WORKERS)]
        [t.start() for t in threads]
        [t.join() for t in threads]
    finally:
        shutil.rmtree(base, ignore_errors=True)
    bad = [n for n, r in results.items() if r[0] != "caught"]
    print(f"\n{len(results) - len(bad)} of {len(picked)} caught" + (f"; look at: {', '.join(bad)}" if bad else ""))
    sys.exit(bool(bad) or len(results) != len(picked))


main()
