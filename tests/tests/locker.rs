use nexward_tests::*;

const TX_FEE: u64 = 5_000;

fn err(r: Result<(), String>, name: &str) {
    assert_eq!(r.unwrap_err(), name);
}

/// Two lockers, 1 to 3, and a week funded with 4 Solana.
fn week() -> (World, Keypair, Keypair) {
    let mut w = World::bound();
    let (a, b) = (w.holder(100 * COIN), w.holder(300 * COIN));
    w.lock(&a, 100 * COIN).unwrap();
    w.lock(&b, 300 * COIN).unwrap();
    w.fees(8 * SOL);
    w.weekly(&a).unwrap();
    (w, a, b)
}

fn near(got: u64, want: u64) {
    assert!(got <= want && want - got <= 2, "{got} against {want}");
}

#[test]
fn the_stream_pays_in_proportion_over_seven_days() {
    let (mut w, a, b) = week();
    w.pass(WEEK / 2);
    near(w.earned(&a.pubkey()), SOL / 2);
    near(w.earned(&b.pubkey()), 3 * SOL / 2);
    w.pass(WEEK);
    let before = w.lamports(&a.pubkey());
    w.claim(&a).unwrap();
    near(w.lamports(&a.pubkey()) + 5_000 - before, SOL);
    near(w.earned(&b.pubkey()), 3 * SOL);
    w.claim(&a).unwrap();
    assert_eq!(w.position(&a.pubkey()).rewards, 0);
}

#[test]
fn unlocking_takes_seven_days_and_earns_nothing() {
    let (mut w, a, _) = week();
    err(w.request_unlock(&a, 101 * COIN), "TooMuch");
    err(w.request_unlock(&a, 0), "ZeroAmount");
    err(w.withdraw(&a), "NothingUnlocking");
    err(w.cancel_unlock(&a), "NothingUnlocking");
    w.request_unlock(&a, 100 * COIN).unwrap();
    w.pass(WEEK - 1);
    assert_eq!(w.earned(&a.pubkey()), 0);
    err(w.withdraw(&a), "StillLocked");
    w.pass(1);
    w.withdraw(&a).unwrap();
    assert_eq!(w.balance(&token_account(&a.pubkey())), 100 * COIN);
    w.close(&a).unwrap();
    assert!(!w.has_position(&a.pubkey()));
    w.lock(&a, COIN).unwrap();
    assert_eq!(w.earned(&a.pubkey()), 0);
}

#[test]
fn a_new_request_pays_out_ready_coins_and_restarts_the_rest() {
    let (mut w, a, _) = week();
    w.request_unlock(&a, 40 * COIN).unwrap();
    w.pass(WEEK / 2);
    w.request_unlock(&a, 10 * COIN).unwrap();
    assert_eq!(w.position(&a.pubkey()).unlocking, 50 * COIN);
    w.pass(WEEK / 2);
    err(w.withdraw(&a), "StillLocked");
    w.pass(WEEK / 2);
    w.request_unlock(&a, 20 * COIN).unwrap();
    assert_eq!(w.balance(&token_account(&a.pubkey())), 50 * COIN);
    let p = w.position(&a.pubkey());
    assert_eq!((p.locked, p.unlocking, p.unlock_at), (30 * COIN, 20 * COIN, w.now() + WEEK));
}

#[test]
fn cancel_puts_everything_back() {
    let (mut w, a, _) = week();
    w.request_unlock(&a, 60 * COIN).unwrap();
    w.cancel_unlock(&a).unwrap();
    let p = w.position(&a.pubkey());
    assert_eq!((p.locked, p.unlocking, p.unlock_at), (100 * COIN, 0, 0));
    assert_eq!(w.locker().total_locked, 400 * COIN);
    err(w.close(&a), "PositionNotEmpty");
}

#[test]
fn a_close_never_drops_reward() {
    let (mut w, a, _) = week();
    w.pass(WEEK);
    w.request_unlock(&a, 100 * COIN).unwrap();
    w.pass(WEEK);
    w.withdraw(&a).unwrap();
    err(w.close(&a), "PositionNotEmpty");
    w.claim(&a).unwrap();
    w.close(&a).unwrap();
}

#[test]
fn a_rise_of_rent_delays_the_last_claim_and_loses_nothing() {
    let mut w = World::bound();
    let a = w.holder(COIN);
    w.lock(&a, COIN).unwrap();
    w.fees(20_000_000);
    w.weekly(&a).unwrap();
    w.pass(WEEK);
    let owed = w.earned(&a.pubkey());
    let per_byte = w.svm.minimum_balance_for_rent_exemption(0) / 128;
    w.set_rent(per_byte * 2);
    let before = w.lamports(&a.pubkey());
    w.claim(&a).unwrap();
    let first = w.lamports(&a.pubkey()) + TX_FEE - before;
    assert!(first > 0 && first < owed);
    assert_eq!(w.position(&a.pubkey()).rewards, owed - first);
    assert_eq!(w.free(&locker()), 0);
    w.set_rent(per_byte);
    w.claim(&a).unwrap();
    assert_eq!(w.lamports(&a.pubkey()) + 2 * TX_FEE - before, owed);
}

#[test]
fn a_close_never_drops_unlocking_coins() {
    let mut w = World::bound();
    let a = w.holder(COIN);
    w.lock(&a, COIN).unwrap();
    w.request_unlock(&a, COIN).unwrap();
    err(w.close(&a), "PositionNotEmpty");
    w.pass(WEEK);
    err(w.close(&a), "PositionNotEmpty");
    w.withdraw(&a).unwrap();
    w.close(&a).unwrap();
}

#[test]
fn coins_return_only_to_an_account_of_the_owner() {
    let (mut w, a, b) = week();
    w.request_unlock(&a, COIN).unwrap();
    w.pass(WEEK);
    err(w.withdraw_into(&a, &b.pubkey()), "ConstraintTokenOwner");
    w.withdraw(&a).unwrap();
}

#[test]
fn nobody_touches_another_position() {
    let (mut w, a, b) = week();
    w.request_unlock(&a, COIN).unwrap();
    w.pass(WEEK);
    assert!(w.withdraw_of(&b, &a.pubkey()).is_err());
    assert!(w.claim_of(&b, &a.pubkey()).is_err());
}

#[test]
fn reward_from_an_empty_time_streams_again() {
    let mut w = World::bound();
    let a = w.holder(COIN);
    w.fees(2 * SOL);
    w.weekly(&a).unwrap();
    w.pass(WEEK);
    // No new fees: the stream restarts for the reward nobody was there to earn.
    w.weekly(&a).unwrap();
    assert_eq!(w.receipt(1).pot_funded, 0);
    w.lock(&a, COIN).unwrap();
    w.pass(WEEK);
    near(w.earned(&a.pubkey()), SOL);
    w.claim(&a).unwrap();
}

#[test]
fn a_run_inside_a_stream_carries_the_rest_over() {
    let mut w = World::bound();
    let a = w.holder(COIN);
    w.lock(&a, COIN).unwrap();
    w.pass(3 * 86_400);
    w.fees(2 * SOL);
    w.weekly(&a).unwrap();
    w.next_monday();
    w.fees(2 * SOL);
    w.weekly(&a).unwrap();
    w.pass(WEEK);
    near(w.earned(&a.pubkey()), 2 * SOL);
}

/// One base unit locked against the largest stream the figures are sized for, then the whole supply.
#[test]
fn extremes_stay_within_the_figures() {
    let mut w = World::bound();
    let (a, b) = (w.holder(1), w.holder(1_000_000_000 * COIN));
    w.lock(&a, 1).unwrap();
    for _ in 0..3 {
        w.fees(1_000_000 * SOL);
        w.weekly(&a).unwrap();
        w.pass(WEEK);
    }
    w.lock(&b, 1_000_000_000 * COIN).unwrap();
    w.fees(1);
    w.weekly(&a).unwrap();
    w.fees(1_000_000 * SOL);
    w.pass(WEEK);
    w.weekly(&a).unwrap();
    w.pass(WEEK);
    w.claim(&a).unwrap();
    w.claim(&b).unwrap();
    w.request_unlock(&b, 1_000_000_000 * COIN).unwrap();
    w.pass(WEEK);
    w.withdraw(&b).unwrap();
}
