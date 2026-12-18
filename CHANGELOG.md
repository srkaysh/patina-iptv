# Changelog

All notable changes to Patina IPTV are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). While the version
is below 1.0, a minor release may change behavior.

## [0.2.5-beta.4] - 2026-12-17

The macOS and Windows downloads are preview builds.

### Added

- In picture in picture on Android and iPad, a finished movie or recording now
  shows Play and starts again with one press, and the window closes when an
  episode ends with autoplay off. <!-- #1156 -->

### Changed

- Sports scores set to Shown now appear in live Sports playback, play bar
  tiles, the Live games tile and Recently Watched; replays and Watch from
  kickoff keep scores hidden. A desktop player window follows Settings → Sports
  too, never shows Sports in its Search, and its Back does not open the main
  window's Sports hub. <!-- #1050 #1066 -->
- Sports now opens in landscape on Android phones, even when rotation is
  locked, and returns to the usual orientation when you leave it. Tablets may
  stay in portrait on Android 16 and later. <!-- #1147 -->
- Sports agrees with itself about which games are live: a postponed game is not
  shown as playing, a game in progress stays live past its scheduled end, and
  OK on a live game picks your favorite or most-watched channel first. <!-- #1185 -->
- The play bar's Back label says Sports when Back returns to the Sports hub,
  and a program menu pressed after the program changed reopens on the program
  now on. <!-- #1131 -->
- Moving the first channel, group or favorite up (or the last one down) in the
  organization editor does nothing, and a channel blocked through its group
  shows a disabled "Blocked by group" row in its menu. <!-- #1184 -->
- While a recording holds your playlist's connection, the player says it is
  waiting for the recording instead of saying the provider refused. <!-- #1148 -->
- Choosing a playlist file shows its name straight away; adding it waits for
  the file to finish saving. <!-- #1166 -->

### Fixed

- A blocked channel no longer moves the guide or opens a player when you reach
  it by typing its number, from Search, or with Last Channel; you get the
  "Unblock this channel to play it." toast. <!-- #1104 -->
- Multiview: a channel picker no longer stays open when a guide refresh ends
  multiview or removes the tile a Replace was picking for. <!-- #1065 #1099 -->
- After leaving Patina with Back held, the first Back on return steps back
  again instead of being ignored. <!-- #1062 -->
- Hiding a team no longer hides a game that another, visible team plays in. <!-- #1172 -->
- The MAC address is hidden while you type it, and adding an Emby server no
  longer says a password is required. <!-- #1145 -->
- A failed Cast switch to a PIN-protected channel no longer leaves it unlocked:
  under the Every-time policy the next attempt asks for the PIN again. <!-- #1197 -->
- Device sync no longer moves the remote onto devices that are not on screen,
  and a finished title's Play button is no longer announced as pressed. <!-- #1195 -->

<!-- skipped:
#1202 CI: Linux lane rebalance
#1206 CI: LF checkouts
#1207 CI: Windows full tier split
#1052 internal: tests, refactor, docs or CI
#1054 internal: tests, refactor, docs or CI
#1055 internal: tests, refactor, docs or CI
#1059 internal: tests, refactor, docs or CI
#1060 internal: tests, refactor, docs or CI
#1061 internal: tests, refactor, docs or CI
#1064 internal: tests, refactor, docs or CI
#1067 internal: tests, refactor, docs or CI
#1069 internal: tests, refactor, docs or CI
#1070 internal: tests, refactor, docs or CI
#1071 internal: tests, refactor, docs or CI
#1073 internal: tests, refactor, docs or CI
#1074 internal: tests, refactor, docs or CI
#1075 internal: tests, refactor, docs or CI
#1076 internal: tests, refactor, docs or CI
#1078 internal: tests, refactor, docs or CI
#1080 internal: tests, refactor, docs or CI
#1081 internal: tests, refactor, docs or CI
#1082 internal: tests, refactor, docs or CI
#1084 internal: tests, refactor, docs or CI
#1085 internal: tests, refactor, docs or CI
#1086 internal: tests, refactor, docs or CI
#1087 internal: tests, refactor, docs or CI
#1088 internal: tests, refactor, docs or CI
#1089 internal: tests, refactor, docs or CI
#1090 internal: tests, refactor, docs or CI
#1091 internal: tests, refactor, docs or CI
#1092 internal: tests, refactor, docs or CI
#1093 internal: tests, refactor, docs or CI
#1094 internal: tests, refactor, docs or CI
#1095 internal: tests, refactor, docs or CI
#1096 internal: tests, refactor, docs or CI
#1097 internal: tests, refactor, docs or CI
#1098 internal: tests, refactor, docs or CI
#1100 internal: tests, refactor, docs or CI
#1101 internal: tests, refactor, docs or CI
#1102 internal: tests, refactor, docs or CI
#1103 internal: tests, refactor, docs or CI
#1105 internal: tests, refactor, docs or CI
#1111 internal: tests, refactor, docs or CI
#1116 internal: tests, refactor, docs or CI
#1127 internal: tests, refactor, docs or CI
#1128 internal: tests, refactor, docs or CI
#1129 internal: tests, refactor, docs or CI
#1130 internal: tests, refactor, docs or CI
#1143 internal: tests, refactor, docs or CI
#1150 internal: tests, refactor, docs or CI
#1152 internal: tests, refactor, docs or CI
#1154 internal: tests, refactor, docs or CI
#1173 internal: tests, refactor, docs or CI
#1175 internal: tests, refactor, docs or CI
#1177 internal: tests, refactor, docs or CI
#1180 internal: tests, refactor, docs or CI
#1181 internal: tests, refactor, docs or CI
#1182 internal: tests, refactor, docs or CI
#1188 internal: tests, refactor, docs or CI
#1189 internal: tests, refactor, docs or CI
#1190 internal: tests, refactor, docs or CI
#1191 internal: tests, refactor, docs or CI
#1192 internal: tests, refactor, docs or CI
#1193 internal: tests, refactor, docs or CI
#1194 internal: tests, refactor, docs or CI
#1196 internal: tests, refactor, docs or CI
#1198 internal: tests, refactor, docs or CI
-->

## [0.2.5-beta.3] - 2026-12-15

The macOS and Windows downloads are preview builds.

### Added

- Linux and Android releases now bundle the opt-in VPN engine so
  **Settings → VPN** (off by default) is available out of the box. <!-- #988 -->
- Playlists can now reuse a guide (EPG) source already added to another
  playlist without re-entering its link, and playlists sharing the same guide
  URL reuse recent downloads instead of fetching it twice. <!-- #990 -->

### Changed

- Lower memory usage on Linux and desktop playback by capping glibc malloc
  arenas, trimming heap memory after playlist and guide refreshes, and bounding
  mpv's demuxer cache. <!-- #987 -->

### Fixed

- Patina now waits for recordings that are starting before installing a Windows
  or macOS update. <!-- #982 -->
- Opening Add Playlist during startup now keeps the wizard visible when the
  last channel becomes available. <!-- #983 -->
- Fixed the guide data chooser so Back and Escape always close it cleanly
  (including on Android TV with hardware Escape or after dismissing the
  on-screen keyboard) and channels can always be switched back to Automatic or
  No guide data even when guide sources are unavailable or empty. <!-- #989 -->
- On Android, switching channels or reopening a stream keeps the previous
  stream's resolution, frame rate, and audio layout from replacing the current
  details. <!-- #992 -->
- A refused recording open leaves the current recording's resume position
  intact. <!-- #996 -->
- Fixed Android input issues where canceling a held remote button could
  activate a player control or cause the next Back gesture to be ignored. <!-- #997 #1012 -->
- Canceling a Sports selection while a channel is still connecting now keeps
  the channel available. <!-- #1007 -->
- Wait until the Sports channel question closes before switching the display
  refresh rate. <!-- #1013 -->
- Holding a program in the Guide keeps its menu on that program as the timeline
  moves, and holding a multiview tile while the lineup changes no longer
  enlarges a different channel. <!-- #1014 #1022 -->
- Refreshing or scrolling the player channel list, recordings, playlists, or
  groups while pressing an item no longer sends the action to a different
  item. <!-- #1025 #1036 -->
- M3U replay now uses the correct local times when a program or seek crosses a
  daylight-saving change on native devices. <!-- #1015 -->
- Sports now shows the full local day when clocks skip or repeat midnight. <!-- #1016 -->
- Sports advance reminders no longer appear in the app or get sent to the
  notification host after the game or airing ends. <!-- #1020 -->
- Search results now appear independently when you type in two windows at
  once. <!-- #1021 -->
- Restoring favorite channels to provider order can no longer rearrange
  favorites in a replacement playlist. <!-- #1032 -->
- The Sports Hub switch now matches the navigation rail, updates open windows
  immediately, and remembers your choice after restart. <!-- #1035 -->

<!-- skipped:
#976 refactor: inject cast playback decisions at window assembly
#978 refactor: capture window-local playback controls when constructing views
#980 refactor: centralize guide playback eligibility on Schedule
#981 refactor: typed SettingsPinScope and SettingsGuard on Runtime
#984 docs and tests: document workflow ownership and enforce Schedule and Cast boundaries
#993 refactor: share late startup resume across single and combined playlists
#994 refactor: consolidate Sports live-tune resume, PriorLive, and cancel order
#995 tests only: isolate startup and switch tests from scheduled playlist refreshes
#1002 refactor: centralize manual playlist ordering decision in runtime settings
#1003 refactor: share live departure for recording and VOD playback
#1004 refactor: share channel number interruption decision
#1005 refactor: centralize VOD reply admission checks
#1006 refactor: share Guide list identity and archive choice checks
#1008 refactor: move Guide browsing policy into presentation
#1009 refactor: resolve Sports recording cells from one runtime schedule
#1010 refactor: select parental protection settings in runtime
#1011 refactor: move custom group PIN checks into runtime and share parental targets
#1017 refactor: centralize device sync guide visibility choices in runtime
#1018 refactor: move secondary-window Search catch-up selection into presentation
#1019 refactor: move guide assignment presence and current binding into presentation
#1023 refactor: centralize VOD checkpoint transitions and reporting order
#1024 refactor: move Sports Search watch labels and precedence into presentation
#1026 refactor: remove duplicate account-limit write from app event handler
#1027 refactor: resolve saved Sports notification details in runtime
#1028 docs: clarify workflow ownership and test stability review requirements
#1029 refactor: share fixture coverage and bye checks in Sports runtime
#1030 tests only: keep Sports fixture journeys valid across local midnight
#1031 tests only: wait for Sports rejection reload before returning to Guide
#1033 refactor: share Backup Settings action offer rule
#1034 refactor: centralize effective remote bindings in navigation
#1037 refactor: share VOD eligibility and reopen policy
#1038 docs: consolidate architecture guidance and document test stability audit
#1040 tests only: stabilize native favorites, recording capacity, and tunnel recovery tests
#1041 tests only: stabilize app transition fixtures against worker completion and fresh UI state
#1042 docs: record workflow architecture outcomes and test stability lessons
#1043 tests only: verify native test outcomes across recording, network, and player workers
#1044 tooling and CI: fail closed in architecture preflight and Android smoke checks
#1046 CI and tests: fix ARMv7 tunnel bindgen, macOS refused port helper, and iptv-core coverage
#1048 tests and refactor: flush settings writes in parental test, centralize SettingsGuard evaluation, and use port 0 on macOS refused_endpoint
#1051 docs: record standing coupling decisions in architecture guide
#1053 CI: install rustfmt for Android prerequisites so boring-sys bindgen works on ARMv7
#1058 refactor: consolidate game-guide selection route and Game Check input reader
-->

## [0.2.5-beta.2] - 2026-12-14

The macOS and Windows downloads are preview builds.

### Changed

- Moved app-only VPN into its own **Settings → VPN** page (off by default) with
  in-app link entry, clipboard paste, QR code scanning, cached server
  switching, and QR-based phone-to-TV setup. <!-- #955 -->

### Fixed

- The All playlists menu now appears in secondary desktop player windows so you
  can see which playlists you are turning on or off. <!-- #940 -->
- You can now choose a VPN profile after scanning a TV code or entering a
  pairing number. <!-- #941 -->
- When reordering favorite channels, Back now closes the editor even if the
  guide refreshes while the list is loading. <!-- #942 -->
- Sports Hub now selects your followed team's next game when you reopen it
  after a replay expires, even if the schedule is still loading. <!-- #945 -->
- Recordings now appear even when loading takes longer than a refresh interval,
  and starting a recording keeps Stop available during refresh. <!-- #947 -->
- Changing AirPlay casting now updates the TV picker even if a previous scan is
  still running. <!-- #948 -->
- Cleared searches stay cleared when another Search window closes, and searches
  made during startup retain earlier history. <!-- #949 -->
- Recording approval stays tied to the playlist, program, or Sports game you
  selected, refusing to save if the selection disappears or changes while you
  enter your PIN. <!-- #953 #960 -->
- Stop keeps a recording saved when the recording service shuts down, and
  on-demand playback keeps progress and episode advance tied to the right
  session. <!-- #954 -->
- Multiview PIN entry survives channel reordering, canceling a PIN for a main
  multiview tile leaves existing tiles in place, and desktop playback ignores
  errors from a previous stream. <!-- #956 #963 -->
- Prevent casting, external playback, and automatic Picture in Picture from
  conflicting during handoffs, and avoid resuming a replaced playlist when
  returning from casting. <!-- #957 -->
- Prevent stale guide edits, refresh failure statuses, overlapping startup
  retries, background refreshes, and incoming device-sync imports from mutating
  or contacting a disabled or replaced playlist or a pending backup restore. <!-- #958 #965 -->
- Prevent delayed PIN approvals or parental relocks from applying stale
  Settings, guide repair, custom group, or channel changes, and prompt to set a
  local parental PIN before editing a synced blocked custom group. <!-- #959 #962 #964 #969 #972 -->
- On-demand Details Retry stays with the selected playlist and remains
  available after a temporary read failure when that playlist is still
  identifiable. <!-- #966 -->
- Keep audio and subtitle choices and displayed resolution, frame rate, and
  audio layout tied to the current stream when changing channels across
  desktop, Android, iOS, and iPadOS. <!-- #967 #970 #971 -->
- Cancel and finish active playlist and guide imports cleanly during app
  shutdown before closing local storage. <!-- #968 -->

<!-- skipped:
#952 docs: audit README and update feature list
#961 internal: fence playlist switch and combined startup across async awaits
#974 refactor: centralize cast eligibility for local playback
#975 tooling: classify structural coupling in architecture reports
#977 CI and tests: keep advisory lanes non-blocking and add iptv-app VPN unit tests
-->

## [0.2.5-beta.1] - 2026-12-13

The macOS and Windows downloads are preview builds.

### Added

- On supported builds, set up an opt-in VPN for Patina
  (**Settings → General → Network → VPN profile**), import a profile or HTTPS
  subscription, and optionally send a selected profile to your TV during setup. <!-- #923 -->
- On desktop and Android, import playlists, favorites, and hidden groups from a
  TiviMate `.tmb` backup without replacing your Patina library. <!-- #926 -->

### Changed

- Backups now save as timestamped `.ptn` files (for example
  `Patina-20261213-155318.ptn`), while older `.patinabackup` files remain
  supported for restore. <!-- #925 -->
- Separate Linux playback frame-timing diagnostics into main-loop dispatch, GTK
  scheduling, render, blit, commit, presentation, and non-blocking GPU sync
  stages. <!-- #929 -->

### Fixed

- Pressing Up or Down while watching a movie, series episode, or recording now
  opens the playback controls instead of switching to Live TV. <!-- #924 -->
- Keep Sports Hub group tabs and header actions mounted across background
  schedule updates so taps are not dropped mid-refresh. <!-- #927 -->
- Live streams no longer disconnect prematurely when playback buffers ahead or
  holds a prefetched spare connection past 15 seconds. <!-- #930 -->

<!-- skipped:
#920 tests and CI: controlled test starts and seeded delay audits
#922 CI: opt-in release publish approval gate
#928 internal opt-in libmpv playback diagnostic tracing
#931 tests only: live handoff continuity and overlap regression suite
#932 CI: reuse compatible macOS runner dependency cache
#934 internal: TV VPN import error handling and Emby test stability follow-up
#935 CI: make coverage, fuzz, and stress lanes advisory in validation gate
#936 internal: keep VPN policy consistent across library restores
#937 tests only: raise unit coverage for iptv-player-mpv and iptv-tunnel
#938 CI: keep VPN validation builds locked across version bumps
#939 tests only: AirPlay handoff wait stability
-->

## [0.2.4] - 2026-12-13

The macOS and Windows downloads are preview builds. Enable **Sports Hub** in
**Settings → Sports** to use the Sports features below.

### Added

- **Sports**, a guide to live games (**Settings → Sports → Sports Hub**, off
  by default, currently covering NFL, NBA, college football, and Premier
  League). It loads ESPN schedules and team logos, finds the channel in your
  guide that shows each game, and lets you watch, start over, record, or set
  a kickoff reminder. <!-- #765 #806 #824 -->
- Watch NFL, NBA, college football, and Premier League games through Live TV's
  own surfaces (play bar, context menu, Recently watched strip, and banner),
  with saved-team rows, bye weeks, cup listings, and spoiler-free replay
  options. Open Sports from the Live TV, Movies, and Shows sidebars, favorite
  or hide teams and leagues, and open games full screen from **Watch live**,
  **Start from beginning**, or the preview. <!-- #808 #813 #823 #840 #857 #872 #888 #891 #915 -->
- Game details show announced broadcasters. Save preferred channels for
  individual teams or a whole league, or assign provider channels and groups
  to sports, leagues, or teams as preferred or fallback feeds in
  **Settings → Sports → Sports mappings**. Sports can also suggest dedicated
  home and away team channels when the guide has a gap. <!-- #902 #914 #919 -->
- Full-screen playback can match more film and TV frame rates, with a new
  desktop option and better handling of uneven motion on Android TV (including
  trying another compatible display mode) and mobile devices. <!-- #897 #904 -->
- Customize the full-screen play bar in **Settings → Playback → Play bar**.
  Add Search and hide Display, Record, or Multiview. <!-- #780 -->
- Add an Emby server from Add playlist to watch its movies and shows in Patina.
  Resume positions and watched status sync with Emby, and failed updates retry
  when you reopen details with playback idle. <!-- #763 #791 -->
- Support for XZ-compressed XMLTV program guides and M3U playlists (`.xml.xz`,
  `.m3u.xz`), detected automatically from the file contents. <!-- #756 -->
- Enter an optional box serial number when adding a Stalker portal that
  requires one. <!-- #819 -->
- Rename a channel or restore its provider name directly from the Guide's
  channel menu. <!-- #834 -->
- Choose whether the Guide's current-time line is hidden, stays in the time
  bar, or runs across the grid. <!-- #831 -->
- **The guide opens on** setting (**Settings → Appearance → Categories**,
  **All channels** by default). Choose **Favorites** to start on your favorite
  channels; without any favorites, the guide opens on All channels. <!-- #777 #789 #797 -->
- Open a trailer from a movie's details when its playlist provides a trailer
  link. <!-- #835 -->
- On a TV, hold OK over live TV to open a strip of recently watched channels,
  with the TV guide first and a button that clears the list last. Press Info
  again over the info card or the play bar to read the program's details, or
  bind any key in **Settings → Remote control**. <!-- #776 -->

### Changed

- Sports finds the channel for many more games by reading more guide title and
  subtitle formats, including team names in descriptions and college rankings,
  and leaves ambiguous listings unmatched instead of guessing. The guide also
  marks live airings even when the feed uses a stylized title marker. <!-- #786 #811 -->
- Sports reuses team logos across restarts and keeps saved logos visible when a
  refresh fails. <!-- #807 #918 -->
- Tap a favorite's star in the Guide to remove it, and use **Undo** to put it
  back in its previous place. <!-- #832 -->
- Patina suggests an editable XMLTV guide link when you add an Xtream-style M3U
  playlist link. <!-- #852 -->

### Fixed

- Closed captions on North American channels (CC1 to CC4, carried in the video)
  now appear in the subtitle list and show on screen. On Android, a stream lists
  detected CEA-608 services and keeps declared digital CEA-708 captions in
  direct MPEG-TS streams. Updated desktop players list each detected CC1–CC4
  service separately; older desktop players label their caption track CC. <!-- #775 #778 #781 #791 -->
- With Sports scores hidden, the **Next** line no longer shows results for
  teams outside the Sports snapshot, **Recently watched** no longer shows result
  titles after a relaunch, hidden scores stay hidden next to resolution tags,
  and episode numbers are less likely to be mistaken for scores. <!-- #901 #912 -->
- Sports can expand a verified live preview after reopening the hub without
  falsely reporting that the airing changed, and can resume a game after a
  blocked guide selection or canceled replacement-channel PIN. <!-- #870 #887 #912 -->
- Multiview tiles wait their turn for a PIN while the main channel opens,
  approving a protected channel opens it in the intended player window or tile,
  dismissing a PIN keeps a previously paused tile paused, **Lock now** cancels
  pending parental checks, and you can retry a PIN after a temporary lock. <!-- #906 #912 -->
- You can rename a masked channel to “Channel”. <!-- #912 -->
- A delayed channel switch can no longer follow a replaced playlist, tapping a
  guide row during a channel list refresh no longer plays another channel, and
  Search checks whether a program is still live or available for replay when you
  select it. <!-- #816 #899 -->
- Replays and episodes stay on the selection you made when the guide or episode
  list changes during loading or PIN entry, and Record, Cancel, and Delete
  commands keep the program you selected. <!-- #893 #907 -->
- Choosing a TV stays tied to that receiver when discovery refreshes, canceled
  pairing actions no longer restart an import or show stale copy feedback,
  pending playlist edits or removals are discarded if another playlist takes
  their place, and outdated confirmations are ignored for backups, imports,
  shortcuts, and update offers. <!-- #898 #900 #905 -->
- The Guide keeps your group order when a playlist refresh changes the
  provider's ordering, channel logos keep loading during guide refreshes, and
  turning the only playlist back on in Settings restores its channels. <!-- #796 #822 #859 -->
- Live HLS can recover from temporary provider errors during an expected pause
  between segments, and fixed stale video in part of the screen when switching
  to a lower-resolution H.264 stream on Android emulators. <!-- #826 #890 -->
- With **Play last channel** enabled, Patina opens the last channel full screen
  while the guide loads, including in All playlists; with it off, Patina opens
  the guide and shows saved channels while listings load, with a five-second
  limit on the startup splash. <!-- #761 -->
- With **Channel numbers** turned off, channel numbers no longer appear in
  overlays, banners, the play bar, multiview, History, swipe previews, or search
  results. <!-- #777 -->
- Held remote keys no longer change channels or navigate back after closing
  program details, and the remote editor shows TV-only bindings as defaults on
  other devices. <!-- #815 -->
- Picture in picture from the main window floats and stays above other windows
  on Hyprland and restores the previous layout on exit. <!-- #759 -->
- On Linux, library recovery explains when the system keyring is missing or
  locked, and new libraries can explicitly use a local file key when the keyring
  is unavailable. <!-- #757 -->
- On Linux and Windows, Patina no longer sometimes crashes as it quits. <!-- #810 -->
- You can retry clearing Recently watched in a browser if the save fails, and
  headless TUI snapshots wait for the demo guide to load and use an isolated
  temporary profile. <!-- #829 #856 -->

<!-- skipped:
#754 NSH dependency pin and version bump
#758 tests: guide waits and sweep exceptions
#769 developer setup: macOS local build and docs
#779 contributor docs and tooling
#783 Sports internals: provider adaptation contracts
#784 tests: Sports matching corpus
#785 Sports internals: source profiles, not yet exposed
#788 developer tooling: macOS packaging script
#794 tests: recorded player state
#795 CI: architecture counts report
#798 tests: native channel wait
#799 tests: app coverage
#800 fixes to Sports search before release, and a test fixture
#801 tests: Sports contract coverage
#803 tests: headless harness timeout messages
#804 tests: Sports matching corpus expansion
#812 CI: Windows lane split
#817 release tooling: changelog written at release time
#818 tests: SQLCipher init coverage
#821 wizard test stability
#825 tablet gesture test stability
#827 macOS release packaging verification
#828 CI coverage floor calibration
#830 CI flaky-test reporting
#836 repository review configuration
#837 Cast picker test stability
#842 guide scroll-cost test stability
#849 developer Sports coverage diagnostic
#853 README screenshots
#855 macOS packaging, release notes, and trailer preview tooling
#896 NBA scenario clock test stability
#903 CI draft deferral and Android smoke build sharing
#908 late PIN window test stability
#909 Linux display refresh protocol and controller tests
#913 internal replay and guide refactoring and recording tests
-->

## [0.2.4-beta.4] - 2026-12-13

Enable **Sports Hub** in **Settings → Sports** to use the Sports features below.

### Added

- Game details show announced broadcasters. You can save preferred channels
  for individual teams or a whole league. <!-- #914 -->

### Changed

- Sports Hub opens at **Now**. The arrows for earlier and later games stay
  on the same row as the game. <!-- #915 -->

### Fixed

- Sports can resume a game after a blocked guide selection. Multiview tiles
  now wait their turn for a PIN while the main channel opens. <!-- #912 -->
- **Lock now** cancels pending parental checks, and you can retry a PIN
  after a temporary lock. <!-- #912 -->
- You can rename a masked channel to “Channel”. <!-- #912 -->
- Hidden scores stay hidden next to resolution tags, and episode numbers
  are less likely to be mistaken for scores. <!-- #912 -->

<!-- skipped:
#913 internal replay and guide refactoring and recording tests
-->

## [0.2.4-beta.3] - 2026-12-12

Enable **Sports Hub** in **Settings → Sports** to use the Sports features below.

### Added

- Watch Premier League, NBA, and college football games in Sports through Live
  TV's own surfaces (play bar, context menu, Recently watched strip, and
  banner), with saved-club rows in matchday order, cup listings, and
  spoiler-free replay options. <!-- #888 #891 -->
- Sports can suggest dedicated home and away team channels when the guide has
  a gap. <!-- #902 -->
- Full-screen playback can now match more film and TV frame rates, with a new
  desktop option and better handling of uneven motion on Android TV (including
  trying another compatible display mode) and mobile devices. <!-- #897 #904 -->

### Changed

- Choosing **Watch live** or **Start from beginning** when joining a game in
  Sports now opens it full screen. <!-- #872 -->
- Sports shows bye weeks and uncertain channels more clearly, keeps game
  controls and announcements consistent during playback, and updates Live games
  independently of the last league browsed. <!-- #857 -->

### Fixed

- With Sports scores hidden, the **Next** line no longer shows results for
  teams outside the Sports snapshot, and **Recently watched** no longer shows
  result titles after a relaunch. <!-- #901 -->
- Sports can expand a verified live preview after reopening the hub without
  falsely reporting that the airing changed. <!-- #870 -->
- Games can resume after you cancel a replacement channel's PIN, multiview
  games can resume while the main player waits for a PIN, approving a
  protected channel opens it in the intended player window or tile, and
  dismissing the PIN keeps a previously paused tile paused. <!-- #887 #906 -->
- A delayed channel switch can no longer follow a replaced playlist, and
  Search checks whether a program is still live or available for replay when
  you select it. <!-- #899 -->
- Replays and episodes stay on the selection you made when the guide or
  episode list changes during loading or PIN entry. <!-- #907 -->
- Record keeps the program you selected in the guide, and delayed Cancel or
  Delete commands respect your original choice. <!-- #893 -->
- Choosing a TV stays tied to that receiver when discovery refreshes, and
  canceled pairing actions no longer restart an import or show stale copy
  feedback. <!-- #898 -->
- A pending playlist edit or removal is discarded if another playlist has
  taken its place. <!-- #900 -->
- Patina ignores outdated confirmations when you reopen a backup, change an
  import form or shortcut, or receive a different update offer. <!-- #905 -->
- Channel logos now keep loading when the TV guide refreshes. <!-- #859 -->
- You can retry clearing Recently watched in a browser if the save fails. <!-- #856 -->
- Fixed stale video in part of the screen when switching to a lower-resolution
  H.264 stream on Android emulators. <!-- #890 -->

<!-- skipped:
#842 guide scroll-cost test stability
#855 macOS packaging, release notes, and trailer preview tooling
#896 NBA scenario clock test stability
#903 CI draft deferral and Android smoke build sharing
#908 late PIN window test stability
#909 Linux display refresh protocol and controller tests
-->

## [0.2.4-beta.2] - 2026-12-11

Enable **Sports Hub** in **Settings → Sports** to use the Sports features below.

### Added

- Watch NFL games through the Live TV player. Open **Live games** from the
  play bar or the recently watched strip, browse all teams and their bye
  weeks in Sports, and confirm the game when a channel is unverified. <!-- #840 -->
- Rename a channel or restore its provider name directly from the Guide's
  channel menu. <!-- #834 -->
- Choose whether the Guide's current-time line is hidden, stays in the time
  bar, or runs across the grid. <!-- #831 -->
- Open a trailer from a movie's details when its playlist provides a trailer
  link. <!-- #835 -->
- Enter an optional box serial number when adding a Stalker portal that
  requires one. <!-- #819 -->

### Changed

- Sports Hub temporarily shows NBA, NFL, college football, and Premier
  League only. <!-- #824 -->
- Sports keeps the timeline in landscape, opens full screen when you tap
  the preview, and groups overlapping games under one team label. <!-- #823 -->
- Tap a favorite's star in the Guide to remove it. Use **Undo** to put it
  back in its previous place. <!-- #832 -->
- Patina suggests an editable XMLTV guide link when you add an Xtream-style
  M3U playlist link. <!-- #852 -->

### Fixed

- The Guide keeps your group order when a playlist refresh changes the
  provider's ordering. <!-- #822 -->
- Live HLS can recover from temporary provider errors during an expected
  pause between segments. <!-- #826 -->
- Headless TUI snapshots wait for the demo guide to load and use an isolated
  temporary profile. <!-- #829 -->

<!-- skipped:
#821 wizard test stability
#828 CI coverage floor calibration
#827 macOS release packaging verification
#825 tablet gesture test stability
#830 CI flaky-test reporting
#836 repository review configuration
#837 Cast picker test stability
#849 developer Sports coverage diagnostic
#853 README screenshots
-->

## [0.2.4-beta.1] - 2026-12-11

### Added

- **Sports**, a guide to live games (**Settings → Sports → Sports Hub**, off
  by default). It loads ESPN schedules and team logos, finds the channel in
  your guide that shows each game, and lets you watch, start over, record or
  set a kickoff reminder. Games with no matching channel are labeled
  schedule-only. <!-- #765 -->
- Customize the full-screen play bar in **Settings → Playback → Play bar**.
  Add Search and hide Display, Record, or Multiview. <!-- #780 -->
- Add an Emby server from Add playlist to watch its movies and shows in Patina.
  Resume positions and watched status sync with Emby. <!-- #763 -->
- Support for XZ-compressed XMLTV program guides and M3U playlists (`.xml.xz`,
  `.m3u.xz`), detected automatically from the file contents. <!-- #756 -->
- On a TV, hold OK over live TV to open a strip of recently watched channels,
  with the TV guide first and a button that clears the list last. <!-- #776 -->
- Press Info again over the info card or the play bar to read the program's
  details. In Settings → Remote control, any key can open them directly. <!-- #776 -->
- **The guide opens on** setting (**Settings → Appearance → Categories**,
  **All channels** by default). Choose **Favorites** to start on your favorite
  channels; without any favorites, the guide opens on All channels. <!-- #777 #789 #797 -->

### Changed

- Sports finds the channel for many more games. It reads more ways guides
  write a game: the league before the teams, a dash or "@" between them, a
  ranking before a college team, or the teams named only in the description.
  It now covers college basketball and the UEFA Europa and Conference leagues,
  and a game stays live between score updates. When a listing doesn't clearly
  name one game, Sports leaves it unmatched instead of guessing. <!-- #786 -->
- The guide marks live airings even when the feed uses a stylized title marker. <!-- #786 -->
- Sports is available from the Movies and Shows sidebars when enabled. Its own
  rail highlights Sports, and Right on Sports in the Live TV rail opens the hub. <!-- #808 #813 -->
- Sports uses **Favorites** for saved teams and leagues. Use the context menus
  to favorite, hide, or reorder leagues and team rows, and to restore hidden items. <!-- #808 -->
- Select a Sports team or live game to preview its best verified feed.
  Use **More options** to choose another feed, or **Full screen** on the
  preview to enlarge the current stream. <!-- #808 -->
- FIFA World Cup is temporarily omitted from Sports. <!-- #806 -->

### Fixed

- Sports can match games listed in a TV guide subtitle, even when the title
  only names the sport. <!-- #811 -->
- Sports recognizes men's and women's markers in college basketball guide
  listings. <!-- #811 -->
- **Show scores** displays available verified scores in the Sports timeline.
  Sports keeps approved team logos available during fixture refreshes and
  when you return to the hub in the same session. <!-- #806 #807 -->
- Tapping a guide row during a channel list refresh no longer plays another
  channel. <!-- #816 -->
- Held remote keys no longer change channels or navigate back after closing
  program details. <!-- #815 -->
- The remote editor shows TV-only bindings as defaults on other devices. <!-- #815 -->
- On Linux and Windows, Patina no longer sometimes crashes as it quits. <!-- #810 -->
- Turning the only playlist back on in Settings restores its channels in the
  guide. <!-- #796 -->
- With **Channel numbers** turned off, channel numbers no longer appear in the
  channel list over the video, the banner and info card, the play bar,
  multiview, the History list, the swipe-to-change-channel preview or search
  results. <!-- #777 -->
- Closed captions on North American channels (CC1 to CC4, carried in the
  video) now appear in the subtitle list and show on screen. On Android, a
  stream lists detected CEA-608 services and keeps declared digital CEA-708
  captions in direct MPEG-TS streams. Updated desktop players
  list each detected CC1–CC4 service separately. Older desktop players label
  their caption track CC. <!-- #775 #778 #781 #791 -->
- If Emby is temporarily unavailable when you stop or finish a title, Patina
  can retry the update when you open details from Emby with playback idle. <!-- #791 -->
- Picture in picture from the main window now floats and stays above other
  windows on Hyprland, and restores the previous layout on exit. <!-- #759 -->
- On Linux, library recovery explains when the system keyring is missing or
  locked. New libraries can explicitly use a local file key when the keyring
  is unavailable. <!-- #757 -->
- With Play last channel enabled, Patina opens the last channel full screen
  while the guide loads, including in All playlists. With the setting off,
  Patina opens the guide and shows saved channels while program listings
  load. The startup splash has a five-second limit. <!-- #761 -->

<!-- skipped:
#754 NSH dependency pin and version bump
#758 tests: guide waits and sweep exceptions
#769 developer setup: macOS local build and docs
#779 contributor docs and tooling
#783 Sports internals: provider adaptation contracts
#784 tests: Sports matching corpus
#785 Sports internals: source profiles, not yet exposed
#788 developer tooling: macOS packaging script
#794 tests: recorded player state
#795 CI: architecture counts report
#798 tests: native channel wait
#799 tests: app coverage
#800 fixes to Sports search before release, and a test fixture
#801 tests: Sports contract coverage
#803 tests: headless harness timeout messages
#804 tests: Sports matching corpus expansion
#812 CI: Windows lane split
#817 release tooling: changelog written at release time
#818 tests: SQLCipher init coverage
-->

## [0.2.3] - 2026-12-09

The macOS and Windows downloads are preview builds.

### Added

- **Allow HTTPS to HTTP redirects** setting (**Settings → Playlists**, off by
  default, scoped to media stream requests only). When a provider redirects an
  HTTPS stream to plain HTTP while the setting is off, playback shows a clear
  error with an action to enable it instead of looping on **Reconnecting…**.
- **Update channel** setting (**Settings → General → Update channel**, defaulting
  to **Stable**) so users can opt into **Beta** pre-release updates and return
  to **Stable** without downgrading.
- Copy your playlists, favorites, groups and watch history to another device,
  without an account. **Settings → Playlists → Share with another device** shows
  a code right away. On the other device choose **Import from another device**,
  there or on the first-run screen: a phone or tablet imports as soon as its
  camera sees the code. A computer or TV shows a code and a number instead: on
  the device that has your library choose **Scan code**, or choose the waiting
  device and enter its number. It can also pick a device that is sharing nearby,
  which then asks you to approve. Parental locks go along, the PIN does not: the
  other device asks for a new one. Playlists opened from a file stay on their
  device.
- Android phones, tablets and TVs can record frame release timing, decoder drops
  and buffering in the local diagnostic log with the Playback diagnostics switch.
- Playback diagnostics on Linux, macOS and Windows include frame timing and
  display details to help track down bursts of dropped video frames.

### Changed

- The App updates panel left-aligns its contents and gives the release notes a
  larger heading with more space above it.
- The Patina icon fills more of its slot on the Windows taskbar.
- Video on Windows takes less time to draw, which helps integrated graphics and
  multiview keep up with 50 and 60 fps channels.

### Fixed

- On TV, use D-pad Right to reach a playlist's More options and Delete buttons
  in Settings → Playlists.
- Deleting a playlist stops playback from it and removes its channels from the
  guide, even when a replacement playlist cannot load.
- Playback continues when entering and leaving picture in picture on Linux.
- Escape, Alt+Left (also Cmd+[ on macOS) and the mouse's back button go back
  again in the main window on Linux, macOS and Windows.
- When casting ends unexpectedly, the player shows a status you can recover from
  with **Play** or **Cast to TV**. The Cast picker shows when it is searching and
  lets you retry an empty search.
- Video on Windows no longer drops frames while waiting for the app to draw
  them. 50 and 60 fps channels were affected the most.
- Search keeps focus on the query field when new program results arrive.
- Updating the guide right after editing its sources uses the saved sources
  and keeps the requested update running.
- Guide-source actions stay in place while their sheet is open. A second press
  on a playlist checkbox reverses the first even while it is saving.
- Guide menus stay open during background updates while their channel or group
  is still available.
- The guide timeline stays where you scroll when a new page of listings arrives.
  It also stays in place when you hold a drag still before lifting.
- Custom group channel counts update after you copy or move channels and go Back.
- Channel reorder handles appear when the order has loaded. You can go Back
  while it loads.

## [0.2.2] - 2026-12-06

### Added

- Desktop users can turn on playback diagnostics in Settings to record frame rates,
  dropped frames and buffering in the local diagnostic log.

### Changed

- In fullscreen live playback, D-pad Up / Down, CH+ / CH−, Page Up / Page Down,
  vertical touch swipes, the play bar's Next / Previous channel buttons, and
  custom remaps bound to `channel_up` / `channel_down` now tune the next channel
  (+1) on Up / CH+ / Next and the previous channel (−1) on Down / CH− / Previous.
  D-pad Up / Down in the guide, groups, and channel list still move focus up and
  down the list.

### Fixed

- Resuming the last-watched channel also restores its guide group when the
  group still contains the channel.
- On fractionally scaled Wayland displays, the player sizes its video buffer
  to the output’s physical pixels, avoiding unnecessary rendering work.
- Stalled live streams now recover automatically on a fresh provider connection
  instead of hanging on "Reconnecting…". When a stream is shared with an active
  recording or multiview tile, viewers reattach to the shared input while it
  reconnects upstream in place on silence or trickle (for streams with PCR or
  an established baseline).
- Live HLS streams that skip segments in the provider's playlist now resume in
  place at the next available segment instead of ending playback or failing a
  shared recording.
- Progressive TS connections that trickle fewer than 188 bytes for 15 seconds
  at startup now time out cleanly instead of hanging indefinitely.
- Picture in picture on Linux (Hyprland) now floats, pins, sizes, and positions
  the compact window when entering from a tiled or full-screen window, and
  restores the window's prior tiled or floating state when leaving.
- Linux Cast discovery through Avahi now waits briefly after `AllForNow` for
  slower LAN receivers and resolves cross-family AirPlay addresses; casting to
  an unreachable Chromecast fails without retrying fallback transports, and
  unreachable receivers are cleared from the Cast picker cache.
- Shutting down Patina while a backup or background task is active no longer
  triggers UI updates against disposed state, while still flushing accepted
  writes.
- Cancelling, closing, or hiding a parental PIN prompt during verification no
  longer unlocks a retired request or locks other open windows.
- Transient notice toasts now clear bottom and horizontal safe areas, lift
  above the play bar in main and auxiliary player windows, and stay clear of
  the update overlays.
- The Patina app icon appears larger in Windows and Linux launchers and taskbars.

## [0.2.1] - 2026-12-03

### Added

- Play compatible clear MPEG-DASH (`.mpd`) channels from M3U playlists on
  Android, iPhone, iPad, and desktop.
- Chromecast can use Patina’s HTTP relay for compatible MPEG-DASH channels
  when direct provider playback is disabled or unavailable.
- Chromecast can play a live channel from its provider on desktop and on
  Android phones and tablets. Turn off **Let Chromecast use provider URLs**
  in Settings to keep the URL on the sender. Patina can send compatible
  channels over UDP and falls back to its HTTP relay when streaming cannot
  start. **Chromecast HTTP relay** always selects the relay.

### Fixed

- Patina retries sooner if a temporary network failure interrupts the
  launch update check, so the update prompt can still appear when an
  Android TV reconnects after startup.

## [0.2.0] - 2026-12-02

### Changed

- A new look for Patina: the app icon is a vintage TV set with rabbit-ear
  antennas and a "p" on its screen, on every platform (Android's themed
  icon included), and the Android TV banner shows the patina wordmark on
  the set.
- The startup screen shows the new logo at a size that suits the screen,
  centered on the app's background, on phones, tablets, desktops and TVs,
  instead of a widescreen picture with bars around it on screens of
  another shape.
- Patina's update notices and dialogs sit near the bottom center, with centered
  messages and actions. On TV remotes, Back replaces redundant Close buttons
  on screens such as Search and Recordings.

### Fixed

- The focused button in Patina's Android TV update prompts stays readable.
- Android phones and tablets show their own installation permission steps.
- On Linux, Copy command keeps the verified package instructions open so you
  can download the package next. A browser download remains available if
  verification fails.

## [0.1.16] - 2026-12-02

### Added

- Android TV: **Match the content's frame rate** (Settings → Advanced, off by
  default) switches the TV's refresh rate to suit the live channel's frame
  rate (50 or 59.94 frames a second, for example), so motion is smooth on a
  TV left at another rate instead of juddering or dropping frames. The switch comes after a few
  seconds on a channel, never while you flick through channels, and a notice
  says it is coming: the screen goes black for a moment while the TV changes
  rate, and Back cancels it. A 4K TV that cannot show that rate in 4K
  without losing its picture mode (Dolby Vision, for example) switches to
  1080p for channels of 1080p or less. The first time a rate is used on a
  TV, Patina asks whether to keep it and goes back to the previous one if
  you do not answer. The rate stays through pauses, the guide and channels
  at the same rate, and the TV's own rate returns when you leave live TV or
  turn the setting off. If the TV's **Match content frame rate** setting is **Never**,
  Patina does not switch.
- On Android, the player's frame-rate badge now also shows for live channels
  that declare no frame rate: Patina measures the rate from the video itself
  within a few seconds. When a channel declares a rate and the video plays at
  another, the badge shows the measured one.
- On Android, the info card shows the display's refresh rate beside the
  stream's frame rate, for example "59.94 fps · display 29.97 Hz", so you can
  see when the two do not match.

### Changed

- Android playback avoids queueing duplicate video frames for the same
  display refresh.
- On Mac, video decoded by the hardware decoder now stays on the graphics
  processor instead of being copied to memory and back for every frame, so
  playback uses less CPU and battery. If a stream cannot be shown that way,
  Patina copies it as before.

### Fixed

- Patina's dialogs on Android TV focus the main button, so a single press
  of OK selects it. Dialogs for destructive actions focus Cancel.
  The in-app update also leaves Android's installation confirmation clear
  of Patina's own prompt.
- Play/Pause works while casting is connecting or the TV is still answering
  an earlier press. Before, such a press was ignored. Now the button shows
  your choice at once, and Patina applies it when the TV is ready, or to this
  device if playback comes back here.
- Live progressive MPEG-TS channels whose server ends each HTTP response (for
  example every 30–60 seconds) no longer freeze for 15–20 seconds before
  reconnecting: Patina's shared live input now reopens the provider response at
  once so playback and shared recordings continue without dropping the player
  connection.
- On Android, a quick remote tap whose release arrives late under load is no
  longer misread as a long press. Press duration now uses the system's key
  event timestamps, and cancelled presses or window focus loss clear any
  pending hold without triggering a tap.
- On Android, a remote tap is also no longer taken for a long press when a
  busy device passes on the key's release up to 0.6 seconds after the
  long-press time. Patina now recognizes a hold when the remote starts
  repeating the held key. With a remote that never repeats keys, letting go
  after the long-press time still counts as a hold, and a key kept down acts
  0.6 seconds after the long-press time.
- The "A new version of Patina is available" question is easy to see. It
  used to sit at the bottom right in the TV Guide's own colors, over the
  guide's rows, and could pass for part of the guide. It now appears at the
  top right, on a card tinted with your accent color and outlined in it,
  clear of the guide's rows and in every color theme. Its buttons and keys
  work as before.
- Refreshing a playlist added from a file on Linux, macOS or Windows now reads
  that file again, so channels you added to it appear. Before, Patina re-read
  the copy it made when you added the file and reported an update with the old
  channels. If the file was moved or deleted, the refresh says the playlist
  file could not be opened and keeps your channels; **Change file…** picks it
  again. A file playlist restored from a backup, added before this version, or
  added on a device that cannot open the file again is shown as a saved copy:
  its refresh reads that copy, and **Locate file…** (or **Replace file…**)
  picks the file again, keeping its favorites and settings.
- On Android, a playlist file you pick is read again on refresh too, and a
  playlist's quick menu in Settings offers **Change file…** next to
  **Refresh now**. Patina gives back its access to files no playlist uses
  any more, such as those of a library a restored backup replaced. A TV
  without a file picker no longer offers a playlist file it cannot open.
- Moving up and down the groups column in the TV Guide keeps up with the
  keys: the guide shows a group's channels once you stop on it, as the
  player's channel list does. In both, the list now waits for quick
  separate presses to stop, not only for a held key, so tapping through
  several groups no longer shows each one on the way. OK, Right and the
  other keys act on the group the focus is on.

## [0.1.15] - 2026-12-01

### Changed

- On Android 13 and later phones and tablets, Patina's card in the recent
  apps shows a plain Patina background, not a still of the channel that was
  playing. Pressing Home during multiview no longer stalls the system for
  seconds on slow devices while it took that picture, and a channel that
  parental controls lock no longer stays visible there.
- Windows can install updates from inside Patina once releases publish a
  signed update manifest. **Download and update** downloads the setup the
  manifest names, checks it, and, once you confirm, closes Patina and opens
  the installer, which waits for Patina to finish closing. No browser is
  needed. Until then, Windows opens the release page as before. Windows 11's
  Smart App Control may block the unsigned installer, as it blocks a manual
  install.
- The Linux AppImage can update itself from inside Patina once releases
  publish a signed update manifest. **Update AppImage** shows the release
  summary, downloads the image the manifest names, checks it, and, once you
  confirm, replaces the AppImage you started, keeping the old one beside it
  as `<file>.<old-version>.previous`. Restart Patina to use the new version.
- For the `.deb`, `.rpm` and pacman packages, **Download package** now shows
  the release summary, the checked package's address and SHA-256, and the
  command that installs it (`sudo apt install`, `sudo dnf install` or
  `sudo pacman -U`), which you can copy. Patina never installs these
  packages itself.
- Windows video playback now decodes on the GPU (`d3d11va`) where the
  graphics card supports it and draws with Direct3D 11 (through ANGLE) at the
  display's native resolution, up to 3840×2160, instead of decoding and
  scaling on the CPU. CPU use drops sharply and video is sharper on HiDPI
  screens. Patina falls back to software by itself when GPU acceleration is
  unavailable or a stream has no hardware decoder.
- Closing the main window no longer closes the player windows on Linux,
  macOS and Windows. While a player window is open, the main window hides
  and stops its own playback, and the player windows play on. **New
  window** (Ctrl+N, Cmd+N on macOS) or the macOS Dock brings the main
  window back. Patina quits when its last window closes; Quit still closes
  everything.
- Player windows on Linux, macOS and Windows take channel numbers and
  **Search** for their own player (Search plays live TV there; a past
  program shows its details), and each window shows its own notices, such
  as the digits being typed or no provider connection being free, instead
  of the main window showing them.
- Multiview opens while player windows are open. Its tiles use the player
  slots the windows leave free (one window leaves three tiles), the windows
  play on, and leaving multiview stops only its tiles. Only with three
  player windows open does it still ask to close one.
- Update checks read a signed release manifest once releases publish one.
  **Check for updates** then shows the release's short summary as its
  release notes, so a TV box without a browser can read what changed, and
  an update whose signature does not verify is reported as "The update
  could not be verified" rather than offered. Versions 0.1.14 and older keep
  checking GitHub as before.
- The Android APK from GitHub installs its own updates, so a TV box without a
  browser can update from **Settings → About → Check for updates**. Patina
  downloads the signed release straight into Android's installer and Android
  asks you to confirm. The first time, Patina walks you through allowing it to
  install apps, with steps for Android TV and Fire TV when the settings screen
  is missing. Problems (no space, no installer, Android refusing the package)
  appear as dialogs you answer with the remote, not as passing messages. The
  Google Play version still updates through Play.

### Added

- macOS: Patina can update itself from **About → Check for updates**,
  without a Developer ID signature, once releases publish a signed Sparkle
  feed. **Download and update** shows the download, then **Install and
  Relaunch**; relaunching waits for a recording in progress. The first
  release with this is installed from its disk image as before.
- A favorite whose channel is missing from its playlist's latest update is
  now pointed out. A line above Favorites says how many there are, and
  **Review**, the Favorites menu or, when no favorite is left to show, the
  empty Favorites offer to remove them after asking. They are still kept
  until you remove them, and come back if the provider restores the
  channel.

### Fixed

- A player window's guide scrolled back to an older day no longer loses
  that day's programs when the main window's guide returns to now.
- **Streams at once** shows in **Settings → Playlists** again. Since it
  became one setting for every playlist, no page listed it.
- New window from an empty group no longer opens on a hidden channel when
  the playlist's first channel is hidden.
- A playlist unchecked in the guide's **All playlists** menu can be checked
  again from the same menu, on TV, phone, tablet and desktop. Before, its
  row stayed greyed out and only **Settings → Playlists** could show it
  again.
- Multiview adds a channel as soon as a playlist reports that its account
  allows more streams at once. Before, for up to a second after a refresh
  raised the allowance, adding a tile could still say "Your account allows
  1 stream at once".
- Favorites can be reordered with All playlists on, from the Favorites
  menu, **Group options…** or a channel's menu. Favorites keep one order
  across playlists: reordering in one playlist or in All playlists keeps
  every other favorite in its place, including a hidden playlist's, which
  return to their places when it is shown again.
- The play bar keeps its **Subtitles and tracks** (CC) button while a
  stream plays, even when the stream has no subtitles or other tracks to
  choose. It opens Subtitles, which then says "No subtitles available", and
  lists the stream's audio and video choices beneath, so the bar no longer
  shifts from channel to channel.
- **Record** pressed in the last seconds of a program, or at the end of an
  hour on a channel without guide data, now records instead of ending at
  once as a missed recording with nothing captured. When the program has
  less than a minute left, Record captures the next hour.
- Moving up and down the groups in the player's channel list keeps up with
  the keys, as moving through the channels does: the channels of the group
  you stop on appear just after.
- With **Play the focused channel by itself** on, a slow start no longer
  tunes a placeholder channel before your playlist appears, and **Play the
  last channel on start** still plays your last channel.
- Restoring a backup no longer deletes this device's diagnostic log files
  and last crash report, so a diagnostic log exported after restoring over
  a damaged library still reports the crash that came before.
- When Patina resumes the last channel at launch, the update prompt now
  appears over the playing channel instead of waiting until you leave full
  screen, and its question is larger and easier to read. **No** or Back
  dismisses it without interrupting playback.

## [0.1.14] - 2026-11-29

### Added

- Player windows on Windows: **Open in new window** in a guide channel's
  menu plays that channel in a separate Patina window, with its own guide
  and its own picture in picture, as on Linux and macOS.
- **New window** on Linux, macOS and Windows: a play bar button, or Ctrl+N (Cmd+N or
  File ▸ New window on macOS), opens another Patina window on its own guide,
  at the channel playing in the window you are in (or the one its guide
  focuses when nothing plays). Nothing plays there until you pick a
  channel.
- Pause and resume AirPlay casts from Android, Linux and Windows.
- **Multiview** on iPad (preview): two channels side by side in a full-size
  window, as on Android tablets, on iPads with more than 2 GB of memory.
  Performance on older iPads is still being measured. On an iPad or Android
  tablet held upright, the two channels play one above the other, and the
  play bar keeps Multiview in its row.
- **Picture in picture** on iPad: the play bar's button plays the channel in
  the system's floating window, which keeps playing when you leave Patina.
  While the window plays, Patina shows that picture in picture is open, and
  the window's button back to the app returns to the full-screen player.

### Changed

- **Streams at once** is now one setting in **Settings → Playlists**, for
  every playlist, instead of an action of each playlist. **Automatic**, the
  default, uses the allowance your provider reports, or two streams when it
  reports none (before, one), so a second multiview screen or window plays
  without changing anything. A value you set for a playlist carries over: the
  largest becomes the setting.
- **AirPlay casting** is now on by default on Linux and Windows, so AirPlay
  receivers appear in **Cast to TV** alongside Chromecast. You can turn it off
  in **Settings → General**. On Linux, your first AirPlay cast shows the
  firewall command that lets your TV connect back; **Continue** starts the cast.
- The play bar groups its buttons by what they do, in the same order on every
  device: sound, picture, tracks, **Channels** and **Guide** at the left edge;
  **Favorite**, **Program details**, **Record** and the ways to watch at the
  right edge; the playback buttons stay in the middle. Every button your
  device offers shows when there is room: on a phone held sideways, Cast,
  Multiview and Record no longer hide under More.
- A new player window (**Open in new window** or **New window**) opens at the
  size of the window you opened it from, instead of a fixed size.
- On macOS the play bar has a separate **AirPlay** button next to **Cast to
  TV**. Click it to choose an AirPlay display in the system menu; it shows
  only when AirPlay displays are around or while AirPlay plays. **Cast to
  TV** now lists only this Mac and your Chromecast receivers, with no second
  device button inside the list.
- On iPad the play bar's cast button is now the **AirPlay** button, drawn
  like the other play bar buttons, and lights up while AirPlay plays.
- On Android TV, **Press Back twice to leave** is now on by default so a single
  Back press on the main menu does not leave Patina by accident. You can turn it
  off in **Settings → General**.
- Picture in picture on the desktop now shrinks the window you're in, the same
  way in the main window and in windows from **Open in new window**. No second
  window opens and the main window no longer shows a "Playing in
  picture-in-picture" placeholder. The small window has previous and next
  channel buttons; its ✕ stops playback and the main window comes back on
  its guide.
- Patina now checks for app updates at launch by default and asks with a simple
  **Yes** / **No** prompt when a new version is available. Selecting **Yes**
  starts the update directly; selecting **No** dismisses it. **Check for
  updates** in Settings → About remains available to view release notes and
  check manually, and the update-frequency picker has been removed.
- A channel opened with **Open in new window** now has its
  own TV guide. Back, G or **TV guide** shows it instead of closing the
  window, and a channel picked there or in its channel list plays in that
  window. Stop leaves the window open on its guide.
- The Cast to TV list shows each TV as soon as it answers instead of waiting
  for the whole search, and connecting to the chosen TV starts sooner.

### Fixed

- On iPad, AirPlay that comes back to the iPad another way than Patina's
  AirPlay menu (Control Center, the Apple TV ending it, or a slow switch)
  now plays the channel on the iPad again, with all its play bar buttons,
  instead of ending with nothing playing.
- On macOS, choosing this Mac in the AirPlay menu now plays the channel on
  the Mac again even when the Apple TV takes a few seconds to let go, instead
  of ending with **Casting ended.** and nothing playing.
- Casting a multiview tile you are watching full screen now ends the
  multiview session: its other screens stop streaming, and Back no longer
  brings the grid back over the cast.
- On iPad, the **AirPlay** button now stays in the play bar in the narrowest
  windows (Slide Over), instead of disappearing.
- A new player window (**New window**, **Open in new window**) now tells you
  at once when its channel would exceed **Streams at once**, instead of
  showing it reconnecting forever. A stream Patina itself holds back for the
  limit (a multiview screen too) now says so and stops retrying.
- At its streams limit, multiview no longer offers **Add it anyway**, which
  then failed: it says how many streams are allowed and points to **Streams at
  once** in Settings.
- A cast that ends while a pause or play is on its way to the TV now asks
  **Casting ended.** with **Play here**, instead of leaving nothing playing.
- A window from **Open in new window** now sizes its channel list, menus and
  controls to itself, not to the main window.
- Casting to a Chromecast or Google TV no longer gives up while the TV is
  already playing and then returns playback to your phone or tablet. Starting
  a cast when the TV's media receiver isn't running no longer fails after a
  long wait.
- Stopping a cast, or a cast that fails, closes the cast screen on the TV
  instead of leaving it showing the cast icon. If the cast screen was already
  open before Patina connected, it can stay open while the TV is still trying
  to load a stream it cannot reach.
- While Patina connects to a TV, the Cast to TV list marks that TV rather than
  This device.
- Live channels no longer stutter or show **Reconnecting** every minute or two
  when a provider delivers the next part of the stream late or a request to it
  briefly fails. Live playback now starts about two segments behind the
  provider's newest, so it keeps some picture in reserve.
- A guide that combines playlists no longer opens partway down the list when a
  later playlist loads before an earlier one. Until you choose a channel, it
  stays at the top.
- Deleting playlists down to a single enabled playlist now returns the Live TV
  guide to its flat group list instead of keeping a collapsible heading for the
  only remaining playlist.

## [0.1.13] - 2026-11-28

### Added

- Cast to AirPlay receivers from Linux and Windows. Turn on **AirPlay casting**
  in Settings. On Linux, Patina shows the firewall command that lets your TV
  connect back.
- **Check for updates** on Android, macOS, Windows and Linux shows your version,
  the latest release and its notes. Patina checks GitHub weekly by default; you
  can change how often or turn checks off. Download the package for your device
  from the same screen.
- If your saved library is damaged, Patina lets you restore a backup or start
  fresh at launch, and keeps a copy of the damaged library.
- **Send a diagnostic log** in Settings saves or shares a report with addresses
  and credentials removed. Nothing is sent unless you ask.
- Choose whether Favorites, Recently watched and All channels appear in the
  channel categories.
- On Android TV, you can require a second Back press to leave Patina.
- Previous channel and Next channel buttons sit beside Play on computers,
  tablets and phones during live playback.

### Changed

- The full-screen play bar is smaller and covers less of the picture. Open
  **Details** to read the program description.

### Fixed

- Channel names in a guide that combines playlists no longer end with the
  playlist name.
- The channel list opened during playback shows channel logos.

## [0.1.12] - 2026-11-27

### Added

- Cast live channels from Android phones and tablets to Chromecast and AirPlay
  receivers on the local network. Use **Play here** to return to your device.
  You can also use Android’s media controls while the screen is off.

### Fixed

- The guide-data chooser exposes the full channel name to screen readers,
  including when large text shortens the visible title.
- If you delete stored guide data during an update, Patina keeps the deletion
  confirmation visible when the canceled update finishes.

## [0.1.11] - 2026-11-27

### Added

- Cast live TV to a Chromecast from the play bar on Linux, macOS, and
  Windows. Use Patina to pause, resume, or change channels. Choose **Play
  here** to return playback to your computer.
- Send live TV to an AirPlay display from the play bar on iPad and Mac.
  Choose your iPad or Mac again in the AirPlay picker to return playback to
  it.
- Delete a playlist with confirmation, or hide it from the guide and restore
  it later in **Settings → Playlists**.

### Changed

- The guide menus show how playlists, groups, and channels are sorted and
  let you change the order. Your custom positions are saved when you switch
  to another sort order.

### Fixed

- On phones and tablets, drag a playlist, group, or channel by its handle
  to reorder it. You can drag diagonally across the guide and drop it where
  you lift your finger. Swiping elsewhere on the row scrolls the list.

## [0.1.10] - 2026-11-26

### Changed

- Open **Settings → Playlists** to choose which playlists appear in the guide.
  Arrange them yourself or sort them by name. You can also rename or reorder
  playlists from their headings in the guide.
- When a channel or multiview session ends, Patina returns to the guide in
  your chosen layout. Opening Playlists or Organization from the player also
  uses that layout.

### Fixed

- Open quick channel actions in the TV Guide by holding OK, pressing Menu,
  touching and holding, or right-clicking. Press Menu in the player's channel
  list for the same quick actions. Choose **More options** for the full menu.
- Holding a favorite shortcut adds or removes the favorite once. This also
  works with custom remote and keyboard shortcuts.
- **Play from the beginning** uses the external player you chose for that
  group, just like selecting the program from the guide.
- The play bar, back arrow, and other control icons display correctly on Windows.
- If you run an M3U playlist server on the same device as Patina, you can play
  streams served from the playlist's own address and port.
- Screen readers announce the full names of Settings tabs when there is only
  room to show shortened labels.
- On Samsung TVs, canceling a new playlist while it's saving also cancels the
  guide address you entered with it.

## [0.1.9] - 2026-11-25

### Added

- Swipe up or down on full-screen live TV to change channels on phones and
  tablets. The play bar and screen reader actions also offer channel switching.
  You can turn the swipe off in Settings.

### Changed

- Each playlist's **Guide data** page puts refresh, retry, source editing and
  clearing guide data in one place. Clearing guide data asks for confirmation
  and affects only the selected playlist.
- Simplified the TV Guide and player controls and removed the unfinished
  Watchlist. Movies and Shows appear when an enabled playlist can provide an
  on-demand catalog.
- Keyboard and remote settings follow connected input devices. Android
  accessibility timeouts and iPad Switch Control give viewers more time to use
  playback controls.
- Multiview availability follows screen size, decoder capacity and stream
  limits. On phones it is available in landscape on unmetered networks. If an
  open session can no longer show multiple tiles, the tile you were listening
  to continues full screen.
- Android TV returns to the launcher and stops playback when you press Home.
  Picture in picture remains available on supported phones and tablets.
- Backup and restore appear where the device has a compatible file picker.
  Settings → About shows the privacy policy address before opening a browser.

### Removed

- Scheduled and repeating recordings have been retired. **Record now** and
  the Recordings library remain available on supported devices.

### Fixed

- M3U import keeps usable channels and reports skipped entries when some stream
  addresses are invalid. A failed Stalker refresh keeps the last complete
  channel list and offers a retry.
- Restore explains whether a backup is damaged or uses an unsupported format,
  settings version or database version, while preserving current data.
- The play bar shows **Play again** when on-demand playback finishes. On
  Android, external playback keeps streaming while the other player is open.
  Patina plays the channel itself if the external player is unavailable.
- Android's system Back gesture works from the welcome and library recovery
  screens. Samsung Tizen's home-screen Return opens an exit confirmation that
  you can navigate with the D-pad.
- On Samsung Tizen, the normal backdrop returns when you come back to the app
  with playback paused, and the picture returns when you resume.
- Recording reports failures to start and preserves partial captures when
  Android's Low Power Standby prevents a restart. Windows checks free space
  before starting a recording.

## [0.1.8] - 2026-11-23

### Changed

- Guide navigation and context menus are clearer on TV, tablet and desktop,
  with a direct group reorder action for named groups.
- Setup, platform controls, release and validation documentation is updated.

### Fixed

- Clearing a favorites list requires confirmation, and covered controls cannot
  change the selection while the confirmation is open.
- Untitled M3U channels use neutral display names while preserving guide matching.
- Backups select their documents from the library snapshot and report
  backup-specific restore validation errors.
- The recordings list keeps the position selected with the mouse wheel.
- The backup dialog now explains that exports keep guide setup and exclude
  downloaded program listings.

## [0.1.7] - 2026-11-23

### Added

- Open the Patina privacy policy from Settings → About on Android and iPad.

### Changed

- Android tablet and TV packages target Android 16 (API 36) and use optimized
  code and resources.
- Both a tap and a hold of OK open the play bar during full-screen TV playback.
- Live playback controls stay in one row and keep picture in picture visible
  when available. Additional actions move to More as space runs out.

## [0.1.6] - 2026-11-23

### Distribution

- Distribution-signed Android APK and AAB for tablets and TVs, Linux packages,
  an ad hoc signed macOS preview, and an unsigned Windows preview.
- Catalog schema 26 stores playlist group preferences. Keep a compatible backup
  before upgrading if you need to return to an older version.

### Added

- Patina's full interface on Samsung Tizen TVs, built on the NSH platform
  for Tizen (`hosts/tizen-nsh`, experimental, not the default package): the
  same screens, store and imports as on the other platforms. On 2020 sets it
  takes about 30 s to start the first time and over 20 s after that, so the
  Live TV package stays the one for them.
- Samsung Tizen TVs (experimental, 2020 / Tizen 5.5 and later): Live TV
  from an Xtream Codes account or an M3U playlist with its TV guide,
  full screen, channel zapping,
  Favorites and Recently watched. The app talks to the provider directly,
  keeps the guide between launches and downloads it again on the same
  schedule as the other platforms. See `hosts/tizen/README.md`.
- Samsung Tizen TVs: the Android TV guide screen (the playing channel's
  preview at the top left, the focused program beside it, the groups
  column beside the guide grid; OK on a live program watches it full
  screen, on an archived one plays it from its start), a play bar in full
  screen (Favorite, TV guide, Search), search of channels and of programs
  on now or later (the rail's Search or the Search key, with the TV's
  keyboard), and moving favorites (Blue on a favorite). Blue shows
  Favorites. The remote's Exit key leaves the app; Back never does. An
  existing install keeps its favorites.
- Desktop: a visible ⋯ "More options" on recordings rows and on the shown
  group in the guide's and the channel list's groups columns, so every
  secondary action has a pointer entry point beside right-click. A second
  player window's title says when it is muted. The desktop's wheel,
  shortcut, window and display rules are documented in `docs/desktop.md`.
- Multiview: an optional setting, **Sound follows the selected tile**
  (Settings, Playback, Player, Multiview; off by default), for viewers who
  prefer the focused tile to be heard (#179). With it on, moving the focus
  to another tile (the arrows, a tap or a click, or a tile added) makes it
  heard, and its speaker badge moves with it. A
  full-screen detour, enlarging, reducing and removing a tile keep the
  rules of #135. Desktop player windows and picture in picture keep
  **Listen to this**. Settings documents move to version 5; existing
  installs keep it off.

### Changed

- Long press or right-click on a channel opens its own actions. In the
  player’s channel list, long OK also opens those actions without tuning.
  Named groups have a direct rename action, and provider groups can restore
  their original name.
  Copying from a group starts with that group's channels.

- Whole-app backups no longer include the downloaded TV guide: its programs
  and descriptions, which can be most of a backup's size. Guide sources,
  channel matches, guide repairs and local guide files are still backed up.
  After a restore the app downloads the guide again at its first start
  instead of showing an empty guide. Backups made before still restore with
  their guide.
- Multiview and desktop player windows: the viewer chooses which player is
  heard, and focus never moves the sound (#135). A tile's menu, its pointer
  chrome, a window's play bar and a compact picture-in-picture window's
  controls offer **Listen to this**; the heard tile shows a speaker and the
  others a muted one, and compact windows show theirs in a corner. Adding a
  tile or opening a window does not take the sound; removing or closing the
  heard one gives it back to the one heard before it, else to the main
  player. A full-screen detour, enlarging, reducing and resizing keep it.
- Shows: an episode ending no longer pulls the viewer out of where they
  went (#187). Full screen is unchanged. On the series' details, the next
  episode plays in the preview behind them (Play or OK takes it full
  screen), or, with autoplay off, waits there selected with "Ready for the
  next episode". Anywhere else, such as a list, the guide or settings,
  playback stops and the series' card and Continue watching hold the next
  episode. A PIN prompt for the next episode no longer pops up on its own:
  when one would be needed, the next episode waits as with autoplay off.
- Back from a movie or an episode playing full screen now returns to its
  details instead of the guide, on every input (a remote's Back, Escape or
  Backspace, and the play bar's ‹, now labeled Movies or Shows): a movie
  on Play or Resume, a series with the played episode and its season
  selected. The title plays on, on the same player, and nothing is opened
  again. Back from the details then returns to the list or shelf the title
  was chosen from (Continue watching and Recently added included), on that
  title, and from there to the guide as before (#147). A Continue watching
  list or shelf is read again on the way, so a finished title leaves it. On
  a desktop in the operating system's full screen, the first Back from a
  movie, an episode or a recording now restores the window, as it does for
  live TV, and the next one returns to the details or to Recordings.
- Phone held upright, and other narrow portrait windows: the guide's header
  now stacks a preview as wide as the window over the focused program,
  instead of a thumbnail beside it. The channel list stays inside a narrow
  window, and where the video has no room beside the list it stays full
  screen under it instead of being laid out past the window's edge. On a
  phone the guide draws at 0.7 of the tablet's sizes, and the full-screen
  play bar's 44-point buttons keep one row on its side, the channel's name
  on a line above them. Phones run in landscape for now; portrait will get
  its own design (#168).
- When Patina plays the last channel on start and that channel is one of the
  playlist's favorites, Back from full screen now opens the Favorites list
  with the channel focused instead of All channels. A channel that is not a
  favorite of that playlist still returns to All channels.
- Desktop: closing the main window while recordings keep Patina running now
  also closes every player window and the picture-in-picture window, as
  quitting does; only the recorder runs on. On macOS and Windows a window
  left without a reachable title bar after a display is removed moves onto
  the nearest remaining display.
- In the TV Guide with a preview, select a live channel to tune it and select
  it again to expand the same stream to full screen. Up and Down wrap through
  channels and groups. The guide drawn over video follows its channel selection
  setting.
- The TV Guide shows the selected channel, its favorite status, and its source
  playlist and group beside the preview. The playlist label identifies the
  source even when two playlists have channels with the same name.
- The full-screen play bar shows the current program, its description, what's
  next, and stream quality above the controls. Play/Pause stays centered on
  TVs, tablets, and desktops.
- Empty Movies and Shows screens say why they are empty and offer one action:
  add a playlist, open the playlist's new **Movies and series** switch, retry
  a failed import, or refresh. A movie or series list that fails while live
  channels import is shown as a failure, not as an empty catalog.
  In a small window the message and its action take the whole width:
  the categories make way, and Close and the rail stay beside it, so
  **Add playlist** can be clicked or tapped at any text size.
- Catalog schema 24 records movie and series lists that failed to download.
  Downgrading an existing catalog is unsupported; retain a compatible backup
  before upgrading.
- Catalog schema 25 and settings version 4 store their names in US spelling
  (#139): favorites, guide programs and canceled recordings and imports keep
  their data when an existing catalog upgrades or an older backup restores.
  Settings and backups written before keep loading; a backup made before a
  settings version change now restores instead of being refused. Downgrading
  is unsupported; retain a compatible backup before upgrading.
- Tablets: scrolling the guide's channels or the channel list, or panning its
  timeline, cancels a preview that **Play the focused channel by itself**
  was about to start; a channel you tapped still plays. Panning into another day no
  longer scrolls the channels back to the focused one.
- Android: a call or a navigation prompt pauses playback and resumes it
  when it ends; another app's media and unplugged headphones or a
  disconnected Bluetooth headset pause it until you play again. A stopped
  channel never restarts by itself. All players share one audio focus.
  Patina no longer takes the audio back from another app until you play
  again, keeps it through the end of a call, gives it up when playback
  stops or goes to the background during a call, and holds none for an
  ended stream. In multiview the heard screen is the one paused and
  resumed. Anything you do to playback during a call (play, pause, seek,
  change channel) keeps the call's end from resuming over it.
- Guide on tablets: a drag at the top of the list, or one a scroll takes
  over, cancels a waiting preview too; and a
  pan from the program on air no longer cancels a channel you just
  tapped or restarts a canceled preview when you pan back.

### Fixed

- Screen readers: the play bar over full-screen video no longer hides a
  few seconds after it opens while a screen reader runs, so TalkBack and
  VoiceOver users can swipe to its controls. It stays until a double tap on
  the video, Back or (off a TV) a key hides it. Multiview's pointer chrome
  stays the same way (#192).
- Movies and Shows: a title that follows another (the next episode, or
  another title chosen) no longer stays on "Loading…" when the recording
  host restarted while the earlier one played. Retiring the earlier
  title's stream waited forever on the stopped host's executor (#187).
- Movies and Shows: Back to a title beyond the first screenful of the list
  (from its details, or from the title playing full screen) now scrolls the
  list to that title, shown and selected, instead of showing the top of the
  list with the focus out of sight (#176).
- Shows: Back from an episode to an ordinary category now shows the new
  progress on the series' card at once, as movie cards already did, without
  the list being read again (#177).
- Cold start: the guide's first screen (the channels around the last one
  watched) shows as soon as it is read from the store, instead of only
  after the whole guide window was read, about half a second later with
  7,000 channels on an emulator (#160).
- iPad: a mostly sideways diagonal swipe in the guide, up to about 1.5
  across for every 1 down, now pans the timeline instead of scrolling the
  channels. Taps that wobble sideways by less than 10 points still play.
- With autoplay on, closing the menu that a long press or right-click
  opened on another channel in the guide no longer tunes that channel.
  Autoplay waits until you move the focus to another channel; choosing the
  channel, or a menu action that plays, still plays.
- Windows and iPad: right-clicking a channel's name in the guide (on iPad, a
  mouse's or trackpad's secondary click) now opens the channel's menu, as it
  does on Linux and macOS. Before, only programs and the groups columns
  opened a menu there. The menu offers nothing new on these platforms:
  Watch in new window stays Linux and macOS only.
- iOS simulator: the package now carries the Keychain entitlements the
  simulator reads, so it stores its database key and adding a playlist
  works without a linker workaround (#136).
- TV remote: a press of OK (or another key with a hold action) no longer
  acts on a different screen when the screen changes while the key is held,
  for example when a tap plays a channel. Holding a key also keeps the info
  card and the play bar on screen until the press is decided, so releasing it
  presses the card it was held on instead of reopening the card.
- TV remote: a key held through a PIN prompt no longer acts after the prompt
  closes, the OK that submits a PIN no longer opens the play bar when held,
  Back on a PIN prompt closes only the prompt (and a Back held from before
  the prompt does not close it), holding Menu or `M` no longer opens and
  closes the menu or the play bar repeatedly, and a hold on the play bar
  always returns focus to Play/pause.
- TV remote: a key held while touch opens and closes a PIN prompt no longer
  chooses or steps back on release; a Back pressed in a prompt that touch
  then closes no longer backs out of the screen beneath, and its repeats no
  longer stop playback; tapping another key while Back is held no longer
  lets Back's release dismiss the prompt; a channel change while OK is held
  on the info card no longer hides the card before the press is decided;
  and OK held on the play bar no longer opens the info card after Menu hides
  the bar. On a desktop keyboard, holding the Enter that closed a PIN prompt
  no longer acts on the screen beneath; a key the prompt took repeats again
  once pressed afresh (#145).
- Movies and Shows, TV remote: in a wider window an empty screen without an
  action (an import running) no longer leaves the remote on nothing. After
  **Refresh now** it moves to the categories; Right from them reaches Search
  and Sort, and Right reaches the action again once it shows.

## [0.1.5] - 2026-11-17

### Distribution

- Android distribution-signed APK/AAB for tablets and TVs; Linux packages,
  an ad hoc signed macOS preview and an unsigned Windows preview.
- Catalog schema 20 adds recording completion recovery. Downgrading an existing
  catalog is unsupported; retain a compatible backup before upgrading.

### Added

- Select live channels by number and clear viewing or search history from settings.
- Continue watching and Recently added in the navigation rail: movies and
  series from every enabled playlist in one list, read a bounded page at a
  time in a stable order, with the playlist named on each row. Continue
  watching shows one row per series and drops a series once its final episode
  is finished; Recently added uses the provider's added or last-modified date,
  never the release year. The guide remains the start screen. Both appear
  when any enabled playlist has movies or series, and reopening one returns
  to the same title by identity, however deep, on the page that holds it,
  with Load previous and Load more around it.
- A Retry control for failed on-demand lists, details and playback that
  repeats exactly the failed page, details or episode playback (keeping the
  episode and a restart), with fresh details, link and parental check; it
  never plays from a playlist deleted and re-added or edited since.
- Open the shared playback bar on Android TV with long OK or Menu and navigate
  its enabled controls with the D-pad. Up from the guide's first channel focuses
  the mini-player; OK returns the current stream to full screen.

### Changed

- Explain unavailable PiP/multiview actions and use current player and recording
  wake reports for feature availability, including awake-only recording limits.
- Complete the known interface-text catalogue in eleven languages, including
  settings help, guide/search/multiview hints and track names. New translations
  remain drafts pending fluent-speaker review.

### Fixed

- Recover completed recordings after interrupted publication, drain queued media
  writes before finalization, and avoid counting active recording bytes twice
  when checking storage reservations.
- Keep picture overrides attached to channel identity and recheck playback access
  on foreground return without treating resume as a transport failure.
- Keep auxiliary player controls independent when Movies or Shows is open in the
  main window, and skip abandoned queued database reads while preserving writes.
- Bound downloaded artwork dimensions before decoding, and restrict private
  Xtream playback exceptions to the selected account's origin.
- Keep guide pages, search selections and pending playback attached to their
  original content when playlists refresh, reorder or are replaced; failed
  guide reads remain retryable.
- Recheck parental access when recording requests are accepted and media or
  guide inspection results are returned, including after a concurrent relock.
- Bound cancelled guide inspection work and idle recording transfers, preserve
  signed provider links, and reject invalid guide identifiers and time values.
- Prevent stale picker and guide-repair completions from replacing newer work,
  and make Stop and sleep timers cancel pending playback and resume actions.
- Cancelled imports and stale work from a replaced source cannot publish a
  staged catalogue over committed data. Refused private backup storage is
  removed immediately without changing an existing archive.
- Disposing the final UI owner drains its native store connections and accepted
  small-file writes, including during unwinding, to avoid racing SQLCipher's
  process-exit cleanup.
- Keep enlarged PIN dialogs and recording actions reachable, show D-pad focus
  after touch entry, announce on-demand selection and recovery fields, and
  preserve a pending recovery code across a recording-window hide while requiring
  the PIN again before showing it.

## [0.1.4] - 2026-11-16

### Distribution

- Android tablet/TV packages include ARM64 and ARMv7 native libraries.
- Linux packages and the unsigned Windows preview were published under v0.1.4;
  the ad hoc signed macOS preview was published separately as macos-v0.1.4.
- Historical provenance exception: publication occurred outside successful
  completion of the automated publish job. The November 17 audit found release
  membership attestations for the v0.1.4 assets, not build-workflow provenance.
  These public assets remain immutable; a later release must use the complete
  verified publication workflow.

## [0.1.3] - 2026-11-15

### Added

- Provider movie and series libraries with search, category/source filters,
  sorting, seasons, episodes, Continue watching and cross-season playback.
- Parental PIN setup, change and recovery, protected channels/groups/on-demand
  content, configurable unlock scopes and native playback/mutation checks.
- Independent recording host with Android foreground execution and alarm/boot
  recovery, opt-in desktop login startup, daily/weekly/series schedules and
  interrupted-capture recovery. Host sleep and Android service limits apply.
- Native recording seek/duration, pause, durable resume, playback from the
  beginning and completion controls, sharing the persistent player surface.

- Linux and macOS prototype: open a live guide channel in an independent player window
  with the original player controls, while main playback continues.
- Independent player windows can switch to compact picture-in-picture and back
  without opening another stream, with their own pause, return and close controls.

### Changed

- README opens with Patina's banner and a new introduction.
- Patina's branded splash appears at launch while the app initializes.

### Removed

- Archived audit reports, implementation plans and foundation walkthroughs;
  the runtime API contract now stands alone.

### Fixed

- Touch player controls reserve room for every button, keeping optional
  picture-in-picture and recording controls clear of rewind and fast-forward.
- Auxiliary player windows keep channel browsing and programme clocks independent,
  target manual retries correctly, release refused sessions, and let the main
  player's audio controls reclaim sound.
- Popup players keep keyboard controls and overlays local, refresh channel lists
  by identity, and preserve pause after a refused channel switch. Hyprland PiP
  placement handles rotated displays and stream shapes without moving an
  already arranged window.
- Resuming the last channel at startup shows the compact channel banner,
  with the normal automatic timeout.

## [0.1.2] - 2026-11-14

### Added

- App-open DVR on TV, tablet and desktop: record-now and one-off schedules,
  timing/padding controls, recording badges, local playback, stop/cancel and
  confirmed deletion. Durable jobs reconcile interrupted/missed recordings;
  MPEG-TS/HLS capture shares provider connection accounting with viewing.
- Headless application runtime extracted into dedicated `iptv-runtime` crate behind explicit platform ports, owning background workers, scheduling, lanes, favourites, search, and backup orchestration.
- Portable channel organisation and guide state machine extracted into dedicated `iptv-library` crate.
- Native libmpv desktop and iPad player extracted into dedicated `iptv-player-mpv` crate with typed playback contracts.
- Android host hardening and CI smoke testing: emulator test harness for tablet (`tab36`) and TV (`tv36`) profiles testing boot, playback, refresh, activity recreation, and kill/recovery scenarios; JVM unit tests for playback transport and credential keys; and rejection of un-relayed video playback URLs.
- Accessibility descriptions for icon-only controls in the interface language.
- Releases publish the source of the media libraries bundled in the macOS disk
  image and the Linux AppImage (`Patina-<version>-<platform>-native-sources.tar`
  with a manifest), and the packages say where to find it.
- Releases carry build provenance attestations for every file and for
  `SHA256SUMS`, and CycloneDX SBOMs for Rust dependencies, bundled media runtimes, and the Android release classpath.
- Release workflow includes end-to-end dry-run rehearsal mode on disposable tags and draft retry body updates.
- Release rehearsals sign in a separate `release-rehearsal` environment without the release credentials: Android with a
  throwaway key made for the run, macOS and Windows as unsigned previews.
- Coverage floors enforced per library crate in CI, split fuzz targets with persistent corpus storage, and scaled scenario wait timeouts for slow CI runners.
- `docs/architecture.md`, `CONTRIBUTING.md`, `SECURITY.md`, issue/PR templates, CODEOWNERS, and audit documentation.
- Counts, dates and times follow the interface language: plural forms by
  each language's rules (`1 канал`, `2 канала`, `5 каналов`), weekday and
  month names in the language, and a 12-hour or 24-hour clock
  (**Settings → General → Clock**; by default the language's own convention).
- Adding and refreshing playlists and guide sources with their failures,
  backup and restore, organising channels and groups, custom groups, choosing
  a channel's guide data and the remote-key editor are translated in all
  eleven languages. Translation of the rest is still partial; see
  `docs/localization.md`.

- Unsigned macOS and Windows packages are announced as previews in the release
  notes. The Windows installer is signed through Azure Trusted Signing and the
  macOS app notarized when their credentials are configured.

### Changed

- Storage threading: UI reads use a dedicated read-only SQLite connection to bypass writer queues; custom group reordering runs in a single atomic transaction; and large guide schedules are built off the UI thread.
- Shared network runtime: single shared client across playback and imports, with cancellation of abandoned stream link resolutions and background small file writes.
- Transport and privacy hardening: only allowlisted headers are forwarded across foreign redirect origins; secrets and tokens are zeroed on drop; and private Stalker portals only access streams from their host.
- The Linux AppImage and the macOS disk image bundle Patina's own libmpv,
  built from pinned sources with an LGPL-only FFmpeg (`tools/mpv-runtime-unix`),
  instead of the build machine's Ubuntu or Homebrew libmpv and FFmpeg. Each
  runtime's dependency release retains its exact sources. The macOS runtime
  is built for macOS 14.0, the app's declared minimum, where Homebrew's
  bottles targeted the macOS of the build runner.
- The NSH fork commit is recorded in `nsh.rev`. Clone that exact commit;
  `tools/check.sh` refuses another one unless `IPTV_ALLOW_NSH_DRIFT=1` is set.
- The minimum supported Rust version is the pinned toolchain, 1.99.1.
- Automatic clock format follows CLDR 49 regional conventions (including
  Spanish in Mexico and numeric Latin America locales), with Unicode
  hour-cycle extensions and **Settings → General → Clock** overrides.
- The remote-key editor names the screen a binding applies in (`Guide`,
  `Player controls`) where it showed an internal name (`guide`, `controls`).
- Package scripts work without `rustup`, using the Cargo on `PATH`.
- Strict Gradle dependency verification enabled for the Android host.
- All tracked lines under `crates/` wrapped to under 200 bytes and the check exemption list eliminated.

### Fixed

- Refuse ambiguous mixed-case HLS URI attributes when quoting their rewritten
  values would create another URI marker for a player.
- Backup manifest parser rejects Windows reserved device names and trailing dots/spaces to prevent directory traversal.
- Guide imports track per-source budgets and retry transient network failures with exponential backoff.
- HLS rewriter correctly parses line endings with bare carriage returns.
- Overlay state tracking unified across back navigation to prevent stuck screens.
- Picked playlist and guide files are opened asynchronously without blocking UI interactions.
- A release that is already public can no longer have its files replaced by
  rerunning the release workflow.
- Pull requests that change only Rust sources are compiled for Android.
- The Windows check runs the tests of every library crate.
- Scenario test race conditions addressed with settled back-press transitions and explicit fixture storage synchronization.

## [0.1.1] - 2026-11-13

### Added

- Interface language selection: 11 language options, detection of the system
  language, and a picker that switches the interface without a restart.
- Windows x64 support (experimental), with a per-user installer that bundles
  libmpv built from pinned sources.
- Group browsing and scoped search in the multiview channel picker, which
  keeps its scroll position by the selected channel.
- On-screen Back controls on desktops and tablets.

### Fixed

- A failure to write local storage during an import is reported as a storage
  error.

## [0.1.0] - 2026-11-12

First public release, for Android TV and tablets, Linux and macOS.

### Added

- Sources: M3U playlists by address or file, Xtream Codes accounts and Stalker
  portals; several playlists browsable together.
- Guide: XMLTV guides, plain or gzip, with automatic channel matching, a
  per-channel guide choice and catch-up playback where the provider offers it.
- Watching: the guide over live video, a channel list beside the video,
  multiview, picture-in-picture on the desktops, and track and picture-size
  choice. Live streams that the provider cuts reconnect.
- Library: favourites, custom groups, reordering, hiding, history, and channel
  and programme search.
- Privacy: the local catalog, including credentials, is encrypted with
  SQLCipher; whole-app backup and restore to a `.patinabackup` file.
- Packages: a signed Android APK, Linux `.deb`, `.rpm`, pacman package and
  AppImage, and an ad hoc signed macOS disk image.

[0.2.5-beta.4]: https://github.com/teng-lin/patina-iptv/compare/v0.2.5-beta.3...v0.2.5-beta.4
[0.2.5-beta.3]: https://github.com/teng-lin/patina-iptv/compare/v0.2.5-beta.2...v0.2.5-beta.3
[0.2.5-beta.2]: https://github.com/teng-lin/patina-iptv/compare/v0.2.5-beta.1...v0.2.5-beta.2
[0.2.5-beta.1]: https://github.com/teng-lin/patina-iptv/compare/v0.2.4...v0.2.5-beta.1
[0.2.4]: https://github.com/teng-lin/patina-iptv/compare/v0.2.3...v0.2.4
[0.2.4-beta.4]: https://github.com/teng-lin/patina-iptv/compare/v0.2.4-beta.3...v0.2.4-beta.4
[0.2.4-beta.3]: https://github.com/teng-lin/patina-iptv/compare/v0.2.4-beta.2...v0.2.4-beta.3
[0.2.4-beta.2]: https://github.com/teng-lin/patina-iptv/compare/v0.2.4-beta.1...v0.2.4-beta.2
[0.2.4-beta.1]: https://github.com/teng-lin/patina-iptv/compare/v0.2.3...v0.2.4-beta.1
[0.2.3]: https://github.com/teng-lin/patina-iptv/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/teng-lin/patina-iptv/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/teng-lin/patina-iptv/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/teng-lin/patina-iptv/compare/v0.1.16...v0.2.0
[0.1.16]: https://github.com/teng-lin/patina-iptv/compare/v0.1.15...v0.1.16
[0.1.15]: https://github.com/teng-lin/patina-iptv/compare/v0.1.14...v0.1.15
[0.1.14]: https://github.com/teng-lin/patina-iptv/compare/v0.1.13...v0.1.14
[0.1.13]: https://github.com/teng-lin/patina-iptv/compare/v0.1.12...v0.1.13
[0.1.12]: https://github.com/teng-lin/patina-iptv/compare/v0.1.11...v0.1.12
[0.1.11]: https://github.com/teng-lin/patina-iptv/compare/v0.1.10...v0.1.11
[0.1.10]: https://github.com/teng-lin/patina-iptv/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/teng-lin/patina-iptv/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/teng-lin/patina-iptv/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/teng-lin/patina-iptv/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/teng-lin/patina-iptv/compare/v0.1.5...v0.1.6
[0.1.3]: https://github.com/teng-lin/patina-iptv/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/teng-lin/patina-iptv/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/teng-lin/patina-iptv/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/teng-lin/patina-iptv/releases/tag/v0.1.0
