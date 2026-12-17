//! Characterization of two closing-list rows (wave 1, decision 24), pinned as
//! they are today; neither is changed here.
//!
//! L-139: Back is read in two places that each ask "is a panel or menu over
//! the guide?": the prediction that decides whether the platform's Back
//! handler is registered (`bind_back`), and the step itself (`go_back`). They
//! differ by three terms. The safety property that matters (the prediction
//! says "leaves" only where `go_back` has nothing to do) is
//! `back_prediction.rs`.
//!
//! L-141: the order the layers are mounted in (`ui_layers`, bottom first)
//! against `Overlay::ALL` (topmost first), which the input routing follows.
//! They disagree for Vod and Recordings.

use std::path::Path;

fn read(relative: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)).unwrap()
}

/// The `||` terms of each `let menu = ...;` in `shell/back.rs`, whitespace
/// removed, in file order: the prediction's, then the step's.
fn menu_terms(source: &str) -> Vec<Vec<String>> {
    source
        .match_indices("let menu =")
        .map(|(at, _)| {
            let rest = &source[at + "let menu =".len()..];
            let expression = &rest[..rest.find(';').unwrap()];
            expression
                .split("||")
                .map(|term| term.chars().filter(|c| !c.is_whitespace()).collect())
                .collect()
        })
        .collect()
}

#[test]
fn back_reads_the_menu_in_two_places_that_differ_by_three_terms_l139() {
    let source = read("src/shell/back.rs");
    let both = menu_terms(&source);
    assert_eq!(both.len(), 2, "bind_back and go_back each read the menu");
    let (prediction, step) = (&both[0], &both[1]);
    assert!(
        step.iter().all(|term| prediction.contains(term)),
        "go_back's terms are all in the prediction's: {step:?} vs {prediction:?}"
    );
    let only_in_prediction: Vec<&str> = prediction
        .iter()
        .filter(|term| !step.contains(term))
        .map(String::as_str)
        .collect();
    assert_eq!(
        only_in_prediction,
        [
            "crate::root::guide::focus(ui).hint",
            "crate::root::channels_list::is_open(ui)",
            "crate::root::multiview::picker_is_open(ui)",
        ],
        "a guide hint, the channel list or the multiview picker counts only in \
         the prediction (closing-list L-139)"
    );
}

/// The prediction's three extra terms cannot change its answer, and this pins
/// why. `rail_root` needs `top_overlay` to be `None`:
/// - the channel list and the multiview picker are overlays
///   (`Overlay::ChannelList` and `Overlay::ChannelPicker` ask exactly these
///   two functions), so while either is open `top` is `Some` and the
///   prediction is already "stays";
/// - the guide hint is up only while the guide has the focus (`browse::tests::
///   the_hint_is_never_up_while_the_rail_has_the_focus`), and `rail_root`
///   needs the rail.
///
/// If either mapping changes, the terms start to matter and the safety scenarios
/// in `back_prediction.rs` must be extended to the new state.
#[test]
fn the_channel_list_and_the_picker_terms_are_overlays_so_the_prediction_already_stays() {
    let overlays: String = read("src/shell/overlays.rs")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    for arm in [
        "Overlay::ChannelPicker=>crate::root::multiview::picker_is_open(owner),",
        "Overlay::ChannelList=>crate::root::channels_list::is_open(owner),",
    ] {
        assert!(overlays.contains(arm), "{arm} is no longer an overlay arm");
    }
    let back: String = read("src/shell/back.rs")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert!(
        back.contains("letrail_root=top.is_none()&&"),
        "rail_root no longer needs an empty overlay stack"
    );
}

/// `Overlay::ALL`'s variants, topmost first.
fn overlay_all(source: &str) -> Vec<String> {
    let from = source.find("pub(crate) const ALL").unwrap();
    let list = &source[from..];
    let list = &list[list.find('[').unwrap()..];
    let list = &list[..list.find("];").unwrap()];
    list.split("Overlay::")
        .skip(1)
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .collect()
}

/// Overlays named in `ui_layers`, in the order they are first mounted
/// (bottom first).
fn mounted_bottom_first(source: &str) -> Vec<String> {
    let from = source.find("fn ui_layers(").unwrap();
    let body = &source[from..];
    let body = &body[..body.find("\n}\n").unwrap()];
    let mut seen: Vec<String> = Vec::new();
    for (at, _) in body.match_indices("Overlay::") {
        let name: String = body[at + "Overlay::".len()..]
            .chars()
            .take_while(|c| c.is_alphanumeric())
            .collect();
        if name != "ALL" && !seen.contains(&name) {
            seen.push(name);
        }
    }
    seen
}

#[test]
fn the_layers_are_mounted_in_a_different_order_than_overlay_all_for_vod_and_recordings_l141() {
    let layers = mounted_bottom_first(&read("src/shell/app.rs"));
    // Pinned as mounted today (overlays that name themselves in `ui_layers`;
    // the Parental, startup-failure, quit and keep-picture layers are mounted
    // without naming their overlay, and the channel list's is `channels_view`).
    assert_eq!(
        layers,
        [
            "Sports",
            "ChannelPicker",
            "Search",
            "Menu",
            "Description",
            "Chooser",
            "FavoritesEditor",
            "Settings",
            "PlaylistMenu",
            "Vod",
            "Recordings",
            "GuideAssign",
            "Playlists",
            "RemoteEditor",
            "CustomGroups",
            "Organization",
            "GuideSources",
            "GuideInspection",
            "GuideRepair",
            "Wizard",
            "RestoreReview",
            "DeviceSync",
            "AppUpdate",
            "CastPairing",
            "Leave",
        ]
    );
    // Against `Overlay::ALL` (topmost first): every pair where the layer
    // mounted higher is listed lower.
    let all = overlay_all(&read("src/kit/overlay.rs"));
    let rank = |name: &str| {
        all.iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("{name} is not in Overlay::ALL"))
    };
    let mut disagreements = Vec::new();
    for (i, below) in layers.iter().enumerate() {
        for above in &layers[i + 1..] {
            if rank(above) > rank(below) {
                disagreements.push(format!("{above} is mounted over {below}, ALL has it under"));
            }
        }
    }
    assert_eq!(
        disagreements.len(),
        16,
        "Vod and Recordings are mounted below eight guide-management screens that \
         Overlay::ALL puts below them: {disagreements:#?}"
    );
    assert!(
        disagreements
            .iter()
            .all(|line| line.ends_with("over Vod, ALL has it under")
                || line.ends_with("over Recordings, ALL has it under")),
        "{disagreements:#?}"
    );
}
