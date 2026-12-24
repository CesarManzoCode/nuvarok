//! El diario jbd2: reproducirlo al montar si quedó pendiente y llevar por él
//! los metadatos al escribir.
//!
//! # Formato (todo big-endian)
//!
//! Bloque 0 del archivo del diario: superbloque del diario (firma
//! `0xC03B3998`, tipo 3 o 4, tamaño de bloque, largo, primer bloque del
//! registro, secuencia esperada, inicio del registro —cero si está vacío—,
//! características y UUID). Desde `s_first` está el registro: transacciones
//! seguidas, cada una con bloques de **revocación** (tipo 5), uno o más bloques
//! **descriptores** (tipo 1, con una etiqueta por bloque de datos que sigue) y
//! un bloque de **confirmación** (tipo 2). Una transacción vale solo si su
//! confirmación está completa.
//!
//! Todas las variantes de etiqueta: 8 y 12 bytes (sin y con 64 bits), 10 y 14
//! (suma v2) y 16 (suma v3); suma del descriptor, de la confirmación, de la
//! revocación y de cada bloque de datos en v2 y v3; bloques «escapados» (cuyo
//! primer entero coincide con la firma).
//!
//! # Cómo escribe esta pieza
//!
//! Cada confirmación escribe los datos y la transacción completa al final del registro,
//! pide al aparato `vaciar`, escribe el bloque de confirmación y vuelve a
//! `vaciar`; recién entonces escribe los bloques en su lugar definitivo, sin
//! prisa (`escribir_despues`): lo confirmado ya no se pierde. Solo cuando el
//! registro se llena o se desmonta se hace un *punto de control*: `asentar` para
//! que lo escrito en su lugar esté en el medio y marcar el diario vacío. En un
//! medio lento lo caro es esto último, porque son bloques salteados (E-276). El registro no da la vuelta nunca: después
//! de un punto de control vuelve a empezar en `s_first`.
//!
//! # Errores de reproducción
//!
//! La reproducción comprueba todo antes de escribir una sola vez en el
//! volumen: si un bloque de datos del registro no cuadra con su suma, se
//! informa qué bloque del registro, la secuencia y las sumas esperada y
//! hallada, y no se escribe nada sobre el volumen (D-035).

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use alloc::collections::BTreeMap;
use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::formato::*;
use crate::volumen::{R, Volumen};

pub(crate) const MAGIA_DIARIO: u32 = 0xC03B_3998;
pub(crate) const TIPO_DESCRIPTOR: u32 = 1;
pub(crate) const TIPO_CONFIRMACION: u32 = 2;
pub(crate) const TIPO_SB_V1: u32 = 3;
pub(crate) const TIPO_SB_V2: u32 = 4;
pub(crate) const TIPO_REVOCACION: u32 = 5;

pub(crate) const INC_REVOCAR: u32 = 0x1;
pub(crate) const INC_64BITS: u32 = 0x2;
pub(crate) const INC_ASINCRONO: u32 = 0x4;
pub(crate) const INC_CSUM_V2: u32 = 0x8;
pub(crate) const INC_CSUM_V3: u32 = 0x10;
pub(crate) const INC_COMMIT_RAPIDO: u32 = 0x20;
const INC_CONOCIDAS: u32 = INC_REVOCAR | INC_64BITS | INC_ASINCRONO | INC_CSUM_V2 | INC_CSUM_V3 | INC_COMMIT_RAPIDO;

/// Bloques de confirmaciones rápidas si el superbloque del diario no dice cuántos.
const BLOQUES_RAPIDOS_POR_OMISION: u32 = 256;

const ETIQ_ESCAPADO: u32 = 1;
const ETIQ_MISMO_UUID: u32 = 2;
const ETIQ_BORRADO: u32 = 4;
const ETIQ_ULTIMA: u32 = 8;

/// Tope de memoria para reproducir un diario solo en memoria (montaje de solo
/// lectura con el diario pendiente).
pub(crate) const TOPE_SUPERPOSICION: usize = 96 << 20;

/// Estado del diario de un volumen montado.
pub(crate) struct Diario {
    /// Tramos del archivo del diario: (bloque del diario, bloque físico, largo).
    pub mapa: Vec<(u32, u64, u32)>,
    /// Largo total del diario en bloques (con el superbloque del diario).
    pub largo: u32,
    /// Primer bloque del registro.
    pub primero: u32,
    /// Inicio del registro escrito en el disco (0 si está vacío).
    pub inicio: u32,
    /// Secuencia de la próxima transacción que se escriba.
    pub secuencia: u32,
    /// Próximo bloque libre del registro.
    pub cabeza: u32,
    pub tipo_sb: u32,
    pub compat: u32,
    pub incompat: u32,
    pub ro_compat: u32,
    pub uuid: [u8; 16],
    pub semilla: u32,
    pub sb: Vec<u8>,
    /// Bloques al final del diario reservados a las confirmaciones rápidas.
    pub bloques_rapidos: u32,
    /// El diario está en otro aparato (las direcciones son bloques de ese aparato).
    pub externo: bool,
    /// Hay un commit rápido por reproducir: la secuencia que sus etiquetas
    /// tienen que traer (la primera que el registro normal no cubre).
    pub fc_tid: Option<u32>,
    /// Con un commit rápido por reproducir, el superbloque del diario sigue
    /// como estaba hasta que esa reproducción quede confirmada.
    pub sb_retenido: bool,
    /// El superbloque del diario en el disco no dice lo que esta pieza ya sabe
    /// (se vació o se reinició): hay que reescribirlo antes de escribir.
    pub sb_pendiente: bool,
    /// Se montó con transacciones pendientes que siguen en el registro: lo
    /// nuevo se escribe a continuación y el punto de control lo vacía.
    pub sigue: bool,
}

impl Diario {
    fn csum_v2_o_v3(&self) -> bool {
        self.incompat & (INC_CSUM_V2 | INC_CSUM_V3) != 0
    }

    fn con_64bits(&self) -> bool {
        self.incompat & INC_64BITS != 0
    }

    /// Bytes de una etiqueta de bloque.
    fn largo_etiqueta(&self) -> usize {
        if self.incompat & INC_CSUM_V3 != 0 {
            return 16;
        }
        let mut n = 12;
        if self.incompat & INC_CSUM_V2 != 0 {
            n += 2;
        }
        if self.incompat & INC_64BITS != 0 { n } else { n - 4 }
    }

    fn cola(&self) -> usize {
        if self.csum_v2_o_v3() { 4 } else { 0 }
    }

    fn fisico(&self, b: u32) -> Option<u64> {
        for &(lb, pb, n) in &self.mapa {
            if b >= lb && b < lb + n {
                return Some(pb + (b - lb) as u64);
            }
        }
        None
    }

    fn usable(&self) -> u32 {
        self.largo.saturating_sub(self.bloques_rapidos)
    }

    /// El área de commits rápidos: primer bloque del diario y cuántos tiene.
    /// Va al final del diario, después de un bloque que nadie usa.
    pub(crate) fn area_rapida(&self) -> Option<(u32, u32)> {
        if self.bloques_rapidos < 2 || self.bloques_rapidos >= self.largo {
            return None;
        }
        Some((self.largo - self.bloques_rapidos + 1, self.bloques_rapidos - 1))
    }
}

/// Un bloque del registro con destino en el volumen.
#[derive(Clone, Copy)]
struct Registrado {
    destino: u64,
    /// Dónde está en el diario.
    pos: u32,
    tid: u32,
    escapado: bool,
    /// Suma esperada y hallada, si no cuadran.
    suma_mala: Option<(u32, u32)>,
}

/// Lo que se aprende al recorrer el registro: solo transacciones confirmadas.
struct Recorrido {
    /// La primera secuencia que el registro no tiene completa.
    fin_transaccion: u32,
    /// El bloque del diario que sigue a la última confirmación.
    fin: u32,
    transacciones: u32,
    revocados: BTreeMap<u64, u32>,
    /// La última versión de cada bloque.
    ultimos: BTreeMap<u64, Registrado>,
    /// Los que no cuadran con su suma o caen fuera del volumen.
    malos: Vec<Registrado>,
}

impl Recorrido {
    fn revocado(&self, r: &Registrado) -> bool {
        self.revocados.get(&r.destino).is_some_and(|&t| !tid_mayor(r.tid, t))
    }
}

/// Bloques del diario que se leen de una vez: un aparato lento cobra por pedido.
const BLOQUES_VENTANA: usize = 256;

/// El tramo del diario que está en memoria mientras se recorre.
#[derive(Default)]
struct Ventana {
    primero: u32,
    datos: Vec<u8>,
}

fn tid_mayor(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

impl<B: AparatoBloques> Volumen<B> {
    // -----------------------------------------------------------------------
    // Apertura
    // -----------------------------------------------------------------------

    /// Abre el diario interno: lee su superbloque y arma su mapa. No escribe.
    pub(crate) fn abrir_diario(&mut self) -> R<Diario> {
        let num = l32(&self.sb, sb::DIARIO_INODO);
        let inodo = self.leer_inodo_crudo(num)?;
        if inodo.modo() == 0 {
            return Err(self.dano("nodo del diario", num as u64, 1, 0));
        }
        let tam = inodo.tamano(false);
        let bloques = tam / self.tb as u64;
        if bloques < 64 {
            return Err(self.dano("tamaño del diario (bloques)", num as u64, 64, bloques));
        }
        let mapa = self.tramos_de_archivo(&inodo, bloques)?;
        let fis0 = match mapa.first() {
            Some(&(0, p, _)) => p,
            _ => return Err(self.dano("el bloque 0 del diario no está asignado", num as u64, 0, 0)),
        };
        let mut b0 = vec![0u8; self.tb];
        self.io_leer(fis0, &mut b0)?;
        self.diario_desde_sb(b0, fis0, bloques, mapa, false)
    }

    /// Abre el diario que está en otro aparato (el que se entregó al montar):
    /// comprueba que sea el de este volumen, lee su superbloque y arma el
    /// mapa. No escribe.
    pub(crate) fn abrir_diario_externo(&mut self) -> R<Diario> {
        let tb = self.tb;
        if self.diario_dev.is_none() {
            return Err(ErrorArchivos::NoSoportado);
        }
        // El aparato de un diario externo empieza con un superbloque ext4 propio
        // (a 1024 bytes) y le sigue el superbloque del diario.
        let sb_bloque = (1024 / tb) as u64;
        let sb_desp = 1024 % tb;
        let total = self.diario_dev.as_ref().map(|j| j.cantidad_bloques()).unwrap_or(0);
        let td = self.tb_diario as u64;
        let bloques_aparato = total * td / tb as u64;
        if bloques_aparato < sb_bloque + 2 {
            return Err(self.dano("el aparato del diario es demasiado chico", sb_bloque, sb_bloque + 2, bloques_aparato));
        }
        let mut b = vec![0u8; tb];
        self.io_leer_diario(sb_bloque, &mut b)?;
        let esb = b[sb_desp..sb_desp + 1024].to_vec();
        if l16(&esb, sb::MAGIA) != MAGIA {
            return Err(self.dano("firma del superbloque del aparato del diario", sb_bloque, MAGIA as u64, l16(&esb, sb::MAGIA) as u64));
        }
        if l32(&esb, sb::INCOMPAT) & INCOMPAT_DIARIO_APARATO == 0 {
            return Err(self.dano_texto(
                "el aparato entregado no es un aparato de diario",
                sb_bloque,
                String::from("su superbloque no trae la característica journal_dev"),
            ));
        }
        let uuid_diario = &self.sb[sb::DIARIO_UUID..sb::DIARIO_UUID + 16];
        if esb[sb::UUID..sb::UUID + 16] != *uuid_diario {
            return Err(self.dano_texto(
                "el aparato del diario no es el de este volumen",
                sb_bloque,
                String::from("el UUID del aparato no coincide con el que el volumen guarda para su diario"),
            ));
        }
        let bsb = sb_bloque + 1;
        let mut b0 = vec![0u8; tb];
        self.io_leer_diario(bsb, &mut b0)?;
        // Este volumen tiene que figurar entre los usuarios del diario.
        let usuarios = b32(&b0, 0x40) as usize;
        if usuarios > 0 {
            let mi_uuid = self.sb[sb::UUID..sb::UUID + 16].to_vec();
            let figura = (0..usuarios.min(48)).any(|k| b0[0x100 + 16 * k..0x110 + 16 * k] == mi_uuid[..]);
            if !figura {
                return Err(self.dano_texto(
                    "el volumen no figura entre los usuarios del diario",
                    bsb,
                    String::from("el UUID del volumen no está en la lista de usuarios del superbloque del diario"),
                ));
            }
        }
        let largo = b32(&b0, 0x10) as u64;
        if largo > bloques_aparato {
            return Err(self.dano("largo del diario contra el aparato", bsb, bloques_aparato, largo));
        }
        // Los bloques del registro se direccionan como bloques del aparato; el
        // superbloque del diario está en `bsb`, que figura como su bloque 0.
        let mapa = vec![(0u32, bsb, 1u32), (1u32, 1u64, largo.saturating_sub(1) as u32)];
        self.diario_desde_sb(b0, bsb, largo, mapa, true)
    }

    fn diario_desde_sb(&mut self, b0: Vec<u8>, fis0: u64, bloques: u64, mapa: Vec<(u32, u64, u32)>, externo: bool) -> R<Diario> {
        if b32(&b0, 0) != MAGIA_DIARIO {
            return Err(self.dano("firma del diario", fis0, MAGIA_DIARIO as u64, b32(&b0, 0) as u64));
        }
        let tipo = b32(&b0, 4);
        if tipo != TIPO_SB_V1 && tipo != TIPO_SB_V2 {
            return Err(self.dano("tipo del superbloque del diario", fis0, TIPO_SB_V2 as u64, tipo as u64));
        }
        let tam_bloque = b32(&b0, 0x0C);
        if tam_bloque as usize != self.tb {
            return Err(self.dano("tamaño de bloque del diario", fis0, self.tb as u64, tam_bloque as u64));
        }
        let largo = b32(&b0, 0x10);
        let primero = b32(&b0, 0x14);
        let secuencia = b32(&b0, 0x18);
        let inicio = b32(&b0, 0x1C);
        if largo as u64 > bloques || largo < 64 {
            return Err(self.dano("largo del diario", fis0, bloques, largo as u64));
        }
        if primero == 0 || primero >= largo {
            return Err(self.dano("primer bloque del registro del diario", fis0, 1, primero as u64));
        }
        if inicio != 0 && (inicio < primero || inicio >= largo) {
            return Err(self.dano("inicio del registro del diario", fis0, primero as u64, inicio as u64));
        }
        let (compat, incompat, ro_compat) =
            if tipo == TIPO_SB_V2 { (b32(&b0, 0x24), b32(&b0, 0x28), b32(&b0, 0x2C)) } else { (0, 0, 0) };
        if incompat & !INC_CONOCIDAS != 0 {
            return Err(self.dano("características incompatibles del diario", fis0, INC_CONOCIDAS as u64, incompat as u64));
        }
        if incompat & INC_CSUM_V2 != 0 && incompat & INC_CSUM_V3 != 0 {
            return Err(self.dano("sumas v2 y v3 del diario a la vez", fis0, 0, incompat as u64));
        }
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&b0[0x30..0x40]);
        let usuarios = if tipo == TIPO_SB_V2 { b32(&b0, 0x40) } else { 1 };
        if usuarios > 1 {
            return Err(ErrorArchivos::NoSoportado);
        }
        let semilla = crc32c(0xFFFF_FFFF, &uuid);
        if incompat & (INC_CSUM_V2 | INC_CSUM_V3) != 0 {
            if b0[0x50] != 4 {
                return Err(self.dano("tipo de suma del diario", fis0, 4, b0[0x50] as u64));
            }
            let guardada = b32(&b0, 0xFC);
            let mut copia = b0[..1024].to_vec();
            eb32(&mut copia, 0xFC, 0);
            let calc = crc32c(0xFFFF_FFFF, &copia);
            if calc != guardada {
                return Err(self.dano("suma del superbloque del diario", fis0, calc as u64, guardada as u64));
            }
        }
        let bloques_rapidos = if incompat & INC_COMMIT_RAPIDO != 0 {
            let n = b32(&b0, 0x54);
            if n == 0 { BLOQUES_RAPIDOS_POR_OMISION } else { n }
        } else {
            0
        };
        Ok(Diario {
            mapa,
            largo,
            primero,
            inicio,
            secuencia,
            cabeza: if inicio == 0 { primero } else { inicio },
            tipo_sb: tipo,
            compat,
            incompat,
            ro_compat,
            uuid,
            semilla,
            sb: b0,
            bloques_rapidos,
            externo,
            fc_tid: None,
            sb_retenido: false,
            sb_pendiente: false,
            sigue: false,
        })
    }

    pub(crate) fn leer_bloque_diario(&mut self, d: &Diario, b: u32, destino: &mut [u8]) -> R<()> {
        match d.fisico(b) {
            Some(p) if d.externo => self.io_leer_diario(p, destino),
            Some(p) => self.io_leer(p, destino),
            None => Err(self.dano("bloque del diario sin asignar", b as u64, 0, 0)),
        }
    }

    pub(crate) fn escribir_bloque_diario(&mut self, d: &Diario, b: u32, origen: &[u8]) -> R<()> {
        match d.fisico(b) {
            Some(p) if d.externo => self.io_escribir_diario(p, origen),
            Some(p) => self.io_escribir(p, origen),
            None => Err(self.dano("bloque del diario sin asignar", b as u64, 0, 0)),
        }
    }

    // -----------------------------------------------------------------------
    // Reproducción
    // -----------------------------------------------------------------------

    fn firma_cola_ok(&self, d: &Diario, bloque: &[u8]) -> bool {
        if !d.csum_v2_o_v3() {
            return true;
        }
        let tb = self.tb;
        let guardada = b32(bloque, tb - 4);
        let mut copia = bloque.to_vec();
        eb32(&mut copia, tb - 4, 0);
        crc32c(d.semilla, &copia) == guardada
    }

    /// Cuenta las etiquetas de un descriptor y las devuelve:
    /// (bloque destino, banderas, suma de la etiqueta).
    fn leer_etiquetas(&mut self, d: &Diario, bloque: &[u8]) -> R<Vec<(u64, u32, u32)>> {
        let tb = self.tb;
        let tam = d.largo_etiqueta();
        let limite = tb - d.cola();
        let mut pos = 12usize;
        let mut res = Vec::new();
        loop {
            if pos + tam > limite {
                break;
            }
            let (blk_lo, banderas, blk_hi, suma) = if d.incompat & INC_CSUM_V3 != 0 {
                (b32(bloque, pos), b32(bloque, pos + 4), b32(bloque, pos + 8), b32(bloque, pos + 12))
            } else {
                let hi = if d.con_64bits() { b32(bloque, pos + 8) } else { 0 };
                (b32(bloque, pos), b16(bloque, pos + 6) as u32, hi, b16(bloque, pos + 4) as u32)
            };
            let destino = blk_lo as u64 | ((blk_hi as u64) << 32);
            res.push((destino, banderas, suma));
            pos += tam;
            if banderas & ETIQ_MISMO_UUID == 0 {
                pos += 16;
            }
            if banderas & ETIQ_ULTIMA != 0 {
                break;
            }
        }
        Ok(res)
    }

    /// Un bloque del diario, leído junto con los que le siguen en el medio.
    fn bloque_en_ventana<'v>(&mut self, d: &Diario, v: &'v mut Ventana, b: u32) -> R<&'v [u8]> {
        let tb = self.tb;
        let dentro = b >= v.primero && ((b - v.primero) as usize) < v.datos.len() / tb;
        if !dentro {
            let mut n = 1usize;
            if let Some(f) = d.fisico(b) {
                while n < BLOQUES_VENTANA && b + (n as u32) < d.usable() && d.fisico(b + n as u32) == Some(f + n as u64) {
                    n += 1;
                }
            }
            v.primero = b;
            v.datos.resize(n * tb, 0);
            if self.leer_bloque_diario(d, b, &mut v.datos).is_err() {
                // Lo que no se deja leer puede ser algo que no hace falta.
                v.datos.truncate(tb);
                if let Err(e) = self.leer_bloque_diario(d, b, &mut v.datos) {
                    v.datos.clear();
                    return Err(e);
                }
            }
        }
        let i = (b - v.primero) as usize * tb;
        Ok(&v.datos[i..i + tb])
    }

    /// Recorre el registro una sola vez, sin escribir nada. Lo de una
    /// transacción solo cuenta al llegar a su confirmación.
    fn recorrer(&mut self, d: &Diario) -> R<Recorrido> {
        let tb = self.tb;
        let mut res = Recorrido {
            fin_transaccion: d.secuencia,
            fin: d.inicio,
            transacciones: 0,
            revocados: BTreeMap::new(),
            ultimos: BTreeMap::new(),
            malos: Vec::new(),
        };
        let mut ventana = Ventana::default();
        let mut tid = d.secuencia;
        let mut pos = d.inicio;
        let envolver = |p: u32| if p + 1 >= d.usable() { d.primero } else { p + 1 };
        // Lo de la transacción que se está recorriendo.
        let mut registrados: Vec<Registrado> = Vec::new();
        let mut revocados: Vec<u64> = Vec::new();
        let mut revocacion_mala: Option<(u32, usize)> = None;
        // Para no dar vueltas eternas sobre un registro lleno de basura.
        let mut vistos = 0u64;
        loop {
            vistos += 1;
            if vistos > d.largo as u64 * 2 {
                break;
            }
            let bloque = self.bloque_en_ventana(d, &mut ventana, pos)?.to_vec();
            let actual = pos;
            pos = envolver(pos);
            if b32(&bloque, 0) != MAGIA_DIARIO || b32(&bloque, 8) != tid {
                break;
            }
            match b32(&bloque, 4) {
                TIPO_DESCRIPTOR => {
                    if !self.firma_cola_ok(d, &bloque) {
                        break;
                    }
                    for (destino, banderas, suma) in self.leer_etiquetas(d, &bloque)? {
                        let dato_pos = pos;
                        pos = envolver(pos);
                        if banderas & ETIQ_BORRADO != 0 {
                            continue;
                        }
                        let mut suma_mala = None;
                        if d.csum_v2_o_v3() {
                            let dato = self.bloque_en_ventana(d, &mut ventana, dato_pos)?;
                            let c = crc32c(crc32c(d.semilla, &tid.to_be_bytes()), dato);
                            let (calc, hall) =
                                if d.incompat & INC_CSUM_V3 != 0 { (c, suma) } else { (c & 0xFFFF, suma & 0xFFFF) };
                            suma_mala = (calc != hall).then_some((calc, hall));
                        }
                        let escapado = banderas & ETIQ_ESCAPADO != 0;
                        registrados.push(Registrado { destino, pos: dato_pos, tid, escapado, suma_mala });
                    }
                }
                TIPO_CONFIRMACION => {
                    if d.csum_v2_o_v3() {
                        let guardada = b32(&bloque, 16);
                        let mut copia = bloque;
                        eb32(&mut copia, 16, 0);
                        if crc32c(d.semilla, &copia) != guardada {
                            break;
                        }
                    }
                    if let Some((b, usado)) = revocacion_mala {
                        let tope = (tb - d.cola()) as u64;
                        return Err(self.dano("largo de una revocación del diario", d.fisico(b).unwrap_or(0), tope, usado as u64));
                    }
                    for b in revocados.drain(..) {
                        res.revocados.insert(b, tid);
                    }
                    for r in registrados.drain(..) {
                        if r.suma_mala.is_some() || r.destino >= self.g.bloques {
                            res.malos.push(r);
                        }
                        res.ultimos.insert(r.destino, r);
                    }
                    tid = tid.wrapping_add(1);
                    res.transacciones += 1;
                    res.fin_transaccion = tid;
                    res.fin = pos;
                }
                TIPO_REVOCACION => {
                    if !self.firma_cola_ok(d, &bloque) {
                        break;
                    }
                    let usado = b32(&bloque, 12) as usize;
                    let ancho = if d.con_64bits() { 8 } else { 4 };
                    if usado < 16 || usado > tb - d.cola() {
                        revocacion_mala = Some((actual, usado));
                        continue;
                    }
                    let mut p = 16;
                    while p + ancho <= usado {
                        revocados.push(if ancho == 8 { b64(&bloque, p) } else { b32(&bloque, p) as u64 });
                        p += ancho;
                    }
                }
                _ => break,
            }
        }
        Ok(res)
    }

    /// Comprueba lo que la reproducción pondría en el volumen.
    fn comprobar_recorrido(&mut self, d: &Diario, rec: &Recorrido) -> R<()> {
        let Some(m) = rec.malos.iter().find(|m| !rec.revocado(m)).copied() else { return Ok(()) };
        if let Some((calc, hall)) = m.suma_mala {
            return Err(self.dano_texto(
                "suma de un bloque de datos del diario",
                d.fisico(m.pos).unwrap_or(0),
                alloc::format!(
                    "bloque {} del diario (transacción {}, destino {}): suma esperada {:#x}, hallada {:#x}",
                    m.pos, m.tid, m.destino, calc, hall
                ),
            ));
        }
        Err(self.dano_texto(
            "destino de un bloque del diario fuera del volumen",
            m.destino,
            alloc::format!(
                "la transacción {} manda el bloque {} del diario al bloque {}, pero el volumen tiene {}",
                m.tid, m.pos, m.destino, self.g.bloques
            ),
        ))
    }

    /// Las características que el diario necesita para escribir en él.
    fn incompat_para_escribir(&self, d: &Diario) -> u32 {
        let mut f = d.incompat | INC_REVOCAR;
        if self.r.csum && f & (INC_CSUM_V2 | INC_CSUM_V3) == 0 {
            f |= INC_CSUM_V3;
        }
        if self.r.es64 && self.g.bloques > u32::MAX as u64 {
            f |= INC_64BITS;
        }
        f
    }

    /// Si después de lo pendiente se puede seguir escribiendo en el mismo
    /// registro: no da la vuelta, ya tiene el formato con que esta pieza
    /// escribe, y quien lo escribió ponía una barrera antes de cada
    /// confirmación (si no, una confirmación suelta valdría con lo nuevo).
    fn puede_seguir(&self, d: &Diario, rec: &Recorrido) -> bool {
        !self.solo_lectura
            && rec.transacciones > 0
            && rec.fin > d.inicio
            && d.tipo_sb == TIPO_SB_V2
            && d.incompat & INC_ASINCRONO == 0
            && (d.incompat & INC_COMMIT_RAPIDO == 0 || d.area_rapida().is_none())
            && self.incompat_para_escribir(d) == d.incompat
    }

    /// Reproduce el diario (si hay algo que reproducir): de cada bloque, solo
    /// su última versión. En un montaje de solo lectura queda en memoria sin
    /// escribir nada. Si se puede seguir en el mismo registro, los bloques van
    /// a su lugar sin prisa y el diario los conserva hasta el punto de control:
    /// montar no espera a un medio lento (E-282). Devuelve cuántas
    /// transacciones aplicó.
    pub(crate) fn reproducir_diario(&mut self, d: &mut Diario) -> R<u32> {
        if d.inicio == 0 {
            d.cabeza = d.primero;
            return Ok(0);
        }
        let rec = self.recorrer(d)?;
        // Primero se comprueba todo; solo si todo cuadra se escribe.
        self.comprobar_recorrido(d, &rec)?;
        let seguir = self.puede_seguir(d, &rec);
        let mut orden: Vec<Registrado> = rec.ultimos.values().filter(|r| !rec.revocado(r)).copied().collect();
        orden.sort_unstable_by_key(|r| r.pos);
        let mut dato = vec![0u8; self.tb];
        for r in &orden {
            self.leer_bloque_diario(d, r.pos, &mut dato)?;
            if r.escapado {
                eb32(&mut dato, 0, MAGIA_DIARIO);
            }
            if self.solo_lectura {
                self.superposicion.insert(r.destino, dato.clone());
                if self.superposicion.len() * self.tb > TOPE_SUPERPOSICION {
                    return Err(ErrorArchivos::NoSoportado);
                }
                continue;
            }
            self.cache.quitar(r.destino);
            if seguir {
                self.io_colocar(r.destino, &dato)?;
            } else {
                self.io_escribir(r.destino, &dato)?;
            }
        }
        if seguir {
            d.cabeza = rec.fin;
            d.secuencia = rec.fin_transaccion;
            d.sigue = true;
            return Ok(rec.transacciones);
        }
        if !self.solo_lectura {
            self.io_vaciar()?;
        }
        // Reiniciar el registro en la transacción siguiente: invalida cualquier
        // confirmación vieja que quedara en él.
        d.secuencia = rec.fin_transaccion.wrapping_add(1);
        if d.incompat & INC_COMMIT_RAPIDO != 0 && d.area_rapida().is_some() {
            // El commit rápido que siga a la última transacción se reproduce
            // después, cuando el volumen ya está armado (ver `rapido.rs`). Lo
            // que esa reproducción confirme lleva la misma secuencia que el
            // commit rápido: si la luz se corta antes de que quede confirmado,
            // el commit rápido sigue valiendo en el próximo montaje.
            d.fc_tid = Some(rec.fin_transaccion);
            d.secuencia = rec.fin_transaccion;
        }
        d.inicio = 0;
        d.cabeza = d.primero;
        d.sb_pendiente = true;
        Ok(rec.transacciones)
    }

    // -----------------------------------------------------------------------
    // Escritura del superbloque del diario
    // -----------------------------------------------------------------------

    pub(crate) fn escribir_sb_diario(&mut self, d: &mut Diario) -> R<()> {
        eb32(&mut d.sb, 0x18, d.secuencia);
        eb32(&mut d.sb, 0x1C, d.inicio);
        eb32(&mut d.sb, 0x28, d.incompat);
        eb32(&mut d.sb, 0x24, d.compat);
        eb32(&mut d.sb, 4, d.tipo_sb);
        if d.tipo_sb == TIPO_SB_V2 {
            if b32(&d.sb, 0x40) == 0 {
                eb32(&mut d.sb, 0x40, 1);
            }
            if d.csum_v2_o_v3() {
                d.sb[0x50] = 4;
                eb32(&mut d.sb, 0xFC, 0);
                let c = crc32c(0xFFFF_FFFF, &d.sb[..1024]);
                eb32(&mut d.sb, 0xFC, c);
            }
        }
        let copia = d.sb.clone();
        self.escribir_bloque_diario(d, 0, &copia)
    }

    /// Prepara el diario para escribir: con revocaciones, con sumas si el
    /// volumen las usa, y vacío salvo que se siga en el registro pendiente.
    pub(crate) fn preparar_diario_escritura(&mut self, d: &mut Diario) -> R<()> {
        if d.sigue {
            // `puede_seguir` ya vio que no hay nada que cambiarle.
            return Ok(());
        }
        let incompat = self.incompat_para_escribir(d);
        let cambio = d.sb_pendiente || d.inicio != 0 || d.tipo_sb != TIPO_SB_V2 || d.incompat != incompat;
        d.tipo_sb = TIPO_SB_V2;
        d.incompat = incompat;
        if cambio {
            d.inicio = 0;
            d.cabeza = d.primero;
            if d.fc_tid.is_some() {
                // Hay un commit rápido por reproducir: el superbloque del
                // diario se escribe junto con esa reproducción, para que un
                // corte de luz no la pierda.
                d.sb_retenido = true;
            } else {
                self.escribir_sb_diario(d)?;
                self.io_vaciar()?;
                d.sb_pendiente = false;
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Confirmación
    // -----------------------------------------------------------------------

    /// Confirma la transacción en curso: todo lo sucio queda en el medio (por
    /// el diario si lo hay).
    pub(crate) fn confirmar(&mut self) -> R<()> {
        if self.solo_lectura || self.solo_memoria {
            return Ok(());
        }
        if self.abortado {
            return Err(ErrorArchivos::SoloLectura);
        }
        if self.sucios.is_empty() && self.revocados.is_empty() {
            self.liberados.clear();
            self.por_confirmar.clear();
            return Ok(());
        }
        // Contadores del superbloque dentro de la misma transacción.
        if let Err(e) = self.guardar_sb() {
            self.abortar();
            return Err(e);
        }
        let r = if self.diario.is_some() { self.confirmar_con_diario() } else { self.confirmar_sin_diario() };
        match r {
            Ok(()) => {
                self.liberados.clear();
                self.por_confirmar.clear();
                Ok(())
            }
            Err(e) => {
                self.abortar();
                Err(e)
            }
        }
    }

    /// Un fallo al confirmar deja el volumen en solo lectura: lo que está en
    /// memoria ya no se puede garantizar en el medio.
    pub(crate) fn abortar(&mut self) {
        self.abortado = true;
        self.solo_lectura = true;
        if self.motivo.is_none() {
            self.motivo = Some(alloc::string::String::from(
                "falló la escritura al confirmar una transacción: el volumen quedó de solo lectura",
            ));
        }
    }

    fn confirmar_sin_diario(&mut self) -> R<()> {
        if self.datos_pendientes {
            self.io_vaciar()?;
            self.datos_pendientes = false;
        }
        let bloques: Vec<(u64, Vec<u8>)> = core::mem::take(&mut self.sucios).into_iter().collect();
        for (b, datos) in bloques {
            self.io_escribir(b, &datos)?;
            self.cache.poner(b, datos);
        }
        self.revocados.clear();
        Ok(())
    }

    fn confirmar_con_diario(&mut self) -> R<()> {
        let mut d = self.diario.take().expect("diario");
        let r = self.confirmar_diario(&mut d);
        self.diario = Some(d);
        r
    }

    fn confirmar_diario(&mut self, d: &mut Diario) -> R<()> {
        let tb = self.tb;
        let bloques: Vec<(u64, Vec<u8>)> = core::mem::take(&mut self.sucios).into_iter().collect();
        let revocar: Vec<u64> = core::mem::take(&mut self.revocados).into_iter().collect();

        // Armar los descriptores: cuántas etiquetas caben en cada uno.
        let tam_et = d.largo_etiqueta();
        let limite = tb - d.cola();
        let mut grupos: Vec<(usize, usize)> = Vec::new(); // (primer bloque, cuántos)
        let mut i = 0;
        while i < bloques.len() {
            let mut usado = 12usize;
            let mut n = 0usize;
            while i + n < bloques.len() {
                let extra = if n == 0 { 16 } else { 0 };
                if usado + tam_et + extra > limite {
                    break;
                }
                usado += tam_et + extra;
                n += 1;
            }
            grupos.push((i, n));
            i += n;
        }
        let ancho_rev = if d.con_64bits() { 8 } else { 4 };
        let por_revocacion = (limite - 16) / ancho_rev;
        let bloques_revocacion = revocar.len().div_ceil(por_revocacion.max(1));
        let total = bloques_revocacion + grupos.len() + bloques.len() + 1;

        let capacidad = (d.usable() - d.primero) as usize;
        if total > capacidad {
            // Se devuelve lo sucio para no perderlo y se avisa.
            for (b, datos) in bloques {
                self.sucios.insert(b, datos);
            }
            for b in revocar {
                self.revocados.insert(b);
            }
            return Err(ErrorArchivos::SinEspacio);
        }
        if d.cabeza as usize + total > d.usable() as usize {
            self.punto_de_control(d)?;
        }
        if d.sb_retenido && d.inicio == 0 {
            // El superbloque del diario en el disco todavía apunta al registro
            // viejo (se retuvo para no perder un commit rápido) y esta
            // transacción va a escribir encima de ese registro. Antes de tocar
            // un solo bloque del registro, el superbloque pasa a apuntar a
            // donde empieza esta transacción, con su secuencia: si la luz se
            // corta antes de su confirmación, la exploración no encuentra nada
            // completo y el commit rápido (que lleva esta misma secuencia)
            // sigue valiendo; si se corta después, esta transacción ya lo
            // trae entero (E-099).
            d.inicio = d.cabeza;
            self.escribir_sb_diario(d)?;
            self.io_vaciar()?;
        }

        let tid = d.secuencia;
        let vacio = d.inicio == 0;
        let inicio_nuevo = d.cabeza;
        let mut pos = d.cabeza;
        let mut bloque = vec![0u8; tb];

        // Revocaciones.
        for trozo in revocar.chunks(por_revocacion.max(1)) {
            bloque.iter_mut().for_each(|x| *x = 0);
            eb32(&mut bloque, 0, MAGIA_DIARIO);
            eb32(&mut bloque, 4, TIPO_REVOCACION);
            eb32(&mut bloque, 8, tid);
            let mut p = 16;
            for &b in trozo {
                if ancho_rev == 8 {
                    eb64(&mut bloque, p, b);
                } else {
                    eb32(&mut bloque, p, b as u32);
                }
                p += ancho_rev;
            }
            eb32(&mut bloque, 12, p as u32);
            if d.csum_v2_o_v3() {
                let c = crc32c(d.semilla, &bloque);
                eb32(&mut bloque, tb - 4, c);
            }
            self.escribir_bloque_diario(d, pos, &bloque)?;
            pos += 1;
        }

        // Descriptores y datos.
        for &(primero, n) in &grupos {
            let mut desc = vec![0u8; tb];
            eb32(&mut desc, 0, MAGIA_DIARIO);
            eb32(&mut desc, 4, TIPO_DESCRIPTOR);
            eb32(&mut desc, 8, tid);
            let mut p = 12usize;
            let mut copias: Vec<Vec<u8>> = Vec::with_capacity(n);
            for k in 0..n {
                let (destino, datos) = &bloques[primero + k];
                let mut copia = datos.clone();
                let mut banderas = 0u32;
                if k > 0 {
                    banderas |= ETIQ_MISMO_UUID;
                }
                if k + 1 == n {
                    banderas |= ETIQ_ULTIMA;
                }
                if b32(&copia, 0) == MAGIA_DIARIO {
                    eb32(&mut copia, 0, 0);
                    banderas |= ETIQ_ESCAPADO;
                }
                let mut suma = 0u32;
                if d.csum_v2_o_v3() {
                    let mut c = crc32c(d.semilla, &tid.to_be_bytes());
                    c = crc32c(c, &copia);
                    suma = c;
                }
                if d.incompat & INC_CSUM_V3 != 0 {
                    eb32(&mut desc, p, *destino as u32);
                    eb32(&mut desc, p + 4, banderas);
                    eb32(&mut desc, p + 8, (*destino >> 32) as u32);
                    eb32(&mut desc, p + 12, suma);
                } else {
                    eb32(&mut desc, p, *destino as u32);
                    eb16(&mut desc, p + 4, suma as u16);
                    eb16(&mut desc, p + 6, banderas as u16);
                    if d.con_64bits() {
                        eb32(&mut desc, p + 8, (*destino >> 32) as u32);
                    }
                }
                p += tam_et;
                if k == 0 {
                    desc[p..p + 16].copy_from_slice(&d.uuid);
                    p += 16;
                }
                copias.push(copia);
            }
            if d.csum_v2_o_v3() {
                let c = crc32c(d.semilla, &desc);
                eb32(&mut desc, tb - 4, c);
            }
            self.escribir_bloque_diario(d, pos, &desc)?;
            pos += 1;
            for copia in copias {
                self.escribir_bloque_diario(d, pos, &copia)?;
                pos += 1;
            }
        }

        // El diario deja de estar vacío antes de la confirmación.
        if vacio {
            d.inicio = inicio_nuevo;
            self.escribir_sb_diario(d)?;
        }
        // Una sola barrera para los datos y el registro: entre ellos el orden
        // no importa, solo que estén antes que la confirmación que los alcanza.
        self.io_vaciar()?;
        self.datos_pendientes = false;

        // Confirmación.
        bloque.iter_mut().for_each(|x| *x = 0);
        eb32(&mut bloque, 0, MAGIA_DIARIO);
        eb32(&mut bloque, 4, TIPO_CONFIRMACION);
        eb32(&mut bloque, 8, tid);
        eb64(&mut bloque, 48, self.hora.segundos.max(0) as u64);
        eb32(&mut bloque, 56, self.hora.nanosegundos);
        if d.csum_v2_o_v3() {
            let c = crc32c(d.semilla, &bloque);
            eb32(&mut bloque, 16, c);
        }
        self.escribir_bloque_diario(d, pos, &bloque)?;
        pos += 1;
        self.io_vaciar()?;

        d.cabeza = pos;
        d.secuencia = tid.wrapping_add(1);
        self.contador_diario += 1;
        // Al pasar la mitad y los tres cuartos se pide llevar lo confirmado a su
        // lugar: con eso hecho, vaciar el registro lleno cuesta poco.
        let cuarto = |p: u32| u64::from(p - d.primero) * 4 / u64::from(d.usable() - d.primero).max(1);
        if cuarto(pos) >= 2 && cuarto(pos) > cuarto(inicio_nuevo) {
            self.disp.asentar_pronto();
        }

        // Ahora sí, cada bloque a su lugar definitivo.
        for (b, datos) in bloques {
            self.io_colocar(b, &datos)?;
            self.cache.poner(b, datos);
        }
        Ok(())
    }

    /// Punto de control: lo escrito en su lugar llega al medio y el registro
    /// queda vacío.
    pub(crate) fn punto_de_control(&mut self, d: &mut Diario) -> R<()> {
        if d.inicio == 0 && d.cabeza == d.primero {
            return Ok(());
        }
        self.io_asentar()?;
        d.inicio = 0;
        d.cabeza = d.primero;
        self.escribir_sb_diario(d)?;
        self.io_vaciar()?;
        Ok(())
    }

    /// Barrera: al volver, un corte de luz no pierde nada de lo hecho. Lo que
    /// falte poner en su lugar lo tiene el diario.
    pub(crate) fn barrera(&mut self) -> R<()> {
        if self.solo_lectura {
            return Ok(());
        }
        self.confirmar()?;
        self.io_vaciar()
    }

    /// Barrera de un solo nodo: si no cambió en la transacción en curso, lo que
    /// otros dejaron en ella no se confirma por él (E-279).
    pub(crate) fn asegurar_nodo(&mut self, nodo: u64) -> R<()> {
        if self.solo_lectura {
            return Ok(());
        }
        if u32::try_from(nodo).map_or(true, |n| self.por_confirmar.contains(&n)) {
            self.confirmar()?;
        }
        self.io_vaciar()
    }

    /// Para desmontar: confirma, deja todo en su lugar y el diario vacío.
    pub(crate) fn sincronizar(&mut self) -> R<()> {
        if self.solo_lectura {
            return Ok(());
        }
        self.confirmar()?;
        self.io_vaciar()?;
        if let Some(mut d) = self.diario.take() {
            let r = self.punto_de_control(&mut d);
            self.diario = Some(d);
            r?;
        }
        Ok(())
    }
}
