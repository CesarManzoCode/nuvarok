//! Paneles que no calculan nada: mandan por HID el mapa de calor de la
//! superficie y las medidas de las antenas del lápiz, y el equipo saca de ahí
//! los dedos y el lápiz. Son los de Surface y los de otros portátiles con las
//! tecnologías táctiles de Intel (IPTS y THC).
//!
//! Cada informe de datos lleva su número, dos bytes de reloj y tramos anidados:
//! un tramo tiene largo (4), reservado, clase y reservado; una ficha, clase,
//! banderas, largo (2) y contenido.

mod contactos;
mod dft;
mod mates;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;
use controlador::Fallo;
use controlador::familias::entrada::{
    Cambios, Capacidades, InfoAparato, InfoEje, Lapiz, Salida, Suceso, Superficie, boton, clase, eje,
};
use controlador::modulo::Diario;

use crate::controlador_hid::Transporte;
use crate::descriptor::{Descriptor, TipoInforme};
use crate::dispositivo::{Protocolo, aparato};
use crate::informe;
use crate::interprete::Datos;

const HORA_DE_BARRIDO: u32 = 0x000d_0056;
const DATOS_DE_GESTOS: u32 = 0x000d_0061;
const METADATOS: u32 = 0x000d_0063;
const PONER_MODO: u32 = 0xff00_00c8;
const PANEL_TACTIL: u32 = 0x000d_0005;

/// Las unidades en que se dan las posiciones: las del lápiz del aparato.
pub const X_MAXIMA: i32 = 9600;
pub const Y_MAXIMA: i32 = 7200;

const TACTO: u16 = 1;
const PLUMA: u16 = 2;

const TRAMO_TRAMOS: u8 = 0x00;
const TRAMO_MAPA: u8 = 0x01;
const TRAMO_METADATOS: u8 = 0x02;
const TRAMO_ANTIGUO: u8 = 0xee;
const TRAMO_FICHAS: u8 = 0xff;

const FICHA_DIMENSIONES: u8 = 0x03;
const FICHA_LAPIZ: u8 = 0x10;
const FICHA_LAPIZ_FINO: u8 = 0x60;
const FICHA_MAPA: u8 = 0x25;
const FICHA_VENTANA: u8 = 0x5c;
const FICHA_GRUPO: u8 = 0x5f;
const FICHA_BOTON: u8 = 0x90;

/// Lo hondo que puede ir un tramo dentro de otro.
const HONDO: u8 = 4;

/// Lo que dice el aparato de su superficie.
#[derive(Clone, Copy, Default)]
pub(crate) struct Medidas {
    pub filas: u32,
    pub columnas: u32,
    /// En centésimas de milímetro; 0 si no se sabe.
    pub ancho: u32,
    pub alto: u32,
    pub x_invertida: bool,
    pub y_invertida: bool,
}

pub struct MapaDeCalor {
    datos: Datos,
    /// El informe de datos.
    informe: u8,
    /// El de característica que cambia de modo.
    modo: Vec<u8>,
    /// El de característica de las medidas, y su largo con el número.
    metadatos: Option<(u8, usize)>,
    panel: bool,
    medidas: Medidas,
    /// Las últimas dimensiones anunciadas: filas, columnas y rango.
    dimensiones: [u8; 8],
    dedos: contactos::Seguidos,
    antenas: dft::Antenas,
    lapiz: Lapiz,
    apretado: bool,
}

fn le16(b: &[u8], p: usize) -> u16 {
    b.get(p..p + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]))
}

fn le32(b: &[u8], p: usize) -> u32 {
    b.get(p..p + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

impl MapaDeCalor {
    /// `None` si el descriptor no es de un panel de mapas de calor.
    pub fn detectar(d: &Descriptor, datos: &Datos) -> Option<MapaDeCalor> {
        let con = |tipo: TipoInforme, uso: u32| d.campos.iter().find(move |c| c.tipo == tipo && c.elemento(uso).is_some());
        let informe_ = con(TipoInforme::Entrada, DATOS_DE_GESTOS)?.id;
        d.campos.iter().find(|c| c.tipo == TipoInforme::Entrada && c.id == informe_ && c.elemento(HORA_DE_BARRIDO).is_some())?;
        let modo = con(TipoInforme::Caracteristica, PONER_MODO)?.id;
        let mut modo = informe::vacio(d, TipoInforme::Caracteristica, modo)?;
        // Un byte: 1 manda los datos en crudo.
        let ultimo = modo.last_mut()?;
        *ultimo = 1;
        let metadatos = con(TipoInforme::Caracteristica, METADATOS)
            .and_then(|c| Some((c.id, informe::vacio(d, TipoInforme::Caracteristica, c.id)?.len())));
        Some(MapaDeCalor {
            datos: datos.clone(),
            informe: informe_,
            modo,
            metadatos,
            panel: d.colecciones.iter().any(|c| c.uso == PANEL_TACTIL),
            medidas: Medidas::default(),
            dimensiones: [0; 8],
            dedos: contactos::Seguidos::default(),
            antenas: dft::Antenas::default(),
            lapiz: Lapiz::default(),
            apretado: false,
        })
    }

    fn tramo(&mut self, b: &[u8], hondo: u8, salida: &mut Salida) {
        let largo = le32(b, 0) as usize;
        let (Some(&que), Some(dentro)) = (b.get(5), b.get(7..largo.min(b.len()))) else { return };
        match que {
            TRAMO_TRAMOS if hondo < HONDO => {
                let mut resto = dentro;
                while resto.len() >= 7 {
                    let n = le32(resto, 0) as usize;
                    if n < 7 {
                        break;
                    }
                    self.tramo(resto, hondo + 1, salida);
                    resto = resto.get(n..).unwrap_or(&[]);
                }
            }
            // Cinco bytes reservados y el largo del mapa.
            TRAMO_MAPA => {
                if let Some(mapa) = dentro.get(9..9usize.saturating_add(le32(dentro, 5) as usize)) {
                    self.mapa(mapa, salida);
                }
            }
            TRAMO_METADATOS => self.metadatos(dentro),
            TRAMO_ANTIGUO => {
                // Cuenta, cuántos grupos y reservado; cada grupo, índice,
                // clase (6 lápiz, 8 dedos), largo y ocho reservados.
                let mut resto = dentro.get(12..).unwrap_or(&[]);
                for _ in 0..le32(dentro, 4).min(64) {
                    let n = le32(resto, 4) as usize;
                    let Some(grupo) = resto.get(16..16usize.saturating_add(n)) else { break };
                    if matches!(le16(resto, 2), 6 | 8) {
                        self.fichas(grupo, salida);
                    }
                    resto = resto.get(16 + n..).unwrap_or(&[]);
                }
            }
            TRAMO_FICHAS => self.fichas(dentro, salida),
            _ => {}
        }
    }

    fn metadatos(&mut self, b: &[u8]) {
        // Filas, columnas, ancho, alto, un byte y la transformación (seis
        // reales de 4 bytes: el signo de las diagonales dice si se invierte).
        if b.len() < 41 {
            return;
        }
        self.medidas = Medidas {
            filas: le32(b, 0),
            columnas: le32(b, 4),
            ancho: le32(b, 8),
            alto: le32(b, 12),
            x_invertida: b[20] & 0x80 != 0,
            y_invertida: b[36] & 0x80 != 0,
        };
    }

    fn fichas(&mut self, mut b: &[u8], salida: &mut Salida) {
        while b.len() >= 4 {
            let n = usize::from(le16(b, 2));
            let Some(contenido) = b.get(4..4 + n) else { return };
            match b[0] {
                FICHA_DIMENSIONES => {
                    if let Some(d) = contenido.get(..8) {
                        self.dimensiones.copy_from_slice(d);
                    }
                }
                FICHA_MAPA => self.mapa(contenido, salida),
                FICHA_LAPIZ => self.lapiz_mpp(contenido, false, salida),
                FICHA_LAPIZ_FINO => self.lapiz_mpp(contenido, true, salida),
                FICHA_GRUPO => self.antenas.grupo(contenido),
                FICHA_VENTANA => {
                    let rejilla = match (self.dimensiones[1], self.dimensiones[0]) {
                        (c, f) if c > 1 && f > 1 => (u32::from(c), u32::from(f)),
                        _ => (self.medidas.columnas, self.medidas.filas),
                    };
                    if let Some(lapiz) = self.antenas.ventana(contenido, rejilla, &self.medidas) {
                        self.dar_lapiz(lapiz, salida);
                    }
                }
                // Muestras de 16 bytes; la última manda (el botón en el 14).
                FICHA_BOTON => {
                    if let Some(m) = contenido.chunks_exact(16).last() {
                        let apretado = m[14] != 0;
                        if apretado != self.apretado {
                            self.apretado = apretado;
                            salida.push((TACTO, Suceso::Boton { codigo: boton::IZQUIERDO, presionado: apretado }));
                        }
                    }
                }
                _ => {}
            }
            b = b.get(4 + n..).unwrap_or(&[]);
        }
    }

    fn mapa(&mut self, mapa: &[u8], salida: &mut Salida) {
        let [filas, columnas, _, _, _, _, minimo, maximo] = self.dimensiones;
        let (filas, columnas) = (usize::from(filas), usize::from(columnas));
        let Some(mapa) = mapa.get(..filas * columnas).filter(|m| !m.is_empty()) else { return };
        let maximo = if maximo == 0 { 255 } else { maximo };
        let rejilla = contactos::Rejilla { filas, columnas, minimo, maximo };
        if let Some(dedos) = self.dedos.de_mapa(mapa, &rejilla, &self.medidas) {
            salida.push((TACTO, Suceso::Contactos { dedos, reloj_us: None }));
        }
    }

    /// Una ficha del lápiz trae varias muestras; vale la última.
    fn lapiz_mpp(&mut self, b: &[u8], fino: bool, salida: &mut Salida) {
        let largo = if fino { 16 } else { 12 };
        let Some(&muestras) = b.first() else { return };
        let serie = le32(b, 4);
        let Some(ultima) = usize::from(muestras).checked_sub(1) else { return };
        let donde = 8 + ultima * largo;
        let Some(m) = b.get(donde..donde + largo) else { return };
        // La clásica: 4 reservados, estado, x, y, presión. La fina: reloj,
        // estado, x, y, presión, altitud y acimut.
        let (estado, x, y, presion, tope) = if fino {
            (m[2], le16(m, 4), le16(m, 6), le16(m, 8), 4096u32)
        } else {
            (m[4], le16(m, 5), le16(m, 7), le16(m, 9), 1024)
        };
        let cerca = estado & 0x01 != 0;
        let (inclinacion_x, inclinacion_y) =
            if fino { mates::inclinacion(le16(m, 10), le16(m, 12)) } else { (0, 0) };
        self.dar_lapiz(
            Lapiz {
                x: i32::from(x).min(X_MAXIMA),
                y: i32::from(y).min(Y_MAXIMA),
                presion: (u32::from(presion).min(tope) * 65535 / tope) as u16,
                inclinacion_x,
                inclinacion_y,
                cerca,
                // Con la goma el bit de contacto no vale: manda la presión.
                tocando: cerca && presion > 0,
                borrador: estado & 0x08 != 0,
                botones: u8::from(estado & 0x04 != 0),
                serie: u64::from(serie),
                ..Lapiz::default()
            },
            salida,
        );
    }

    fn dar_lapiz(&mut self, lapiz: Lapiz, salida: &mut Salida) {
        // Un lápiz que sigue lejos no tiene nada que decir.
        if (lapiz.cerca || self.lapiz.cerca) && lapiz != self.lapiz {
            self.lapiz = lapiz;
            salida.push((PLUMA, Suceso::Lapiz(lapiz)));
        }
    }

    fn superficie(&self) -> Superficie {
        let eje_ = |e: u16, maximo: i32, centesimas: u32| InfoEje {
            eje: e,
            minimo: 0,
            maximo,
            zona_muerta: 0,
            // Unidades por milímetro.
            resolucion: (i64::from(maximo) * 100).checked_div(i64::from(centesimas)).unwrap_or(0) as i32,
        };
        Superficie { x: eje_(eje::X, X_MAXIMA, self.medidas.ancho), y: eje_(eje::Y, Y_MAXIMA, self.medidas.alto) }
    }
}

impl Protocolo for MapaDeCalor {
    fn preparar(&mut self, t: &mut dyn Transporte, diario: &mut Diario) -> Result<(), Fallo> {
        if let Some((id, largo)) = self.metadatos {
            match t.pedir(TipoInforme::Caracteristica, id, largo) {
                // El número del informe y un tramo de metadatos.
                Ok(b) => {
                    if b.get(6) == Some(&TRAMO_METADATOS) {
                        self.metadatos(b.get(8..).unwrap_or(&[]));
                    }
                }
                Err(f) => diario.avisar(format!("no dio sus medidas: {}", f)),
            }
        }
        let id = self.modo.first().copied().unwrap_or(0);
        t.poner(TipoInforme::Caracteristica, id, &self.modo).map_err(|f| f.en("el cambio a datos en crudo"))
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        let tacto = Capacidades {
            superficie: Some(self.superficie()),
            contactos: contactos::MAXIMO as u8,
            tamano: true,
            clickpad: self.panel,
            botones: if self.panel { alloc::vec![boton::IZQUIERDO] } else { Vec::new() },
            ..Capacidades::default()
        };
        let mut a = alloc::vec![aparato(
            &self.datos,
            TACTO,
            if self.panel { clase::PANEL } else { clase::PANTALLA },
            tacto
        )];
        if !self.panel {
            let pluma = Capacidades {
                superficie: Some(self.superficie()),
                presion: true,
                inclinacion: true,
                ..Capacidades::default()
            };
            a.push(aparato(&self.datos, PLUMA, clase::LAPIZ, pluma));
        }
        a
    }

    fn informe(&mut self, _t: &mut dyn Transporte, bytes: &[u8], _ahora: Instante, salida: &mut Salida, _cambios: &mut Cambios) {
        // Número, reloj y un tramo.
        if bytes.first() == Some(&self.informe)
            && let Some(tramo) = bytes.get(3..)
        {
            self.tramo(tramo, 0, salida);
        }
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        if self.dedos.olvidar() {
            salida.push((TACTO, Suceso::Contactos { dedos: Vec::new(), reloj_us: None }));
        }
        if self.lapiz.cerca {
            let lapiz = Lapiz { x: self.lapiz.x, y: self.lapiz.y, ..Lapiz::default() };
            self.dar_lapiz(lapiz, salida);
        }
        if self.apretado {
            self.apretado = false;
            salida.push((TACTO, Suceso::Boton { codigo: boton::IZQUIERDO, presionado: false }));
        }
        self.antenas = dft::Antenas::default();
    }

    fn detalle(&self) -> String {
        format!(
            "panel de mapa de calor de {} por {}, {} por {} centésimas de mm",
            self.medidas.columnas, self.medidas.filas, self.medidas.ancho, self.medidas.alto
        )
    }
}
