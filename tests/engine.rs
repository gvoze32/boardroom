mod common;

use common::*;
use boardroom::contracts::{BLANK, RECORD, is_record};
use boardroom::crypto;
use boardroom::deals;
use boardroom::masterleague::{self as ml, Finances, LoanRequest, MasterLeague, Source, TransferRequest};
use boardroom::playerdb as pdb;

fn open_with(dir: &TempDir, data: Vec<u8>) -> MasterLeague {
    let path = write_save(&dir.0.join("ML00000001"), data);
    let mut game = MasterLeague::open(&path).unwrap();
    game.set_managed_team(MANAGED).unwrap();
    game
}

fn open(dir: &TempDir) -> MasterLeague {
    open_with(dir, build_data(false))
}

fn incoming(source: usize, pid: u32, fee: i64, salary: i64, end: boardroom::contracts::Date) -> TransferRequest {
    TransferRequest {
        fee_eur: fee,
        salary_eur: Some(salary),
        contract_end: Some(end),
        ..TransferRequest::new(Source::Club(source), MANAGED, pid)
    }
}

fn words(data: &[u8], off: usize) -> [u32; 12] {
    core::array::from_fn(|i| u32::from_le_bytes(data[off + 4 * i..off + 4 * i + 4].try_into().unwrap()))
}

fn salary_budget(game: &MasterLeague) -> i64 {
    game.finances().unwrap().salary_eur
}

#[test]
fn corrupted_block_is_rejected() {
    let dir = TempDir::new("corrupt");
    let path = write_save(&dir.0.join("ML00000001"), vec![0u8; 4096]);
    let mut blob = std::fs::read(path).unwrap();
    let n = blob.len();
    blob[n - 100] ^= 1;
    assert!(crypto::unpack(&blob, true).is_err());
}

#[test]
fn discovers_clubs_finances_contracts_and_description() {
    let dir = TempDir::new("discover");
    let game = open(&dir);
    assert_eq!(game.teams.len(), CLUBS);
    assert_eq!(game.finances().unwrap(), Finances { transfer_eur: 50_000_000, salary_eur: 20_000_000 });
    assert_eq!(game.manager_name().unwrap(), "Test Manager");
    assert_eq!(game.contract_count(), SQUAD);
    let expected_wages: i64 = (0..SQUAD as i64).map(|j| (10_000 + j) * 100).sum();
    assert_eq!(game.wage_bill_eur(), expected_wages);
    assert_eq!(game.game_date, Some(date(2025, 8, 6)));
    assert_eq!(game.described_club, Some(MANAGED));
    assert_eq!(game.contract_end_in(3), date(2028, 8, 31));
    assert_eq!(game.contract_end_in(1), date(2026, 8, 31));
    assert_eq!(game.other_candidates().len(), 2 * NATIONAL);
}

#[test]
fn localized_team_names_use_abbreviations() {
    let dir = TempDir::new("localized");
    assert_eq!(open_with(&dir, build_data(true)).teams.len(), CLUBS);
}

#[test]
fn fl27_save_opens_and_is_saved_with_its_own_key() {
    let dir = TempDir::new("fl27");
    let (y, m, d) = GAME_DATE;
    let path = write_save_as(&dir.0.join("ML00000001"), build_data(false), "SP Football Life 2027", &format!("Club 0 / League\n{d}/{m}/{y}\nLeague"));
    let mut game = MasterLeague::open(&path).unwrap();
    assert_eq!(game.game, "SP Football Life 2027");
    game.set_finances(60_000_000, 20_000_000).unwrap();
    game.write(None).unwrap();
    let saved = crypto::unpack(&std::fs::read(&path).unwrap(), true).unwrap();
    assert_eq!(saved.master_key, &crypto::FL27_KEY);
    assert_eq!(MasterLeague::open(&path).unwrap().finances().unwrap().transfer_eur, 60_000_000);
}

#[test]
fn pes21_budget_block_is_found_at_its_own_offset() {
    let dir = TempDir::new("pes21");
    let mut data = build_data(false);
    data[ml::FL26_FINANCE..ml::FL26_FINANCE + 0x18].fill(0xAB);
    put_words(&mut data, ml::PES21_FINANCE, &[123_456, 0, 0, 0, 0, 65_432]);
    let path = write_save_as(&dir.0.join("ML00000001"), data, "eFootball PES 2021 SEASON UPDATE", "Club 0 / League\n1/7/2021\nLeague");
    let game = MasterLeague::open(&path).unwrap();
    let fin = game.finances().unwrap();
    assert_eq!((fin.transfer_eur, fin.salary_eur), (12_345_600, 6_543_200));
}

#[test]
fn second_season_budget_block_is_editable() {
    // From a second-season FL26 save: +0x10 holds the transfer budget the season started with.
    let dir = TempDir::new("second-season");
    let mut data = build_data(false);
    put_words(&mut data, ml::FL26_FINANCE, &[1_251_105, 0, 0, 0, 1_251_105, 2_340_967]);
    let mut game = open_with(&dir, data);
    assert!(game.finance_error.is_none());
    let fin = game.finances().unwrap();
    assert_eq!((fin.transfer_eur, fin.salary_eur), (125_110_500, 234_096_700));
    game.set_finances(100_000_000, 234_096_700).unwrap();
    assert_eq!(u32_at(&game.data, ml::FL26_FINANCE + 0x10), 1_251_105);
}

#[test]
fn unrecognised_lists_fall_back_to_joining_right_away() {
    // The row before contract slot 0 lost its marker, so no agreed deal can be written.
    let mut data = build_data(false);
    data[FIRST_ROW - RECORD + 32] ^= 1;
    let mut game = open_with(&TempDir::new("incoming"), data);
    let original = game.data.clone();
    let target = club_player(7, 2);
    let op = game.transfer(incoming(7, target.player_id, 12_345_678, 2_500_049, date(2029, 8, 31))).unwrap();
    assert!(op.description.contains("joined right away"));
    let fin = game.finances().unwrap();
    assert_eq!(fin.transfer_eur, 50_000_000 - 12_345_700);
    // The game derives the remaining salary budget from the wage bill.
    assert_eq!(fin.salary_eur, 20_000_000);
    assert!(game.roster(Source::Club(MANAGED)).contains(&target));
    assert!(!game.roster(Source::Club(7)).contains(&target));
    let c = game.contract_of(&target).unwrap();
    // Appended after the last row (squad + negotiation); the row before it is untouched.
    assert_eq!(c.offset, FIRST_ROW + (SQUAD + 1) * RECORD);
    assert_eq!(words(&game.data, c.offset - RECORD), words(&original, c.offset - RECORD));
    // No release clause unless one is asked for.
    assert_eq!((c.salary_units, c.release_units, c.end), (25_000, 0, date(2029, 8, 31)));
    assert_eq!((c.index, c.team, c.status, c.start), (NEGOTIATION_INDEX + 1, team_ref(MANAGED), 5, Some(date(2025, 8, 6))));
    assert_eq!(&words(&game.data, c.offset)[4..7], &[0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF]);
    assert_eq!(words(&game.data, c.offset + RECORD), BLANK);
    assert_eq!(game.contract_count(), SQUAD + 1);
    // Roster count keeps the flag bits of its word.
    let count = u16::from_le_bytes(game.data[ml::TABLE_START + ml::COUNT_OFFSET..][..2].try_into().unwrap());
    assert_eq!(count, 0x8000 | (SQUAD as u16 + 1));
}

fn wordsn<const N: usize>(data: &[u8], off: usize) -> [u32; N] {
    core::array::from_fn(|i| u32::from_le_bytes(data[off + 4 * i..off + 4 * i + 4].try_into().unwrap()))
}

fn agreed(source: usize, pid: u32) -> TransferRequest {
    incoming(source, pid, 12_345_678, 2_500_049, date(2029, 8, 31))
}

#[test]
fn agreed_deal_waits_for_the_game_to_move_the_player() {
    let dir = TempDir::new("agreed");
    let mut game = open(&dir);
    let original = game.data.clone();
    let wages = game.wage_bill_eur();
    // The open negotiation of the fixture costs nothing yet.
    assert_eq!(game.committed_wages_eur(), wages);
    let target = club_player(7, 2);
    game.transfer(agreed(7, target.player_id)).unwrap();

    // The fee is paid now; the player stays at his club until the game moves him.
    assert_eq!(game.finances().unwrap().transfer_eur, 50_000_000 - 12_345_700);
    assert!(game.roster(Source::Club(7)).contains(&target));
    assert!(!game.roster(Source::Club(MANAGED)).contains(&target));
    assert_eq!((game.contract_count(), game.wage_bill_eur()), (SQUAD, wages));
    // His agreed salary already comes off the salary budget left.
    assert_eq!(game.committed_wages_eur(), wages + 2_500_000);

    // Offer ids and contract indexes share one numbering: the squad uses
    // 0..SQUAD and the open negotiation SQUAD (offer) and SQUAD + 1 (contract).
    let (offer_id, index) = (NEGOTIATION_INDEX + 1, NEGOTIATION_INDEX + 2);
    let arrival = date(2025, 8, 7).pack();
    let (iid, pid) = (target.internal_id, target.player_id);
    assert_eq!(
        words(&game.data, FIRST_ROW + (SQUAD + 1) * RECORD),
        [index, team_ref(MANAGED), 4, arrival, 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF, iid, pid, 25_000, 0, date(2029, 8, 31).pack()]
    );
    let offers = FIRST_ROW + deals::OFFERS_OFFSET;
    let (nc, nj) = NEGOTIATING;
    assert_eq!(wordsn::<15>(&game.data, offers), negotiation_offer(club_player(nc, nj), nc));
    assert_eq!(
        wordsn::<15>(&game.data, offers + deals::OFFER_RECORD),
        [offer_id, team_ref(MANAGED), 4, arrival, 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF, team_ref(7), iid, pid, 123_457, 123_457, 0xFFFF, 0xFFFF, 0]
    );
    let pair: Vec<u8> = [offer_id as u16, index as u16, 0xFFFF].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(&game.data[FIRST_ROW + deals::AGREED_OFFSET..][..6], &pair[..]);
    assert_eq!(wordsn::<3>(&game.data, deals::PENDING_ARRIVALS), [iid, pid, 25_000]);
    assert_eq!(wordsn::<13>(&game.data, deals::SEASON_DEALS), [iid, pid, 0, 0, 0, 0, 0, 0, (-123_457i32) as u32, 1, 0, 0, 0xFFFF]);
    // News item after the existing one, dated the agreement day (6 August).
    let mut news = deals::BLANK_NEWS;
    (news[0], news[1], news[2], news[13]) = (0x6E, iid, pid, date(2025, 8, 6).pack());
    assert_eq!(wordsn::<14>(&game.data, deals::NEWS + deals::NEWS_ROW), news);
    // Timeline: slot 1 (slot 0 is the AI club's) gets an offer block and a
    // contract block, owner 0, round 1 that day, round 2 until 31 August.
    let slot = |n: usize| FIRST_ROW + deals::TIMELINE_OFFSET + n * deals::TIMELINE_SLOT;
    let block = |number: u32| -> Vec<u8> {
        [0, 0xFFFF, number as u16, 1, 2025, 6 << 8 | 8, 2025, 6 << 8 | 8, number as u16, 2, 2025, 6 << 8 | 8, 2025, 31 << 8 | 8]
            .iter()
            .flat_map(|v: &u16| v.to_le_bytes())
            .collect()
    };
    let len = block(0).len();
    assert_eq!(&game.data[slot(1)..slot(1) + len], &block(offer_id)[..]);
    let contract_block = slot(1) + deals::TIMELINE_BLOCK;
    assert_eq!(&game.data[contract_block..contract_block + len], &block(index)[..]);

    // A second deal takes the next free numbers, slots and timeline slot.
    let second = club_player(8, 1);
    game.transfer(agreed(8, second.player_id)).unwrap();
    assert_eq!(wordsn::<15>(&game.data, offers + 2 * deals::OFFER_RECORD)[0], index + 1);
    assert_eq!(wordsn::<3>(&game.data, deals::PENDING_ARRIVALS + deals::PENDING_ENTRY)[1], second.player_id);
    assert_eq!(game.committed_wages_eur(), wages + 2 * 2_500_000);
    assert_eq!(&game.data[slot(2)..slot(2) + len], &block(index + 1)[..]);
    // Agreeing again on the same player is refused.
    assert!(game.transfer(agreed(7, target.player_id)).is_err());

    game.undo().unwrap();
    game.undo().unwrap();
    assert_eq!(game.data, original);
}

/// The fixture deep into a career: the game's contract and offer numbers are
/// `shift` higher, also in a deal agreed in the game (`shift` + 50 and + 51).
fn late_career(shift: u32) -> Vec<u8> {
    let mut data = build_data(false);
    for row in 0..=SQUAD {
        let at = FIRST_ROW + row * RECORD;
        let word = u32_at(&data, at);
        put_words(&mut data, at, &[word + shift]);
    }
    let (nc, nj) = NEGOTIATING;
    let offer = negotiation_offer(club_player(nc, nj), nc);
    put_words(&mut data, FIRST_ROW + deals::OFFERS_OFFSET, &[offer[0] + shift]);
    let pair = u16_bytes(&[(shift + 50) as u16, (shift + 51) as u16, 0xFFFF]);
    let agreed = FIRST_ROW + deals::AGREED_OFFSET;
    data[agreed..agreed + pair.len()].copy_from_slice(&pair);
    for (block, number) in [(0, shift + 39), (1, shift + 40)] {
        let at = timeline_slot(0) + block * deals::TIMELINE_BLOCK + 4;
        data[at..at + 2].copy_from_slice(&(number as u16).to_le_bytes());
    }
    data
}

#[test]
fn contract_and_offer_numbers_past_2000_are_the_games_too() {
    for shift in [1_990, 5_000, 60_000] {
        let mut game = open_with(&TempDir::new("late-career"), late_career(shift));
        assert_eq!(game.contract_count(), SQUAD, "numbers from {shift}");
        // The lowest free numbers are free again: 0 for the offer, 1 for the contract.
        let target = club_player(7, 2);
        let op = game.transfer(agreed(7, target.player_id)).unwrap();
        assert!(op.description.contains("deal agreed"), "{}", op.description);
        assert_eq!(words(&game.data, FIRST_ROW + (SQUAD + 1) * RECORD)[0], 1);
        assert_eq!(wordsn::<15>(&game.data, FIRST_ROW + deals::OFFERS_OFFSET + deals::OFFER_RECORD)[0], 0);
        let second = FIRST_ROW + deals::AGREED_OFFSET + deals::AGREED_ENTRY;
        assert_eq!(&game.data[second..second + 6], &u16_bytes(&[0, 1, 0xFFFF])[..]);
        // A loan takes the next one.
        game.loan(loan(8, false, club_player(8, 1).player_id, 0, date(2026, 6, 30))).unwrap();
        assert_eq!(wordsn::<15>(&game.data, FIRST_ROW + deals::OFFERS_OFFSET + 2 * deals::OFFER_RECORD)[0], 2);
    }
}

#[test]
fn a_player_joining_right_away_continues_high_contract_numbers() {
    let mut data = late_career(5_000);
    data[FIRST_ROW - RECORD + 32] ^= 1;
    let mut game = open_with(&TempDir::new("late-career-fallback"), data);
    let target = club_player(7, 2);
    game.transfer(agreed(7, target.player_id)).unwrap();
    assert_eq!(game.contract_of(&target).unwrap().index, 5_000 + NEGOTIATION_INDEX + 1);
}

#[test]
fn a_contract_number_past_the_16_bit_range_is_not_a_contract() {
    let row = |index: u32| Some(row(club_player(0, 0), 10_000, 0, date(2027, 6, 30), index, team_ref(0), 5, None));
    assert!([0, 2_001, 0xFFEF, 0xFFFF].into_iter().all(|i| is_record(row(i))), "0xFFFF = not assigned");
    assert!([0xFFF0, 0xFFFE].into_iter().all(|i| !is_record(row(i))));
}

#[test]
fn player_in_a_game_negotiation_is_refused() {
    let dir = TempDir::new("negotiating");
    let mut game = open(&dir);
    let (nc, nj) = NEGOTIATING;
    let before = game.data.clone();
    assert!(game.transfer(agreed(nc, club_player(nc, nj).player_id)).is_err());
    assert_eq!(game.data, before);
}

#[test]
fn deal_agreed_outside_the_window_waits_for_it_to_open_unless_asked_not_to() {
    let dir = TempDir::new("closed-window");
    let mut game = open(&dir);
    game.game_date = Some(date(2025, 10, 10));
    // (status, arrival) of the n-th agreed contract row and offer.
    let agreed_on = |game: &MasterLeague, n: usize| {
        let row = words(&game.data, FIRST_ROW + (SQUAD + n) * RECORD);
        let offer = wordsn::<15>(&game.data, FIRST_ROW + deals::OFFERS_OFFSET + n * deals::OFFER_RECORD);
        [(row[2], row[3]), (offer[2], offer[3])]
    };
    // By default the deal waits in the negotiations: the player stays at his club.
    let target = club_player(7, 2);
    game.transfer(agreed(7, target.player_id)).unwrap();
    assert!(game.roster(Source::Club(7)).contains(&target));
    assert!(!game.roster(Source::Club(MANAGED)).contains(&target));
    assert_eq!(agreed_on(&game, 1), [(4, date(2026, 1, 1).pack()); 2]);
    // Not waiting: the next day, as inside a window.
    let now = club_player(8, 1);
    game.transfer(TransferRequest { wait_for_window: false, ..agreed(8, now.player_id) }).unwrap();
    assert_eq!(agreed_on(&game, 2), [(4, date(2025, 10, 11).pack()); 2]);
}

fn loan(club: usize, outgoing: bool, pid: u32, fee: i64, end: boardroom::contracts::Date) -> LoanRequest {
    LoanRequest {
        club,
        outgoing,
        player_id: pid,
        fee_eur: fee,
        loan_end: end,
        use_transfer_budget: true,
        wait_for_window: true,
        name: None,
    }
}

fn timeline_slot(n: usize) -> usize {
    FIRST_ROW + deals::TIMELINE_OFFSET + n * deals::TIMELINE_SLOT
}

fn u16_bytes(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn loan_in_is_an_agreed_offer_without_contract_or_pending_arrival() {
    let dir = TempDir::new("loan-in");
    let mut game = open(&dir);
    let original = game.data.clone();
    let target = club_player(7, 2);
    let (iid, pid) = (target.internal_id, target.player_id);
    let end = date(2025, 12, 31);
    game.loan(loan(7, false, pid, 1_000_000, end)).unwrap();

    assert_eq!(game.finances().unwrap().transfer_eur, 49_000_000);
    assert!(game.roster(Source::Club(7)).contains(&target), "the game moves him on the next day");
    assert_eq!(game.contracts.as_ref().unwrap().find(&game.data, &target).len(), 0, "no contract row");
    let offer_id = NEGOTIATION_INDEX + 1;
    let offers = FIRST_ROW + deals::OFFERS_OFFSET;
    assert_eq!(
        wordsn::<15>(&game.data, offers + deals::OFFER_RECORD),
        [offer_id, team_ref(MANAGED), 4, date(2025, 8, 7).pack(), 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF, team_ref(7), iid, pid, 10_000, 10_000, end.pack(), 0xFFFF, 0]
    );
    assert_eq!(&game.data[FIRST_ROW + deals::AGREED_OFFSET..][..6], &u16_bytes(&[offer_id as u16, 0xFFFF, 0xFFFF])[..]);
    assert_eq!(wordsn::<3>(&game.data, deals::PENDING_ARRIVALS), [0xFFFF, 0, 0], "no pending arrival");
    assert_eq!(wordsn::<13>(&game.data, deals::SEASON_DEALS), [iid, pid, 0, 0, 0, 0, 0, 0, (-10_000i32) as u32, 2, 0, 0, 0xFFFF]);
    let mut news = deals::BLANK_NEWS;
    (news[0], news[1], news[2], news[13]) = (0x6E, iid, pid, date(2025, 8, 6).pack());
    assert_eq!(wordsn::<14>(&game.data, deals::NEWS + deals::NEWS_ROW), news);
    let (today, window) = (6 << 8 | 8, 31 << 8 | 8);
    let block = u16_bytes(&[0, 0xFFFF, offer_id as u16, 1, 2025, today, 2025, today, offer_id as u16, 2, 2025, today, 2025, window]);
    assert_eq!(&game.data[timeline_slot(1)..][..block.len()], &block[..]);
    assert_eq!(&game.data[timeline_slot(1) + deals::TIMELINE_BLOCK..][..4], &original[timeline_slot(1) + deals::TIMELINE_BLOCK..][..4], "contract block stays free");

    assert!(game.loan(loan(7, false, pid, 0, end)).is_err(), "agreed twice");
    game.undo().unwrap();
    assert_eq!(game.data, original);
}

#[test]
fn a_full_deal_list_is_reported_as_full() {
    let mut data = build_data(false);
    for k in 0..100 {
        put_words(&mut data, deals::SEASON_DEALS + k * deals::DEAL_ENTRY, &[k as u32, 200_000 + k as u32, 0, 0, 0, 0, 0, 0, 100, 1, 0, 0, 0xFFFF]);
    }
    let mut game = open_with(&TempDir::new("loan-full"), data);
    let original = game.data.clone();
    let err = game.loan(loan(7, false, club_player(7, 2).player_id, 0, date(2025, 12, 31))).unwrap_err().to_string();
    assert!(err.contains("season deals list is full"), "{err}");
    assert_eq!(game.data, original);
}

#[test]
fn an_unknown_deal_row_is_named_with_its_bytes() {
    let mut data = build_data(false);
    put_words(&mut data, deals::SEASON_DEALS + deals::DEAL_ENTRY, &[1, 2, 3]);
    let mut game = open_with(&TempDir::new("loan-unknown-row"), data);
    let original = game.data.clone();
    let err = game.loan(loan(7, false, club_player(7, 2).player_id, 0, date(2025, 12, 31))).unwrap_err().to_string();
    assert!(err.contains("(season deals, row 1: 01000000 02000000 03000000"), "{err}");
    assert_eq!(game.data, original);
}

#[test]
fn only_a_signing_needs_the_pending_arrivals_list() {
    let mut data = build_data(false);
    put_words(&mut data, deals::PENDING_ARRIVALS, &[5, 0, 7]);
    let mut game = open_with(&TempDir::new("pending-unknown"), data);
    let original = game.data.clone();
    let err = game.transfer(incoming(7, club_player(7, 4).player_id, 0, 250_000, date(2027, 6, 30))).unwrap_err().to_string();
    assert!(err.contains("(pending arrivals, row 0: 05000000 00000000 07000000)"), "{err}");
    assert_eq!(game.data, original);
    game.loan(loan(7, false, club_player(7, 2).player_id, 0, date(2025, 12, 31))).unwrap();
    assert_eq!(wordsn::<3>(&game.data, deals::PENDING_ARRIVALS), [5, 0, 7], "a loan leaves the list alone");
}

#[test]
fn loan_out_credits_the_fee_keeps_the_contract_and_blocks_a_sale() {
    let dir = TempDir::new("loan-out");
    let mut game = open(&dir);
    let player = club_player(MANAGED, 3);
    let (iid, pid) = (player.internal_id, player.player_id);
    let end = date(2026, 6, 30);
    game.loan(loan(7, true, pid, 500_000, end)).unwrap();

    assert_eq!(game.finances().unwrap().transfer_eur, 50_500_000);
    assert!(game.contract_of(&player).is_some(), "his contract stays");
    assert!(game.roster(Source::Club(MANAGED)).contains(&player));
    let offer_id = NEGOTIATION_INDEX + 1;
    let offers = FIRST_ROW + deals::OFFERS_OFFSET;
    assert_eq!(
        wordsn::<15>(&game.data, offers + deals::OFFER_RECORD),
        [offer_id, team_ref(7), 4, date(2025, 8, 7).pack(), 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF, team_ref(MANAGED), iid, pid, 5_000, 5_000, end.pack(), 0xFFFF, 0]
    );
    assert_eq!(wordsn::<13>(&game.data, deals::SEASON_DEALS), [iid, pid, 0, 0, 0, 0, 0, 0, 5_000, 2, 0, 0, 0xFFFF]);
    assert_eq!(wordsn::<14>(&game.data, deals::NEWS + deals::NEWS_ROW)[0], 0x6F);
    let block = u16_bytes(&[0, 0xFFFF, offer_id as u16, 1, 2025, 6 << 8 | 8, 2025, 31 << 8 | 8]);
    assert_eq!(&game.data[timeline_slot(1)..][..block.len()], &block[..]);

    let before = game.data.clone();
    assert!(game.transfer(TransferRequest::new(Source::Club(MANAGED), 8, pid)).is_err(), "sale after an agreed loan");
    assert!(game.release(player, 0, false, None).is_err(), "release after an agreed loan");
    assert!(game.loan(loan(8, true, pid, 0, end)).is_err(), "loaned twice");
    assert_eq!(game.data, before);
}

#[test]
fn loan_checks_end_date_clubs_and_contract() {
    let dir = TempDir::new("loan-bad");
    let mut game = open(&dir);
    let before = game.data.clone();
    let pid = club_player(7, 2).player_id;
    assert!(game.loan(loan(7, false, pid, 0, date(2025, 8, 7))).is_err(), "ends on arrival day");
    assert!(game.loan(loan(MANAGED, false, pid, 0, date(2025, 12, 31))).is_err(), "own club");
    assert!(game.loan(loan(8, false, pid, 0, date(2025, 12, 31))).is_err(), "not at that club");
    assert!(game.loan(loan(7, false, pid, 60_000_000, date(2025, 12, 31))).is_err(), "budget");
    let (nc, nj) = NEGOTIATING;
    assert!(game.loan(loan(nc, false, club_player(nc, nj).player_id, 0, date(2025, 12, 31))).is_err(), "in a negotiation");
    assert_eq!(game.data, before);
    assert!(game.operations().is_empty());
}

#[test]
fn next_day_rolls_over_months_and_years() {
    assert_eq!(date(2025, 8, 31).next_day(), date(2025, 9, 1));
    assert_eq!(date(2025, 12, 31).next_day(), date(2026, 1, 1));
    assert_eq!(date(2028, 2, 28).next_day(), date(2028, 2, 29));
}

#[test]
fn arrival_waits_for_the_next_transfer_window() {
    let cases = [
        (date(2025, 8, 6), date(2025, 8, 7)),
        (date(2025, 6, 30), date(2025, 7, 1)),
        (date(2025, 8, 31), date(2026, 1, 1)),
        (date(2025, 12, 31), date(2026, 1, 1)),
        (date(2026, 1, 30), date(2026, 1, 31)),
        (date(2026, 1, 31), date(2026, 7, 1)),
        (date(2026, 3, 15), date(2026, 7, 1)),
    ];
    for (today, arrival) in cases {
        assert_eq!(deals::arrival_date(today, true), arrival, "agreed {today}");
        assert_eq!(deals::arrival_date(today, false), today.next_day(), "agreed {today}, not waiting");
    }
}

#[test]
fn transfer_budget_below_zero_is_read_signed() {
    // The game took the budget to -€4,400 (compensation paid in the game).
    let mut data = build_data(false);
    put_words(&mut data, ml::FL26_FINANCE, &[(-44i32) as u32]);
    let mut game = open_with(&TempDir::new("negative-budget"), data);
    assert!(game.finance_error.is_none());
    assert_eq!(game.finances().unwrap().transfer_eur, -4_400);
    let before = game.data.clone();
    let pid = club_player(7, 3).player_id;
    let err = game.transfer(incoming(7, pid, 1_000_000, 1_000_000, date(2029, 8, 31))).unwrap_err();
    assert!(err.to_string().contains("€1,000,000 short"), "{err}");
    assert_eq!(game.data, before);
    // A sale's fee is added to it.
    let seller = club_player(MANAGED, 2).player_id;
    game.transfer(TransferRequest { fee_eur: 2_000_000, ..TransferRequest::new(Source::Club(MANAGED), 8, seller) }).unwrap();
    assert_eq!(game.finances().unwrap().transfer_eur, 1_995_600);
    assert!(game.set_finances(-1, game.finances().unwrap().salary_eur).is_err(), "no negative budget typed in");
}

#[test]
fn club_record_budget_copy_follows_only_when_it_matches() {
    let copy = ml::TABLE_START + MANAGED * ml::RECORD_SIZE + 0x644;
    // The game keeps the budget in your club's record too (after a deal accepted in the game).
    let mut data = build_data(false);
    put_words(&mut data, copy, &[500_000]);
    let mut game = open_with(&TempDir::new("budget-copy"), data);
    let salary = game.finances().unwrap().salary_eur;
    game.set_finances(40_000_000, salary).unwrap();
    assert_eq!((u32_at(&game.data, ml::FL26_FINANCE), u32_at(&game.data, copy)), (400_000, 400_000));
    game.undo().unwrap();
    assert_eq!(u32_at(&game.data, copy), 500_000, "undo restores the copy");
    // A record value that isn't the budget is left alone.
    let mut data = build_data(false);
    put_words(&mut data, copy, &[13_428_000]);
    let mut game = open_with(&TempDir::new("budget-no-copy"), data);
    game.set_finances(40_000_000, salary).unwrap();
    assert_eq!((u32_at(&game.data, ml::FL26_FINANCE), u32_at(&game.data, copy)), (400_000, 13_428_000));
}

/// A news list with all 200 rows used by game events dated `dates(row)`.
fn full_news(dates: impl Fn(usize) -> boardroom::contracts::Date) -> Vec<u8> {
    let mut data = build_data(false);
    for k in 0..200 {
        let mut item = deals::BLANK_NEWS;
        (item[0], item[13]) = (0x1B, dates(k).pack());
        put_words(&mut data, deals::NEWS + k * deals::NEWS_ROW, &item);
    }
    data
}

#[test]
fn full_news_list_reuses_the_oldest_old_game_event() {
    // Today is 6 Aug 2025; row 9 (1 Mar) is the oldest, row 4 (1 Jun) is old enough too.
    let data = full_news(|k| match k {
        9 => date(2025, 3, 1),
        4 => date(2025, 6, 1),
        _ => date(2025, 7, 20),
    });
    let mut game = open_with(&TempDir::new("news-full"), data);
    let target = club_player(7, 2);
    game.loan(loan(7, false, target.player_id, 0, date(2025, 12, 31))).unwrap();
    let row = wordsn::<14>(&game.data, deals::NEWS + 9 * deals::NEWS_ROW);
    assert_eq!((row[0], row[1], row[2], row[13]), (0x6E, target.internal_id, target.player_id, date(2025, 8, 6).pack()));
    assert_eq!(wordsn::<14>(&game.data, deals::NEWS + 4 * deals::NEWS_ROW)[0], 0x1B);
}

#[test]
fn full_news_list_of_recent_events_refuses_the_deal() {
    let mut game = open_with(&TempDir::new("news-recent"), full_news(|_| date(2025, 7, 1)));
    let before = game.data.clone();
    let err = game.loan(loan(7, false, club_player(7, 2).player_id, 0, date(2025, 12, 31))).unwrap_err();
    assert!(err.to_string().contains("news list is full"), "{err}");
    assert_eq!(game.data, before);
}

#[test]
fn insufficient_budget_leaves_save_untouched() {
    let dir = TempDir::new("insufficient");
    let mut game = open(&dir);
    let before = game.data.clone();
    let pid = club_player(7, 3).player_id;
    assert!(game.transfer(incoming(7, pid, 60_000_000, 1_000_000, date(2029, 8, 31))).is_err());
    assert_eq!(game.data, before);
    assert!(game.operations().is_empty());
}

#[test]
fn contract_must_end_after_game_date() {
    let dir = TempDir::new("end");
    let mut game = open(&dir);
    let pid = club_player(7, 3).player_id;
    assert!(game.transfer(incoming(7, pid, 0, 1_000_000, date(2025, 8, 1))).is_err());
}

#[test]
fn sale_removes_contract_compacts_table_and_credits_fee() {
    let dir = TempDir::new("outgoing");
    let mut game = open(&dir);
    let seller = club_player(MANAGED, 2);
    let next = words(&game.data, FIRST_ROW + 3 * RECORD);
    game.transfer(TransferRequest { fee_eur: 3_000_000, ..TransferRequest::new(Source::Club(MANAGED), 7, seller.player_id) })
        .unwrap();
    assert!(game.contract_of(&seller).is_none());
    assert_eq!(words(&game.data, FIRST_ROW + 2 * RECORD), next);
    assert_eq!(words(&game.data, FIRST_ROW + SQUAD * RECORD), BLANK);
    assert_eq!(game.contract_count(), SQUAD - 1);
    assert_eq!(game.finances().unwrap().transfer_eur, 53_000_000);
    assert_eq!(salary_budget(&game), 20_000_000);
    assert!(game.roster(Source::Club(7)).contains(&seller));
}

#[test]
fn renewal_changes_only_salary_and_end_of_the_row() {
    let dir = TempDir::new("renew");
    let mut game = open(&dir);
    let player = club_player(MANAGED, 4);
    let off = FIRST_ROW + 4 * RECORD;
    let (before, row_before, records_before) = (game.data.clone(), words(&game.data, off), game.records.clone());
    let wages = game.wage_bill_eur();
    game.renew_contract(player, 2_500_049, date(2030, 6, 30), None, Some("Renewed")).unwrap();
    let row = words(&game.data, off);
    assert_eq!(row[9], 25_000, "salary rounded to €100 units");
    assert_eq!(row[11], date(2030, 6, 30).pack());
    for w in (0..12).filter(|w| ![9, 11].contains(w)) {
        assert_eq!(row[w], row_before[w], "word {w} must be kept");
    }
    let changed: Vec<usize> = (0..before.len()).filter(|&i| before[i] != game.data[i]).collect();
    assert!(changed.iter().all(|&i| (off + 36..off + 48).contains(&i)), "only the row's salary/end bytes change");
    // His record mirrors the contract's salary and end date.
    let r = rec(&game, player);
    assert_eq!((u32_at(r, pdb::R_SALARY), u32_at(r, pdb::R_CONTRACT_END)), (25_000, date(2030, 6, 30).pack()));
    let changed: Vec<usize> = (0..records_before.len()).filter(|&i| records_before[i] != game.records[i]).collect();
    let at = record_at(player);
    assert!(changed.iter().all(|&i| (at + pdb::R_SALARY..at + pdb::R_SALARY + 4).contains(&i)
        || (at + pdb::R_CONTRACT_END..at + pdb::R_CONTRACT_END + 4).contains(&i)));
    assert_eq!(game.wage_bill_eur(), wages - row_before[9] as i64 * 100 + 2_500_000);
    assert_eq!(game.contract_of(&player).unwrap().end, date(2030, 6, 30));
    game.undo().unwrap();
    assert_eq!(game.data, before);
    assert_eq!(game.records, records_before);
}

fn rec(game: &MasterLeague, p: ml::Player) -> &[u8] {
    &game.records[record_at(p)..record_at(p) + pdb::RECORD]
}

/// Shirt numbers of the club's squad, in squad order.
fn squad_numbers(game: &MasterLeague, club: usize) -> Vec<u16> {
    let base = ml::TABLE_START + club * ml::RECORD_SIZE + ml::NUMBERS_OFFSET;
    let n = game.roster(Source::Club(club)).len();
    (0..n).map(|j| u16::from_le_bytes(game.data[base + 2 * j..][..2].try_into().unwrap())).collect()
}

fn number_after_squad(game: &MasterLeague, club: usize) -> u16 {
    let base = ml::TABLE_START + club * ml::RECORD_SIZE + ml::NUMBERS_OFFSET;
    let n = game.roster(Source::Club(club)).len();
    u16::from_le_bytes(game.data[base + 2 * n..][..2].try_into().unwrap())
}

/// Player ids in the "My Team" list, up to the first free row.
fn my_team(game: &MasterLeague) -> Vec<u32> {
    (0..64)
        .map(|k| wordsn::<4>(&game.data, ml::MY_TEAM + k * ml::MY_TEAM_ROW))
        .take_while(|r| r[3] != 0xC7)
        .map(|r| r[1])
        .collect()
}

#[test]
fn sale_updates_record_shirt_numbers_and_my_team_like_the_game() {
    let dir = TempDir::new("sale-record");
    let mut game = open(&dir);
    let seller = club_player(MANAGED, 2);
    game.transfer(TransferRequest::new(Source::Club(MANAGED), 7, seller.player_id)).unwrap();
    let r = rec(&game, seller);
    assert_eq!(u32_at(r, pdb::R_FROM_CLUB), team_ref(MANAGED));
    assert_eq!(u32_at(r, pdb::R_SEASON_CLUB), team_ref(MANAGED), "kept until the season ends");
    assert_eq!(u32_at(r, pdb::R_JOINED), date(2025, 8, 6).pack());
    assert_eq!((r[pdb::R_FLAGS], r[pdb::R_STATE]), (0x0D, 4));
    assert_eq!(wordsn::<4>(r, pdb::R_COMPETITIONS), [0xFFFF; 4], "not registered for the old club's competitions");
    let (salary, end) = managed_terms(2);
    assert_eq!((u32_at(r, pdb::R_SALARY), u32_at(r, pdb::R_CONTRACT_END)), (salary, end.pack()));
    // Numbers stay with their players; his is free at club 7, so he keeps it.
    let kept: Vec<u16> = (0..SQUAD).filter(|&j| j != 2).map(|j| shirt(MANAGED, j)).collect();
    assert_eq!(squad_numbers(&game, MANAGED), kept);
    assert_eq!(number_after_squad(&game, MANAGED), 0);
    assert_eq!(squad_numbers(&game, 7).last(), Some(&shirt(MANAGED, 2)));
    // "My Team" loses his row; the rows after it move up.
    let listed: Vec<u32> = (0..SQUAD).rev().filter(|&j| j != 2).map(|j| club_player(MANAGED, j).player_id).collect();
    assert_eq!(my_team(&game), listed);
    assert_eq!(wordsn::<4>(&game.data, ml::MY_TEAM + (SQUAD - 1) * ml::MY_TEAM_ROW), [0xFFFF, 0, 0, 0xC7]);
}

#[test]
fn ai_move_takes_the_lowest_free_number_when_his_is_taken() {
    let dir = TempDir::new("ai");
    let mut game = open(&dir);
    let (before, my_list) = (game.finances().unwrap(), my_team(&game));
    let p = club_player(5, 0);
    game.transfer(TransferRequest { fee_eur: 9_000_000, ..TransferRequest::new(Source::Club(5), 7, p.player_id) }).unwrap();
    assert_eq!(game.finances().unwrap(), before);
    assert_eq!(my_team(&game), my_list);
    // Club 7 already uses his 21, and 1 is the lowest it doesn't use.
    assert_eq!(squad_numbers(&game, 7).last(), Some(&1));
    let r = rec(&game, p);
    assert_eq!((u32_at(r, pdb::R_FROM_CLUB), r[pdb::R_STATE]), (team_ref(5), 4));
}

/// Coach record: squad order (40 places) and captain/set-piece takers (10).
const PLAN_ORDER: usize = 0x220;
const PLAN_TAKERS: usize = 0x248;

/// Gives `club` its own manager (coach record `100 + club`) with this squad order and takers.
fn with_plan(data: &mut [u8], club: usize, order: &[u8], takers: [u8; 10]) {
    let coach = 100 + club;
    let handle = [coach as u32, 0x2000 + coach as u32];
    put_words(data, ml::TABLE_START + club * ml::RECORD_SIZE + ml::TEAM_COACH, &handle);
    let record = ml::Layout::PLAIN.coaches() + coach * ml::COACH_RECORD;
    put_words(data, record, &handle);
    let mut places = order.to_vec();
    places.resize(ml::MAX_ROSTER, 0xFF);
    data[record + PLAN_ORDER..][..ml::MAX_ROSTER].copy_from_slice(&places);
    data[record + PLAN_TAKERS..][..10].copy_from_slice(&takers);
}

/// The listed part of `club`'s squad order, then its takers.
fn plan(game: &MasterLeague, club: usize) -> (Vec<u8>, Vec<u8>) {
    let record = ml::Layout::PLAIN.coaches() + (100 + club) * ml::COACH_RECORD;
    let places = &game.data[record + PLAN_ORDER..][..ml::MAX_ROSTER];
    let listed = places.iter().take_while(|&&x| x != 0xFF).copied().collect();
    (listed, game.data[record + PLAN_TAKERS..][..10].to_vec())
}

#[test]
fn a_leaving_starter_is_replaced_from_the_bench_and_the_buyer_lists_the_new_player() {
    let mut data = build_data(false);
    let seller = [3, 0, 1, 4, 2, 5, 6, 7, 8, 9, 10, 15, 11, 12, 13, 14, 16, 17, 18, 19];
    with_plan(&mut data, 5, &seller, [4, 4, 10, 0xFF, 2, 5, 6, 7, 8, 9]);
    let buyer: Vec<u8> = (0..SQUAD as u8).collect();
    with_plan(&mut data, 7, &buyer, [0; 10]);
    let mut game = open_with(&TempDir::new("plan-move"), data);
    let before = (plan(&game, 5), plan(&game, 7));
    game.transfer(TransferRequest::new(Source::Club(5), 7, club_player(5, 4).player_id)).unwrap();
    // His place in the XI goes to the first substitute (squad index 15, now 14);
    // everyone after him in the squad moves up one index.
    let order = vec![3, 0, 1, 14, 2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 16, 17, 18];
    assert_eq!(plan(&game, 5), (order, vec![14, 14, 9, 0xFF, 2, 4, 5, 6, 7, 8]));
    assert_eq!(plan(&game, 7).0, (0..=SQUAD as u8).collect::<Vec<_>>(), "the new player is listed last");
    game.undo().unwrap();
    assert_eq!((plan(&game, 5), plan(&game, 7)), before);
}

/// The order as a new career has it: the squad first, then the squad indices nobody has.
fn new_career_plan(squad: &[u8]) -> Vec<u8> {
    squad.iter().copied().chain(squad.len() as u8..ml::MAX_ROSTER as u8).collect()
}

#[test]
fn selling_a_reserve_in_a_new_career_keeps_the_starting_eleven() {
    let mut data = build_data(false);
    // Reserve 0 is sold: everyone else's squad index changes.
    let squad = [19, 4, 5, 13, 18, 9, 16, 1, 11, 7, 8, 10, 6, 0, 14, 17, 12, 15, 2, 3];
    with_plan(&mut data, MANAGED, &new_career_plan(&squad), [19, 0xFF, 13, 25, 4, 4, 4, 4, 4, 4]);
    with_plan(&mut data, 7, &new_career_plan(&(0..SQUAD as u8).rev().collect::<Vec<_>>()), [0; 10]);
    let mut game = open_with(&TempDir::new("plan-new-career"), data);
    let listed = |game: &MasterLeague, club: usize| -> Vec<u32> {
        let players = game.roster(Source::Club(club));
        plan(game, club).0.iter().map_while(|&x| players.get(x as usize)).map(|p| p.player_id).collect()
    };
    let (mine, theirs) = (listed(&game, MANAGED), listed(&game, 7));
    let sold = club_player(MANAGED, 0).player_id;
    game.transfer(TransferRequest::new(Source::Club(MANAGED), 7, sold)).unwrap();
    assert_eq!(listed(&game, MANAGED), mine.iter().copied().filter(|&p| p != sold).collect::<Vec<_>>());
    assert_eq!(listed(&game, 7), theirs.into_iter().chain([sold]).collect::<Vec<_>>(), "listed last at his new club");
    // The takers follow their players; one the game left past the squad stays past it.
    assert_eq!(plan(&game, MANAGED).1, [18, 0xFF, 12, 24, 3, 3, 3, 3, 3, 3]);
}

#[test]
fn squad_lists_the_game_writes_are_not_reported_as_broken() {
    let mut data = build_data(false);
    let squad: Vec<u8> = (0..SQUAD as u8).rev().collect();
    with_plan(&mut data, 5, &new_career_plan(&squad), [0; 10]);
    // After a change of the squad: free places, then leftovers of the longer list.
    let mut trimmed = squad.clone();
    trimmed.extend([0xFF; 14]);
    trimmed.extend([25, 24, 23, 22, 21, 20]);
    with_plan(&mut data, 7, &trimmed, [0; 10]);
    // A squad player listed after the free places is not on the list the game shows.
    let mut hidden: Vec<u8> = (0..SQUAD as u8 - 1).collect();
    hidden.extend([0xFF, SQUAD as u8 - 1]);
    with_plan(&mut data, 8, &hidden, [0; 10]);
    let mut game = open_with(&TempDir::new("plan-healthy"), data);
    assert_eq!(game.squad_order_issues(), [8]);
    game.repair_squad_orders().unwrap();
    assert!(game.squad_order_issues().is_empty());
}

#[test]
fn a_leaving_goalkeeper_is_replaced_by_the_bench_goalkeeper() {
    let mut data = build_data(false);
    let order: Vec<u8> = (0..SQUAD as u8).collect();
    with_plan(&mut data, 5, &order, [0xFF; 10]);
    let mut game = open_with(&TempDir::new("plan-keeper"), data);
    game.goalkeepers = [club_player(5, 0).player_id, club_player(5, 12).player_id].into();
    game.transfer(TransferRequest::new(Source::Club(5), 7, club_player(5, 0).player_id)).unwrap();
    // Substitute 11 is an outfield player; 12 (now 11) goes in goal.
    let expected: Vec<u8> = [11].into_iter().chain(0..10).chain([10]).chain(12..19).collect();
    assert_eq!(plan(&game, 5).0, expected);
}

#[test]
fn a_short_squad_order_lists_every_player_after_a_signing() {
    let mut data = build_data(false);
    let listed: Vec<u8> = (0..15).collect();
    with_plan(&mut data, 7, &listed, [0; 10]);
    let mut game = open_with(&TempDir::new("plan-short"), data);
    game.transfer(TransferRequest::new(Source::Club(5), 7, club_player(5, 1).player_id)).unwrap();
    assert_eq!(plan(&game, 7).0, (0..=SQUAD as u8).collect::<Vec<_>>());
}

#[test]
fn a_squad_order_in_an_unknown_form_is_left_alone() {
    let mut data = build_data(false);
    let mut order: Vec<u8> = (0..SQUAD as u8).collect();
    order[5] = 4;
    with_plan(&mut data, 5, &order, [4; 10]);
    let mut game = open_with(&TempDir::new("plan-unknown"), data);
    let before = plan(&game, 5);
    game.transfer(TransferRequest::new(Source::Club(5), 7, club_player(5, 4).player_id)).unwrap();
    assert_eq!(plan(&game, 5), before);
}

#[test]
fn broken_squad_lists_are_found_and_repaired() {
    let mut data = build_data(false);
    let short: Vec<u8> = (0..15).collect();
    with_plan(&mut data, 5, &short, [0xFF; 10]);
    // Index 20 is past the squad, 3 is listed twice and 4 not at all.
    let mut loose: Vec<u8> = (0..SQUAD as u8).collect();
    (loose[2], loose[4]) = (20, 3);
    with_plan(&mut data, 7, &loose, [20, 1, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    let fine: Vec<u8> = (0..SQUAD as u8).rev().collect();
    with_plan(&mut data, 8, &fine, [0xFF; 10]);
    let mut game = open_with(&TempDir::new("plan-repair"), data);
    let before = (plan(&game, 5), plan(&game, 7), plan(&game, 8));
    assert_eq!(game.squad_order_issues(), [5, 7]);
    game.repair_squad_orders().unwrap();
    assert!(game.squad_order_issues().is_empty());
    assert_eq!(plan(&game, 5).0, (0..SQUAD as u8).collect::<Vec<_>>());
    // The gaps in the XI get the unlisted players; a taker past the squad moves to the first outfield starter.
    let whole: Vec<u8> = (0..SQUAD as u8).collect();
    assert_eq!(plan(&game, 7), (whole, vec![1, 1, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]));
    assert_eq!(plan(&game, 8), before.2, "a full list is left alone");
    assert!(game.repair_squad_orders().is_err(), "nothing left to repair");
    game.undo().unwrap();
    assert_eq!((plan(&game, 5), plan(&game, 7), plan(&game, 8)), before);
}

/// Records with four more players outside every squad: a free agent, one the
/// game released (old club kept, no contract), a youth player of the managed
/// club, and a player of a club outside the game (no club, contract running).
fn with_unlisted_players() -> (Vec<u8>, [ml::Player; 4]) {
    let mut records = player_records();
    let unlisted = [950_000u32, 950_001, 950_002, 950_003].map(|pid| ml::Player { internal_id: pid - 890_000, player_id: pid });
    let (no_club, running) = (pdb::NO_CLUB, date(2026, 6, 30).pack());
    let terms = [(no_club, pdb::NO_CONTRACT), (team_ref(3), pdb::NO_CONTRACT), (no_club, running), (no_club, running)];
    for (p, (club, end)) in unlisted.iter().zip(terms) {
        let o = record_at(*p);
        put_words(&mut records, o + pdb::R_INTERNAL, &[p.internal_id, p.player_id]);
        put_words(&mut records, o + pdb::R_FROM_CLUB, &[no_club, club, end, 0, pdb::NO_LOAN]);
    }
    let mut data = build_data_with_records(false, &records);
    // The managed club's registration table: its squad, then its youth player.
    let table = ml::Layout::PLAIN.upper(ml::REGISTRATION);
    let registered = (0..SQUAD).map(|j| club_player(MANAGED, j).player_id).chain([unlisted[2].player_id]);
    for (k, pid) in registered.enumerate() {
        put_words(&mut data, table + k * ml::REGISTRATION_ROW + ml::REGISTRATION_PLAYER, &[pid]);
    }
    (data, unlisted)
}

#[test]
fn free_agents_outside_every_squad_can_be_signed_but_youth_players_are_left_out() {
    let (data, [free, released, youth, _]) = with_unlisted_players();
    let mut game = open_with(&TempDir::new("free-agents"), data);
    let others = game.roster(Source::Others);
    assert!(others.contains(&free) && others.contains(&released));
    assert!(!others.contains(&youth));
    let national = ml::Player { internal_id: 500_000, player_id: 900_000 };
    assert!(others.contains(&national), "national-team players without a club stay listed");
    let op = game.transfer(TransferRequest { source: Source::Others, ..agreed(0, free.player_id) }).unwrap();
    assert!(op.description.contains("deal agreed"), "{}", op.description);
}

#[test]
fn a_free_agent_who_joins_another_club_gets_a_contract_there() {
    let (mut data, [free, .., outside]) = with_unlisted_players();
    // Club 5 plays by the calendar year: most of its contracts end on 31 January.
    let mut records = pdb::PlayerDb::locate(&data).unwrap().records;
    for j in 0..SQUAD - 1 {
        put_words(&mut records, record_at(club_player(5, j)) + pdb::R_CONTRACT_END, &[date(2027, 1, 31).pack()]);
    }
    put_words(&mut records, record_at(free) + pdb::R_SALARY, &[4_321]);
    data = pdb::PlayerDb::locate(&data).unwrap().splice(&data, &records).unwrap();
    let mut game = open_with(&TempDir::new("free-agent-elsewhere"), data);
    let terms = |game: &MasterLeague, p| {
        let r = rec(game, p);
        (u32_at(r, pdb::R_SALARY), boardroom::contracts::Date::unpack(u32_at(r, pdb::R_CONTRACT_END)), u32_at(r, pdb::R_JOINED))
    };
    // Three seasons, the middle of the one to five the game gives. On 6 August 2025 the end of
    // January 2026 is too close to count as the first.
    for (club, end) in [(5, date(2029, 1, 31)), (7, date(2028, 6, 30))] {
        let op = game.transfer(TransferRequest::new(Source::Others, club, free.player_id)).unwrap();
        assert!(op.description.contains(&format!("contract until {end}")), "{}", op.description);
        assert_eq!(terms(&game, free), (4_321, Some(end), date(2025, 8, 6).pack()));
        game.undo().unwrap();
    }
    // A player of a club outside the game has a contract already.
    game.transfer(TransferRequest::new(Source::Others, 7, outside.player_id)).unwrap();
    assert_eq!(terms(&game, outside).1, Some(date(2026, 6, 30)));
}

#[test]
fn without_the_registration_table_only_national_team_players_are_listed() {
    let (mut data, [free, released, ..]) = with_unlisted_players();
    let table = ml::Layout::PLAIN.upper(ml::REGISTRATION);
    data[table..table + ml::REGISTRATION_ROWS * ml::REGISTRATION_ROW].fill(0);
    let game = open_with(&TempDir::new("free-agents-no-table"), data);
    let others = game.roster(Source::Others);
    assert!(!others.contains(&free) && !others.contains(&released));
    assert_eq!(others.len(), 2 * NATIONAL);
}

#[test]
fn players_of_clubs_outside_the_game_are_told_from_free_agents() {
    let (data, [free, released, youth, outside]) = with_unlisted_players();
    let mut game = open_with(&TempDir::new("outside-clubs"), data);
    let until = |game: &MasterLeague, p: ml::Player| {
        game.others().into_iter().find(|(q, _)| *q == p).unwrap_or_else(|| panic!("{p:?} isn't listed")).1
    };
    let players: Vec<ml::Player> = game.others().into_iter().map(|(p, _)| p).collect();
    assert_eq!(players, game.roster(Source::Others), "the same players, in the same order");
    assert!(!players.contains(&youth));
    assert_eq!((until(&game, free), until(&game, released)), (None, None));
    assert_eq!(until(&game, outside), Some(date(2026, 6, 30)));
    // The last day still counts; a contract that has ended leaves a free agent.
    game.game_date = Some(date(2026, 6, 30));
    assert_eq!(until(&game, outside), Some(date(2026, 6, 30)));
    game.game_date = Some(date(2026, 7, 1));
    assert_eq!(until(&game, outside), None);
    // A national team's player without a club: his roster id has high bits his record lacks.
    let national = ml::Player { internal_id: 500_000, player_id: 900_000 };
    assert_eq!(until(&game, national), None);
    let at = record_at(national) + pdb::R_CONTRACT_END;
    game.records[at..at + 4].copy_from_slice(&date(2028, 1, 31).pack().to_le_bytes());
    assert_eq!(until(&game, national), Some(date(2028, 1, 31)));
    // Neither a date nor empty: nothing says he has a club.
    game.records[at..at + 4].copy_from_slice(&900_000u32.to_le_bytes());
    assert_eq!(until(&game, national), None);
}

#[test]
fn recorded_salary_needs_a_sound_contract_end() {
    let dir = TempDir::new("recorded-salary");
    let mut game = open(&dir);
    let (player, free) = (club_player(7, 2), ml::Player { internal_id: 500_000, player_id: 900_000 });
    assert_eq!((game.recorded_salary_eur(&player), game.recorded_salary_eur(&free)), (Some(500_000), Some(200_000)));
    let at = record_at(player);
    // As seen in a save another tool wrote: the player id where the contract end belongs.
    game.records[at + pdb::R_CONTRACT_END..at + pdb::R_CONTRACT_END + 4].copy_from_slice(&127_516u32.to_le_bytes());
    assert_eq!(game.recorded_salary_eur(&player), None);
    let other = club_player(7, 3);
    game.records[record_at(other) + pdb::R_SALARY..record_at(other) + pdb::R_SALARY + 4].fill(0);
    assert_eq!(game.recorded_salary_eur(&other), None);
    assert_eq!(game.recorded_salary_eur(&ml::Player { internal_id: 1, player_id: 1 }), None, "not his record");
}

#[test]
fn contracts_run_at_most_five_seasons_after_this_one() {
    let dir = TempDir::new("contract-cap");
    let mut game = open(&dir);
    // 6 August 2025: the season ends in 2026, so 2031 is the latest end.
    assert_eq!(game.longest_contract_end(), date(2031, 8, 31));
    let player = club_player(MANAGED, 0);
    assert!(game.renew_contract(player, 1_000_000, date(2032, 6, 30), None, None).is_err());
    game.renew_contract(player, 1_000_000, date(2031, 8, 31), None, None).unwrap();
    let too_long = incoming(5, club_player(5, 7).player_id, 0, 1_000_000, date(2031, 9, 1));
    assert!(game.transfer(too_long).is_err());
}

#[test]
fn cancelling_one_change_keeps_the_later_ones() {
    let (first, second) = (club_player(7, 2), club_player(8, 1));
    let only_second = {
        let dir = TempDir::new("cancel-ref");
        let mut game = open(&dir);
        game.transfer(agreed(8, second.player_id)).unwrap();
        (game.data, game.records)
    };
    let dir = TempDir::new("cancel");
    let mut game = open(&dir);
    game.transfer(agreed(7, first.player_id)).unwrap();
    game.transfer(agreed(8, second.player_id)).unwrap();
    let kept = game.operations()[1].to_string();
    // The later deal is done again on top: same bytes as if only it had been agreed.
    assert!(game.cancel(0).unwrap().starts_with(&format!("ID {}, transfer", first.player_id)));
    assert_eq!(game.operations(), [kept.as_str()]);
    assert!(game.data == only_second.0 && game.records == only_second.1);
}

#[test]
fn change_a_later_one_depends_on_is_not_cancelled() {
    let dir = TempDir::new("cancel-dep");
    let mut game = open(&dir);
    let original = (game.data.clone(), game.records.clone());
    let p = club_player(5, 0);
    game.transfer(TransferRequest::new(Source::Club(5), 7, p.player_id)).unwrap();
    game.transfer(TransferRequest::new(Source::Club(7), 8, p.player_id)).unwrap();
    let (data, records, ops) = (game.data.clone(), game.records.clone(), game.operations().join("\n"));
    // The second move needs the player at club 7.
    assert!(game.cancel(0).is_err());
    assert!(game.data == data && game.records == records);
    assert_eq!(game.operations().join("\n"), ops);
    // The last one cancels on its own, then the first.
    game.cancel(1).unwrap();
    game.cancel(0).unwrap();
    assert!(game.operations().is_empty());
    assert!(game.data == original.0 && game.records == original.1);
}

#[test]
fn release_leaves_a_free_agent_record() {
    let dir = TempDir::new("release-record");
    let mut game = open(&dir);
    let player = club_player(MANAGED, 0);
    game.release(player, 0, false, None).unwrap();
    let r = rec(&game, player);
    assert_eq!((u32_at(r, pdb::R_FROM_CLUB), u32_at(r, pdb::R_SEASON_CLUB)), (pdb::NO_CLUB, pdb::NO_CLUB));
    assert_eq!(wordsn::<4>(r, pdb::R_COMPETITIONS), [0xFFFF; 4]);
    assert_eq!((r[pdb::R_FLAGS], r[pdb::R_STATE]), (0x01, 0));
    assert_eq!(u32_at(r, pdb::R_SALARY), managed_terms(0).0, "last salary stays as his demand");
    assert_eq!(u32_at(r, pdb::R_CONTRACT_END), pdb::NO_CONTRACT);
    assert_eq!(u32_at(r, pdb::R_JOINED), date(START.0, START.1, START.2).pack());
    // Listed through his national team: a free agent, not a player of a club outside the game.
    assert!(game.others().contains(&(player, None)));
    assert_eq!(squad_numbers(&game, MANAGED), (1..SQUAD).map(|j| shirt(MANAGED, j)).collect::<Vec<_>>());
    assert!(!my_team(&game).contains(&player.player_id));
}

#[test]
fn player_on_loan_is_not_moved() {
    let mut records = player_records();
    let p = club_player(5, 1);
    records[record_at(p) + pdb::R_FLAGS] |= pdb::FLAG_LOAN;
    let mut game = open_with(&TempDir::new("on-loan"), build_data_with_records(false, &records));
    let (data, recs) = (game.data.clone(), game.records.clone());
    assert!(game.transfer(TransferRequest::new(Source::Club(5), 7, p.player_id)).is_err());
    assert_eq!((game.data == data, game.records == recs), (true, true));
    assert!(game.operations().is_empty());
}

#[test]
fn a_player_on_loan_at_another_club_cant_be_signed_or_loaned_from_there() {
    let mut records = player_records();
    let p = club_player(5, 1);
    let o = record_at(p);
    records[o + pdb::R_FLAGS] |= pdb::FLAG_LOAN;
    put_words(&mut records, o + pdb::R_FROM_CLUB, &[team_ref(9)]);
    put_words(&mut records, o + pdb::R_LOAN_END, &[date(2026, 6, 30).pack()]);
    let mut game = open_with(&TempDir::new("buy-on-loan"), build_data_with_records(false, &records));
    let (data, recs) = (game.data.clone(), game.records.clone());
    let named = TransferRequest { name: Some("Pedro".into()), ..agreed(5, p.player_id) };
    let err = game.transfer(named).unwrap_err().to_string();
    assert!(err.contains("Pedro is on loan from Club 9 until 30-06-2026"), "{err}");
    let err = game.loan(loan(5, false, p.player_id, 0, date(2025, 12, 31))).unwrap_err().to_string();
    assert!(err.contains("is on loan from Club 9"), "{err}");
    assert_eq!((game.data == data, game.records == recs), (true, true));
    assert!(game.operations().is_empty());
}

#[test]
fn a_player_you_are_signing_cant_be_moved_to_another_club() {
    let (data, [free, ..]) = with_unlisted_players();
    let mut game = open_with(&TempDir::new("signed-then-moved"), data);
    let (bought, loaned) = (club_player(7, 2), club_player(8, 1));
    game.transfer(agreed(7, bought.player_id)).unwrap();
    game.loan(loan(8, false, loaned.player_id, 0, date(2025, 12, 31))).unwrap();
    game.transfer(TransferRequest { source: Source::Others, fee_eur: 0, ..agreed(0, free.player_id) }).unwrap();
    let (nc, nj) = NEGOTIATING;
    let (before, recs) = (game.data.clone(), game.records.clone());
    for (source, p) in [
        (Source::Club(7), bought),
        (Source::Club(8), loaned),
        (Source::Others, free),
        (Source::Club(nc), club_player(nc, nj)),
    ] {
        let err = game.transfer(TransferRequest::new(source, 10, p.player_id)).unwrap_err().to_string();
        assert!(err.contains("negotiation or deal"), "{err}");
    }
    assert_eq!((game.data == before, game.records == recs), (true, true));
    // Without the deal he can move.
    game.cancel(0).unwrap();
    game.transfer(TransferRequest::new(Source::Club(7), 10, bought.player_id)).unwrap();
}

#[test]
fn the_club_that_wants_your_player_is_known() {
    let (wanted, done) = (club_player(MANAGED, 4), club_player(MANAGED, 5));
    let mut data = build_data(false);
    for (k, player, buyer, state) in [(1, wanted, 7, 1), (2, done, 8, 5)] {
        let mut offer = negotiation_offer(player, MANAGED);
        (offer[0], offer[1], offer[2]) = (NEGOTIATION_INDEX + k, team_ref(buyer), state);
        put_words(&mut data, FIRST_ROW + deals::OFFERS_OFFSET + k as usize * deals::OFFER_RECORD, &offer);
    }
    let game = open_with(&TempDir::new("wanted"), data);
    assert_eq!(game.club_with_open_offer(&wanted), Some(7));
    assert_eq!(game.club_with_open_offer(&done), None, "carried out already");
    assert_eq!(game.club_with_open_offer(&club_player(MANAGED, 6)), None);
}

/// `build_data` with free rows in the game's lists for `deals` more deals.
fn with_room_for(deals: usize) -> Vec<u8> {
    let mut data = build_data(false);
    for k in 8..8 + deals {
        put_words(&mut data, FIRST_ROW + deals::OFFERS_OFFSET + k * deals::OFFER_RECORD, &deals::BLANK_OFFER);
        let at = FIRST_ROW + deals::AGREED_OFFSET + k * deals::AGREED_ENTRY;
        data[at..at + 6].fill(0xFF);
        put_words(&mut data, deals::PENDING_ARRIVALS + k * deals::PENDING_ENTRY, &[0xFFFF, 0, 0]);
        put_words(&mut data, deals::SEASON_DEALS + k * deals::DEAL_ENTRY, &[0xFFFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFFFF]);
        put_words(&mut data, deals::NEWS + k * deals::NEWS_ROW, &deals::BLANK_NEWS);
    }
    data
}

#[test]
fn more_than_twelve_players_can_be_signed_before_saving() {
    let dir = TempDir::new("many-signings");
    let mut game = open_with(&dir, with_room_for(12));
    // The contract list has 20 free rows; the squad list has room for 20 as well.
    for club in 20..34 {
        let req = TransferRequest { fee_eur: 0, ..agreed(club, club_player(club, 1).player_id) };
        game.transfer(req).unwrap_or_else(|e| panic!("signing {}: {e}", club - 19));
    }
    game.write(None).unwrap();
    let mut again = MasterLeague::open(&game.path).unwrap();
    again.set_managed_team(MANAGED).unwrap();
    assert_eq!((again.contract_count(), again.agreed_arrivals()), (SQUAD, 14));
}

#[test]
fn agreed_deals_cant_take_the_squad_past_forty() {
    let mut data = build_data(false);
    // 18 more players in the squad (no contracts: only the squad's size matters here).
    let base = ml::TABLE_START + MANAGED * ml::RECORD_SIZE;
    for j in SQUAD..38 {
        put_words(&mut data, base + ml::ROSTER_OFFSET + 8 * j, &[60_000 + j as u32, 990_000 + j as u32]);
        put_words(&mut data, base + ml::NUMBERS_OFFSET + 2 * (j & !1), &[(41 + (j & !1) as u32) | (42 + (j & !1) as u32) << 16]);
    }
    data[base + ml::COUNT_OFFSET..][..2].copy_from_slice(&(0x8000u16 | 38).to_le_bytes());
    let mut game = open_with(&TempDir::new("squad-cap"), data);
    assert_eq!(game.agreed_arrivals(), 0, "the open negotiation is no arrival");
    game.transfer(TransferRequest { fee_eur: 0, ..agreed(7, club_player(7, 2).player_id) }).unwrap();
    game.loan(loan(8, false, club_player(8, 1).player_id, 0, date(2025, 12, 31))).unwrap();
    assert_eq!(game.agreed_arrivals(), 2);
    let before = game.data.clone();
    let third = club_player(9, 1).player_id;
    for err in [
        game.transfer(TransferRequest { fee_eur: 0, ..agreed(9, third) }).unwrap_err(),
        game.loan(loan(9, false, third, 0, date(2025, 12, 31))).unwrap_err(),
    ] {
        assert!(err.to_string().contains("38 players and 2 more on the way"), "{err}");
    }
    assert_eq!(game.data, before);
}

#[test]
fn a_fee_the_game_cant_store_is_refused() {
    let mut game = open(&TempDir::new("huge-fee"));
    let before = game.data.clone();
    let req = TransferRequest { fee_eur: 250_000_000_000, use_transfer_budget: false, ..agreed(7, club_player(7, 2).player_id) };
    assert!(game.transfer(req).unwrap_err().to_string().contains("fee is too high"));
    assert_eq!(game.data, before);
}

#[test]
fn one_odd_contract_doesnt_set_the_suggested_end() {
    let mut data = build_data(false);
    put_words(&mut data, FIRST_ROW + 4 * 11, &[date(2027, 3, 17).pack()]);
    let game = open_with(&TempDir::new("odd-end"), data);
    assert_eq!(game.contract_end_in(3), date(2028, 8, 31));
}

#[test]
fn running_loans_show_both_ways() {
    // Managed player 3 plays for club 7 on loan; club 7's player 5 plays for you.
    let (out, inn) = (club_player(MANAGED, 3), club_player(7, 5));
    let mut records = player_records();
    for (p, from) in [(out, team_ref(MANAGED)), (inn, team_ref(7))] {
        let o = record_at(p);
        records[o + pdb::R_FLAGS] |= pdb::FLAG_LOAN;
        put_words(&mut records, o + pdb::R_FROM_CLUB, &[from]);
        put_words(&mut records, o + pdb::R_LOAN_END, &[date(2026, 6, 30).pack()]);
    }
    let mut data = build_data_with_records(false, &records);
    let slot = |club: usize, j: usize| ml::TABLE_START + club * ml::RECORD_SIZE + ml::ROSTER_OFFSET + 8 * j;
    put_words(&mut data, slot(MANAGED, 3), &[inn.internal_id, inn.player_id]);
    put_words(&mut data, slot(7, 5), &[out.internal_id, out.player_id]);
    let game = open_with(&TempDir::new("running-loans"), data);

    let away = game.loaned_out();
    assert_eq!(away.len(), 1);
    assert_eq!((away[0].0, away[0].1.player_id, away[0].2), (out, out.player_id, Some(7)));
    let squad = game.squad_contracts();
    assert!(squad.iter().any(|(p, c)| *p == inn && c.is_none()));
    assert!(!squad.iter().any(|(p, _)| *p == out));
    let loan = game.loan_of(&inn).unwrap();
    assert_eq!((loan.from, loan.until), (Some(7), Some(date(2026, 6, 30))));
    assert_eq!(game.loan_of(&out).unwrap().until, Some(date(2026, 6, 30)));
    assert_eq!(game.loan_of(&club_player(MANAGED, 4)), None);
}

#[test]
fn unreadable_records_lock_moves_but_not_agreed_deals() {
    let mut data = build_data(false);
    data[PLAYERS_AT] ^= 0xFF;
    let mut game = open_with(&TempDir::new("no-records"), data);
    assert!(game.players_error.is_some());
    let before = game.data.clone();
    let seller = club_player(MANAGED, 2);
    assert!(game.transfer(TransferRequest::new(Source::Club(MANAGED), 7, seller.player_id)).is_err());
    assert!(game.release(seller, 0, false, None).is_err());
    assert!(game.renew_contract(seller, 1_000_000, date(2030, 6, 30), None, None).is_err());
    assert_eq!(game.data, before);
    game.transfer(agreed(7, club_player(7, 2).player_id)).unwrap();
}

#[test]
fn saved_records_are_recompressed_and_tables_found_again() {
    let dir = TempDir::new("save-records");
    let mut game = open(&dir);
    let (seller, renewed) = (club_player(MANAGED, 2), club_player(MANAGED, 4));
    game.transfer(TransferRequest::new(Source::Club(MANAGED), 7, seller.player_id)).unwrap();
    game.renew_contract(renewed, 2_500_000, date(2030, 6, 30), None, None).unwrap();
    let records = game.records.clone();
    let size_before = game.data.len();
    game.write(None).unwrap();
    assert_ne!(game.data.len(), size_before, "the container was recompressed");
    assert!(game.data.ends_with(&TAIL), "data after the container survives");
    assert_eq!(game.records, records);
    assert_eq!(game.contract_count(), SQUAD - 1, "contract table found again after the save");
    // Another edit on the reloaded state, saved and opened from disk.
    game.renew_contract(renewed, 3_000_000, date(2030, 6, 30), None, None).unwrap();
    game.write(None).unwrap();
    let mut again = MasterLeague::open(&game.path).unwrap();
    again.set_managed_team(MANAGED).unwrap();
    assert_eq!(again.records, game.records);
    assert_eq!(u32_at(rec(&again, renewed), pdb::R_SALARY), 30_000);
    assert_eq!(again.contract_of(&renewed).unwrap().salary_units, 30_000);
}

#[test]
fn renewal_must_end_after_game_date_and_change_something() {
    let dir = TempDir::new("renew-bad");
    let mut game = open(&dir);
    let player = club_player(MANAGED, 1);
    let before = game.data.clone();
    assert!(game.renew_contract(player, 1_000_000, date(2025, 8, 6), None, None).is_err());
    let c = game.contract_of(&player).unwrap();
    assert!(game.renew_contract(player, c.annual_eur() as i64, c.end, None, None).is_err());
    assert!(game.renew_contract(club_player(7, 1), 1_000_000, date(2030, 6, 30), None, None).is_err(), "AI player");
    assert_eq!(game.data, before);
    assert!(game.operations().is_empty());
}

#[test]
fn release_removes_contract_and_squad_place_and_pays_compensation() {
    let dir = TempDir::new("release");
    let mut game = open(&dir);
    let player = club_player(MANAGED, 2);
    let next = words(&game.data, FIRST_ROW + 3 * RECORD);
    game.release(player, 1_500_000, true, Some("Released")).unwrap();
    assert!(game.contract_of(&player).is_none());
    assert_eq!(words(&game.data, FIRST_ROW + 2 * RECORD), next);
    assert_eq!(words(&game.data, FIRST_ROW + SQUAD * RECORD), BLANK);
    assert_eq!(game.roster(Source::Club(MANAGED)).len(), SQUAD - 1);
    assert!(game.club_of(player.player_id).is_empty(), "no club after release");
    assert_eq!(game.finances().unwrap().transfer_eur, 48_500_000);
}

#[test]
fn release_without_budget_keeps_finances_and_too_large_fee_fails_closed() {
    let dir = TempDir::new("release-budget");
    let mut game = open(&dir);
    let before = game.data.clone();
    assert!(game.release(club_player(MANAGED, 0), 60_000_000, true, None).is_err());
    assert_eq!(game.data, before);
    let fin = game.finances().unwrap();
    game.release(club_player(MANAGED, 0), 60_000_000, false, None).unwrap();
    assert_eq!(game.finances().unwrap(), fin);
}

#[test]
fn months_until_counts_whole_months() {
    let today = date(2025, 8, 6);
    assert_eq!(today.months_until(date(2026, 8, 6)), 12);
    assert_eq!(today.months_until(date(2026, 8, 5)), 11);
    assert_eq!(today.months_until(date(2025, 9, 30)), 1);
    assert_eq!(today.months_until(date(2025, 8, 31)), 0);
    assert_eq!(today.months_until(date(2024, 1, 1)), 0);
}

#[test]
fn free_agent_deal_has_no_offer_and_no_fee() {
    let dir = TempDir::new("others");
    let mut game = open(&dir);
    let original = game.data.clone();
    let cand = game.other_candidates()[0];
    game.transfer(TransferRequest {
        salary_eur: Some(500_000),
        contract_end: Some(date(2028, 8, 31)),
        ..TransferRequest::new(Source::Others, MANAGED, cand.player_id)
    })
    .unwrap();
    // The game moves him on the arrival date; until then he stays with his national team only.
    assert!(!game.roster(Source::Club(MANAGED)).contains(&cand));
    assert!(game.other_candidates().contains(&cand));
    // Without an offer the contract takes the lowest free number (0..SQUAD and
    // the negotiation's two numbers are taken).
    let index = NEGOTIATION_INDEX + 1;
    let (iid, pid) = (cand.internal_id, cand.player_id);
    assert_eq!(
        words(&game.data, FIRST_ROW + (SQUAD + 1) * RECORD),
        [index, team_ref(MANAGED), 4, date(2025, 8, 7).pack(), 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF, iid, pid, 5_000, 0, date(2028, 8, 31).pack()]
    );
    let pair: Vec<u8> = [index as u16, 0xFFFF, 0xFFFF].iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(&game.data[FIRST_ROW + deals::AGREED_OFFSET..][..6], &pair[..]);
    assert_eq!(wordsn::<3>(&game.data, deals::PENDING_ARRIVALS), [iid, pid, 5_000]);
    // No offer and no fee entry.
    let offers = FIRST_ROW + deals::OFFERS_OFFSET;
    let unchanged = |off: usize, len: usize| game.data[off..off + len] == original[off..off + len];
    assert!(unchanged(offers + deals::OFFER_RECORD, deals::OFFER_RECORD));
    assert!(unchanged(deals::SEASON_DEALS, deals::DEAL_ENTRY));
    // A news item, but no negotiation timeline.
    assert_eq!(wordsn::<3>(&game.data, deals::NEWS + deals::NEWS_ROW), [0x6E, iid, pid]);
    assert!(unchanged(FIRST_ROW + deals::TIMELINE_OFFSET + deals::TIMELINE_SLOT, deals::TIMELINE_SLOT));
}

#[test]
fn manager_rename_writes_every_copy_and_keeps_neighbouring_bytes() {
    let dir = TempDir::new("rename");
    let mut game = open(&dir);
    let budget = game.finances().unwrap();
    game.set_manager_name("New Coach").unwrap();
    assert_eq!(game.manager_name().unwrap(), "New Coach");
    assert_eq!(game.finances().unwrap(), budget);
    for at in manager_names() {
        assert_eq!(&game.data[at..at + 10], b"New Coach\0");
        assert_eq!(game.data[at + ml::MANAGER_NAME_SIZE], b'V');
    }
    let other = ml::COACH_TABLE + 659 * ml::COACH_RECORD + ml::COACH_NAME;
    assert_eq!(&game.data[other..other + 11], b"Other Coach");
    assert!(game.set_manager_name(&"x".repeat(46)).is_err());
}

#[test]
fn manager_name_and_budget_are_independent() {
    let dir = TempDir::new("independent");
    let mut data = build_data(false);
    let [at, ..] = manager_names();
    data[at..at + ml::MANAGER_NAME_SIZE].fill(0);
    let mut game = open_with(&dir, data);
    assert!(game.manager_error.is_some() && game.manager_name().is_err());
    game.set_finances(60_000_000, 20_000_000).unwrap();
    assert_eq!(game.finances().unwrap().transfer_eur, 60_000_000);

    let dir = TempDir::new("independent-budget");
    let mut data = build_data(false);
    put_words(&mut data, ml::FL26_FINANCE, &[500_000, 1, 2, 3, 4, 200_000]);
    let mut game = open_with(&dir, data);
    assert!(game.finance_error.is_some());
    game.set_manager_name("New Coach").unwrap();
    assert_eq!(game.manager_name().unwrap(), "New Coach");
}

#[test]
fn undo_restores_exact_bytes() {
    let dir = TempDir::new("undo");
    let mut game = open(&dir);
    let original = game.data.clone();
    game.set_finances(99_000_000, 30_000_000).unwrap();
    game.set_manager_name("New Coach").unwrap();
    game.transfer(incoming(7, club_player(7, 1).player_id, 1_000_000, 900_000, date(2028, 8, 31))).unwrap();
    game.transfer(TransferRequest { fee_eur: 500_000, ..TransferRequest::new(Source::Club(MANAGED), 9, club_player(0, 4).player_id) })
        .unwrap();
    for _ in 0..4 {
        game.undo().unwrap();
    }
    assert_eq!(game.data, original);
}

#[test]
fn save_refuses_unjournaled_changes() {
    let dir = TempDir::new("unjournaled");
    let mut game = open(&dir);
    game.set_finances(80_000_000, 20_000_000).unwrap();
    game.data[0x100] ^= 1;
    let blob = std::fs::read(&game.path).unwrap();
    assert!(game.write(None).is_err());
    assert_eq!(std::fs::read(&game.path).unwrap(), blob);
}

#[test]
fn write_backs_up_and_reloads() {
    let dir = TempDir::new("write");
    let base = build_data(false);
    let mut game = open_with(&dir, base.clone());
    let original_blob = std::fs::read(&game.path).unwrap();
    game.set_finances(80_000_000, 20_000_000).unwrap();
    let (target, backup) = game.write(None).unwrap();
    assert_eq!(std::fs::read(backup.unwrap()).unwrap(), original_blob);
    let again = MasterLeague::open(&target).unwrap();
    assert_eq!(again.finances().unwrap().transfer_eur, 80_000_000);
    let diff: Vec<usize> = (0..base.len()).filter(|&i| base[i] != again.data[i]).collect();
    assert!(!diff.is_empty() && diff.iter().all(|&i| (ml::FL26_FINANCE..ml::FL26_FINANCE + 4).contains(&i)));
    assert!(game.history.is_empty());
}

#[test]
fn a_save_the_game_wrote_since_is_not_overwritten_unasked() {
    let dir = TempDir::new("newer-file");
    let mut game = open(&dir);
    game.set_finances(80_000_000, 20_000_000).unwrap();
    assert!(!game.changed_on_disk());
    // The career goes on and is saved in the game.
    let mut played_on = build_data(false);
    put_words(&mut played_on, ml::FL26_FINANCE, &[123_456]);
    write_save(&game.path, played_on);
    let newer = std::fs::read(&game.path).unwrap();
    assert!(game.changed_on_disk());
    assert!(game.write(None).unwrap_err().to_string().contains("changed since you opened it"));
    assert_eq!(std::fs::read(&game.path).unwrap(), newer);
    assert_eq!(game.operations().len(), 1, "the changes are still there");
    // A copy under another name is always possible.
    game.write(Some(&dir.0.join("ML00000002"))).unwrap();
    // Asked for, the newer file goes to the backups.
    let (_, backup) = game.write_over_newer().unwrap();
    assert_eq!(std::fs::read(backup.unwrap()).unwrap(), newer);
    assert_eq!(MasterLeague::open(&game.path).unwrap().finances().unwrap().transfer_eur, 80_000_000);
}

#[test]
fn saving_twice_doesnt_take_its_own_file_for_a_newer_one() {
    let dir = TempDir::new("save-twice");
    let mut game = open(&dir);
    for budget in [80_000_000, 90_000_000] {
        game.set_finances(budget, 20_000_000).unwrap();
        game.write(None).unwrap();
        assert!(!game.changed_on_disk());
    }
    // A file that is gone is no newer career: saving writes it again.
    std::fs::remove_file(&game.path).unwrap();
    game.set_finances(70_000_000, 20_000_000).unwrap();
    assert!(!game.changed_on_disk());
    game.write(None).unwrap();
    assert!(game.path.exists());
}

#[test]
fn unknown_finance_layout_fails_closed() {
    let dir = TempDir::new("finance");
    let mut data = build_data(false);
    put_words(&mut data, ml::FL26_FINANCE, &[500_000, 1, 2, 3, 4, 200_000]);
    let mut game = open_with(&dir, data);
    assert!(game.finance_error.is_some());
    assert!(game.finances().is_err());
    let target = club_player(7, 3);
    assert!(game.transfer(incoming(7, target.player_id, 1_000_000, 1_000_000, date(2029, 8, 31))).is_err());
    game.transfer(TransferRequest { use_transfer_budget: false, ..incoming(7, target.player_id, 1_000_000, 1_000_000, date(2029, 8, 31)) })
        .unwrap();
    let row = game.contracts.as_ref().unwrap().find(&game.data, &target)[0];
    assert_eq!((row.status, row.end), (4, date(2029, 8, 31)));
}

#[test]
fn rounding_matches_python_ties_to_even() {
    assert_eq!(ml::eur_to_units(77_000_050), 770_000);
    assert_eq!(ml::eur_to_units(77_000_150), 770_002);
    assert_eq!(ml::div_round_even(-12_345_678, 100), -123_457);
    assert_eq!(ml::fmt_eur(12_345_678), "€12,345,678");
}

#[test]
fn mod_studio_layout_is_measured_and_every_moved_table_follows_it() {
    // FL Mod Studio grows the club table (the coach table moves behind it) and
    // the arrays before "My Team" (everything after them moves).
    let layout = ml::Layout { team_cap: 800, middle_shift: 0x8000 };
    let mut game = open_with(&TempDir::new("mod-studio"), build_data_in(false, &player_records(), layout));
    assert_eq!(game.layout, Some(layout));
    assert_eq!(game.finances().unwrap(), Finances { transfer_eur: 50_000_000, salary_eur: 20_000_000 });
    game.set_manager_name("New Coach").unwrap();
    for at in manager_names_in(layout) {
        assert_eq!(&game.data[at..at + 10], b"New Coach\0");
    }
    // An agreed signing writes the moved lists.
    let target = club_player(7, 2);
    game.transfer(agreed(7, target.player_id)).unwrap();
    assert_eq!(game.finances().unwrap().transfer_eur, 50_000_000 - 12_345_700);
    assert_eq!(wordsn::<3>(&game.data, layout.upper(deals::PENDING_ARRIVALS)), [target.internal_id, target.player_id, 25_000]);
    assert_eq!(wordsn::<3>(&game.data, layout.middle(deals::NEWS) + deals::NEWS_ROW), [0x6E, target.internal_id, target.player_id]);
    // A sale takes the player off the moved "My Team" list.
    let seller = club_player(MANAGED, 2);
    game.transfer(TransferRequest::new(Source::Club(MANAGED), 7, seller.player_id)).unwrap();
    let listed: Vec<u32> = (0..64)
        .map(|k| wordsn::<4>(&game.data, layout.middle(ml::MY_TEAM) + k * ml::MY_TEAM_ROW))
        .take_while(|r| r[3] != 0xC7)
        .map(|r| r[1])
        .collect();
    assert_eq!(listed, (0..SQUAD).rev().filter(|&j| j != 2).map(|j| club_player(MANAGED, j).player_id).collect::<Vec<_>>());
}

/// A "My Team" entry `season` seasons after the first, holding `count` of
/// `club`'s players, with words the game writes later in a career (seen in an
/// FL26 second season and an FL27 GigaPack one).
fn my_team_entry(data: &mut [u8], layout: ml::Layout, season: usize, club: usize, count: usize) {
    let at = layout.middle(ml::MY_TEAM_CLUB) + season * ml::MY_TEAM_SEASON;
    let year = 2025 + season as u16;
    let start = if season == 0 { date(year, 8, 1) } else { date(year, 7, 1) };
    put_words(data, at - 8, &[start.pack(), date(year + 1, 6, 30).pack(), team_ref(club)]);
    for k in 0..64 {
        let p = club_player(club, k.min(SQUAD - 1));
        let (x, flag) = match k {
            2 => (0x001D_02DC, 0xC1),
            3 => (0x001D_01CA, 0x10C0),
            4 => (0, 0x1000),
            5 => (0x001D_01BD, 0x1A20),
            _ => (0, 0xC0),
        };
        let row = if k < count { [p.internal_id, p.player_id, x, flag] } else { [0xFFFF, 0, 0, 0xC7] };
        put_words(data, at + (ml::MY_TEAM - ml::MY_TEAM_CLUB) + k * ml::MY_TEAM_ROW, &row);
    }
}

#[test]
fn grown_save_is_measured_by_its_first_season() {
    let layout = ml::Layout { team_cap: 800, middle_shift: 0x8000 };
    // Third season at the same club, then one after two seasons at club 9.
    for (name, earlier) in [("seasons", MANAGED), ("new-club", 9)] {
        let mut data = build_data_in(false, &player_records(), layout);
        my_team_entry(&mut data, layout, 0, earlier, SQUAD);
        my_team_entry(&mut data, layout, 1, earlier, 4);
        my_team_entry(&mut data, layout, 2, MANAGED, SQUAD);
        let mut game = open_with(&TempDir::new(name), data.clone());
        assert_eq!(game.layout, Some(layout), "{name}");
        assert_eq!(game.finances().unwrap().transfer_eur, 50_000_000);
        assert_eq!(game.manager_name().unwrap(), "Test Manager", "the current club's manager");
        game.loan(loan(7, false, club_player(7, 2).player_id, 1_000_000, date(2025, 12, 31))).unwrap();
        // A sale leaves the past seasons' lists alone.
        let sold = club_player(MANAGED, 1);
        game.transfer(TransferRequest::new(Source::Club(MANAGED), 7, sold.player_id)).unwrap();
        let entry = |d: &[u8], n: usize| d[layout.middle(ml::MY_TEAM_CLUB) + n * ml::MY_TEAM_SEASON - 8..][..ml::MY_TEAM_SEASON].to_vec();
        assert_eq!((entry(&game.data, 0), entry(&game.data, 1)), (entry(&data, 0), entry(&data, 1)), "{name}");
        let row = |k: usize| wordsn::<4>(&game.data, layout.middle(ml::MY_TEAM) + 2 * ml::MY_TEAM_SEASON + k * ml::MY_TEAM_ROW);
        assert_eq!(row(1), [club_player(MANAGED, 2).internal_id, club_player(MANAGED, 2).player_id, 0x001D_02DC, 0xC1]);
        assert_eq!(row(SQUAD - 1), [0xFFFF, 0, 0, 0xC7]);
    }
}

#[test]
fn grown_save_is_measured_after_club_changes_during_a_season() {
    // As in an FL27 career of issue #5: the club left in January keeps an
    // entry up to 30 June, and the new club's entry starts inside it.
    let layout = ml::Layout { team_cap: 800, middle_shift: 0x8000 };
    let mut data = build_data_in(false, &player_records(), layout);
    let seasons = [
        (9, date(2025, 8, 1), date(2026, 6, 30)),
        (7, date(2026, 1, 1), date(2026, 6, 30)),
        (7, date(2026, 7, 1), date(2027, 6, 30)),
        (MANAGED, date(2027, 1, 1), date(2027, 6, 30)),
    ];
    for (n, &(club, start, end)) in seasons.iter().enumerate() {
        my_team_entry(&mut data, layout, n, club, SQUAD);
        put_words(&mut data, layout.middle(ml::MY_TEAM_CLUB) + n * ml::MY_TEAM_SEASON - 8, &[start.pack(), end.pack()]);
    }
    let mut game = open_with(&TempDir::new("mid-season"), data.clone());
    assert_eq!(game.layout, Some(layout));
    assert_eq!(game.finances().unwrap().transfer_eur, 50_000_000);
    assert_eq!(game.manager_name().unwrap(), "Test Manager", "the current club's manager");
    game.loan(loan(7, false, club_player(7, 2).player_id, 1_000_000, date(2025, 12, 31))).unwrap();
    game.transfer(TransferRequest::new(Source::Club(MANAGED), 7, club_player(MANAGED, 1).player_id)).unwrap();
    let first = layout.middle(ml::MY_TEAM_CLUB) - 8;
    let past = first..first + 3 * ml::MY_TEAM_SEASON;
    assert_eq!(game.data[past.clone()], data[past], "the past entries stay as they were");
    let row = wordsn::<4>(&game.data, layout.middle(ml::MY_TEAM) + 3 * ml::MY_TEAM_SEASON + ml::MY_TEAM_ROW);
    assert_eq!(row[1], club_player(MANAGED, 2).player_id, "the sold player is off the current list");
}

#[test]
fn grown_save_whose_first_season_cant_be_told_stays_locked() {
    let layout = ml::Layout { team_cap: 800, middle_shift: 0x8000 };
    let mut data = build_data_in(false, &player_records(), layout);
    my_team_entry(&mut data, layout, 2, MANAGED, SQUAD);
    // An empty entry before it, and no season in the first.
    let first = layout.middle(ml::MY_TEAM_CLUB);
    put_words(&mut data, first - 8, &[0xFFFF, 0xFFFF, 0xFFFF_FFFF]);
    put_words(&mut data, first + ml::MY_TEAM_SEASON - 8, &[0xFFFF, 0xFFFF, 0xFFFF_FFFF]);
    assert_eq!(open_with(&TempDir::new("no-first"), data).layout, None);
}

#[test]
fn grown_save_without_my_team_locks_the_moved_tables() {
    // The shift can't be measured: nothing at a guessed offset is read or written.
    let layout = ml::Layout { team_cap: 800, middle_shift: 0x8000 };
    let mut data = build_data_in(false, &player_records(), layout);
    put_words(&mut data, layout.middle(ml::MY_TEAM_CLUB), &[0]);
    let mut game = open_with(&TempDir::new("mod-studio-unknown"), data);
    assert_eq!(game.layout, None);
    assert!(game.finances().is_err() && game.manager_name().is_err());
    let target = club_player(7, 2);
    let op = game.transfer(incoming(7, target.player_id, 0, 2_500_049, date(2029, 8, 31))).unwrap();
    assert!(op.description.contains("joined right away"));
}

#[test]
fn dotted_date_in_the_description_is_read() {
    let dir = TempDir::new("dotted-date");
    let path = write_save_as(&dir.0.join("ML00000001"), build_data(false), "SP Football Life 2027", "Club 0 / Bundesliga\n12.9.2026\nBundesliga");
    assert_eq!(MasterLeague::open(&path).unwrap().game_date, Some(date(2026, 9, 12)));
}

#[test]
fn date_with_time_in_the_description_is_read() {
    // Saved during a day, e.g. the last day of the transfer window.
    let dir = TempDir::new("timed-date");
    let path = write_save_as(&dir.0.join("ML00000001"), build_data(false), "SP Football Life 2027", "Club 0 / Premier League\n31/8/2027 14:00\nPremier League");
    assert_eq!(MasterLeague::open(&path).unwrap().game_date, Some(date(2027, 8, 31)));
}

#[test]
fn calendar_date_is_read_when_the_description_has_none() {
    // A day-1 save: season start, counter, previous day and today all on the same day.
    let dir = TempDir::new("calendar-date");
    let mut data = build_data(false);
    let day = date(2026, 7, 1).pack();
    put_words(&mut data, 0xAF_BBC4, &[day, 7, day, day]);
    let path = write_save_as(&dir.0.join("ML00000001"), data, "SP Football Life 2027", "Club 0 / League");
    assert_eq!(MasterLeague::open(&path).unwrap().game_date, Some(date(2026, 7, 1)));
}

#[test]
fn year_first_date_in_the_description_is_read() {
    let dir = TempDir::new("year-first-date");
    let path = write_save_as(&dir.0.join("ML00000001"), build_data(false), "SP Football Life 2027", "Club 0 / League\n2026/7/1\nLeague");
    assert_eq!(MasterLeague::open(&path).unwrap().game_date, Some(date(2026, 7, 1)));
}
