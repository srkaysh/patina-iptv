# What two app roots share

Paths are relative to the indicated crate's `src/` directory. The inventory
includes function-local statics, test-only statics and native bridge declarations.
Each desktop engine starts its own `nsh-engine` thread. Two fully mounted app
roots can use one synthetic data directory on desktop. Android activity
recreation exercises consecutive roots in the same process. Android overlap
remains unverified.

[The two-root tests](two_roots.rs) exercise the shared profile and encrypted
catalog, distinct runtime owners, the native stop callback, diagnostic sink
and startup marks, player observations, and the recorder's simulated
inhibitor. Three assertions cover the Step F fixes. Android uses its
redacted process log and platform logcat. Continuous file mirroring is
a desktop diagnostic sink. Other checks in the tables identify existing
coverage or where to exercise the state in a focused test.

## App process statics

| Path and static | Writer | What a second root should do | Check |
| --- | --- | --- | --- |
| `cast_handoff_trace.rs` `CAST_OBSERVATIONS` | Main-window cast effect updates the busy mirror under test-support. Isolated cast scenarios can enable the write trace | The busy mirror uses the last update in the process. Each trace is enabled and read by its isolated test process | Desktop held cast and receiver handoff fixtures |
| `guide/header.rs` `ON` | Debug overlay's first environment read | Use the same launch flag | Desktop debug guide |
| `host.rs` `TUI_MODE` | Launcher via `set_tui_mode` | Use the host's process mode | Desktop runner and diagnostics |
| `host/diagnostics.rs` `LOGGER` | Logger installation, records, storage activation and shutdown | Share the portable buffer and keep the file sink alive for the surviving root | Desktop diagnostic file before and after closing one root |
| `host/native.rs` `TEST_CAST` | `install_test_cast_port` | Reuse the synthetic network port installed by the scenario | Desktop casting fixture |
| `host/native.rs` `TEST_NATIVE_CAST` | `install_test_native_cast_port` | Reuse the synthetic native port installed by the scenario | Desktop casting fixture |
| `host/native.rs` `TEST_NO_NETWORK_CAST` | `remove_test_network_cast_port` | Respect the same disabled network sender | Desktop casting fixture |
| `host/native/android_transport.rs` `RELAYS` | JNI relay open and close | Share the registry and close only the matching capability | Android transport |
| `host/native/apple_airplay.m` `PlayerObservation` | Static initializer | Reuse the immutable KVO context token | Apple native bridge |
| `host/native/apple_airplay.m` `PatinaPlayers` | Player owner registration | Register by owner ID and preserve other players | Apple AirPlay bridge |
| `host/native/apple_airplay.m` `PatinaRouteButtons` | Route-button creation | Join the weak registry and bind by owner ID | Apple AirPlay bridge |
| `host/native/apple_airplay/transport.rs` `NEXT_ID` | Bridge construction | Allocate a distinct bridge ID | Apple AirPlay bridge |
| `host/native/apple_airplay/transport.rs` `VIEWS` | Bridge registration and drop | Resolve and remove only matching IDs | Apple AirPlay bridge |
| `host/native/casting/android.rs` `HOST` | JNI Cast initialization | Reuse the VM and bridge class | Android Cast |
| `host/native/casting/android.rs` `LEASES` | Cast attach and detach | Route each callback through its own lease | Android Cast instrumentation |
| `host/native/casting/android.rs` `NEXT_LEASE` | Cast attach | Allocate a distinct lease ID | Android Cast instrumentation |
| `host/native/credential_key.rs` `TEST_KEY` | `install_test_key` | Read the same synthetic key | Desktop shared encrypted profile |
| `host/native/credential_key/android.rs` `KEY` | First Android Keystore-backed database key request | Reuse the app's key | Android profile reopen |
| `host/native/diagnostics.rs` `ACTIVATED` | Root storage guards and the restore worker | Reuse activation for the same directory and retain it while a root still needs the sink | Desktop survivor log assertion |
| `host/native/diagnostics.rs` `ANDROID_INIT` | Loader reads the immutable initializer | Keep a single process startup hook | Android cold launch |
| `host/native/diagnostics.rs` `ENV_LOGGER` | First platform sink lookup | Reuse the process logging filter | Desktop logging |
| `host/native/diagnostics.rs` `ORIGIN` | Early init or first elapsed-time read | Reuse the process timing origin | Desktop startup diagnostics |
| `host/native/diagnostics.rs` `PANIC_DIR` | Storage setup | Resolve to the same private directory on a same-profile mount | Desktop diagnostics panic fixture |
| `host/native/diagnostics.rs` `PANIC_HOOK` | Diagnostic installation | Keep one hook for the process | Desktop diagnostics panic fixture |
| `host/native/diagnostics.rs` `TEMP_SEQ` | Atomic writes and share staging | Allocate fresh temporary names | Desktop concurrent diagnostic exports |
| `host/native/external_player.rs` `HOST` | JNI external-player initialization | Reuse the VM and bridge class | Android external playback |
| `host/native/external_player.rs` `PLAYBACK` | Android external session launch and matching cleanup | A recreated root must leave the active service's capability usable. Overlapping sessions need correct ownership | Android external playback across recreation |
| `host/native/external_player.rs` `TEST_HANDLER` | `set_external_player_handler` | Read the scenario's simulated availability | Desktop external-player fixture |
| `host/native/ios_device.rs` `GCKeyboardDidConnectNotification` | GameController framework symbol | Observe the same immutable notification name | iOS keyboard notification |
| `host/native/ios_device.rs` `GCKeyboardDidDisconnectNotification` | GameController framework symbol | Observe the same immutable notification name | iOS keyboard notification |
| `host/native/keep_awake.rs` `FAILED` | Recorder schedule publication through `set` | Reflect the shared recorder's current inhibitor failure | Desktop simulated inhibitor failure |
| `host/native/keep_awake.rs` `HELD` | Recorder schedule publication through `set` | Keep the shared recorder's inhibitor through UI teardown and release it when capture stops | Desktop inhibitor and capture survive root teardown, then release |
| `host/native/platform_data.rs` `ANDROID_FILES` | JNI private-directory initialization | Reuse the same directory and reject a different one | Android same-process recreation |
| `host/native/platform_data.rs` `HOST_STOP` | App root calls `register_host_stop` | Flush live registrations within one deadline for queued writes. Closing a root removes only its own registration | Desktop callback with a gated write |
| `host/native/platform_data.rs` `TEST_DIRECTORY` | Test profile installer and native resolver | Use the same installed profile and reject replacement | Desktop shared encrypted profile |
| `host/native/recording_host/android.rs` `HOST` | JNI recorder initialization | Reuse the VM and bridge class | Android Record now and service |
| `host/native/simulator_entitlements.rs` `ENTITLEMENTS` | Static linker payload | Reuse the same entitlement section | iOS simulator bundle inspection |
| `host/playlist_files/android.rs` `HOST` | JNI playlist document initialization | Reuse the VM and bridge class | Android document picker |
| `host/updates/android.rs` `HOST` | JNI update initialization | Reuse the VM and bridge class | Android update installer |
| `host/web.rs` `FILES` | Host file installation | Reuse the document bridge for this browser host | Browser host |
| `kit/content_image.rs` `CACHE` | Image fetch completion and eviction | Reuse hits by URL and keep eviction bounded | Desktop artwork fixture |
| `kit/content_image.rs` `CLIENT` | First content image fetch | Reuse the same client and network policy | Desktop artwork fixture |
| `kit/content_image.rs` `PERMITS` | Image fetch tasks acquire and release permits | Share the fetch budget and return permits on cancellation | Desktop artwork fixture |
| `kit/fonts.rs` `FONTS_IN` | Font registration completion or browser-managed fonts | Cache fitted names only once the current text engine has fonts. One root's completion can currently enable the other root's cache early | Desktop held font registration probe |
| `kit/i18n.rs` `SYSTEM` | First system locale read | Reuse the process locale and resolve explicit language per root | Desktop language scenarios |
| `kit/i18n/pseudo.rs` `ENABLED` | First pseudo-locale environment read | Reuse the process launch option | Desktop pseudo-locale scenarios |
| `kit/i18n/pseudo.rs` `FIXED` | First fixed pseudo translation lookup | Reuse the immutable translations | Desktop pseudo-locale scenarios |
| `kit/input.rs` `REMOTE_PHASES` | Host or test through `use_remote_key_phases` | Use the host's input protocol | Desktop phased-remote harness |
| `kit/startup.rs` `FALLBACK` | First fallback elapsed-time call | Reuse the process startup origin | Desktop startup instrumentation |
| `kit/startup.rs` `MARKED` | Cold-start phase markers | Log each phase once per process | Desktop diagnostic log and startup unit test |
| `playback/video.rs` `OPENS` | Player effect counts distinct sources per mounted surface | Preserve the process count and increment it for a real open | Desktop second-root tune |
| `playback/video.rs` `SOURCED` | Each mounted player binding contributes its source presence | Mounting or closing one player leaves other players' observations intact | Desktop idle second root |
| `shell/back.rs` `LEAVE` | Host registers its leave callback | Reuse the host callback | Tizen platform Back |
| `shell/input.rs` `REPEATS` | Keyboard dispatch test observation | Scope observations to the root that handled the input. The current probe has process-wide last-writer semantics | Desktop two-engine keyboard fixture |
| `stores/backup.rs` `PICKERS_FOR_TEST` | `set_pickers_for_test` | Use the same picker capabilities | Desktop backup and diagnostic export fixtures |
| `wiring/runtime_owner.rs` `ROOT_STARTED` | First root install | Treat as a process guard against out-of-root fallback, keeping its own `RUNTIME` | Desktop two live runtime owners |

## App thread-locals

Each engine uses an independent slot. Secondary windows running on the same
engine may intentionally share that engine's slot.

| Path and static | Writer | What a second root should do | Check |
| --- | --- | --- | --- |
| `guide/clock.rs` `SHOWN` | Open-guide timing mark | Measure from its own open | Desktop guide timing |
| `guide/lists.rs` `HINT_SHOWN` | Channel-list hint effect | Track its own hint display | Desktop guide input |
| `host/backup_documents.rs` `REQUEST` | Android document observer mount | Bind its own request signal | Android backup picker |
| `host/backup_documents.rs` `ANSWER` | Android request and completion | Finish its matching pending request | Android backup picker |
| `host/backup_documents.rs` `PROBE` | Android document observer mount and probe | Probe its own observer | Android backup picker |
| `host/backup_documents.rs` `CREATE_TEXT` | Android document capability report | Use the capabilities reported to its observer | Android backup picker |
| `host/backup_documents.rs` `SHARE` | Android document capability report | Use the capabilities reported to its observer | Android backup picker |
| `host/backup_documents.rs` `OPEN` | Android document capability report | Use the capabilities reported to its observer | Android backup picker |
| `host/native/diagnostics.rs` `IN_PANIC` | Panic hook | Guard against recursion on the same thread | Desktop panic subprocess |
| `host/web.rs` `HOST_STOP` | Browser root registration | Use the newest live registration on its browser thread. Same-thread double mount is unverified | Browser visibility and teardown |
| `kit/fonts.rs` `FITTED` | Name measurement | Cache its own text engine's results | Desktop text-engine fixture |
| `kit/i18n.rs` `WORDING_SETTINGS` | Temporary wording scope and its drop guard | Use its own scope | Desktop locale fixture |
| `kit/toast.rs` `NOTICES` | Toast enqueue and expiry | Retain its own notices | Desktop toast scenarios |
| `kit/toast.rs` `ACTIVE` | Toast activation and expiry | Track its own active notice | Desktop toast scenarios |
| `playback/pip.rs` `PIP_SUPPORTED` | PiP capability report | Use its own host report | Desktop or Android PiP |
| `playback/player_windows.rs` `MAIN` | Main player-window registration | Resolve its own main player | Desktop player-window fixture |
| `playback/player_windows.rs` `FOCUSED` | Player-window focus changes | Route input to its own focused playback UI | Desktop player-window fixture |
| `playback/player_windows.rs` `WINDOWS` | Player-window mount and cleanup | Maintain its own window registry | Desktop player-window fixture |
| `playback/seek.rs` `HOLD` | Seek input and release | Keep its own held-key transition | Desktop phased-remote fixture |
| `playback/seek.rs` `PRESSES` | Seek presses | Count its own presses | Desktop phased-remote fixture |
| `shell/desktop.rs` `HIDDEN_BY_CLOSE` | Main-window close and reopen handlers | Keep its own close state | Desktop window fixture |
| `shell/desktop.rs` `LAST_MOVE` | Pointer motion rate limiting | Rate-limit its own motion | Desktop pointer fixture |
| `shell/desktop.rs` `POINTER` | Main-window pointer events | Track its own position | Desktop pointer fixture |
| `shell/desktop.rs` `QUITTING` | Shutdown handler | Close only its own ingress and windows | Desktop window fixture |
| `shell/desktop.rs` `TRAVELED` | Pointer travel instrumentation | Observe its own events | Desktop pointer fixture |
| `shell/desktop.rs` `WINDOW` | Main-window registration | Reuse its own window handle | Desktop window fixture |
| `wiring/capture_limits.rs` `REPORTED` | Capture-limits binding | Bind its own signal, reading the shared recorder's state | Desktop capture limits |
| `wiring/data/pages.rs` `AWAY` | Page movement and eviction | Track its own surfaces | Desktop guide paging |
| `wiring/device.rs` `ACCESSIBILITY` | Device observer binding | Use its own report signal | Desktop device signals |
| `wiring/device.rs` `REPORTED` | Device observer binding | Use its own report and display state | Desktop device signals |
| `wiring/runtime_owner.rs` `RUNTIME` | Root install and temporary runtime scope | Bind and use a distinct runtime | Desktop two live runtime owners |
| `wiring/settings.rs` `REVISION` | Settings observer bind and revision changes | Use its own revision signal | Desktop settings scenarios |
| `wiring/tasks.rs` `APP_OWNER` | Runtime wiring binds or clears the task owner | Keep its own task owner when the first shuts down | Desktop surviving tune and file write |

## Runtime process statics

| Path and static | Writer | What a second root should do | Check |
| --- | --- | --- | --- |
| `backup.rs` `SEQUENCE` | Backup staging, export and Android document requests | Allocate distinct names and request IDs | Desktop backup and Android document picker |
| `backup.rs` `STARTED` | Restore activation and resumed settings | Reuse the startup outcome for the same directory | Desktop shared profile and restore scenarios |
| `backup/instance.rs` `HELD` | Storage lock acquisition | Reuse the held lock on its directory and keep it until process exit | Desktop shared profile and subprocess lock test |
| `boundary_delay.rs` `GLOBAL` | First boundary lookup initializes the delay controller | Reuse process test configuration and scenario observations | Desktop boundary-delay harness |
| `native.rs` `NEXT` | Native task-lane construction | Give workers unique names | Native execution unit tests |
| `opening/revocation.rs` `MARKS` | Revocation unit-test hooks | No app access | Revocation unit test |
| `private_files.rs` `TREES` | First private-file lock lookup per path | Serialize private-file changes for the same path | Runtime private-file unit tests |
| `recordings/host.rs` `ACTIVATION` | Restore, recorder start and stop acquire the mutex | Serialize host activation and restore | Runtime recorder lifecycle |
| `recordings/host.rs` `HOSTS` | Recorder acquire and host start | Share the directory's recorder and capacity. Teardown should clear only that root's viewing state | Desktop shared-profile playback and recorder lifecycle |
| `recordings/tests.rs` `CALLS` | Fake recorder callback | No app access | Recorder unit test |
| `recordings/tests.rs` `CAPACITY_FAILURE_NOTICES` | Fake capacity failure callback | No app access | Recorder unit test |
| `recordings/tests.rs` `EXPIRED_CAPTURE_NOTICES` | Fake expired capture callback | No app access | Recorder unit test |
| `recordings/tests.rs` `GATE` | Publication unit-test setup and callback | No app access | Recorder unit test |
| `recordings/tests.rs` `OPEN_FAILURE_NOTICES` | Fake open failure callback | No app access | Recorder unit test |
| `recordings/tests.rs` `PUBLICATION_GATE` | Publication-race unit test and callback | No app access | Recorder unit test |
| `recordings/tests.rs` `PUBLISHED` | Fake schedule callback | No app access | Recorder unit test |
| `recordings/tests.rs` `STANDBY_NOTICES` | Fake standby callback | No app access | Recorder unit test |
| `storage.rs` `REPLACEMENT` | Replacement lock lookup per path | Share the lock for its directory | Runtime restore and replacement tests |
| `store_service/mod.rs` `BY_ROOT` | Owner registration and restore coordination | Share directory replacement state and the live Sports preference within a profile. Drain only the owner’s lanes at ordinary shutdown | Desktop surviving write, two-root Sports and runtime service tests |
| `time.rs` `CLOCK` | Browser host clock installation | Use the installed wall and monotonic clocks | Browser runtime |
| `time.rs` `ORIGIN` | Stub monotonic clock in non-native unit tests | No app access | Non-native runtime unit tests |

## Runtime thread-locals

| Path and static | Writer | What a second root should do | Check |
| --- | --- | --- | --- |
| `native/execution.rs` `STARTING_TOKIO_WORKER` | Native worker creation and its scoped reset | Use the recursion guard on its calling thread | Native execution worker tests |
