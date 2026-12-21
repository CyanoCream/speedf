//! Phosphor icon font (MIT, assets/Phosphor.ttf) and the glyphs the ribbon uses.

use eframe::egui;

pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "phosphor".into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/Phosphor.ttf"))),
    );
    // As a fallback of the proportional family, icon codepoints (private use
    // area) render from Phosphor while ordinary text keeps the default font.
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.push("phosphor".into());
    }
    ctx.set_fonts(fonts);
}

pub const HAND: &str = "\u{E298}";
pub const CURSOR_TEXT: &str = "\u{E7D8}";
pub const TEXT_T: &str = "\u{E48A}";
pub const PENCIL_LINE: &str = "\u{EBC6}";
pub const SIGNATURE: &str = "\u{EBAC}";
pub const FILE_PDF: &str = "\u{E702}";
pub const FILES: &str = "\u{E710}";
pub const FILE_DOC: &str = "\u{EB1E}";
pub const FILE_IMAGE: &str = "\u{EA24}";
pub const IMAGE: &str = "\u{E2CA}";
pub const IMAGES: &str = "\u{E836}";
pub const FILE_TEXT: &str = "\u{E23A}";
pub const FILE_PLUS: &str = "\u{E236}";
pub const HIGHLIGHTER: &str = "\u{EC76}";
pub const ROTATE_LEFT: &str = "\u{E038}";
pub const ROTATE_RIGHT: &str = "\u{E036}";
pub const EXTRACT: &str = "\u{E5DE}";
pub const TRASH: &str = "\u{E4A6}";
pub const SEARCH: &str = "\u{E30C}";
pub const ZOOM_IN: &str = "\u{E310}";
pub const ZOOM_OUT: &str = "\u{E30E}";
pub const FIT_WIDTH: &str = "\u{E534}";
pub const FIT_PAGE: &str = "\u{E1D0}";
pub const NOTE: &str = "\u{E17A}";
pub const TEXTBOX: &str = "\u{EB0A}";
pub const STRIKE: &str = "\u{E5C2}";
pub const UNDERLINE: &str = "\u{E5C4}";
pub const SQUIGGLY: &str = "\u{EA9A}";
pub const SQUARE: &str = "\u{E45E}";
pub const PENCIL: &str = "\u{E3AE}";
pub const ERASER: &str = "\u{E21E}";
pub const SCAN: &str = "\u{EBB6}";
pub const EYE_SLASH: &str = "\u{E224}";
pub const SCISSORS: &str = "\u{EAE0}";
pub const STACK: &str = "\u{E466}";
pub const DROP: &str = "\u{E210}";
pub const HASH: &str = "\u{E2A2}";
pub const ARROW_UP: &str = "\u{E08E}";
pub const ARROW_DOWN: &str = "\u{E03E}";
pub const RECTANGLE: &str = "\u{E3F0}";
pub const CHECK_CIRCLE: &str = "\u{E184}";
pub const BROOM: &str = "\u{EC54}";
pub const LOCK_KEY: &str = "\u{E2FE}";
pub const SEAL_CHECK: &str = "\u{E606}";
pub const ID_CARD: &str = "\u{E2C8}";
pub const PEN_NIB: &str = "\u{E3AC}";
pub const CHECK_SQUARE: &str = "\u{E186}";
pub const SAVE: &str = "\u{E248}";
pub const PRINTER: &str = "\u{E3DC}";
pub const UNDO: &str = "\u{E08A}";
pub const REDO: &str = "\u{E08C}";
pub const FOLDER_OPEN: &str = "\u{E256}";
pub const FILE: &str = "\u{E230}";
pub const CLOSE: &str = "\u{E4F6}";
pub const INFO: &str = "\u{E2CE}";
pub const STACK_SIMPLE: &str = "\u{E468}";
pub const SELECTION: &str = "\u{E69A}";
pub const SELECTION_ALL: &str = "\u{E746}";
pub const RECENT: &str = "\u{E1A0}";
pub const SIGN_OUT: &str = "\u{E42A}";
pub const CARET_DOWN: &str = "\u{E136}";
pub const CARET_LEFT: &str = "\u{E138}";
pub const CARET_RIGHT: &str = "\u{E13A}";
pub const FIRST: &str = "\u{E062}";
pub const LAST: &str = "\u{E064}";
pub const PLUS: &str = "\u{E3D4}";
pub const QUESTION: &str = "\u{E3E8}";
pub const BOOKMARK: &str = "\u{E0EA}";

// Further Nitro commands (Phosphor 2.1 codepoints, from the font's ligature names).
pub const BOOK_OPEN: &str = "\u{E0E6}";
pub const CORNERS_OUT: &str = "\u{E1D0}";
pub const PRESENTATION: &str = "\u{E654}";
pub const ROWS: &str = "\u{E5A2}";
pub const STAMP: &str = "\u{EA48}";
pub const CHAT_TEXT: &str = "\u{E17A}";
pub const RULER: &str = "\u{E6B8}";
pub const PAPERCLIP: &str = "\u{E39A}";
pub const GIT_DIFF: &str = "\u{E27C}";
pub const SPEAKER_HIGH: &str = "\u{E44A}";
pub const SPEAKER_SLASH: &str = "\u{E45A}";
pub const TAG: &str = "\u{E478}";
pub const ENVELOPE: &str = "\u{E214}";
pub const CROP: &str = "\u{E1D4}";
pub const LINK: &str = "\u{E2E2}";
pub const RADIO_BUTTON: &str = "\u{EB08}";
pub const LIST_DASHES: &str = "\u{E2F4}";
pub const BARCODE: &str = "\u{E0B8}";
pub const CODE: &str = "\u{E1BC}";
pub const CALCULATOR: &str = "\u{E538}";
pub const ARROWS_DOWN_UP: &str = "\u{E098}";
pub const DOWNLOAD: &str = "\u{E20A}";
pub const UPLOAD: &str = "\u{E4BE}";
pub const MAGIC_WAND: &str = "\u{E6B6}";
pub const SPARKLE: &str = "\u{E6A2}";
pub const USERS: &str = "\u{E4D6}";
pub const CERTIFICATE: &str = "\u{E766}";
pub const FILE_XLS: &str = "\u{EB22}";
pub const FILE_PPT: &str = "\u{EB20}";
pub const FILE_CSV: &str = "\u{EB1C}";
pub const TABLE: &str = "\u{E476}";
pub const ARCHIVE: &str = "\u{E00C}";
pub const SEAL: &str = "\u{E604}";
pub const ARTICLE: &str = "\u{E0A8}";
pub const CHATS: &str = "\u{E17C}";
pub const TEXT_STRIKE: &str = "\u{E5C2}";
pub const FRAME_CORNERS: &str = "\u{E626}";
pub const BOOK: &str = "\u{E0E2}";
pub const FILE_ARROW_UP: &str = "\u{E61E}";
pub const SLIDERS: &str = "\u{E432}";
pub const TEXTBOX_FIELD: &str = "\u{EB0A}";
pub const SWAP_PAGES: &str = "\u{E83C}";
pub const LIST_NUMBERS: &str = "\u{E2F6}";
pub const CURSOR_CLICK: &str = "\u{E7C8}";
pub const ARROW_CCW: &str = "\u{E038}";
pub const CLIPBOARD: &str = "\u{E198}";
