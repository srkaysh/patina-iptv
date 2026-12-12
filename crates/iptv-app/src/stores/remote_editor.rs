//! Feature store for the remote/keyboard bindings editor (`shell/remote_editor.rs`).

use std::rc::Rc;

use iptv_nav::remap::{self, Confirm, Editor, FIELDS, Field};
use iptv_nav::{Action, Context, Press, RemoteKey};
use iptv_presentation::capabilities::Keys;
use iptv_settings::{KeyBinding, PressKind};
use nsh_core::prelude::*;

use crate::kit::remote_keys::editable;

/// Narrow host and settings port for [`RemoteEditorStore`].
pub(crate) trait RemoteEditorPort {
    fn saved_bindings(&self) -> Vec<KeyBinding>;
    fn save_bindings(&self, bindings: Vec<KeyBinding>);
    fn resolve_effective(&self, context: Context, key: RemoteKey, press: Press) -> Option<Action>;
    fn record_offered(&self) -> bool;
    /// The recently watched strip opens here (a TV).
    fn strip_offered(&self) -> bool;
    fn keys_now(&self) -> Keys;
    fn long_press(&self) -> bool;
    fn holds(&self, key: RemoteKey) -> bool;
}

/// Snapshot of the editor's status line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteStatus {
    Capturing,
    Binding {
        effective: Option<Action>,
        custom: bool,
    },
}

/// Snapshot of the fields rendered by the remote bindings editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteSnapshot {
    pub(crate) context: Context,
    pub(crate) key: RemoteKey,
    pub(crate) press: Press,
    pub(crate) action: Action,
    pub(crate) can_save: bool,
    pub(crate) focus: Field,
    pub(crate) confirm: Option<Confirm>,
    pub(crate) accept: bool,
}

fn cycle<T: Copy + PartialEq>(value: T, values: &[T], by: isize) -> T {
    if values.is_empty() {
        return value;
    }
    let at = values.iter().position(|v| *v == value).unwrap_or(0);
    values[(at as isize + by).rem_euclid(values.len() as isize) as usize]
}

fn same(s: &Editor, b: &KeyBinding) -> bool {
    b.context.as_deref() == Some(s.context.token())
        && b.key == s.key.name()
        && (b.press == PressKind::Long) == (s.press == Press::Long)
}

/// Feature store owning the remote/keyboard bindings editor state.
#[derive(Clone, Copy)]
pub(crate) struct RemoteEditorStore {
    editor: Signal<Option<Editor>>,
    confirmed_bindings: Signal<Vec<KeyBinding>>,
    revision: Signal<u64>,
    port: Stored<Rc<dyn RemoteEditorPort>>,
}

impl RemoteEditorStore {
    pub(crate) fn new(port: impl RemoteEditorPort + 'static) -> Self {
        Self {
            editor: signal(None),
            confirmed_bindings: signal(Vec::new()),
            revision: signal(0),
            port: stored(Rc::new(port) as Rc<dyn RemoteEditorPort>),
        }
    }

    fn port(&self) -> Rc<dyn RemoteEditorPort> {
        self.port.with(|p| Rc::clone(p))
    }

    pub(crate) fn is_open(&self) -> bool {
        self.editor.with(Option::is_some)
    }

    pub(crate) fn capturing(&self) -> bool {
        self.editor
            .with(|s| s.as_ref().is_some_and(|s| s.capturing))
    }

    pub(crate) fn confirm(&self) -> Option<Confirm> {
        self.editor.with(|s| s.as_ref().and_then(|s| s.confirm))
    }

    pub(crate) fn accept(&self) -> bool {
        self.editor.with(|s| s.as_ref().is_some_and(|s| s.accept))
    }

    pub(crate) fn keys_kind(&self) -> Keys {
        self.port().keys_now()
    }

    pub(crate) fn fields(&self) -> Vec<Field> {
        let holds = self.port().long_press();
        FIELDS
            .iter()
            .copied()
            .filter(|field| *field != Field::Press || holds)
            .collect()
    }

    pub(crate) fn snapshot(&self) -> Option<RemoteSnapshot> {
        self.editor.with(|s| {
            s.as_ref().map(|s| RemoteSnapshot {
                context: s.context,
                key: s.key,
                press: s.press,
                action: s.action,
                can_save: s.binding().is_some(),
                focus: s.focus,
                confirm: s.confirm,
                accept: s.accept,
            })
        })
    }

    pub(crate) fn status(&self) -> Option<RemoteStatus> {
        self.revision.get();
        let port = self.port();
        self.editor.with(|s| {
            s.as_ref().map(|s| {
                if s.capturing {
                    return RemoteStatus::Capturing;
                }
                let effective = port.resolve_effective(s.context, s.key, s.press);
                let custom = port
                    .saved_bindings()
                    .iter()
                    .any(|b| same(s, b) && (port.strip_offered() || b.action != "show_recent"));
                RemoteStatus::Binding { effective, custom }
            })
        })
    }

    pub(crate) fn on_settings_changed(&self) {
        self.revision.update(|r| *r = r.wrapping_add(1));
    }

    pub(crate) fn open(&self) {
        let port = self.port();
        let mut editor = Editor::default();
        let keys = editable(port.keys_now());
        if !keys.contains(&editor.key) {
            editor.key = keys[0];
        }
        self.editor.set(Some(editor));
    }

    pub(crate) fn close(&self) {
        self.editor.set(None);
    }

    pub(crate) fn back(&self) -> bool {
        let mut should_close = false;
        self.editor.update(|s| {
            if let Some(s) = s {
                should_close = !s.back();
            }
        });
        if should_close {
            self.editor.set(None);
        }
        true
    }

    pub(crate) fn capture(&self, key: RemoteKey) {
        if key == RemoteKey::Back {
            return;
        }
        let port = self.port();
        self.editor.update(|s| {
            if let Some(s) = s {
                s.capturing = false;
                s.key = key;
                if !port.holds(s.key) {
                    s.press = Press::Short;
                }
            }
        });
    }

    fn step_focus(&self, by: isize) {
        let holds = self.port().long_press();
        self.editor.update(|s| {
            if let Some(s) = s {
                s.step(by);
                if s.focus == Field::Press && !holds {
                    s.step(by);
                    if s.focus == Field::Press {
                        s.step(-by);
                    }
                }
            }
        });
    }

    fn change(&self, by: isize) {
        if self.confirm().is_some() {
            self.editor.update(|s| {
                if let Some(s) = s {
                    s.accept = !s.accept;
                }
            });
            return;
        }
        let port = self.port();
        let keys = editable(port.keys_now());
        let record = port.record_offered();
        let strip = port.strip_offered();
        self.editor.update(|s| {
            if let Some(s) = s {
                match s.focus {
                    Field::Context => s.context = cycle(s.context, remap::CONTEXTS, by),
                    Field::Key => {
                        s.key = cycle(s.key, &keys, by);
                        if !port.holds(s.key) {
                            s.press = Press::Short;
                        }
                    }
                    Field::Press if port.holds(s.key) => {
                        s.press = if s.press == Press::Short {
                            Press::Long
                        } else {
                            Press::Short
                        };
                    }
                    Field::Action => {
                        let actions: Vec<Action> = s
                            .actions()
                            .into_iter()
                            .filter(|&action| record || action != Action::Record)
                            .filter(|&action| strip || action != Action::ShowRecent)
                            .collect();
                        s.action = cycle(s.action, &actions, by);
                    }
                    _ => {}
                }
            }
        });
    }

    fn save(&self) {
        let Some(s) = self.editor.get_untracked() else {
            return;
        };
        let Some(b) = s.binding() else { return };
        let port = self.port();
        let mut bindings = port.saved_bindings();
        bindings.retain(|existing| !same(&s, existing));
        bindings.push(KeyBinding::new(
            Some(s.context.token()),
            &b.key.name(),
            if b.press == Press::Long {
                PressKind::Long
            } else {
                PressKind::Short
            },
            b.action.token(),
        ));
        port.save_bindings(bindings);
        self.editor.update(|e| {
            if let Some(e) = e {
                e.confirm = None;
            }
        });
        self.on_settings_changed();
    }

    // Replace only needs consent for the conflicting shortcut. Reset covers
    // every binding, including ones added by a settings restore.
    fn confirmation_scope(&self, editor: &Editor, confirm: Confirm) -> Vec<KeyBinding> {
        let mut bindings = self.port().saved_bindings();
        if confirm == Confirm::Replace {
            bindings.retain(|binding| same(editor, binding));
        }
        bindings
    }

    pub(crate) fn activate(&self, field: Field) {
        self.editor.update(|s| {
            if let Some(s) = s {
                s.focus = field;
            }
        });
        let Some(s) = self.editor.get_untracked() else {
            return;
        };
        if let Some(confirm) = s.confirm {
            if s.accept
                && self.confirmed_bindings.get_untracked() == self.confirmation_scope(&s, confirm)
            {
                match confirm {
                    Confirm::Replace => self.save(),
                    Confirm::Reset => {
                        self.port().save_bindings(Vec::new());
                        self.on_settings_changed();
                    }
                }
            }
            self.editor.update(|e| {
                if let Some(e) = e {
                    e.confirm = None;
                }
            });
            return;
        }
        match field {
            Field::Capture => self.editor.update(|e| {
                if let Some(e) = e {
                    e.capturing = true;
                }
            }),
            Field::Save => {
                if s.binding().is_none() {
                    return;
                }
                let conflicts = self.confirmation_scope(&s, Confirm::Replace);
                if !conflicts.is_empty() {
                    self.confirmed_bindings.set(conflicts);
                    self.editor.update(|e| {
                        if let Some(e) = e {
                            e.confirm = Some(Confirm::Replace);
                            e.accept = false;
                        }
                    });
                } else {
                    self.save();
                }
            }
            Field::Clear => {
                let port = self.port();
                let mut b = port.saved_bindings();
                b.retain(|existing| !same(&s, existing));
                port.save_bindings(b);
                self.on_settings_changed();
            }
            Field::Reset => {
                self.confirmed_bindings
                    .set(self.confirmation_scope(&s, Confirm::Reset));
                self.editor.update(|e| {
                    if let Some(e) = e {
                        e.confirm = Some(Confirm::Reset);
                        e.accept = false;
                    }
                });
            }
            _ => self.change(1),
        }
    }

    pub(crate) fn cancel_confirm(&self) {
        self.editor.update(|s| {
            if let Some(s) = s {
                s.confirm = None;
            }
        });
    }

    pub(crate) fn confirm_accept(&self) {
        if self.confirm().is_none() {
            return;
        }
        let focus = self.editor.with_untracked(|s| s.as_ref().map(|s| s.focus));
        self.editor.update(|s| {
            if let Some(s) = s {
                s.accept = true;
            }
        });
        if let Some(field) = focus {
            self.activate(field);
        }
    }

    pub(crate) fn key(&self, action: Action) {
        match action {
            Action::MoveUp => self.step_focus(-1),
            Action::MoveDown => self.step_focus(1),
            Action::MoveLeft => self.change(-1),
            Action::MoveRight => self.change(1),
            Action::Select => {
                if let Some(field) = self.editor.with_untracked(|s| s.as_ref().map(|s| s.focus)) {
                    self.activate(field);
                }
            }
            Action::Back => {
                self.back();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;
    use std::cell::RefCell;

    struct FakePort {
        bindings: Rc<RefCell<Vec<KeyBinding>>>,
        holds_supported: bool,
        strip_supported: bool,
    }

    impl RemoteEditorPort for FakePort {
        fn saved_bindings(&self) -> Vec<KeyBinding> {
            self.bindings.borrow().clone()
        }

        fn save_bindings(&self, bindings: Vec<KeyBinding>) {
            *self.bindings.borrow_mut() = bindings;
        }

        fn resolve_effective(
            &self,
            context: Context,
            key: RemoteKey,
            _press: Press,
        ) -> Option<Action> {
            if context == Context::Player && key == RemoteKey::ChannelUp {
                Some(Action::ChannelUp)
            } else {
                Some(Action::Select)
            }
        }

        fn record_offered(&self) -> bool {
            false
        }

        fn strip_offered(&self) -> bool {
            self.strip_supported
        }

        fn keys_now(&self) -> Keys {
            Keys::Remote
        }

        fn long_press(&self) -> bool {
            self.holds_supported
        }

        fn holds(&self, key: RemoteKey) -> bool {
            self.holds_supported
                && !matches!(
                    key,
                    RemoteKey::ShiftLeft | RemoteKey::CtrlRight | RemoteKey::ShiftTab
                )
        }
    }

    #[test]
    fn override_conflicts_are_scoped_to_context_key_and_press() {
        let editor = Editor::default();
        assert!(same(
            &editor,
            &KeyBinding::new(Some("guide"), "red", PressKind::Short, "ignore")
        ));
        for other in [
            KeyBinding::new(Some("groups"), "red", PressKind::Short, "ignore"),
            KeyBinding::new(Some("guide"), "green", PressKind::Short, "ignore"),
            KeyBinding::new(Some("guide"), "red", PressKind::Long, "ignore"),
        ] {
            assert!(!same(&editor, &other));
        }
        assert_eq!(cycle(2, &[1, 2, 3], 1), 3);
        assert_eq!(cycle(1, &[1, 2, 3], -1), 3);
        assert_eq!(cycle(3, &[1, 2, 3], 1), 1);
        assert_eq!(cycle(4, &[], 1), 4);
    }

    #[test]
    fn inactive_tv_binding_is_default_but_can_be_cleared() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let bindings = Rc::new(RefCell::new(vec![KeyBinding::new(
                Some("player"),
                "channel_up",
                PressKind::Short,
                "show_recent",
            )]));
            let store = RemoteEditorStore::new(FakePort {
                bindings: Rc::clone(&bindings),
                holds_supported: true,
                strip_supported: false,
            });
            store.open();
            store.editor.update(|editor| {
                let editor = editor.as_mut().unwrap();
                editor.context = Context::Player;
                editor.key = RemoteKey::ChannelUp;
            });
            assert_eq!(
                store.status(),
                Some(RemoteStatus::Binding {
                    effective: Some(Action::ChannelUp),
                    custom: false,
                })
            );
            store.activate(Field::Clear);
            assert!(bindings.borrow().is_empty());
        });
        owner.dispose();
    }

    #[test]
    fn confirmation_only_covers_the_bindings_offered_for_replacement_or_reset() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let bindings = Rc::new(RefCell::new(Vec::new()));
            let store = RemoteEditorStore::new(FakePort {
                bindings: Rc::clone(&bindings),
                holds_supported: true,
                strip_supported: true,
            });
            store.open();
            store.activate(Field::Save);
            let original = bindings.borrow().clone();
            assert_eq!(original.len(), 1);
            store.activate(Field::Save);
            let changed = KeyBinding::new(Some("guide"), "red", PressKind::Short, "ignore");
            bindings.borrow_mut()[0] = changed.clone();
            store.confirm_accept();
            assert_eq!(bindings.borrow()[0], changed);
            assert_eq!(store.confirm(), None);

            // Unrelated additions survive and do not invalidate Replace.
            store.activate(Field::Save);
            let other = KeyBinding::new(Some("guide"), "green", PressKind::Short, "ignore");
            bindings.borrow_mut().push(other.clone());
            store.confirm_accept();
            assert_eq!(*bindings.borrow(), vec![other, original[0].clone()]);

            store.activate(Field::Reset);
            *bindings.borrow_mut() = original.clone();
            store.confirm_accept();
            assert_eq!(*bindings.borrow(), original);
            assert_eq!(store.confirm(), None);
            store.confirm_accept();
            assert_eq!(store.confirm(), None);
        });
        owner.dispose();
    }

    #[test]
    fn capture_save_replace_and_reset_flow() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let bindings = Rc::new(RefCell::new(Vec::new()));
            let store = RemoteEditorStore::new(FakePort {
                bindings: Rc::clone(&bindings),
                holds_supported: true,
                strip_supported: true,
            });
            store.open();
            assert!(store.is_open());

            // Capture a modifier shortcut resets press to Short.
            store.activate(Field::Capture);
            assert!(store.capturing());
            store.capture(RemoteKey::ShiftLeft);
            assert!(!store.capturing());
            assert_eq!(store.snapshot().unwrap().press, Press::Short);

            // Save first binding immediately.
            store.activate(Field::Save);
            assert_eq!(bindings.borrow().len(), 1);
            assert_eq!(store.confirm(), None);

            // Saving again prompts Replace confirmation.
            store.activate(Field::Save);
            assert_eq!(store.confirm(), Some(Confirm::Replace));
            store.cancel_confirm();
            assert_eq!(store.confirm(), None);

            // Reset prompts confirmation and clears bindings on confirm.
            store.activate(Field::Reset);
            assert_eq!(store.confirm(), Some(Confirm::Reset));
            store.confirm_accept();
            assert!(bindings.borrow().is_empty());

            store.back();
            assert!(!store.is_open());
        });
        owner.dispose();
    }
}
