# Changelog

Each release on GitHub shows the section for its version.

## v0.7.0

### Added
- Click a column title to sort the players, for example by OVR, age, salary or contract end. A second click turns the
  order around.
- Boardroom asks before it closes when you have unsaved changes, or when the running game still has deals to complete.
- When you saved in the game after opening the save here, Boardroom tells you and offers to open it again. It asks
  before it saves over the newer career, and that one goes to the backup folder.
- A budget or manager name you typed but didn't apply shows "Not applied yet".
- A deal that takes a budget below zero is shown as a warning. So is selling a player another club has an open offer
  for in the game.
- The line above the tabs also counts the players on their way to you, such as "33/40 players, 1 on the way".
- Names with special letters are found without them: "odegaard" finds Ødegaard. In the club lists, Enter picks the
  first club found.

### Changed
- You can type amounts with commas or dots: 12,500,000, 12.500.000, 12.5m and 12,5m all work. Before, 12,5m became
  125 million. When an amount could mean two things, like 12,5 without an m, Boardroom asks you to check it.
- What you typed keeps its value when you change the currency. Before, the number stayed and meant another amount.
- When you pick one of your own players, no club and no fee are filled in. Before, it was the first club of the list.
- Boardroom fits smaller windows, such as on a laptop with 150% scaling. Before, the player table could disappear and
  buttons overlapped.

### Fixed
- In a new career, selling or releasing a player no longer mixes up the line-up of the club he leaves. Before, the
  whole starting eleven could change. If you did that with v0.6.0 or older, check your line-up in the game once.
- In a new career, Boardroom no longer reports hundreds of clubs with broken squad lists. Those lists were fine.
- You can sign players until your squad has 40, the ones on their way included. Before, Boardroom said that the
  contract list was full after 12 signings. It also let you go past 40, where the game can lose a player.
- A player who is on loan can't be bought or loaned until his loan ends, and a player you are already signing can't be
  moved to another club.
- A free agent you send to another club gets a contract there.
- Clicking a player's name selects him. Before, only a click next to the text worked.
- Moves between two other clubs can't be written into the running game. Boardroom now says so, instead of showing an
  error about a contract.
- The player, club and amounts you entered for one save are cleared when you open another.
- When your transfer budget is below zero, you can change your budgets.
- An EDIT file that can't be read no longer keeps you in the setup, and a wrong game folder is no longer remembered.
- A damaged file in the game folder shows an error. Before, Boardroom could wait for it forever.
- Players without a name in the game folder keep the name Boardroom knows, instead of becoming "ID 12345".
- One contract with an odd end date no longer decides when new contracts end.
- The league table shows "–" as the position before the first match, instead of a huge number.

## v0.6.0

### Added
- Players of clubs outside the game are no longer mixed in with the free agents. The game shows their club as "OTHER"
  and doesn't let you sign them. They are hidden until you tick "Show OTHER players" on the transfer tab. They are then
  listed with the end of their contract, and selecting one shows a warning.

### Changed
- The suggested salary now fits players who are much weaker or stronger than your squad. When your five closest players
  aren't all within 2 OVR of him, Boardroom suggests the player's own salary from the save. Before, a weak player
  joining a top club got a star's salary.
- The "31 Dec" button for loans is only there when the loan starts between June and September. A loan that starts in
  January only has "30 Jun". For a loan that starts in June, "30 Jun" is now June of the next year.

### Fixed
- A player you release no longer keeps the end date of his old contract in the save. The game's own free agents don't
  have one, and it made him look like a player of a club outside the game. Players you released with v0.5.0 or older
  still have it, so they are listed as "OTHER".
- Contract and offer numbers above 2,000 are recognised. In a career long enough to reach them, Boardroom wouldn't have
  found your contracts or agreed any deals.

## v0.5.0

### Added
- Boardroom updates itself. When there is a new version, click "Update and restart": it downloads the new version,
  checks that it really comes from Boardroom's release, takes the old one's place and opens again. With unsaved
  changes, or while the running game still has deals to complete, it waits until you click "Restart now".

### Changed
- The download is now called `Boardroom-windows-x64.exe`, without the version, because updates keep the file's name.
  From v0.4.6 or older, download this version by hand once.

## v0.4.6

### Fixed
- Boardroom no longer closes without a word when it can't open its window. When DirectX 12 can't start, it tries
  OpenGL and then drawing on the CPU. When nothing works, it shows a message with the reason.
- When a graphics driver crashes during the start, open Boardroom again: it goes on with the next option, and
  remembers the one that worked until the next version.

### Changed
- On Windows, Boardroom uses DirectX 12 instead of Vulkan, and the power-saving graphics card when there are two.
  An editor doesn't need the gaming one.

## v0.4.5

### Fixed
- The budget, manager name, loans and transfers work in GigaPack-size careers where you changed clubs during a season.
  v0.4.4 fixed such careers only when the seasons followed each other without overlapping.

## v0.4.4

### Fixed
- Loans, transfers and the budget work in GigaPack-size careers after the first season. Before, Boardroom could
  look for the game's lists in the wrong place from the second season on: deals stopped with "This save's transfer
  lists don't match the known layout", and the budget couldn't be found.
- From the second season on, selling or releasing a player takes him off this season's "My Team" list. Before, he was
  taken off the first season's. After a change of club, the manager name is the current club's manager.
- A regen again shows the name of the player whose ID he took, as the game does. v0.4.3 showed "Youth player".
  With a mod that gives regens random names, the name in the game can differ.

## v0.4.3

### Fixed
- A regen who took the ID of a retired player no longer shows that player's name. The save stores no names, so
  he shows as "Youth player" with his ID, and with his own age, OVR and position. Boardroom spots him because he
  is 21 or younger in the save and at least three years younger than the database player with that ID.
- A player's age comes from the save even when his stats in the save can't be read.
- Agreeing a loan no longer needs the game's list of incoming signings, which a loan doesn't use. A save where
  that list holds something Boardroom doesn't recognise can agree loans again.
- When an agreed transfer or loan can't be written, the message says which of the game's lists caused it. A full
  list now says it is full and that you should play on in the game until it has room again. An entry Boardroom doesn't
  recognise is named with its row and its bytes, so a report can be checked without the save.
- **Check for updates** still works when GitHub limits update checks from your network (the "http status: 403"
  error). If GitHub refuses, the app reads the latest version from the release page instead, and if that fails
  too it says so in plain words.

## v0.4.2

### Fixed
- OVR, position and age now come from your save, so they match the game during your career. Before, they came
  from the game database and ignored how players grew or declined. A regen still shows the name of the player
  whose ID he took, because the save holds no names.
- OVR is rounded the same way the game rounds it, and it never goes above 99.
- **Make it a win** also updates both clubs' own league counters (points, wins, goals), which the game keeps next to
  the league table. Before, those kept the old result.
- **Write into running game** finds the career date in the Football Life 2027 update of 22 November 2026 (bigger
  database). Before, it could say no Master League was loaded while your career was open.
- **Write into running game** works when another mod (for example FL Mod Studio) has hooked one of the game's
  transfer routines; the deal goes through that mod's hook, as the game's own calls do. Before, it said the game
  version wasn't supported.

## v0.4.1

### Changed
- Transfer and loan fees automatically update your budget. The optional budget toggle has been removed.
- Arrival timing uses a dropdown. Next day is marked beta, with a warning when selected.
- Undoing an individual change uses a back arrow instead of an X.
- The changes list shows a count, has more room and follows the latest change.

### Fixed
- The check-for-updates icon has a clearer arrow at small sizes.

## v0.4.0

### Added
- Light and dark theme. The app starts light, the moon / sun button at the top switches it, and the choice is
  remembered.
- Icons on the four tabs and on the Save button. Check for updates is a circular-arrow button now.
- Free agents who are in no squad at all can be signed: "No club or national team" now also lists them, and
  players released in the game (for example Rabiot). Before, only national-team players without a club were
  listed. Your club's youth players stay out of the list.
- **Budget & manager** has a **Squad lists of other clubs** check. When clubs leave players out of their squad
  list (shown as "---" in the game), **Repair squad lists** lists them all again.

### Changed
- Plainer wording across the app, with shorter sentences and button names without arrows or dots
  (**Confirm transfer**, **Export CSV**, **Change setup**).
- Larger text, taller table rows and darker secondary text, so small labels and numbers are easier to read.
- New contracts and renewals run five seasons after the current one at most. Longer contracts were reported
  to crash the game at a season change.
- **Write into running game**: when the game doesn't match the save, the message also names the way around it
  (save, exit to the main menu, use Save). When Windows refuses access although Boardroom runs as
  administrator, it says that an antivirus is the usual cause.
- **Make it a win** changes only the two clubs' rows in the table, by the difference between the old and the new
  result. A table with a points deduction, or with matches the database counts without a result in the save, is
  no longer refused, and the deduction stays.

### Fixed
- Sales, releases, moves between other clubs and signings that join right away now also update the club's
  squad order (its Game Plan). Before, a moved player could show as "---" in the game's Squad List, and the
  players after him in the squad could take the wrong places. A starter who leaves is replaced by the first
  substitute of the same kind (goalkeeper or not), who also takes over his set pieces.

## v0.3.7

### Fixed
- "Couldn't read the in-game date from the save" no longer appears for saves whose description shows the date
  in another format, or none at all (#4, a new Football Life 2027 Master League on day 1). The date is now read
  from the game's calendar inside the save; the description is only the fallback, and it may also be written
  year first (`2026/7/1`) or with dashes (`1-7-2026`).

## v0.3.6

### Added
- **My squad & contracts**: search by name or ID, a filter for players in the squad, loaned in or loaned out,
  and a Loan column (also in the CSV export). Players you loaned out are listed now (their contract is still
  yours); players you borrowed show the club they came from and when the loan ends.

### Fixed
- A transfer budget the game took below zero (compensation paid in the game) showed as about €429 million and
  locked budget editing. It is read as negative now; sales add to it, purchases wait until it is high enough.
- After a deal accepted in the game, the game also keeps your transfer budget in your club's record and can
  take it back from there. Budget changes now update that copy too, only when it holds the same amount.
- Agreed deals no longer stop with an error when the game's news list (200 rows) is full: like the game, the
  oldest routine news item at least 60 days old is reused.
- Writing into the running game finds the in-game date in very large saves, where it lies further in memory.

## v0.3.5

### Fixed
- Renewing a player who is **On Hold** now takes him off hold, so he no longer leaves at the end of the
  season (#2). Up to v0.3.4 the contract changed, but the player stayed On Hold in Football Life 2027 saves.
  This works for saved files and for "write into the running game".
- Contract renewals no longer fail with "Couldn't read the in-game date from the save" when the game saved
  during a day and the save shows a time (for example `31/8/2027 14:00`, the last day of the transfer
  window).
