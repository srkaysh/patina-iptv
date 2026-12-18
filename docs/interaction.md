# Interaction contract

The rules for choosing, watching and returning by TV remote, touch, or mouse and
keyboard, including the remote's key tables and the desktops' (Linux, macOS,
Windows) wheel, shortcuts, windows and displays. Platform follow-ups (#87 TV, #88
tablet, #89 desktop) build on this contract rather than defining their own.
[Accessibility](testing.md#accessibility-journeys) has the assistive-technology journeys.

Each rule is marked **Now** (implemented today) or **Planned** (agreed in #86,
not yet built). Update the mark in the change that delivers it. The key tables
describe the code as it is. [Verification](#verification) lists the tests that
cover the **Now** rules. Unmarked statements, such as the principles, are goals that the
marked rules implement; each section states where current behavior still falls
short.

## Contents

- [Principles](#principles), [input modes](#input-modes) and
  [destinations](#destinations)
- Guide: [choosing and inspecting](#choosing-and-inspecting),
  [secondary actions](#secondary-actions)
- Inputs: [remote keys](#remote-keys), [desktop keyboard](#desktop-keyboard),
  [pointer and wheel](#pointer-and-wheel)
- Player: [full screen](#full-screen), [panel timeouts](#panel-timeouts),
  [getting back](#getting-back)
  ([Samsung exit policy](#samsung-tizen-exit-policy),
  [pending device checks](#pending-device-checks))
- Layout: [layout classes](#layout-classes),
  [presentation changes](#what-a-presentation-change-keeps)
- Sound and windows: [which player is heard](#which-player-is-heard),
  [closing](#closing), [displays](#displays-and-hosts),
  [casting](#cast-live-tv), [interruptions](#interruptions-and-the-background)
- [Text entry](#text-entry),
  [empty states](#empty-and-unavailable-states),
  [admission](#admission-and-capability), [verification](#verification)

## Principles

- **Choose to preview, choose again to watch.** In the TV Guide’s preview
  layout, choosing a live channel plays it in the preview, on every input and
  every device; choosing the playing channel again goes full screen on the
  same stream. In the overlay layout and the channel list, which already draw
  over full-screen video, choosing a channel watches it full screen unless the
  viewer has chosen to keep the guide or list open.
- **Layout is appearance, not behavior.** Window size and orientation change
  how content is arranged, never what an action does. The guide layout decides
  only where a chosen channel first plays.
- **Every way in has a way back the viewer can see or find on the input in
  use**: the Back key on a remote, a visible Back button for touch and pointer.
  It returns to the same content.
- **Presentation never plays.** Resizing, rotating, collapsing panes or switching
  input never opens, retunes or stops a stream.
- **Shortcuts are optional.** Long OK, long press, right-click and keyboard
  shortcuts speed things up; no essential action needs one.

## Input modes

The app tracks the last input used, not the device type.

| Mode | Trigger | Shows |
|---|---|---|
| Keys | A remote key or keyboard key | Focus highlight and key hints |
| Touch | A touch | Visible controls; no focus highlight or key hints |
| Pointer | Mouse or trackpad movement or click | Visible controls and hover; no key hints |

- **Now:** all three modes (`iptv_presentation::input_mode::InputMode`). Each
  press records finger versus mouse, trackpad or pen; on desktop, mouse movement
  anywhere (and a sideways wheel in the guide) counts as Pointer, without moving
  focus. A remote's Back counts as a key. The main window starts in Touch on
  phones and tablets (Android and iOS) and in Keys on TVs, desktops and
  terminals; a separate desktop player window starts in Pointer. A tablet with a
  keyboard and mouse switches between modes as each is used.
- **Now:** the first key after touch or a pointer moves focus onto a row on
  screen if the focused channel has scrolled out of view.
- **Now:** a remote key held while touch opens or closes a PIN prompt does
  nothing more until it is released or pressed again: no tap, hold or step
  back acts on the screen the prompt covered or exposed
  ([Taps and holds](#taps-and-holds)).

## Destinations

The navigation rail holds a stable set of destinations
(`iptv_presentation::browse::rail_items`): Search, Live TV, Movies, Shows,
Continue watching, Recently added, Recordings and Settings. Playlists are managed
under Settings.

- **Now:** Live TV is the start screen. With **Play the last channel on start**
  (`general.resume_last_channel`, on by default) the last channel starts full
  screen over it. Back returns to the named guide group the channel was tuned
  from if that group still shows the channel. Otherwise, the guide uses Favorites
  when the channel is a favorite and that category is offered
  (`channels.show_favorites`), or its usual list. The app chooses the list when
  playback starts, after any PIN. Later favorite edits and viewer choices are
  left alone.
- **Now:** Movies and Shows appear before the first playlist and whenever an
  enabled playlist is Xtream Codes or Stalker (even with movie and series import
  off). Once every enabled playlist is M3U, which never carries them, they leave
  the rail and the Movies and Shows screen's own navigation. Recordings follows
  the host's [library rule](platform-support.md#record-now-and-the-recordings-library).
  Continue watching and Recently added appear when any enabled playlist has movies
  or series.
- **Now:** **Settings → Appearance → Categories** has separate switches for
  Favorites, Recently watched, and All channels in the guide, player channel
  list, and multiview picker. The player list follows the **Channel logos**
  setting used in the guide.
- **Now:** **The guide opens on** (`channels.playlist_opens`, beside those
  switches while Favorites is offered) chooses the list the guide shows when
  Patina starts: All channels (the default) or Favorites. Favorites needs a
  favorite in the playlist shown; without one the guide opens on All
  channels. All playlists load one at a time, so until a row is picked
  each one that loads may bring the first favorites. A startup PIN leaves
  the guide selection alone. Once a row is picked, later playlist changes
  preserve the viewer's choice. A resumed channel returns to its saved
  group if that group still shows it. Otherwise, when the guide opened on
  Favorites and lacks the resumed channel, it falls back to All playlists
  in the combined guide or All channels for a single playlist. If the
  All channels category is hidden, the guide uses the channel's own group
  when available (#773).
- **Now:** with **Channel numbers** off (`guide.show_channel_numbers`) no
  channel's name carries its number: the guide's rows, the channel list,
  the banner and info card, the play bar, multiview's tiles and picker, the
  History chooser (numbered from the current catalog, so a refresh while
  it is open shows each channel's number now, or none while it is gone), the
  swipe-to-zap preview and search results. Typed
  numbers still tune (#773).
- **Planned:** the same destinations in every layout class. A compact window
  may present them differently (for example a collapsed rail), but never drops
  one or reorders it.

## Choosing and inspecting

In the guide:

| Target | Remote | Touch | Mouse and keyboard | Result |
|---|---|---|---|---|
| Channel, or program on air | OK | Tap | Click or Enter | Plays in the TV Guide preview |
| Channel already playing live | OK | Tap | Click or Enter | Returns to full screen |
| Past program within the channel's archive | OK | Tap | Click or Enter | Replays from the start |
| Past program without replay, or upcoming program | OK | Tap | Click or Enter | Opens its details |

- **Now:** all four rows (`Ui::watch`). Choosing a new live channel waits for
  `guide.switch_delay` before tuning, so that fast choices skip channels; a
  replay starts at once and goes full screen. On an iPad, a tap on the guide
  beside the open groups column only closes the column.
- **Now:** Up and Down wrap between the first and last channel rows and between
  the first and last displayed groups, on every device.
- **Now:** in the overlay layout and the channel list, **After choosing a
  channel** (`guide.after_choosing`, on desktops and TVs; **Go full screen** by
  default) can keep the guide or the list open after tuning (**Keep it open**).
  A phone or a tablet always goes full screen. It replaced
  `guide.stay_on_guide` and `guide.stay_on_list` (#281): either one stored on
  reads as **Keep it open** while the new choice is not stored. In a compact
  window the guide always shows its preview layout.
- **Now:** moving the focus never tunes a channel unless **Autoplay**
  (`guide.autoplay`) is on, in the guide or the channel list; it then tunes the
  focused live channel after `guide.switch_delay`, and moving on before then
  cancels it. On a desktop and a TV both settings are under Settings → Advanced.
  A phone or a tablet shows them with the guide's settings only while a keyboard
  or D-pad is connected; without one, autoplay is off whatever is stored, and the
  stored values are kept.
- **Now:** opening a program's details or menu never starts playback
  ([Secondary actions](#secondary-actions)).
- **Now:** a screen reader's activation (TalkBack's double tap, VoiceOver's
  and Narrator's activate) is a choice like a tap: a channel row or a
  program cell plays as the table says, and the guide's buttons act. The app
  hears it as a press with no position (`accessibility_visibility`).
- **Now (Android):** the pinned NSH routes hover by `pointerEvents` as it
  routes touches (#192), so touch exploration reaches the guide past the inert
  full-screen layers above it.

### Touch gestures in the guide

- **Now:** a drag decides its direction after 10 points: mostly vertical scrolls
  the channels, mostly horizontal pans the timeline. A diagonal goes the way of
  its larger part and stays that way (on an iPad the channel list's scrolling
  waits for that decision, so a 1.5:1 diagonal pans too: NSH's iOS pan gate,
  `nsh.rev`). A drag released while moving flings and slows down; one the system
  cancels (notification shade, call) stops where it is, without a fling. A drag
  starting on a channel or a program, past or upcoming, never chooses it; under
  the threshold a touch is still a tap (`iptv_presentation::guide::timeline`).
- **Now:** crossing the threshold, in the guide or channel list, cancels a
  preview `guide.autoplay` was waiting to start until the focus moves to another
  channel. It is read from the first finger's own touches, so a drag at the
  list's end that scrolls nothing counts, as does a scroll view taking over a
  finger that moved; a still finger's cancel does not
  (`iptv_presentation::guide::timeline::Threshold`). A tap's own choice still
  plays after its switch delay. Scrolling never tunes, records or opens a menu or
  details (`BrowsePlayback::dragged`; `tests/app/tablet_gestures.rs`).
- **Now:** a timeline pan starting on a channel's program on air keeps that
  channel (by identity) for browse playback while focus moves along the row
  (`iptv_presentation::browse_playback::PanAnchor`): a pending choice still plays,
  and panning back to now starts no preview again. Any other focus move (keys, a
  tap, another list, a zap) ends that hold.
- **Now:** a day of listings that a pan pages in keeps the channels where the
  finger scrolled them.

### Changing channel by touch (#285)

- **Now:** on full-screen live video, swipe up for Ch+ and down for Ch−, along
  the list on screen, wrapping as Ch± does. Past the 10-point threshold the banner
  of the target channel (number, name, program on air) follows the finger;
  releasing past a quarter of the screen's height, or flinging, changes channel
  with a light haptic, and bringing it back does nothing. A swipe starts only 40
  points or more from the screen's edges (left to system gestures). A second
  finger cancels it; horizontal drags are left alone
  (`iptv_presentation::touch_zap`). A swipe is never also a tap on the video:
  Android reports the video's press when the finger lifts anywhere inside it, and
  the app drops that one press. A keyboard's or screen reader's press stays a tap.
- **Now:** a replay, an on-demand title, multiview, the guide's preview and
  anything open over the video take no swipe.
- **Now:** a swipe zaps as Ch± does (`browse_playback::zap_by`): the banner names
  the new channel at once and the stream tunes after `guide.switch_delay`, so a
  burst opens only the last stream. The banner shows whatever
  `player.info_on_switch` says; while the play bar shows, the bar's own line names
  the channel instead.
- **Now:** on desktop, tablet and phone (not TV), the play bar's transport row has
  previous (Ch−) and next (Ch+) buttons either side of Play/Pause during live
  playback (moving together into More when narrow). Full-screen video has "Next
  channel" and "Previous channel" accessibility actions for TalkBack and
  VoiceOver, which take swipes themselves; on an iPad the video is also
  adjustable, so VoiceOver's swipe up and down changes channel.
- **Now:** **Swipe to change channel** (`playback.swipe_to_zap`, on by default,
  offered with a touch screen or pointer) turns the swipe off; buttons and actions
  stay.

## Secondary actions

Program and channel menus (favorites, recording, details, replay) need a
visible entry point for touch and pointer users.

- **Now:** in the guide, the channel list and recordings: Menu on a remote, and
  long OK on Android; M on a keyboard, and Shift+F10 on desktop. Long press and
  right-click open the same menus:
  - On guide channel names and timeline cells, a channel header or a player-list
    row, and for the focused timeline cell or player-list row, the compact
    channel actions. A guide timeline cell's menu is for the selected program's
    time block, on every device.
  - On the program title in the guide's header, its program menu. Screen readers
    can invoke the title's menu action; on iPad, VoiceOver calls it **More
    options**.
  - On a group, the group options. Menu or M on the single-playlist All channels
    group adds a playlist.

  During full-screen TV playback, either OK press and Menu open the
  [play bar](#play-bar).
- **Now:** **More options** in either compact menu gives access to the full
  program, channel and group actions, including live replay, details and favorite
  management, for the captured channel and time block. Back returns to the
  compact menu with **More options** focused; Menu dismisses either menu.
- **Now:** a context gesture moves focus to what it opens the menu for;
  `guide.autoplay` then holds on that channel, after the menu or its details
  close, until the viewer moves the focus to another channel. A choice still
  plays.
- **Now:** while touch or a pointer drives the app, a visible "More options"
  control (⋯) opens actions on channel-list rows and recordings rows, and group
  options in the player's channel list. There it shows only on the shown group,
  so a narrow column keeps its names: a click shows another group, whose row
  then has it. Keys hide these controls; they have Menu (M) and Shift+F10.
  Channel rows hide their ⋯ while multiview picks a channel (rows have no menu
  then).
- **Now:** the guide has no overflow buttons in its header. The ruler shows the
  date and time and offers **Now** after browsing away; drag, wheel or keyboard
  shortcuts browse program time.
- Choose **Channel actions** from a program menu to use that program's
  time block. The channel menu opens on Favorites, followed by the recording
  action for the selected block. A live block can start or stop a recording;
  an upcoming block has no recording action. The player list uses the
  live block. On Linux, macOS and Windows, **Open in new window** plays the
  channel live in a [separate Patina window](#several-players).
- **Reorder channel** and **Reorder channels** open a draft order in the guide
  from channel, group and program menus. OK or Enter picks up or places a
  channel. Up and Down move it one row, and Left and Right move it to either
  end. Touch and mouse users can drag the handles and choose Save or Cancel.
  The playing channel keeps its player surface throughout the edit.
- **Now:** Favorites keep one order across playlists. Each Favorites view (a
  playlist's, or All playlists') shows that order filtered to the favorites
  it can show, and a reorder there trades places among those favorites only:
  another playlist's, a hidden playlist's or a missing channel's favorite
  keeps its place. A new favorite goes last. With All playlists on,
  **Reorder channel** is offered from the Favorites group menu, **Group
  options…** and a channel's menu, once two favorites are shown; the draft
  order there is order only, and each row names its playlist ("Shared ·
  Alpha", spoken "Shared, Alpha"). A Favorites draft follows changes made
  while it is open (a star elsewhere, a refresh, a playlist shown or
  hidden) instead of closing, and closes only below two rows.
- **Now:** a favorite whose channel is not in its playlist's latest update
  is kept in its place and comes back with the channel. A line above the
  Favorites channels says how many there are, with **Review** and a dismiss
  button; it is never a row, so focus, zapping and the draft never land on
  it. When every favorite a view would show is missing, the empty Favorites
  say so and offer **Remove missing favorites…**, which OK reaches with a
  remote. The Favorites group menu offers it too, and hides the line for a
  remote; the player's channel list and the multiview picker say the same
  when they have no favorite to show. Its question keeps the favorites
  unless **Remove** is chosen. It removes those it named that are still
  missing when the removal is saved: a channel an update brought back
  meanwhile stays a favorite, in its place.
- **Reorder groups** in a group's menu uses the same controls in the guide's
  groups column. It starts on the group whose menu you opened.
- **Show favorites only** filters that group. **Guide time offset** corrects
  the times in a provider group in 15-minute steps. Existing recordings keep
  their accepted capture windows.
- **Use external player** applies to explicit channel choices on Android and
  Linux, including choosing an archived program and its **Play from the
  beginning** action. Both honor the same group preference: the menu action
  chooses a starting position, not a different player. The captured group,
  channel and program occurrence are rechecked after PIN entry and before handoff:
  focus changes never substitute a target, and a removed or changed one is
  rejected. A full-screen menu can restart the playing channel even when the guide
  last browsed another group; that unrelated group cannot authorize a handoff.
  Android offers installed video apps; Linux tries VLC, then mpv; other hosts play
  in Patina. The option appears only while such a player is installed, or while it
  is on so it can be turned off. If the player was removed, a choice plays in
  Patina and offers **Turn off external player**, only once playback is
  authorized: canceling its PIN plays nothing and leaves no offer. During an
  Android handoff a media playback foreground service keeps Patina's relay
  running.

### Sports hub

The **Sports hub** rail entry opens the hub. On a fresh visit the first
followed team with a live game, a next game or a covered empty schedule gets
focus. A kickoff outside Today opens in Favorites. Game and empty-row panels
use the guide's context menu.

- With fixture data enabled, leagues configured for on-demand discovery
  fetch when a team or the league is saved, or when the league opens.
  After fixture-data consent, the app warms supported schedules for every
  league with a saved team once per launch. Closing Sports does not restart
  a warm-up canceled by opening it.
  Its row holds focus while fixtures load and through guide and fixture
  refreshes. If a fixture request fails and there is no usable row,
  **Try again** takes focus. Live TV stays available.
- Matchday ordering puts saved clubs first, then live, upcoming and
  finished fixtures in kickoff order, with team names breaking ties.
  Scores do not affect row order. The league tab keeps idle clubs only
  when they are saved.
- The hub header gives the local start time, adding the date when the
  start falls outside today. A single OK hint describes the focused
  cell's preview, full-screen, channels, reminder or replay action.
  The preview label tells the viewer when a second OK fills the screen.
- OK on a live game previews it, and a second OK goes full screen, as in the
  guide. From ten minutes after the fixture starts, when scores are hidden
  and a verified feed has catch-up, OK opens **How would you like to watch?**
  and uses that feed for either choice. **Watch live** has focus in every
  league, including the NFL. Left reaches **Watch from kickoff** (**Watch
  from tip-off** for NBA). With scores shown, OK previews live playback.
  Either named choice opens full screen. Back returns to the game in the hub
  while playback continues. OK on an unsure, unavailable, upcoming or finished
  game opens its panel. OK on a covered empty row opens its panel too. Menu, Hold OK,
  right-click, long press and **⋯** open the panel on any game. Back closes
  the game panel. Touch and pointer get a visible **‹ Back**, and a remote
  gets a one-line hint that says what OK does
  (`stores::sports::options::panel`, `shell/menu_view.rs`). When a game
  panel came from Search, dismissing it or losing its game to a refresh
  returns to Search.
- **Now:** the fixed game header shows the league, matchup and a short local
  game state. A score explicitly revealed for this game appears below the
  matchup. **Where to watch** shows up to three channels with their number,
  name and **Verified**, **Confirmed by you** or **Not verified**. Only a
  **Not verified** row shows the guide title, on one line. Verified and
  viewer-confirmed channels come first, sorted by channel Favorites, number
  of plays in watch history, and channel number. **Show N more channels**
  shows the next page and focuses its first channel. Each page shows at
  most three channels. **Previous channels** goes back one page. Closing
  the panel resets the list.
- The replay action offers the highest-ranked channel with catch-up and names
  it when a different channel ranks first. **Watch from kick-off** appears
  when a match replay opens at kick-off. **Start from beginning** opens the
  programme start. An upcoming game's reminder and a finished game's
  replay keep their usual initial focus.
  **More** offers **Record now** when the top channel can record, one
  **Add to Favorites** or **Remove from Favorites** action, and **Team
  options** for the same team. These use the originating team row, the first
  followed participant when opened without a team row, or the first
  participant in matchup order. **Show the score** stays last.
- When no channel lists the game, the panel explains why and focuses
  **Look for it: <sport> on your channels at <time>**. It opens the guide
  at kickoff, or at the current time for a live game. The header names
  the game and shows the guide's time. The guide shows still-available
  listings for its sport, and Back reopens the game's Sports panel.
  If none match, the header explains when the guide shows all sports or
  when no sports listings are available. Playing a listing goes through the **Is this…?**
  question before it can count as confirmed. A covered empty row’s panel
  focuses the next game’s reminder when available.
  The agenda shows **Not sure which channel** for a possible airing.
- **Premier League guide evidence:** when no channel verifies a fixture,
  Sports can offer a league-only listing that starts at kick-off or a listing
  naming the match with insufficient evidence for verification. It keeps the
  guide's title and programme start for the manual choice. Channels verified
  for an overlapping match are excluded. After full time the guide title is
  withheld and the programme interval is still available for replay lookup.
  The runtime also makes first-run cup listings naming followed clubs
  available to the hub as guide-only entries. These sit outside the league
  schedule and carry no scores.
- After a game is final, **Where to watch** contains replays only, and the
  first verified replay is focused. A candidate replay shows its channel and
  time, asks **Is this…?**, and keeps the guide title hidden. **Show the
  score** stays last. In the Premier League, it puts the revealed home and
  away scores on their own line, or shows **Score not available**. Leaving
  Sports, including opening full-screen playback, clears individual per-game
  score reveals while keeping the session's **Show scores** choice.
- A Premier League replay requests the fixture start within the archive.
  If that time is outside the programme, it starts at the programme's start.
  The playback banner identifies the replay and says scores are hidden.
  At the end the player shows **The replay has ended** and stays on the
  archive until the viewer leaves.
- **Now:** a game that is still live after its guide listing ends shows **Live**
  and **The guide listing has ended** when there is no other current listing.
- **Now:** a postponed game keeps one occurrence in Sports. Its status reads
  **Postponed · New date pending**, with the old kickoff labeled **Originally**
  and no channel availability. A replacement airing belongs to the fixture
  at its new kickoff. A saved club with no replacement date shows the same
  postponed status on its next-fixture row. The reminder is cancelled even
  when the original kickoff is still available for display.
- **Now:** with no followed teams or leagues, Favorites offers **Find a team
  or league**. It opens Sports Search, where a game's options let you add a
  team or league to Favorites. Coverage notices appear here when there are
  follows and their schedule coverage is incomplete or unavailable.
- **Now:** in Explore Sports, the idle preview stays compact and actions wrap
  as needed. **Add a playlist** is available in Today and the league views.
- **Now:** removing a team or league from Favorites asks first, and says
  "The hub order and reminders change for everyone who uses this TV."
- Fresh Sports results omit channels locked by parental controls from the
  game panel and the saved club’s guide-only cup line. A cached game channel
  that needs a PIN shows a lock and withholds the guide title. Starting
  playback uses Live TV admission.
- **Now:** a score shown for one game stays on only until the fan leaves
  Sports, while **Show scores** in the header stays on for the current session
  (defaulting to hidden on a fresh launch).
- **Now:** a game's reported status says more than the clock: a live game
  stays live past its slot, and a postponed or canceled one is not playing
  inside it. A game with no report is **Live** from the start of its slot until
  three hours after it ends. This changes what Sports says, never playback.
- **Now:** rows run the fan's teams first, then live games, then by kickoff,
  then covered empty rows. Two saved teams live both come first, in kickoff
  order (`iptv_presentation::sports::order_rows`). With complete schedule
  coverage, each NFL team keeps a row from the built-in team list. A team
  without a game this week shows **Bye week** in an outlined cell, with
  **Next …** with an opponent and time when known. The fan's own team on a bye keeps its row in
  Today and Favorites.
  In Today and in the compact agenda, a followed NBA team gets **No game tonight** when the complete
  local day's schedule shows no game for it. The row appends
  **Next: Sat 7:05 PM vs Lake City** when a next game is known within the
  look-ahead. Its panel focuses that game's reminder when available.
  Other leagues use **No games scheduled in this window** where their row
  policy and complete coverage permit an empty row. The compact agenda also
  shows these rows, with following teams first and status and next fixture on
  separate lines. A group containing only covered empty rows starts with the
  first one focused. OK or a press opens the same panel. It can show the next game
  beyond the displayed range, up to the league's look-ahead bound. Partial
  coverage leaves a team's absence unknown.
- **Saved club rows:** a fresh fixture gives the club's next date and home
  or away opponent. Only a schedule that covers the full week can establish
  that there is no league game that week. If the entire league week is empty
  and the next fixtures are known, OK on the next date opens that day in the
  timeline. The club panel explains the two-week horizon when there is no
  known next fixture. A first-run cup listing can have its own guide-only
  line. Right focuses it and OK plays its channel through Live TV's PIN and
  capacity checks. If a channel becomes locked, its cached listing no longer
  appears. A saved club whose fixture request fails keeps its row and offers
  **Try again**.
- **Club reminders:** the club panel explains that delivery happens while
  Patina is open. A fresh fixture with partial coverage can support a
  reminder when one of its teams is saved. Other fixtures need certified
  coverage or a verified guide listing. Saving closes the panel. On reopening,
  OK on the saved status leaves the reminder set and Down reaches Cancel.
  The lead follows the fixture when its time changes. A fresh observation
  that removes the time cancels the reminder and updates the club row. The running app rebuilds the reminder
  from saved preferences and shows its message at the bottom without
  interrupting playback or moving focus.
- A saved team’s latest final takes entry focus and keeps its row until that
  team’s next start or 24 hours after the fixture ends, whichever comes first.
  The row shows the replay expiry, with scores hidden until revealed.
  After the final, **Where to watch** offers replays and shows **No replay
  kept** when none are available.
- **Now:** a game outside the visible hours, or clipped narrower than about
  150 points, becomes an edge chip with **‹** or **›**. Choosing it jumps to
  the game. The accessible name includes the matchup and time. The focused
  game always stays a cell. When a compressed gap crosses the center, games
  before it stay on the left.
- **Now:** a listing on the half hour matches a fixture that kicks off up to 29
  minutes later (a :05 or :25 kickoff), but never one that starts earlier or a
  half hour or more later (`iptv_core::sports::kickoff_aligned`).
- **Planned:** **Show** (all, my teams, AFC, NFC, a division), **Order** (A to
  Z, by division) and **Next week** / **This week**.

## Remote keys

What each remote key does on each surface, as a tap and as a hold
(`iptv_nav::Keymap::tv`; in `crates/iptv-app/src/`, `shell/input.rs`,
`playback/player_keys.rs` and `playback/play_bar.rs`). A viewer can rebind keys
in Settings → Remote control (`remote_editor.rs`), which these tables do not
cover.

That page, which also holds the replay seek keys (`catchup.seek_keys`), exists
only while there are keys to set up (`settings::keys`): always on a TV (Remote
control) and a desktop (Keyboard, without the remote-only colour keys, Play,
Pause, Stop and Record); on a phone or tablet only while the device reports a
connected hardware keyboard (Keyboard) or D-pad or game controller (Remote
control), whatever input was used last. Single-key shortcuts work on an Android
keyboard, so they stay remappable while one is attached (WCAG 2.1.4). The
long-press time and a hold in the editor are offered only where keys report
release. Changed keys have no row of their own; the editor's row sums them up.

"–" in a table means the key does nothing there. Keys not listed for a surface
fall back to the global row: Search opens search, Red toggles the favorite,
digits enter a channel number, Play/Pause, Play and Pause play and pause,
Stop stops playback, ⏮ (Previous) is the previous channel and ⏭ (Next) goes
back to live.

### Taps and holds

- **Hold** means the key stays down for `remote.long_press` (400 ms by
  default). Only keys that report press and release tell a hold from a tap: an
  Android remote's or keyboard's and a browser TV's, but not a modified shortcut
  (`Shift+Left`), which reports its press only and is bound for a tap. A desktop
  keyboard reports no holds and has Shift and Menu (`M`) stand-ins.
- A key with a hold action on the current surface waits: released earlier, it
  taps on release; held to the threshold, decided by an auto-repeat or by a timer
  (for remotes that send no repeats), its hold action acts once. Later repeats and
  the release do nothing.
- A key without a hold action acts at once and on each repeat, so a held arrow
  keeps moving. Exceptions that act once per press: Menu (remote or `M`), so a
  menu or the play bar does not flicker, and Favorite toggles, including custom
  bindings.
- A waiting press belongs to the surface it went down on: the keymap's context
  and what owns input within it (the info card and control strip share a context
  but are different surfaces). If the surface differs when the press is decided
  (a touch played a channel or opened More controls, a prompt opened, the guide
  went full screen), the press is dropped, tap and hold alike
  (`iptv_nav::HeldPresses`; logged "dropped: the surface changed"). A surface that
  changes and comes back first counts as unchanged. A dropped Back also takes
  Android's own Back on its release with it. A waiting press replaced by another
  key's (Menu while OK is held on the play bar) stays replaced until released or
  pressed afresh; its repeats start no new press where it did not go down.
- A PIN prompt or the remote editor takes the keys it gets. A press pending from
  before is cut short, and a key the prompt took does nothing more while held (the
  OK that submitted a PIN starts no hold on the video): repeats, release and timer
  stay inert, even after the prompt closes, until the key is released or pressed
  afresh. This holds however the prompt opens and closes, including by touch with
  no key reaching it. A Back held from before the prompt does not dismiss it on
  release, whatever else is pressed meanwhile. A fresh Back closes a PIN prompt
  once, through Android's Back; if touch closes the prompt while Back is down, its
  repeats do nothing and its release takes no step back.
- On a desktop keyboard, a key a PIN prompt took (the Enter that closed it) does
  not repeat until pressed afresh; a held arrow or digit in the prompt acts once.
- A key going down keeps the info card and play bar up until the press is decided,
  even if their timeout is shorter than the hold; input meanwhile (a zap's banner)
  restarts their timeout without shortening that.
- In a replay the seek arrows have no hold: held, they repeat the seek.
- Long Back's release takes no step back.

### Guide keys

| Key | Tap | Hold |
|---|---|---|
| Up / Down | Move between channels, wrapping at the first and last rows. The groups column wraps between its first and last entries. | Repeats |
| Left | Earlier programs, then the groups column, then the rail | The groups column |
| Right | Later programs | Repeats |
| OK | [Choose](#choosing-and-inspecting) | Compact channel actions for the focused program |
| Menu | Compact channel actions; on the groups column, the group's options | – |
| Back | [One step back](#back-order) | Back to the video, when something plays |
| Ch+ / Ch− and Page Up / Down | A page of channels | Repeats |
| Record | Records the focused program if it is on now; on another program it says only a program on now can be recorded | – |
| Guide | – (already the guide) | – |
| Info | – | – |

### Mini-player in the guide

Press Up from Search in the navigation rail to focus the playing video.

| Key | Tap | Hold |
|---|---|---|
| Down | Back to Search in the rail | Repeats |
| Left | The groups column (on release: Left has a hold in the guide) | – (the guide's hold, the groups, does nothing here) |
| Right | The channel rows | Repeats |
| OK | The playing stream full screen, as it plays (no new stream), even if the guide focuses another channel | Opens the play bar full screen |
| Menu | The play bar, full screen | – |
| Back | Back to Search in the rail | The playing stream full screen, as it plays |

### Full-screen live video

| Key | Tap | Hold |
|---|---|---|
| OK | Opens the play bar with Play/pause focused. Over a failed stream, retries. | The [recently watched strip](#recently-watched-strip) (TV) |
| Menu | The play bar (again: hide it) | – |
| Up / Down | Channel up / down (`remote.player_up_down` can make them open the channel list) | Repeats |
| Ch+ / Ch− and Page Up / Down | Channel up / down | Repeats |
| Left | The channel list over the video | The channel list beside the video |
| Right | The previous channel (again: back) | The recently watched channels |
| 0 | Channel number entry | The previous channel |
| Info | The info card alone; again (or over the play bar), the program's details, as the bar's Program details; again, closes them | – |
| Guide | The guide over the video | – |
| Rewind / Fast-forward | – (nothing to seek live) | – |
| Record | Starts or stops recording the playing program | – |
| Back | Hides the info card or play bar; then back to the guide on the playing channel | Stops playback and returns to the guide |

Channel up and down show the next channel's banner at once and tune after
`guide.switch_delay`, so quick presses skip channels.

The program's details have no key of their own by default (#770). Info's first
press already shows the info card, so the details are its second press rather
than a new meaning for it; Guide (`KEYCODE_GUIDE`) opens the guide, and the
colour keys belong to viewers' own bindings. Settings → Remote control offers
**Program details** as an action for any key over the video (player and play
bar contexts), for example Green, as a tap or a hold. Pressed again over the
details over full-screen video, that key closes them, whatever it does
elsewhere in them. Details the guide or search opened keep the key's own
meaning there (bound Record still records). Bound as a hold, its press
over the details waits to tell a tap from a hold too, so the hold closes
them and its tap still does what it does there. A key held down when it
opens or closes the details does nothing more until it is released.

Info shows its details only over a card that Info itself showed, or over the
play bar. The card a replay or a seek shows on its own takes one Info press
first.

Hold OK opens the recently watched strip on a TV (`Keymap::tv`), where it was
the play bar, as a tap is. The strip is a second way to the channels Right
held lists, not their only one. A tap still opens the play bar, and Menu does
too. Hold OK keeps its meaning everywhere else: the compact menu in the guide
and the channel list, the play bar over the info card or the play bar, the
play bar in a replay or video on demand. Phones, tablets and desktops keep the
shared map, where Hold OK opens the play bar. Settings → Remote control offers
**Recently watched strip** as an action for any key over the video, on a TV
only. Off a TV the strip never opens: the editor does not offer it, and a
key bound to it on a TV keeps its own meaning there. A key held down when it
opens the strip does nothing more until it is released (Ch+ bound to it
does not zap under the strip).

### Info card and its action cards

A custom remote binding can open the info card with action cards. The cards
capture Left, Right and OK while they show.

| Key | Tap | Hold |
|---|---|---|
| Left / Right | Move between the action cards (Guide, History, Channels, Favorite, Multiview, More controls) | Repeats |
| OK | Presses the focused action card; with none focused, hides the card | The play bar |
| Up / Down | Channel up / down, the card following | Repeats |
| Menu | The play bar | – |
| Back | Hides the card | Stops playback |

### Replay and seekable video on demand

As full-screen live, except:

| Key | Tap | Hold |
|---|---|---|
| Left / Right (`catchup.seek_keys`: Left/Right, the default) | Choose a seek one time-bar step back or on, shown on the card's bar; it starts after a short pause, or at once on OK | Repeats the step, faster (no hold action) |
| Down / Up (`catchup.seek_keys`: Down/Up) | As Left / Right above, instead of zapping | As above |
| Up / Down (on demand, when not seeking) | Opens the play bar (controls) instead of zapping to live TV | – |
| Ch+ / Ch− and Page Up / Down (on demand) | – (does not leave on-demand playback for live TV) | – |
| OK | Starts a pending seek at once or opens the play bar with Play/pause focused | Same as tap |
| Rewind / Fast-forward | Seek back / on | Repeats |
| ⏭ (Next) | Back to live (a replay) | – |

A seek and a track choice keep the same player. Only a replay's seek opens a
stream (the archive at the new time).

### Play bar

The same play bar appears on tablet and desktop. On TV it has remote focus. It
captures the arrows and OK while it shows, so they never zap or seek behind it.

| Key | Tap | Hold |
|---|---|---|
| Left / Right | Move between the enabled controls (live skips Rewind and Fast-forward); on the timeline, seek | Repeats |
| Down | The timeline (replay or seekable video on demand); elsewhere stays | – |
| Up | Back to Play/pause | – |
| OK | Presses the focused control; on the timeline, starts the seek and returns to Play/pause | Focus back on Play/pause; the repeats press nothing |
| Menu | Hides the bar | – |
| Back | Closes a chooser the bar opened, then the bar | Stops playback |

The remote skips unavailable controls; the advanced strip names the reason where
one applies (for example "Picture in picture · Play a channel first").

While a game plays (Sports), the browsing group ends with **Live games**, one
press Left from the initial Play/pause focus on a TV remote. The label is
visible as the bar opens on TV and on tablets with room for it. It opens the
[recently watched strip](#recently-watched-strip) with its live games first,
on any device and without a setting; it is not there for an ordinary channel.
The bar's top line then names the matchup, with **LIVE**, or a grey **NOT
VERIFIED** while nothing verifies that the channel shows the game.

### Games over the video (Sports)

In Live games, home-first matchups show the home team first. Screen readers
announce the full team names in the same order with a localized connector.

A game started from the Sports hub, from Live games, from Right or from the
kickoff message keeps its channel's entry in the player's history, so the
player shows it as a game (`root::sports_watch`). There is one way to play
each kind of game, and each asks for the PIN the same way:

- A channel the guide verifies goes through the Sports admission
  (`sports_tune`: evidence, PIN, capacity). From the hub it waits the guide's
  **Switch delay**, as a choice in the guide does; over the video it starts at
  once, as a channel chosen there does.
- A channel nobody verified plays as any channel does (`live_tune`, with its
  PIN), full screen, and asks **Is this <game>?**.

Sports inspection reads guide evidence for locked channels after an unlock.
Live games rechecks parental access before offering cached options.

The banner and the info card show the matchup, then its state (Live, Final,
Upcoming, Postponed or Canceled), the channel and how sure Patina is: **On your channels** (verified),
**Confirmed on this TV** (the viewer said so) or **Not verified**. When the
session shows scores, live Sports playback, announcements, play bar tiles,
Live games tiles and Recently Watched lists show scores too. Replays and
**Watch from kickoff** keep scores hidden for the duration of that playback,
in every window. Back from such a replay keeps that game's score hidden in the
hub, its preview caption and Search, and the game panel withholds **Show the
score** for it. Player windows follow the main window's replay.
Back from a replay started in Sports returns to its game. Back from the same
programme opened through Live TV returns to the guide.
A replay banner names kickoff when the archive opens there. If the archive
opens at the programme start, the banner says **Watching from the start**.
When scores are hidden, a channel name containing a score uses a channel label, and
the info card and play bar skip a Next title that names a team in the current
Sports snapshot and contains a number or result wording. Even for other teams,
they hide explicit scores, named scores in highlights and replays, and results
decided on penalties or after extra time. Ordinary titles such as
“How to Draw Animals” and “News at 10-30” still show. With the default TV bindings the
banner says **Hold OK for Live games**. After a switch from another game it
adds **Right: back to <game>**. Right is the previous channel, unchanged.
During the switch delay, the banner and info card show the destination's guide
details. A game started in preview is announced when it first goes full screen.
While Sports is enabled, a game it played comes back through its own path.
Opted-in public fixtures refresh while Live games or a game is active over
video. Live games refreshes its overview leagues even after browsing one
league in the hub.
Game history uses the playlist's channel identity. Info pressed again opens
the program's details, and a third press closes them. A key assigned to
Program details toggles the panel directly.

Back from full screen over a game started from the hub (or switched to from
one) returns to the hub, focused on the game playing, with the video carrying
on in the preview. Returning cancels a pending Sports switch. If the switch
already took over the player, Patina reopens the original preview when it is
still available. Live games enter channel history once the stream is ready.

**Is this <game>?** shows over the video in the corner with **Not sure yet**
(focused), **Yes, keep watching** and **Try <next channel>** (**No, it
isn't** with no other channel). The question explains that Yes saves this
channel for this game on this TV or device and can be undone. It holds the
arrows and OK while it shows. These keys do nothing until released if they
were held when the question opened, so a stray or doubled OK lands on
Not sure yet and saves nothing.

| Key | Tap | Hold |
|---|---|---|
| Left / Right | The previous or next button | – (ignored until released when held as the card opens) |
| OK | Presses the focused button | – |
| Back | Hides the card; the corner tag stays | – |
| Up / Down | Nothing while the card shows | – |
| Other keys (Ch±, Info, Menu, numbers) | As over any video | As assigned |

Anything that opens above the video (a PIN, "Keep this picture mode?", a menu,
the TV play bar or the strip, a channel number being typed) covers the card: it
steps aside, keys and screen reader included, and comes back when that closes.
On desktop the play bar stays hidden while the question's buttons are visible.
The question also steps aside while the Multiview grid is open. Remote keys
that still act on the video can be held for their assigned actions.
A screen reader hears the question once, with the switch when it is visible,
or when the covering overlay closes. It also hears each answer the arrows
move to. While the card or the game panel is open, controls beneath it are
out of the accessibility tree. Toast actions wait out the question.
The game panel's headings are read as text and taking focus skips them.

- **Not sure yet** and Back hide the card. A small **<channel> · Not verified**
  tag stays in the corner. The card does not come back on its own.
- **Yes** saves that this game is on this channel, for this game only and on
  this device, until the game's end plus room for overtime or until Patina
  closes, whichever comes first. For an older replay found through the sports
  guide, the overtime window starts when the viewer confirms it. The toast
  confirms the channel and offers
  **Undo** for touch and pointer. The video keeps playing.
- **Program details** (Info again, or ⓘ) opens the game's panel, where the
  channel reads **Confirmed by you**. On that channel row, press **Menu**,
  hold **OK**, or long press and choose **Forget my answer**. The video keeps
  playing. **Record now** starts a verified current
  airing when recording is available, with the same airing and PIN checks as
  in the hub. A verified channel on another playlist can offer **Switch
  playlist**. Its label follows the score setting for that game. When the
  channel name is masked and no channel number is available, the row can show
  the playlist name to identify the destination.
- **Try <next channel>** switches without saving an answer, skips channels
  gone from the guide or needing a PIN and asks again. After the last, **No,
  it isn't** explains that the provider may not carry the game. The toast's
  **Live games** button opens the strip for touch and pointer. It never takes
  TV focus.

When a Premier League live feed fails, **Try <channel>** on the standard
playback error card tries the highest-ranked other verified airing available
on the current guide. The choice goes through the same admission as the
original feed.

Premier League candidate rows show the possible-channel count, the guide
title and its start time before the game ends. **Look for it** is focused
when there is no verified channel.
The verification card explains an early listing or a league-only title.
**No, try <channel>** tries the remaining candidate channels, ranking channels
that currently require a PIN last. Choosing one uses the guide's PIN path.
The last **No** opens the shared menu with **Look for it** focused and
**Live games** alongside it. Opening the guide closes the rejected feed.
**Not sure yet** keeps the game name in the verification tag. On the remote,
OK shows the banner's verification shortcut for live games and replays. The
next OK brings the card back. After **Yes**, the toast names the channel and
how to forget the answer.

The answers live in the runtime (`Runtime::confirm_sports_channel`,
`unconfirm_sports_channel`, `sports_channel_confirmed`), for this session; the
game panel reads and sets them through `root::sports_watch::{confirm,
unconfirm, is_confirmed}`.

When a reminded game has started on a verified channel, an action toast names
the game and channel and offers **Watch** for touch and pointer. The NFL toast
says **Kickoff**, and the NBA toast, reminder and game panel use **Tip-off**.
Premier League starts use **Kick-off** in the hub, reminder, replay and guide.
The toast leaves focus where it was; on a remote the game is one press away
in Live games. Watch plays it through the game's path, full screen. The advance
reminder uses the official fixture start when known and the guide airing
time otherwise. If the lead time has passed, an upcoming reminder can send
immediately. Native delivery falls back to a toast while Patina is open.
Once saved, the game panel and notice
report the reminder time when system notifications are allowed. With
notifications off, the panel keeps the saved reminder and offers **Enable
notifications**. That action
requests permission or opens notification settings if the Android prompt is
unavailable. The panel refreshes the permission when Patina resumes. Patina
checks again at kickoff while it is open and in the foreground. Reopening
before kickoff rebuilds that check from the saved reminder, even after the
advance notification has fired. Canceling the reminder also dismisses its
Watch toast. The game, its channel and the card belong to a start once its
own playback session is ready or Sports admission accepts reuse of the
current stream. A refused or overtaken start (PIN canceled, no capacity, a
newer tune, a cancel) leaves the previous game association in place.
Temporary retries keep the new choice pending, and a terminal failure clears
it. A channel played another way (the guide, a number) plays as a channel. A
game is forgotten three hours after its listing ends.

#### League wording

Search, the details heading, and the player use the fixture's finished
label. The Premier League uses **Full time**. Its verification copy and guide
return hint call the fixture a **match**. Other leagues use **Final** and
**game**. The strip is called **Live games**.

### Sports wording

League-scoped Sports text follows the fixture’s league. The Premier League
uses **match**, **matches** and **Full time**. The NFL, NBA and college
leagues use **game**, **games** and **Final**. **Live games** is the shared
strip name. Its count uses **match** or **matches** when every unavailable
fixture counted uses that noun. Mixed counts use the shared wording.

### Recently watched strip

On a TV, Hold OK over full-screen live video opens a strip where the play bar
shows (#770); the play bar's **Live games** opens it on any device while a game
plays. From left to right it holds **TV guide**, the live channels
watched before, and **Clear**. While any game is live (Sports), a live games
section comes first: **Sports hub**, then the live games a channel of the
viewer's lists shows, the viewer's teams first. Each tile fits both teams in
the league's display order using stacked names or a pair of codes. Each
shows its channel and
**Playing**, **Your team**, **Not verified** (the channel
reads "Local C?") or **Live**. Native channel labels in live games and
recent tiles use a middle ellipsis when space is tight so the end of the
name stays visible. Above the tiles, the live-games summary gives priority
to the count of games unavailable on the viewer's channels. It uses a shorter
count sentence when space is tight. The focused game's channel takes the
remaining width, with a middle ellipsis for a long name.
The tile marked **Playing** names the channel actually playing. Scores follow
the session's **Show scores** choice (hidden by default and during replays).
Focus opens on the first game
not playing (else Sports Hub). OK on a game plays it through the game's path,
full screen; on the game playing, its banner; on Sports Hub, the hub with the
video in its preview. The channels are the runtime's watch history
(`guide::favorites::recent_channels`, the list Right held opens), newest
first, at most 15. The channel playing and blocked channels are left out. Each
channel shows its logo over its name. Without a logo it shows its number in
the logo's place, also while **Channel numbers** is off
(`guide.show_channel_numbers`). Browser TV shows the channel number before
the name when a logo takes the number's place. The accessible name carries
the number only while **Channel numbers** is on. Clear is an icon whose
accessible name is "Clear recently watched". There is no History item, because
Right held is that list.

While Sports scores are hidden, a saved channel whose name contains an
explicit score uses a score-safe channel label in Recently watched, including
after a restart. Recently watched also withholds programme titles that reveal
a result, even on channels played outside Sports. Both rules apply to visible
text and screen readers.

| Key | Tap | Hold |
|---|---|---|
| Left / Right | The previous or next item, stopping at TV guide and at Clear | Repeats |
| OK | On a channel, plays it live and closes the strip; on TV guide, the guide over the video; on Clear, empties the list | The play bar |
| Up / Down | – (the strip stays) | – |
| Ch+ / Ch− | Channel up / down; the strip stays and follows the new channel | Repeats |
| Menu | Hides the strip | – |
| Back | Hides the strip | Stops playback |

Focus opens on the first channel, the one watched just before the channel
playing. With no channel, it opens on TV guide. Focus follows the item, not
the place: when the focused channel leaves the strip, because another window
played it, focus moves to the first channel, and OK acts only on the item
that is highlighted. A zap still waiting to tune does not change the strip.
Once the list is cleared, the strip keeps TV guide and a dimmed Clear, which
the remote passes by. Clear stays while that history holds channels the
strip leaves out (only the channel playing, or blocked ones), and empties
them. Info over the strip hides it and shows the info card, Info's first
press: the strip is not the play bar, over which Info opens the program's
details. The strip hides after the play bar's delay without
input, and with the bar. A replay, a recording, a movie or an episode has no
strip: there Hold OK opens the play bar.

Clear empties exactly the list on screen, in one press and without a
confirmation: the recently watched live channels (`watch_history`, live
rows) of the playlists the strip lists, the playlist shown or, in a
combined guide, every playlist it combines (`Runtime::clear_recent_channels`,
`Store::clear_live_history`). Right held and the guide's Recently watched
group show that same list, so they empty too. It keeps everything else: the
watch time behind the Most and Least watched sorts (`channel_watch_time`),
other playlists' history, on-demand history and progress (Continue
watching), and this session's previous channel, which Right still returns
to. Settings → History → Clear watch history still clears all of it. When
**Require PIN for** is **Blocked content and settings**, Clear asks for the
parental PIN first, as that Settings action does. In a browser, the list
stays available until the clear succeeds, so a failed save can be retried.
Channels watched while the clear was saving stay in the list.

### Choosers, menus and dialogs

| Surface | Up / Down | OK | Left / Right | Back or Menu |
|---|---|---|---|---|
| Chooser (picture size, tracks, sleep timer, audio delay, history) | Move | Picks and closes; focus returns to the control that opened it | – | Closes; focus returns to that control |
| Program and channel menu | Move | Performs the item | – | Closes; focus returns to the program or channel ([More options](#secondary-actions): Back returns to the compact menu) |
| Program details | – | Records the program | – | Closes |
| Channel list over the video | Move | Plays the focused channel | Left: the groups; Right: back to the channels | Back: from the groups to the channels, then closes; Menu: the channel's or group's menu (also Hold OK) |
| PIN prompt | Move between digits and actions | On a digit after digits typed on number keys, submits; otherwise presses the focused key, so a PIN of any length can be entered on the keypad and Continue submits it. Number keys type digits | Move between digits and actions | Back closes; the content it guarded is not played |
| Settings and other screens | Move | Activates | Move between columns | Back returns to where Settings opened, on the same channel |

Ch+ / Ch− in the channel list zap without closing it.

## Desktop keyboard

One compact set, the same on every desktop; `Mod` is Ctrl on Linux and
Windows and Command on macOS.

| Keys | Does |
|---|---|
| Arrows | Move. Up and Down wrap through the TV Guide's channel rows and groups. |
| Enter | [Choose](#choosing-and-inspecting) |
| Escape, Backspace or Alt+← (also Cmd+[ on macOS), or the mouse's back button | One step back ([Getting back](#getting-back)) |
| / or Mod+F | Search |
| M, Shift+F10 | Menu for the focused program, channel or group |
| Space | Play or pause |
| = and - | Channel up and down (a page in the guide) |
| P | Previous channel |
| N | Back to live |
| [ and ] | Rewind and fast-forward |
| I | Information |
| G | Back to the guide |
| Home | The programs on now |
| Tab, Shift+Tab | The guide's groups column, and back |
| Shift+← and Shift+→, Mod+← and Mod+→ | An hour, a day through the guide |
| 0–9 | Channel number |
| Ctrl+M | Mute or unmute |
| Ctrl+↑ and Ctrl+↓ (Cmd on macOS) | Volume |
| F | Full screen in Patina's window, and back (in each window) |
| O | The guide over the video, and back (in each window) |
| F11 (Linux, Windows), Ctrl+Cmd+F (macOS) | The operating system's full screen for the window |
| Ctrl+N (Linux, Windows), Cmd+N (macOS, also File ▸ New window) | [New window](#several-players) |
| Mod+, (macOS) | Settings |

- **Now:** the set above (`crates/iptv-app/src/kit/input.rs`,
  `shell/input.rs`). macOS also has its menu bar (`shell/desktop.rs`); Linux
  and Windows draw none.
- **Now: a shortcut belongs to the window that has the keyboard focus.**
  Keys pressed in a second player window control that window only (its
  player and its own guide, the view keys F and O, channel numbers and
  Search too), and the main window's keys its own.
- **Now:** text fields keep their keys ([Text entry](#text-entry)).

## Pointer and wheel

| Where (desktop) | Vertical wheel or two-finger swipe | Horizontal swipe, or Shift + wheel | Right-click | Visible way in |
|---|---|---|---|---|
| Guide | Moves through the channels | Moves through program time | Channel menu on a channel name or program cell | Long press or Menu key |
| Guide's program title in the header | Nothing | Nothing | Program menu | Long press; More options in compact channel actions |
| Guide's groups column | Scrolls the groups | Nothing | Group options | Long press or Menu key |
| Channel list over the video | Scrolls the channels | Nothing | Channel menu | ⋯ at the end of each row |
| Channel list's groups column | Scrolls the groups | Nothing | Group options | ⋯ on the shown group's row |
| Movies and Shows posters | Scrolls the posters | Nothing | Nothing | — |
| Recordings | Scrolls the recordings | Nothing | The recording's actions | ⋯ at the end of each row |

- **Now:** all rows above (`crates/iptv-app/src/guide/grid/wheel.rs`,
  `screens/channels_view.rs`, `playback/panels.rs`,
  `screens/recordings_view/rows.rs`). A wheel, a right-click or a ⋯ never
  plays, tunes or stops anything.
- **Now:** hovering never changes the channel or the focus that playback
  follows. Moving the mouse over full-screen video shows the player's
  controls for a while.

## Full screen

"Full screen" means the video fills Patina's screen or window. On desktop it
never resizes the operating-system window; that is a separate action
(double-click on the video, F11 or Ctrl+Cmd+F, or the window's own control).

- **Now (desktop):** a double click on the video toggles the operating system's
  full screen for that window, and plays nothing again. Escape first leaves the
  operating system's full screen, then the player's panels, then Patina's full
  screen.

## Panel timeouts

- **Now:** the play bar hides after three seconds without use; a chooser it
  opened keeps it up. The info card hides after `player.controls_panel_timeout`;
  a key keeps it up. These, the banner, the control strip and multiview's pointer
  chrome never hide sooner than Android's recommended accessibility timeout. Their
  own timeouts are fixed on handhelds and desktop; TV keeps them under Advanced
  settings.
- **Now:** with a screen reader on (WCAG 2.2.1), the play bar over full-screen
  video, multiview's pointer chrome (on the bar's timer;
  `iptv_presentation::play_bar`) and the remote's panels
  (`iptv_presentation::panels`) stay until the viewer hides them (for the bar: a
  double tap on the video, Back, or a key off a TV). All of them also stay while
  Android's Switch Access or iPadOS Switch Control runs.

## Getting back

Back from full screen returns to where the viewer chose: the guide on the
chosen channel, Recordings for a recording, a movie's or a show's details,
or the multiview grid for a tile.
In the guide the playing stream continues in the preview or behind the guide,
and focus on a live channel follows the clock to the program now on air.

| Input | Way back from full screen |
|---|---|
| Remote | Back |
| Touch | Back gesture where the platform has one, and a visible Back button |
| Mouse and keyboard | Escape or Backspace, and a visible Back button |

- **Now:** visible Back and Close follow the input mode on hosts with a remote
  Back key: a TV used by touch or a pointer shows them, and a remote key hides
  them again. Tablets and desktops always show them, keyboard users included.
  The play bar shows a Back button except on TVs and terminals
  (`Ui::back_controls`). List editing keeps its host's model (dragging with Save
  and Cancel, or OK and the arrows) whichever input drives it.
- **Now:** closing a chooser, menu, PIN prompt or settings screen restores focus
  by content identity (the control, program or channel), not by row position, also
  after the list was refreshed or reordered.

### Back order

**Now:** Back, Escape and Backspace dismiss the nearest surface, one step per
press (`go_back` in `crates/iptv-app/src/shell/back.rs`). The main steps:

1. A channel number being typed.
2. A PIN prompt, then a screen opened over the app (wizard, Movies and
   Shows, Recordings, Settings and its sub-screens).
3. A chooser, then a menu or program details.
4. Search, the channel list over the video, the multiview picker.
5. On desktop, restore the main player's window from the operating system's full
   screen.
6. Over video: the info card or the play bar.
7. Full-screen video: back to where it was chosen (the guide on the playing
   channel, Recordings for a recording, a title's details, the multiview grid for
   a tile). The stream keeps playing in the mini-player or behind the guide.
8. In the guide over the video (the overlay layout while a channel plays), back
   to the video.
9. In the guide: the hint card, the programs on air (from a past or upcoming
   program), the groups column, the rail, then [leave](#leaving-the-app).
   `guide.back_returns_to_now` is retired and its stored value ignored (#281).

Long Back is covered under [Remote keys](#remote-keys); player windows have their
own Escape rule ([Closing](#closing)).

### Returning to playback

- **Now:** from the guide, OK on the mini-player, OK on the playing channel, Back
  in the guide over the video and a hold of Back all return the playing stream
  to full screen without opening it again.
- **Now:** Back from a movie or an episode played full screen, by any
  input, returns to its details over the video on the same player, nothing
  opened again: a movie on Play or Resume, a series with the played episode
  and its season selected (`vod_view::return_from_player`; the play bar's ‹
  reads Movies or Shows). Back from the details returns to the list or
  shelf the title was chosen from, on that title, and from there to the
  guide, the title playing on in the preview (#147). The list opens
  scrolled to that title however deep it is (#176), and its card (a
  movie's, or the series' of the episode played) shows the progress just
  watched without the list being read again (#177).
- **Now:** an episode ending never changes the screen on its own
  (`vod_view::observe`). With `vod.autoplay_next_episode` on, the next episode
  plays where the viewer is: full screen, or in the preview behind that series'
  details, selected with its season (Play or OK takes it full screen). With
  autoplay off, or when the next episode would need a PIN: from full screen the
  series' details open on it, and on those details playback stops and selects it;
  both say "Ready for the next episode". Anywhere else (a list or shelf, the
  guide, another title's details, settings), playback stops as after the viewer's
  Stop, and the series' card and Continue watching hold the next episode. Its PIN
  is asked only when the viewer plays it (#187).

### Leaving the app

- **Now:** where Back ends navigation (the guide's rail with nothing open, and
  nothing playing behind the overlay layout; the first-run welcome; library
  recovery with details closed), the app registers no Back handler, unless a
  channel number or a pending Long Back release is active.
- **Now (Android handhelds):** top-level Back goes to the system, returning home
  in one press, with the system predictive preview where available (Android 13/14
  needs the developer animation option; 15+ enables it by default for opted-in
  apps).
- **Now (Android TV):** **Press Back twice to leave** (**Settings → General**,
  `general.double_back_to_exit`) is on by default. While enabled, the app keeps
  the handler on the guide's rail: the first Back shows an exit message, and Back
  again while the message is visible returns to the launcher. Turning it off
  returns to single-press exit. The message normally lasts two seconds and
  follows longer Android accessibility timeouts.
- **Now (desktop):** Escape at a root does nothing; the window
  [closes](#closing) the operating system's way.
- **Now (Samsung Tizen):** Return at the top level opens **Close Patina?**
  ([exit policy](#samsung-tizen-exit-policy)).
- The former `general.confirm_exit` and `general.confirm_exit_window` settings
  are not offered, and stored values are ignored.

### Samsung Tizen exit policy

Patina follows Samsung's [Terminating Applications
guide](https://developer.samsung.com/smarttv/develop/guides/fundamentals/terminating-applications.html)
for both hosts (decided 2026-11-25). Both retain the handler at their roots and
ask "Close Patina?" with No focused; the NSH host includes recovery with details
closed. Back or No dismisses the question and Yes leaves. The bridge moves to No
with Left, to Yes with Right, and toggles with Up/Down; the NSH chooser clamps:
Up or Left selects No, Down or Right selects Yes. Return elsewhere goes back,
and neither host registers Exit, leaving it and held Return/Exit to the TV. The
[certification
checklist](https://developer.samsung.com/smarttv/develop/development-checklist/common.html)
item CO-US-05 describes an immediate close for the same home-screen press, so
Seller Office acceptance of the confirmation is an open question. If Samsung
rejects it, both hosts change together.

A system IME or popup is separate from the app-rendered exit question. App
termination on Exit over Patina's question is an implementation inference
pending TV observation. CO-US-04's popup-closing rule has no stated exclusion
for app popups, so this also needs owner/Samsung clarification.

### Pending device checks

These Back and exit checks (#277, tracked in
[#331](https://github.com/teng-lin/patina-iptv/issues/331)) need physical
hardware; headless and emulator results do not count.

| Target | Required observations |
| --- | --- |
| Android phone, API 34 or later | At the guide rail, the first-run welcome and library recovery with details closed, a committed edge gesture shows the predictive home preview and returns home, and a canceled one keeps Patina on the same screen. Forms and open recovery details still consume the first Back. |
| Both Tizen hosts | Return shows the question in the TV's language with No focused, at the guide rail and at first-launch setup (bridge) or the first-run welcome and recovery (NSH host). OK on No and Back dismiss it; Yes exits. On the NSH host, open recovery details consumes Return first. |
| Both Tizen hosts, Exit | Exit leaves through the system from an app page. Record what it does over Patina's question, and that it dismisses the TV's own keyboard or popup before the app ends. |
| Both Tizen hosts, held Return/Exit | The firmware ends the app without needing Yes, from an app page and from the open question. |
| Tizen 5.5 bridge | In a non-English TV language, the Worker loads the packaged `i18n/<tag>.tsv` and the question uses it. |
| Seller Office | At the first submission, confirm that the home-screen confirmation is accepted (CO-US-05). |

A partial phone run on 0.1.9 returned home from welcome and the guide rail, but
repeated swipes on library recovery with details closed did not leave, and the
predictive preview was not verified
([record](https://github.com/teng-lin/patina-iptv/issues/331#issuecomment-7172256362)).

Use synthetic playlists and a dedicated test application or profile, never a
household one. Record physical and emulator runs separately, with the commit,
NSH revision, package SHA-256, device, OS or firmware, input mode, language and
observations. The pinned NSH Tizen renderer does not carry the app's
accessibility metadata into its page DOM, so check popup operation and Voice
Guide speech separately.

## Layout classes

One core policy picks the arrangement from the available logical window space,
the text size and the host's capabilities. Breakpoints come from what the content
needs at the current text size, not from the device type.

| Class | Arrangement |
|---|---|
| Expanded | Guide beside the player (preview layout), or VOD list beside details |
| Medium | Panes side by side where both stay usable; otherwise the compact arrangement |
| Compact | One pane at a time; the other is one action away |

- Below the space a pane needs, the layout collapses rather than shrinking text
  or touch targets further.
- Remote focus treatment does not change with window size.
- **Now:** the class policy (`iptv_presentation::layout::Class`): Compact below
  620 points and Expanded from 960, each divided by the text factor (guide scale
  times text size, the app's own times the system's: Android font scale or iOS
  Dynamic Type). Search's two-row header uses Compact.
- **Now:** the guide scales from 1.0 to 0.8 with the desktop window
  (`crates/iptv-app/src/kit/scale.rs`). Tablets keep full sizes in every window
  (Android screens; iPad full screen in either orientation, Split View, Slide Over
  and Stage Manager). A phone draws the guide at 0.7 (rows 50 → 35 dp, type
  20 → 14), with the system font scale still on top. For now a phone (smallest
  width under 600 dp, not a TV) runs in landscape (#168), either side as the
  rotation lock allows, until portrait has its own design. Tablets, an unfolded
  phone and TVs rotate freely. The one exception is Sports (owner, 2026-12-16):
  while its hub is on screen the app asks the host for landscape (the device
  observer's `landscape` prop), and Android asks for it on either side past the
  rotation lock, on phones and tablets alike; a TV, split screen and picture in
  picture are left alone. The app gives the orientation back when the hub is
  left, including for full-screen play from it. It is a request: Android 16 and
  later [ignores it on displays 600 dp and wider](https://developer.android.com/about/versions/16/behavior-changes-16)
  (many tablets and unfolded phones) unless the device is set to honor it, so
  those can stay in portrait. A window that is not turned (there, on an iPad for
  now, or a desktop window) keeps the portrait agenda layout when it is taller
  than wide.
- **Now:** the guide's header (`iptv_app::layout::GuideHeader`) puts its date and
  time ruler under the preview and focused program in Compact, and in Medium where
  the program needs more room. The preview stays top left and shrinks to leave
  that row room, never below 64 points tall (keeping the corner ‹ inside it). A
  short window instead grows the header, for the preview and the focused program's
  title and times (wrapped as the column makes them), up to 55% of its height (70%
  at accessibility text sizes) so the rail and guide keep room; shorter still
  squeezes them, the description giving way first. Times wrap onto a second line
  rather than clip, parts wider than the column wrap within it, the title stays on
  one truncated line and the date stays within the channel column. Guide rows take
  the full width below the header in every class.
- **Now:** a Compact window at least 1.6 times as tall as wide (upright phone,
  narrow portrait Split View) stacks the header: preview across the width inside
  its margins, then the focused program, then the ruler. It keeps the same 55%
  (70%) limit. Where it would pass that, or below the 1.6 ratio (a 400 × 600
  desktop window is 1.5; a phone on its side), the preview stays beside the
  program.
- **Now:** the player's channel list keeps its columns inside the window
  (`iptv_app::layout::ListPanel`): the groups column first, then the list in what
  is left. In the preview layout the video goes beside them only where it keeps
  160 points of width; a narrower window (an upright phone) leaves it full screen
  under the list, as the overlay layout does.
- **Now:** in Movies and Shows, details replace the list in every class and the
  poster grid reflows its columns. In Compact, an empty catalog (no titles,
  nothing filtered) is a pane of its own: its message and action take the width
  beside the rail (Close and the destinations), which stays narrow even with the
  remote on it, and the categories, with nothing to filter, give way
  (`iptv_presentation::vod::Screen::one_pane`).
- **Planned:** collapsing the categories beside the posters in Compact; until then
  they share the width with the poster grid.
- **Now:** the play bar places its controls by function, in the same order and
  the same three clusters on every device (#478): at the leading edge, packed
  from it, Mute, Volume, Listen, Display, Tracks, then Channels, Search and
  Guide; the transport centered (Previous channel, Rewind, Play/pause, Fast-forward,
  Next channel); at the trailing edge, packed against it, Favorite, Program
  details and Record, then Multiview, New window (desktops with player
  windows), Picture in picture, Cast and Full screen, then More. The room to
  spare lies on either side of the transport; a side too wide for half the
  row moves the transport toward the other side only as far as it needs. For
  the remote, Guide is still the step before the transport and Favorite the
  step after it: on a TV's live bar, whose transport is Play/pause alone,
  they are one step either side of it. Every
  control the device offers shows when the row has room, and More then does
  not. A narrower row keeps what the input uses most: a TV's remote keeps
  Guide, Favorite and Channels; a desktop keeps Mute, full screen and the
  channel buttons; touch keeps the channel buttons, Guide, Favorite and the
  ways to watch, and gives up Display and Record first. The channel buttons,
  and Rewind with Fast-forward, stay together. A phone uses 44-point buttons
  and 12-point side margins.

  Tracks (CC) shows whenever the device plays a stream, choice or not
  (#486), so the bar keeps its layout: it opens Subtitles, which says "No
  subtitles available" when the stream has none, then lists Audio and Video
  when the stream offers a choice of them, each opening its own chooser.
  Choosers over the video keep clear of the bar's laid-out height, never exceed
  their room, and their lists scroll. The guide's corner ‹ keeps clear of the
  leading safe area (an iPad window's controls).
- **Now:** **Settings → Playback → Play bar** has switches for Search, Display,
  Record and Multiview. Search starts off. Turning a switch off removes that
  shortcut from both the row and More. The guide’s channel options still offer
  recording. Play bar choices apply to every playlist and player window in the
  local installation and are included in settings backups.
  Display, Record and Multiview default to on where supported. The app filters
  hidden shortcuts before layout, overflow and focus traversal. When enabled,
  Search sits between Channels and Guide and yields to Channels on TV and touch.
- **Planned:** a list beside its details in Expanded, and collapsing the player's
  panels, the rail and the groups column by class.

## What a presentation change keeps

**Planned** as a whole, with the current exceptions below. Collapsing or
expanding panes, resizing, rotating, entering split screen and switching input
keep:

- the selected content (channel, program, title, season, episode) by identity,
  never by row index;
- filters, sort and the scroll anchor;
- the playing stream;
- open details and their focused action.

They issue no playback command of their own.

- **Now:** resizing between expanded and compact windows keeps the focused
  guide channel or the focused preview, the poster browser's focused title and
  a show's selected episode with its details open, on the same player node, with
  no stream opened (`tests/app/pane_collapse.rs`).
- **Now:** on a tablet, rotating, half and third split-screen windows and
  system text up to 2.0 keep a playing movie full screen with its progress,
  and a show's details with the selected episode, on the same player view
  (never detached or re-parented) with no stream opened; the play bar's
  Back and play/pause and the details' Close stay inside the window
  (`tests/app/tablet_journey.rs`).
- **Now:** on desktop, full-screen playback keeps its player, stream and
  channel through the operating system's full screen, resizing to a narrow
  window (side by side too), display scale and text size changes, and Back
  returns to the same channel (`tests/app/desktop_workflows.rs`). Only the
  layout changes: the guide's header and Movies and Shows collapse by
  [class](#layout-classes).
- **Now:** layout changes keep the persistent `tv.player` surface: the player view
  is resized and moved, never hidden, detached or re-parented, and no other stream
  opens.
- **Now:** the first key after touch can move focus to a visible row (see
  [Input modes](#input-modes)). With `guide.autoplay` on, focus that lands on a
  live program after a pane closes can tune it.

## Which player is heard

[Platform support](platform-support.md#feature-availability) says where multiview is
offered and when an open session collapses to the heard tile.
Multiview's tiles keep the video's 16:9 in a window of any shape
(`iptv_presentation::multiview::layout`): side by side in a wide one, one
above the other in a window taller than wide (a tablet upright), where the
arrow keys then move up and down between them.

Every player has its own sound, on or off, and the viewer chooses it; focus
never moves the sound (#135). New tiles and windows start with the sound
off. One owner keeps the set of players whose sound is on
(`iptv_presentation::heard`, held by the player windows store); multiview,
the player windows, the interruption policy and each surface's mute only ask
it (#1199). Its commands are Listen to this (that player alone), Sound on or
off (one player, the others unchanged), follow (a focus move acts as Listen
to this) and gone (a closed player gives up its sound). There is no limit on
how many are heard together and no setting for it.

- **Now:** in multiview, focus moves (arrows, taps, a tile's menu, changing its
  channel, enlarging or reducing it) never change what is heard. Every unheard
  tile's menu offers **Listen to this** (OK, tap or click: that tile alone is
  heard) and, for every tile, **Sound on** or **Sound off** (that tile only),
  and the pointer chrome also gives those tiles a speaker button. With two or
  more tiles each tile with its sound on shows a speaker beside its channel
  and the others a muted one, and pressing that badge turns that tile's sound
  on or off; a screen reader hears "· muted" after a muted tile's name.
- **Now:** entering multiview keeps the sound on the channel that was playing.
  Adding a tile does not take it, and changing the heard tile's channel keeps it
  there. Removing the last tile with its sound on (its menu, its ✕, or its
  channel leaving the guide) gives the sound to the previously heard tile
  still present, else the tile on the full-screen player, else the first;
  removing one of several leaves the others as they are, and a sound the
  viewer turned off stays off.
- **Now:** a tile's Sound on or off holds on a full-screen detour: the watched
  tile is heard only if its own sound is on and stays silent otherwise (the tiles
  behind it are silent); back on the grid every sound is as it was.
  Enlarging, reducing, reflowing and resizing keep each tile's sound and open
  no stream.
- **Now:** when multiview closes, the tile that carries on as the main player
  keeps its own sound: the main player has sound only if that tile's sound was
  on and no desktop window has sound. A tile that was silent stays silent,
  whatever any other tile's sound was.
- **Now:** the main player's **Mute** is the main player's own sound: it never
  silences a tile or window with its sound on, and a main player that was muted
  when multiview opened has its first tile's sound off, and no Mute stays set
  behind the session. In a session **Mute** (Ctrl+M, the play bar's button)
  is the focused tile's Sound on / Sound off, and when multiview closes the
  surviving tile's sound off is the main player's Mute. A tile menu's **Sound
  on** / **Sound off** applies that direction even if the tile's sound changed
  since the menu opened. A sound the viewer turned off is never handed back
  when another player goes, and a refused add gives back every sound it took.
- **Now:** the [interruption policy](#interruptions-and-the-background) pauses and
  resumes every player whose sound is on.
- **Now:** the optional **Sound follows the selected tile** (Settings, Playback,
  under Multiview; off by default; reached like any settings row) is for viewers
  who prefer the focused tile heard (#179). When on, each viewer focus move in
  multiview (arrows, a tap or click on another tile, a tile added, or picking a
  channel already on another tile) makes that tile heard, as **Listen to this**
  would, moving the speaker badge. Only a focus that moves takes the sound: a
  tile's menu, changing the focused tile's channel and an arrow at the grid's edge
  move nothing, and **Listen to this** still works. Detours, enlarging or reducing
  (also of another tile, which takes focus) and removing keep the rules above;
  focus they leave takes the sound only at the next focus move. Desktop player
  windows and picture in picture keep the explicit rule. The setting applies from
  the next focus move, even in an open multiview.

### Several players

**Open in new window** in a guide channel's menu (Linux, macOS and Windows)
opens a player window beside the main one; each has its own sound.

- **Now: New window** (#459). The play bar's **New window** (two windows, one
  in front of the other), Ctrl+N on Linux and Windows and Cmd+N or File ▸
  New window on macOS open another player window on its own guide, from any window. Its
  guide focuses the channel the window it came from plays (else the one that
  guide focuses), and nothing plays until the viewer picks a channel: it
  opens no stream and takes no sound. It shows while a player surface is
  free and multiview is closed; up to three player windows are open at once.
  From an empty group (one showing favorites only, say) it opens on the
  first channel the guide shows (never a hidden one), in that channel's own
  group. No player window opens, from any window, while multiview is open.
- **Now: a new player window's size.** It opens at the size of the window it
  is opened from (from a maximized or full-screen one, the size that window
  returns to), no larger than the display. Each window then resizes on its
  own.
- **Now: each player window has its own guide** (#459). It opens full screen
  on its channel; Back, Escape, G and its "TV guide" show its own guide,
  with its video in the preview, as in the main window. A channel picked
  there, in its channel list, by a channel number typed in it or from its
  Search plays in that window only. Its guide is live TV: its rail has
  Search and Live TV alone, its menus leave out Settings, group settings,
  the favorites editor, guide assignment and parental management (all the
  main window's), and a past program (in its guide or its Search) shows its
  details rather than a replay. A protected channel asks for its PIN in
  that window. Stop stops its player (leaving compact first) and leaves
  the window open on its guide, titled "Patina", until a channel is picked
  there again. So does a stream that ends otherwise (a refused or locked
  channel, or one gone from the guide). A stopped window holds no stream
  and never has the sound; playing again takes a stream only while the
  account allows one more. Each window has its own notice line: what is
  said about a window's player (a channel number being typed, no provider
  connection being free) shows in that window, and other notices show in
  the window the viewer last used (a key or a click in it, or it took the
  focus).
- **Now: multiview beside player windows** (#459). Multiview opens in the
  main window while player windows are open: its tiles take the player
  surfaces the windows leave free (one window leaves three tiles, two leave
  two), the windows play on, and leaving multiview stops its tiles only.
  With three windows open no second tile fits, and multiview says to close
  the extra player windows. No player window opens while multiview is
  open. A window that has the sound keeps it until the viewer chooses
  Listen to this on a tile (that tile alone is heard) or turns it off.
- **Now: older guide days stay while any window shows them.** Older guide
  days are read in as a guide shows them, in whichever window, and go
  again only once every window's guide is back at now.
- **Now: each player has its own sound** (#135, #1199). A new player window
  opens muted, and opening one never takes the sound. Its title says so
  ("Music 05 · muted"); the title is the channel's name alone in a window
  that has the sound. A compact window (any window's picture in picture,
  the main one's too) keeps the title "Picture-in-Picture" (window
  managers' rules match it), so it always shows a speaker or a muted
  speaker in the bottom left corner while other players are open. The
  main player shows its sound in its play bar's Mute control.
- **Now: Listen to this.** Every player that is not the only one heard
  offers **Listen to this**: in its play bar beside Mute (the main player's
  too, while a window has the sound), and among a compact window's controls
  (bottom right). Choosing it turns the sound on there, unmuted, and off on
  every other player. A window's own Mute or volume, and the main player's
  Mute, Ctrl+M or volume, turn that player's sound off or on and change no
  other. Clicking into a window, moving the keyboard
  focus, resizing, full screen and compact never move the sound.
- **Now:** closing the last window that has the sound gives it back to the
  player heard before it that is still open, else to the main player; closing
  one of several heard players changes no other. A
  main player whose own Mute is on stays muted: only its Mute or Listen to
  this turns it on again.
- **Now:** each window shows its own channel and keeps its own pause,
  volume, audio delay and channel list.

### Picture in picture on the desktops

- **Now: picture in picture shrinks the window you're in** (#459), the
  same in the main window and every player window, on Linux, macOS and
  Windows. The window itself becomes the compact window: small (600 points
  wide in the stream's shape), frameless and floating above the others on
  every workspace, titled "Picture-in-Picture", showing only its video. No
  other window opens and nothing is left behind; its player and stream
  stay the same. The main window's goes to the bottom right corner of its
  display where the platform places windows (macOS, Windows); a player
  window's stays where it was; on Hyprland each compact window gets a slot
  of its own.
- **Now:** while the pointer moves over it, its controls show: ⇱ back to
  the window, ✕, play/pause, **Listen to this** while it is not heard,
  and, while a channel plays, the previous and next channel. A movie, an
  episode or a recording has no channel buttons; Play starts a finished
  one again. Dragging it moves it. It takes the transport keys and Back;
  other keys do nothing there.
- **Now:** ⇱, Escape, Back or a double click bring the window back where
  and as it was (maximized or full screen too), the video full screen.
  Its ✕, or the system closing it (Super+W, Alt+F4), stops its playback:
  the main window comes back on its guide and Patina goes on; a player
  window closes. Stop, multiview or nothing playing any more end it too,
  as do the series details opening when an episode ends without autoplay;
  with autoplay the next episode plays on in the window.

### Picture in picture on Android and the iPad

- **Now:** the system's window shows what plays full screen: a channel, a
  movie, an episode or a recording. Android's has play/pause and, for a
  channel only, the previous and next channel; the iPad's has play/pause. A
  finished movie or recording stays in it with Play, which starts it again.
- **Now:** when an episode ends without autoplay the window closes, since
  it cannot show the series details that open with the next episode chosen.
  On Android the app goes to the background and shows them when the viewer
  returns to it; on the iPad they are on screen at once.

## Closing

Closing a window affects that window only, with or without recordings
(#475). While player windows are open, closing the main window hides it, with
its own playback stopped, and they play on. Patina quits when its last window
closes; an explicit Quit closes everything.

| Action | Result |
|---|---|
| A player window's ✕ | That window closes and its stream stops; the other players play on |
| A player window's Stop | Its player stops; the window stays on its own guide |
| A player window's G or "TV guide" | Its own guide shows, its player playing on in the preview |
| Escape in a player window | Leaves compact, else closes its dialog, else leaves the operating system's full screen, else steps back as Back does (to its guide, then towards its rail); it never closes the window |
| A compact window's ⇱, Escape, Back or double click | Back to its normal window, where and as it was, still playing |
| A player window's compact ✕, or the system closing it | That window closes and its stream stops |
| The main window's compact ✕, or the system closing it | Playback stops; the main window comes back on its guide. Patina never quits from it |
| Minimizing the main window | Everything keeps playing |
| Closing the main window while player windows are open | The main window hides and its own playback stops (main and multiview): nothing plays or holds a connection out of sight. The player windows play on, and nothing is asked during a recording, since a window remains. New window (Ctrl+N, Cmd+N on macOS) or, on macOS, the Dock brings the main window back on its guide, playing nothing; guide autoplay waits until the viewer moves to another channel. While the main window is hidden, New window brings it back rather than opening another player window |
| Closing the last player window while the main window is hidden | As closing the main window when it is Patina's last window, below. A minimized main window is not hidden: Patina goes on. Patina closing the player windows itself (another playlist shown) shows the main window again |
| Closing the main window, its last window, no recording running | Patina quits |
| Closing the main window, its last window, while a recording runs, on macOS | The main window hides and its playback stops. The recorder runs on with the Dock icon; opening Patina again shows the main window. Nothing plays meanwhile, and guide autoplay waits until the viewer moves to another channel |
| Closing the main window, its last window, while a recording runs, on Windows and Linux | Patina asks "Patina is recording", the main window shown again if it was hidden: **Stop recording and quit** ends each recording as Stop does (what it holds is kept) and quits; **Keep recording** or Back leaves the window and everything in it as it was. No recorder runs without a window |
| Quit (the menu's Quit or the platform's quit key) while recordings run | The same question first, the window shown again if it was hidden |
| The system ending the session | Patina quits, player windows open or not. Recordings stop with the recorder; what they hold is kept. The next start resumes one whose program is still on and finishes the others as partial recordings |

While a capture runs, Patina keeps the computer from idle sleep without root:
an IOKit `PreventUserIdleSystemSleep` assertion on macOS, a logind
`sleep:idle` inhibitor (or the desktop portal's Inhibit request) on Linux,
`SetThreadExecutionState` on Windows. It is released when no capture runs
(`host/native/keep_awake.rs`). If it cannot be taken, Record says to keep the
computer awake. Closing a laptop's lid still sleeps (logind ignores
inhibitors for the lid by default); on Linux, a suspend chosen from the
system menu may first say that Patina is recording.

- **Now:** all rows (`crates/iptv-app/src/shell/desktop.rs`,
  `shell/desktop/quit_confirm.rs`, `playback/player_windows.rs`,
  `playback/pip_window.rs`). The headless scenarios keep the macOS close
  behavior unless `IPTV_TEST_CLOSE_ASKS` is set
  (`desktop_workflows.rs`).

## Displays and hosts

- **Now (macOS, Windows):** when a display is removed, displays are
  arranged again, a window first shows on a saved place whose display is no
  longer there, or a window comes back from minimized or full screen, a
  Patina window
  whose title bar can no longer be grabbed moves onto the nearest remaining
  display, at its size or smaller
  (`iptv_app::shell::desktop::display_bounds::reachable`). A window the viewer can
  still grab is never moved. Moving a window plays and stops nothing.

| Host | Window positions | Compact window above others | After a display goes away | Fallback |
|---|---|---|---|---|
| macOS | Read and set | Floating level | Patina moves the main window and player windows when unreachable (above) | — |
| Windows | Read and set; player windows open cascaded on the display of the window they open from | Floating level (topmost) requested for a compact window (not checked on Windows) | Patina moves the main window and player windows when unreachable | — |
| Linux, X11 | Not available: GTK 4 neither reports nor sets positions | Keep-above and sticky asked of the window manager (EWMH) | The window manager keeps windows on screen | The compact window is titled "Picture-in-Picture", so window-manager rules written for browsers' picture-in-picture apply |
| Linux, Wayland (Hyprland) | Not through GTK; Patina places a window only when it first becomes compact, through Hyprland's IPC, and never moves one the viewer arranged | Hyprland rules that match the title | The compositor moves windows off removed outputs | As X11 |
| Linux, other Wayland compositors | Not available | Compositor policy | The compositor | As X11 |

- **Planned:** reporting these per-host differences as capabilities (#70).

## Cast live TV

On Linux, macOS, Windows, or an Android phone or tablet, play a live HLS channel and select **Cast to TV** in
the playback bar. Receivers appear as they answer the search. Select your
Chromecast; while Patina connects, the list marks that receiver. **Play here**
brings playback back to the desktop. Ending a cast, or a cast that cannot
start, also closes the cast screen on the TV unless other media is playing on
it. A cast screen that was already open when Patina connected can stay open
while the TV keeps trying to load a stream it cannot reach. For AirPlay on macOS, Linux and Windows, see
[sending video](platform-support.md#sending-video).

On macOS, **Cast to TV** lists only this Mac and Chromecast receivers; the
**AirPlay** button beside it opens Apple's AirPlay menu. Choosing an AirPlay
display while a Chromecast plays (or a Chromecast while AirPlay plays) ends the
first cast before the second starts. Apple's button is not part of Patina's
keyboard navigation: Patina's play bar is reached by pointer on the desktop, and
the AirPlay menu opens only from a click (or VoiceOver's press) on that button.
With macOS **Keyboard navigation** turned on, Tab can also reach Apple's button
in the system's own key-view order. On iPad, **AirPlay** is the play bar's only
destination button (there is no Chromecast sender), and a tap on it opens
Apple's menu.

Patina first lets Chromecast try supported media URLs from the origin entered
for a playlist or Xtream account. Streams that require request headers, URLs
from other origins and casts with live parental controls use Patina's playback
paths. Turn off **Settings → General → Let
Chromecast use provider URLs** to keep the original URL on the sender.

When provider playback fails to start, Patina tries Google Cast Streaming for
H.264 and AAC transport streams with a stable program and complete ADTS frames
in each PES packet. Use the TV remote to adjust volume during this mode. Both
methods work without inbound access to Patina's HTTP relay.

When Google Cast Streaming cannot start, Patina tries its HTTP relay.
Turn on **Settings → General → Chromecast HTTP relay** to use the relay for
every new cast. The receiver fetches the video over an HTTP connection back
to Patina. If Patina reports that the TV did not request the stream, allow
the inbound TCP port named in the message from the receiver's IP. The default
is TCP 49152. Check that Wi-Fi client isolation allows devices on the network
to reach the sender.

For example, on Linux with UFW, replace the example IP with your receiver's
address:

```sh
sudo ufw allow from 192.0.2.10 to any port 49152 proto tcp
```

For AirPlay on Linux (**Settings → General → AirPlay casting**, on by default),
also allow the UDP timing port (49153 by default, or `PATINA_AIRPLAY_TIMING_PORT`):

```sh
sudo ufw allow from 192.0.2.10 to any port 49153 proto udp
```

### Windows firewall

Windows Defender Firewall asks when Patina first listens for a receiver using
the HTTP relay or AirPlay timing.
Select **Allow access** for the kind of network your TV is on, usually
**Private networks**. If you dismissed the prompt, or casting reports that the
TV did not request the stream or that AirPlay timing did not arrive, open
**Windows Security → Firewall & network protection → Allow an app through
firewall** and allow Patina on that network: `Patina.exe` when installed,
`iptv-app.exe` for a build from source. The receiver connects to TCP port 49152
and, for AirPlay, UDP port 49153 (or another free port if that one is busy).

### Other ports

If your firewall already permits a different port from the receiver, quit
Patina and launch it with that port. For example, if TCP 53317 is available
and allowed:

```sh
PATINA_CAST_RELAY_PORT=53317 patina
```

Use the same environment variable with your desktop launcher if you want it
applied on subsequent launches. See [Casting on the local
network](security.md#casting-on-the-local-network) for what the relay shares
with the receiver.

## Text entry

- **Now:** while a text field has the focus (search, a playlist address, a PIN),
  the keys typed go to it: a letter, a digit or Space that is a player shortcut
  elsewhere neither pauses, mutes nor zaps. On a desktop that includes letters,
  digits, Space, /, =, -, [, ], the arrows, Home, Backspace, selection and the
  system's copy, cut and paste, and Ctrl+↑/↓; no shortcut fires. A Ctrl shortcut
  the field does not use, such as Ctrl+M, still acts on the focused window's
  player. Typing never zaps, closes or pauses anything.
- **Now:** a software keyboard keeps the field above it, in landscape, portrait
  and split screen, and its dismissal ends the editing
  ([keyboard dismissal](../crates/iptv-app/tests/app/keyboard_dismissal.rs)).
  After it, a hardware keyboard's first key and a touch each drive the
  results as their input mode does (`tests/app/tablet_journey.rs`).

## Interruptions and the background

The host reports what happens to the app's sound and window; one portable
policy decides what playback does (`iptv_presentation::interruption`). It only
pauses and resumes: it never opens, retunes or restarts a stream.

| Host report | Playback |
|---|---|
| Another app takes the audio (its own media) | Pauses; the viewer resumes |
| A call or a prompt takes the audio for a while | Pauses; resumes when it ends, unless the viewer acted on playback meanwhile (played, paused, sought, zapped, chose, stopped) |
| Headphones unplugged, a Bluetooth headset disconnected | Pauses; never resumes by itself |
| A notification's sound | Plays on, quieter (the system ducks it) |
| Home or another app, picture in picture off | Stops and closes the stream; on return it reopens what played, after fresh admission |
| Another app beside Patina takes the focus (iPad Split View, Slide Over, Stage Manager; the window stays visible) | Plays on; nothing pauses or reopens |
| Home with picture in picture on (Android phones and tablets, from full-screen playback only; never a TV), or with the iPad's window open (from its button) | Plays on in the window, on the same player and stream |
| The picture-in-picture window closed | Stops as above |

In multiview the policy pauses and resumes every tile whose sound is on (the
ones the viewer chose, whatever has the focus; the others are muted), as the
tile's own pause.

| During a call | Playback |
|---|---|
| The viewer chooses Listen to this on another multiview tile | Stays silent until the call ends (Android: every player is silenced while the focus is lost for a while); the app pauses nothing more, and the call's end resumes nothing: the heard tile is the viewer's choice. Only moving the focus changes nothing |
| The viewer picks a channel a guard refuses (blocked, locked) | Nothing changes: the pause is still the call's, and its end resumes |
| Keys and controls that are no playback action (Info, menus, highlights) | Nothing changes |

- **Now (Android):** all the activity's players share one audio focus
  (`AudioFocusHost.kt`, rules in `AudioFocusState.kt`). It is held while a player
  plays aloud (source buffering or ready, set to play, unmuted; not ended or
  failed); never taken back from another app until a player plays again; kept
  through a call while a stream is open, and afterwards until the app has decided
  (2 s at most); and given up when every stream is stopped, closed or in the
  background. Changes reach the app as the player's `audio` event. A stream the
  viewer stopped stays stopped whatever the focus does, and resuming opens no
  second provider connection (`tests/app/tablet_journey.rs`). Background stop and
  return, and picture in picture, are in `PlayerComponent.kt` and `PipHost.kt`.
- **Now:** Record now says, as a capture starts, what will stop it on this
  host: turning an Android TV off under Low Power Standby, Android's
  six-hour background limit, a metered network, or a desktop that could not
  be kept awake (`iptv_presentation::capabilities::record_now_notices`).
- **Now (iPad):** the app runs in either orientation and in Split View,
  Slide Over and Stage Manager windows. Another app taking the focus beside
  Patina leaves the scene visible (inactive): playback carries on, with no
  pause and no new stream. When Patina leaves the screen (Home, the app
  switcher, a Slide Over window pushed away, another app taking the full
  screen) iOS sends it to the background: the player stops its stream there
  and on return asks for a freshly admitted one, opened once on the same
  player (`mpv/ios.rs`, `tests/app/ipad_windows.rs`).
- **Planned:** the picture-in-picture action says that closing its window
  stops playback; iPad's audio session (interruptions and route changes)
  under the same policy.

## Empty and unavailable states

**Now.** Movies and Shows explain why they are empty, with one action that
fixes it. The state comes from every enabled playlist, the same ones the
catalog reads whichever playlist is on screen: each one's type, its own
movie and series import setting, a refresh running now, and its last
import's result, including a movie or series list that failed while its live
channels imported. When several playlists apply, the first matching row
below wins, after "some playlist has titles".

| State | Message says | Action |
|---|---|---|
| Import in progress | Importing movies and shows… | None; the list fills when it finishes |
| Import failed (whole import, or its movie or series list) | Last refresh failed, and why by error kind (no provider text) | Retry: runs that playlist's refresh again |
| Imports turned off for the source | Movie and series imports are off for this playlist | Playlist settings: opens that playlist's actions at its "Movies and series" switch |
| Imported, but the catalog is empty | No movies (or shows) found; refresh the playlist to look for new ones | Refresh now |
| No source can provide movies or series (no playlist yet; once every enabled playlist is M3U, Movies and Shows are not offered) | Movies and shows come from Xtream Codes and Stalker playlists; M3U has live channels only | Add playlist |

Where the remote goes:

- The action sits where the titles would be: Right from the categories, then OK.
  If it moves to another playlist while the remote is on it, the remote returns to
  the categories, so OK never acts on a playlist the screen did not show.
- Medium or Expanded with no action (import running, or titles only elsewhere):
  the remote never rests on the empty place. An action going away (Refresh now
  started) sends it to the categories; Right from them reaches Search and Sort,
  Down from those stays, Left from Search returns to the categories, OK on a
  category stays, and closing Search keeps the remote on it. Search closed while
  its list is still being read keeps the remote on Search until the list arrives,
  then moves it to the titles or action if any. A remote sent off the action's
  place this way stays off a later action, even if the window becomes Compact,
  until it moves there itself. Once an action shows, Right and Down reach it as
  before.
- [Compact](#layout-classes): the message and action take the width and the
  categories give way. A remote or keyboard that was on the categories goes to the
  action, or to the rail when there is none (import running) or it was just sent
  off another playlist's action; Left reaches the rail and Right returns. An action
  that moves to another playlist or goes away (refresh started) sends it to the
  rail; if the window widens or text shrinks, the rail stays on screen with the
  remote on it. Without an action, Right from the rail reaches Search and Sort,
  and closing Search keeps the remote there.
- In every window, a remote sent off an action, or on Retry when the action moves,
  stays off the new one through a failed read and its Retry, until it moves there
  itself (Right, or OK on a category).

The action stays inside a 400×600 window at Medium and Extra large text, also
with the test pseudolocale (`tests/app/vod_empty_compact.rs`). A search or filter
that finds nothing says "No titles found." with no action. Continue watching and
Recently added keep their own empty text. The "Movies and series" switch keeps no
own value when it matches the global setting, and a deleted playlist's value goes
with it. Imports are never switched on automatically, and M3U channels never
appear as movies or series.

## Admission and capability

Every play action, from any input or layout, goes through the same checks.
Unavailable actions say why, using the host's reported capabilities
([platform support](platform-support.md)), not the platform's name.

- **Now:** streamed playback goes through the parental lock and provider
  connection admission. A recording plays from its local file: it has its own
  parental check and needs no provider connection.

## Verification

- The repository's required checks in [AGENTS.md](../AGENTS.md), including
  `cargo test -p iptv-core -p iptv-presentation` for Domain and interaction rules,
  the wasm builds of both crates and `cargo build -p iptv-app`.
- Which player is heard: presentation tests in `iptv_presentation::heard`
  (including hand-back), `iptv_presentation::multiview` (`heard_tests`, with and
  without sound following the selected tile) and
  `iptv_presentation::playback_windows`; app scenarios `multiview_heard` and, for
  windows, `desktop_workflows`.
- Sports hub: presentation tests in `iptv_presentation::sports::focus` (row
  order, bye rows), `iptv_core::sports::evidence` (kickoff tolerance), store
  tests in `iptv_app::stores::sports` (panel rows, scores, Favorites, bye
  weeks) and app scenarios `sports_ui`, `sports_playback` and `sports_watch`.
- Choosing, staying and returning: app scenarios `personalization_overlay`,
  `tv_shared_controls`, `pip_control`, `cov_nav` and `cov_nav_touch`.
- Remote keys: `iptv-nav` tests `hold`, `press` and `keymap`
  (`long_ok_opens_controls_once_even_after_the_context_changes`); app scenarios
  with an Android remote's raw Down/Repeat/Up phases (`use_remote_key_phases`),
  `tv_remote_journey` (holds by repeat and timer, surfaces changing mid-press, PIN
  prompts, stream-open counts on one persistent player, extra large text, and a
  desktop keyboard's PIN repeats).
- TV idiom: app scenarios `tv_shared_controls`, `tv_player`, `tv_replay` (replay
  seek and track choice on one player), `accessibility_visibility` (covered and
  inactive controls out of reach, PIN and modals at the largest text, identity
  after reordering) and the pointer regressions.
- Tablet gestures, the touch journey, rotation, split screen, large text,
  text entry and interruptions: `tablet_gestures` and `tablet_journey`.
- iPad portrait, resizable windows, Dynamic Type and another app beside:
  `ipad_windows`.
- Pointer, keyboard and windows on desktops: headless app scenarios
  `desktop_workflows`, `guide_player_windows` (#60's player windows),
  `pip_control`, `pane_collapse`, `guide_nav` (the wheel through time) and
  `pointer`; app unit tests in `iptv_app::shell::desktop::display_bounds`,
  `iptv_app::shell::desktop` (window recovery gating, pointer travel) and
  `iptv_app::playback::player_windows` (session admission, window placement).
- Native behavior on Android TV and tablets: the
  [disposable Android validation](testing.md#disposable-android-validation) on `tv36` and `tab36`.
  TV validation sends real key phases with generated playlists and streams.
  Record emulator and physical-device evidence separately, with the build, OS,
  input and viewport, using synthetic data only. Headless layout and keymap tests
  do not establish physical-remote or screen-reader speech behavior.
