//! What the playlist forms hide while a detail is typed, in the add
//! wizard and in edit, and the Emby password's "optional" wording.
//!
//! Synthetic data only; nothing is submitted.

use std::time::Duration;

use crate::recorded::Recorded;
use crate::{AppHeadlessExt, Headless};
use iptv_providers::model::{MacAddress, Source, SourceConfig, StalkerCredentials};
use iptv_store_sqlite::SourcePolicy;
use nsh_core::{Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;

const WAIT: Duration = Duration::from_secs(5);
const OPTIONAL: &str = "Leave empty if the account has no password";
const KEPT: &str = "Type the new value; left empty, the current one stays";

#[track_caller]
fn step(result: Result<(), String>) {
    result.unwrap_or_else(|error| panic!("{error}"));
}

fn start() -> Headless {
    Headless::start_controlled(EngineConfig {
        viewport: Size::new(px(1920.0), px(1080.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    })
    .unwrap()
}

/// The entry sheets' inputs as mounted: placeholder and whether it masks.
type Sheets = Recorded<Vec<(String, bool)>>;

fn watch(app: &mut Headless) -> Sheets {
    let sheets = Sheets::default();
    let observed = sheets.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::Input { config, .. } = item {
                let input = (config.placeholder.to_string(), config.secure);
                observed.record(|all| all.push(input));
            }
        }
    });
    sheets
}

/// Opens the entry sheet by pressing `row`, says what its input was
/// mounted with, and cancels it.
#[track_caller]
fn sheet(app: &mut Headless, sheets: &Sheets, row: &str) -> (String, bool) {
    sheets.record(Vec::clear);
    step(app.press(row));
    let all = sheets.wait(app, "the entry sheet's input", WAIT, |all| !all.is_empty());
    step(app.press("text:Cancel"));
    step(app.wait_for_gone("text:Cancel", WAIT));
    all[0].clone()
}

#[test]
fn the_add_wizard_masks_secrets_while_they_are_typed() {
    let Some(_home) = isolated!() else { return };
    let mut app = start();
    let sheets = watch(&mut app);
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    step(app.wait_for("id:wizard-form"));
    let choose = |app: &mut Headless, kind: &str| {
        step(app.press("id:wizard-source-type"));
        step(app.wait_for("id:wizard-source-picker"));
        step(app.press(&format!("text:{kind}")));
        step(app.wait_for("id:wizard-form"));
    };
    let field = |label: &str| format!("role:button[/^{label}$/]");

    choose(&mut app, "Xtream Codes login");
    let (_, masked) = sheet(&mut app, &sheets, &field("Username"));
    assert!(!masked, "the username is shown while typed");
    let (_, masked) = sheet(&mut app, &sheets, &field("Password"));
    assert!(masked, "Xtream password");

    choose(&mut app, "Stalker portal");
    let (_, masked) = sheet(&mut app, &sheets, &field("MAC address"));
    assert!(masked, "MAC address");

    choose(&mut app, "Emby server");
    let (placeholder, masked) = sheet(&mut app, &sheets, &field("Password"));
    assert_eq!(placeholder, OPTIONAL);
    assert!(masked, "Emby password");
}

#[test]
fn editing_a_portal_masks_its_mac_address_while_typed() {
    let Some(home) = isolated!() else { return };
    let data = home.data_dir();
    std::fs::create_dir_all(&data).unwrap();
    let mut store = crate::isolated::open_database(data.join("iptv.sqlite")).unwrap();
    let source = store
        .add_source(&Source {
            name: "Portal".into(),
            config: SourceConfig::Stalker(StalkerCredentials {
                portal_url: "http://portal.example.test/c/".into(),
                mac: MacAddress::parse("00:1A:79:00:00:42").unwrap(),
                serial: None,
                device_id: None,
                device_id2: None,
                signature: None,
                signature2: None,
                login: None,
                password: None,
            }),
        })
        .unwrap();
    store
        .set_source_policy(
            source,
            SourcePolicy {
                refresh_on_start: false,
                ..Default::default()
            },
        )
        .unwrap();
    store.set_active_source(source).unwrap();
    drop(store);

    let mut app = start();
    let sheets = watch(&mut app);
    step(app.open_playlist_actions("Portal"));
    step(app.press("text:Portal and MAC address"));
    step(app.wait_for("text:MAC address"));
    let (placeholder, masked) = sheet(&mut app, &sheets, "text:MAC address");
    assert_eq!(placeholder, KEPT);
    assert!(masked, "MAC address");
}
