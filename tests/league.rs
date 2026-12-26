mod common;

use common::*;
use boardroom::masterleague::MasterLeague;

const MATCHES_AT: usize = 0x20_0000;
const LEAGUE_AT: usize = 0x30_0000;
const COMPETITION: u32 = 0x11;
const MATCH_RECORD: usize = 596;
/// Clubs A (managed), B, C, D.
const CLUBS4: [usize; 4] = [MANAGED, 1, 2, 3];
/// (home, away, round, score); `None` is still to be played.
type Match = (usize, usize, u32, Option<(u8, u8)>);
/// A lost 0–1 at home to B and 1–3 away at D.
const FIXTURES: [Match; 6] = [
    (0, 1, 0, Some((0, 1))),
    (2, 3, 0, Some((2, 2))),
    (3, 0, 1, Some((3, 1))),
    (1, 2, 1, Some((1, 0))),
    (0, 2, 2, None),
    (1, 3, 2, None),
];
/// D 3–1 A.
const AWAY_LOSS: usize = 2;

/// Table rows as the game stores them: club, position, points | won << 8 |
/// lost << 14 | drawn << 20 | away wins << 26, goals for | against << 12 |
/// played << 24, away goals.
fn table_before() -> [[u32; 5]; 4] {
    [
        [team_ref(1), 1, 0x0400_0206, 0x0200_0002, 1],
        [team_ref(3), 2, 0x0010_0104, 0x0200_3005, 2],
        [team_ref(2), 3, 0x0010_4001, 0x0200_3002, 0],
        [team_ref(0), 4, 0x0000_8000, 0x0200_4001, 1],
    ]
}

fn league_save(dir: &TempDir, table: [[u32; 5]; 4]) -> MasterLeague {
    league_save_from(dir, table, 0)
}

/// The fixtures numbered from `first` (GigaPack saves start at 65,536 and leave the slots before empty).
fn league_save_from(dir: &TempDir, table: [[u32; 5]; 4], first: u32) -> MasterLeague {
    let mut data = build_data(false);
    for (k, (home, away, round, score)) in FIXTURES.iter().enumerate() {
        let state = if score.is_some() { 6 } else { 2 };
        let (h, a) = score.unwrap_or((0, 0));
        let when = date(2025, 8, 1 + 7 * *round as u8).pack();
        let words = [first + k as u32, state << 28 | round << 16 | COMPETITION, when, 0, 0x0F, team_ref(*home), team_ref(*away), h as u32 | (a as u32) << 24];
        put_words(&mut data, MATCHES_AT + k * MATCH_RECORD, &words);
    }
    put_words(&mut data, LEAGUE_AT, &[2025 << 16 | COMPETITION, COMPETITION, 1, 1, 0xFFFF]);
    for j in 0..48 {
        let club = CLUBS4.get(j).map_or(u32::MAX, |c| team_ref(*c));
        put_words(&mut data, LEAGUE_AT + 0x14 + 16 * j, &[club, u32::MAX, 0, 0x2B]);
    }
    for (j, row) in table.iter().enumerate() {
        put_words(&mut data, LEAGUE_AT + 0x318 + 20 * j, row);
    }
    // Each club's own counters for the league, in its second block (a cup first).
    for row in &table {
        let club = CLUBS4.into_iter().find(|&c| team_ref(c) == row[0]).unwrap();
        let record = boardroom::masterleague::TABLE_START + club * boardroom::masterleague::RECORD_SIZE;
        let at = record + boardroom::league::CLUB_COUNTERS;
        data[at..at + 2].copy_from_slice(&0x8003u16.to_le_bytes());
        data[at + 20..at + 40].copy_from_slice(&counters_of(row));
        data[at + 40..at + 42].copy_from_slice(&0xFFFFu16.to_le_bytes());
    }
    let path = write_save(&dir.0.join("ML00000001"), data);
    let mut game = MasterLeague::open(&path).unwrap();
    game.set_managed_team(MANAGED).unwrap();
    game
}

/// A table row as the club's own competition block.
fn counters_of(row: &[u32; 5]) -> [u8; 20] {
    let (a, b) = (row[2], row[3]);
    let mut out = [0u8; 20];
    out[..2].copy_from_slice(&(COMPETITION as u16 | 0x4000).to_le_bytes());
    out[2..8].copy_from_slice(&[a & 0xFF, b >> 24, (a >> 8) & 0x3F, (a >> 20) & 0x3F, (a >> 14) & 0x3F, a >> 26].map(|v| v as u8));
    for (k, v) in [b & 0xFFF, (b >> 12) & 0xFFF, row[4]].into_iter().enumerate() {
        out[8 + 4 * k..12 + 4 * k].copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn counters(game: &MasterLeague, club: usize) -> [u8; 20] {
    let at = boardroom::masterleague::TABLE_START + club * boardroom::masterleague::RECORD_SIZE + boardroom::league::CLUB_COUNTERS + 20;
    game.data[at..at + 20].try_into().unwrap()
}

fn table(game: &MasterLeague) -> Vec<[u32; 5]> {
    (0..4).map(|j| core::array::from_fn(|i| u32_at(&game.data, LEAGUE_AT + 0x318 + 20 * j + 4 * i))).collect()
}

fn score_word(game: &MasterLeague, k: usize) -> u32 {
    u32_at(&game.data, MATCHES_AT + k * MATCH_RECORD + 28)
}

#[test]
fn away_loss_becomes_a_win_and_the_table_is_recalculated() {
    let dir = TempDir::new("league_win");
    let mut game = league_save(&dir, table_before());
    let view = game.league().unwrap();
    assert_eq!(view.fixtures.iter().map(|f| f.index).collect::<Vec<_>>(), [0, 2, 4]);
    assert_eq!(view.fixtures[1].goals_of(team_ref(MANAGED)), (1, 3));

    game.set_league_win(AWAY_LOSS, 4, 3).unwrap();
    // D 3–4 A: the home goals stay in byte 0, A's goals go to byte 3.
    assert_eq!(score_word(&game, AWAY_LOSS), 3 | 4 << 24);
    // A: won 1 (away), lost 1, 4:4, 3 pts, 4 away goals. D: drawn 1, lost 1,
    // 5:6. D and C end level on points and goal difference; D scored more.
    let after = [
        [team_ref(1), 1, 0x0400_0206, 0x0200_0002, 1],
        [team_ref(0), 2, 0x0400_4103, 0x0200_4004, 4],
        [team_ref(3), 3, 0x0010_4001, 0x0200_6005, 2],
        [team_ref(2), 4, 0x0010_4001, 0x0200_3002, 0],
    ];
    assert_eq!(table(&game), after);
    // The clubs' own counters follow: A and D changed, B and C untouched.
    assert_eq!(counters(&game, MANAGED), counters_of(&after[1]));
    assert_eq!(counters(&game, 3), counters_of(&after[2]));
    assert_eq!(counters(&game, 1), counters_of(&after[0]));
    assert_eq!(counters(&game, 2), counters_of(&after[3]));

    let (path, _) = game.write(None).unwrap();
    let reopened = {
        let mut g = MasterLeague::open(&path).unwrap();
        g.set_managed_team(MANAGED).unwrap();
        g
    };
    let view = reopened.league().unwrap();
    assert_eq!(view.fixtures[1].goals_of(team_ref(MANAGED)), (4, 3));
    assert_eq!(view.standings.iter().map(|s| (s.club, s.position)).collect::<Vec<_>>(), after.map(|r| (r[0], r[1])));
}

#[test]
fn only_a_played_match_with_a_winning_score_is_accepted() {
    let dir = TempDir::new("league_refuse");
    let mut game = league_save(&dir, table_before());
    game.league().unwrap();
    let before = game.data.clone();
    assert!(game.set_league_win(AWAY_LOSS, 3, 3).is_err());
    assert!(game.set_league_win(AWAY_LOSS, 1, 3).is_err());
    assert!(game.set_league_win(4, 2, 0).is_err(), "not played yet");
    assert!(game.set_league_win(1, 3, 0).is_err(), "not your club's match");
    assert!(game.history.is_empty());
    assert_eq!(game.data, before);
}

#[test]
fn a_points_deduction_stays_when_a_match_is_rescored() {
    let dir = TempDir::new("league_deduction");
    let mut deducted = table_before();
    deducted[0][2] = 0x0400_0205;
    let mut game = league_save(&dir, deducted);
    game.league().unwrap();
    game.set_league_win(AWAY_LOSS, 4, 3).unwrap();
    // As in the plain case, B keeps the point it lost.
    let after = [
        [team_ref(1), 1, 0x0400_0205, 0x0200_0002, 1],
        [team_ref(0), 2, 0x0400_4103, 0x0200_4004, 4],
        [team_ref(3), 3, 0x0010_4001, 0x0200_6005, 2],
        [team_ref(2), 4, 0x0010_4001, 0x0200_3002, 0],
    ];
    assert_eq!(table(&game), after);
}

#[test]
fn a_table_without_the_match_in_its_rows_is_left_alone() {
    let dir = TempDir::new("league_missing");
    let mut missing = table_before();
    // A's row counts none of its matches.
    (missing[3][2], missing[3][3], missing[3][4]) = (0, 0, 0);
    let mut game = league_save(&dir, missing);
    game.league().unwrap();
    let before = game.data.clone();
    assert!(game.set_league_win(AWAY_LOSS, 4, 3).is_err());
    assert!(game.history.is_empty());
    assert_eq!(game.data, before);
}

#[test]
fn matches_numbered_from_a_later_index_are_found() {
    let dir = TempDir::new("league_later");
    let mut game = league_save_from(&dir, table_before(), 1000);
    let view = game.league().unwrap();
    assert_eq!(view.fixtures.iter().map(|f| f.index).collect::<Vec<_>>(), [1000, 1002, 1004]);
    game.set_league_win(1000 + AWAY_LOSS, 4, 3).unwrap();
    assert_eq!(score_word(&game, AWAY_LOSS), 3 | 4 << 24);
}

#[test]
fn cancelling_a_score_in_between_keeps_the_last_one() {
    let dir = TempDir::new("league-cancel");
    let mut game = league_save(&dir, table_before());
    for (ours, theirs) in [(2, 1), (1, 0), (2, 1)] {
        game.set_league_win(AWAY_LOSS, ours, theirs).unwrap();
    }
    // Without the 1-0 the match is a 2-1 win already, as the last change asks for.
    game.cancel(1).unwrap();
    assert_eq!(game.league().unwrap().fixtures[1].goals_of(team_ref(MANAGED)), (2, 1));
}
