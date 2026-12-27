//! Los tamaños de papel, con cómo se llama cada uno en cada lenguaje.
//!
//! Medidas en centésimas de milímetro, como en IPP. Nombres de PWG 5101.1 (cotejados
//! con la tabla de libcups), códigos de PCL 5 (`ESC&l#A`) y enumeración de PCL XL.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Papel {
    #[default]
    A4,
    Carta,
    Oficio,
    Ejecutivo,
    Tabloide,
    A3,
    A5,
    A6,
    B5Iso,
    B5Jis,
    B4Jis,
    SobreComercial10,
    SobreMonarca,
    SobreDl,
    SobreC5,
    Foto10x15,
    /// Rollo de 80 mm (tiques): sin largo fijo.
    Rollo80,
    Rollo58,
}

struct Ficha {
    papel: Papel,
    pwg: &'static str,
    nombre: &'static str,
    ancho: u32,
    alto: u32,
    pcl5: Option<u16>,
    pclxl: Option<u8>,
}

const fn f(papel: Papel, pwg: &'static str, nombre: &'static str, ancho: u32, alto: u32, pcl5: Option<u16>, pclxl: Option<u8>) -> Ficha {
    Ficha { papel, pwg, nombre, ancho, alto, pcl5, pclxl }
}

const FICHAS: [Ficha; 18] = [
    f(Papel::A4, "iso_a4_210x297mm", "a4", 21000, 29700, Some(26), Some(2)),
    f(Papel::Carta, "na_letter_8.5x11in", "carta", 21590, 27940, Some(2), Some(0)),
    f(Papel::Oficio, "na_legal_8.5x14in", "oficio", 21590, 35560, Some(3), Some(1)),
    f(Papel::Ejecutivo, "na_executive_7.25x10.5in", "ejecutivo", 18415, 26670, Some(1), Some(3)),
    f(Papel::Tabloide, "na_ledger_11x17in", "tabloide", 27940, 43180, Some(6), Some(4)),
    f(Papel::A3, "iso_a3_297x420mm", "a3", 29700, 42000, Some(27), Some(5)),
    f(Papel::A5, "iso_a5_148x210mm", "a5", 14800, 21000, None, Some(16)),
    f(Papel::A6, "iso_a6_105x148mm", "a6", 10500, 14800, None, Some(17)),
    f(Papel::B5Iso, "iso_b5_176x250mm", "b5", 17600, 25000, Some(100), Some(12)),
    f(Papel::B5Jis, "jis_b5_182x257mm", "b5-jis", 18200, 25700, None, Some(11)),
    f(Papel::B4Jis, "jis_b4_257x364mm", "b4-jis", 25700, 36400, None, Some(10)),
    f(Papel::SobreComercial10, "na_number-10_4.125x9.5in", "sobre-10", 10477, 24130, Some(81), Some(6)),
    f(Papel::SobreMonarca, "na_monarch_3.875x7.5in", "sobre-monarca", 9842, 19050, Some(80), Some(7)),
    f(Papel::SobreDl, "iso_dl_110x220mm", "sobre-dl", 11000, 22000, Some(90), Some(9)),
    f(Papel::SobreC5, "iso_c5_162x229mm", "sobre-c5", 16200, 22900, Some(91), Some(8)),
    f(Papel::Foto10x15, "na_index-4x6_4x6in", "10x15", 10160, 15240, None, None),
    f(Papel::Rollo80, "roll_current_80x0mm", "rollo-80", 8000, 0, None, None),
    f(Papel::Rollo58, "roll_current_58x0mm", "rollo-58", 5800, 0, None, None),
];

impl Papel {
    fn ficha(self) -> &'static Ficha {
        // Todo valor está en la tabla; el primero es el que se usaría si faltara.
        FICHAS.iter().find(|x| x.papel == self).unwrap_or(&FICHAS[0])
    }

    pub fn todos() -> impl Iterator<Item = Papel> {
        FICHAS.iter().map(|x| x.papel)
    }

    /// El nombre PWG, el de `media` en IPP.
    pub fn pwg(self) -> &'static str {
        self.ficha().pwg
    }

    /// El nombre corto en español.
    pub fn nombre(self) -> &'static str {
        self.ficha().nombre
    }

    /// Ancho y alto en centésimas de milímetro; alto 0 en los rollos.
    pub fn medidas(self) -> (u32, u32) {
        let x = self.ficha();
        (x.ancho, x.alto)
    }

    pub fn pcl5(self) -> Option<u16> {
        self.ficha().pcl5
    }

    pub fn pclxl(self) -> Option<u8> {
        self.ficha().pclxl
    }

    /// Ancho y alto en puntos de 1/72 de pulgada, redondeados.
    pub fn puntos(self) -> (u32, u32) {
        let (a, h) = self.medidas();
        let p = |v: u32| v.saturating_mul(72).saturating_add(1270) / 2540;
        (p(a), p(h))
    }

    /// Ancho y alto en píxeles a `ppp`.
    pub fn pixeles(self, ppp: u32) -> (u32, u32) {
        let (a, h) = self.medidas();
        let p = |v: u32| (u64::from(v).saturating_mul(u64::from(ppp)) / 2540).min(u64::from(u32::MAX)) as u32;
        (p(a), p(h))
    }

    /// Por su nombre corto o por el nombre PWG.
    pub fn de_nombre(nombre: &str) -> Option<Papel> {
        FICHAS.iter().find(|x| x.nombre.eq_ignore_ascii_case(nombre) || x.pwg.eq_ignore_ascii_case(nombre)).map(|x| x.papel)
    }
}
