//! Las órdenes al firmware sobre la red: el papel de cada MACID, las memorias
//! de direcciones y de claves, la tabla de envío de cada estación, las tasas,
//! los acuerdos de agregación, la baliza, el acceso al aire y el ahorro.

use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::familias::wifi::Mac;
use realtek_wifi::Regs;

use crate::chip::{Chip, Parametros};
use crate::ordenes::{CATEGORIA_EXTERNA, CATEGORIA_MAC, Orden, Ordenes};
use crate::transporte::Bus;

/// Qué hace un MACID, como lo numera el firmware.
pub const PAPEL_ESTACION: u32 = 1;
pub const PAPEL_PUNTO: u32 = 2;

pub const PROPIO_CLIENTE: u32 = 0;
pub const PROPIO_PUNTO: u32 = 1;
pub const CLIENTE_DEL_PUNTO: u32 = 2;

pub const RED_NINGUNA: u32 = 0;
pub const RED_INFRAESTRUCTURA: u32 = 2;
pub const RED_PUNTO: u32 = 3;

/// Lo que se hace con un papel.
pub const CREAR: u32 = 0;
pub const QUITAR: u32 = 1;
pub const CAMBIAR: u32 = 2;
/// El firmware se cambió y hay que volver a contarle el papel.
pub const RESTAURAR: u32 = 6;

/// Lo que se sabe de un MACID para el firmware.
#[derive(Clone, Copy)]
pub struct Papel {
    pub macid: u8,
    pub wifi: u32,
    pub propio: u32,
    pub red: u32,
    /// La red admite HE: se atienden sus tramas de disparo.
    pub disparo: bool,
    /// Qué generación es la otra punta: 0 hasta 802.11ac, 1 802.11ax y 2
    /// 802.11be (solo la miran los chips 802.11be).
    pub generacion: u8,
    /// El MAC en que vive: 1 solo para el segundo enlace.
    pub banda: u8,
    /// Lo que se sabe de él si es un enlace de un MLD.
    pub mld: Option<Mld>,
}

/// Lo de un enlace entre MLD que el firmware necesita al unirlo.
#[derive(Clone, Copy)]
pub struct Mld {
    /// El MACID del enlace de la asociación.
    pub principal: u8,
    /// El número del enlace.
    pub enlace: u8,
}

/// Una entrada de la memoria de direcciones con la de la red a la que sigue.
pub struct Direcciones {
    pub indice: u8,
    pub valida: bool,
    /// La propia y la del otro lado (la del punto, si aún no hay estación).
    pub propia: Mac,
    pub otra: Mac,
    pub bssid: Mac,
    pub aid: u16,
    pub color: u8,
    /// (entrada de la memoria de claves, índice de la clave) de cada hueco:
    /// 0 y 1 de pareja, 2 a 4 de grupo, 5 y 6 de integridad.
    pub claves: [Option<(u8, u8)>; 7],
    /// El MAC en que vive.
    pub banda: u8,
    /// Su entrada en la memoria de BSSID.
    pub red_indice: u8,
    /// Entre MLD: la dirección del propio y la del punto, con las que el chip
    /// traduce las de cada enlace.
    pub mld: Option<(Mac, Mac)>,
}

/// La tabla de control de envío de un MACID: los valores y, con las mismas
/// posiciones, qué bits se cambian.
struct Tabla {
    p: [u32; 17],
}

impl Tabla {
    fn nueva(macid: u8) -> Tabla {
        let mut p = [0u32; 17];
        p[0] = u32::from(macid & 0x7f) | 1 << 7;
        Tabla { p }
    }

    fn campo(&mut self, palabra: usize, desde: u32, bits: u32, valor: u32) {
        let mascara = (u32::MAX >> (32 - bits)) << desde;
        if let Some(v) = self.p.get_mut(palabra) {
            *v = *v & !mascara | (valor << desde & mascara);
        }
        if let Some(m) = self.p.get_mut(palabra + 8) {
            *m |= mascara;
        }
    }
}

/// Lo que la tabla de envío sabe de una estación ya asociada.
pub struct Asociada {
    pub macid: u8,
    /// La estación propia unida a un punto (si no, un cliente del punto propio).
    pub es_estacion: bool,
    /// La tasa más baja con la que se piden los RTS.
    pub tasa_minima: u16,
    pub he: bool,
    /// Qué generación es la otra punta, como en [`Papel`], y el AID de la
    /// asociación (solo los miran los chips 802.11be).
    pub generacion: u8,
    pub aid: u16,
    /// El relleno que pide por ancho (20, 40, 80 y 160 MHz).
    pub relleno: [u8; 4],
}

/// Las tasas entre las que el firmware puede elegir para un MACID.
#[derive(Clone, Copy, Default)]
pub struct Tasas {
    pub macid: u8,
    pub modos: u8,
    pub ancho: u8,
    pub mascara: u64,
    pub flujos_menos_uno: u8,
    pub intervalo_corto: bool,
    pub stbc: bool,
    pub ldpc: bool,
    pub dcm: bool,
    pub he: bool,
    /// La estación conforma haces: el firmware elige con qué tasa mandarle los
    /// informes del canal (solo la miran los chips 802.11ax).
    pub haz: bool,
    /// 0: 2,4 GHz, 1: 5 y 2: 6 (solo la miran los chips 802.11be).
    pub banda: u8,
}

/// El canal por el que salen las órdenes al firmware.
pub struct Firmware<'a> {
    pub r: &'a mut Regs<Bus>,
    pub par: &'static Parametros,
    pub ordenes: &'a mut Ordenes,
}

impl Firmware<'_> {
    pub(crate) fn mandar(&mut self, clase: u32, funcion: u32, al_terminar: bool, carga: &[u8]) -> Result<(), Fallo> {
        let orden = Orden { categoria: CATEGORIA_MAC, clase, funcion, acuse_al_terminar: al_terminar };
        self.ordenes.mandar(self.r, self.par, orden, carga)
    }

    pub(crate) fn palabras(&mut self, clase: u32, funcion: u32, al_terminar: bool, palabras: &[u32]) -> Result<(), Fallo> {
        let carga: Vec<u8> = palabras.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.mandar(clase, funcion, al_terminar, &carga)
    }

    /// Detiene o suelta las colas de un MACID.
    pub fn pausar(&mut self, macid: u8, pausa: bool) -> Result<(), Fallo> {
        if self.par.chip.es_be() {
            return self.pausar_be(macid, pausa);
        }
        // Cuatro palabras de pausa y cuatro de qué bits se tocan.
        let mut p = [0u32; 8];
        let (grupo, bit) = (usize::from(macid >> 5) & 3, 1u32 << (macid & 31));
        if let Some(v) = p.get_mut(4 + grupo) {
            *v = bit;
        }
        if let Some(v) = p.get_mut(grupo).filter(|_| pausa) {
            *v = bit;
        }
        self.palabras(0x9, 0x8, false, &p)
    }

    pub fn papel(&mut self, p: &Papel, que: u32) -> Result<(), Fallo> {
        let w = u32::from(p.macid) | p.propio << 8 | que << 10 | p.wifi << 13 | u32::from(p.banda) << 17;
        self.palabras(0x8, 0x4, true, &[w])
    }

    /// Dice si el MACID está unido a su red.
    pub fn unir(&mut self, p: &Papel, unido: bool) -> Result<(), Fallo> {
        let w = u32::from(p.macid)
            | u32::from(!unido) << 8
            | u32::from(p.banda) << 9
            | u32::from(p.disparo) << 12
            | p.red << 24
            | p.wifi << 26
            | p.propio << 30;
        if self.par.chip.es_be() {
            return self.unir_be(p, w);
        }
        self.palabras(0x8, 0x0, true, &[w])
    }

    pub fn direcciones(&mut self, p: &Papel, d: &Direcciones) -> Result<(), Fallo> {
        let dispersa = |m: &Mac| m.iter().fold(0u8, |a, &b| a ^ b);
        let mac4 = |m: &Mac| u32::from_le_bytes([m[0], m[1], m[2], m[3]]);
        let mut w = [0u32; 15];
        // Índice, desplazamiento 0 y 64 bytes. El 8922D tiene campos más
        // anchos.
        let ancha = self.par.chip == Chip::R8922d;
        w[1] = u32::from(d.indice) | 0x40 << if ancha { 24 } else { 16 };
        w[2] = u32::from(d.valida)
            | (p.red & 3) << 1
            | u32::from(d.banda) << 7
            | u32::from(dispersa(&d.propia)) << 16
            | u32::from(dispersa(&d.otra)) << 24;
        w[3] = u32::from(d.red_indice);
        w[4] = mac4(&d.propia);
        w[5] = u32::from_le_bytes([d.propia[4], d.propia[5], d.otra[0], d.otra[1]]);
        w[6] = u32::from_le_bytes([d.otra[2], d.otra[3], d.otra[4], d.otra[5]]);
        w[8] = u32::from(p.macid) | u32::from(p.disparo) << if ancha { 22 } else { 14 };
        // Los huecos de claves van repartidos: dos de pareja, tres de grupo y
        // dos de integridad.
        w[9] = u32::from(d.aid & 0x0fff) | 2 << 16;
        for (i, c) in d.claves.iter().enumerate() {
            let Some((entrada, indice)) = *c else { continue };
            w[9] |= u32::from(indice & 3) << (18 + 2 * i);
            w[10] |= 1 << i;
            let (palabra, byte) = if i < 3 { (10, i + 1) } else { (11, i - 3) };
            if let Some(v) = w.get_mut(palabra) {
                *v |= u32::from(entrada) << (8 * byte);
            }
        }
        // La entrada de la memoria de BSSID, de 8 bytes.
        w[12] = u32::from(d.red_indice) | 0x08 << 16;
        w[13] = 1 | u32::from(d.banda) << 1 | 0x3f << 2
            | u32::from(d.color & 0x3f) << 8
            | u32::from(d.bssid[0]) << 16
            | u32::from(d.bssid[1]) << 24;
        w[14] = u32::from_le_bytes([d.bssid[2], d.bssid[3], d.bssid[4], d.bssid[5]]);
        // Los chips que escriben ellos la cabecera de cifrado necesitan además
        // las claves en la tabla de envío.
        if self.par.chip.es_be() || self.par.chip == Chip::R8852c {
            self.claves_de_envio(d)?;
        }
        self.palabras(0x6, 0x0, true, &w)
    }

    /// La tabla de envío de un MACID recién creado. `cadenas`: las de envío.
    pub fn tabla_inicial(&mut self, macid: u8, cadenas: u8, por_usb: bool, punto: bool) -> Result<(), Fallo> {
        if self.par.chip.es_be() {
            return self.tablas_iniciales_be(macid, por_usb);
        }
        let mut t = Tabla::nueva(macid);
        t.campo(5, 9, 3, 0);
        // Con dos cadenas la segunda va por el segundo camino.
        let dos = cadenas > 1;
        t.campo(6, 16, 4, if dos { 3 } else { 1 });
        for (i, camino) in [0, u32::from(dos), 0, 0].into_iter().enumerate() {
            t.campo(6, 20 + 2 * i as u32, 2, camino);
        }
        t.campo(6, 28, 4, 0);
        // Por USB los informes de la cola de gestión se piden aquí.
        t.campo(1, 21, 1, u32::from(por_usb));
        t.campo(7, 18, 2, 0);
        t.campo(7, 24, 4, 0);
        if punto {
            t.campo(5, 12, 1, 0);
        }
        self.palabras(0x5, 0x2, true, &t.p)
    }

    pub fn tabla_asociada(&mut self, a: &Asociada) -> Result<(), Fallo> {
        if self.par.chip.es_be() {
            return self.tabla_asociada_be(a);
        }
        let mut t = Tabla::nueva(a.macid);
        t.campo(1, 25, 1, 1);
        t.campo(1, 26, 1, 1);
        t.campo(2, 28, 4, u32::from(a.tasa_minima));
        t.campo(2, 11, 1, 0);
        t.campo(3, 6, 1, 0);
        t.campo(7, 17, 1, u32::from(a.es_estacion));
        t.campo(5, 0, 3, 0);
        t.campo(7, 20, 2, u32::from(a.relleno[0]));
        t.campo(7, 22, 2, u32::from(a.relleno[1]));
        t.campo(7, 30, 2, u32::from(a.relleno[2]));
        t.campo(8, 28, 2, u32::from(a.relleno[3]));
        t.campo(6, 13, 1, u32::from(a.he));
        if !a.es_estacion {
            t.campo(5, 12, 1, 0);
        }
        self.palabras(0x5, 0x2, true, &t.p)
    }

    pub fn tasas(&mut self, t: &Tasas) -> Result<(), Fallo> {
        // Todo se manda de una vez (bit 20); el intervalo de guarda de HE se
        // fija en 2x con 0,8 µs.
        let w0 = u32::from(t.modos & 0x1f) << 1
            | u32::from(t.ancho & 3) << 6
            | u32::from(t.macid) << 8
            | u32::from(t.dcm) << 16
            | 1 << 20
            | u32::from(t.intervalo_corto) << 21
            | u32::from(t.ldpc) << 22
            | u32::from(t.stbc) << 23
            | u32::from(t.flujos_menos_uno & 7) << 24
            | if t.he { 3 << 27 } else { 0 };
        let w3 = if t.he { 1 << 11 | 3 << 12 } else { 0 };
        let mut w = [w0, t.mascara as u32, (t.mascara >> 32) as u32 & 0x7fff_ffff, w3];
        if t.haz && !self.par.chip.es_be() {
            // El informe va con el modo de la estación (HE, VHT o HT) y su
            // ancho, al MCS 5 de un flujo.
            let modo: u32 = if t.modos & 1 << 4 != 0 {
                3
            } else if t.modos & 1 << 3 != 0 {
                2
            } else {
                u32::from(t.modos & 1 << 2 != 0)
            };
            w[2] |= 1 << 31;
            w[3] |= 1 << 8 | 5 << 16 | modo << 24 | u32::from(t.ancho & 7) << 29;
        }
        // Los 802.11be añaden una quinta palabra con lo de EHT.
        let eht = self.par.chip.es_be().then(|| Firmware::palabras_de_tasas_be(t, &mut w));
        let carga: Vec<u8> = w.into_iter().chain(eht).flat_map(|v| v.to_le_bytes()).collect();
        let orden = Orden { categoria: CATEGORIA_EXTERNA, clase: 0x1, funcion: 0x0, acuse_al_terminar: false };
        self.ordenes.mandar(self.r, self.par, orden, &carga)
    }

    /// Pone (con `acuerdo` = TID, primera secuencia y ventana) o quita la
    /// entrada con que el chip contesta los bloques de acuse.
    pub fn acuerdo(
        &mut self,
        macid: u8,
        entrada: u8,
        acuerdo: Option<(u8, u16, u16)>,
        mld: bool,
    ) -> Result<(), Fallo> {
        if self.par.chip.es_be() {
            return self.acuerdo_be(macid, entrada, acuerdo, mld);
        }
        let mut w0 = u32::from(macid) << 8 | u32::from(entrada & 3) << 2;
        if let Some((tid, secuencia, ventana)) = acuerdo {
            w0 |= 1 | 1 << 1 | u32::from(tid & 0x0f) << 4 | u32::from(secuencia & 0x0fff) << 20;
            if ventana > 64 {
                w0 |= 4 << 16;
            }
        }
        self.palabras(0xc, 0x0, true, &[w0, 0])
    }

    /// Guarda una entrada de la memoria de claves. Las de 256 bits ocupan
    /// esta y la siguiente.
    pub fn clave(&mut self, entrada: u8, tipo: u8, clave: &[u8]) -> Result<(), Fallo> {
        let larga = clave.len() > 16;
        for (parte, mitad) in clave.chunks(16).take(2).enumerate() {
            let mut bytes = [0u8; 16];
            if let Some(d) = bytes.get_mut(..mitad.len()) {
                d.copy_from_slice(mitad);
            }
            // Entrada y largo (20 bytes), tipo y marca de clave larga.
            let cabeza = [
                u32::from(entrada) + parte as u32 | 20 << 16,
                u32::from(tipo & 0x0f) | u32::from(larga) << 4,
            ];
            let mut carga: Vec<u8> = cabeza.iter().flat_map(|v| v.to_le_bytes()).collect();
            carga.extend_from_slice(&bytes);
            let r = self.mandar(0xa, 0x1, false, &carga);
            bytes.fill(0);
            carga.fill(0);
            core::hint::black_box((&bytes, &carga));
            r?;
        }
        Ok(())
    }

    /// La baliza que el firmware emite en cada intervalo. `tim` es dónde empieza
    /// el elemento TIM, contado desde el final de la cabecera.
    pub fn baliza(&mut self, puerto: u8, macid: u8, tasa: u16, tim: usize, trama: &[u8]) -> Result<(), Fallo> {
        if self.par.chip.es_be() {
            return self.baliza_be(puerto, macid, tasa, tim, trama);
        }
        let w0 = u32::from(puerto) | ((tim as u32 & 0x7f) | 0x80) << 24;
        // El chip numera las balizas.
        let w1 = u32::from(macid) | 1 << 8 | 1 << 10 | u32::from(tasa & 0x1ff) << 12;
        let mut carga: Vec<u8> = [w0, w1, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        carga.extend_from_slice(trama);
        self.mandar(0x5, 0x5, true, &carga)
    }

    /// Los parámetros de acceso al aire de una categoría.
    pub fn acceso(&mut self, mac: u8, cola: u8, valor: u32) -> Result<(), Fallo> {
        self.palabras(0x9, 0xf, true, &[u32::from(mac & 1) << 3 | u32::from(cola & 3) << 5, valor, 0])
    }

    /// Deja en el firmware una trama que manda por su cuenta.
    pub fn guardar_trama(&mut self, numero: u8, trama: &[u8]) -> Result<(), Fallo> {
        let w = u32::from(numero) | (trama.len() as u32) << 16;
        let mut carga = w.to_le_bytes().to_vec();
        carga.extend_from_slice(trama);
        self.mandar(0x9, 0x1, true, &carga)
    }

    pub fn olvidar_trama(&mut self, numero: u8) -> Result<(), Fallo> {
        self.palabras(0x9, 0x1, true, &[u32::from(numero) | 1 << 8])
    }

    /// Dice qué tramas guardadas usa un MACID: `PS-Poll`, nula y nula con QoS.
    pub fn tramas_de(&mut self, macid: u8, pspoll: u8, nula: u8, nula_qos: u8) -> Result<(), Fallo> {
        // Sin respuesta de sondeo ni CTS propios (0xff).
        let w0 = u32::from(macid) | 0xff << 8 | u32::from(pspoll) << 16 | u32::from(nula) << 24;
        let w1 = u16::from_le_bytes([nula_qos, 0xff]);
        let mut carga = w0.to_le_bytes().to_vec();
        carga.extend_from_slice(&w1.to_le_bytes());
        self.mandar(0x0, 0x1, true, &carga)
    }

    /// Entra al ahorro (el firmware avisa al punto y despierta en las balizas) o
    /// sale de él.
    pub fn ahorro(&mut self, macid: u8, dormir: bool) -> Result<(), Fallo> {
        // Modo, RLBM 1, PS inteligente 1, despertar en cada intervalo y el
        // último estado pedido a la potencia.
        let w0 = u32::from(macid) | u32::from(dormir) << 8 | 1 << 16 | 1 << 20 | 1 << 24;
        let rpwm: u32 = if dormir { 0x0 } else { 0x6 };
        // Ni los 802.11be ni el firmware que confirma por registros piden el
        // aviso de cumplido al salir.
        let confirmar = !dormir && self.ordenes.confirma_ahorro;
        let avisar = !dormir && !self.par.chip.es_be() && !confirmar;
        self.palabras(0x2, 0x0, avisar, &[w0, rpwm << 8])?;
        if confirmar {
            self.ordenes.confirmar_despertar(self.r, self.par.chip, macid)?;
        }
        Ok(())
    }
}
