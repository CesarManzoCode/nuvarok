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

/// Recorrido del registro: lo que se aprende en la pasada de exploración.
struct Info {
    fin_transaccion: u32,
    revocados: BTreeMap<u64, u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pase {
    Explorar,
    Revocar,
    Comprobar,
    Reproducir,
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

    /// Una pasada por el registro. Devuelve cuántas transacciones se
    /// recorrieron en la pasada (para informar).
    fn pasar(&mut self, d: &Diario, pase: Pase, info: &mut Info) -> R<u32> {
        let tb = self.tb;
        let mut tid = d.secuencia;
        let mut pos = d.inicio;
        let mut transacciones = 0u32;
        let mut bloque = vec![0u8; tb];
        let mut dato = vec![0u8; tb];
        let envolver = |p: u32| if p + 1 >= d.usable() { d.primero } else { p + 1 };
        // Para no dar vueltas eternas sobre un registro lleno de basura.
        let mut vistos = 0u64;
        loop {
            if pase != Pase::Explorar && !tid_mayor(info.fin_transaccion, tid) {
                break;
            }
            vistos += 1;
            if vistos > d.largo as u64 * 2 {
                break;
            }
            self.leer_bloque_diario(d, pos, &mut bloque)?;
            let actual = pos;
            pos = envolver(pos);
            if b32(&bloque, 0) != MAGIA_DIARIO || b32(&bloque, 8) != tid {
                break;
            }
            match b32(&bloque, 4) {
                TIPO_DESCRIPTOR => {
                    if !self.firma_cola_ok(d, &bloque) {
                        if pase == Pase::Explorar {
                            break;
                        }
                        return Err(self.dano_texto(
                            "suma de un descriptor del diario",
                            d.fisico(actual).unwrap_or(0),
                            alloc::format!("el bloque {} del diario (transacción {}) no cuadra con su suma", actual, tid),
                        ));
                    }
                    let etiquetas = self.leer_etiquetas(d, &bloque)?;
                    for (destino, banderas, suma) in etiquetas {
                        let dato_pos = pos;
                        pos = envolver(pos);
                        match pase {
                            Pase::Comprobar | Pase::Reproducir => {
                                if banderas & ETIQ_BORRADO != 0 {
                                    continue;
                                }
                                if let Some(&r) = info.revocados.get(&destino) {
                                    if !tid_mayor(tid, r) {
                                        continue;
                                    }
                                }
                                self.leer_bloque_diario(d, dato_pos, &mut dato)?;
                                if d.csum_v2_o_v3() {
                                    let mut c = crc32c(d.semilla, &tid.to_be_bytes());
                                    c = crc32c(c, &dato);
                                    let (calc, hall) = if d.incompat & INC_CSUM_V3 != 0 {
                                        (c, suma)
                                    } else {
                                        (c & 0xFFFF, suma & 0xFFFF)
                                    };
                                    if calc != hall {
                                        return Err(self.dano_texto(
                                            "suma de un bloque de datos del diario",
                                            d.fisico(dato_pos).unwrap_or(0),
                                            alloc::format!(
                                                "bloque {} del diario (transacción {}, destino {}): suma esperada {:#x}, hallada {:#x}",
                                                dato_pos, tid, destino, calc, hall
                                            ),
                                        ));
                                    }
                                }
                                if destino >= self.g.bloques {
                                    return Err(self.dano_texto(
                                        "destino de un bloque del diario fuera del volumen",
                                        destino,
                                        alloc::format!(
                                            "la transacción {} manda el bloque {} del diario al bloque {}, pero el volumen tiene {}",
                                            tid, dato_pos, destino, self.g.bloques
                                        ),
                                    ));
                                }
                                if pase == Pase::Reproducir {
                                    let mut copia = dato.clone();
                                    if banderas & ETIQ_ESCAPADO != 0 {
                                        eb32(&mut copia, 0, MAGIA_DIARIO);
                                    }
                                    if self.solo_lectura_montaje() {
                                        self.superposicion.insert(destino, copia);
                                        if self.superposicion.len() * tb > TOPE_SUPERPOSICION {
                                            return Err(ErrorArchivos::NoSoportado);
                                        }
                                    } else {
                                        self.cache.quitar(destino);
                                        self.io_escribir(destino, &copia)?;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                TIPO_CONFIRMACION => {
                    if d.csum_v2_o_v3() {
                        let guardada = b32(&bloque, 16);
                        let mut copia = bloque.clone();
                        eb32(&mut copia, 16, 0);
                        if crc32c(d.semilla, &copia) != guardada {
                            if pase == Pase::Explorar {
                                break;
                            }
                            return Err(self.dano_texto(
                                "suma de una confirmación del diario",
                                d.fisico(actual).unwrap_or(0),
                                alloc::format!("la confirmación de la transacción {} no cuadra con su suma", tid),
                            ));
                        }
                    }
                    tid = tid.wrapping_add(1);
                    transacciones += 1;
                }
                TIPO_REVOCACION => {
                    if !self.firma_cola_ok(d, &bloque) {
                        if pase == Pase::Explorar {
                            break;
                        }
                        return Err(self.dano_texto(
                            "suma de una revocación del diario",
                            d.fisico(actual).unwrap_or(0),
                            alloc::format!("la revocación del bloque {} del diario (transacción {}) no cuadra con su suma", actual, tid),
                        ));
                    }
                    if pase == Pase::Revocar {
                        let usado = b32(&bloque, 12) as usize;
                        let ancho = if d.con_64bits() { 8 } else { 4 };
                        let tope = tb - d.cola();
                        if usado < 16 || usado > tope {
                            return Err(self.dano("largo de una revocación del diario", d.fisico(actual).unwrap_or(0), tope as u64, usado as u64));
                        }
                        let mut p = 16;
                        while p + ancho <= usado {
                            let b = if ancho == 8 { b64(&bloque, p) } else { b32(&bloque, p) as u64 };
                            let e = info.revocados.entry(b).or_insert(tid);
                            if tid_mayor(tid, *e) {
                                *e = tid;
                            }
                            p += ancho;
                        }
                    }
                }
                _ => break,
            }
        }
        if pase == Pase::Explorar {
            info.fin_transaccion = tid;
        }
        Ok(transacciones)
    }

    fn solo_lectura_montaje(&self) -> bool {
        self.solo_lectura
    }

    /// Reproduce el diario (si hay algo que reproducir). En un montaje de solo
    /// lectura lo deja en memoria sin escribir nada. Devuelve cuántas
    /// transacciones aplicó.
    pub(crate) fn reproducir_diario(&mut self, d: &mut Diario) -> R<u32> {
        if d.inicio == 0 {
            d.cabeza = d.primero;
            return Ok(0);
        }
        let mut info = Info { fin_transaccion: d.secuencia, revocados: BTreeMap::new() };
        self.pasar(d, Pase::Explorar, &mut info)?;
        self.pasar(d, Pase::Revocar, &mut info)?;
        // Primero se comprueba todo; solo si todo cuadra se escribe.
        self.pasar(d, Pase::Comprobar, &mut info)?;
        let n = self.pasar(d, Pase::Reproducir, &mut info)?;
        if !self.solo_lectura {
            self.io_vaciar()?;
        }
        // Reiniciar el registro en la transacción siguiente: invalida cualquier
        // confirmación vieja que quedara en él.
        d.secuencia = info.fin_transaccion.wrapping_add(1);
        if d.incompat & INC_COMMIT_RAPIDO != 0 && d.area_rapida().is_some() {
            // El commit rápido que siga a la última transacción se reproduce
            // después, cuando el volumen ya está armado (ver `rapido.rs`). Lo
            // que esa reproducción confirme lleva la misma secuencia que el
            // commit rápido: si la luz se corta antes de que quede confirmado,
            // el commit rápido sigue valiendo en el próximo montaje.
            d.fc_tid = Some(info.fin_transaccion);
            d.secuencia = info.fin_transaccion;
        }
        d.inicio = 0;
        d.cabeza = d.primero;
        d.sb_pendiente = true;
        Ok(n)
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

    /// Prepara el diario para escribir: lo deja vacío, con revocaciones y con
    /// sumas si el volumen las usa. Solo con el diario vacío.
    pub(crate) fn preparar_diario_escritura(&mut self, d: &mut Diario) -> R<()> {
        let mut cambio = d.sb_pendiente || d.inicio != 0 || d.tipo_sb != TIPO_SB_V2;
        d.tipo_sb = TIPO_SB_V2;
        if d.incompat & INC_REVOCAR == 0 {
            d.incompat |= INC_REVOCAR;
            cambio = true;
        }
        if self.r.csum && d.incompat & (INC_CSUM_V2 | INC_CSUM_V3) == 0 {
            d.incompat |= INC_CSUM_V3;
            cambio = true;
        }
        if self.r.es64 && d.incompat & INC_64BITS == 0 && self.g.bloques > u32::MAX as u64 {
            d.incompat |= INC_64BITS;
            cambio = true;
        }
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

        // Ahora sí, cada bloque a su lugar definitivo.
        for (b, datos) in bloques {
            self.io_colocar(b, &datos)?;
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
