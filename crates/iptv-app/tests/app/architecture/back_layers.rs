//! Guards for two closing-list rows (wave 1, decision 24). L-139 is
//! characterized as it is today; L-141 is a guard (owner decision 25).
//!
//! L-139: Back is read in two places that each ask "is a panel or menu over
//! the guide?": the prediction that decides whether the platform's Back
//! handler is registered (`bind_back`), and the step itself (`go_back`). They
//! differ by three terms. The safety property that matters (the prediction
//! says "leaves" only where `go_back` has nothing to do) is
//! `back_prediction.rs`.
//!
//! L-141: the order the layers are mounted in (`ui_layers`, bottom first)
//! against `Overlay::ALL` (topmost first), which the input routing follows;
//! they agree, and the guard fails if they stop (it follows every overlay but
//! the update notice, which shares the update screen's layer).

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

/// Layers `ui_layers` mounts without naming their overlay: the mount call,
/// and the overlay it is.
const MOUNTED_BY_CALL: [(&str, &str); 5] = [
    ("parental_view::layer(", "Parental"),
    (
        "startup_recovery_view::store_failure_layer(",
        "StoreStartupFailure",
    ),
    ("quit_confirm_view::layer(", "QuitConfirm"),
    ("rate_match::layer(", "KeepPictureMode"),
    ("channels_view::layer(", "ChannelList"),
];

/// Overlays that are not a layer of their own in `ui_layers`: the update
/// notice is drawn by the same layer as the update screen (`AppUpdate`).
const NOT_A_LAYER_OF_UI_LAYERS: [&str; 1] = ["AppUpdateNotice"];

/// `source` with `//` comments and `/* */` comments removed, so a comment
/// naming an overlay is not read as a mount.
fn without_comments(source: &str) -> String {
    let mut out = String::new();
    let mut rest = source;
    while let Some(at) = rest.find(['/']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
        } else if rest.starts_with("/*") {
            rest = &rest[rest.find("*/").map_or(rest.len(), |end| end + 2)..];
        } else {
            out.push('/');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

/// The overlays `ui_layers` mounts, in the order they are first mounted
/// (bottom first): by the `Overlay::X` it names, or by its mount call
/// (`MOUNTED_BY_CALL`).
fn mounted_bottom_first(source: &str) -> Vec<String> {
    let from = source.find("fn ui_layers(").unwrap();
    let body = &source[from..];
    let body = without_comments(&body[..body.find("\n}\n").unwrap()]);
    let mut found: Vec<(usize, String)> = Vec::new();
    for (at, _) in body.match_indices("Overlay::") {
        let name: String = body[at + "Overlay::".len()..]
            .chars()
            .take_while(|c| c.is_alphanumeric())
            .collect();
        if name != "ALL" {
            found.push((at, name));
        }
    }
    for (call, name) in MOUNTED_BY_CALL {
        let at = body
            .find(call)
            .unwrap_or_else(|| panic!("ui_layers no longer mounts {name} by {call}"));
        found.push((at, name.to_string()));
    }
    found.sort();
    let mut seen: Vec<String> = Vec::new();
    for (_, name) in found {
        if !seen.contains(&name) {
            seen.push(name);
        }
    }
    seen
}

/// L-141, closed by owner decision 25: `Overlay::ALL` (topmost first) is the
/// order `ui_layers` mounts the layers in (bottom first), so the layer that
/// takes keys and Back is the one on top of the screen. Fails naming the first
/// pair that disagrees. Every overlay in `ALL` is compared except the ones in
/// `NOT_A_LAYER_OF_UI_LAYERS`, so a layer that stops being found (renamed,
/// moved behind a helper) fails here instead of dropping out of the check.
#[test]
fn the_layers_are_mounted_in_the_order_overlay_all_declares_l141() {
    let layers = mounted_bottom_first(&read("src/shell/app.rs"));
    let all = overlay_all(&read("src/kit/overlay.rs"));
    let mut expected: Vec<&String> = all
        .iter()
        .filter(|name| !NOT_A_LAYER_OF_UI_LAYERS.contains(&name.as_str()))
        .collect();
    let mut compared: Vec<&String> = layers.iter().collect();
    expected.sort();
    compared.sort();
    assert_eq!(
        compared, expected,
        "the overlays compared are every overlay but NOT_A_LAYER_OF_UI_LAYERS"
    );
    let rank = |name: &str| {
        all.iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("{name} is mounted in ui_layers but is not in Overlay::ALL"))
    };
    let mut disagreements = Vec::new();
    for (i, below) in layers.iter().enumerate() {
        for above in &layers[i + 1..] {
            if rank(above) > rank(below) {
                disagreements.push(format!(
                    "{above} is mounted over {below} in ui_layers, but Overlay::ALL lists \
                     {above} below {below}"
                ));
            }
        }
    }
    assert!(
        disagreements.is_empty(),
        "ui_layers' mount order and Overlay::ALL disagree: {disagreements:#?}"
    );
}
