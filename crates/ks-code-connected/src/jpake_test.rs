//! RFC 8235 and 8236 have no test vectors, for no group. So: the values of RFC 9496 for the group, values
//! of a second implementation (`tests/jpake_second.py`), and what a dishonest side could try.

use curve25519_dalek::traits::Identity;
use ks_code_connected_wire::unhex;

use super::*;

const L: &[u8] = b"listens\x01\x01";
const C: &[u8] = b"connects\x02\x02";
const SESSION: [u8; 32] = [9; 32];

/// Other numbers for each seed, the same ones each time.
fn fixed(seed: &[u8]) -> impl FnMut(&mut [u8; 64]) + use<> {
    let (seed, mut n) = (seed.to_vec(), 0u8);
    move |out| {
        n += 1;
        let hash = digest::digest(&digest::SHA512, &[&seed[..], &[n]].concat());
        out.copy_from_slice(hash.as_ref());
    }
}

fn place(me: &[u8], other: &[u8], session: [u8; 32]) -> Place {
    Place { me: me.into(), other: other.into(), session }
}

fn begin(pin: &str, me: &[u8], other: &[u8]) -> (First, Round1) {
    First::new(pin, place(me, other, SESSION), &mut fixed(me)).unwrap()
}

/// Both sides up to their confirmations.
fn run(one: (&str, Place), two: (&str, Place)) -> Result<(Confirmations, Confirmations), Cheated> {
    let (mut r1, mut r2) = (fixed(b"1"), fixed(b"2"));
    let (a, a1) = First::new(one.0, one.1, &mut r1)?;
    let (b, b1) = First::new(two.0, two.1, &mut r2)?;
    let (a, a2) = a.hear(&b1, &mut r1)?;
    let (b, b2) = b.hear(&a1, &mut r2)?;
    Ok((a.hear(&b2)?, b.hear(&a2)?))
}

#[test]
fn the_group_is_the_one_of_rfc_9496() {
    let hex = |n: u64| write(&(G * Scalar::from(n))).to_string();
    assert_eq!(hex(0), "0".repeat(64));
    assert_eq!(hex(1), "e2f2ae0a6abc4e71a884a961c500515f58e30b6aa582dd8db6a65945e08d2d76");
    assert_eq!(hex(2), "6a493210f7499cd17fecb510ae0cea23a110e8d5b901f8acadd3095c73a3b919");
}

#[test]
fn a_second_implementation_gets_the_same_values() {
    let cases: serde_json::Value = serde_json::from_str(include_str!("../tests/jpake_values.json")).unwrap();
    let cases = cases.as_array().unwrap();
    assert_eq!(cases.len(), 3);
    for (n, case) in cases.iter().enumerate() {
        let session = unhex(case["session"].as_str().unwrap()).unwrap().try_into().unwrap();
        let (listens, connects) = ([b"listens".as_slice(), &[1; 32]].concat(), [b"connects".as_slice(), &[2; 32]].concat());
        let pin = case["pin"].as_str().unwrap();
        let (mut ra, mut rb) = (fixed(&[b'a', n as u8]), fixed(&[b'b', n as u8]));
        let (a, a1) = First::new(pin, place(&listens, &connects, session), &mut ra).unwrap();
        let (b, b1) = First::new(pin, place(&connects, &listens, session), &mut rb).unwrap();
        let (a, a2) = a.hear(&b1, &mut ra).unwrap();
        let (b, b2) = b.hear(&a1, &mut rb).unwrap();
        let (a, b) = (a.hear(&b2).unwrap(), b.hear(&a2).unwrap());
        for (side, one, two, done) in [("listens", a1, a2, a), ("connects", b1, b2, b)] {
            assert_eq!(serde_json::to_value(one).unwrap(), case[side]["one"], "{side} {n}");
            assert_eq!(serde_json::to_value(two).unwrap(), case[side]["two"], "{side} {n}");
            assert_eq!(done.mine.to_string(), case[side]["confirms"], "{side} {n}");
        }
    }
}

#[test]
fn the_same_pin_agrees_and_nothing_else_does() {
    let ok = |one, two| run(one, two).map(|(a, b)| (a.is_theirs(&b.mine), b.is_theirs(&a.mine)));
    let (l, c) = (|| place(L, C, SESSION), || place(C, L, SESSION));
    assert_eq!(ok(("471147", l()), ("471147", c())), Ok((true, true)));
    for wrong in ["471148", "", "4711470", " 471147", "४७११४७"] {
        assert_eq!(ok(("471147", l()), (wrong, c())), Ok((false, false)), "{wrong}");
    }
    // Somebody in between has two TLS sessions, or shows a key of their own.
    assert!(ok(("471147", l()), ("471147", place(C, L, [8; 32]))).is_err(), "another session");
    assert!(ok(("471147", l()), ("471147", place(b"connects\x03\x03", L, SESSION))).is_err(), "another key than the one seen");
    assert!(ok(("471147", l()), ("471147", place(C, b"listens\x03\x03", SESSION))).is_err(), "another key was seen");
}

#[test]
fn a_side_never_confirms_with_its_own_words() {
    let (a, b) = run(("1", place(L, C, SESSION)), ("1", place(C, L, SESSION))).unwrap();
    assert!(!a.is_theirs(&a.mine) && !b.is_theirs(&b.mine));
    assert_ne!(a.mine, b.mine);
    assert!(!a.is_theirs(&Bytes32([0; 32])));
}

#[test]
fn what_is_sent_back_is_refused() {
    let mut r = fixed(b"x");
    assert!(First::new("1", place(L, L, SESSION), &mut r).is_err(), "itself");
    let (a, a1) = begin("1", L, C);
    assert!(a.hear(&a1, &mut r).is_err(), "the first round");
    // The first round is an honest one; only the second is its own.
    let ((a, _), (_, b1)) = (begin("1", L, C), begin("1", C, L));
    let (a, a2) = a.hear(&b1, &mut r).unwrap();
    assert!(a.hear(&a2).is_err(), "the second round");
}

#[test]
fn what_was_heard_in_another_run_is_worth_nothing() {
    let (_, old) = First::new("1", place(C, L, [1; 32]), &mut fixed(b"old")).unwrap();
    assert!(begin("1", L, C).0.hear(&old, &mut fixed(b"x")).is_err(), "a first round of another session");
    // Even in the same session a second round belongs to its first one.
    let second = |seed: &[u8]| {
        let mut r = fixed(seed);
        let (b, b1) = First::new("1", place(C, L, SESSION), &mut r).unwrap();
        (b1, b.hear(&begin("1", L, C).1, &mut r).unwrap().1)
    };
    let ((one, two), (other_one, _)) = (second(b"p"), second(b"q"));
    let hear = |b1: &Round1| begin("1", L, C).0.hear(b1, &mut fixed(b"x")).unwrap().0;
    assert!(hear(&one).hear(&two).is_ok());
    let mixed = hear(&other_one).hear(&two);
    assert!(mixed.is_err(), "a second round of another run");
}

#[test]
fn the_neutral_element_and_what_is_no_element_are_refused() {
    let zero = write(&RistrettoPoint::identity());
    let mut high = [0xff; 32];
    high[0] = 0xec; // p - 1: negative
    high[31] = 0x7f;
    let mut p = high;
    p[0] = 0xed; // p: zero written another way
    let mut one = [0; 32];
    one[0] = 1; // negative
    let (_, good) = begin("1", C, L);
    for bad in [zero, Bytes32(high), Bytes32(p), Bytes32(one), Bytes32([0xff; 32])] {
        for at in 0..2 {
            let mut round = good.clone();
            if at == 0 { round.g1 = bad } else { round.g2 = bad }
            assert!(begin("1", L, C).0.hear(&round, &mut fixed(b"x")).is_err(), "{bad} {at}");
        }
        let (a, _) = begin("1", L, C).0.hear(&good, &mut fixed(b"x")).unwrap();
        let p = Proof { v: bad, r: Bytes32([0; 32]) };
        assert!(a.hear(&Round2 { a: bad, p }).is_err(), "{bad} in the second round");
    }
    // The neutral element with a proof that is right for it: r = v for x = 0.
    let place_c = place(C, L, SESSION);
    let mut r = fixed(b"z");
    let nothing = RistrettoPoint::identity();
    let proof = prove(&G, &Scalar::ZERO, &nothing, &place_c, &mut r);
    assert!(verify(&G, &nothing, &proof, &place(L, C, SESSION)).is_ok(), "the proof alone does not see it");
    let round = Round1 { g1: zero, p1: proof, ..good };
    assert!(begin("1", L, C).0.hear(&round, &mut r).is_err());
}

#[test]
fn a_base_that_cancels_out_is_refused() {
    // Who knows g1 and g3 of both sides still has to prove the number behind g4 = -(g1 + g3), and cannot.
    // Here the test knows every number, so that only the look at the base is left to refuse it.
    let mut ra = fixed(b"a");
    let (a, _) = First::new("1", place(L, C, SESSION), &mut ra).unwrap();
    let x1 = secret(&mut fixed(b"a"));
    let mut r = fixed(b"c");
    let x3 = secret(&mut r);
    let x4 = -(*x1 + *x3);
    let (g3, g4) = (G * *x3, G * x4);
    let place_c = place(C, L, SESSION);
    let round = Round1 { g1: write(&g3), g2: write(&g4), p1: prove(&G, &x3, &g3, &place_c, &mut r), p2: prove(&G, &x4, &g4, &place_c, &mut r) };
    assert!(a.hear(&round, &mut ra).is_err());
}

#[test]
fn every_changed_byte_is_noticed() {
    let (_, b1) = begin("1", C, L);
    let bytes = |r: &Round1| [r.g1, r.g2, r.p1.v, r.p1.r, r.p2.v, r.p2.r];
    for part in 0..6 {
        for at in 0..32 {
            let mut all = bytes(&b1);
            all[part].0[at] ^= 1;
            let [g1, g2, v1, r1, v2, r2] = all;
            let round = Round1 { g1, g2, p1: Proof { v: v1, r: r1 }, p2: Proof { v: v2, r: r2 } };
            assert!(begin("1", L, C).0.hear(&round, &mut fixed(b"x")).is_err(), "{part} {at}");
        }
    }
    // The two halves changed places.
    let round = Round1 { g1: b1.g2, g2: b1.g1, p1: b1.p1.clone(), p2: b1.p2.clone() };
    assert!(begin("1", L, C).0.hear(&round, &mut fixed(b"x")).is_err());
}

#[test]
fn a_number_has_one_way_to_be_written() {
    // r plus the order of the group is the same number and has to be refused.
    let (_, mut b1) = begin("1", C, L);
    let order = unhex("edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010").unwrap();
    let mut carry = 0;
    for (byte, add) in b1.p1.r.0.iter_mut().zip(order) {
        let sum = u16::from(*byte) + u16::from(add) + carry;
        (*byte, carry) = (sum as u8, sum >> 8);
    }
    assert!(begin("1", L, C).0.hear(&b1, &mut fixed(b"x")).is_err());
}
