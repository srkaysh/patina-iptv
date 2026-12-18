//! The tiles' sound (#135, #1199): focus never moves it, Listen to this and
//! Sound on / Sound off do, a tile keeps its sound by identity through
//! presentation changes, and it is handed back when the last one heard goes.
//! The rule is the owner's ([`crate::heard::Heard`]); the rig below gives it
//! what the tiles ask, as the app does.

use super::*;
use crate::playback_windows::SessionId;
use std::cell::RefCell;
use std::ops::{Deref, DerefMut};

/// Tiles and the owner of their sound. Taking the tiles mutably first
/// hands the owner what the last step asked and reads its state back
/// (as the app does around each step); reading the owner does the same.
struct Rig {
    mv: Multiview<u32>,
    owner: RefCell<Heard<Player>>,
    /// Desktop windows beside multiview, by the owner's keys.
    windows: Vec<Player>,
}

impl Rig {
    fn open(channel: u32) -> Rig {
        let mut owner = Heard::new(Player::Main);
        let mv = Multiview::open(channel, DESKTOP);
        owner.session_opened(mv.tiles()[0].id());
        Rig {
            mv,
            owner: RefCell::new(owner),
            windows: Vec::new(),
        }
    }

    fn sync(&mut self) {
        let windows = self.windows.clone();
        let present = move |p| windows.contains(&p);
        self.mv.hand_sound_to(&mut self.owner.borrow_mut(), present);
    }

    /// The channels whose tile has its sound on, in tile order.
    fn heard(&self) -> Vec<u32> {
        let owner = self.owner.borrow();
        self.mv
            .tiles()
            .iter()
            .filter(|t| owner.is_on(Player::Tile(t.id())))
            .map(|t| t.channel)
            .collect()
    }
}

impl Deref for Rig {
    type Target = Multiview<u32>;
    fn deref(&self) -> &Multiview<u32> {
        &self.mv
    }
}

impl DerefMut for Rig {
    fn deref_mut(&mut self) -> &mut Multiview<u32> {
        self.sync();
        &mut self.mv
    }
}

const DESKTOP: Limits = Limits {
    decoders: 4,
    connections: None,
};

fn ok(_: usize) -> bool {
    false
}

fn add(mv: &mut Rig, channel: u32) {
    assert_eq!(mv.add(), Outcome::PickChannel);
    assert_eq!(mv.picked(channel), Outcome::Stay);
}

/// The channels of the tiles with their sound on.
fn sounds(mv: &mut Rig) -> Vec<u32> {
    mv.sync();
    mv.heard()
}

/// The one tile heard (the channel): exactly one has its sound on.
fn heard(mv: &mut Rig) -> u32 {
    let heard = sounds(mv);
    assert_eq!(heard.len(), 1, "one tile heard, got {heard:?}");
    heard[0]
}

/// The surface the one heard tile plays on.
fn heard_surface(mv: &mut Rig) -> usize {
    let channel = heard(mv);
    mv.tiles()
        .iter()
        .find(|t| t.channel == channel)
        .unwrap()
        .surface
}

fn items(mv: &Multiview<u32>) -> Vec<TileAction> {
    match mv.dialog() {
        Some(Dialog::Options { items, .. }) => items.clone(),
        _ => vec![],
    }
}

/// What tile `index`'s menu offers (a tap focuses it, Menu opens it; it
/// closes again).
fn offers(mv: &mut Rig, index: usize) -> Vec<TileAction> {
    if mv.active_index() != index {
        mv.tap(index, ok);
    }
    mv.key(Key::Menu, ok);
    let offered = items(mv);
    mv.key(Key::Back, ok);
    offered
}

/// Tile `index`'s menu item `action` (a tap focuses it, OK opens its
/// menu).
fn choose(mv: &mut Rig, index: usize, action: TileAction) -> Outcome<u32> {
    if mv.active_index() != index {
        mv.tap(index, ok);
    }
    mv.key(Key::Ok, ok);
    let at = items(mv)
        .iter()
        .position(|a| *a == action)
        .unwrap_or_else(|| panic!("{action:?} in {:?}", items(mv)));
    mv.choose(at)
}

#[test]
fn opening_and_adding_keep_the_sound_on_the_playing_channel() {
    let mut mv = Rig::open(10);
    assert_eq!(heard(&mut mv), 10);
    add(&mut mv, 11);
    add(&mut mv, 12);
    assert_eq!(mv.active().channel, 12, "the new tile has the focus");
    assert_eq!(
        sounds(&mut mv),
        [10],
        "but not the sound: a new tile is off"
    );
    // Picking a channel already on a tile only focuses it.
    mv.add();
    mv.picked(11);
    assert_eq!(mv.active().channel, 11);
    assert_eq!(sounds(&mut mv), [10]);
}

#[test]
fn focus_never_moves_the_sound_listen_to_this_does() {
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    add(&mut mv, 12);
    add(&mut mv, 13);
    for key in [Key::Left, Key::Up, Key::Right, Key::Down, Key::Left] {
        mv.key(key, ok);
        assert_eq!(heard(&mut mv), 10, "{key:?} moved no sound");
    }
    mv.tap(2, ok);
    assert_eq!(heard(&mut mv), 10, "a tap focuses only");
    mv.toggle_enlarge(3);
    assert_eq!(heard(&mut mv), 10, "enlarging focuses only");
    // The heard tile's menu has no Listen to this; the others' have.
    mv.tap(0, ok);
    mv.tap(0, ok);
    assert!(!items(&mv).contains(&TileAction::Listen));
    mv.key(Key::Back, ok);
    assert_eq!(choose(&mut mv, 2, TileAction::Listen), Outcome::Stay);
    assert_eq!(heard(&mut mv), 12);
    assert!(mv.dialog().is_none());
    assert_eq!(heard_surface(&mut mv), 2);
    // Working on another tile keeps it there.
    mv.tap(1, ok);
    mv.tap(1, ok);
    assert!(items(&mv).contains(&TileAction::Listen));
    mv.key(Key::Back, ok);
    assert_eq!(heard(&mut mv), 12);
    // A single tile heard offers no Listen to this.
    let mut one = Rig::open(1);
    one.key(Key::Ok, ok);
    assert!(!items(&one).contains(&TileAction::Listen));
}

#[test]
fn each_tile_has_its_own_sound_on_or_off_with_no_limit() {
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    add(&mut mv, 12);
    add(&mut mv, 13);
    assert_eq!(sounds(&mut mv), [10], "today's default: only the first");
    // Sound on turns one tile on, the others unchanged.
    assert_eq!(choose(&mut mv, 1, TileAction::SoundOn), Outcome::Stay);
    assert_eq!(sounds(&mut mv), [10, 11]);
    choose(&mut mv, 2, TileAction::SoundOn);
    choose(&mut mv, 3, TileAction::SoundOn);
    assert_eq!(
        sounds(&mut mv),
        [10, 11, 12, 13],
        "no limit on tiles with sound"
    );
    // Sound off turns one off, the others unchanged.
    assert_eq!(choose(&mut mv, 0, TileAction::SoundOff), Outcome::Stay);
    assert_eq!(sounds(&mut mv), [11, 12, 13]);
    assert!(mv.dialog().is_none());
    // Each tile's menu offers the one that applies, and Listen to this
    // while it is not the only one heard.
    for (tile, on) in [(0, false), (1, true), (2, true), (3, true)] {
        let items = offers(&mut mv, tile);
        assert_eq!(items.contains(&TileAction::SoundOff), on, "tile {tile}");
        assert_eq!(items.contains(&TileAction::SoundOn), !on, "tile {tile}");
        assert!(
            items.contains(&TileAction::Listen),
            "tile {tile}: others are on"
        );
    }
    // Listen to this: that tile alone.
    choose(&mut mv, 2, TileAction::Listen);
    assert_eq!(sounds(&mut mv), [12]);
    // Alone: no Listen to this, but Sound off; then nothing is heard.
    let alone = offers(&mut mv, 2);
    assert!(!alone.contains(&TileAction::Listen) && alone.contains(&TileAction::SoundOff));
    choose(&mut mv, 2, TileAction::SoundOff);
    assert!(sounds(&mut mv).is_empty(), "silence is the viewer's choice");
    // A single tile with its sound off offers Sound on and no Listen to this.
    let mut one = Rig::open(1);
    choose(&mut one, 0, TileAction::SoundOff);
    one.key(Key::Ok, ok);
    assert!(items(&one).contains(&TileAction::SoundOn));
    assert!(!items(&one).contains(&TileAction::Listen));
}

#[test]
fn with_the_sound_elsewhere_every_tile_offers_it_back() {
    // A desktop player window beside multiview has the sound (#459): the
    // heard tile and a lone tile offer Listen to this too, and choosing it
    // takes the sound back from the window, the owner's rule.
    let window = Player::Window(SessionId(7));
    let mut one = Rig::open(1);
    one.windows.push(window);
    one.owner.borrow_mut().listen_only(window);
    one.key(Key::Ok, ok);
    assert!(items(&one).contains(&TileAction::Listen));
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    mv.windows.push(window);
    mv.owner.borrow_mut().toggle(window);
    assert_eq!(sounds(&mut mv), [10], "the window beside is on as well");
    assert_eq!(choose(&mut mv, 0, TileAction::Listen), Outcome::Stay);
    assert_eq!(heard(&mut mv), 10, "the heard tile stays heard");
    assert!(
        !mv.owner.borrow().is_on(window),
        "the window's sound is off"
    );
    // Back to the tiles' own rule once no other player has it.
    mv.tap(0, ok);
    mv.key(Key::Ok, ok);
    assert!(!items(&mv).contains(&TileAction::Listen));
}

#[test]
fn replacing_the_heard_tile_keeps_the_sound_on_that_tile() {
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    mv.listen(1);
    assert_eq!(
        choose(&mut mv, 1, TileAction::Replace),
        Outcome::PickChannel
    );
    mv.picked(20);
    assert_eq!(heard(&mut mv), 20);
    // Replacing another one does not take it.
    assert_eq!(
        choose(&mut mv, 0, TileAction::Replace),
        Outcome::PickChannel
    );
    mv.picked(30);
    assert_eq!(heard(&mut mv), 20);
}

#[test]
fn removing_the_heard_tile_hands_the_sound_back() {
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    add(&mut mv, 12);
    add(&mut mv, 13);
    mv.listen(1);
    mv.listen(3);
    // Removing another tile changes nothing.
    assert!(mv.remove_tile(2));
    assert_eq!(heard(&mut mv), 13);
    // The heard one gone: back to the one heard before it (11).
    assert!(mv.remove_tile(2));
    assert_eq!(heard(&mut mv), 11);
    // Then to the one heard before that (10, the first).
    assert!(mv.remove_tile(1));
    assert_eq!(heard(&mut mv), 10);
    // Nothing heard before still there: the full-screen player's tile.
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    add(&mut mv, 12);
    mv.listen(2);
    mv.remove_tile(0);
    add(&mut mv, 13); // Takes the free surface 0.
    assert_eq!(heard(&mut mv), 12);
    let at = mv.tiles().iter().position(|t| t.channel == 12).unwrap();
    mv.remove_tile(at);
    assert_eq!(heard(&mut mv), 13, "the tile on surface 0");
    assert_eq!(heard_surface(&mut mv), 0);
    // Removing from the menu, and the data taking a tile away, too.
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    add(&mut mv, 12);
    mv.listen(2);
    assert_eq!(choose(&mut mv, 2, TileAction::Remove), Outcome::Stay);
    assert_eq!(heard(&mut mv), 10);
    mv.listen(1);
    assert!(mv.retain(|_, c| *c != 11));
    assert_eq!(heard(&mut mv), 10);
}

#[test]
fn removing_a_tile_with_sound_leaves_the_others_and_a_sound_turned_off_stays_off() {
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    add(&mut mv, 12);
    choose(&mut mv, 1, TileAction::SoundOn);
    choose(&mut mv, 2, TileAction::SoundOn);
    // One of three with sound goes: the other two keep it.
    assert!(mv.remove_tile(1));
    assert_eq!(sounds(&mut mv), [10, 12]);
    // The last two go one after the other: the sound goes back only when
    // the last one goes, to the tile on surface 0.
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    choose(&mut mv, 1, TileAction::SoundOn);
    choose(&mut mv, 0, TileAction::SoundOff);
    assert_eq!(sounds(&mut mv), [11]);
    choose(&mut mv, 1, TileAction::SoundOff);
    assert!(sounds(&mut mv).is_empty());
    // Nothing on: removing a tile hands nothing back.
    assert!(mv.remove_tile(0));
    assert!(sounds(&mut mv).is_empty(), "turned off by the viewer");
}

#[test]
fn presentation_changes_keep_the_heard_tile_by_identity() {
    let mut mv = Rig::open(10);
    add(&mut mv, 11);
    add(&mut mv, 12);
    mv.listen(1);
    // Enlarging and reducing any tile.
    mv.toggle_enlarge(2);
    mv.toggle_enlarge(1);
    mv.toggle_enlarge(1);
    assert_eq!(heard(&mut mv), 11);
    assert_eq!(heard_surface(&mut mv), 1);
    // A detour: tile 2 full screen on surface 0 (trading with tile 0).
    assert_eq!(
        choose(&mut mv, 2, TileAction::FullScreen),
        Outcome::FullScreen
    );
    assert_eq!(heard(&mut mv), 11, "a detour moves no tile's sound");
    assert_eq!(mv.tiles()[2].surface, 0);
    // Back to the grid: the heard tile, which never changed its surface.
    mv.resume();
    assert_eq!(heard(&mut mv), 11);
    assert_eq!(heard_surface(&mut mv), 1);
    // A detour of the heard tile itself: it stays heard (now on the
    // surface it traded for) after.
    choose(&mut mv, 1, TileAction::FullScreen);
    mv.resume();
    assert_eq!(heard(&mut mv), 11);
    assert_eq!(heard_surface(&mut mv), 0);
    // Removing a tile before it reflows the grid; the sound stays.
    mv.remove_tile(0);
    assert_eq!(heard(&mut mv), 11);
}

/// "Sound follows the selected tile" on (#179): tiles 10 to 13 (the grid
/// 10 11 / 12 13), the focus on 13, the sound still on 10.
fn following() -> Rig {
    let mut mv = Rig::open(10);
    for channel in 11..=13 {
        add(&mut mv, channel);
    }
    mv.set_sound_follows_focus(true);
    mv
}

#[test]
fn with_the_sound_following_focus_each_focus_move_takes_it() {
    let mut mv = following();
    assert!(mv.sound_follows_focus());
    assert_eq!(mv.active().channel, 13);
    assert_eq!(heard(&mut mv), 10, "turning it on moves nothing by itself");
    // The arrows; one that moves no focus moves no sound.
    mv.key(Key::Right, ok);
    assert_eq!(heard(&mut mv), 10);
    for (key, channel) in [
        (Key::Left, 12),
        (Key::Up, 10),
        (Key::Right, 11),
        (Key::Down, 13),
    ] {
        mv.key(key, ok);
        assert_eq!(heard(&mut mv), channel, "{key:?}");
    }
    assert_eq!(heard_surface(&mut mv), 3);
    // A tap on another tile; opening the active one's menu and moving in
    // it change nothing.
    mv.tap(1, ok);
    assert_eq!(heard(&mut mv), 11);
    mv.tap(1, ok);
    assert!(mv.dialog().is_some());
    assert!(!items(&mv).contains(&TileAction::Listen), "it is heard");
    mv.key(Key::Down, ok);
    mv.key(Key::Back, ok);
    assert_eq!(heard(&mut mv), 11);
    // Listen to this still works where the focus is not.
    mv.listen(0);
    assert_eq!(heard(&mut mv), 10);
    // The tap to tile 3's menu takes the sound; replacing its channel
    // keeps it there.
    assert_eq!(
        choose(&mut mv, 3, TileAction::Replace),
        Outcome::PickChannel
    );
    mv.picked(20);
    assert_eq!((mv.active().channel, heard(&mut mv)), (20, 20));
    // Picking a channel already on a tile focuses it, so it is heard.
    mv.tap(0, ok);
    assert!(mv.remove_tile(3));
    assert_eq!(mv.add(), Outcome::PickChannel);
    mv.picked(11);
    assert_eq!((mv.active().channel, heard(&mut mv)), (11, 11));
    // Adding a tile focuses it, so it is heard.
    add(&mut mv, 14);
    assert_eq!((mv.active().channel, heard(&mut mv)), (14, 14));
    // Turned off again: focus moves leave the sound where it is.
    mv.set_sound_follows_focus(false);
    mv.tap(0, ok);
    mv.key(Key::Right, ok);
    assert_eq!(heard(&mut mv), 14);
}

#[test]
fn with_the_sound_following_focus_a_move_is_listen_to_this_on_the_tile_it_lands_on() {
    let mut mv = following();
    // Tiles with sound on beside it are switched off by the focus move,
    // as by Listen to this, not left on.
    mv.toggle_sound(1);
    assert_eq!(sounds(&mut mv), [10, 11]);
    mv.key(Key::Left, ok);
    assert_eq!(sounds(&mut mv), [12], "heard alone");
}

#[test]
fn with_the_sound_following_focus_the_hand_back_rules_hold() {
    let mut mv = following();
    mv.tap(1, ok);
    assert_eq!(heard(&mut mv), 11);
    // Enlarging and reducing, also another tile (which focuses it), keep
    // the heard tile.
    mv.toggle_enlarge(2);
    assert_eq!(mv.active().channel, 12);
    assert_eq!(heard(&mut mv), 11, "enlarging keeps the sound");
    mv.toggle_enlarge(2);
    assert_eq!(heard(&mut mv), 11, "reducing too");
    mv.key(Key::LongOk, ok);
    mv.key(Key::LongOk, ok);
    assert_eq!(heard(&mut mv), 11);
    // A detour of tile 3 (trading surfaces with tile 0), though it focused
    // tile 3: back on the grid the heard tile is heard still.
    assert_eq!(mv.full_screen(3), Outcome::FullScreen);
    assert_eq!(mv.key(Key::Left, ok), Outcome::Stay);
    mv.resume();
    assert_eq!(mv.active().channel, 13);
    assert_eq!(heard(&mut mv), 11);
    assert_eq!(heard_surface(&mut mv), 1);
    // Removing the heard tile hands the sound back to the one heard
    // before it (10), wherever the focus lands.
    mv.tap(0, ok);
    mv.tap(1, ok);
    assert_eq!(heard(&mut mv), 11);
    assert!(mv.remove_tile(1));
    assert_eq!(heard(&mut mv), 10);
    // Removing another tile keeps it.
    assert!(mv.remove_tile(1));
    assert_eq!(heard(&mut mv), 10);
}

/// Tile `active`'s menu item Change channel, by OK on the focused tile.
fn change_channel(mv: &mut Rig) -> Outcome<u32> {
    mv.key(Key::Ok, ok);
    let at = items(mv)
        .iter()
        .position(|a| *a == TileAction::Replace)
        .unwrap();
    mv.choose(at)
}

/// With the sound following the focus, only a focus that moves takes it:
/// once focus and sound are apart (Listen to this on another tile),
/// changing the focused tile's channel, picking the channel it already
/// plays and an arrow at the grid's edge leave the sound where the viewer
/// put it.
#[test]
fn with_the_sound_following_focus_a_focus_that_stays_moves_no_sound() {
    let mut mv = following();
    assert_eq!(mv.active().channel, 13);
    mv.listen(1);
    assert_eq!(heard(&mut mv), 11);
    assert_eq!(change_channel(&mut mv), Outcome::PickChannel);
    mv.picked(20);
    assert_eq!(mv.active().channel, 20);
    assert_eq!(heard(&mut mv), 11, "replacing the focused tile's channel");
    change_channel(&mut mv);
    mv.picked(20);
    assert_eq!(heard(&mut mv), 11, "re-picking its own channel");
    // Adding the channel the focused tile plays only focuses it again.
    assert!(mv.remove_tile(2));
    assert_eq!(mv.active().channel, 20);
    assert_eq!(mv.add(), Outcome::PickChannel);
    mv.picked(20);
    assert_eq!(heard(&mut mv), 11, "picking the focused tile's channel");
    // Arrows at the edge (20 is alone on the bottom row) move nothing.
    mv.key(Key::Right, ok);
    mv.key(Key::Down, ok);
    assert_eq!(mv.active().channel, 20);
    assert_eq!(heard(&mut mv), 11, "arrows that move no focus");
    // A focus that moves takes it.
    mv.key(Key::Up, ok);
    assert_ne!(mv.active().channel, 20);
    let landed = mv.active().channel;
    assert_eq!(heard(&mut mv), landed);
}

/// A menu opened before a window's Listen to this keeps its words honest:
/// choosing the stale "Sound off" leaves the tile off beside the window, and
/// a stale "Sound on" turns it on (the direction chosen, not a toggle).
#[test]
fn a_stale_menu_item_applies_its_own_direction() {
    let mut mv = Rig::open(10);
    let window = Player::Window(SessionId(1));
    mv.windows.push(window);
    mv.key(Key::Ok, ok);
    let at = items(&mv)
        .iter()
        .position(|a| *a == TileAction::SoundOff)
        .unwrap();
    // A window takes the sound while the menu stays open: tile 0 goes off.
    mv.owner.borrow_mut().listen_only(window);
    mv.mv.choose(at);
    mv.sync();
    assert!(
        !mv.owner.borrow().is_on(Player::Tile(mv.tiles()[0].id())),
        "Sound off from a stale menu keeps the tile silent"
    );
    assert!(mv.owner.borrow().is_on(window));
    // The other way: a stale "Sound on" after the tile went on elsewhere.
    let owner = mv.owner.borrow().clone();
    mv.mv.read_sound(&owner);
    mv.mv.key(Key::Ok, ok);
    let at = items(&mv)
        .iter()
        .position(|a| *a == TileAction::SoundOn)
        .unwrap();
    let id = mv.tiles()[0].id();
    mv.owner.borrow_mut().set_on(Player::Tile(id), true);
    mv.mv.choose(at);
    mv.sync();
    assert!(mv.owner.borrow().is_on(Player::Tile(id)));
}
