//! Actions, their shortcuts and the menu bar.

use gpui::{App, KeyBinding, Menu, MenuItem, actions};
use gpuikit::input::bindings::{Copy, Cut, Paste, Redo, SelectAll, Undo};

use crate::settings::{self, Target};

actions!(
    dakiya,
    [
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        CloseWindow,
        NewMessage,
        OpenSettings,
        AddAccount,
        ToggleSidebar,
        Refresh,
        Search,
        SelectNext,
        SelectPrevious,
        SelectFirst,
        Reply,
        ReplyAll,
        Forward,
        Archive,
        Trash,
        ToggleRead,
        ToggleStar,
        ShowOriginal,
        LoadImages,
        Back,
        SendMessage,
        AttachFiles,
        NextField,
        PreviousField
    ]
);

/// Set on the main window's root. Text inputs have their own, deeper context.
pub const MAILBOX: &str = "Mailbox";
/// Single-letter shortcuts, only while no text input has the focus.
const KEYS: &str = "Mailbox && !Input && !Dialog";
pub const DIALOG: &str = "Dialog";
pub const COMPOSE: &str = "Compose";
/// Around single-line inputs, where Tab moves on instead of typing a tab.
pub const FIELDS: &str = "Fields";

pub fn install(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-n", NewMessage, None),
        KeyBinding::new("cmd-f", Search, Some(MAILBOX)),
        KeyBinding::new("cmd-r", Reply, Some(MAILBOX)),
        KeyBinding::new("cmd-shift-r", ReplyAll, Some(MAILBOX)),
        KeyBinding::new("cmd-shift-f", Forward, Some(MAILBOX)),
        KeyBinding::new("cmd-shift-n", Refresh, Some(MAILBOX)),
        KeyBinding::new("cmd-shift-u", ToggleRead, Some(MAILBOX)),
        KeyBinding::new("cmd-shift-l", ToggleStar, Some(MAILBOX)),
        KeyBinding::new("ctrl-cmd-s", ToggleSidebar, Some(MAILBOX)),
        KeyBinding::new("ctrl-cmd-a", Archive, Some(MAILBOX)),
        KeyBinding::new("cmd-c", Copy, Some(KEYS)),
        KeyBinding::new("cmd-a", SelectAll, Some(KEYS)),
        KeyBinding::new("cmd-backspace", Trash, Some(KEYS)),
        KeyBinding::new("backspace", Trash, Some(KEYS)),
        KeyBinding::new("delete", Trash, Some(KEYS)),
        KeyBinding::new("down", SelectNext, Some(KEYS)),
        KeyBinding::new("up", SelectPrevious, Some(KEYS)),
        KeyBinding::new("home", SelectFirst, Some(KEYS)),
        KeyBinding::new("escape", Back, Some(KEYS)),
        // Gmail's, since many people have them in their fingers.
        KeyBinding::new("j", SelectNext, Some(KEYS)),
        KeyBinding::new("k", SelectPrevious, Some(KEYS)),
        KeyBinding::new("/", Search, Some(KEYS)),
        KeyBinding::new("c", NewMessage, Some(KEYS)),
        KeyBinding::new("r", Reply, Some(KEYS)),
        KeyBinding::new("a", ReplyAll, Some(KEYS)),
        KeyBinding::new("f", Forward, Some(KEYS)),
        KeyBinding::new("e", Archive, Some(KEYS)),
        KeyBinding::new("#", Trash, Some(KEYS)),
        KeyBinding::new("u", ToggleRead, Some(KEYS)),
        KeyBinding::new("s", ToggleStar, Some(KEYS)),
        KeyBinding::new("i", LoadImages, Some(KEYS)),
        // Bound after gpuikit's own keys, so these win inside its inputs.
        KeyBinding::new("escape", Back, Some("Mailbox > Input")),
        KeyBinding::new("tab", NextField, Some("Fields > Input")),
        KeyBinding::new("tab", NextField, Some("Dialog > Input")),
        KeyBinding::new("tab", NextField, Some(DIALOG)),
        KeyBinding::new("shift-tab", PreviousField, Some("Dialog > Input")),
        KeyBinding::new("shift-tab", PreviousField, Some("Compose > Input")),
        KeyBinding::new("escape", Back, Some(DIALOG)),
        KeyBinding::new("cmd-enter", SendMessage, Some("Compose > Input")),
        KeyBinding::new("cmd-enter", SendMessage, Some(COMPOSE)),
        KeyBinding::new("cmd-shift-a", AttachFiles, Some(COMPOSE)),
    ]);
    cx.on_action(|_: &Quit, cx| crate::compose::quit(cx));
    cx.on_action(|_: &OpenSettings, cx| settings::open(Target::LastPane, cx));
    cx.on_action(|_: &AddAccount, cx| settings::open(Target::NewAccount, cx));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());

    cx.set_menus([
        Menu::new("Dakiya").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Add Account…", AddAccount),
            MenuItem::separator(),
            MenuItem::action("Hide Dakiya", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Dakiya", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Message", NewMessage),
            MenuItem::action("Get New Mail", Refresh),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Undo", Undo),
            MenuItem::action("Redo", Redo),
            MenuItem::separator(),
            MenuItem::action("Cut", Cut),
            MenuItem::action("Copy", Copy),
            MenuItem::action("Paste", Paste),
            MenuItem::action("Select All", SelectAll),
            MenuItem::separator(),
            MenuItem::action("Search Mail", Search),
        ]),
        Menu::new("View").items([MenuItem::action("Show or Hide Sidebar", ToggleSidebar)]),
        Menu::new("Message").items([
            MenuItem::action("Send", SendMessage),
            MenuItem::action("Attach Files…", AttachFiles),
            MenuItem::separator(),
            MenuItem::action("Reply", Reply),
            MenuItem::action("Reply All", ReplyAll),
            MenuItem::action("Forward", Forward),
            MenuItem::separator(),
            MenuItem::action("Archive", Archive),
            MenuItem::action("Move to Trash", Trash),
            MenuItem::separator(),
            MenuItem::action("Mark as Read or Unread", ToggleRead),
            MenuItem::action("Add or Remove Star", ToggleStar),
            MenuItem::separator(),
            MenuItem::action("Load Remote Images", LoadImages),
            MenuItem::action("Show Original in Browser", ShowOriginal),
        ]),
        Menu::new("Window").items([MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)]),
    ]);
}
