//! PES 2021 / Football Life ability decoding and overall rating.
//! Port of `pes21_rating.rating` (pes21-player-rating, MIT), with the
//! game's integer rounding and its cap at 99.
//!
//! A Master League save keeps every player's current stats (growth,
//! decline, regens) in his 156-byte record, in the `Player.bin` encoding
//! (6-bit fields, value - 40). The game rates the player from those, so they
//! win over the game database once a save is open.

pub const POSITION_COUNT: usize = 13;
const ABILITY_COUNT: usize = 20;
const GOALKEEPING_COUNT: usize = 5;
const REGISTERED_GRADE: usize = 3;
const MIN_RATING: i64 = 40;
/// The game shows at most 99, whatever the stats add up to.
const MAX_RATING: i64 = 99;

pub const POSITION_NAMES: [&str; POSITION_COUNT] =
    ["GK", "CB", "LB", "RB", "DMF", "CMF", "LMF", "RMF", "AMF", "LWF", "RWF", "SS", "CF"];

/// Weights in hundredths, as the game keeps them (FL_2027.exe; the same
/// tables in FL26 and PES 2021).
const ABILITY_WEIGHTS: [[i64; ABILITY_COUNT]; POSITION_COUNT] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11, 11, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 22, 0, 0, 10, 0, 0, 19, 19, 0, 9, 25, 17, 8],
    [6, 9, 9, 5, 0, 14, 0, 0, 0, 0, 16, 14, 0, 11, 8, 4, 14, 14, 8, 5],
    [6, 9, 9, 5, 0, 14, 0, 0, 0, 0, 16, 14, 0, 11, 8, 4, 14, 14, 8, 5],
    [7, 18, 10, 5, 18, 19, 0, 0, 0, 12, 3, 3, 0, 5, 9, 4, 14, 7, 3, 1],
    [5, 23, 16, 8, 23, 21, 0, 0, 0, 0, 4, 6, 0, 0, 3, 2, 17, 3, 0, 0],
    [7, 15, 17, 8, 7, 12, 0, 0, 0, 4, 24, 21, 0, 0, 0, 0, 13, 0, 0, 0],
    [7, 15, 17, 8, 7, 12, 0, 0, 0, 4, 24, 21, 0, 0, 0, 0, 13, 0, 0, 0],
    [14, 23, 17, 7, 21, 14, 17, 0, 0, 0, 5, 7, 0, 0, 2, 3, 3, 0, 0, 0],
    [17, 19, 15, 7, 5, 9, 11, 0, 0, 0, 15, 15, 5, 0, 2, 4, 6, 0, 0, 0],
    [17, 19, 15, 7, 5, 9, 11, 0, 0, 0, 15, 15, 5, 0, 2, 4, 6, 0, 0, 0],
    [15, 19, 13, 6, 9, 9, 14, 0, 0, 0, 9, 21, 6, 0, 2, 5, 4, 0, 0, 0],
    [31, 23, 9, 5, 0, 0, 36, 3, 0, 0, 5, 5, 3, 3, 8, 2, 0, 0, 0, 0],
];
/// Goalkeeper weights (hundredths) of reach/awareness and handling.
const GK_WEIGHTS: (i64, i64) = (50, 48);
const WEAK_FOOT_ACCURACY_WEIGHTS: [i64; POSITION_COUNT] = [0, 23, 56, 56, 23, 23, 56, 56, 37, 47, 47, 37, 38];
/// Bonus by playable-position grade C/B/A, then the registered-position bonus.
const POSITION_BONUS: [[i64; 4]; POSITION_COUNT] = [
    [0, 3, 5, 8], [0, 2, 4, 8], [0, 2, 4, 9], [0, 2, 4, 9], [0, 3, 5, 9], [0, 3, 5, 8], [0, 3, 5, 8],
    [0, 3, 5, 8], [0, 3, 5, 8], [0, 2, 4, 10], [0, 2, 4, 10], [0, 3, 5, 9], [0, 3, 5, 8],
];
/// Registered outfield ratings blend 40% of this curve, indexed by the
/// rounded 22-stat average minus 40.
const AVERAGE_CURVE: [i64; 60] = [
    31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 56, 59, 62,
    65, 67, 70, 73, 75, 77, 79, 82, 83, 85, 87, 89, 90, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102,
    103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113,
];

#[derive(Clone, Debug)]
pub struct PlayerAbilities {
    pub registered_position: usize,
    pub position_grades: [usize; POSITION_COUNT],
    pub abilities: [i64; ABILITY_COUNT],
    pub goalkeeping: [i64; GOALKEEPING_COUNT],
    pub weak_foot_accuracy: i64,
}

impl PlayerAbilities {
    /// In-game overall rating at the registered position.
    pub fn overall(&self) -> i64 {
        self.position_rating(self.registered_position)
    }

    pub fn position_rating(&self, position: usize) -> i64 {
        // Integer maths as in the game: a stat counts from 25 (at least 1),
        // the weighted sum is in hundredths and rounds half up.
        let above = |v: i64| if v >= 25 { v - 25 } else { 1 };
        let gk = &self.goalkeeping;
        let reach_awareness = (gk[0] + gk[4]).div_euclid(2);
        let handling = (gk[1] + gk[2] + gk[3]).div_euclid(3);
        let mut weighted = 0i64;
        if position == 0 {
            weighted += above(reach_awareness) * GK_WEIGHTS.0 + above(handling) * GK_WEIGHTS.1;
        }
        for (&value, weight) in self.abilities.iter().zip(ABILITY_WEIGHTS[position]) {
            weighted += above(value) * weight;
        }
        weighted += (self.weak_foot_accuracy - 1) * WEAK_FOOT_ACCURACY_WEIGHTS[position];
        let base = (weighted + 50).div_euclid(100);
        let bonus = POSITION_BONUS[position];
        if position != self.registered_position {
            let grade = self.position_grades[position].min(2);
            return (base + bonus[grade]).clamp(MIN_RATING, MAX_RATING);
        }
        let mut rating = base + bonus[REGISTERED_GRADE];
        if position != 0 {
            let total = reach_awareness + handling + self.abilities.iter().sum::<i64>();
            let average = (total * 100 / 22 + 50) / 100;
            let curve = match average {
                ..MIN_RATING => 0,
                100.. => 70,
                _ => AVERAGE_CURVE[(average - MIN_RATING) as usize],
            };
            rating = (rating * 60 + curve * 40 + 50).div_euclid(100);
        }
        rating.clamp(MIN_RATING, MAX_RATING)
    }
}

/// (byte offset, bit shift, bit count, value added), read from a little-endian 16-bit window.
type Field = (usize, u32, u32, i64);

struct Layout {
    registered_position: Field,
    position_grades: [Field; POSITION_COUNT],
    abilities: [Field; ABILITY_COUNT],
    goalkeeping: [Field; GOALKEEPING_COUNT],
    weak_foot_accuracy: Field,
}

const EDIT_LAYOUT: Layout = Layout {
    registered_position: (0x21, 5, 4, 0),
    position_grades: [
        (0x29, 5, 2, 0), (0x29, 7, 2, 0), (0x2A, 1, 2, 0), (0x2A, 3, 2, 0), (0x2A, 5, 2, 0),
        (0x2A, 7, 2, 0), (0x2B, 1, 2, 0), (0x2B, 3, 2, 0), (0x2B, 5, 2, 0), (0x2E, 4, 2, 0),
        (0x2C, 0, 2, 0), (0x2C, 2, 2, 0), (0x2C, 4, 2, 0),
    ],
    abilities: [
        (0x0E, 0, 7, 0), (0x0E, 7, 7, 0), (0x28, 0, 7, 0), (0x10, 0, 7, 0), (0x10, 7, 7, 0),
        (0x11, 6, 7, 0), (0x12, 5, 7, 0), (0x25, 6, 7, 0), (0x14, 0, 7, 0), (0x14, 7, 7, 0),
        (0x15, 6, 7, 0), (0x16, 5, 7, 0), (0x2D, 5, 7, 0), (0x18, 0, 7, 0), (0x18, 7, 7, 0),
        (0x19, 6, 7, 0), (0x1A, 5, 7, 0), (0x24, 0, 7, 0), (0x1C, 0, 7, 0), (0x1C, 7, 7, 0),
    ],
    goalkeeping: [(0x1D, 6, 7, 0), (0x1E, 5, 7, 0), (0x24, 7, 7, 0), (0x2C, 6, 7, 0), (0x20, 0, 7, 0)],
    weak_foot_accuracy: (0x27, 6, 2, 1),
};

const PLAYERBIN_LAYOUT: Layout = Layout {
    registered_position: (0x36, 2, 4, 0),
    position_grades: [
        (0x2B, 6, 2, 0), (0x3A, 4, 2, 0), (0x27, 6, 2, 0), (0x3B, 2, 2, 0), (0x33, 6, 2, 0),
        (0x39, 0, 2, 0), (0x3A, 2, 2, 0), (0x39, 4, 2, 0), (0x3A, 0, 2, 0), (0x3B, 0, 2, 0),
        (0x3B, 4, 2, 0), (0x3B, 6, 2, 0), (0x3A, 6, 2, 0),
    ],
    abilities: [
        (0x2E, 2, 6, 40), (0x23, 1, 6, 40), (0x2C, 0, 6, 40), (0x34, 0, 6, 40), (0x20, 7, 6, 40),
        (0x32, 2, 6, 40), (0x31, 4, 6, 40), (0x24, 0, 6, 40), (0x1F, 2, 6, 40), (0x29, 4, 6, 40),
        (0x26, 2, 6, 40), (0x2B, 0, 6, 40), (0x2C, 6, 6, 40), (0x24, 6, 6, 40), (0x30, 6, 6, 40),
        (0x2F, 0, 6, 40), (0x2A, 2, 6, 40), (0x22, 3, 6, 40), (0x27, 0, 6, 40), (0x30, 0, 6, 40),
    ],
    goalkeeping: [(0x28, 6, 6, 40), (0x2D, 4, 6, 40), (0x21, 5, 6, 40), (0x28, 0, 6, 40), (0x25, 4, 6, 40)],
    weak_foot_accuracy: (0x39, 6, 2, 1),
};

/// The first 25 bytes of a save's player record (`playerdb`). Matched field
/// by field against `Player.bin` on 26,876 players a career-start FL26 save
/// had not changed; a save 15 months later shows the age curve of growth.
const SAVE_LAYOUT: Layout = Layout {
    registered_position: (21, 3, 4, 0),
    position_grades: [
        (24, 4, 2, 0), (23, 5, 2, 0), (24, 0, 2, 0), (24, 2, 2, 0), (22, 5, 2, 0),
        (22, 7, 2, 0), (23, 1, 2, 0), (23, 3, 2, 0), (19, 6, 2, 0), (11, 6, 2, 0),
        (15, 6, 2, 0), (7, 6, 2, 0), (3, 6, 2, 0),
    ],
    abilities: [
        (0, 0, 6, 40), (3, 0, 6, 40), (2, 2, 6, 40), (19, 0, 6, 40), (4, 6, 6, 40),
        (5, 4, 6, 40), (4, 0, 6, 40), (6, 2, 6, 40), (8, 0, 6, 40), (8, 6, 6, 40),
        (12, 6, 6, 40), (16, 0, 6, 40), (15, 0, 6, 40), (16, 6, 6, 40), (13, 4, 6, 40),
        (14, 2, 6, 40), (17, 4, 6, 40), (0, 6, 6, 40), (7, 0, 6, 40), (20, 0, 6, 40),
    ],
    goalkeeping: [(1, 4, 6, 40), (9, 4, 6, 40), (10, 2, 6, 40), (11, 0, 6, 40), (12, 0, 6, 40)],
    weak_foot_accuracy: (24, 6, 2, 1),
};
/// Age in years (it goes up by one each season).
const SAVE_AGE: Field = (18, 2, 6, 0);

fn read_field(data: &[u8], base: usize, (offset, shift, bits, add): Field) -> i64 {
    let window = u16::from_le_bytes([data[base + offset], data[base + offset + 1]]) as u32;
    ((window >> shift) & ((1 << bits) - 1)) as i64 + add
}

fn decode(data: &[u8], base: usize, layout: &Layout) -> Option<PlayerAbilities> {
    let registered_position = read_field(data, base, layout.registered_position) as usize;
    if registered_position >= POSITION_COUNT {
        return None;
    }
    Some(PlayerAbilities {
        registered_position,
        position_grades: layout.position_grades.map(|f| read_field(data, base, f) as usize),
        abilities: layout.abilities.map(|f| read_field(data, base, f)),
        goalkeeping: layout.goalkeeping.map(|f| read_field(data, base, f)),
        weak_foot_accuracy: read_field(data, base, layout.weak_foot_accuracy),
    })
}

/// Decode an EDIT `data.dat` player entry; `None` when the position is invalid.
pub fn decode_edit_player(data: &[u8], entry_offset: usize) -> Option<PlayerAbilities> {
    decode(data, entry_offset, &EDIT_LAYOUT)
}

/// Decode a `Player.bin` record; `None` when the position is invalid.
pub fn decode_playerbin_record(data: &[u8], record_offset: usize) -> Option<PlayerAbilities> {
    decode(data, record_offset, &PLAYERBIN_LAYOUT)
}

/// Decode the stats at the start of a save's player record.
pub fn decode_save_record(record: &[u8]) -> Option<PlayerAbilities> {
    if record.len() < 26 {
        return None;
    }
    decode(record, 0, &SAVE_LAYOUT)
}

/// Current age from a save's player record; `None` when it looks unset.
pub fn save_record_age(record: &[u8]) -> Option<u32> {
    let age = read_field(record.get(..26)?, 0, SAVE_AGE) as u32;
    (14..=60).contains(&age).then_some(age)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(record: &mut [u8], (offset, shift, bits, add): Field, value: i64) {
        let mut window = u16::from_le_bytes([record[offset], record[offset + 1]]) as u32;
        let mask = ((1u32 << bits) - 1) << shift;
        window = (window & !mask) | ((((value - add) as u32) << shift) & mask);
        record[offset..offset + 2].copy_from_slice(&(window as u16).to_le_bytes());
    }

    fn save_record(position: usize, stat: i64) -> Vec<u8> {
        let mut record = vec![0u8; 156];
        put(&mut record, SAVE_LAYOUT.registered_position, position as i64);
        for (i, field) in SAVE_LAYOUT.abilities.into_iter().enumerate() {
            put(&mut record, field, stat + i as i64 % 3);
        }
        for field in SAVE_LAYOUT.goalkeeping {
            put(&mut record, field, 45);
        }
        put(&mut record, SAVE_LAYOUT.position_grades[position], 2);
        put(&mut record, SAVE_LAYOUT.position_grades[9], 1);
        put(&mut record, SAVE_LAYOUT.weak_foot_accuracy, 3);
        put(&mut record, SAVE_AGE, 27);
        record
    }

    #[test]
    fn save_record_fields_do_not_overlap() {
        let record = save_record(12, 70);
        let p = decode_save_record(&record).unwrap();
        assert_eq!(p.registered_position, 12);
        assert_eq!(p.abilities, std::array::from_fn(|i| 70 + i as i64 % 3));
        assert_eq!(p.goalkeeping, [45; GOALKEEPING_COUNT]);
        assert_eq!(p.position_grades[12], 2);
        assert_eq!(p.position_grades[9], 1);
        assert_eq!(p.position_grades.iter().filter(|&&g| g != 0).count(), 2);
        assert_eq!(p.weak_foot_accuracy, 3);
        assert_eq!(save_record_age(&record), Some(27));
    }

    #[test]
    fn rating_is_capped_at_99() {
        let p = decode_save_record(&save_record(12, 97)).unwrap();
        assert_eq!(p.overall(), 99);
        assert!(p.position_rating(9) <= 99);
    }

    #[test]
    fn rating_rounds_like_the_game() {
        // CF at 70/71/72: the weighted sum is an exact number of hundredths.
        let p = decode_save_record(&save_record(12, 70)).unwrap();
        let weighted: i64 = p.abilities.iter().zip(ABILITY_WEIGHTS[12]).map(|(v, w)| (v - 25) * w).sum::<i64>()
            + 2 * WEAK_FOOT_ACCURACY_WEIGHTS[12];
        let base = (weighted + 50) / 100 + POSITION_BONUS[12][REGISTERED_GRADE];
        let total = 45 + 45 + p.abilities.iter().sum::<i64>();
        let curve = AVERAGE_CURVE[((total * 100 / 22 + 50) / 100 - 40) as usize];
        assert_eq!(p.overall(), (base * 60 + curve * 40 + 50) / 100);
    }
}
