//! Las calibraciones de radio de los 802.11be las hace el firmware: se le pide
//! cada una con una orden y se espera su aviso de que terminó.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Con, Fallo};
use realtek_wifi::{Regs, Via};

use super::{d, phy};
use crate::anillos::Entrega;
use crate::archivo::Archivo;
use crate::chip::{Chip, Parametros};
use crate::efuse::Fabrica;
use crate::ordenes::{CATEGORIA_EXTERNA, Orden, Ordenes};
use crate::recepcion::{C2H, paquetes_be};
use crate::sintonia::Sintonia;
use crate::transporte::Bus;
use crate::tssi::{filas_de_deriva, grupo_cck, grupos_ofdm, grupos_ofdm_6};

/// El elemento del archivo de firmware con la deriva térmica.
const ELEMENTO_DERIVA: u32 = 18;
/// Las órdenes de calibración y los avisos de la radio.
const CLASE_CALIBRAR: u32 = 0xb;
const CLASE_AVISAR: u32 = 0xa;
const HECHO: u8 = 1;
/// El primer firmware con el formato de aviso previo que se manda aquí, y el
/// primero que ya no lo necesita.
pub const VERSION_MINIMA: u32 = 0x0023_3100;
const VERSION_SIN_AVISO: u32 = 0x0023_5400;

/// Lo que llegó mientras se esperaba una calibración, para atenderlo después.
#[derive(Default)]
pub struct Apartados {
    pub bloques: Vec<Vec<u8>>,
    pub entregas: Vec<Entrega>,
}

/// Lo que hace falta para pedir calibraciones.
pub struct Calibrador<'a> {
    pub par: &'static Parametros,
    pub ordenes: &'a mut Ordenes,
    pub apartados: &'a mut Apartados,
    /// La versión del firmware en marcha.
    pub version: u32,
    pub corte: u8,
    /// Con las dos bandas base en uso: la que se calibra y el canal de cada
    /// una. Cada una tiene su cadena (la 0 con la A y la 1 con la B).
    pub enlaces: Option<(u8, [Sintonia; 2])>,
    /// La variante analógica y su corte; solo el 8922D los manda.
    pub silicio: Option<(u16, u8)>,
}

/// El registro de canal de la radio, como se escribe en ella.
fn registro_de_canal(s: &Sintonia) -> u32 {
    let banda = if s.seis {
        0x3 << 16
    } else if s.cinco {
        0x1 << 16 | 0x1 << 8
    } else {
        0
    };
    u32::from(s.central) | u32::from(s.ancho) << 10 | banda
}

impl Calibrador<'_> {
    fn mandar(&mut self, r: &mut Regs<Bus>, clase: u32, funcion: u32, carga: &[u8]) -> Result<(), Fallo> {
        let orden = Orden { categoria: CATEGORIA_EXTERNA, clase, funcion, acuse_al_terminar: false };
        self.ordenes.mandar(r, self.par, orden, carga)
    }

    /// Manda una calibración y espera a que el firmware diga cómo acabó.
    fn pedir(&mut self, r: &mut Regs<Bus>, funcion: u32, carga: &[u8], ms: u64, que: &str) -> Result<(), Fallo> {
        self.mandar(r, CLASE_CALIBRAR, funcion, carga)?;
        let mut nuevos = Vec::new();
        let mut estado = None;
        // Plazo holgado: el triple de lo que suele tardar, y cuatro veces más
        // por USB.
        let usb = r.via() == Via::Usb;
        let mut queda = ms * if usb { 120 } else { 30 };
        while estado.is_none() && queda > 0 {
            r.bus.recibir(&mut nuevos, &mut self.apartados.entregas)?;
            for bloque in nuevos.drain(..) {
                // El aviso es un C2H de la categoría externa, clase 9,
                // función 0, con el resultado tras su cabecera de ocho bytes.
                let aviso = paquetes_be(&bloque, usb)
                    .filter(|p| p.tipo == C2H && p.datos.first() == Some(&0x26) && p.datos.get(1) == Some(&0))
                    .find_map(|p| p.datos.get(8).copied());
                if aviso.is_some() {
                    estado = aviso;
                }
                // Por USB el bloque puede traer además tramas; el aviso en sí
                // no le interesa a nadie más.
                if usb || aviso.is_none() {
                    self.apartados.bloques.push(bloque);
                }
            }
            if estado.is_none() {
                espera::pausa_us(100);
                queda -= 1;
            }
        }
        match estado {
            Some(HECHO) => Ok(()),
            Some(v) => Err(Fallo::protocolo(format!("la calibración {que} acabó con el estado {v}"))),
            None => Err(Fallo::nuevo(Causa::PlazoVencido, format!("el firmware no avisó del fin de la calibración {que}"))),
        }
    }

    /// La banda base que se calibra y sus cadenas (bit 0 la A, bit 1 la B).
    fn donde(&self) -> (u8, u8) {
        self.enlaces.map_or((0, 3), |(banda, _)| (banda, 1 << banda))
    }

    fn es_8922d(&self) -> bool {
        self.par.chip == Chip::R8922d
    }

    /// Le cuenta al firmware en qué canal va a calibrar la banda base
    /// `banda_base`, y en qué canal está cada cadena. Sus resultados van
    /// siempre al primer juego de tablas.
    fn avisar_canal(&mut self, r: &mut Regs<Bus>, s: &Sintonia, banda_base: u8) -> Result<(), Fallo> {
        if self.version < VERSION_MINIMA {
            return Err(Fallo::nuevo(Causa::NoSoportado, "el firmware es anterior al 0.35.49"));
        }
        // El modo: las dos cadenas en la primera banda base o una en cada una.
        let (canales, modo, partidas) = match self.enlaces {
            Some((_, canales)) => (canales, 0x1011u32, 1u32),
            None => ([*s, *s], 0x1002, 0),
        };
        let banda = |x: &Sintonia| if x.seis { 2u32 } else { u32::from(x.cinco) };
        if self.version < VERSION_SIN_AVISO {
            let mut p = [0u32; 21];
            // Por cadena, tres juegos de (canal) y tres de (banda); después el
            // modo, lo puesto en cada una, la banda base y si van partidas.
            for (cadena, c) in canales.iter().enumerate() {
                p[cadena * 3] = u32::from(c.central);
                p[6 + cadena * 3] = banda(c);
                p[13 + cadena] = u32::from(c.central);
                p[15 + cadena] = banda(c);
                p[19 + cadena] = u32::from(c.ancho);
            }
            p[12] = modo;
            p[17] = u32::from(banda_base);
            p[18] = partidas;
            let carga: Vec<u8> = p.iter().flat_map(|v| v.to_le_bytes()).collect();
            self.pedir(r, 0x8, &carga, 5, "de aviso previo")?;
        }
        let rf18 = registro_de_canal(s);
        let [a, b] = canales.map(|c| registro_de_canal(&c));
        // Antes: tres juegos por cadena y el puesto en cada una. Después:
        // los juegos compartidos, el de cada cadena, el modo, si van partidas
        // y, detrás, la banda base y el juego que usa.
        let nuevo = self.version >= VERSION_SIN_AVISO;
        let v: &[u32] = if nuevo {
            &[rf18, 0, 0, a, b, modo, partidas]
        } else {
            &[a, b, 0, 0, 0, 0, a, b, modo]
        };
        let mut carga: Vec<u8> = v.iter().flat_map(|v| v.to_le_bytes()).collect();
        if nuevo {
            carga.extend_from_slice(&[banda_base, 0]);
        }
        if let Some((variante, corte)) = self.silicio {
            carga.extend_from_slice(&[0, 0]);
            carga.extend_from_slice(&u32::from(variante).to_le_bytes());
            carga.extend_from_slice(&[corte, 0, 0, 0]);
        }
        self.mandar(r, CLASE_AVISAR, 0xf, &carga)
    }

    /// Solo le dice al firmware en qué canal está la radio, como necesita uno
    /// recién cambiado que no va a calibrar.
    pub fn avisar_previo(&mut self, r: &mut Regs<Bus>, s: &Sintonia) -> Result<(), Fallo> {
        self.avisar_canal(r, s, 0)
    }

    /// Las que se hacen una vez al encender: los convertidores y la continua de
    /// recepción.
    pub fn al_encender(&mut self, r: &mut Regs<Bus>, s: &Sintonia) -> Result<(), Fallo> {
        const CONVERTIDORES: (u32, &str) = (0x5, "de los convertidores");
        if self.es_8922d() {
            // Primero la continua, en las dos bandas base, y los
            // convertidores una vez.
            for banda_base in 0..2 {
                self.avisar_canal(r, s, banda_base)?;
                self.continua_de_recepcion(r, s, banda_base, false, 128)?;
                if banda_base == 0 {
                    self.pedir(r, CONVERTIDORES.0, &[3, 0, 0], 58, CONVERTIDORES.1)?;
                }
            }
            return Ok(());
        }
        self.avisar_canal(r, s, 0)?;
        self.pedir(r, CONVERTIDORES.0, &[3, 0, 0], 58, CONVERTIDORES.1)?;
        self.continua_de_recepcion(r, s, 0, false, 128)
    }

    fn continua_de_recepcion(
        &mut self,
        r: &mut Regs<Bus>,
        s: &Sintonia,
        banda_base: u8,
        del_canal: bool,
        ms: u64,
    ) -> Result<(), Fallo> {
        let banda = if s.seis { 2 } else { u8::from(s.cinco) };
        let cadenas = self.donde().1;
        let mut p = [8, banda_base, 0, cadenas, banda, s.ancho, s.central, 0, u8::from(del_canal)];
        // Los firmware viejos no llevan el último dato.
        let largo = if self.version < 0x0023_2a00 { 8 } else { 9 };
        p[0] = largo as u8;
        self.pedir(r, 0x6, p.get(..largo).unwrap_or(&p), ms, "de la continua de recepción")
    }

    /// Las del canal puesto: ganancia de envío, desequilibrio I/Q, lazo de
    /// potencia, predistorsión y continua.
    pub fn en_el_canal(
        &mut self,
        r: &mut Regs<Bus>,
        s: &Sintonia,
        lazo: &mut Lazo,
    ) -> Result<(), Fallo> {
        if self.es_8922d() {
            d::phy::compensaciones(r, true, &mut lazo.sin_compensar)?;
        }
        // Las colas del MAC de la banda base que se calibra.
        let colas = 0x1_0398 + 0x4000 * u32::from(self.donde().0);
        let abiertas = r.l32(colas);
        r.e32(colas, abiertas & !0x3_ffff);
        let hecho = self.calibrar(r, s, lazo);
        r.e32(colas, abiertas);
        hecho?;
        r.comprobar("calibrar el canal")
    }

    fn calibrar(&mut self, r: &mut Regs<Bus>, s: &Sintonia, lazo: &Lazo) -> Result<(), Fallo> {
        // Las dos cadenas fuera del modo de envío.
        let ds = self.es_8922d();
        let (phy, cadenas) = self.donde();
        for cadena in (0..2).filter(|c| cadenas & 1 << c != 0) {
            let mut modo = 2;
            espera::hasta(5_000, || {
                let leer = if ds { d::phy::rf_leer } else { phy::rf_leer };
                modo = leer(r, cadena, 0x00, 0xf_0000).unwrap_or(2);
                modo != 2
            });
        }
        let banda = if s.seis { 2 } else { u8::from(s.cinco) };
        self.avisar_canal(r, s, phy)?;
        let comun = [8, 2, phy, cadenas, banda, s.ancho, s.central, self.corte];
        self.pedir(r, 0x4, &comun, 54, "de la ganancia de envío")?;
        if ds {
            let envio = [10, 0, 1, 1, 3, banda, s.ancho, s.central, 0, 0];
            self.pedir(r, 0xc, &envio, 45, "del desequilibrio I/Q de envío")?;
        }
        let iq = [8, 0, phy, cadenas, banda, s.ancho, s.central, self.corte];
        self.pedir(r, 0x1, &iq, 84, "del desequilibrio I/Q")?;
        self.pedir(r, 0x0, &lazo.orden(s, false, self.corte, phy, ds), 20, "del lazo de potencia")?;
        if ds {
            let intermodulacion = [11, 0, 0, 0, 0, 0, 3, banda, s.ancho, s.central, 0];
            self.pedir(r, 0xe, &intermodulacion, 44, "de la intermodulación de tercer orden")?;
        }
        let dpd = [8, phy, 1, cadenas, banda, s.ancho, s.central, 0];
        self.pedir(r, 0x3, &dpd, 34, "de la predistorsión")?;
        self.continua_de_recepcion(r, s, phy, true, 32)
    }

    /// El ajuste rápido del lazo al recorrer otra banda. El 8922D quita las
    /// correcciones del canal mientras recorre.
    pub fn al_recorrer(&mut self, r: &mut Regs<Bus>, s: &Sintonia, lazo: &mut Lazo) -> Result<(), Fallo> {
        if self.es_8922d() {
            return d::phy::compensaciones(r, false, &mut lazo.sin_compensar);
        }
        let (phy, _) = self.donde();
        self.pedir(r, 0x0, &lazo.orden(s, true, self.corte, phy, false), 6, "del lazo de potencia al recorrer")
            .con("ajustar la potencia en la banda nueva")
    }
}

/// Lo de cada unidad y cada placa que el firmware necesita para su lazo de
/// potencia.
pub struct Lazo {
    cck: [[i8; 6]; 2],
    ofdm: [[i8; 19]; 2],
    ofdm_6: [[i8; 32]; 2],
    termica: [u8; 2],
    rfe: u8,
    deriva: [[[i8; 30]; 4]; 16],
    /// Las correcciones de envío del 8922D mientras están quitadas.
    sin_compensar: Option<[u32; 2]>,
}

impl Lazo {
    /// `None` si el archivo no trae la deriva térmica de las dos cadenas.
    pub fn nuevo(archivo: &Archivo, fabrica: &Fabrica) -> Option<Lazo> {
        let (_, cabecera, contenido) = archivo.con_cabecera(ELEMENTO_DERIVA)?;
        let mapa = cabecera.get(24..28).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)?;
        if mapa & 0x0ff0 != 0x0ff0 {
            return None;
        }
        let ajuste = |cadena: usize, desde: usize| {
            fabrica.tssi.get(cadena).and_then(|f| f.get(desde..)).unwrap_or(&[])
        };
        let mut lazo = Lazo {
            cck: [[0; 6]; 2],
            ofdm: [[0; 19]; 2],
            ofdm_6: [[0; 32]; 2],
            termica: fabrica.termica,
            rfe: fabrica.rfe,
            deriva: filas_de_deriva(mapa, contenido),
            sin_compensar: None,
        };
        for cadena in 0..2 {
            for (v, &b) in lazo.cck[cadena].iter_mut().zip(ajuste(cadena, 0)) {
                *v = b as i8;
            }
            for (v, &b) in lazo.ofdm[cadena].iter_mut().zip(ajuste(cadena, 6)) {
                *v = b as i8;
            }
            for (v, &b) in lazo.ofdm_6[cadena].iter_mut().zip(fabrica.tssi_6.get(cadena).map_or(&[][..], |f| &f[..])) {
                *v = b as i8;
            }
        }
        Some(lazo)
    }

    /// La orden del lazo: los ajustes de fábrica del canal y las tablas de
    /// cuánto cambia la potencia con la temperatura.
    /// El 8922D pone sus ajustes en otros campos, no usa el envío por la
    /// radio y quiere la deriva con el signo cambiado.
    fn orden(&self, s: &Sintonia, al_recorrer: bool, corte: u8, phy: u8, ds: bool) -> Vec<u8> {
        const LARGO: usize = 300;
        let mut p = alloc::vec![0u8; LARGO];
        let banda = if s.seis { 2 } else { u8::from(s.cinco) };
        let cabecera =
            [LARGO as u8, (LARGO >> 8) as u8, phy, s.central, s.ancho, banda, u8::from(!ds), corte];
        for (d, v) in p.iter_mut().zip(cabecera) {
            *d = v;
        }
        let mut poner = |d: usize, v: u8| {
            if let Some(h) = p.get_mut(d) {
                *h = v;
            }
        };
        for cadena in 0..2 {
            let cck = self.cck[cadena].get(grupo_cck(s.central)).copied().unwrap_or(0);
            let ofdm = if s.seis {
                let (a, b) = grupos_ofdm_6(s.central);
                let de = |g: usize| i16::from(self.ofdm_6[cadena].get(g).copied().unwrap_or(0));
                ((de(a) + de(b)) / 2) as i8
            } else {
                let (a, b) = grupos_ofdm(s.central);
                let de = |g: usize| i16::from(self.ofdm[cadena].get(g).copied().unwrap_or(0));
                ((de(a) + de(b)) / 2) as i8
            };
            let (cck, ofdm) = (cck as u8, ofdm as u8);
            // CCK y OFDM: el 8922D los quiere en el campo común; el 8922A,
            // en los de cada ancho (20 y 40 MHz en CCK, 20 a 320 en OFDM). Los
            // dos, además, en el de su valor de fábrica.
            let (de_cck, de_ofdm): (&[usize], &[usize]) =
                if ds { (&[8, 14], &[16, 28]) } else { (&[10, 12, 14], &[18, 20, 22, 24, 26, 28]) };
            for &d in de_cck {
                poner(d + cadena, cck);
            }
            for &d in de_ofdm {
                poner(d + cadena, ofdm);
            }
        }
        // La deriva: en el archivo van por banda, cadena y sentido.
        let tramo = if s.seis {
            usize::from(s.central.saturating_sub(1) / 64).min(3)
        } else if !s.cinco || s.central <= 64 {
            0
        } else if s.central <= 144 {
            1
        } else {
            2
        };
        for cadena in 0..2 {
            // Tipos (subida, bajada) de la primera cadena; la segunda, dos menos.
            let primero = if s.seis {
                3
            } else if s.cinco {
                7
            } else {
                11
            };
            let sube = primero - 2 * cadena;
            let fila = |tipo: usize| self.deriva.get(tipo).and_then(|t| t.get(tramo)).copied().unwrap_or([0; 30]);
            let (arriba, abajo) = (fila(sube), fila(sube - 1));
            let grabada = self.termica.get(cadena).copied().unwrap_or(0xff);
            poner(40 + cadena, if grabada == 0xff { 0x38 } else { grabada });
            if grabada == 0xff {
                continue;
            }
            // 64 posiciones de calentamiento y 64 de enfriamiento (del final
            // hacia atrás), de cuatro en cuatro con el orden invertido.
            let mut tabla = [0i8; 128];
            for (j, v) in tabla.iter_mut().enumerate() {
                *v = if j < 64 {
                    arriba[j.min(29)]
                } else {
                    abajo[(128 - j).min(29)].wrapping_neg()
                };
                if ds {
                    *v = v.wrapping_neg();
                }
            }
            for (i, grupo) in tabla.chunks_exact(4).enumerate() {
                for (k, &v) in grupo.iter().rev().enumerate() {
                    poner(42 + cadena * 128 + i * 4 + k, v as u8);
                }
            }
        }
        poner(298, u8::from(al_recorrer));
        poner(299, self.rfe);
        p
    }
}
