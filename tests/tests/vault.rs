use nexward_tests::*;

type Pubkey = anchor_lang::prelude::Pubkey;

fn err(r: Result<(), String>, name: &str) {
    assert_eq!(r.unwrap_err(), name);
}

#[test]
fn only_the_deployer_opens_the_vault_and_only_once() {
    let mut w = World::deployed();
    let other = w.launcher.insecure_clone();
    err(w.initialize_as(&other), "OnlyDeployer");
    let own = w.foreign_program_data(&other);
    err(w.initialize_with(&other, own), "OnlyDeployer");
    w.initialize().unwrap();
    assert!(w.initialize().is_err());
    let v = w.vault();
    assert_eq!(v.launcher, w.launcher.pubkey());
    assert_eq!((v.epoch0 - MONDAY_1400) % WEEK, 0);
    assert!(v.epoch0 <= T0 && T0 - v.epoch0 < WEEK);
}

#[test]
fn bind_takes_a_coin_whose_fees_are_locked_to_the_vault() {
    let mut w = World::bound();
    assert_eq!(w.vault().mint, w.mint);
    assert_eq!(w.balance(&coins()), 0);
    assert!(w.bind().is_err());
}

#[test]
fn bind_refuses_everyone_but_the_launcher() {
    let mut w = World::open();
    w.launch(&Launch::default());
    let d = w.deployer.insecure_clone();
    err(w.bind_as(&d), "OnlyLauncher");
}

#[test]
fn bind_refuses_every_other_launch() {
    let k = Pubkey::new_unique();
    let ok = Launch::default;
    let cases: Vec<(&str, Launch, &str)> = vec![
        ("creator is a wallet", Launch { creator: Some(k), ..ok() }, "FeesGoElsewhere"),
        ("another quote", Launch { quote_mint: k, ..ok() }, "NotPairedWithSolana"),
        ("cashback", Launch { cashback: true, ..ok() }, "FeesGoElsewhere"),
        ("holder reward", Launch { holder_reward: true, ..ok() }, "FeesGoElsewhere"),
        ("paused", Launch { status: 0, ..ok() }, "FeesGoElsewhere"),
        ("still editable", Launch { revoked: false, ..ok() }, "FeesGoElsewhere"),
        ("someone else is paid", Launch { shareholders: vec![(k, 10_000)], ..ok() }, "FeesGoElsewhere"),
        ("shared", Launch { shareholders: vec![(vault(), 9_999), (k, 1)], ..ok() }, "FeesGoElsewhere"),
        ("a second name", Launch { shareholders: vec![(vault(), 10_000), (k, 0)], ..ok() }, "FeesGoElsewhere"),
        ("part only", Launch { shareholders: vec![(vault(), 9_999)], ..ok() }, "FeesGoElsewhere"),
        ("nobody", Launch { shareholders: vec![], ..ok() }, "FeesGoElsewhere"),
        ("config of another coin", Launch { config_mint: Some(k), ..ok() }, "FeesGoElsewhere"),
        ("curve is not pump's", Launch { curve_owner: k, ..ok() }, "NotAPumpCoin"),
        ("config is not pump's", Launch { config_owner: k, ..ok() }, "FeesGoElsewhere"),
    ];
    for (what, launch, name) in cases {
        let mut w = World::open();
        w.launch(&launch);
        assert_eq!(w.bind().unwrap_err(), name, "{what}");
    }
}

#[test]
fn bind_reads_no_other_kind_of_account() {
    let mut w = World::open();
    w.launch(&Launch::default());
    for key in [w.curve(), w.config()] {
        let good = w.svm.get_account(&key).unwrap();
        let mut other = good.clone();
        other.data[0] ^= 1;
        w.svm.set_account(key, other).unwrap();
        assert!(w.bind().is_err());
        w.svm.set_account(key, good).unwrap();
    }
    w.bind().unwrap();
}

#[test]
fn collect_splits_in_half_and_counts_nothing_twice() {
    let mut w = World::bound();
    let a = w.holder(0);
    w.fees(1_001);
    w.collect(&a).unwrap();
    w.collect(&a).unwrap();
    let v = w.vault();
    assert_eq!((v.cause_accrued, v.pot_accrued, v.received_total), (501, 500, 1_001));
    w.top_up(&a, 70).unwrap();
    w.collect(&a).unwrap();
    let v = w.vault();
    assert_eq!((v.cause_accrued, v.pot_accrued, v.received_total, v.top_up_total), (501, 570, 1_001, 70));
    err(w.top_up(&a, 0), "ZeroAmount");
}

#[test]
fn weekly_pays_the_cause_funds_the_stream_and_leaves_a_receipt() {
    let mut w = World::bound();
    let a = w.holder(100 * COIN);
    w.lock(&a, 100 * COIN).unwrap();
    w.fees(10 * SOL);
    let before = w.lamports(&CAUSE);
    w.weekly(&a).unwrap();
    assert_eq!(w.lamports(&CAUSE) - before, 5 * SOL);
    assert_eq!(w.free(&locker()), 5 * SOL);
    assert_eq!(w.free(&vault()), 0);
    let r = w.receipt(0);
    assert_eq!((r.index, r.week, r.cause_paid, r.pot_funded, r.timestamp), (0, 0, 5 * SOL, 5 * SOL, T0));
    err(w.weekly(&a), "TooEarly");

    w.next_monday();
    w.pass(-1);
    err(w.weekly(&a), "TooEarly");
    w.pass(1);
    w.weekly(&a).unwrap();
    assert_eq!(w.vault().receipt_count, 2);
    assert_eq!(w.receipt(1).week, 1);
}

#[test]
fn weekly_waits_for_the_coin_and_pays_no_other_address() {
    let mut w = World::open();
    let a = w.holder(0);
    assert!(w.weekly(&a).is_err());
    w.launch(&Launch::default());
    w.bind().unwrap();
    w.fees(SOL);
    err(w.weekly_to(&a, a.pubkey()), "ConstraintAddress");
}

#[test]
fn a_skipped_week_is_one_run_later() {
    let mut w = World::bound();
    let a = w.holder(COIN);
    w.weekly(&a).unwrap();
    w.fees(2 * SOL);
    w.pass(5 * WEEK);
    w.weekly(&a).unwrap();
    err(w.weekly(&a), "TooEarly");
    assert_eq!(w.receipt(1).week, 5);
    assert_eq!(w.receipt(1).cause_paid, SOL);
}

#[test]
fn a_payment_too_small_for_an_empty_cause_account_waits() {
    let mut w = World::bound();
    let a = w.holder(COIN);
    w.svm.set_account(CAUSE, Default::default()).unwrap();
    w.fees(2_000);
    w.weekly(&a).unwrap();
    assert_eq!((w.receipt(0).cause_paid, w.vault().cause_accrued), (0, 1_000));
    w.fees(2 * SOL);
    w.pass(WEEK);
    w.weekly(&a).unwrap();
    assert_eq!(w.lamports(&CAUSE), SOL + 1_000);
}

#[test]
fn a_change_of_rent_never_stops_the_weekly_run() {
    let mut w = World::bound();
    let a = w.holder(COIN);
    w.lock(&a, COIN).unwrap();
    let per_byte = w.svm.minimum_balance_for_rent_exemption(0) / 128;
    w.set_rent(per_byte * 3);
    w.collect(&a).unwrap();
    assert_eq!(w.vault().received_total, 0);
    w.fees(SOL);
    w.collect(&a).unwrap();
    w.weekly(&a).unwrap();
    assert!(w.receipt(0).cause_paid > 0 && w.receipt(0).cause_paid < SOL / 2);
    // Already split, then a rise: the run pays what is above the new rent and keeps the rest owed.
    w.pass(WEEK);
    let v = w.vault();
    w.fees(1_000_000 + w.svm.minimum_balance_for_rent_exemption(8 + 193) - w.lamports(&vault()) + v.cause_accrued + v.pot_accrued);
    w.collect(&a).unwrap();
    w.set_rent(per_byte * 4);
    w.weekly(&a).unwrap();
    assert_eq!(w.free(&vault()), 0);
    let v = w.vault();
    assert!(v.cause_accrued + v.pot_accrued > 0);
    w.set_rent(per_byte / 2);
    w.fees(SOL);
    w.pass(WEEK);
    w.weekly(&a).unwrap();
    assert!(w.receipt(2).cause_paid > SOL / 2);
}
