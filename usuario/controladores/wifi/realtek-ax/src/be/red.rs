//! Las órdenes sobre la red en los 802.11be: las que cambian de formato o de
//! número respecto a los 802.11ax. El resto son las mismas de [`crate::red`].

use alloc::vec::Vec;

use controlador::fallo::Fallo;

use crate::red::{Asociada, Direcciones, Firmware, Papel, Tasas};

/// Las clases de orden.
const GENERAL: u32 = 0x9;
const INTERCAMBIO: u32 = 0x5;
const RED: u32 = 0x8;
const ACUERDOS: u32 = 0xc;

/// La marca «escribir» de las tablas por MACID.
fn entrada(macid: u8) -> u32 {
    u32::from(macid & 0x7f) | 1 << 7
}

/// Las tablas por MACID van como valores seguidos de las máscaras de lo que se
/// cambia: `filas` da (palabra, valor, máscara).
fn tabla(macid: u8, palabras: usize, filas: &[(usize, u32, u32)]) -> Vec<u32> {
    let mut p = alloc::vec![0u32; 1 + 2 * palabras];
    if let Some(v) = p.first_mut() {
        *v = entrada(macid);
    }
    for &(i, valor, mascara) in filas {
        if let Some(v) = p.get_mut(1 + i) {
            *v = valor & mascara;
        }
        if let Some(m) = p.get_mut(1 + palabras + i) {
            *m = mascara;
        }
    }
    p
}

impl Firmware<'_> {
    /// La pausa de un MACID lleva además su sueño: pausa, máscara, sueño y
    /// máscara para los 128 primeros, y sitio para otros tres grupos.
    pub(crate) fn pausar_be(&mut self, macid: u8, pausa: bool) -> Result<(), Fallo> {
        let mut p = [0u32; 64];
        let (grupo, bit) = (usize::from(macid >> 5) & 3, 1u32 << (macid & 31));
        for (desde, poner) in [(0, pausa), (4, true), (8, pausa), (12, true)] {
            if let Some(v) = p.get_mut(desde + grupo).filter(|_| poner) {
                *v = bit;
            }
        }
        self.palabras(GENERAL, 0x28, false, &p)
    }

    /// La unión lleva detrás qué clase de estación es y su MACID principal.
    pub(crate) fn unir_be(&mut self, p: &Papel, palabra0: u32) -> Result<(), Fallo> {
        // El modo de enlace único (MLSR) y los plazos de 256 µs que se mandan
        // por defecto; entre MLD, además el MACID principal, el número del
        // enlace y que los que no son el principal empiezan dormidos.
        let mld = p.mld.map_or(u32::from(p.macid) << 4, |m| {
            1 << 3 | u32::from(m.principal) << 4 | u32::from(m.principal != p.macid) << 15 | u32::from(m.enlace & 0xf) << 25
        });
        let w1 = u32::from(p.generacion) | mld | 1 << 12 | 4 << 16 | 5 << 19;
        self.palabras(RED, 0x0, true, &[palabra0, w1, 0])
    }

    /// Las claves de cada MACID, para enviar: qué entradas de la memoria de
    /// claves usa y con qué índice va cada una.
    pub(crate) fn claves_de_envio(&mut self, d: &Direcciones) -> Result<(), Fallo> {
        let mut indices = 0u32;
        let mut validas = 0u32;
        let mut entradas = [0u32; 7];
        for (i, (c, donde)) in d.claves.iter().zip(entradas.iter_mut()).enumerate() {
            let Some((entrada, indice)) = *c else { continue };
            indices |= u32::from(indice & 3) << (18 + 2 * i);
            validas |= 1 << i;
            *donde = u32::from(entrada);
        }
        let [e0, e1, e2, e3, e4, e5, e6] = entradas;
        const INDICES: u32 = 0xfffc_0000;
        if self.par.chip.es_be() {
            let mut filas = alloc::vec![
                // Si es de multienlace.
                (2, u32::from(d.mld.is_some()) << 31, 1 << 31),
                (4, indices, INDICES),
                (5, validas << 8 | e0 << 24, 0xffff_ff00),
                (6, e1 | e2 << 8 | e3 << 16 | e4 << 24, u32::MAX),
                (7, e5 | e6 << 8, 0x0000_ffff),
            ];
            // La propia, la del punto y la de la red (la misma), seguidas.
            if let Some((propia, punto)) = d.mld {
                let mut b = [0u8; 20];
                for (destino, v) in b.iter_mut().zip(propia.iter().chain(&punto).chain(&punto)) {
                    *destino = *v;
                }
                for (palabra, v) in (8..).zip(b.chunks_exact(4)) {
                    let mascara = if palabra == 12 { 0x0000_ffff } else { u32::MAX };
                    filas.push((palabra, u32::from_le_bytes([v[0], v[1], v[2], v[3]]), mascara));
                }
            }
            let p = tabla(d.indice, 16, &filas);
            self.palabras(INTERCAMBIO, 0xc, false, &p)
        } else {
            let filas = [
                (4, indices, INDICES),
                (5, validas | e0 << 8 | e1 << 16 | e2 << 24, u32::MAX),
                (6, e3 | e4 << 8 | e5 << 16 | e6 << 24, u32::MAX),
            ];
            let p = tabla(d.indice, 8, &filas);
            self.palabras(INTERCAMBIO, 0x9, false, &p)
        }
    }

    /// Las dos tablas de un MACID recién creado: la de control de envío y la de
    /// datos, entera a cero.
    pub(crate) fn tablas_iniciales_be(&mut self, macid: u8, por_usb: bool) -> Result<(), Fallo> {
        let todo = u32::MAX;
        // Tasa OFDM de 6 Mbit/s, sus reintentos y la de respuesta (0x0b); la
        // máscara de cada palabra son los campos que existen en ella.
        let filas = [
            (0, 4 | u32::from(por_usb) << 21, 0xfff7_ffff),
            (1, 4 | 0x0a << 16 | 4 << 28, todo),
            (2, 0, todo),
            (3, 0, todo),
            (4, 0xffff << 16, 0xffff_dfff),
            // Relleno de 16 µs en los cinco anchos.
            (5, 0x2aa, 0xffff_7fff),
            (6, 0x0b << 12, 0x80ff_ffff),
            (7, 1 | 1 << 3 | 1 << 8 | 1 << 15 | 0x0b << 16, 0xefff_efff),
            (8, 0, 0x0000_ffff),
            (14, 0, todo),
            (15, 0, 0x0fff_ffff),
        ];
        let p = tabla(macid, 16, &filas);
        self.palabras(INTERCAMBIO, 0x11, true, &p)?;
        let mascaras = [
            todo, todo, todo, todo, 0xffff_ffe0, 0xffff_ff0f, todo, todo, todo, todo, todo, todo, 0x0000_ffff,
        ];
        let filas: Vec<(usize, u32, u32)> = mascaras.into_iter().enumerate().map(|(i, m)| (i, 0, m)).collect();
        let p = tabla(macid, 16, &filas);
        self.palabras(INTERCAMBIO, 0xc, false, &p)
    }

    pub(crate) fn tabla_asociada_be(&mut self, a: &Asociada) -> Result<(), Fallo> {
        let mut pads = 0u32;
        // El relleno por ancho (20 a 160 MHz; el de 320 queda como el de 160).
        for (i, &r) in a.relleno.iter().chain(a.relleno.last()).enumerate() {
            pads |= u32::from(r & 3) << (2 * i);
        }
        let eht = a.generacion >= 2;
        let filas = [
            // Sin subir ni bajar de tasa por su cuenta.
            (0, 1 << 25 | 1 << 26, 1 << 25 | 1 << 26),
            (1, u32::from(a.tasa_minima) << 28, 0xf000_0000),
            (2, 0, 1 << 6),
            (3, 0, 1 << 30),
            // Puerto 0, sin modulación DCM como punto y, en EHT, los ocho
            // subcanales de 20 MHz activos.
            (
                4,
                if eht { 0xffff_0000 } else { 0 },
                0x7 | if a.es_estacion { 0 } else { 1 << 8 } | if eht { 0xffff_0000 } else { 0 },
            ),
            (5, pads, 0x3ff),
            (6, u32::from(a.aid & 0x0fff) | u32::from(a.es_estacion) << 31, 0x8000_0fff),
            (8, u32::from(a.generacion >= 1) << 1, 1 << 1),
        ];
        let p = tabla(a.macid, 16, &filas);
        self.palabras(INTERCAMBIO, 0x11, true, &p)
    }

    /// El tamaño del mapa de acuses que usa el envío agregado.
    pub fn agregado_de(&mut self, macid: u8, ventana: u16) -> Result<(), Fallo> {
        if !self.par.chip.es_be() {
            return Ok(());
        }
        let mapa: u32 = match ventana {
            0..=32 => 3,
            33..=64 => 0,
            65..=128 => 1,
            129..=256 => 2,
            257..=512 => 4,
            _ => 5,
        };
        let p = tabla(macid, 16, &[(3, mapa << 12, 0x7 << 12)]);
        self.palabras(INTERCAMBIO, 0x11, false, &p)
    }

    pub(crate) fn baliza_be(&mut self, puerto: u8, macid: u8, tasa: u16, tim: usize, trama: &[u8]) -> Result<(), Fallo> {
        let mut cabeza = [0u32; 30];
        if let [w0, w1, ..] = &mut cabeza {
            *w0 = u32::from(puerto) | ((tim as u32 & 0x7f) | 0x80) << 24;
            // El chip numera las balizas.
            *w1 = u32::from(macid) | 1 << 8 | 1 << 10 | u32::from(tasa & 0x1ff) << 12;
        }
        let mut carga: Vec<u8> = cabeza.iter().flat_map(|v| v.to_le_bytes()).collect();
        carga.extend_from_slice(trama);
        self.mandar(INTERCAMBIO, 0xd, true, &carga)
    }

    /// Las tasas de los 802.11be llevan la banda y, aparte, las de EHT.
    pub(crate) fn palabras_de_tasas_be(t: &Tasas, w: &mut [u32; 4]) -> u32 {
        if let Some(w3) = w.get_mut(3) {
            *w3 |= u32::from(t.banda & 3) << 29;
        }
        u32::from(t.modos & 0x7f) | u32::from(t.ancho & 7) << 8
    }

    /// Pone o quita una entrada fija de acuses de bloque; las ocho primeras son
    /// de las que el chip crea solo.
    pub(crate) fn acuerdo_be(
        &mut self,
        macid: u8,
        lugar: u8,
        acuerdo: Option<(u8, u16, u16)>,
        mld: bool,
    ) -> Result<(), Fallo> {
        let mut w0 = 1 << 1 | u32::from(macid) << 8;
        if let Some((tid, secuencia, ventana)) = acuerdo {
            let mapa: u32 = match ventana {
                0..=64 => 0,
                65..=256 => 4,
                257..=512 => 8,
                _ => 10,
            };
            w0 |= 1 | u32::from(tid & 0x0f) << 4 | mapa << 16 | u32::from(secuencia & 0x0fff) << 20;
        }
        // Fija, su banda (la del MACID del segundo enlace es la 1) y si es
        // entre MLD.
        let banda = u32::from(mld && macid != 0);
        let w1 = 1 << 8 | banda << 9 | u32::from(mld) << 10 | (8 + u32::from(lugar)) << 24;
        self.palabras(ACUERDOS, 0x1, true, &[w0, w1])
    }

    /// Lo que se le dice una vez al firmware sobre la memoria de acuses: cuántos
    /// usuarios tiene cada MAC y desde dónde.
    pub fn preparar_acuses(&mut self) -> Result<(), Fallo> {
        self.palabras(ACUERDOS, 0x2, true, &[1])?;
        self.palabras(ACUERDOS, 0x2, true, &[1 | 4 << 12 | 1 << 24])
    }
}
