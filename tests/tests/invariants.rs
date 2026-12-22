//! Long random runs. After every step the accounts must cover everything they owe.
use nexward_tests::*;

struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn check(w: &World, who: &[Keypair], step: usize) {
    let (v, l) = (w.vault(), w.locker());
    assert!(w.free(&vault()) >= v.cause_accrued + v.pot_accrued, "step {step}: the vault covers its split");

    let (mut locked, mut unlocking, mut earned) = (0, 0, 0u64);
    for k in who.iter().map(|k| k.pubkey()).filter(|k| w.has_position(k)) {
        let p = w.position(&k);
        locked += p.locked;
        unlocking += p.unlocking;
        earned += w.earned(&k);
    }
    assert_eq!(l.total_locked, locked, "step {step}");
    assert_eq!(w.balance(&coins()), locked + unlocking, "step {step}: every coin is accounted for");

    let to = w.now().min(l.period_finish).max(l.last_update);
    let mut idle = l.unassigned;
    if l.total_locked == 0 {
        idle += (l.rate_scaled * (to - l.last_update) as u128 / SCALE) as u64;
    }
    let left = (l.rate_scaled * (l.period_finish - to).max(0) as u128 / SCALE) as u64;
    assert!(w.free(&locker()) >= earned + idle + left, "step {step}: the locker covers its reward");
    assert_eq!(w.free(&locker()), l.rewards_funded - l.rewards_paid, "step {step}");
    assert_eq!(v.pot_funded_total, l.rewards_funded, "step {step}");
    assert_eq!(
        v.received_total + v.top_up_total,
        v.cause_paid_total + v.pot_funded_total + v.cause_accrued + v.pot_accrued,
        "step {step}: nothing appears or vanishes"
    );
}

fn run(seed: u64, steps: usize) {
    let mut w = World::bound();
    let mut d = Dice(seed);
    let who: Vec<Keypair> = [1, 7 * COIN, 1_000 * COIN, 40_000_000 * COIN, 900_000_000 * COIN].map(|n| w.holder(n)).into();
    let (mut runs, mut claims) = (0, 0);
    for step in 0..steps {
        let k = who[d.roll(5) as usize].insecure_clone();
        let key = k.pubkey();
        let has = w.has_position(&key);
        match d.roll(12) {
            0 | 1 => w.fees(d.roll(20 * SOL)),
            2 => w.collect(&k).unwrap(),
            3 => w.top_up(&k, 1 + d.roll(SOL / 100)).unwrap(),
            4 => runs += w.weekly(&k).is_ok() as u32,
            5 | 6 => {
                let have = w.balance(&token_account(&key));
                if have > 0 {
                    w.lock(&k, 1 + d.roll(have)).unwrap();
                }
            }
            7 if has && w.position(&key).locked > 0 => {
                let n = w.position(&key).locked;
                w.request_unlock(&k, 1 + d.roll(n)).unwrap();
            }
            8 if has && w.position(&key).unlocking > 0 => {
                let ready = w.now() >= w.position(&key).unlock_at;
                assert_eq!(w.withdraw(&k).is_ok(), ready, "step {step}");
            }
            9 if has => {
                let want = w.earned(&key);
                let before = w.locker().rewards_paid;
                w.claim(&k).unwrap();
                assert_eq!(w.locker().rewards_paid - before, want, "step {step}");
                claims += 1;
            }
            10 if has && w.position(&key).unlocking > 0 => w.cancel_unlock(&k).unwrap(),
            _ => w.pass(d.roll(2 * 86_400) as i64),
        }
        check(&w, &who, step);
    }
    assert!(runs > 5 && claims > 5, "the run exercised {runs} weeks and {claims} claims");

    // Everyone leaves with their coins, and the locker keeps only what rounding left behind or nobody earned.
    for k in &who {
        if w.has_position(&k.pubkey()) {
            let n = w.position(&k.pubkey()).locked;
            if n > 0 {
                w.request_unlock(k, n).unwrap();
            }
        }
    }
    w.pass(WEEK);
    for k in &who {
        if w.has_position(&k.pubkey()) {
            if w.position(&k.pubkey()).unlocking > 0 {
                w.withdraw(k).unwrap();
            }
            w.claim(k).unwrap();
            w.close(k).unwrap();
        }
    }
    assert_eq!(w.balance(&coins()), 0);
}

#[test]
fn seed_1() {
    run(0x9e37_79b9_7f4a_7c15, 1_500);
}
#[test]
fn seed_2() {
    run(0xdead_beef_cafe_f00d, 1_500);
}
#[test]
fn seed_3() {
    run(42, 1_500);
}
#[test]
fn seed_4() {
    run(20_261_223, 1_500);
}
