//! Every word Get started shows, in one place (ux-onboarding 4.2).

/// The guide's pinned header.
pub const HEADER_TITLE: &str = "Get started";
pub const SKIP_LABEL: &str = "Skip for now";

pub const WELCOME_TITLE: &str = "Welcome to Turnout";
pub const WELCOME_BODY: &str = "Turnout draws real railway maps from OpenRailwayMap on your computer and hands them to NIMBY Rails as a map source. Setting it up takes a few minutes, and part of it happens in the game.";
pub const START_LABEL: &str = "Start";
pub const NEXT_LABEL: &str = "Next";

pub const PICK_TITLE: &str = "Pick what the overlay shows";
pub const PICK_INTRO: &str = "Choose a view. The map shows what you'll get in the game.";
pub const PICK_SETTINGS_NOTE: &str =
    "Two settings only the game sees, because a copied link keeps them:";
pub const COLOURS_LABEL: &str = "Overlay colours";
pub const COLOURS_HELP: &str = "Match your NIMBY Rails map.";
pub const SIZE_LABEL: &str = "Size in NIMBY Rails";
pub const SIZE_HELP: &str = "NIMBY Rails draws these tiles smaller than websites do. Raise this if lines and labels look tiny in the game. The map in Turnout stays the same size.";
pub const PICK_FOOTER: &str = "You can fine-tune every detail later with Customize.";
pub const CUSTOM_VIEW: &str = "Custom";

pub const COPY_TITLE: &str = "Copy the link";
pub const NAME_LABEL: &str = "Name";
pub const NAME_HELP: &str = "Use the same name in the game, so you can tell your sources apart.";
pub const COPY_LABEL: &str = "Copy link";
pub const COPIED: &str = "Copied.";
pub const COPIED_NOTE: &str = "This link keeps the settings you picked. If you change them in Turnout later, this source in the game stays the same. Copy a new link and add it as another source instead.";
pub const LINK_LABEL: &str = "Link for NIMBY Rails";
pub const UNAVAILABLE_TITLE: &str = "The rail overlay can't draw on this computer";
pub const NOT_COPIED: &str = "Not copied yet";

pub const ADD_TITLE: &str = "Add it in NIMBY Rails";
pub const ADD_DONE: &str = "NIMBY Rails is loading the overlay";
pub const ADD_NOT_SEEN: &str = "Not seen in NIMBY Rails yet";
pub const SKIP_CHECK_LABEL: &str = "Skip this check";
pub const CHECK_WAITING: &str = "Waiting for NIMBY Rails to open the link...";
pub const CHECK_OPENED: &str = "NIMBY Rails opened the link.";
pub const CHECK_OPENED_WAITING: &str = "Waiting for it to ask for map tiles...";
pub const CHECK_LOADING: &str = "NIMBY Rails is loading the overlay.";
pub const CHECK_LOADING_HINT: &str =
    "Don't see it? Zoom in on a city with railways, and check that Data format is Generic raster.";
pub const CHECK_NOTHING: &str = "Nothing yet. Check that:";
pub const CHECK_NOTHING_LIST: [&str; 4] = [
    "Origin is HTTP",
    "the whole link is pasted, starting with http://127.0.0.1",
    "you clicked Create",
    "NIMBY Rails is running on this computer, not in a virtual machine or on another PC",
];
pub const CHECK_FAILING: &str = "NIMBY Rails asked for tiles, but Turnout couldn't draw them.";
pub const REPORT_LABEL: &str = "Report a problem";

pub const KEEP_TITLE: &str = "Keep Turnout running";
pub const KEEP_BODY: &str = "NIMBY Rails gets the overlay from Turnout while you play. If Turnout isn't running when the game loads the map, the source shows a TransportError.";
pub const KEEP_QUIT: &str = "Closing this window quits Turnout and stops serving maps. Leave it open while you play or change the close setting in Settings > General.";
pub const KEEP_DONE_QUIT: &str = "Leave Turnout open while playing. Closing it quits the app.";
pub const KEEP_TRAY: &str = "Closing this window keeps Turnout running in the tray. To stop it, choose Quit Turnout from that icon.";
pub const KEEP_MENU_BAR: &str = "Closing this window keeps Turnout running in the menu bar. To stop it, choose Quit Turnout from that icon.";
pub const LAUNCH_TITLE: &str = "Start Turnout with NIMBY Rails";
pub const LAUNCH_INTRO: &str = "Steam can start Turnout each time you press Play.";
pub const LAUNCH_MAC: &str = "NIMBY Rails runs through CrossOver or Whisky on a Mac, so Steam can't start Turnout for you. Open Turnout before you start the game.";
pub const NO_TRAY: &str = "Your desktop may not show tray icons. If Turnout's window is closed, start Turnout again from your apps and the running copy comes back.";
pub const KEEP_DONE: &str = "Turnout keeps running in the tray";
pub const KEEP_DONE_MAC: &str = "Turnout keeps running in the menu bar";

pub const REPORT_TITLE: &str = "Problems go to Turnout";
pub const REPORT_BODY: &str = "Turnout isn't made by the NIMBY Rails developer. If the overlay is wrong, missing or won't load, tell Turnout's developer. The game's developer can't help with it.";
pub const ISSUES_LABEL: &str = "GitHub issues";
pub const DISCORD_LABEL: &str = "Message on Discord";
pub const ACKNOWLEDGE: &str = "I understand that problems with Turnout's map overlays go to the Turnout developer, not the NIMBY Rails developer.";
pub const CRASH_REPORTS: &str = "Send crash reports to the Turnout developer";
pub const FINISH_LABEL: &str = "Finish";

/// Where Turnout problems are reported.
pub const ISSUES_URL: &str = "https://github.com/SuperManifolds/Turnout/issues";
/// The developer's Discord profile (@supermanifolds, "Alex" in the NIMBY Rails
/// Discord). Discord links to users by numeric id.
pub const DISCORD_URL: &str = "https://discord.com/users/385879184276193290";

pub const BANNER_TEXT: &str =
    "Turnout has a new look. Your map sources and the links in NIMBY Rails keep working.";
pub const TAKE_TOUR_LABEL: &str = "Take the tour";
pub const DISMISS_LABEL: &str = "Dismiss";

pub const FINISH_CARD_TITLE: &str = "Finish setting up";
pub const CONTINUE_LABEL: &str = "Continue";

pub const SAVE_FAILED: &str = "Turnout couldn't save this";

/// One line of step 3: text, with the words that name something on screen in
/// bold.
pub type Line = &'static [(&'static str, bool)];

pub const ADD_INTRO: &str =
    "Start NIMBY Rails (version 1.19 or newer) and load a save. Leave Turnout open.";

/// Step 3's numbered lines before the name line.
pub const ADD_STEPS_BEFORE_NAME: [Line; 3] = [
    &[
        ("Click ", false),
        ("Map options", true),
        (
            ", the first of the buttons at the top right of the screen.",
            false,
        ),
    ],
    &[("Open the ", false), ("Sources", true), (" tab.", false)],
    &[
        ("Click ", false),
        ("New source", true),
        (", under the list of sources.", false),
    ],
];

/// The name line's label and verb; the link's name follows.
pub const ADD_NAME_LABEL: &str = "Name";
pub const ADD_NAME_VERB: &str = ": type ";
/// The name line when no link was copied yet.
pub const ADD_NAME_ANY: &str = "the name of your link";

/// Step 3's numbered lines after the name line.
pub const ADD_STEPS_AFTER_NAME: [Line; 5] = [
    &[
        ("Origin", true),
        (": choose ", false),
        ("HTTP", true),
        (".", false),
    ],
    &[("URL", true), (": paste the link.", false)],
    &[
        ("Data format", true),
        (": choose ", false),
        ("Generic raster", true),
        (
            ". Turnout sends pictures of the map, and the other formats show nothing for them.",
            false,
        ),
    ],
    &[("Click ", false), ("Create", true), (".", false)],
    &[(
        "Make sure the box next to the new source is ticked, then look at a place with railways.",
        false,
    )],
];

pub const ADD_OUTRO: &str =
    "You only do this once per link. Sources belong to your NIMBY Rails install, not to one save.";
