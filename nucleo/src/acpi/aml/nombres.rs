//! Nombres de AML (ACPI 6.x, 20.2.2): segmentos de cuatro letras y rutas
//! absolutas (`\`), con prefijos de padre (`^`) o relativas.

use alloc::string::String;
use alloc::vec::Vec;

use super::ErrorAml;

/// Un segmento de nombre: cuatro letras (`A`–`Z`, `_`, y dígitos salvo la primera).
pub(super) type Segmento = [u8; 4];

pub(super) const fn es_letra_inicial(c: u8) -> bool {
    c.is_ascii_uppercase() || c == b'_'
}

pub(super) const fn es_letra(c: u8) -> bool {
    es_letra_inicial(c) || c.is_ascii_digit()
}

pub(super) fn segmento_valido(s: &Segmento) -> bool {
    es_letra_inicial(s[0]) && s[1..].iter().all(|&c| es_letra(c))
}

pub(super) fn texto_segmento(s: &Segmento) -> &str {
    core::str::from_utf8(s).unwrap_or("????")
}

/// Una ruta de AML tal como aparece en el código.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct NombreAml {
    /// Empieza en la raíz (`\`).
    pub(super) absoluto: bool,
    /// Cantidad de `^` (subir al padre) antes de los segmentos.
    pub(super) subir: u32,
    /// Segmentos en orden; vacío para el nombre nulo.
    pub(super) segmentos: Vec<Segmento>,
}

impl NombreAml {
    pub(super) fn de_segmento(segmento: Segmento) -> NombreAml {
        NombreAml {
            absoluto: false,
            subir: 0,
            segmentos: alloc::vec![segmento],
        }
    }

    /// `true` si es un solo segmento sin prefijos: el único caso al que se
    /// aplica la búsqueda hacia arriba (ACPI 6.x, 5.3).
    pub(super) fn es_simple(&self) -> bool {
        !self.absoluto && self.subir == 0 && self.segmentos.len() == 1
    }

    /// Interpreta una ruta escrita como texto: `\_SB.PCI0._PRT`, `^^FOO`,
    /// `_S5`. Cada segmento de 1 a 4 letras se completa con `_`; las
    /// minúsculas se pasan a mayúsculas.
    pub(super) fn desde_texto(texto: &str) -> Result<NombreAml, ErrorAml> {
        let bytes = texto.as_bytes();
        let mut nombre = NombreAml::default();
        let mut i = 0;
        if bytes.first() == Some(&b'\\') {
            nombre.absoluto = true;
            i = 1;
        } else {
            while bytes.get(i) == Some(&b'^') {
                nombre.subir += 1;
                i += 1;
            }
        }
        let resto = &bytes[i..];
        if resto.is_empty() {
            return Ok(nombre);
        }
        for parte in resto.split(|&c| c == b'.') {
            if parte.is_empty() || parte.len() > 4 {
                return Err(fallo!(
                    ArgumentoInvalido,
                    "la ruta \"{}\" tiene un segmento vacío o de más de 4 letras",
                    texto
                ));
            }
            let mut segmento = *b"____";
            for (j, &c) in parte.iter().enumerate() {
                let c = c.to_ascii_uppercase();
                let valida = if j == 0 { es_letra_inicial(c) } else { es_letra(c) };
                if !valida {
                    return Err(fallo!(
                        ArgumentoInvalido,
                        "la ruta \"{}\" tiene una letra no válida en un nombre de ACPI",
                        texto
                    ));
                }
                segmento[j] = c;
            }
            nombre.segmentos.push(segmento);
        }
        Ok(nombre)
    }

    /// La ruta como texto, tal como se escribió (sin resolver).
    pub(super) fn texto(&self) -> String {
        let mut texto = String::new();
        if self.absoluto {
            texto.push('\\');
        }
        for _ in 0..self.subir {
            texto.push('^');
        }
        for (i, s) in self.segmentos.iter().enumerate() {
            if i > 0 {
                texto.push('.');
            }
            texto.push_str(texto_segmento(s));
        }
        texto
    }
}
