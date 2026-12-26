//! egui front-end: transfers, squad contracts, budget and league results for an ongoing Master League save.

use std::any::Any;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, RichText, Theme, vec2};
use egui_extras::{Column, TableBuilder};
use boardroom::contracts::{Contract, Date};
use boardroom::{deals, export};
use boardroom::league::{Fixture, MAX_GOALS, Record};
use boardroom::masterleague::{BACKUP_DIR, LeagueView, LoanRequest, MasterLeague, Player, Source, TransferRequest, fmt_int};
use boardroom::players::{PlayerCatalog, PlayerInfo};
use boardroom::rating::POSITION_NAMES;
use boardroom::{Error, live, update};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::theme::{self, Glyph, Tone};

/// Built-in ID/name lists, the fallback under the game folder and EDIT file.
const FL26_NAMES: &str = include_str!("../data/FL2622wc_players.txt");
const FL27_NAMES: &str = include_str!("../data/FL2710_players.txt");
const SETTINGS_FILE: &str = ".boardroom.json";
/// Display currencies use the game's own conversion factors (EUR is the stored base).
const CURRENCIES: [(&str, f64); 5] = [("EUR €", 1.0), ("GBP £", 0.9), ("CHF", 1.1), ("BRL R$", 4.3), ("JPY ¥", 125.0)];
/// Full OVR and age ranges of the search filters; a full range filters nothing.
const OVR_RANGE: (i64, i64) = (40, 99);
const AGE_RANGE: (i64, i64) = (15, 50);
/// Contracts ending within this many months count as expiring.
const EXPIRING_MONTHS: u32 = 12;

/// Text of an optional value; empty when missing.
fn opt<T: ToString>(value: Option<T>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

/// `yyyy-mm-dd`, which spreadsheets read as a date.
fn iso(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

/// The first `day`/`month` on or after `after`.
fn next_on(after: Date, month: u8, day: u8) -> Date {
    Date::new(after.year, month, day).filter(|d| *d >= after).or_else(|| Date::new(after.year + 1, month, day)).unwrap_or(after)
}

/// 30 June of the season a loan starting on `arrival` is for. In June that is
/// the season about to begin.
fn season_end(arrival: Date) -> Date {
    next_on(if arrival.month == 6 { Date { month: 7, day: 1, ..arrival } } else { arrival }, 6, 30)
}

/// Usual ends of a loan starting on `arrival`: half the season, only for a loan
/// that starts with it (June to September), and the season's end.
fn loan_ends(arrival: Date) -> Vec<(&'static str, Date)> {
    let half = (6..=9).contains(&arrival.month).then(|| ("31 Dec", next_on(arrival, 12, 31)));
    half.into_iter().chain([("30 Jun", season_end(arrival))]).collect()
}

/// The club of a player whose club isn't in the game, which calls it "OTHER",
/// with the end of his contract there.
fn outside_club(until: Date) -> String {
    format!("OTHER until {until}")
}

/// Arrival date of a deal agreed `today`, noting when it waits for the transfer window.
fn arrival_text(today: Date, wait_for_window: bool) -> String {
    let day = deals::arrival_date(today, wait_for_window);
    if day == today.next_day() {
        day.to_string()
    } else {
        format!("{day}, when the transfer window opens")
    }
}

/// What happens to the old file, for the questions before saving.
fn overwrite_note() -> String {
    format!("The old file is backed up to the {BACKUP_DIR} folder. Make sure the game is closed or on the main menu.")
}

fn normal(text: &str) -> String {
    // Most names, and a GigaPack list has 134,000 of them.
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(text.len());
    for c in text.nfkd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase) {
        // Letters that don't come apart into a plain one and a mark: Ødegaard is found as odegaard.
        let plain = match c {
            'ø' => "o",
            'ł' => "l",
            'đ' | 'ð' => "d",
            'ı' => "i",
            'ß' => "ss",
            'æ' => "ae",
            'œ' => "oe",
            'þ' => "th",
            '\u{2018}' | '\u{2019}' => "'",
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push_str(plain);
    }
    out
}

/// The highest amount the fields take. The game stores less than this in any currency.
const MAX_AMOUNT: f64 = 1e15;

/// `12,500,000`, `12.500.000`, `12.5m`, `12,5m`, `750k` -> integer (ties to
/// even, like the game tools). Refused when it could mean two amounts, like
/// `12,5` without m or k.
fn parse_amount(text: &str) -> Result<i64, ()> {
    let mut s: String = text.to_lowercase().split_whitespace().collect();
    let mut mult = 1.0;
    for (suffix, factor) in [("m", 1e6), ("k", 1e3)] {
        if let Some(rest) = s.strip_suffix(suffix) {
            s = rest.to_string();
            mult = factor;
            break;
        }
    }
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',') {
        return Err(());
    }
    let value = plain_number(&s, mult > 1.0).ok_or(())?.parse::<f64>().map_err(|_| ())? * mult;
    if value > MAX_AMOUNT { Err(()) } else { Ok(value.round_ties_even() as i64) }
}

/// `s` without thousands separators and with a dot as the decimal point.
/// People use commas and dots for either, so their place decides; `short`: an
/// m or k follows, and only such an amount needs decimals.
fn plain_number(s: &str, short: bool) -> Option<String> {
    let threes = |s: &str, mark: char| {
        let mut groups = s.split(mark).map(str::len);
        groups.next().is_some_and(|first| (1..=3).contains(&first)) && groups.all(|n| n == 3)
    };
    let Some(last) = s.rfind([',', '.']) else { return Some(s.to_string()) };
    let (whole, after) = (&s[..last], &s[last + 1..]);
    let decimals = |whole: &str| (!after.is_empty()).then(|| format!("{whole}.{after}"));
    match (s.matches(',').count(), s.matches('.').count()) {
        // With both, the last one is the decimal point.
        (1.., 1..) => {
            let group = if s[last..].starts_with(',') { '.' } else { ',' };
            threes(whole, group).then(|| decimals(&whole.replace(group, ""))).flatten()
        }
        // The app's own separator, also after a digit was deleted: `12,500,00`.
        (2.., _) => s.split(',').all(|group| !group.is_empty()).then(|| s.replace(',', "")),
        (_, 2..) => threes(s, '.').then(|| s.replace('.', "")),
        (1, _) if after.len() == 3 && !matches!(whole, "" | "0") => Some(format!("{whole}{after}")),
        _ if short => decimals(whole),
        (1, _) if after.len() > 3 => Some(format!("{whole}{after}")),
        (_, 1) if whole != "0" && threes(s, '.') => Some(format!("{whole}{after}")),
        _ => None,
    }
}

/// Like `parse_amount`, also below zero: the game can take a budget there.
fn parse_signed(text: &str) -> Result<i64, ()> {
    let text = text.trim();
    match text.strip_prefix(['-', '\u{2212}']) {
        Some(amount) => parse_amount(amount).map(|v| -v),
        None => parse_amount(text),
    }
}

/// `eur` in a currency with `rate` units per euro, as the fields show it.
fn in_currency(eur: i64, rate: f64) -> String {
    fmt_int((eur as f64 * rate).round_ties_even() as i64)
}

/// A typed amount after a change of currency; text that isn't an amount stays.
fn converted(text: &str, from_rate: f64, to_rate: f64) -> String {
    parse_signed(text).map_or_else(|()| text.to_string(), |v| fmt_int((v as f64 / from_rate * to_rate).round_ties_even() as i64))
}

/// A text field filled in from the save. What you type in it stays until the
/// save's own value changes.
#[derive(Default)]
struct Filled<T> {
    text: String,
    value: Option<T>,
}

impl<T: PartialEq> Filled<T> {
    fn update(&mut self, value: Option<T>, show: impl FnOnce(&T) -> String) {
        if self.value != value {
            self.text = value.as_ref().map(show).unwrap_or_default();
            self.value = value;
        }
    }
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

fn settings_path() -> Option<PathBuf> {
    // Tests never touch the settings of whoever runs them.
    home().filter(|_| !cfg!(test)).map(|h| h.join(SETTINGS_FILE))
}

#[derive(Serialize, Deserialize, Default)]
struct Settings {
    #[serde(default)]
    game_folder: Option<String>,
    #[serde(default)]
    currency: Option<String>,
    /// Last opened save, opened again on start.
    #[serde(default)]
    last_save: Option<String>,
    /// Managed club per save path.
    #[serde(default)]
    clubs: HashMap<String, usize>,
    /// Dark theme; light when off.
    #[serde(default)]
    dark: bool,
}

impl Settings {
    fn load() -> Self {
        settings_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn store(&self) {
        if let (Some(path), Ok(text)) = (settings_path(), serde_json::to_string_pretty(self)) {
            let _ = std::fs::write(path, text);
        }
    }
}

/// The EDIT file next to a save: its players, or why it can't be read.
type EditFile = Option<Result<PlayerCatalog, Error>>;

enum Job {
    Open(Result<(Box<MasterLeague>, EditFile), Error>),
    /// Loaded names and the file they came from.
    Names { from: NameSource, result: Result<(PlayerCatalog, String), Error> },
    Update(Result<Option<update::Release>, Error>),
    /// The new version's .exe.
    Downloaded(Result<Vec<u8>, Error>),
    /// Changes written into the running game; `count` = changes it covered,
    /// `deals` = the names of the transfers and loans in it, in order.
    Live { count: usize, deals: Vec<String>, result: Result<live::Report, Error> },
    /// What the game did with the deals at its day end.
    Deals(Result<DealOutcomes, Error>),
    /// Work started with `spawn` that broke off.
    Broken(Error),
}

/// What a panic said, for a message.
fn panic_error(reason: Box<dyn Any + Send>) -> Error {
    let text = reason.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| reason.downcast_ref::<String>().cloned());
    Error::new(format!("Boardroom ran into a problem ({}).", text.unwrap_or_else(|| "unknown error".into())))
}

/// Where updating to an offered release stands.
enum UpdateStep {
    Offered,
    /// Bytes received so far.
    Downloading(Arc<AtomicU64>),
    /// The new .exe, waiting until Boardroom can restart.
    Ready(Vec<u8>),
}

/// Per deal: its name and whether the game completed it (or why not).
type DealOutcomes = Vec<(String, Result<(), String>)>;

/// How long the app waits for the game's day end to complete armed deals.
const DEAL_WAIT: std::time::Duration = std::time::Duration::from_secs(3 * 3600);

/// Where a batch of player names came from; the game folder and an EDIT file are setup steps.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NameSource {
    GameFolder,
    Edit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Transfer,
    Squad,
    Budget,
    League,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceFilter {
    All,
    Mine,
    Club(usize),
    Others,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    In,
    Out,
    Ai,
}

struct ResultRow {
    source: Source,
    player: Player,
    info: PlayerInfo,
    club: String,
    /// He plays for a club outside the game, under contract until then.
    outside_until: Option<Date>,
    /// Yearly salary of a player at your club, as shown (`?` when unreadable).
    wage: String,
    wage_eur: Option<i64>,
}

/// Normal terms for a signing, as `suggest_terms` works them out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Terms {
    salary_eur: i64,
    /// The salary is the player's own in the save, not one of your squad's.
    own_salary: bool,
    /// Suggested release clause and, from a club, transfer fee: what your club
    /// asks for similar players. `None` when none of them has a clause.
    price_eur: Option<i64>,
    years: u16,
    /// Squad players the terms were taken from, and their OVR range.
    peers: usize,
    ovr_min: i64,
    ovr_max: i64,
}

/// Squad players a signing's terms are compared with.
const SUGGEST_PEERS: usize = 5;
/// Their salaries say something about his only when all are this close in OVR.
/// Against 442 transfers the game made itself, their median was typically off
/// by a factor of 1.2 up to here and 2.6 from 5 OVR on; the player's own
/// salary was off by 1.2 to 1.3 at any distance.
const SUGGEST_OVR_GAP: i64 = 2;

/// Normal terms for a player of `overall` at your club, from `squad`
/// (OVR, yearly salary, release clause; EUR, 0 = no clause): the median salary
/// and the median release clause (of those who have one) of the squad players
/// closest in OVR, and 3 years (2 from age 30, 1 from age 33). When they aren't
/// close (`SUGGEST_OVR_GAP`), the salary is `own_salary`, his own in the save,
/// if known. The save has no market value, so the clause also stands for the
/// fee. Amounts are rounded to two significant digits. `None` without squad
/// contracts.
fn suggest_terms(overall: i64, age: Option<u32>, own_salary: Option<i64>, squad: &[(i64, i64, i64)]) -> Option<Terms> {
    let mut peers = squad.to_vec();
    peers.sort_by_key(|&(o, ..)| ((o - overall).abs(), -o));
    peers.truncate(SUGGEST_PEERS);
    let close = peers.iter().all(|p| (p.0 - overall).abs() <= SUGGEST_OVR_GAP);
    let own_salary = own_salary.filter(|_| !close);
    let salary = median(peers.iter().map(|p| p.1).collect())?;
    let price = median(peers.iter().map(|p| p.2).filter(|&r| r > 0).collect());
    Some(Terms {
        salary_eur: round_amount(own_salary.unwrap_or(salary)),
        own_salary: own_salary.is_some(),
        price_eur: price.map(round_amount),
        years: match age {
            Some(a) if a >= 33 => 1,
            Some(a) if a >= 30 => 2,
            _ => 3,
        },
        peers: peers.len(),
        ovr_min: peers.iter().map(|p| p.0).min()?,
        ovr_max: peers.iter().map(|p| p.0).max()?,
    })
}

fn median(mut v: Vec<i64>) -> Option<i64> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

/// `eur` rounded to two significant digits (1,234,567 → 1,200,000).
fn round_amount(eur: i64) -> i64 {
    let mut step = 1;
    while eur / step >= 100 {
        step *= 10;
    }
    (eur + step / 2) / step * step
}

/// The budget tab's inputs: amounts in the hundreds of millions stay readable.
/// `min_size`, not only `desired_width`: inside a `Grid` the field otherwise
/// shrinks to its text.
fn budget_field(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .font(egui::FontId::proportional(18.0))
        .margin(egui::Margin::symmetric(10, 8))
        .desired_width(320.0)
        .min_size(egui::vec2(320.0, 0.0))
}

fn tone_label(ui: &mut egui::Ui, (tone, text): (Tone, String)) {
    ui.label(RichText::new(text).color(theme::tone_color(ui, tone)));
}

/// A form's main button, with a note while something typed isn't in the
/// changes yet: saving wouldn't include it.
fn apply_button(ui: &mut egui::Ui, text: &str, enabled: bool, edited: bool) -> bool {
    ui.horizontal(|ui| {
        let clicked = ui.add_enabled(enabled && edited, theme::primary_button(ui, text)).clicked();
        if edited {
            theme::chip(ui, Tone::Warn, "Not applied yet");
        }
        clicked
    })
    .inner
}

/// Where a squad-tab player is: in your squad, or on loan.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Whereabouts {
    Squad,
    /// In your squad on loan; his contract is with `from`.
    LoanedIn { from: Option<usize>, until: Option<Date> },
    /// Under contract with you, playing for `at` on loan.
    LoanedOut { at: Option<usize>, until: Option<Date> },
}

/// What the player lists can be sorted by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Age,
    Overall,
    Club,
    Salary,
    End,
}

/// Order of a player list; `down` = highest first.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Order {
    by: SortBy,
    down: bool,
}

impl Order {
    /// After a click on the title of the `by` column: the best and the best
    /// paid come first, a second click turns the order around.
    fn clicked(self, by: SortBy) -> Order {
        let down = if self.by == by { !self.down } else { matches!(by, SortBy::Overall | SortBy::Salary) };
        Order { by, down }
    }

    /// Whether this is the `by` column's order, and then its direction.
    fn of(self, by: SortBy) -> Option<bool> {
        (self.by == by).then_some(self.down)
    }
}

/// Sorts by a number. Rows without one come last in both directions, and rows
/// with the same number keep their order.
fn sort_by_number<T>(rows: &mut [T], down: bool, number: impl Fn(&T) -> Option<i64>) {
    rows.sort_by_key(|r| number(r).map_or((true, 0), |n| (false, if down { -n } else { n })));
}

/// Sorts by a text, ignoring case and accents.
fn sort_by_text<T>(rows: &mut [T], down: bool, text: impl Fn(&T) -> &str) {
    if down {
        rows.sort_by_cached_key(|r| Reverse(normal(text(r))));
    } else {
        rows.sort_by_cached_key(|r| normal(text(r)));
    }
}

/// Header of a table that can be sorted: its titles, with what they sort by.
/// Returns the new order after a click.
fn sort_header(header: &mut egui_extras::TableRow<'_, '_>, order: Order, titles: &[(&str, Option<SortBy>)]) -> Option<Order> {
    let mut picked = None;
    for (title, by) in titles {
        let Some(by) = by else {
            header.col(|ui| {
                ui.strong(*title);
            });
            continue;
        };
        let (_, cell) = header.col(|ui| theme::sort_title(ui, title, order.of(*by)));
        if cell.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Click to sort by this column").clicked() {
            picked = Some(order.clicked(*by));
        }
    }
    picked
}

/// Which rows the squad table shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SquadView {
    All,
    Squad,
    LoanedIn,
    LoanedOut,
}

impl SquadView {
    const ALL: [(SquadView, &'static str); 4] = [
        (SquadView::All, "Everyone"),
        (SquadView::Squad, "In the squad"),
        (SquadView::LoanedIn, "Loaned in"),
        (SquadView::LoanedOut, "Loaned out"),
    ];

    fn shows(self, w: Whereabouts) -> bool {
        match self {
            SquadView::All => true,
            SquadView::Squad => !matches!(w, Whereabouts::LoanedOut { .. }),
            SquadView::LoanedIn => matches!(w, Whereabouts::LoanedIn { .. }),
            SquadView::LoanedOut => matches!(w, Whereabouts::LoanedOut { .. }),
        }
    }
}

struct SquadRow {
    player: Player,
    info: PlayerInfo,
    contract: Option<Contract>,
    months_left: Option<u32>,
    whereabouts: Whereabouts,
    /// Status column text, e.g. "Loaned out to Club 7 until 30-06-2026".
    status: String,
}

#[derive(Clone)]
struct FixtureRow {
    fixture: Fixture,
    home: String,
    away: String,
    /// Score, or "–" before the match.
    score: String,
    /// W, D or L for the managed club; empty before the match.
    result: &'static str,
}

struct TableRow {
    mine: bool,
    position: u32,
    club: String,
    record: Record,
}

/// The "League results" tab's data, with club names looked up once.
struct LeagueTab {
    name: String,
    club: u32,
    fixtures: Vec<FixtureRow>,
    table: Vec<TableRow>,
}

impl LeagueTab {
    fn new(game: &MasterLeague, view: LeagueView) -> Self {
        let fixtures = view
            .fixtures
            .into_iter()
            .map(|f| {
                let (ours, theirs) = f.goals_of(view.club);
                let result = match (f.played, ours.cmp(&theirs)) {
                    (false, _) => "",
                    (true, std::cmp::Ordering::Greater) => "W",
                    (true, std::cmp::Ordering::Equal) => "D",
                    (true, std::cmp::Ordering::Less) => "L",
                };
                FixtureRow {
                    home: game.club_name(f.home),
                    away: game.club_name(f.away),
                    score: if f.played { format!("{}–{}", f.home_goals, f.away_goals) } else { "–".into() },
                    result,
                    fixture: f,
                }
            })
            .collect();
        let table = view
            .standings
            .into_iter()
            .map(|s| TableRow { mine: s.club == view.club, position: s.position, club: game.club_name(s.club), record: s.record })
            .collect();
        LeagueTab { name: view.name, club: view.club, fixtures, table }
    }
}

/// Asks for a `.csv` path and writes `rows` there; returns the path written.
fn export_csv(title: &str, file_name: &str, rows: Vec<Vec<String>>) -> Result<Option<PathBuf>, Error> {
    let Some(path) = FileDialog::new().set_title(title).set_file_name(file_name).add_filter("CSV", &["csv"]).save_file() else {
        return Ok(None);
    };
    std::fs::write(&path, export::csv(rows)).map_err(|e| Error::new(format!("Couldn't write the file: {e}")))?;
    Ok(Some(path))
}

/// Whether the window is so low that the fixed parts must give way: a Full HD
/// laptop at 150% scaling leaves it about 640 points.
fn is_low(ui: &egui::Ui) -> bool {
    ui.ctx().content_rect().height() < 780.0
}

/// Room for the rows of a form down to its main button, also when one wraps.
const FORM_ROOM: f32 = 200.0;

/// A form under a table. When there isn't room for both, the form scrolls and
/// the table keeps a few rows. `form` is told when its main button could be out
/// of sight in its usual place (`tight`), and then puts it in the first row.
fn form_panel(ui: &mut egui::Ui, id: &'static str, form: impl FnOnce(&mut egui::Ui, bool)) {
    // The table's header with three rows, and the margins around the form.
    let room = (ui.available_height() - 138.0 - 42.0).max(80.0);
    egui::Panel::bottom(id).frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 6))).show(ui, |ui| {
        theme::card(ui, |ui| {
            show_scroll_bar(ui);
            // Without the minimum it would never outgrow the panel's last height.
            egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(room)
                .min_scrolled_height(room)
                .show(ui, |ui| form(ui, room < FORM_ROOM))
        })
    });
}

/// Keeps the bar of the next scroll area in sight when there is more in it.
/// By default it only shows under the mouse, and the rest looks missing.
fn show_scroll_bar(ui: &mut egui::Ui) {
    ui.spacing_mut().scroll.floating = false;
}

/// The first row of a form: what it is about, and at its end `button`.
fn form_title(ui: &mut egui::Ui, about: impl FnOnce(&mut egui::Ui), button: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
    egui::Sides::new().shrink_left().truncate().show(ui, about, button).1
}

fn table<'a>(ui: &'a mut egui::Ui, id: &str) -> TableBuilder<'a> {
    TableBuilder::new(ui)
        .id_salt(id)
        .striped(true)
        // By default it goes on under the form when there is little room.
        .min_scrolled_height(0.0)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
}

/// The column that takes the width the others leave. A movable one would keep
/// its first width, and the last columns would be cut off in a smaller window.
fn filling_column(min: f32) -> Column {
    Column::remainder().at_least(min).clip(true).resizable(false)
}

/// The room a form leaves for its table, which scrolls sideways when it is wider.
fn table_panel(ui: &mut egui::Ui, table: impl FnOnce(&mut egui::Ui)) {
    egui::CentralPanel::default().show(ui, |ui| {
        // The rows' background reaches a little beyond their text.
        egui::ScrollArea::horizontal().content_margin(egui::Margin::symmetric(5, 0)).show(ui, table);
    });
}

/// A table whose rows and titles can be clicked.
fn clickable_table<'a>(ui: &'a mut egui::Ui, id: &str) -> TableBuilder<'a> {
    // Text that can be selected takes the click: one on a player's name would do nothing.
    ui.style_mut().interaction.selectable_labels = false;
    table(ui, id).resizable(true).sense(egui::Sense::click())
}

fn error_dialog(title: &str, message: &str) {
    MessageDialog::new().set_level(MessageLevel::Error).set_title(title).set_description(message).show();
}

fn ask(title: &str, message: &str, buttons: MessageButtons) -> MessageDialogResult {
    MessageDialog::new().set_level(MessageLevel::Warning).set_title(title).set_description(message).set_buttons(buttons).show()
}

fn confirm(title: &str, message: &str) -> bool {
    ask(title, message, MessageButtons::YesNo) == MessageDialogResult::Yes
}

/// Combobox with a filter box; returns the picked value when the selection changes.
fn search_combo<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    width: f32,
    selected_text: &str,
    filter: &mut String,
    items: &[(String, T)],
) -> Option<T> {
    let mut picked = None;
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(selected_text)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, |ui| {
            ui.add(egui::TextEdit::singleline(filter).hint_text("Search").desired_width(width - 20.0)).request_focus();
            let q = normal(filter);
            // Only the visible rows are laid out: a Mod Studio world lists thousands of clubs.
            let shown: Vec<&(String, T)> = items.iter().filter(|(l, _)| q.is_empty() || normal(l).contains(&q)).collect();
            if let Some((_, first)) = shown.first()
                && !q.is_empty()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
            {
                picked = Some(*first);
                ui.close();
            }
            let row_height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical().max_height(320.0).show_rows(ui, row_height, shown.len(), |ui, rows| {
                for (label, value) in &shown[rows] {
                    if ui.selectable_label(label == selected_text, label).clicked() {
                        picked = Some(*value);
                        ui.close();
                    }
                }
            });
        });
    if picked.is_some() {
        filter.clear();
    }
    picked
}

pub struct App {
    game: Option<MasterLeague>,
    catalog: PlayerCatalog,
    settings: Settings,
    tx: Sender<Job>,
    rx: Receiver<Job>,
    /// Background work that must finish before the next change.
    busy: usize,
    /// An update check is running; true when you asked for it.
    checking: Option<bool>,
    /// Changes are being written into the running game.
    live_busy: bool,
    /// Deals in the running game are being waited for.
    watching_deals: usize,
    status: String,
    /// There are changes that are neither in a file nor in the running game.
    unsaved: bool,
    /// The save file changed since it was opened: the game saved it, probably.
    newer_file: bool,
    tab: Tab,
    /// Setup screen (save, club, names) shown instead of the tabs.
    setup: bool,
    /// Leave setup by itself once the remembered save and game folder (with
    /// the EDIT file next to the save) are loaded again (start with an earlier
    /// setup only).
    setup_auto: bool,
    /// Names, positions, ages and OVR from the game folder.
    game_names: Option<PlayerCatalog>,
    /// EDIT file (name, players) next to the save or picked by hand; its
    /// edited players win over the game folder.
    edit_names: Option<(String, PlayerCatalog)>,
    /// Why the EDIT file can't be read; you can go on without it then.
    edit_error: Option<String>,
    currency: usize,
    // club pickers
    club_items: Vec<(String, usize)>,
    my_club_filter: String,
    club_info: String,
    // transfer tab
    query: String,
    source: SourceFilter,
    source_filter: String,
    position: Option<&'static str>,
    ovr: (i64, i64),
    age: (i64, i64),
    results: Vec<ResultRow>,
    results_order: Order,
    results_dirty: bool,
    /// List players of clubs outside the game ("OTHER") too.
    show_outside: bool,
    /// How many of them match the search and filters, listed or not.
    outside_count: usize,
    selected: Option<(Source, Player)>,
    dest: Option<usize>,
    dest_filter: String,
    fee: String,
    salary: String,
    /// Release clause of a signing; empty = none.
    release: String,
    /// Where the prefilled salary, end and release clause came from.
    suggestion: Option<Terms>,
    end_year: u16,
    end_month: u8,
    end_day: u8,
    loan: bool,
    loan_end: (u16, u8, u8),
    wait_window: bool,
    // squad tab
    squad: Vec<SquadRow>,
    squad_order: Order,
    squad_selected: Option<Player>,
    expiring_only: bool,
    squad_query: String,
    squad_view: SquadView,
    renew_salary: String,
    renew_end: (u16, u8, u8),
    /// Release clause of the renewed contract; empty = none.
    renew_release: String,
    compensation: String,
    release_use_tb: bool,
    // budget tab
    tb: Filled<i64>,
    /// What is left of the salary budget, as the game shows it.
    sb: Filled<i64>,
    manager: Filled<String>,
    /// Clubs that leave players out of their squad list; `None` = count again.
    order_issues: Option<usize>,
    // league tab: `None` until a club is chosen, the error text when unreadable
    league: Option<Result<LeagueTab, String>>,
    league_dirty: bool,
    /// Match index of the selected played match.
    league_selected: Option<usize>,
    /// (your goals, opponent's goals)
    win_score: (u8, u8),
    // updates
    update: Option<(update::Release, UpdateStep)>,
    logo: egui::TextureHandle,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut app = App::with(&cc.egui_ctx, Settings::load());
        cc.egui_ctx.set_theme(if app.settings.dark { Theme::Dark } else { Theme::Light });
        if let Some(folder) = app.settings.game_folder.clone().filter(|f| Path::new(f).is_dir()) {
            app.load_game_folder(&cc.egui_ctx, PathBuf::from(folder));
        }
        app.check_updates(&cc.egui_ctx, false);
        let remembered = app.settings.last_save.clone().map(PathBuf::from).filter(|p| p.is_file());
        if let Some(path) = std::env::args_os().nth(1).map(PathBuf::from).filter(|p| p.is_file()).or(remembered) {
            app.open_path(&cc.egui_ctx, path);
        }
        app
    }

    /// The app before anything is loaded.
    fn with(ctx: &egui::Context, settings: Settings) -> Self {
        let (tx, rx) = channel();
        let currency = settings
            .currency
            .as_deref()
            .and_then(|c| CURRENCIES.iter().position(|(n, _)| *n == c))
            .unwrap_or(0);
        // Paths remembered from an earlier setup: everything loads again and
        // the tabs open by themselves.
        let setup_auto = settings.last_save.is_some();
        let catalog = bundled_names(false);
        App {
            game: None,
            catalog,
            settings,
            tx,
            rx,
            busy: 0,
            checking: None,
            live_busy: false,
            watching_deals: 0,
            status: String::new(),
            unsaved: false,
            newer_file: false,
            tab: Tab::Transfer,
            setup: true,
            setup_auto,
            game_names: None,
            edit_names: None,
            edit_error: None,
            currency,
            club_items: Vec::new(),
            my_club_filter: String::new(),
            club_info: String::new(),
            query: String::new(),
            source: SourceFilter::All,
            source_filter: String::new(),
            position: None,
            ovr: OVR_RANGE,
            age: AGE_RANGE,
            results: Vec::new(),
            results_order: Order { by: SortBy::Name, down: false },
            results_dirty: true,
            show_outside: false,
            outside_count: 0,
            selected: None,
            dest: None,
            dest_filter: String::new(),
            fee: String::new(),
            salary: String::new(),
            release: String::new(),
            suggestion: None,
            end_year: 2029,
            end_month: 6,
            end_day: 30,
            loan: false,
            loan_end: (2026, 6, 30),
            wait_window: true,
            squad: Vec::new(),
            squad_order: Order { by: SortBy::End, down: false },
            squad_selected: None,
            expiring_only: false,
            squad_query: String::new(),
            squad_view: SquadView::All,
            renew_salary: String::new(),
            renew_end: (2029, 6, 30),
            renew_release: String::new(),
            compensation: String::new(),
            release_use_tb: true,
            tb: Filled::default(),
            sb: Filled::default(),
            manager: Filled::default(),
            order_issues: None,
            league: None,
            league_dirty: true,
            league_selected: None,
            win_score: (1, 0),
            update: None,
            logo: logo_texture(ctx),
        }
    }

    // --- background jobs ----------------------------------------------------
    /// Runs `work` in the background and answers with its job, or with
    /// `broken` when it panics: something always waits for the answer.
    fn background(&self, ctx: &egui::Context, broken: fn(Error) -> Job, work: impl FnOnce() -> Job + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|reason| broken(panic_error(reason))));
            ctx.request_repaint();
        });
    }

    /// Background work during which nothing can be changed (`busy`).
    fn spawn(&mut self, ctx: &egui::Context, work: impl FnOnce() -> Job + Send + 'static) {
        self.busy += 1;
        self.background(ctx, Job::Broken, work);
    }

    fn poll_jobs(&mut self, ctx: &egui::Context) {
        while let Ok(job) = self.rx.try_recv() {
            match job {
                Job::Open(result) => {
                    self.busy -= 1;
                    match result {
                        Ok((game, edit)) => self.opened(*game, edit),
                        Err(e) => self.fail("Couldn't open the save", &e),
                    }
                }
                Job::Names { from, result } => {
                    self.busy -= 1;
                    match result {
                        Ok((catalog, source)) => {
                            match from {
                                // Remembered only now, so a wrong folder isn't tried again at every start.
                                NameSource::GameFolder => {
                                    self.game_names = Some(catalog);
                                    self.settings.game_folder = Some(source);
                                    self.settings.store();
                                }
                                NameSource::Edit => (self.edit_names, self.edit_error) = (Some((source, catalog)), None),
                            }
                            self.rebuild_names();
                        }
                        Err(e) => {
                            if from == NameSource::Edit && self.edit_names.is_none() {
                                self.edit_error = Some(e.to_string());
                            }
                            self.fail("Couldn't load player names", &e);
                        }
                    }
                }
                Job::Update(result) => {
                    let manual = self.checking.take().unwrap_or(false);
                    match result {
                        Ok(Some(release)) => {
                            // Not over an update that is already on its way.
                            if self.can_offer_update() {
                                self.status = format!("New version {} available.", release.tag());
                                self.update = Some((release, UpdateStep::Offered));
                            }
                        }
                        Ok(None) if manual => {
                            self.status = format!("You have the latest version (v{}).", update::CURRENT_VERSION);
                        }
                        Err(e) if manual => self.fail("Check for updates", &e),
                        _ => {}
                    }
                }
                Job::Downloaded(result) => {
                    let Some((_, step)) = &mut self.update else { continue };
                    match result {
                        Ok(exe) => {
                            *step = UpdateStep::Ready(exe);
                            if self.restart_blocker().is_none() {
                                self.install_update(ctx);
                            }
                        }
                        Err(e) => {
                            *step = UpdateStep::Offered;
                            self.fail("Couldn't update", &e);
                        }
                    }
                }
                Job::Live { count, deals, result } => {
                    self.busy -= 1;
                    self.live_busy = false;
                    match result {
                        Ok(report) => {
                            if let Some(game) = self.game.as_mut() {
                                game.mark_written_to_game(count);
                            }
                            self.unsaved = false;
                            self.status = "Written into the running game. Save in the game to keep it.".into();
                            let mut done = Vec::new();
                            if report.flat_copies > 0 {
                                done.push("budget or manager name".to_string());
                            }
                            if report.renewals > 0 {
                                done.push(format!("{} contract renewal(s)", report.renewals));
                            }
                            let answered = match report.requests_answered {
                                0 => String::new(),
                                n => format!(" {n} of them also accepted the game's renewal request, like Accept Terms does."),
                            };
                            let mut text = if done.is_empty() {
                                String::new()
                            } else {
                                format!("The game now has the new {}.{answered}\n\n", done.join(" and "))
                            };
                            if !report.deal_slots.is_empty() {
                                text += &format!(
                                    "{} transfer(s) or loan(s) agreed. Go back to the game and advance one day. The \
                                     game completes them at the end of that day, or on their arrival date, and \
                                     Boardroom tells you when it's done.\n\n",
                                    report.deal_slots.len()
                                );
                                self.status = "Advance one day in the game to complete the deals.".into();
                                self.watch_deals(ctx, report.deal_slots, deals);
                            }
                            text += "Check the changes in the game, then save there as usual. You don't need to save \
                                     here too.";
                            MessageDialog::new().set_title("Written into the game").set_description(text).show();
                        }
                        Err(e) => self.fail("Couldn't write into the running game", &e),
                    }
                }
                Job::Deals(result) => {
                    self.watching_deals -= 1;
                    match result {
                        Ok(outcomes) => {
                            let failed: Vec<String> = outcomes
                                .iter()
                                .filter_map(|(name, r)| r.as_ref().err().map(|e| format!("{name} ({e})")))
                                .collect();
                            if failed.is_empty() {
                                self.status = format!("The game completed {} deal(s). Save in the game.", outcomes.len());
                                MessageDialog::new()
                                    .set_title("Deals completed")
                                    .set_description(format!(
                                        "The game completed {} transfer(s) or loan(s). Check them in the game, then \
                                         save there.",
                                        outcomes.len()
                                    ))
                                    .show();
                            } else {
                                self.fail(
                                    "Deals not completed",
                                    &Error::new(format!(
                                        "These deals were not completed.\n{}\n\nDon't save in the game. Load your last \
                                         save there and open it here again.",
                                        failed.join("\n")
                                    )),
                                );
                            }
                        }
                        Err(e) => self.fail("Deals in the running game", &e),
                    }
                }
                Job::Broken(e) => {
                    self.busy -= 1;
                    let note = if std::mem::take(&mut self.live_busy) {
                        "Don't save in the game. Load your last save there."
                    } else {
                        "Nothing was changed. Try again."
                    };
                    self.fail("Something went wrong", &Error::new(format!("{e} {note}")));
                }
            }
        }
    }

    fn fail(&mut self, title: &str, e: &Error) {
        self.status = e.to_string();
        error_dialog(title, &e.to_string());
    }

    /// No update is being downloaded or waiting for a restart.
    fn can_offer_update(&self) -> bool {
        matches!(self.update, None | Some((_, UpdateStep::Offered)))
    }

    fn check_updates(&mut self, ctx: &egui::Context, manual: bool) {
        if !self.can_offer_update() {
            return;
        }
        match &mut self.checking {
            Some(asked) => *asked |= manual,
            None => {
                self.checking = Some(manual);
                self.background(ctx, |e| Job::Update(Err(e)), || Job::Update(update::check()));
            }
        }
    }

    fn download_update(&mut self, ctx: &egui::Context) {
        let Some((release, step)) = &mut self.update else { return };
        let done = Arc::new(AtomicU64::new(0));
        *step = UpdateStep::Downloading(done.clone());
        let (release, progress) = (release.clone(), ctx.clone());
        self.background(ctx, |e| Job::Downloaded(Err(e)), move || {
            Job::Downloaded(update::download(&release, &done, || progress.request_repaint()))
        });
    }

    /// Why Boardroom can't restart right now without losing something.
    fn restart_blocker(&self) -> Option<&'static str> {
        if self.live_busy || self.watching_deals > 0 {
            Some("Boardroom is still waiting for the running game.")
        } else if self.unsaved {
            Some("Save or cancel your changes first.")
        } else if self.busy > 0 {
            Some("Boardroom is still loading.")
        } else {
            None
        }
    }

    /// Put the downloaded version in place, start it and close this one.
    fn install_update(&mut self, ctx: &egui::Context) {
        let Some((_, step @ UpdateStep::Ready(_))) = &mut self.update else { return };
        let UpdateStep::Ready(exe) = std::mem::replace(step, UpdateStep::Offered) else { return };
        let result = std::env::current_exe()
            .map_err(|e| Error::new(format!("Couldn't find Boardroom's own file ({e}).")))
            .and_then(|path| update::install(&exe, &path).map(|()| path))
            .and_then(|path| {
                crate::start_new_version(&path)
                    .map_err(|e| Error::new(format!("The new version is in place but didn't start ({e}). Open Boardroom again.")))
            });
        match result {
            Ok(()) => {
                self.update = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.fail("Couldn't update", &e),
        }
    }

    fn load_game_folder(&mut self, ctx: &egui::Context, folder: PathBuf) {
        self.status.clear();
        self.spawn(ctx, move || {
            let mut catalog = PlayerCatalog::default();
            let result = catalog.load_game_folder(&folder).map(|_| (catalog, folder.display().to_string()));
            Job::Names { from: NameSource::GameFolder, result }
        });
    }

    // --- money helpers --------------------------------------------------------
    fn rate(&self) -> f64 {
        CURRENCIES[self.currency].1
    }

    fn to_display(&self, eur: i64) -> String {
        in_currency(eur, self.rate())
    }

    fn to_eur(&self, amount: i64) -> i64 {
        (amount as f64 / self.rate()).round_ties_even() as i64
    }

    fn from_display(&self, text: &str) -> Result<i64, ()> {
        Ok(self.to_eur(parse_amount(text)?))
    }

    /// An optional amount: empty = none (0).
    fn optional_amount(&self, text: &str) -> Result<i64, ()> {
        if text.trim().is_empty() { Ok(0) } else { self.from_display(text) }
    }

    /// The typed amounts in the new currency, after one with `before` units per euro.
    fn convert_amounts(&mut self, before: f64) {
        let now = self.rate();
        for text in [
            &mut self.fee,
            &mut self.salary,
            &mut self.release,
            &mut self.renew_salary,
            &mut self.renew_release,
            &mut self.compensation,
            &mut self.tb.text,
            &mut self.sb.text,
        ] {
            *text = converted(text, before, now);
        }
    }

    // --- save file ------------------------------------------------------------
    fn open_save(&mut self, ctx: &egui::Context) {
        if let Some(path) = FileDialog::new().set_title("Choose a Master League save").pick_file() {
            self.open_path(ctx, path);
        }
    }

    fn open_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.unsaved && !confirm("Unsaved changes", "Discard your changes and open the save?") {
            return;
        }
        self.spawn(ctx, move || {
            Job::Open(MasterLeague::open(&path).map(|game| {
                let edit = path.parent().map(|p| p.join("EDIT00000000")).filter(|p| p.exists()).map(|p| {
                    let mut catalog = PlayerCatalog::default();
                    catalog.load_edit(&p).map(|_| catalog)
                });
                (Box::new(game), edit)
            }))
        });
    }

    fn opened(&mut self, game: MasterLeague, edit: EditFile) {
        let mut msg = String::from("Save opened");
        // The EDIT file sits next to the save; only when it doesn't, or can't be read, does setup ask for it.
        let (edit, edit_error) = edit.transpose().map_or_else(|e| (None, Some(e.to_string())), |edit| (edit, None));
        self.edit_names = edit.map(|catalog| ("EDIT00000000".to_string(), catalog));
        self.edit_error = edit_error;
        let warnings: Vec<String> =
            [&game.finance_error, &game.manager_error, &game.players_error].into_iter().flatten().map(|e| e.to_string()).collect();
        let mut items: Vec<(String, usize)> =
            game.teams.iter().map(|t| (format!("{} ({}) #{}", t.name, t.abbr, t.index), t.index)).collect();
        items.sort_by_cached_key(|(l, _)| normal(l));
        self.club_items = items;
        let path = game.path.to_string_lossy().into_owned();
        let remembered = self.settings.clubs.get(&path).copied();
        self.settings.last_save = Some(path);
        self.settings.store();
        let described = game.described_club;
        if let Some(date) = game.game_date {
            msg += &format!(", in-game date {date}");
        }
        msg += ".";
        for e in warnings {
            msg += &format!(" {e}");
        }
        if let Some(e) = &self.edit_error {
            msg += &format!(" EDIT00000000 can't be read, so players you edited have their old names. {e}");
        }
        self.game = Some(game);
        self.rebuild_names();
        self.club_info = "Choose the club you manage before you buy or sell players.".into();
        self.source = SourceFilter::All;
        self.league_selected = None;
        self.status = msg;
        // Nothing picked or typed for the last save may end up in this one.
        (self.selected, self.squad_selected, self.dest) = (None, None, None);
        (self.suggestion, self.loan) = (None, false);
        for text in [
            &mut self.fee,
            &mut self.salary,
            &mut self.release,
            &mut self.renew_salary,
            &mut self.renew_release,
            &mut self.compensation,
        ] {
            text.clear();
        }
        (self.tb, self.sb, self.manager) = Default::default();
        self.newer_file = false;
        self.after_change();
        if let Some(index) = described.or(remembered).filter(|i| *i < self.club_items.len()) {
            self.set_managed_club(index);
        }
    }

    /// Squad size, players on their way and, unless `short`, contracts of your club.
    fn squad_counts(&self, short: bool) -> String {
        let Some((game, club)) = self.game.as_ref().and_then(|g| Some((g, g.managed_team?))) else { return String::new() };
        let arriving = match game.agreed_arrivals() {
            0 => String::new(),
            n => format!(", {n} on the way"),
        };
        let contracts = if short { String::new() } else { format!(", {} contracts", game.contract_count()) };
        format!("{}/40 players{arriving}{contracts}", game.roster(Source::Club(club)).len())
    }

    fn club_label(&self, index: usize) -> String {
        let t = &self.game.as_ref().unwrap().teams[index];
        format!("{} ({}) #{}", t.name, t.abbr, t.index)
    }

    fn set_managed_club(&mut self, index: usize) {
        let Some(game) = self.game.as_mut() else { return };
        if game.managed_team == Some(index) {
            return;
        }
        match game.set_managed_team(index) {
            Ok(_) => {
                self.settings.clubs.insert(game.path.to_string_lossy().into_owned(), index);
                self.settings.store();
                let end = game.contract_end_in(3);
                (self.end_year, self.end_month, self.end_day) = (end.year, end.month, end.day);
                if let Some(today) = game.game_date {
                    let end = season_end(deals::arrival_date(today, self.wait_window));
                    self.loan_end = (end.year, end.month, end.day);
                }
                (self.selected, self.dest) = (None, Some(index));
                self.club_info.clear();
                self.league_selected = None;
                // Also the salary budget: the game shows it minus this club's salaries.
                self.after_change();
            }
            Err(e) => error_dialog("Can't use this club", &e.to_string()),
        }
    }

    /// The opened save's file name, for messages.
    fn file_name(&self) -> String {
        self.game.as_ref().and_then(|g| g.path.file_name()).unwrap_or_default().to_string_lossy().into_owned()
    }

    /// Saves over the opened file. Asks first, unless `agreed` says that was
    /// done; a newer file is always asked about. False when nothing was saved.
    fn save_over(&mut self, agreed: bool) -> bool {
        self.check_file();
        let name = self.file_name();
        if self.newer_file {
            let text = format!(
                "{name} changed since you opened it, probably because you saved in the game.\n\nSaving now puts the older \
                 career back that you opened here, with your changes. To keep the newer one, choose No, open the save \
                 again and make your changes there.\n\nSave anyway? The newer file goes to the {BACKUP_DIR} folder."
            );
            return confirm("The save is newer than yours", &text) && self.save(MasterLeague::write_over_newer);
        }
        let text = format!("Overwrite {name}?\n{}", overwrite_note());
        (agreed || confirm("Save", &text)) && self.save(|game| game.write(None))
    }

    /// Whether the game wrote the save file since it was opened here.
    fn check_file(&mut self) {
        self.newer_file = self.game.as_ref().is_some_and(MasterLeague::changed_on_disk);
    }

    /// Asks before closing when something would be lost; false keeps Boardroom open.
    fn may_close(&mut self) -> bool {
        if self.live_busy {
            self.status = "Boardroom is still writing into the running game. Close it when that is done.".into();
            return false;
        }
        if self.unsaved {
            let text = format!("Save your changes to {} before closing?\n{}", self.file_name(), overwrite_note());
            return match ask("Unsaved changes", &text, MessageButtons::YesNoCancel) {
                MessageDialogResult::Yes => self.save_over(true),
                answer => answer == MessageDialogResult::No,
            };
        }
        self.watching_deals == 0
            || confirm(
                "Deals in the running game",
                "The game hasn't completed your deals yet. If you close Boardroom now, it can't tell you whether they \
                 went through, so check them in the game before you save there.\n\nClose anyway?",
            )
    }

    fn save(&mut self, write: impl FnOnce(&mut MasterLeague) -> Result<(PathBuf, Option<PathBuf>), Error>) -> bool {
        let Some(game) = self.game.as_mut() else { return false };
        match write(game) {
            Ok((target, backup)) => {
                let note = backup.as_ref().map(|b| format!("\nThe old file was backed up to {}", b.display())).unwrap_or_default();
                self.status = format!("Saved to {}.", target.display());
                MessageDialog::new()
                    .set_title("Saved")
                    .set_description(format!(
                        "The save was written and checked.\n{}{note}\n\nLoad it in the game and check your squad and finances.",
                        target.display()
                    ))
                    .show();
                self.saved();
                true
            }
            Err(e) => {
                self.fail("Couldn't save", &e);
                false
            }
        }
    }

    /// Everything is in a file now: the opened one, or a copy of it with the changes.
    fn saved(&mut self) {
        self.after_change();
        self.unsaved = false;
        self.check_file();
    }

    fn after_change(&mut self) {
        self.unsaved = self.game.as_ref().is_some_and(|g| g.history.len() > g.written_to_game());
        self.fill_finances();
        self.results_dirty = true;
        self.league_dirty = true;
        self.order_issues = None;
    }

    /// Fills the budget fields with the values the game shows (the stored
    /// yearly salary budget minus the club's salaries) and the manager name.
    fn fill_finances(&mut self) {
        let Some(game) = &self.game else { return };
        let rate = self.rate();
        let show = |eur: &i64| in_currency(*eur, rate);
        let finances = game.finances().ok();
        self.sb.update(finances.as_ref().map(|f| f.salary_eur - game.committed_wages_eur()), show);
        self.tb.update(finances.map(|f| f.transfer_eur), show);
        self.manager.update(game.manager_name().ok(), String::clone);
    }

    // --- transfer logic ---------------------------------------------------------
    /// Position, OVR and age filters; unknown values only pass a filter that is off.
    fn passes_filters(&self, info: &PlayerInfo) -> bool {
        let in_range = |value: Option<i64>, (lo, hi): (i64, i64), full: (i64, i64)| {
            (lo, hi) == full || value.is_some_and(|v| (lo..=hi).contains(&v))
        };
        self.position.is_none_or(|p| info.position == Some(p))
            && in_range(info.overall, self.ovr, OVR_RANGE)
            && in_range(info.age.map(i64::from), self.age, AGE_RANGE)
    }

    fn refresh_results(&mut self) {
        self.results_dirty = false;
        self.results.clear();
        self.outside_count = 0;
        self.refresh_squad();
        let Some(game) = &self.game else { return };
        let mine = game.managed_team;
        let sources: Vec<Source> = match self.source {
            SourceFilter::All => (0..game.teams.len()).map(Source::Club).chain([Source::Others]).collect(),
            SourceFilter::Mine => mine.map(Source::Club).into_iter().collect(),
            SourceFilter::Club(i) => vec![Source::Club(i)],
            SourceFilter::Others => vec![Source::Others],
        };
        let q = normal(self.query.trim());
        let mut rows = Vec::new();
        for source in sources {
            let players = match source {
                Source::Club(_) => game.roster(source).into_iter().map(|p| (p, None)).collect(),
                Source::Others => game.others(),
            };
            for (player, outside_until) in players {
                let info = self.catalog.get(player.player_id);
                if !q.is_empty() && !normal(&format!("{} {}", info.name, player.player_id)).contains(&q) {
                    continue;
                }
                if !self.passes_filters(&info) {
                    continue;
                }
                if outside_until.is_some() {
                    self.outside_count += 1;
                    if !self.show_outside {
                        continue;
                    }
                }
                let club = match (source, outside_until) {
                    (Source::Club(i), _) => game.teams[i].name.clone(),
                    (Source::Others, Some(until)) => outside_club(until),
                    (Source::Others, None) => "No club or national team (check in game)".into(),
                };
                let (wage, wage_eur) = if Some(source) == mine.map(Source::Club) {
                    match game.contract_of(&player) {
                        Some(c) => (self.to_display(c.annual_eur() as i64), Some(c.annual_eur() as i64)),
                        None => ("?".into(), None),
                    }
                } else {
                    (String::new(), None)
                };
                rows.push(ResultRow { source, player, info, club, outside_until, wage, wage_eur });
            }
        }
        // By name first, so equal rows of another order are still in that one.
        let Order { by, down } = self.results_order;
        sort_by_text(&mut rows, by == SortBy::Name && down, |r| &r.info.name);
        match by {
            SortBy::Age => sort_by_number(&mut rows, down, |r| r.info.age.map(i64::from)),
            SortBy::Overall => sort_by_number(&mut rows, down, |r| r.info.overall),
            SortBy::Salary => sort_by_number(&mut rows, down, |r| r.wage_eur),
            SortBy::Club => sort_by_text(&mut rows, down, |r| &r.club),
            SortBy::Name | SortBy::End => {}
        }
        if let Some((s, p)) = self.selected
            && !rows.iter().any(|r| r.source == s && r.player == p)
        {
            self.selected = None;
        }
        self.results = rows;
    }

    /// Your club's players with their contracts, then the players you loaned
    /// out: the soonest-ending first unless another column orders them.
    fn refresh_squad(&mut self) {
        self.squad.clear();
        let Some(game) = &self.game else { return };
        let today = game.game_date;
        let club_name = |i: Option<usize>| i.map_or_else(|| "another club".to_string(), |i| game.teams[i].name.clone());
        let until = |d: Option<Date>| d.map_or(String::new(), |d| format!(" until {d}"));
        let in_squad = game.squad_contracts().into_iter().map(|(player, contract)| {
            let whereabouts = match game.loan_of(&player) {
                Some(l) if contract.is_none() => Whereabouts::LoanedIn { from: l.from, until: l.until },
                _ => Whereabouts::Squad,
            };
            (player, contract, whereabouts)
        });
        let away = game.loaned_out().into_iter().map(|(player, contract, at)| {
            let until = game.loan_of(&player).and_then(|l| l.until);
            (player, Some(contract), Whereabouts::LoanedOut { at, until })
        });
        let mut rows: Vec<SquadRow> = in_squad
            .chain(away)
            .map(|(player, contract, whereabouts)| SquadRow {
                player,
                info: self.catalog.get(player.player_id),
                months_left: today.zip(contract).map(|(t, c)| t.months_until(c.end)),
                contract,
                whereabouts,
                status: match whereabouts {
                    Whereabouts::Squad => String::new(),
                    Whereabouts::LoanedIn { from, until: u } => format!("Loaned in from {}{}", club_name(from), until(u)),
                    Whereabouts::LoanedOut { at, until: u } => format!("Loaned out to {}{}", club_name(at), until(u)),
                },
            })
            .collect();
        let Order { by, down } = self.squad_order;
        sort_by_text(&mut rows, by == SortBy::Name && down, |r| &r.info.name);
        match by {
            SortBy::Age => sort_by_number(&mut rows, down, |r| r.info.age.map(i64::from)),
            SortBy::Overall => sort_by_number(&mut rows, down, |r| r.info.overall),
            SortBy::Salary => sort_by_number(&mut rows, down, |r| r.contract.map(|c| c.annual_eur() as i64)),
            SortBy::End => {
                sort_by_number(&mut rows, down, |r| r.contract.map(|c| c.end.day_number()));
                rows.sort_by_key(|r| matches!(r.whereabouts, Whereabouts::LoanedOut { .. }));
            }
            SortBy::Name | SortBy::Club => {}
        }
        if let Some(p) = self.squad_selected
            && !rows.iter().any(|r| r.player == p)
        {
            self.squad_selected = None;
        }
        self.squad = rows;
    }

    fn select_squad(&mut self, player: Player) {
        self.squad_selected = Some(player);
        let Some(c) = self.squad.iter().find(|r| r.player == player).and_then(|r| r.contract) else { return };
        self.renew_salary = self.to_display(c.annual_eur() as i64);
        self.renew_end = (c.end.year, c.end.month, c.end.day);
        self.renew_release = self.release_text(&c);
        self.compensation.clear();
    }

    /// The contract's release clause as the form shows it; empty = none.
    fn release_text(&self, c: &Contract) -> String {
        match c.release_units {
            0 => String::new(),
            u => self.to_display(u as i64 * 100),
        }
    }

    fn is_expiring(row: &SquadRow) -> bool {
        row.months_left.is_some_and(|m| m < EXPIRING_MONTHS)
    }

    fn renew(&mut self) {
        let Some(player) = self.squad_selected else { return };
        let (y, m, d) = self.renew_end;
        let (Ok(salary), Some(end), Ok(release)) =
            (self.from_display(&self.renew_salary), Date::new(y, m, d), self.optional_amount(&self.renew_release))
        else {
            error_dialog("Invalid details", "Check the salary, contract date and release clause.");
            return;
        };
        // An untouched clause stays exactly as it is (no currency rounding).
        let current = self.squad.iter().find(|r| r.player == player).and_then(|r| r.contract);
        let release = (current.map(|c| self.release_text(&c)).as_deref() != Some(self.renew_release.trim())).then_some(release);
        let name = self.catalog.get(player.player_id).name;
        let result = self.game.as_mut().unwrap().renew_contract(player, salary, end, release, Some(&name)).map(|_| ());
        self.applied(result);
    }

    fn release(&mut self) {
        let Some(player) = self.squad_selected else { return };
        let Ok(compensation) = self.optional_amount(&self.compensation) else {
            error_dialog("Invalid details", "Check the compensation amount.");
            return;
        };
        let name = self.catalog.get(player.player_id).name;
        if !confirm(
            "Release player",
            &format!(
                "Release {name}?\nHis contract ends and he leaves your squad without a new club. Releasing hasn't been \
                 tested in the game yet, so check after loading the save that he is listed as a free agent."
            ),
        ) {
            return;
        }
        let use_tb = self.release_use_tb;
        let result =
            self.game.as_mut().unwrap().release(player, compensation, use_tb, Some(&name)).map(|_| ());
        self.applied(result);
    }

    // --- CSV export -------------------------------------------------------------
    fn exported(&mut self, result: Result<Option<PathBuf>, Error>, count: usize) {
        match result {
            Ok(Some(path)) => self.status = format!("Exported {} players to {}.", fmt_int(count as i64), path.display()),
            Ok(None) => {}
            Err(e) => self.fail("Couldn't export", &e),
        }
    }

    fn export_results(&mut self) {
        let header = ["Player", "Position", "Age", "OVR", "Club", "Salary per year (EUR, your club)", "Player ID"];
        let mut rows = vec![header.map(String::from).to_vec()];
        rows.extend(self.results.iter().map(|r| {
            vec![
                r.info.name.clone(),
                r.info.position.unwrap_or_default().into(),
                opt(r.info.age),
                opt(r.info.overall),
                r.club.clone(),
                opt(r.wage_eur),
                r.player.player_id.to_string(),
            ]
        }));
        let result = export_csv("Export players", "players.csv", rows);
        self.exported(result, self.results.len());
    }

    fn export_squad(&mut self) {
        let header = [
            "Player",
            "Position",
            "Age",
            "OVR",
            "Salary per year (EUR)",
            "Contract start",
            "Contract until",
            "Months left",
            "Loan",
            "Player ID",
        ];
        let mut rows = vec![header.map(String::from).to_vec()];
        rows.extend(self.squad.iter().map(|r| {
            vec![
                r.info.name.clone(),
                r.info.position.unwrap_or_default().into(),
                opt(r.info.age),
                opt(r.info.overall),
                opt(r.contract.map(|c| c.annual_eur())),
                opt(r.contract.and_then(|c| c.start).map(iso)),
                opt(r.contract.map(|c| iso(c.end))),
                opt(r.months_left),
                r.status.clone(),
                r.player.player_id.to_string(),
            ]
        }));
        let result = export_csv("Export squad", "squad.csv", rows);
        self.exported(result, self.squad.len());
    }

    fn select(&mut self, source: Source, player: Player) {
        let changed = self.selected.map(|(_, p)| p) != Some(player);
        self.selected = Some((source, player));
        let Some(mine) = self.game.as_ref().and_then(|g| g.managed_team) else { return };
        if source == Source::Club(mine) {
            // Where he goes, and for how much, is only for you to say.
            self.dest = self.dest.filter(|&d| d != mine);
            if changed {
                self.suggestion = None;
                for text in [&mut self.fee, &mut self.salary, &mut self.release] {
                    text.clear();
                }
            }
        } else {
            self.dest = Some(mine);
            if changed {
                self.fill_suggested_terms(player);
            }
        }
    }

    /// The fee to start with: the suggested price of a player you buy. A loan
    /// or a sale starts without one, and a player without a club costs none.
    fn starting_fee(&self) -> String {
        match (self.selected, self.suggestion.and_then(|t| t.price_eur)) {
            (Some((Source::Others, _)), _) => "0".into(),
            (Some((Source::Club(club), _)), Some(price)) if !self.loan && !self.is_mine(club) => self.to_display(price),
            _ => String::new(),
        }
    }

    fn is_mine(&self, club: usize) -> bool {
        self.game.as_ref().is_some_and(|g| g.managed_team == Some(club))
    }

    /// The selected player's contract end when his club is outside the game.
    fn selected_outside(&self) -> Option<Date> {
        let (source, player) = self.selected.filter(|(s, _)| *s == Source::Others)?;
        self.results.iter().find(|r| r.source == source && r.player == player)?.outside_until
    }

    /// Fills fee, salary, contract end and release clause of an incoming
    /// player with normal terms for your club (`suggest_terms`); a player
    /// without a club costs no fee. Without the player's OVR or your squad's
    /// contracts nothing is suggested and the amounts are cleared.
    fn fill_suggested_terms(&mut self, player: Player) {
        let info = self.catalog.get(player.player_id);
        let squad: Vec<(i64, i64, i64)> = self
            .squad
            .iter()
            .filter_map(|r| Some((r.info.overall?, r.contract?.annual_eur() as i64, r.contract?.release_units as i64 * 100)))
            .collect();
        let own_salary = self.game.as_ref().and_then(|g| g.recorded_salary_eur(&player));
        self.suggestion = info.overall.and_then(|o| suggest_terms(o, info.age, own_salary, &squad));
        self.fee = self.starting_fee();
        let Some(terms) = self.suggestion else {
            self.salary.clear();
            self.release.clear();
            return;
        };
        let end = self.game.as_ref().unwrap().contract_end_in(terms.years);
        self.salary = self.to_display(terms.salary_eur);
        self.release = terms.price_eur.map_or(String::new(), |r| self.to_display(r));
        (self.end_year, self.end_month, self.end_day) = (end.year, end.month, end.day);
    }

    /// What the form does with the selected player; `None` until you picked
    /// one and another club for him.
    fn mode(&self) -> Option<Mode> {
        let (source, _) = self.selected?;
        let dest = self.dest.filter(|&d| Source::Club(d) != source)?;
        let mine = self.game.as_ref()?.managed_team;
        Some(if Some(dest) == mine {
            Mode::In
        } else if Some(source) == mine.map(Source::Club) {
            Mode::Out
        } else {
            Mode::Ai
        })
    }

    fn preview(&self, mode: Option<Mode>) -> Vec<(Tone, String)> {
        let Some(game) = &self.game else { return vec![] };
        let info = |text: &str| (Tone::Info, text.to_string());
        let warn = |text: &str| (Tone::Warn, text.to_string());
        let Some(mode) = mode else {
            return if game.managed_team.is_none() {
                vec![info("Choose your club first, so buying and selling can update contracts and budget.")]
            } else if self.selected.is_some() {
                vec![info("Choose the club he goes to.")]
            } else {
                vec![]
            };
        };
        if mode == Mode::Ai {
            let free = matches!(self.selected, Some((Source::Others, _))) && self.selected_outside().is_none();
            return vec![info(if free {
                "He joins another club and gets a contract there. Your budget stays the same."
            } else {
                "Transfer between two other clubs. Only the squads change, his contract and your budget stay the same."
            })];
        }
        let Ok(fee) = self.optional_amount(&self.fee) else {
            return vec![warn("The fee isn't a valid amount.")];
        };
        let fin = game.finances().ok();
        let wages = game.committed_wages_eur();
        let mut lines = Vec::new();
        if self.is_loan(Some(mode)) {
            let sign = if mode == Mode::In { -1 } else { 1 };
            if let Some(f) = &fin {
                lines.push(self.budget_line("Transfer budget", f.transfer_eur, f.transfer_eur + sign * fee));
            }
            if let Some(today) = game.game_date {
                lines.push(info(&format!(
                    "If you agree the loan now, the game moves the player on {}. His contract stays with the club that loans him out.",
                    arrival_text(today, self.wait_window)
                )));
            }
            lines.push(info("The game stores no wage for a loan, so there is nothing to enter. Loans haven't been tested in the game yet."));
        } else if mode == Mode::In {
            if let Some(f) = &fin {
                lines.push(self.budget_line("Transfer budget", f.transfer_eur, f.transfer_eur - fee));
                let left = f.salary_eur - wages;
                lines.push(match self.from_display(&self.salary) {
                    Ok(wage) => self.budget_line("Salary budget left in game", left, left - wage),
                    Err(()) => info(&format!("Salary budget left in game {}", self.to_display(left))),
                });
            }
            if let Some(today) = game.game_date {
                lines.push(info(&format!(
                    "If you agree the deal now, he joins on {}. Until then he shows in your negotiations.",
                    arrival_text(today, self.wait_window)
                )));
            }
            if matches!(self.selected, Some((Source::Others, _))) && fee != 0 {
                lines.push(warn(match self.selected_outside() {
                    Some(_) => "His club isn't in the game, so no club gets a fee. Leave it at 0.",
                    None => "A player without a club only negotiates his salary in the game. Leave the fee at 0.",
                }));
            }
        } else {
            let contract = self.selected.and_then(|(_, p)| game.contract_of(&p));
            lines.push(match contract {
                Some(c) => info(&format!("Contract of {}/yr until {} will be removed.", self.to_display(c.annual_eur() as i64), c.end)),
                None => warn("This player's contract couldn't be found, so the transfer will be cancelled."),
            });
            if let Some(f) = &fin {
                lines.push(self.budget_line("Transfer budget", f.transfer_eur, f.transfer_eur + fee));
            }
        }
        if game.finance_error.is_some() && fee != 0 {
            lines.push(warn("The budget couldn't be read from this save, so a transfer fee can't be applied."));
        }
        lines
    }

    /// What a change does to a budget: a warning when it takes it below zero.
    fn budget_line(&self, name: &str, before: i64, after: i64) -> (Tone, String) {
        let tone = if after < 0 && after < before { Tone::Warn } else { Tone::Info };
        (tone, format!("{name} {} → {}", self.to_display(before), self.to_display(after)))
    }

    fn do_transfer(&mut self) {
        let (Some((source, player)), Some(dest), Some(mode)) = (self.selected, self.dest, self.mode()) else {
            error_dialog("Missing details", "Choose a player and a destination club.");
            return;
        };
        let info = self.catalog.get(player.player_id);
        if self.is_loan(Some(mode)) {
            self.do_loan(source, dest, mode, player, info.name);
            return;
        }
        let mut req = TransferRequest {
            wait_for_window: self.wait_window,
            name: Some(info.name.clone()),
            ..TransferRequest::new(source, dest, player.player_id)
        };
        let parsed = (|| -> Result<(), ()> {
            if mode != Mode::Ai {
                req.fee_eur = self.optional_amount(&self.fee)?;
            }
            if mode == Mode::In {
                req.salary_eur = Some(self.from_display(&self.salary)?);
                req.contract_end = Some(Date::new(self.end_year, self.end_month, self.end_day).ok_or(())?);
                req.release_clause_eur = Some(self.optional_amount(&self.release)?);
            }
            Ok(())
        })();
        if parsed.is_err() {
            error_dialog("Invalid details", "Check the fee, salary, contract date and release clause.");
            return;
        }
        let game = self.game.as_mut().unwrap();
        match game.transfer(req) {
            Ok(_) => {
                self.status.clear();
                self.after_change();
            }
            Err(e) => error_dialog("Transfer cancelled", &e.to_string()),
        }
    }

    /// A loan applies to a transfer to or from your club, of a player who has a club.
    fn is_loan(&self, mode: Option<Mode>) -> bool {
        self.loan && matches!(mode, Some(Mode::In | Mode::Out)) && !matches!(self.selected, Some((Source::Others, _)))
    }

    fn do_loan(&mut self, source: Source, dest: usize, mode: Mode, player: Player, name: String) {
        let (Source::Club(from), Ok(fee), Some(loan_end)) = (
            source,
            self.optional_amount(&self.fee),
            Date::new(self.loan_end.0, self.loan_end.1, self.loan_end.2),
        ) else {
            error_dialog("Invalid details", "Check the fee and the loan end date.");
            return;
        };
        let req = LoanRequest {
            club: if mode == Mode::In { from } else { dest },
            outgoing: mode == Mode::Out,
            player_id: player.player_id,
            fee_eur: fee,
            loan_end,
            use_transfer_budget: true,
            wait_for_window: self.wait_window,
            name: Some(name),
        };
        match self.game.as_mut().unwrap().loan(req) {
            Ok(_) => {
                self.status.clear();
                self.after_change();
            }
            Err(e) => error_dialog("Loan cancelled", &e.to_string()),
        }
    }

    /// The transfer budget and what is left of the salary budget as typed, in EUR.
    fn typed_budgets(&self) -> (Result<i64, ()>, Result<i64, ()>) {
        let eur = |field: &Filled<i64>| parse_signed(&field.text).map(|v| self.to_eur(v));
        (eur(&self.tb), eur(&self.sb))
    }

    fn apply_finances(&mut self) {
        let (Ok(tb), Ok(sb_left)) = self.typed_budgets() else {
            error_dialog("Invalid amount", "Check the budget amounts again.");
            return;
        };
        let game = self.game.as_mut().unwrap();
        // The field holds what the game shows; the save stores it plus the
        // salaries, agreed signings included.
        let sb = sb_left + game.committed_wages_eur();
        let result = game.set_finances(tb, sb).map(|_| ());
        self.applied(result);
    }

    // --- league results ---------------------------------------------------------
    fn refresh_league(&mut self) {
        self.league_dirty = false;
        self.league = self
            .game
            .as_ref()
            .filter(|g| g.managed_team.is_some())
            .map(|g| g.league().map(|view| LeagueTab::new(g, view)).map_err(|e| e.to_string()));
        let still_played = match (&self.league, self.league_selected) {
            (Some(Ok(tab)), Some(i)) => tab.fixtures.iter().any(|r| r.fixture.index == i && r.fixture.played),
            _ => false,
        };
        if !still_played {
            self.league_selected = None;
        }
    }

    /// Select a played match; the score starts as the nearest win (one goal more than the opponent's).
    fn select_match(&mut self, fixture: Fixture, club: u32) {
        let (ours, theirs) = fixture.goals_of(club);
        self.league_selected = Some(fixture.index);
        self.win_score = (ours.max(theirs.saturating_add(1)).min(MAX_GOALS), theirs);
    }

    fn make_win(&mut self) {
        let Some(index) = self.league_selected else { return };
        let (ours, theirs) = self.win_score;
        let result = self.game.as_mut().unwrap().set_league_win(index, ours, theirs).map(|_| ());
        self.applied(result);
    }

    fn apply_manager(&mut self) {
        let manager = self.manager.text.clone();
        let result = self.game.as_mut().unwrap().set_manager_name(&manager).map(|_| ());
        self.applied(result);
    }

    fn applied(&mut self, result: Result<(), Error>) {
        match result {
            Ok(_) => {
                self.status.clear();
                self.after_change();
            }
            Err(e) => error_dialog("Couldn't do that", &e.to_string()),
        }
    }

    /// Executables to look for besides the known ones: those in the game folder.
    fn game_exes(&self) -> Vec<String> {
        self.settings
            .game_folder
            .as_deref()
            .and_then(|f| std::fs::read_dir(f).ok())
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.to_ascii_lowercase().ends_with(".exe"))
            .collect()
    }

    /// Write the changes not yet in the game into the running game.
    fn write_to_game(&mut self, ctx: &egui::Context) {
        let Some(game) = self.game.as_ref() else { return };
        let (plan, count) = match game.live_plan() {
            Ok(p) => p,
            Err(e) => return error_dialog("Can't write into the running game", &e.to_string()),
        };
        let deals_note = if plan.deals.is_empty() {
            String::new()
        } else {
            "\n\nTransfers and loans are agreed in the game and completed at the end of the day (advance one day) \
             or on their arrival date. This is new, so back up your save folder first."
                .to_string()
        };
        if !confirm(
            "Write into the running game",
            &format!(
                "Write the new changes straight into the game?\n\nThe game must be in this Master League, loaded \
                 from this save, with no day played since it was saved. Afterwards, check the changes in the game \
                 and save there as usual.{deals_note}"
            ),
        ) {
            return;
        }
        let extra = self.game_exes();
        let deals: Vec<String> = plan.deals.iter().map(|d| d.label.clone()).collect();
        self.live_busy = true;
        self.status = "Writing into the running game".into();
        self.spawn(ctx, move || Job::Live { count, deals, result: live::write_to_game(&plan, &extra) });
    }

    /// Wait in the background (without blocking the app) until the game's
    /// day end has completed or refused the deals in these request slots.
    fn watch_deals(&mut self, ctx: &egui::Context, slots: Vec<u32>, names: Vec<String>) {
        let extra = self.game_exes();
        self.watching_deals += 1;
        self.background(ctx, |e| Job::Deals(Err(e)), move || {
            let started = std::time::Instant::now();
            let outcome = loop {
                std::thread::sleep(std::time::Duration::from_secs(3));
                match live::deal_results(&slots, &extra) {
                    Ok(r) if r.iter().all(Option::is_some) => {
                        break Ok(names.into_iter().zip(r.into_iter().map(Option::unwrap)).collect());
                    }
                    Ok(_) if started.elapsed() < DEAL_WAIT => {}
                    Ok(_) => {
                        break Err(Error::new(
                            "No day has ended in the game for hours. The deals still wait there and complete at its \
                             next day end.",
                        ));
                    }
                    Err(e) => break Err(e),
                }
            };
            Job::Deals(outcome)
        });
    }

    // --- layout ---------------------------------------------------------------------
    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::from_texture(egui::load::SizedTexture::from_handle(&self.logo)).fit_to_exact_size(vec2(44.0, 44.0)));
            ui.vertical(|ui| {
                ui.add_space(2.0);
                ui.label(RichText::new("Boardroom").heading().strong().color(theme::accent(ui)));
                ui.label(RichText::new("Master League editor for Football Life 2027, Football Life 2026 and PES 2021").color(theme::muted(ui)));
            });
            self.corner(ui, false);
        });
    }

    /// The right end of the top row: version, theme and update buttons. In a
    /// low window (`low`) only the window's title has the version.
    fn corner(&mut self, ui: &mut egui::Ui, low: bool) {
        let ctx = ui.ctx().clone();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::glyph_icon_button(ui, Glyph::Update).on_hover_text("Check for updates").clicked() {
                self.check_updates(&ctx, true);
            }
            let dark = ui.visuals().dark_mode;
            let (glyph, hint) = if dark { (Glyph::Sun, "Light mode") } else { (Glyph::Moon, "Dark mode") };
            if theme::glyph_icon_button(ui, glyph).on_hover_text(hint).clicked() {
                self.settings.dark = !dark;
                self.settings.store();
                ctx.set_theme(if dark { Theme::Light } else { Theme::Dark });
            }
            if !low {
                ui.label(RichText::new(format!("v{}", update::CURRENT_VERSION)).small().color(theme::muted(ui)));
            }
            if self.busy > 0 || self.checking.is_some() {
                ui.spinner();
            }
        });
    }

    /// The save went on in the game: what you see here is older than the file.
    fn newer_file_banner(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(path) = self.game.as_ref().filter(|_| self.newer_file).map(|g| g.path.clone()) else { return };
        let mut open = false;
        ui.add_space(4.0);
        theme::callout(ui, Tone::Warn, |ui| {
            open = ui.add_enabled(self.busy == 0, egui::Button::new("Open it again")).clicked();
            ui.label(format!(
                "{} changed since you opened it, probably because you saved in the game. Open it again before you change anything.",
                self.file_name()
            ));
        });
        if open {
            self.open_path(ctx, path);
        }
    }

    fn update_banner(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let blocker = self.restart_blocker();
        let Some((release, step)) = &self.update else { return };
        let (mut download, mut install, mut close) = (false, false, false);
        ui.add_space(4.0);
        theme::callout(ui, Tone::Info, |ui| {
            let tag = release.tag();
            match step {
                UpdateStep::Offered => {
                    ui.label(RichText::new(format!("New version {tag} available (you have v{}).", update::CURRENT_VERSION)).strong());
                    // Releases only have a Windows .exe.
                    download = cfg!(windows) && ui.button("Update and restart").clicked();
                }
                UpdateStep::Downloading(done) => {
                    let part = done.load(Ordering::Relaxed) as f32 / release.size as f32;
                    ui.label(RichText::new(format!("Downloading {tag}")).strong());
                    ui.add(egui::ProgressBar::new(part).desired_width(180.0).show_percentage());
                }
                UpdateStep::Ready(_) => {
                    ui.label(RichText::new(format!("{tag} is ready.")).strong());
                    install = ui.add_enabled(blocker.is_none(), egui::Button::new("Restart now")).clicked();
                    if let Some(reason) = blocker {
                        ui.label(reason);
                    }
                }
            }
            if ui.button("What's new").clicked() {
                ctx.open_url(egui::OpenUrl::new_tab(release.page_url()));
            }
            close = !matches!(step, UpdateStep::Downloading(_)) && ui.small_button("Close").clicked();
        });
        if download {
            self.download_update(ctx);
        } else if install {
            self.install_update(ctx);
        } else if close {
            self.update = None;
        }
    }

    /// The tabs need an opened save and the managed club.
    fn ready(&self) -> bool {
        self.game.as_ref().is_some_and(|g| g.managed_team.is_some())
    }

    fn currency_combo(&mut self, ui: &mut egui::Ui) {
        let before = self.currency;
        egui::ComboBox::from_id_salt("currency")
            .selected_text(CURRENCIES[self.currency].0)
            .show_index(ui, &mut self.currency, CURRENCIES.len(), |i| CURRENCIES[i].0)
            .on_hover_text("Currency");
        if before != self.currency {
            self.settings.currency = Some(CURRENCIES[self.currency].0.to_string());
            self.settings.store();
            self.convert_amounts(CURRENCIES[before].1);
            self.results_dirty = true;
        }
    }

    fn pick_game_folder(&mut self, ctx: &egui::Context) {
        if let Some(folder) = FileDialog::new().set_title("Choose the game folder (the one with the download folder)").pick_folder() {
            self.load_game_folder(ctx, folder);
        }
    }

    fn open_edit(&mut self, ctx: &egui::Context) {
        let Some(path) = FileDialog::new().set_title("Choose the EDIT file (EDIT00000000 in the save folder)").pick_file() else { return };
        self.status.clear();
        self.spawn(ctx, move || {
            let mut catalog = PlayerCatalog::default();
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            Job::Names { from: NameSource::Edit, result: catalog.load_edit(&path).map(|_| (catalog, name)) }
        });
    }

    /// Rebuild the names in a fixed order, whichever source finished loading first.
    fn rebuild_names(&mut self) {
        let fl27 = self.game.as_ref().is_some_and(|g| g.is_fl27());
        self.catalog = layered_names(fl27, self.game_names.as_ref(), self.edit_names.as_ref().map(|(_, c)| c));
        if let Some(game) = self.game.as_ref() {
            // The career's own stats: position, age and OVR as the game shows them now.
            self.catalog.load_save_records(&game.records);
        }
        if let Some(game) = self.game.as_mut() {
            game.goalkeepers =
                self.catalog.players.values().filter(|p| p.position == Some("GK")).map(|p| p.player_id).collect();
        }
        self.results_dirty = true;
    }

    /// Every setup step is done: the save with its club, the game folder and
    /// the EDIT file. One that can't be read doesn't lock the editor.
    fn setup_done(&self) -> bool {
        self.ready() && self.game_names.is_some() && self.edit_done()
    }

    fn edit_done(&self) -> bool {
        self.edit_names.is_some() || self.edit_error.is_some()
    }

    /// First screen: the save (with its club, filled in from the save), the
    /// game folder and the EDIT file are needed before the tabs open.
    fn setup_screen(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let muted = theme::muted(ui);
        show_scroll_bar(ui);
        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
            let width = ui.available_width().min(760.0);
            ui.horizontal_top(|ui| {
                ui.add_space((ui.available_width() - width) / 2.0);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.add_space(10.0);
                    ui.label(RichText::new("Get started").heading().strong());
                    ui.label(
                        RichText::new("You only do this once. Next time the app remembers your choices and opens the editor right away.")
                            .color(muted),
                    );
                    ui.add_space(8.0);

                    theme::card(ui, |ui| {
                        step_title(ui, 1, "Open your Master League save", Some(self.ready() && self.edit_done()));
                        ui.label(
                            RichText::new(
                                "Save in the game first and go back to the main menu. Saves are named like ML00000001. \
                                 You can also drop the file on this window.",
                            )
                            .color(muted),
                        );
                        ui.horizontal_wrapped(|ui| {
                            ui.add_enabled_ui(self.busy == 0, |ui| {
                                let open = if self.game.is_none() {
                                    theme::primary_button(ui, "Open ML save")
                                } else {
                                    theme::secondary_button("Open another save")
                                };
                                if ui.add(open).clicked() {
                                    self.open_save(&ctx);
                                }
                            });
                            if let Some(g) = &self.game {
                                let file = g.path.file_name().unwrap_or_default().to_string_lossy();
                                let (text, path) = (format!("{file} ({})", g.game), g.path.display().to_string());
                                ui.horizontal(|ui| theme::chip(ui, Tone::Ok, text)).response.on_hover_text(path);
                            }
                        });
                        // The club comes from the save description (or the last
                        // choice for this file); it only needs choosing when not found.
                        if self.game.is_some() {
                            let mine = self.game.as_ref().and_then(|g| g.managed_team);
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.strong("Your club");
                                let text = mine.map(|i| self.club_label(i)).unwrap_or_else(|| "Choose your club".into());
                                let items = self.club_items.clone();
                                if let Some(index) = search_combo(ui, "my_club", 360.0, &text, &mut self.my_club_filter, &items) {
                                    self.set_managed_club(index);
                                }
                                ui.label(RichText::new(self.squad_counts(false)).color(muted));
                            });
                            if mine.is_none() {
                                theme::chip(ui, Tone::Warn, "Your club wasn't found in the save. Pick it from the list.");
                            }
                            if !self.club_info.is_empty() {
                                ui.label(RichText::new(&self.club_info).color(muted));
                            }
                            // The EDIT file is found next to the save; asked for only when it isn't.
                            let missing = match (&self.edit_names, &self.edit_error) {
                                (Some((name, _)), _) => {
                                    theme::chip(ui, Tone::Ok, format!("{name} loaded"));
                                    None
                                }
                                (None, Some(e)) => Some(format!("The EDIT file can't be read, so players you edited have their old names. {e}")),
                                (None, None) => Some("EDIT00000000 wasn't found next to the save. Open it by hand.".into()),
                            };
                            if let Some(text) = missing {
                                theme::chip(ui, Tone::Warn, text);
                                if ui.add_enabled(self.busy == 0, theme::primary_button(ui, "Open EDIT file")).clicked() {
                                    self.open_edit(&ctx);
                                }
                            }
                        }
                    });
                    ui.add_space(8.0);

                    theme::card(ui, |ui| {
                        step_title(ui, 2, "Choose the game folder", Some(self.game_names.is_some()));
                        ui.label(
                            RichText::new(
                                "The folder where the game is installed, the one with the download folder in it. Boardroom \
                                 reads player names from it and remembers it for next time.",
                            )
                            .color(muted),
                        );
                        ui.horizontal_wrapped(|ui| {
                            let pick = if self.game_names.is_some() {
                                theme::secondary_button("Change game folder")
                            } else {
                                theme::primary_button(ui, "Choose game folder")
                            };
                            if ui.add_enabled(self.busy == 0, pick).clicked() {
                                self.pick_game_folder(&ctx);
                            }
                            if let Some(folder) = self.settings.game_folder.as_deref().filter(|_| self.game_names.is_some()) {
                                theme::chip(ui, Tone::Ok, folder);
                            }
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Currency");
                            self.currency_combo(ui);
                        });
                    });
                    ui.add_space(12.0);

                    ui.horizontal(|ui| {
                        let done = self.setup_done();
                        if ui.add_enabled(done, theme::primary_button(ui, "Continue")).clicked() {
                            self.setup = false;
                        }
                        if !done {
                            let hint = if self.game.is_none() {
                                "Open a save first."
                            } else if !self.ready() {
                                "Choose your club first."
                            } else if !self.edit_done() {
                                "Open the EDIT file first."
                            } else {
                                "Choose the game folder first."
                            };
                            ui.label(RichText::new(hint).color(muted));
                        }
                    });
                    if !self.status.is_empty() {
                        ui.add_space(6.0);
                        ui.label(RichText::new(&self.status).color(muted));
                    }
                });
            });
        });
    }

    /// One line above the tabs: the opened save and its club, with the way
    /// back to setup; in a low window (`low`) also what the header has.
    fn save_bar(&mut self, ui: &mut egui::Ui, low: bool) {
        let muted = theme::muted(ui);
        theme::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(g) = &self.game {
                    let (file, path) = (self.file_name(), g.path.display());
                    let (text, hint) =
                        if low { (file, format!("{path}\n{}", g.game)) } else { (format!("{file} ({})", g.game), path.to_string()) };
                    ui.horizontal(|ui| theme::chip(ui, Tone::Ok, text)).response.on_hover_text(hint);
                    if let Some(i) = g.managed_team {
                        ui.add_space(8.0);
                        ui.strong(self.club_label(i));
                        ui.label(RichText::new(self.squad_counts(low)).color(muted));
                    }
                }
                ui.add_space(8.0);
                self.currency_combo(ui);
                ui.add_space(8.0);
                if ui.button("Change setup").clicked() {
                    (self.setup, self.setup_auto) = (true, false);
                }
                if low {
                    // Two buttons and the spinner; without room for them here they would cover the others.
                    if ui.available_size_before_wrap().x < 130.0 {
                        ui.end_row();
                    }
                    self.corner(ui, true);
                }
            });
            if !self.club_info.is_empty() {
                ui.label(RichText::new(&self.club_info).color(muted));
            }
        });
    }

    fn tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (tab, glyph, title) in [
                (Tab::Transfer, Glyph::Transfer, "Player transfers"),
                (Tab::Squad, Glyph::Squad, "My squad & contracts"),
                (Tab::Budget, Glyph::Budget, "Budget & manager"),
                (Tab::League, Glyph::League, "League results"),
            ] {
                if theme::tab_button(ui, self.tab == tab, glyph, title).clicked() {
                    self.tab = tab;
                }
            }
        });
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let pending = self.game.as_ref().is_some_and(|g| !g.history.is_empty());
        // Changes already in the running game can't be undone here.
        let in_game = self.game.as_ref().map_or(0, |g| g.written_to_game());
        let undoable = !self.live_busy && self.game.as_ref().is_some_and(|g| g.history.len() > in_game);
        ui.horizontal(|ui| {
            let count = self.game.as_ref().map_or(0, |g| g.history.len());
            theme::section_title(ui, &format!("Unsaved changes ({count})"));
            if ui.add_enabled(undoable, egui::Button::new("Undo last")).clicked() {
                let game = self.game.as_mut().unwrap();
                match game.undo() {
                    Ok(text) => self.status = format!("Undone, {text}"),
                    Err(e) => error_dialog("Couldn't do that", &e.to_string()),
                }
                self.after_change();
            }
            if ui.add_enabled(undoable, egui::Button::new("Cancel all")).clicked()
                && confirm("Cancel changes", "Discard all unsaved changes? The save file is not touched.")
            {
                let game = self.game.as_mut().unwrap();
                while game.undo().is_ok() {}
                self.status = if game.history.is_empty() {
                    "All unsaved changes cancelled.".into()
                } else {
                    "Changes cancelled, except those already in the running game.".into()
                };
                self.after_change();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(pending, theme::secondary_button("Save as")).clicked()
                    && let Some(path) = FileDialog::new()
                        .set_title("Save as")
                        .set_file_name(self.file_name())
                        .save_file()
                {
                    self.save(|game| game.write(Some(&path)));
                }
                if ui.add_enabled_ui(pending, |ui| theme::primary_glyph_button(ui, Glyph::Save, "Save")).inner.clicked() {
                    self.save_over(false);
                }
                if ui
                    .add_enabled(undoable, theme::secondary_button("Write into running game (beta)"))
                    .on_hover_text(
                        "Beta, not tried in the game yet. Budget, manager name, contract renewals, transfers and \
                         loans go straight into the game while your Master League is loaded there (Windows only). \
                         No reload needed. The game completes transfers and loans at the end of the day.",
                    )
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.write_to_game(&ctx);
                }
            });
        });
        let mut cancel = None;
        show_scroll_bar(ui);
        egui::ScrollArea::vertical()
            .max_height(if is_low(ui) { 62.0 } else { 132.0 })
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .stick_to_bottom(true)
            .auto_shrink([false, true])
            .id_salt("ops")
            .show(ui, |ui| {
            if let Some(g) = &self.game {
                for (index, op) in g.operations().into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        let removable = !self.live_busy && index >= g.written_to_game();
                        if ui.add_enabled_ui(removable, theme::undo_change_button).inner.on_hover_text("Undo this change").clicked() {
                            cancel = Some(index);
                        }
                        if index < g.written_to_game() {
                            theme::chip(ui, Tone::Ok, "In game");
                        }
                        ui.add(egui::Label::new(op).wrap());
                    });
                }
            }
        });
        if let Some(index) = cancel {
            match self.game.as_mut().unwrap().cancel(index) {
                Ok(text) => self.status = format!("Cancelled, {text}"),
                Err(e) => error_dialog("Couldn't cancel", &e.to_string()),
            }
            self.after_change();
        }
        if !self.status.is_empty() || !is_low(ui) {
            ui.label(RichText::new(&self.status).color(theme::muted(ui)));
        }
        ui.add_space(2.0);
    }

    fn transfer_tab(&mut self, ui: &mut egui::Ui) {
        let Some(game) = &self.game else {
            ui.label("Open an ML save first.");
            return;
        };
        let mine = game.managed_team;
        ui.horizontal(|ui| {
            ui.label("Search");
            if ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Name or ID").desired_width(220.0)).changed() {
                self.results_dirty = true;
            }
            ui.label("From");
            let mut sources = vec![("All clubs".to_string(), SourceFilter::All)];
            if mine.is_some() {
                sources.push(("My club".into(), SourceFilter::Mine));
            }
            sources.push(("No club or national team".into(), SourceFilter::Others));
            sources.extend(self.club_items.iter().map(|(l, i)| (l.clone(), SourceFilter::Club(*i))));
            let text = sources.iter().find(|(_, v)| *v == self.source).map(|(l, _)| l.clone()).unwrap_or_default();
            if let Some(source) = search_combo(ui, "source", 320.0, &text, &mut self.source_filter, &sources) {
                self.source = source;
                self.results_dirty = true;
            }
            let n = self.results.len();
            ui.label(RichText::new(format!("{} {}", fmt_int(n as i64), if n == 1 { "player" } else { "players" })).color(theme::muted(ui)));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Position");
            let before = self.position;
            egui::ComboBox::from_id_salt("position").width(70.0).selected_text(self.position.unwrap_or("All")).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.position, None, "All");
                for name in POSITION_NAMES {
                    ui.selectable_value(&mut self.position, Some(name), name);
                }
            });
            let mut changed = before != self.position;
            ui.add_space(8.0);
            ui.label("OVR");
            changed |= ui.add(egui::DragValue::new(&mut self.ovr.0).range(OVR_RANGE.0..=self.ovr.1)).changed();
            ui.label("to");
            changed |= ui.add(egui::DragValue::new(&mut self.ovr.1).range(self.ovr.0..=OVR_RANGE.1)).changed();
            ui.add_space(8.0);
            ui.label("Age");
            changed |= ui.add(egui::DragValue::new(&mut self.age.0).range(AGE_RANGE.0..=self.age.1)).changed();
            ui.label("to");
            changed |= ui.add(egui::DragValue::new(&mut self.age.1).range(self.age.0..=AGE_RANGE.1)).changed();
            let filtered = self.position.is_some() || self.ovr != OVR_RANGE || self.age != AGE_RANGE;
            let clear = ui.add_enabled(filtered, egui::Button::new("Clear filters")).on_hover_text(
                "Position, OVR and age come from your save, as they are now in your career. Players without them are hidden while a filter is on.",
            );
            if clear.clicked() {
                (self.position, self.ovr, self.age) = (None, OVR_RANGE, AGE_RANGE);
                changed = true;
            }
            ui.add_space(8.0);
            let label = match self.outside_count {
                0 => "Show OTHER players".to_string(),
                n => format!("Show OTHER players ({})", fmt_int(n as i64)),
            };
            let listable = matches!(self.source, SourceFilter::All | SourceFilter::Others);
            changed |= ui
                .add_enabled(listable, egui::Checkbox::new(&mut self.show_outside, label))
                .on_hover_text(
                    "They play for clubs outside the game. The game shows their club as OTHER and doesn't let you sign them. \
                     The date is the end of their contract.",
                )
                .changed();
            if changed {
                self.results_dirty = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!self.results.is_empty(), egui::Button::new("Export CSV")).clicked() {
                    self.export_results();
                }
            });
        });
        ui.add_space(4.0);

        // Detail form sits at the bottom; the table takes the remaining height.
        form_panel(ui, "transfer_form", |ui, tight| self.transfer_form(ui, tight));
        table_panel(ui, |ui| self.results_table(ui));
    }

    fn results_table(&mut self, ui: &mut egui::Ui) {
        let (mut clicked, mut order) = (None, None);
        clickable_table(ui, "players")
            .column(filling_column(180.0))
            .column(Column::exact(48.0))
            .columns(Column::exact(56.0), 2)
            .column(Column::initial(220.0).clip(true))
            .column(Column::initial(170.0))
            .column(Column::exact(80.0))
            .header(theme::HEADER_HEIGHT, |mut header| {
                let titles = [
                    ("Player", Some(SortBy::Name)),
                    ("Pos", None),
                    ("Age", Some(SortBy::Age)),
                    ("OVR", Some(SortBy::Overall)),
                    ("Club", Some(SortBy::Club)),
                    ("Salary/yr (your club)", Some(SortBy::Salary)),
                    ("ID", None),
                ];
                order = sort_header(&mut header, self.results_order, &titles);
            })
            .body(|body| {
                body.rows(theme::ROW_HEIGHT, self.results.len(), |mut row| {
                    let r = &self.results[row.index()];
                    row.set_selected(self.selected == Some((r.source, r.player)));
                    row.col(|ui| {
                        ui.label(&r.info.name);
                    });
                    row.col(|ui| {
                        ui.label(r.info.position.unwrap_or(""));
                    });
                    row.col(|ui| {
                        ui.label(r.info.age.map(|a| a.to_string()).unwrap_or_default());
                    });
                    row.col(|ui| {
                        ui.label(r.info.overall.map(|o| o.to_string()).unwrap_or_default());
                    });
                    row.col(|ui| {
                        ui.label(&r.club);
                    });
                    row.col(|ui| {
                        ui.label(&r.wage);
                    });
                    row.col(|ui| {
                        ui.label(r.player.player_id.to_string());
                    });
                    if row.response().clicked() {
                        clicked = Some((r.source, r.player));
                    }
                });
            });
        if let Some((source, player)) = clicked {
            self.select(source, player);
        }
        if let Some(order) = order {
            (self.results_order, self.results_dirty) = (order, true);
        }
    }

    fn transfer_form(&mut self, ui: &mut egui::Ui, tight: bool) {
        let game = self.game.as_ref().unwrap();
        let outside = self.selected_outside();
        let player = match self.selected {
            Some((source, player)) => {
                let info = self.catalog.get(player.player_id);
                format!(
                    "{}, {}, age {}, OVR {}, {}",
                    info.name,
                    info.position.unwrap_or("-"),
                    info.age.map_or("-".into(), |a| a.to_string()),
                    info.overall.map_or("-".into(), |o| o.to_string()),
                    outside.map_or_else(|| game.source_name(source), outside_club)
                )
            }
            None => "Select a player in the table.".into(),
        };
        let now_at = self.selected.map(|(source, _)| source);
        let mut dest_items: Vec<(String, usize)> = Vec::new();
        if let Some(m) = game.managed_team {
            dest_items.push((format!("★ {} (my club)", self.club_label(m)), m));
        }
        dest_items.extend(self.club_items.iter().cloned());
        dest_items.retain(|(_, club)| now_at != Some(Source::Club(*club)));
        let mode = self.mode();
        let wanted_by = match self.selected {
            Some((_, player)) if mode == Some(Mode::Out) => game.club_with_open_offer(&player).map(|club| game.teams[club].name.clone()),
            _ => None,
        };
        let ends: Vec<Date> = (1..=5).map(|n| game.contract_end_in(n)).collect();
        let loan_ends: Vec<(&str, Date)> = game
            .game_date
            .map(|t| deals::arrival_date(t, self.wait_window))
            .map(loan_ends)
            .unwrap_or_default();
        let loan_possible = matches!(mode, Some(Mode::In | Mode::Out)) && !matches!(self.selected, Some((Source::Others, _)));
        let loan = self.is_loan(mode);
        let ready = self.busy == 0 && mode.is_some();
        let confirm = |ui: &mut egui::Ui| {
            ui.add_enabled(ready, theme::primary_button(ui, if loan { "Confirm loan" } else { "Confirm transfer" })).clicked()
        };
        let about = |ui: &mut egui::Ui| {
            theme::section_title(ui, if loan { "Loan" } else { "Transfer" });
            ui.strong(player);
        };
        let mut confirmed = form_title(ui, about, |ui| tight && confirm(ui));
        ui.horizontal_wrapped(|ui| {
            ui.label("To club");
            let text = self.dest.and_then(|d| dest_items.iter().find(|(_, i)| *i == d)).map_or("Choose a club", |(l, _)| l).to_string();
            if let Some(d) = search_combo(ui, "dest", 360.0, &text, &mut self.dest_filter, &dest_items) {
                self.dest = Some(d);
            }
            ui.add_space(12.0);
            let tick = ui.add_enabled_ui(loan_possible, |ui| ui.checkbox(&mut self.loan, "Loan"));
            tick.response.on_hover_text("The player moves for a while and keeps his contract with his club. Only to or from your club.");
            if tick.inner.changed() {
                // The price of a transfer is no loan fee, and the other way around.
                self.fee = self.starting_fee();
            }
        });
        let money = matches!(mode, Some(Mode::In | Mode::Out));
        let incoming = mode == Some(Mode::In);
        ui.horizontal_wrapped(|ui| {
            ui.label(match (loan, mode == Some(Mode::Out)) {
                (true, true) => "Loan fee received",
                (true, false) => "Loan fee",
                (false, true) => "Fee received",
                (false, false) => "Transfer fee",
            })
            .on_hover_text(
                "For a player you buy, filled in with the median release clause of your similar players (see below). \
                 Leave empty for no fee.",
            );
            ui.add_enabled_ui(money, |ui| ui.add(egui::TextEdit::singleline(&mut self.fee).hint_text("e.g. 12.5m").desired_width(130.0)));
            ui.add_space(8.0);
            if loan {
                ui.label("Loan until");
                let (year, month, day) = &mut self.loan_end;
                ui.add(egui::DragValue::new(year).range(2000..=2150)).on_hover_text("Year");
                ui.add(egui::DragValue::new(month).range(1..=12)).on_hover_text("Month");
                ui.add(egui::DragValue::new(day).range(1..=31)).on_hover_text("Day");
                for (label, end) in &loan_ends {
                    let current = self.loan_end == (end.year, end.month, end.day);
                    if ui.selectable_label(current, *label).on_hover_text(end.to_string()).clicked() {
                        self.loan_end = (end.year, end.month, end.day);
                    }
                }
                return;
            }
            ui.label("Salary per year").on_hover_text("Filled in with a normal salary for him (see below).");
            ui.add_enabled_ui(incoming, |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.salary).hint_text("e.g. 1.2m").desired_width(130.0))
            });
            ui.add_space(8.0);
            ui.label("Contract until");
            ui.add_enabled_ui(incoming, |ui| {
                ui.add(egui::DragValue::new(&mut self.end_year).range(2000..=2150)).on_hover_text("Year");
                ui.add(egui::DragValue::new(&mut self.end_month).range(1..=12)).on_hover_text("Month");
                ui.add(egui::DragValue::new(&mut self.end_day).range(1..=31)).on_hover_text("Day");
                for (n, end) in ends.iter().enumerate() {
                    let current = (self.end_year, self.end_month, self.end_day) == (end.year, end.month, end.day);
                    if ui.selectable_label(current, format!("+{} yr", n + 1)).on_hover_text(end.to_string()).clicked() {
                        (self.end_year, self.end_month, self.end_day) = (end.year, end.month, end.day);
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            if !loan {
                ui.label("Release clause").on_hover_text("Filled in with the median release clause of your similar players. Leave empty for no release clause.");
                ui.add_enabled_ui(incoming, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.release).hint_text("None").desired_width(110.0))
                });
                ui.add_space(12.0);
            }
            ui.label("Arrival");
            ui.add_enabled_ui(loan || incoming, |ui| {
                egui::ComboBox::from_id_salt("transfer_arrival")
                    .selected_text(if self.wait_window { "Transfer window" } else { "Next day (beta)" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.wait_window, true, "Transfer window");
                        ui.selectable_value(&mut self.wait_window, false, "Next day (beta)");
                    })
                    .response
                    .on_hover_text("Transfer window waits until 1 July or 1 January if the window is closed. Next day (beta) skips that wait.");
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| confirmed |= !tight && confirm(ui));
        });
        if (loan || incoming) && !self.wait_window {
            ui.label(
                RichText::new("Next day is beta and bypasses the transfer window. Safety across seasons hasn't been verified in-game.")
                    .color(theme::tone_color(ui, Tone::Warn)),
            );
        }
        if outside.is_some() && mode.is_some() {
            ui.label(
                RichText::new("His club isn't in the game, so the game doesn't let you sign him. Signing him here is untested, so check him after loading.")
                    .color(theme::tone_color(ui, Tone::Warn)),
            );
        }
        if let Some(club) = wanted_by {
            ui.label(
                RichText::new(format!(
                    "{club} has an offer for him open in the game. What the game does with it once he is gone is untested, so answer \
                     it there first if you can."
                ))
                .color(theme::tone_color(ui, Tone::Warn)),
            );
        }
        if incoming && !loan {
            ui.label(RichText::new(self.suggestion_text()).color(theme::muted(ui)));
        }
        for line in self.preview(mode) {
            tone_label(ui, line);
        }
        if confirmed {
            self.do_transfer();
        }
    }

    /// Explains where the prefilled terms of an incoming player came from.
    fn suggestion_text(&self) -> String {
        let Some(t) = self.suggestion else {
            return "No suggestion for this player because his OVR or your squad's contracts are unknown. Enter the fee and salary yourself.".into();
        };
        let ovr = if t.ovr_min == t.ovr_max { t.ovr_min.to_string() } else { format!("{}–{}", t.ovr_min, t.ovr_max) };
        let from_club = matches!(self.selected, Some((Source::Club(_), _)));
        let price = match (t.price_eur, from_club) {
            (Some(p), true) => format!("Fee and release clause {}", self.to_display(p)),
            (Some(p), false) => {
                let why = if self.selected_outside().is_some() { "" } else { " (no club)" };
                format!("No fee{why}, release clause {}", self.to_display(p))
            }
            (None, _) => "No fee or release clause (none of them has a clause)".into(),
        };
        let years = if t.years == 1 { "1 year".into() } else { format!("{} years", t.years) };
        let salary = self.to_display(t.salary_eur);
        let rest = if t.own_salary {
            format!("{years}. Their OVR is too far from his, so the salary of {salary}/yr is his own from the save.")
        } else {
            format!("salary {salary}/yr, {years}.")
        };
        format!("Suggested from the medians of your {} players with OVR {ovr}. {price}, {rest}", t.peers)
    }

    fn squad_tab(&mut self, ui: &mut egui::Ui) {
        let Some(game) = &self.game else {
            ui.label("Open an ML save first.");
            return;
        };
        let Some(club) = game.managed_team else {
            ui.label("Choose the club you manage first (above).");
            return;
        };
        let club = game.teams[club].name.clone();
        let arriving = game.agreed_arrivals();
        let wages = game.wage_bill_eur();
        let committed = game.committed_wages_eur();
        let left = game.finances().ok().map(|f| f.salary_eur - committed);
        let date = game.game_date;
        let expiring = self.squad.iter().filter(|r| Self::is_expiring(r)).count();
        let count = |pick: fn(&Whereabouts) -> bool| self.squad.iter().filter(|r| pick(&r.whereabouts)).count();
        let loaned_in = count(|w| matches!(w, Whereabouts::LoanedIn { .. }));
        let loaned_out = count(|w| matches!(w, Whereabouts::LoanedOut { .. }));
        let muted = theme::muted(ui);
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{club}, {}/40 players", self.squad.len() - loaned_out));
            if arriving > 0 {
                ui.label(format!("{arriving} on the way"));
            }
            if loaned_in > 0 {
                ui.label(format!("{loaned_in} loaned in"));
            }
            if loaned_out > 0 {
                ui.label(format!("{loaned_out} loaned out"));
            }
            ui.label(format!("Wages {}/yr", self.to_display(wages)));
            if committed != wages {
                ui.label(format!("Agreed signings +{}/yr", self.to_display(committed - wages)));
            }
            if let Some(left) = left {
                ui.label(format!("Salary budget left in game {}", self.to_display(left)));
            }
            if let Some(d) = date {
                ui.label(RichText::new(format!("In-game date {d}")).color(muted));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Search");
            ui.add(egui::TextEdit::singleline(&mut self.squad_query).hint_text("Name or ID").desired_width(200.0));
            ui.label("Show");
            let current = SquadView::ALL.iter().find(|(v, _)| *v == self.squad_view).map_or("", |(_, l)| *l);
            egui::ComboBox::from_id_salt("squad_view").selected_text(current).show_ui(ui, |ui| {
                for (view, label) in SquadView::ALL {
                    ui.selectable_value(&mut self.squad_view, view, label);
                }
            });
            ui.add_space(8.0);
            let tone = if expiring > 0 { Tone::Warn } else { Tone::Ok };
            theme::chip(ui, tone, format!("{expiring} contracts end within {EXPIRING_MONTHS} months"));
            ui.checkbox(&mut self.expiring_only, "Show only these");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!self.squad.is_empty(), egui::Button::new("Export CSV")).clicked() {
                    self.export_squad();
                }
            });
        });
        ui.add_space(4.0);
        form_panel(ui, "squad_form", |ui, tight| self.squad_form(ui, tight));
        table_panel(ui, |ui| self.squad_table(ui));
    }

    fn squad_table(&mut self, ui: &mut egui::Ui) {
        let warn = theme::tone_color(ui, Tone::Warn);
        let q = normal(self.squad_query.trim());
        let shown: Vec<usize> = (0..self.squad.len())
            .filter(|&i| {
                let r = &self.squad[i];
                (!self.expiring_only || Self::is_expiring(r))
                    && self.squad_view.shows(r.whereabouts)
                    && (q.is_empty() || normal(&format!("{} {}", r.info.name, r.player.player_id)).contains(&q))
            })
            .collect();
        let (mut clicked, mut order) = (None, None);
        clickable_table(ui, "squad")
            .column(filling_column(180.0))
            .column(Column::exact(48.0))
            .columns(Column::exact(56.0), 2)
            .column(Column::initial(130.0))
            .column(Column::initial(125.0))
            .column(Column::initial(110.0))
            .column(Column::exact(90.0))
            .column(Column::initial(240.0).clip(true))
            .column(Column::exact(80.0))
            .header(theme::HEADER_HEIGHT, |mut header| {
                let titles = [
                    ("Player", Some(SortBy::Name)),
                    ("Pos", None),
                    ("Age", Some(SortBy::Age)),
                    ("OVR", Some(SortBy::Overall)),
                    ("Salary/yr", Some(SortBy::Salary)),
                    ("Contract until", Some(SortBy::End)),
                    ("Release clause", None),
                    ("Months left", None),
                    ("Loan", None),
                    ("ID", None),
                ];
                order = sort_header(&mut header, self.squad_order, &titles);
            })
            .body(|body| {
                body.rows(theme::ROW_HEIGHT, shown.len(), |mut row| {
                    let r = &self.squad[shown[row.index()]];
                    row.set_selected(self.squad_selected == Some(r.player));
                    let expiring = Self::is_expiring(r);
                    let cells = [
                        r.info.name.clone(),
                        r.info.position.unwrap_or_default().into(),
                        opt(r.info.age),
                        opt(r.info.overall),
                        r.contract.map_or("no contract".into(), |c| self.to_display(c.annual_eur() as i64)),
                        r.contract.map_or(String::new(), |c| c.end.to_string()),
                        r.contract.map_or(String::new(), |c| match c.release_units {
                            0 => "none".into(),
                            u => self.to_display(u as i64 * 100),
                        }),
                        opt(r.months_left),
                        r.status.clone(),
                        r.player.player_id.to_string(),
                    ];
                    for text in cells {
                        row.col(|ui| {
                            ui.label(if expiring { RichText::new(text).color(warn) } else { RichText::new(text) });
                        });
                    }
                    if row.response().clicked() {
                        clicked = Some(r.player);
                    }
                });
            });
        if let Some(player) = clicked {
            self.select_squad(player);
        }
        if let Some(order) = order {
            (self.squad_order, self.results_dirty) = (order, true);
        }
    }

    fn squad_form(&mut self, ui: &mut egui::Ui, tight: bool) {
        let game = self.game.as_ref().unwrap();
        let row = self.squad_selected.and_then(|p| self.squad.iter().find(|r| r.player == p));
        let Some(row) = row else {
            theme::section_title(ui, "Contract");
            ui.label("Select a player in the table to renew his contract or release him.");
            return;
        };
        let Some(contract) = row.contract else {
            theme::section_title(ui, "Contract");
            ui.label(match row.whereabouts {
                Whereabouts::LoanedIn { .. } => format!(
                    "{} is {}. His contract stays with his own club, so there is nothing to renew or release.",
                    row.info.name,
                    row.status.to_lowercase()
                ),
                _ => format!("{} has no contract with your club, so there is nothing to renew or release.", row.info.name),
            });
            return;
        };
        let loaned_out = matches!(row.whereabouts, Whereabouts::LoanedOut { .. });
        let status = row.status.clone();
        let name = row.info.name.clone();
        let months_left = row.months_left;
        let ends: Vec<Date> = (1..=5).map(|n| game.contract_end_in(n)).collect();
        let left = game.finances().ok().map(|f| f.salary_eur - game.committed_wages_eur());
        let transfer = game.finances().ok().map(|f| f.transfer_eur);
        let finance_error = game.finance_error.is_some();
        let current = self.to_display(contract.annual_eur() as i64);
        let info = theme::tone_color(ui, Tone::Info);
        let ready = self.busy == 0;
        let apply = |ui: &mut egui::Ui| ui.add_enabled(ready, theme::primary_button(ui, "Apply contract")).clicked();
        let about = |ui: &mut egui::Ui| {
            theme::section_title(ui, "Contract");
            ui.strong(format!("{name}, {current}/yr until {}", contract.end));
            if loaned_out {
                ui.label(RichText::new(&status).color(info));
            }
        };
        let mut renew = form_title(ui, about, |ui| tight && apply(ui));
        ui.horizontal_wrapped(|ui| {
            ui.label("Salary per year");
            ui.add(egui::TextEdit::singleline(&mut self.renew_salary).desired_width(130.0));
            ui.add_space(8.0);
            ui.label("Contract until");
            let (year, month, day) = &mut self.renew_end;
            ui.add(egui::DragValue::new(year).range(2000..=2150)).on_hover_text("Year");
            ui.add(egui::DragValue::new(month).range(1..=12)).on_hover_text("Month");
            ui.add(egui::DragValue::new(day).range(1..=31)).on_hover_text("Day");
            for (n, end) in ends.iter().enumerate() {
                let picked = self.renew_end == (end.year, end.month, end.day);
                if ui.selectable_label(picked, format!("+{} yr", n + 1)).on_hover_text(end.to_string()).clicked() {
                    self.renew_end = (end.year, end.month, end.day);
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Release clause").on_hover_text("Leave empty for no release clause.");
            ui.add(egui::TextEdit::singleline(&mut self.renew_release).desired_width(110.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| renew |= !tight && apply(ui));
        });
        if let (Some(left), Ok(wage)) = (left, self.from_display(&self.renew_salary)) {
            let after = left + contract.annual_eur() as i64 - wage;
            tone_label(ui, self.budget_line("Salary budget left in game", left, after));
        }
        if renew {
            self.renew();
        }
        ui.add_space(6.0);
        ui.separator();
        if loaned_out {
            ui.horizontal_wrapped(|ui| {
                theme::section_title(ui, "Release");
                ui.label("He is out on loan. The game has to end the loan before he can be released.");
            });
            return;
        }
        let remaining = months_left.map(|m| contract.annual_eur() as i64 * m as i64 / 12);
        ui.horizontal_wrapped(|ui| {
            theme::section_title(ui, "Release");
            ui.label("Compensation");
            ui.add(egui::TextEdit::singleline(&mut self.compensation).desired_width(130.0));
            if let Some(remaining) = remaining
                && ui
                    .button("Remaining salary")
                    .on_hover_text("The salary still owed until the contract ends (whole months).")
                    .clicked()
            {
                self.compensation = self.to_display(remaining);
            }
            ui.checkbox(&mut self.release_use_tb, "Pay from transfer budget");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.busy == 0, theme::secondary_button("Release player")).clicked() {
                    self.release();
                }
            });
        });
        if let (true, Some(t), Ok(fee)) = (self.release_use_tb, transfer, self.optional_amount(&self.compensation)) {
            tone_label(ui, self.budget_line("Transfer budget", t, t - fee));
        }
        if finance_error && self.release_use_tb {
            ui.label(
                RichText::new("The budget couldn't be read from this save. Untick \"Pay from transfer budget\" to continue.")
                    .color(info),
            );
        }
        ui.label(
            RichText::new(
                "The player leaves your squad without a club. This isn't tested in the game yet, so check after loading that he is a free agent.",
            )
            .color(theme::tone_color(ui, Tone::Warn)),
        );
    }

    fn budget_tab(&mut self, ui: &mut egui::Ui) {
        let Some(game) = &self.game else {
            ui.label("Open an ML save first.");
            return;
        };
        let finance_error = game.finance_error.clone();
        let manager_error = game.manager_error.clone();
        let saved = game.finances().ok();
        let wages = game.committed_wages_eur();
        let has_club = game.managed_team.is_some();
        let symbol = CURRENCIES[self.currency].0.split(' ').next().unwrap_or("EUR").to_string();
        let rate = self.rate();
        let bump = |field: &mut String, eur: i64| {
            if let Ok(v) = parse_signed(if field.is_empty() { "0" } else { field }) {
                *field = fmt_int(v + (eur as f64 * rate).round_ties_even() as i64);
            }
        };
        ui.add_space(4.0);
        let muted = theme::muted(ui);
        theme::card(ui, |ui| {
            theme::section_title(ui, "Finances");
            if let Some(e) = finance_error {
                theme::callout(ui, Tone::Warn, |ui| {
                    ui.label(format!("The budget can't be edited. {e}"));
                });
                return;
            }
            egui::Grid::new("budget").num_columns(3).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label(format!("Transfer budget ({symbol})"));
                ui.add(budget_field(&mut self.tb.text));
                ui.horizontal(|ui| {
                    for m in [10, 50, 100] {
                        if ui.button(format!("+€{m}m")).clicked() {
                            bump(&mut self.tb.text, m * 1_000_000);
                        }
                    }
                });
                ui.end_row();
                ui.label(format!("Salary budget ({symbol})"));
                ui.add(budget_field(&mut self.sb.text));
                ui.horizontal(|ui| {
                    for m in [5, 20] {
                        if ui.button(format!("+€{m}m")).clicked() {
                            bump(&mut self.sb.text, m * 1_000_000);
                        }
                    }
                });
                ui.end_row();
            });
            ui.add_space(8.0);
            let (tb, sb) = self.typed_budgets();
            let edited = (tb.ok(), sb.ok()) != (self.tb.value, self.sb.value);
            if apply_button(ui, "Apply budget", self.busy == 0, edited) {
                self.apply_finances();
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Both amounts are as shown in the game. You can type amounts like 12,500,000, 12.5m or 750k. They are saved in steps of €100.").color(muted));
            if let Some(f) = saved {
                if has_club {
                    ui.label(
                        RichText::new(format!(
                            "The save stores a yearly salary budget of {}. The game shows it minus your club's salaries of {}, agreed signings included.",
                            self.to_display(f.salary_eur),
                            self.to_display(wages)
                        ))
                        .color(muted),
                    );
                } else {
                    theme::chip(ui, Tone::Warn, "Choose your club first. Until then the salary budget can't be shown as in the game.");
                }
            }
        });
        ui.add_space(8.0);
        theme::card(ui, |ui| {
            theme::section_title(ui, "Manager");
            if let Some(e) = manager_error {
                theme::callout(ui, Tone::Warn, |ui| {
                    ui.label(e);
                });
                return;
            }
            ui.horizontal(|ui| {
                ui.label("Manager name");
                ui.add(budget_field(&mut self.manager.text));
            });
            ui.add_space(8.0);
            let edited = self.manager.value.as_deref() != Some(self.manager.text.trim());
            if apply_button(ui, "Apply name", self.busy == 0, edited) {
                self.apply_manager();
            }
        });
        ui.add_space(8.0);
        let issues = *self.order_issues.get_or_insert_with(|| self.game.as_ref().map_or(0, |g| g.squad_order_issues().len()));
        theme::card(ui, |ui| {
            theme::section_title(ui, "Squad lists of other clubs");
            if issues == 0 {
                theme::chip(ui, Tone::Ok, "Every other club lists all its players.");
                return;
            }
            theme::chip(
                ui,
                Tone::Warn,
                format!("{issues} club(s) leave players out of their squad list. The game shows those players as \"---\"."),
            );
            ui.add_space(8.0);
            if ui.add_enabled(self.busy == 0, theme::primary_button(ui, "Repair squad lists")).clicked() {
                let result = self.game.as_mut().unwrap().repair_squad_orders().map(|_| ());
                self.applied(result);
            }
        });
    }

    fn league_tab(&mut self, ui: &mut egui::Ui) {
        let Some(game) = &self.game else {
            ui.label("Open an ML save first.");
            return;
        };
        if game.managed_team.is_none() {
            ui.label("Choose the club you manage first (above).");
            return;
        }
        let date = game.game_date;
        if self.league_dirty {
            self.refresh_league();
        }
        let tab = match &self.league {
            Some(Ok(tab)) => tab,
            Some(Err(e)) => {
                theme::callout(ui, Tone::Warn, |ui| {
                    ui.add(egui::Label::new(format!("League results can't be changed in this save. {e}")).wrap());
                });
                return;
            }
            None => return,
        };
        let played = tab.fixtures.iter().filter(|r| r.fixture.played).count();
        let muted = theme::muted(ui);
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{}, {played} of {} league matches played", tab.name, tab.fixtures.len()));
            if let Some(d) = date {
                ui.label(RichText::new(format!("In-game date {d}")).color(muted));
            }
        });
        ui.add_space(4.0);
        theme::callout(ui, Tone::Info, |ui| {
            ui.add(
                egui::Label::new(
                    "Play or skip the match in the game, save and go back to the main menu. Then pick it here and \
                     make it a win. The score and the league table change, scorers and player stats stay as played.",
                )
                .wrap(),
            );
        });
        ui.add_space(4.0);
        form_panel(ui, "league_form", |ui, _| self.league_form(ui));
        egui::Panel::right("league_table")
            .resizable(true)
            .default_size(420.0)
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 10, ..Default::default() }))
            .show(ui, |ui| self.standings_table(ui));
        table_panel(ui, |ui| self.fixtures_table(ui));
    }

    fn fixtures_table(&mut self, ui: &mut egui::Ui) {
        let Some(Ok(tab)) = &self.league else { return };
        let (muted, accent) = (theme::muted(ui), theme::accent(ui));
        let mut clicked = None;
        clickable_table(ui, "fixtures")
            .column(Column::exact(56.0))
            .column(Column::exact(96.0))
            .column(Column::initial(170.0).at_least(110.0).clip(true))
            .column(Column::exact(56.0))
            .column(Column::initial(170.0).at_least(110.0).clip(true))
            .column(filling_column(90.0))
            .header(theme::HEADER_HEIGHT, |mut header| {
                for title in ["Round", "Date", "Home", "Score", "Away", "Result"] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                body.rows(theme::ROW_HEIGHT, tab.fixtures.len(), |mut row| {
                    let r = &tab.fixtures[row.index()];
                    row.set_selected(self.league_selected == Some(r.fixture.index));
                    let date = r.fixture.date.map(|d| d.to_string()).unwrap_or_default();
                    let mine = |name: &str, side: u32| {
                        let text = RichText::new(name);
                        if side == tab.club { text.strong().color(accent) } else { text }
                    };
                    let plain = |text: String| if r.fixture.played { RichText::new(text) } else { RichText::new(text).color(muted) };
                    row.col(|ui| {
                        ui.label(plain(r.fixture.round.to_string()));
                    });
                    row.col(|ui| {
                        ui.label(plain(date));
                    });
                    row.col(|ui| {
                        ui.label(mine(&r.home, r.fixture.home));
                    });
                    row.col(|ui| {
                        ui.label(plain(r.score.clone()).strong());
                    });
                    row.col(|ui| {
                        ui.label(mine(&r.away, r.fixture.away));
                    });
                    row.col(|ui| {
                        ui.label(r.result);
                    });
                    if row.response().clicked() && r.fixture.played {
                        clicked = Some(r.fixture);
                    }
                });
            });
        if let Some(fixture) = clicked {
            let club = tab.club;
            self.select_match(fixture, club);
        }
    }

    fn standings_table(&self, ui: &mut egui::Ui) {
        let Some(Ok(tab)) = &self.league else { return };
        let accent = theme::accent(ui);
        table(ui, "standings")
            .column(Column::exact(28.0))
            .column(filling_column(120.0))
            .columns(Column::exact(28.0), 4)
            .column(Column::exact(52.0))
            .column(Column::exact(36.0))
            .column(Column::exact(36.0))
            .header(theme::HEADER_HEIGHT, |mut header| {
                for title in ["#", "Club", "P", "W", "D", "L", "Goals", "GD", "Pts"] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|body| {
                body.rows(theme::ROW_HEIGHT, tab.table.len(), |mut row| {
                    let t = &tab.table[row.index()];
                    let r = t.record;
                    let cells = [
                        // No club has one before the first match.
                        if t.position == u32::MAX { "–".into() } else { t.position.to_string() },
                        t.club.clone(),
                        r.played.to_string(),
                        r.won.to_string(),
                        r.drawn.to_string(),
                        r.lost.to_string(),
                        format!("{}:{}", r.goals_for, r.goals_against),
                        format!("{:+}", r.goal_difference()),
                        r.points.to_string(),
                    ];
                    for text in cells {
                        row.col(|ui| {
                            ui.label(if t.mine { RichText::new(text).strong().color(accent) } else { RichText::new(text) });
                        });
                    }
                });
            });
    }

    fn league_form(&mut self, ui: &mut egui::Ui) {
        let Some(Ok(tab)) = &self.league else { return };
        let row = self.league_selected.and_then(|i| tab.fixtures.iter().find(|r| r.fixture.index == i)).cloned();
        let Some(row) = row else {
            theme::section_title(ui, "Make it a win");
            ui.label("Select a played match in the list.");
            return;
        };
        let at_home = row.fixture.home == tab.club;
        let league = tab.name.clone();
        ui.horizontal_wrapped(|ui| {
            theme::section_title(ui, "Make it a win");
            ui.strong(format!("{league} round {}, {} {} {}", row.fixture.round, row.home, row.score, row.away));
        });
        let (ours, theirs) = self.win_score;
        let (home, away) = if at_home { (ours, theirs) } else { (theirs, ours) };
        let changed = (home, away) != (row.fixture.home_goals, row.fixture.away_goals);
        ui.horizontal_wrapped(|ui| {
            ui.label("Your goals");
            ui.add(egui::DragValue::new(&mut self.win_score.0).range(0..=MAX_GOALS));
            ui.add_space(8.0);
            ui.label("Opponent's goals");
            ui.add(egui::DragValue::new(&mut self.win_score.1).range(0..=MAX_GOALS));
            ui.add_space(8.0);
            ui.label(RichText::new(format!("New score {} {home}–{away} {}", row.home, row.away)).color(theme::tone_color(ui, Tone::Info)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.busy == 0 && ours > theirs && changed, theme::primary_button(ui, "Make it a win")).clicked() {
                    self.make_win();
                }
            });
        });
        if ours <= theirs {
            ui.label(RichText::new("Your goals must be more than the opponent's.").color(theme::tone_color(ui, Tone::Warn)));
        }
        ui.label(
            RichText::new(
                "Only league matches can be changed. This isn't tested in the game yet, so check the result and the table after loading.",
            )
            .color(theme::tone_color(ui, Tone::Warn)),
        );
    }
}

/// Numbered setup step: done/required for a needed step (`Some`), optional otherwise.
fn step_title(ui: &mut egui::Ui, number: usize, title: &str, done: Option<bool>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{number}. {title}")).strong().size(17.5));
        match done {
            Some(true) => theme::chip(ui, Tone::Ok, "Done"),
            Some(false) => theme::chip(ui, Tone::Warn, "Required"),
            None => {
                ui.label(RichText::new("Optional").color(theme::muted(ui)));
            }
        }
    });
}

/// The built-in name lists, the opened game's list on top (the other one
/// fills in players it lacks). Names only.
fn bundled_names(fl27: bool) -> PlayerCatalog {
    let (fl26, fl27_list) = ((FL26_NAMES, "FL2622wc_players.txt"), (FL27_NAMES, "FL2710_players.txt"));
    let order = if fl27 { [fl26, fl27_list] } else { [fl27_list, fl26] };
    let mut catalog = PlayerCatalog::default();
    for (text, source) in order {
        catalog.load_name_list_text(text, source);
    }
    catalog
}

/// Built-in names, then the game folder, then the EDIT file (edited players win).
fn layered_names(fl27: bool, game: Option<&PlayerCatalog>, edit: Option<&PlayerCatalog>) -> PlayerCatalog {
    let mut catalog = bundled_names(fl27);
    for layer in [game, edit].into_iter().flatten() {
        catalog.merge(layer.clone());
    }
    catalog
}

/// The window icon, shown again in the header.
fn logo_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let icon = eframe::icon_data::from_png_bytes(crate::ICON_PNG).expect("bundled icon is a valid PNG");
    let image = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
    ctx.load_texture("logo", image, egui::TextureOptions::LINEAR)
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_jobs(&ctx);
        if ctx.input(|i| i.events.contains(&egui::Event::WindowFocused(true))) {
            // Back from the game, maybe.
            self.check_file();
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.may_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        let dropped = ui.ctx().input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()).filter(|p| p.is_file()));
        if let Some(path) = dropped
            && self.busy == 0
        {
            let ctx = ui.ctx().clone();
            self.open_path(&ctx, path);
        }
        if self.results_dirty {
            self.refresh_results();
        }
        if self.setup && self.setup_auto && self.setup_done() {
            (self.setup, self.setup_auto) = (false, false);
        }
        let setup = self.setup || !self.ready();
        let pending = self.game.as_ref().is_some_and(|g| !g.history.is_empty());
        egui::Panel::top("top").frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(14, 10))).show(ui, |ui| {
            let low = !setup && is_low(ui);
            if !low {
                self.header(ui);
            }
            self.update_banner(ui, &ctx);
            self.newer_file_banner(ui, &ctx);
            if !setup {
                if !low {
                    ui.add_space(6.0);
                }
                self.save_bar(ui, low);
                ui.add_space(6.0);
                self.tabs(ui);
            }
        });
        // Changes made before going back to setup can still be saved there.
        if !setup || pending {
            egui::Panel::bottom("bottom").frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(14, 6))).show(ui, |ui| self.bottom_bar(ui));
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(egui::Margin::symmetric(14, 4))).show(ui, |ui| {
            if setup {
                self.setup_screen(ui);
                return;
            }
            match self.tab {
                Tab::Transfer => self.transfer_tab(ui),
                Tab::Squad => self.squad_tab(ui),
                Tab::Budget => {
                    show_scroll_bar(ui);
                    egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| self.budget_tab(ui));
                }
                Tab::League => self.league_tab(ui),
            }
        });
    }
}

/// The synthetic save the engine's tests use.
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::common::{CLUBS, MANAGED, TempDir, build_data, club_player, write_save};
    use super::*;
    use egui::Vec2;

    /// The app with a save open, managing its club 0.
    fn app_with_save(tag: &str) -> (App, TempDir) {
        let dir = TempDir::new(tag);
        let path = write_save(&dir.0.join("ML00000001"), build_data(false));
        let mut app = App::with(&egui::Context::default(), Settings::default());
        app.opened(MasterLeague::open(&path).unwrap(), None);
        app.refresh_results();
        (app, dir)
    }

    /// Room for a tab in a window of the usual size.
    const ROOMY: Vec2 = vec2(1280.0, 800.0);

    /// Draws one tab in this much room after some input, without a window.
    fn draw(app: &mut App, ctx: &egui::Context, room: Vec2, events: Vec<egui::Event>) -> egui::FullOutput {
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, room));
        ctx.run_ui(egui::RawInput { screen_rect, events, ..Default::default() }, |ui| match app.tab {
            Tab::Squad => app.squad_tab(ui),
            _ => app.transfer_tab(ui),
        })
    }

    /// Clicks the last place on the screen with this text, like a mouse does.
    fn click_text(app: &mut App, ctx: &egui::Context, room: Vec2, text: &str) {
        // A panel takes the height of what is in it a frame or two later.
        for _ in 0..3 {
            draw(app, ctx, room, Vec::new());
        }
        let shapes = draw(app, ctx, room, Vec::new()).shapes;
        let pos = shapes.iter().rev().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
            _ => None,
        });
        let pos = pos.unwrap_or_else(|| panic!("{text:?} isn't on the screen"));
        draw(app, ctx, room, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            draw(app, ctx, room, vec![egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() }]);
        }
    }

    #[test]
    fn a_click_on_a_players_name_picks_him() {
        let (mut app, _dir) = app_with_save("ui-click");
        let ctx = egui::Context::default();
        let row = app.results.iter().find(|r| r.player == club_player(1, 2)).unwrap();
        let name = row.info.name.clone();
        app.query = row.player.player_id.to_string();
        app.refresh_results();
        click_text(&mut app, &ctx, ROOMY, &name);
        assert_eq!(app.selected, Some((Source::Club(1), club_player(1, 2))));

        app.tab = Tab::Squad;
        let name = app.squad[0].info.name.clone();
        click_text(&mut app, &ctx, ROOMY, &name);
        assert_eq!(app.squad_selected, Some(app.squad[0].player));
        // The titles sort the table.
        click_text(&mut app, &ctx, ROOMY, "OVR");
        assert!(app.squad_order == Order { by: SortBy::Overall, down: true });
        click_text(&mut app, &ctx, ROOMY, "OVR");
        assert!(app.squad_order == Order { by: SortBy::Overall, down: false });
    }

    #[test]
    fn the_main_button_is_in_sight_in_a_low_window() {
        let (mut app, _dir) = app_with_save("ui-low");
        let ctx = egui::Context::default();
        // What the parts around it leave for a tab in the lowest window, with a change in the list.
        let low = vec2(950.0, 330.0);
        app.select(Source::Club(7), club_player(7, 2));
        (app.fee, app.salary, app.release) = ("1m".into(), "500k".into(), String::new());
        click_text(&mut app, &ctx, low, "Confirm transfer");
        assert_eq!(app.game.as_ref().unwrap().history.len(), 1);

        app.tab = Tab::Squad;
        let player = app.squad[0].player;
        app.select_squad(player);
        app.renew_salary = "2m".into();
        click_text(&mut app, &ctx, low, "Apply contract");
        assert_eq!(app.game.as_ref().unwrap().history.len(), 2);
    }

    fn sign(app: &mut App, club: usize, j: usize) {
        app.select(Source::Club(club), club_player(club, j));
        (app.fee, app.salary, app.release) = ("1m".into(), "500k".into(), String::new());
        app.do_transfer();
    }

    fn price(eur: i64) -> Option<Terms> {
        Some(Terms { salary_eur: 1_000_000, own_salary: false, price_eur: Some(eur), years: 3, peers: 5, ovr_min: 70, ovr_max: 72 })
    }

    #[test]
    fn your_own_player_starts_without_a_club_and_a_fee() {
        let (mut app, _dir) = app_with_save("ui-own-player");
        app.select(Source::Club(7), club_player(7, 2));
        assert_eq!((app.dest, app.mode() == Some(Mode::In)), (Some(MANAGED), true));
        app.fee = "25,000,000".into();
        app.salary = "1m".into();
        app.select(Source::Club(MANAGED), club_player(MANAGED, 3));
        assert_eq!((app.dest, app.fee.as_str(), app.mode().is_none()), (None, "", true), "no club and fee is picked for you");
        assert_eq!((app.salary.as_str(), app.release.as_str()), ("", ""), "nor is anything left of the last player");
        app.dest = Some(MANAGED);
        assert!(app.mode().is_none(), "he is there already");
        app.dest = Some(9);
        assert!(app.mode() == Some(Mode::Out));
        // The next one can go to the same club, for his own fee.
        app.fee = "3m".into();
        app.select(Source::Club(MANAGED), club_player(MANAGED, 4));
        assert_eq!((app.dest, app.fee.as_str()), (Some(9), ""));
        // Clicking him again keeps what you typed.
        app.fee = "4m".into();
        app.select(Source::Club(MANAGED), club_player(MANAGED, 4));
        assert_eq!(app.fee, "4m");
    }

    #[test]
    fn only_a_player_you_buy_starts_with_the_suggested_price() {
        let (mut app, _dir) = app_with_save("ui-starting-fee");
        app.suggestion = price(25_000_000);
        app.selected = Some((Source::Club(7), club_player(7, 2)));
        assert_eq!(app.starting_fee(), "25,000,000");
        app.loan = true;
        assert_eq!(app.starting_fee(), "", "a transfer's price is no loan fee");
        app.loan = false;
        app.selected = Some((Source::Club(MANAGED), club_player(MANAGED, 2)));
        assert_eq!(app.starting_fee(), "");
        app.selected = Some((Source::Others, club_player(7, 2)));
        assert_eq!(app.starting_fee(), "0");
    }

    #[test]
    fn a_deal_you_cant_pay_for_is_a_warning() {
        let (mut app, _dir) = app_with_save("ui-preview");
        app.select(Source::Club(7), club_player(7, 2));
        let budget = |app: &App| app.preview(app.mode()).into_iter().find(|(_, line)| line.starts_with("Transfer budget")).unwrap();
        app.fee = "50m".into();
        assert!(budget(&app) == (Tone::Info, "Transfer budget 50,000,000 → 0".into()));
        app.fee = "60m".into();
        assert!(budget(&app) == (Tone::Warn, "Transfer budget 50,000,000 → -10,000,000".into()));
    }

    #[test]
    fn nothing_typed_for_one_save_reaches_the_next() {
        let (mut app, _dir) = app_with_save("ui-reopen");
        let path = app.game.as_ref().unwrap().path.clone();
        app.select(Source::Club(7), club_player(7, 2));
        app.select_squad(club_player(MANAGED, 3));
        assert_eq!(app.renew_salary, "1,000,300");
        for text in [&mut app.fee, &mut app.renew_salary, &mut app.renew_release, &mut app.compensation, &mut app.tb.text] {
            *text = "77m".into();
        }
        (app.loan, app.manager.text) = (true, "Typed".into());
        app.opened(MasterLeague::open(&path).unwrap(), None);
        assert!(app.selected.is_none() && app.squad_selected.is_none() && !app.loan);
        for text in [&app.fee, &app.renew_salary, &app.renew_release, &app.compensation] {
            assert_eq!(text, "");
        }
        assert_eq!((app.tb.text.as_str(), app.manager.text.as_str()), ("50,000,000", "Test Manager"));
    }

    #[test]
    fn typed_budgets_and_names_wait_for_their_own_button() {
        let (mut app, _dir) = app_with_save("ui-budget");
        (app.tb.text, app.manager.text) = ("99m".into(), "New Boss".into());
        app.apply_manager();
        assert_eq!((app.tb.text.as_str(), app.manager.text.as_str()), ("99m", "New Boss"));
        app.manager.text = "Next Boss".into();
        app.apply_finances();
        assert_eq!((app.tb.text.as_str(), app.manager.text.as_str()), ("99,000,000", "Next Boss"));
        // What a deal does to the budget shows at once.
        sign(&mut app, 7, 2);
        assert_eq!((app.tb.text.as_str(), app.manager.text.as_str()), ("98,000,000", "Next Boss"));
    }

    #[test]
    fn a_budget_below_zero_can_stay_or_be_raised() {
        let (mut app, _dir) = app_with_save("ui-below-zero");
        // The salaries are higher than the budget: the game shows less than nothing left.
        let committed = app.game.as_ref().unwrap().committed_wages_eur();
        app.sb.text = format!("-{}", fmt_int(committed - 1_000_000));
        app.apply_finances();
        assert_eq!(app.game.as_ref().unwrap().finances().unwrap().salary_eur, 1_000_000);
        app.tb.text = "80m".into();
        app.apply_finances();
        let finances = app.game.as_ref().unwrap().finances().unwrap();
        assert_eq!((finances.transfer_eur, finances.salary_eur), (80_000_000, 1_000_000));
    }

    #[test]
    fn a_change_of_currency_keeps_what_the_fields_mean() {
        let (mut app, _dir) = app_with_save("ui-currency");
        app.select_squad(club_player(MANAGED, 7));
        let contract = app.game.as_ref().unwrap().contract_of(&club_player(MANAGED, 7)).unwrap();
        app.fee = "12.5m".into();
        app.compensation = "abc".into();
        for to in [1, 2, 3, 4, 0, 3, 1, 4, 2, 0] {
            let before = app.rate();
            app.currency = to;
            app.convert_amounts(before);
            let name = CURRENCIES[to].0;
            assert_eq!(app.from_display(&app.fee), Ok(12_500_000), "{name}");
            // An untouched renewal still says exactly what the contract does.
            assert_eq!(app.from_display(&app.renew_salary), Ok(contract.annual_eur() as i64), "{name}");
            assert_eq!(app.renew_release, app.release_text(&contract), "{name}");
            assert_eq!(app.typed_budgets(), (Ok(app.tb.value.unwrap()), Ok(app.sb.value.unwrap())), "{name}");
            assert_eq!(app.compensation, "abc");
        }
        assert_eq!(app.fee, "12,500,000");
    }

    #[test]
    fn changes_count_as_unsaved_until_a_file_or_the_game_has_them() {
        let (mut app, dir) = app_with_save("ui-unsaved");
        assert!(!app.unsaved);
        sign(&mut app, 7, 2);
        assert!(app.unsaved);
        app.game.as_mut().unwrap().undo().unwrap();
        app.after_change();
        assert!(!app.unsaved);
        // A copy has them too, although they still wait for the opened file.
        sign(&mut app, 7, 3);
        app.game.as_mut().unwrap().write(Some(&dir.0.join("copy"))).unwrap();
        app.saved();
        assert_eq!((app.unsaved, app.game.as_ref().unwrap().history.len()), (false, 1));
        sign(&mut app, 8, 3);
        assert!(app.unsaved);
        app.game.as_mut().unwrap().write(None).unwrap();
        app.saved();
        assert!(!app.unsaved && !app.newer_file);
        // Written into the running game.
        sign(&mut app, 8, 4);
        app.game.as_mut().unwrap().mark_written_to_game(1);
        app.after_change();
        assert!(!app.unsaved);
    }

    #[test]
    fn a_save_the_game_wrote_since_is_noticed() {
        let (mut app, _dir) = app_with_save("ui-newer");
        let path = app.game.as_ref().unwrap().path.clone();
        app.check_file();
        assert!(!app.newer_file);
        let mut played = build_data(false);
        played[0x40_0000] ^= 1;
        write_save(&path, played);
        app.check_file();
        assert!(app.newer_file);
        app.opened(MasterLeague::open(&path).unwrap(), None);
        assert!(!app.newer_file);
    }

    #[test]
    fn work_that_breaks_off_still_answers() {
        let mut app = App::with(&egui::Context::default(), Settings::default());
        app.spawn(&egui::Context::default(), || panic!("out of cheese"));
        assert_eq!(app.busy, 1);
        match app.rx.recv_timeout(std::time::Duration::from_secs(20)) {
            Ok(Job::Broken(e)) => assert!(e.to_string().contains("out of cheese"), "{e}"),
            _ => panic!("no answer"),
        }
    }

    #[test]
    fn a_game_folder_is_remembered_once_it_loaded() {
        let ctx = egui::Context::default();
        let mut app = App::with(&ctx, Settings::default());
        app.busy = 1;
        let result = Ok((PlayerCatalog::default(), "D:/Games/FL27".to_string()));
        app.tx.send(Job::Names { from: NameSource::GameFolder, result }).unwrap();
        app.poll_jobs(&ctx);
        assert_eq!((app.settings.game_folder.as_deref(), app.busy), (Some("D:/Games/FL27"), 0));
    }

    #[test]
    fn an_edit_file_that_cant_be_read_doesnt_lock_the_editor() {
        let (mut app, _dir) = app_with_save("ui-edit");
        let path = app.game.as_ref().unwrap().path.clone();
        app.game_names = Some(PlayerCatalog::default());
        assert!(!app.setup_done(), "it is asked for when there is none");
        app.opened(MasterLeague::open(&path).unwrap(), Some(Err(Error::new("Damaged."))));
        assert_eq!((app.edit_error.as_deref(), app.setup_done()), (Some("Damaged."), true));
        assert!(app.status.contains("Damaged."), "{}", app.status);
        app.opened(MasterLeague::open(&path).unwrap(), Some(Ok(PlayerCatalog::default())));
        assert_eq!((app.edit_error.as_deref(), app.edit_names.is_some()), (None, true));
    }

    #[test]
    fn players_on_their_way_are_counted() {
        let (mut app, _dir) = app_with_save("ui-counts");
        assert_eq!(app.squad_counts(false), "20/40 players, 20 contracts");
        sign(&mut app, 7, 2);
        assert_eq!(app.squad_counts(false), "20/40 players, 1 on the way, 20 contracts");
        assert_eq!(app.squad_counts(true), "20/40 players, 1 on the way");
    }

    #[test]
    fn lists_can_be_sorted_by_their_columns() {
        let order = Order { by: SortBy::Name, down: false };
        let by_ovr = order.clicked(SortBy::Overall);
        assert!(by_ovr == Order { by: SortBy::Overall, down: true }, "the best first");
        assert!(by_ovr.clicked(SortBy::Overall) == Order { by: SortBy::Overall, down: false });
        assert!(by_ovr.clicked(SortBy::Age) == Order { by: SortBy::Age, down: false });

        let mut rows = vec![("a", Some(70)), ("b", None), ("c", Some(90)), ("d", Some(70))];
        sort_by_number(&mut rows, true, |r| r.1);
        assert_eq!(rows.iter().map(|r| r.0).collect::<String>(), "cadb", "unknown last, equal ones keep their order");
        sort_by_number(&mut rows, false, |r| r.1);
        assert_eq!(rows.iter().map(|r| r.0).collect::<String>(), "adcb");
        assert_eq!(normal("Martin Ødegaard, Łukasz, Kılıç, Đorđević"), "martin odegaard, lukasz, kilic, dordevic");
        assert_eq!(normal("Kjær, Gießelmann, Eyþór, O\u{2019}Leary, İlkay"), "kjaer, giesselmann, eythor, o'leary, ilkay");
        let mut names = vec!["Zidane", "Özil", "ayew", "Oblak"];
        sort_by_text(&mut names, false, |n| n);
        assert_eq!(names, ["ayew", "Oblak", "Özil", "Zidane"]);
        sort_by_text(&mut names, true, |n| n);
        assert_eq!(names, ["Zidane", "Özil", "Oblak", "ayew"]);

        let (mut app, _dir) = app_with_save("ui-sort");
        app.results_order = Order { by: SortBy::Salary, down: true };
        app.squad_order = Order { by: SortBy::Salary, down: true };
        app.refresh_results();
        assert_eq!((app.results[0].player, app.squad[0].player), (club_player(MANAGED, 19), club_player(MANAGED, 19)));
        assert!(app.results.len() > CLUBS * 20 && app.results.last().unwrap().wage_eur.is_none());
    }

    #[test]
    fn edited_players_win_over_the_game_folder() {
        let info = |name: &str, overall| PlayerInfo { player_id: 1, name: name.into(), position: None, age: None, overall };
        let mut game = PlayerCatalog::default();
        game.players.insert(1, info("Game Name", Some(80)));
        let mut edit = PlayerCatalog::default();
        edit.players.insert(1, info("Edited Name", None));
        let names = layered_names(false, Some(&game), Some(&edit));
        assert_eq!(names.get(1), info("Edited Name", Some(80)));
        assert_eq!(layered_names(false, Some(&game), None).get(1).name, "Game Name");
    }

    #[test]
    fn amounts_accept_grouped_and_short_forms() {
        assert_eq!(parse_amount("12,500,000"), Ok(12_500_000));
        assert_eq!(parse_amount("12,500k"), Ok(12_500_000));
        assert_eq!(parse_amount("12.5 M"), Ok(12_500_000));
        assert_eq!(parse_amount("750k"), Ok(750_000));
        assert_eq!(parse_amount("2k"), Ok(2_000));
        assert!(parse_amount("").is_err());
        assert!(parse_amount("-5m").is_err());
        assert!(parse_amount("12a").is_err());
        assert!(parse_amount("9999999999m").is_err(), "more than any game stores");
    }

    #[test]
    fn commas_and_dots_can_be_either_separator() {
        for (text, amount) in [
            // A comma as the decimal point, as most of Europe and Indonesia write it.
            ("12,5m", 12_500_000),
            ("1,25m", 1_250_000),
            ("0,75m", 750_000),
            ("0,500m", 500_000),
            (",5m", 500_000),
            (".5m", 500_000),
            ("12,5 k", 12_500),
            ("1.250.000,50", 1_250_000),
            ("1.250,5k", 1_250_500),
            ("1,250.5k", 1_250_500),
            // Dots between the thousands.
            ("12.500.000", 12_500_000),
            ("12.500", 12_500),
            ("750.000", 750_000),
            ("1.250m", 1_250_000),
            // The app's own text after a digit was typed into it or deleted.
            ("12,500,00", 1_250_000),
            ("112,500,000", 112_500_000),
            ("1,2500", 12_500),
            ("1250,000", 1_250_000),
            ("12\u{a0}500\u{a0}000", 12_500_000),
        ] {
            assert_eq!(parse_amount(text), Ok(amount), "{text}");
        }
        // 12.5 euros or a forgotten m: no fee is stored for a guess.
        for text in ["12,5", "12.5", "750,00", "0.500", "0,500", "12,", "12.", ",", ".", "1.2.3", "12.50.000", "1,,000", "1,2.345,6", "1.234.5,6"] {
            assert_eq!(parse_amount(text), Err(()), "{text}");
        }
        assert_eq!(parse_signed("-1,234,500"), Ok(-1_234_500));
        assert_eq!(parse_signed(" \u{2212}2m "), Ok(-2_000_000));
        assert!(parse_signed("--2m").is_err());
    }

    #[test]
    fn search_ignores_case_and_accents() {
        assert_eq!(normal("Edin DŽEKO"), "edin dzeko");
        assert_eq!(normal("Müller"), "muller");
    }

    #[test]
    fn signings_get_the_terms_of_squad_players_closest_in_ovr() {
        // (OVR, salary, release clause)
        let squad = [
            (60, 100_000, 0),
            (78, 1_150_000, 20_000_000),
            (80, 1_234_567, 0),
            (81, 2_000_000, 30_000_000),
            (79, 900_000, 25_000_000),
            (82, 1_500_000, 0),
            (90, 9_000_000, 90_000_000),
        ];
        let t = suggest_terms(80, Some(24), Some(400_000), &squad).unwrap();
        assert_eq!((t.salary_eur, t.own_salary), (1_200_000, false), "his own salary isn't needed with players this close");
        assert_eq!((t.peers, t.ovr_min, t.ovr_max), (5, 78, 82));
        assert_eq!(t.price_eur, Some(25_000_000), "median of the peers' clauses, players without one left out");
        assert_eq!(t.years, 3);
        assert_eq!(suggest_terms(80, Some(31), None, &squad).unwrap().years, 2);
        assert_eq!(suggest_terms(80, Some(34), None, &squad).unwrap().years, 1);
        // One clause among the closest players is still the median of those who have one.
        let few = [(70, 500_000, 0), (71, 600_000, 0), (72, 700_000, 10_400_000)];
        assert_eq!(suggest_terms(71, None, None, &few).unwrap().price_eur, Some(10_000_000));
        let none = [(70, 500_000, 0), (71, 600_000, 0)];
        assert_eq!(suggest_terms(71, None, None, &none).unwrap().price_eur, None);
        assert_eq!(suggest_terms(80, None, Some(400_000), &[]), None);
    }

    #[test]
    fn a_signing_far_from_the_squad_in_ovr_gets_his_own_salary() {
        // A strong squad; the clauses still stand for the fee.
        let squad: Vec<(i64, i64, i64)> = (0..12).map(|k| (78 + k, 5_000_000 + k * 1_000_000, 50_000_000)).collect();
        let t = suggest_terms(64, Some(22), Some(123_400), &squad).unwrap();
        assert_eq!((t.salary_eur, t.own_salary, t.price_eur), (120_000, true, Some(50_000_000)));
        // The furthest of the five players decides: 76 has 78 to 82 (6 away), 80 has 78 to 82 (2 away).
        assert!(suggest_terms(76, None, Some(123_400), &squad).unwrap().own_salary);
        assert!(!suggest_terms(80, None, Some(123_400), &squad).unwrap().own_salary);
        assert!(suggest_terms(79, None, Some(123_400), &squad).unwrap().own_salary, "78 to 82 is up to 3 away");
        // Without a readable salary of his own the squad's stays.
        let t = suggest_terms(64, None, None, &squad).unwrap();
        assert_eq!((t.salary_eur, t.own_salary), (7_000_000, false));
    }

    #[test]
    fn half_season_loans_are_offered_only_when_the_season_starts() {
        let date = |y, m, d| Date::new(y, m, d).unwrap();
        let half = |arrival| loan_ends(arrival).iter().find(|(l, _)| *l == "31 Dec").map(|(_, end)| *end);
        // The two windows: 1 July and 1 January.
        assert_eq!(loan_ends(date(2025, 7, 1)), [("31 Dec", date(2025, 12, 31)), ("30 Jun", date(2026, 6, 30))]);
        assert_eq!(loan_ends(date(2026, 1, 1)), [("30 Jun", date(2026, 6, 30))]);
        // Next-day arrivals in the other months.
        assert_eq!(half(date(2025, 6, 1)), Some(date(2025, 12, 31)));
        assert_eq!(half(date(2025, 9, 30)), Some(date(2025, 12, 31)));
        for month in [1, 2, 3, 4, 5, 10, 11, 12] {
            assert_eq!(half(date(2025, month, 1)), None, "month {month}");
        }
        // June belongs to the season about to begin.
        assert_eq!(season_end(date(2025, 5, 31)), date(2025, 6, 30));
        assert_eq!(season_end(date(2025, 6, 11)), date(2026, 6, 30));
        assert_eq!(season_end(date(2025, 10, 11)), date(2026, 6, 30));
    }
}
