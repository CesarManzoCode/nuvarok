//! El mapa XKB que `linux` da a los programas de Linux, para que escriban con la
//! misma distribución.

use alloc::format;
use alloc::string::String;
use core::fmt::Write as _;

use crate::datos::{self, MUERTA, Tabla};

/// (uso HID, nombre de la tecla en xkb) de las que escriben.
const TECLAS: &[(u16, &str)] = &[
    (0x35, "TLDE"), (0x1e, "AE01"), (0x1f, "AE02"), (0x20, "AE03"), (0x21, "AE04"), (0x22, "AE05"), (0x23, "AE06"),
    (0x24, "AE07"), (0x25, "AE08"), (0x26, "AE09"), (0x27, "AE10"), (0x2d, "AE11"), (0x2e, "AE12"), (0x14, "AD01"),
    (0x1a, "AD02"), (0x08, "AD03"), (0x15, "AD04"), (0x17, "AD05"), (0x1c, "AD06"), (0x18, "AD07"), (0x0c, "AD08"),
    (0x12, "AD09"), (0x13, "AD10"), (0x2f, "AD11"), (0x30, "AD12"), (0x04, "AC01"), (0x16, "AC02"), (0x07, "AC03"),
    (0x09, "AC04"), (0x0a, "AC05"), (0x0b, "AC06"), (0x0d, "AC07"), (0x0e, "AC08"), (0x0f, "AC09"), (0x33, "AC10"),
    (0x34, "AC11"), (0x31, "BKSL"), (0x64, "LSGT"), (0x1d, "AB01"), (0x1b, "AB02"), (0x06, "AB03"), (0x19, "AB04"),
    (0x05, "AB05"), (0x11, "AB06"), (0x10, "AB07"), (0x36, "AB08"), (0x37, "AB09"), (0x38, "AB10"), (0x87, "AB11"),
    (0x89, "AE13"), (0x2c, "SPCE"),
];

fn simbolo(v: u32) -> String {
    if v & MUERTA != 0 {
        let nombre = match char::from_u32(v & !MUERTA) {
            Some('`') => "dead_grave",
            Some('´') => "dead_acute",
            Some('^') => "dead_circumflex",
            Some('~') => "dead_tilde",
            Some('¨') => "dead_diaeresis",
            Some('¯') => "dead_macron",
            Some('˘') => "dead_breve",
            Some('˙') => "dead_abovedot",
            Some('˚') => "dead_abovering",
            Some('˝') => "dead_doubleacute",
            Some('ˇ') => "dead_caron",
            Some('¸') => "dead_cedilla",
            Some('˛') => "dead_ogonek",
            _ => "",
        };
        if !nombre.is_empty() {
            return String::from(nombre);
        }
    }
    match v & !MUERTA {
        c @ 1..0x11_0000 if v < MUERTA * 2 => format!("U{:04X}", c),
        _ => String::from("NoSymbol"),
    }
}

/// El de xkeyboard-config que corresponde a una distribución, si lo hay.
fn de_fabrica(nombre: &str) -> Option<&str> {
    match nombre {
        "latinoamericano" => Some("latam"),
        "espanol" => Some("es"),
        "ingles" => Some("us"),
        _ => datos::ficha(nombre).map(|f| f.xkb).filter(|x| !x.is_empty()),
    }
}

/// El texto del mapa, sin el cero final. `fisico` es `teclado.fisico`.
pub fn mapa(nombre: &str, fisico: &str) -> String {
    let geometria = if fisico == "ansi" { "pc104" } else { "pc105" };
    let mut propias = String::new();
    let simbolos = match de_fabrica(nombre) {
        Some(s) => format!("pc+{s}+inet(evdev)"),
        None => match Tabla::cargar(nombre) {
            // De CLDR: sus teclas, escritas una a una sobre la base de EE. UU.
            Some(t) => {
                for (hid, p) in t.teclas() {
                    let Some(x) = TECLAS.iter().find(|x| x.0 == hid) else { continue };
                    let v = p.niveles;
                    let _ = writeln!(
                        propias,
                        "replace key <{}> {{ type[Group1]=\"FOUR_LEVEL\", [ {}, {}, {}, {} ] }};",
                        x.1,
                        simbolo(v[0]),
                        simbolo(v[1]),
                        simbolo(v[2]),
                        simbolo(v[3])
                    );
                }
                if t.banderas & datos::CON_ALTGR != 0 {
                    propias.push_str("include \"level3(ralt_switch)\"\n");
                }
                String::from("pc+us+inet(evdev)")
            }
            None => String::from("pc+latam+inet(evdev)"),
        },
    };
    format!(
        "xkb_keymap {{\n\
         xkb_keycodes {{ include \"evdev+aliases(qwerty)\" }};\n\
         xkb_types {{ include \"complete\" }};\n\
         xkb_compat {{ include \"complete\" }};\n\
         xkb_symbols {{ include \"{simbolos}\"\n{propias} }};\n\
         xkb_geometry {{ include \"pc({geometria})\" }};\n\
         }};\n"
    )
}
