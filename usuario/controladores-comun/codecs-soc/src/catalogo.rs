//! Qué chip es cada nombre ACPI y cada periférico SoundWire.

use alloc::boxed::Box;

use crate::Reconocido;
use crate::acceso::{Forma, ModoSdw, Paginas};
use crate::aw88399::Aw88399;
use crate::chip::Chip;
use crate::cirrus_amp::Cs35l56;
use crate::cs42l42;
use crate::cs42l43::Cs42l43;
use crate::dialog;
use crate::everest;
use crate::maxim::{Max98373, Max98390};
use crate::nuvoton;
use crate::realtek_amp as amp;
use crate::realtek_sdca as sdca;
use crate::realtek_sdw as hda;
use crate::rt5640;
use crate::rt5645;
use crate::rt5682;
use crate::sin_placa::SinPlaca;
use crate::tabla::{PorTabla, Tabla};
use crate::tas::Tas;
use crate::wolfson;

/// Registros de 32 bits de Cirrus; en SoundWire están 0x8000 más arriba.
const CIRRUS: Forma = Forma { base_sdw: 0x8000, ..Forma::de(4, 4) };
/// Texas Instruments: registros de un byte con páginas y libros.
const TI: Forma = Forma { paginas: Paginas::LibroPagina, ..Forma::de(1, 1) };
/// Registros de un byte en páginas de 256.
const PAGINADO: Forma = Forma { paginas: Paginas::Pagina, ..Forma::de(1, 1) };
/// CS42L42 por SoundWire: la dirección entera, 0x8000 más arriba.
const CS42L42_SDW: Forma = Forma { base_sdw: 0x8000, sdw: ModoSdw::Diferido, ..Forma::de(4, 1) };
/// RT5682 por SoundWire: sus registros de 16 bits por la ventana.
const RT5682_SDW: Forma = Forma { sdw: ModoSdw::Ventana, ..Forma::de(2, 2) };
/// Realtek SoundWire: dirección de 32 bits y valores de un byte.
const REALTEK: Forma = Forma::de(4, 1);

fn tabla(forma: Forma, t: &'static Tabla) -> Reconocido {
    Reconocido::de(forma, Box::new(PorTabla::nuevo(t)))
}

fn chip(forma: Forma, c: impl Chip + 'static) -> Reconocido {
    Reconocido::de(forma, Box::new(c))
}

fn cs35l41() -> Reconocido {
    let falta = "el CS35L41 sin los datos de su placa (cómo está hecho el elevador de tensión)";
    chip(Forma::de(4, 4), SinPlaca { nombre: "CS35L41", falta })
}

pub(crate) fn por_acpi(id: &str, _spi: bool, _direccion: u16) -> Option<Reconocido> {
    Some(match id {
        "ESSX8316" | "ESSX8336" => tabla(Forma::de(1, 1), &everest::ES8316),
        "ESSX8326" => tabla(Forma::de(1, 1), &everest::ES8326),
        "10508825" => tabla(Forma::de(2, 2), &nuvoton::NAU8825),
        "DLGS7219" => tabla(Forma::de(1, 1), &dialog::DA7219),
        "MX98373" => chip(Forma::de(2, 1), Max98373::nuevo()),
        "MX98390" => chip(Forma::de(2, 1), Max98390::nuevo()),
        "TXNW2563" => chip(TI, Tas::nuevo(false)),
        "TXNW2781" | "TIAS2781" => chip(TI, Tas::nuevo(true)),
        "10EC1011" => tabla(Forma::de(2, 2), &amp::RT1011),
        "10EC1015" => tabla(Forma::de(2, 2), &amp::RT1015),
        "1AEC8960" | "10138960" => Reconocido {
            nueve_bits: Some(wolfson::REINICIO),
            ..tabla(Forma::de(1, 2), &wolfson::WM8960)
        },
        "10EC5682" => tabla(Forma::de(2, 2), &rt5682::RT5682),
        "10EC5640" | "INT33CA" => tabla(Forma::de(1, 2), &rt5640::RT5640),
        "10EC5645" => tabla(Forma::de(1, 2), &rt5645::RT5645),
        "10EC5650" => tabla(Forma::de(1, 2), &rt5645::RT5650),
        "AWDZ8399" => chip(Forma::de(1, 2), Aw88399::nuevo()),
        "10134242" => Reconocido::de(PAGINADO, Box::new(PorTabla::nuevo(&cs42l42::CS42L42))),
        "CSC355C" => chip(CIRRUS, Cs35l56::nuevo(false)),
        "CSC356C" => chip(CIRRUS, Cs35l56::nuevo(true)),
        "CSC3541" | "CLSA3541" => cs35l41(),
        _ => return None,
    })
}

/// `clase` distingue a los Realtek SDCA (1) de los anteriores con el mismo
/// número de pieza (0).
pub(crate) fn por_soundwire(fabricante: u16, pieza: u16, clase: u8) -> Option<Reconocido> {
    let sdca_ = clase == 1;
    Some(match (fabricante, pieza) {
        (0x025d, 0x5682) => tabla(RT5682_SDW, &rt5682::RT5682_SDW),
        (0x025d, 0x0700) => tabla(REALTEK, &hda::RT700),
        (0x025d, 0x0711) if sdca_ => tabla(REALTEK, &sdca::RT711_SDCA),
        (0x025d, 0x0711) => tabla(REALTEK, &hda::RT711),
        (0x025d, 0x0714 | 0x0715) if sdca_ => tabla(REALTEK, &sdca::RT715_SDCA),
        (0x025d, 0x0714 | 0x0715) => tabla(REALTEK, &hda::RT715),
        (0x025d, 0x0712 | 0x0713 | 0x0716 | 0x0717) => tabla(REALTEK, &sdca::RT712),
        (0x025d, 0x0722) => tabla(REALTEK, &sdca::RT722),
        (0x025d, 0x1308) => tabla(REALTEK, &hda::RT1308),
        (0x025d, 0x1316) => tabla(REALTEK, &hda::RT1316),
        (0x025d, 0x1318) => tabla(REALTEK, &hda::RT1318),
        (0x019f, 0x8373) => chip(Forma::de(4, 1), Max98373::nuevo()),
        (0x01fa, 0x4242) => tabla(CS42L42_SDW, &cs42l42::CS42L42_SDW),
        (0x01fa, 0x4243) => chip(Forma::de(4, 4), Cs42l43::nuevo()),
        (0x01fa, 0x3556 | 0x3557) => chip(CIRRUS, Cs35l56::nuevo(false)),
        (0x01fa, 0x3562 | 0x3563) => chip(CIRRUS, Cs35l56::nuevo(true)),
        _ => return None,
    })
}
