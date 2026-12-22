//! Reconocer y montar un volumen ext2, ext3 o ext4, y desmontarlo.
//!
//! # Qué se monta y cómo
//!
//! - Con una característica **incompatible** que la pieza no conoce, o con
//!   `dirdata`, el montaje falla con `NoSoportado` y el motivo completo.
//! - Con características que la pieza conoce pero no sabe **escribir** con
//!   seguridad (nodos de atributos, cifrado, mayúsculas, compresión, MMP,
//!   bigalloc, cuotas, proyectos, bloques compartidos, verity, réplica,
//!   instantáneas, diario externo, bits de solo lectura desconocidos, o un
//!   volumen que marca errores), el volumen se monta **de solo lectura** y el
//!   motivo queda en `motivo_solo_lectura()` (y en `avisos()`): nunca se
//!   degrada en silencio.
//! - Si el diario tiene transacciones pendientes se reproducen al montar con
//!   escritura. En solo lectura se reproducen **en memoria** (una
//!   superposición): el aparato no recibe ni una escritura.

use alloc::format;
use alloc::string::String;
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{ErrorArchivos, OpcionesMontaje};
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::formato::*;
use crate::volumen::{Rasgos, R, Volumen};

/// Los bytes del superbloque (1024 desde el byte 1024 del aparato).
fn leer_sb_crudo<B: AparatoBloques>(a: &mut B) -> Result<Vec<u8>, ErrorArchivos> {
    let td = a.tamano_bloque();
    if td == 0 || (a.cantidad_bloques() as u128) * (td as u128) < (POS_SB + LARGO_SB) as u128 {
        return Err(ErrorArchivos::NoSoportado);
    }
    let bloques = (POS_SB + LARGO_SB).div_ceil(td);
    let mut tmp = vec![0u8; bloques * td];
    a.leer(0, &mut tmp)?;
    Ok(tmp[POS_SB..POS_SB + LARGO_SB].to_vec())
}

fn sb_plausible(sb: &[u8]) -> bool {
    l16(sb, sb::MAGIA) == MAGIA
        && l32(sb, sb::LOG_TAM_BLOQUE) <= 6
        && l32(sb, sb::BLOQUES_POR_GRUPO) > 0
        && l32(sb, sb::INODOS_POR_GRUPO) > 0
        && l32(sb, sb::BLOQUES_LO) > 0
        && l32(sb, sb::INODOS_TOTAL) > 0
}

/// Si el aparato tiene un volumen ext2, ext3 o ext4. Solo lee.
pub fn reconocer<B: AparatoBloques>(aparato: &mut B) -> bool {
    match leer_sb_crudo(aparato) {
        Ok(sb) => sb_plausible(&sb),
        Err(_) => false,
    }
}

impl<B: AparatoBloques> Volumen<B> {
    /// Lee de nuevo el superbloque por la capa de metadatos (después de
    /// reproducir el diario) y lo interpreta.
    fn recargar_sb(&mut self) -> R<()> {
        self.cache.limpiar();
        let (b, off) = self.sb_bloque();
        let d = self.meta(b)?;
        self.sb = d[off..off + LARGO_SB].to_vec();
        if !sb_plausible(&self.sb) {
            return Err(self.dano("superbloque después de reproducir el diario", b, MAGIA as u64, l16(&self.sb, sb::MAGIA) as u64));
        }
        self.interpretar_sb()
    }

    /// Interpreta `self.sb`: geometría, características y comprobaciones de
    /// coherencia. No toca el aparato salvo para el tamaño.
    pub(crate) fn interpretar_sb(&mut self) -> R<()> {
        let sb = self.sb.clone();
        if !sb_plausible(&sb) {
            return Err(self.dano("firma del superbloque", POS_SB as u64, MAGIA as u64, l16(&sb, sb::MAGIA) as u64));
        }
        let compat = l32(&sb, sb::COMPAT);
        let incompat = l32(&sb, sb::INCOMPAT);
        let ro = l32(&sb, sb::RO_COMPAT);
        let rev = l32(&sb, sb::REVISION);
        let (compat, incompat, ro) = if rev == 0 { (0, 0, 0) } else { (compat, incompat, ro) };
        let log_tb = l32(&sb, sb::LOG_TAM_BLOQUE);
        let tb = 1024usize << log_tb;
        if self.tb_disp > tb && self.tb_disp % tb != 0 || self.tb_disp <= tb && tb % self.tb_disp != 0 {
            return Err(self.dano_texto(
                "tamaño de bloque",
                tb as u64,
                format!("el volumen usa bloques de {} bytes y el aparato de {}", tb, self.tb_disp),
            ));
        }
        let r = Rasgos {
            csum: ro & RO_CSUM_META != 0,
            csum_gdt: ro & RO_CSUM_GDT != 0 && ro & RO_CSUM_META == 0,
            es64: incompat & INCOMPAT_64BITS != 0,
            extents: incompat & INCOMPAT_EXTENTS != 0,
            flex_bg: incompat & INCOMPAT_FLEX_BG != 0,
            meta_bg: incompat & INCOMPAT_META_BG != 0,
            tipo_entrada: incompat & INCOMPAT_TIPO_ENTRADA != 0,
            indice_dir: compat & COMPAT_INDICE_DIR != 0,
            datos_en_linea: incompat & INCOMPAT_DATOS_EN_LINEA != 0,
            archivo_grande: ro & RO_ARCHIVO_GRANDE != 0,
            enorme: ro & RO_ARCHIVO_ENORME != 0,
            enlaces_dir: ro & RO_ENLACES_DIR != 0,
            dir_grande: incompat & INCOMPAT_DIR_GRANDE != 0,
            disperso: ro & RO_DISPERSO != 0,
            sparse2: compat & COMPAT_SPARSE_SUPER2 != 0,
            semilla_csum: incompat & INCOMPAT_SEMILLA_CSUM != 0,
            archivo_huerfanos: compat & COMPAT_ARCHIVO_HUERFANOS != 0,
            diario: compat & COMPAT_DIARIO != 0,
            atributos_ext: compat & COMPAT_ATRIBUTOS_EXT != 0,
        };
        let bloques_lo = l32(&sb, sb::BLOQUES_LO) as u64;
        let bloques = if r.es64 { bloques_lo | ((l32(&sb, sb::BLOQUES_HI) as u64) << 32) } else { bloques_lo };
        let primer_bloque = l32(&sb, sb::PRIMER_BLOQUE) as u64;
        let bpg = l32(&sb, sb::BLOQUES_POR_GRUPO);
        let ipg = l32(&sb, sb::INODOS_POR_GRUPO);
        let inodos = l32(&sb, sb::INODOS_TOTAL);
        if ro & RO_BIGALLOC == 0 && l32(&sb, sb::LOG_TAM_CLUSTER) != log_tb {
            return Err(self.dano("tamaño de cluster sin bigalloc", POS_SB as u64, log_tb as u64, l32(&sb, sb::LOG_TAM_CLUSTER) as u64));
        }
        if (bpg as u64) > 8 * tb as u64 || (ipg as u64) > 8 * tb as u64 || ipg % 8 != 0 {
            return Err(self.dano_texto(
                "geometría de los grupos",
                POS_SB as u64,
                format!("bloques por grupo {}, nodos por grupo {}, bloque de {} bytes", bpg, ipg, tb),
            ));
        }
        if (tb == 1024 && primer_bloque != 1) || (tb > 1024 && primer_bloque != 0) {
            if ro & RO_BIGALLOC == 0 {
                return Err(self.dano("primer bloque de datos", POS_SB as u64, if tb == 1024 { 1 } else { 0 }, primer_bloque));
            }
        }
        if bloques <= primer_bloque {
            return Err(self.dano("cantidad de bloques", POS_SB as u64, primer_bloque + 1, bloques));
        }
        let grupos = (bloques - primer_bloque).div_ceil(bpg as u64);
        if grupos == 0 || grupos > u32::MAX as u64 {
            return Err(self.dano("cantidad de grupos", POS_SB as u64, 1, grupos));
        }
        let grupos = grupos as u32;
        if (grupos as u64) * (ipg as u64) != inodos as u64 {
            return Err(self.dano("cantidad de nodos contra grupos por nodos por grupo", POS_SB as u64, grupos as u64 * ipg as u64, inodos as u64));
        }
        let tam_inodo = if rev == 0 { 128 } else { l16(&sb, sb::TAM_INODO) as usize };
        if tam_inodo < 128 || tam_inodo > tb || !tam_inodo.is_power_of_two() {
            return Err(self.dano("tamaño del nodo", POS_SB as u64, 256, tam_inodo as u64));
        }
        let tam_desc = if r.es64 { l16(&sb, sb::TAM_DESC) as usize } else { 32 };
        if tam_desc < 32 || tam_desc > 1024 || !tam_desc.is_power_of_two() || (r.es64 && tam_desc < 64) {
            return Err(self.dano("tamaño del descriptor de grupo", POS_SB as u64, 64, tam_desc as u64));
        }
        let primer_ino = if rev == 0 { 11 } else { l32(&sb, sb::PRIMER_INODO) };
        if primer_ino < 11 || primer_ino > inodos {
            return Err(self.dano("primer nodo no reservado", POS_SB as u64, 11, primer_ino as u64));
        }
        let desc_por_bloque = (tb / tam_desc) as u32;
        let bloques_gdt = grupos.div_ceil(desc_por_bloque);
        let itb = (ipg as u64 * tam_inodo as u64).div_ceil(tb as u64);
        if (self.disp.cantidad_bloques() as u128) * (self.tb_disp as u128) < (bloques as u128) * (tb as u128) {
            return Err(self.dano_texto(
                "tamaño del volumen contra el del aparato",
                bloques,
                format!(
                    "el volumen declara {} bloques de {} bytes y el aparato tiene {} bytes",
                    bloques,
                    tb,
                    (self.disp.cantidad_bloques() as u128) * (self.tb_disp as u128)
                ),
            ));
        }
        if r.csum {
            if sb[sb::TIPO_CSUM] != 1 {
                return Err(self.dano("tipo de suma del superbloque", POS_SB as u64, 1, sb[sb::TIPO_CSUM] as u64));
            }
            let c = crc32c(0xFFFF_FFFF, &sb[..sb::CSUM]);
            let h = l32(&sb, sb::CSUM);
            if c != h {
                return Err(self.dano("suma del superbloque", POS_SB as u64, c as u64, h as u64));
            }
        }
        let flex = if r.flex_bg { 1u32 << (sb[sb::LOG_GRUPOS_FLEX] as u32).min(30) } else { 1 };
        self.semilla = if r.semilla_csum {
            l32(&sb, sb::SEMILLA_CSUM)
        } else {
            crc32c(0xFFFF_FFFF, &sb[sb::UUID..sb::UUID + 16])
        };
        self.tb = tb;
        self.r = r;
        self.g = crate::volumen::Geo {
            tb,
            grupos,
            bpg,
            ipg,
            primer_bloque,
            bloques,
            inodos,
            tam_inodo,
            tam_desc,
            desc_por_bloque,
            primer_ino,
            itb,
            bloques_gdt,
            primer_meta_bg: if r.meta_bg { l32(&sb, sb::PRIMER_META_BG) } else { grupos },
            flex,
        };
        Ok(())
    }

    /// Las razones por las que el volumen no se puede escribir (de sus
    /// características).
    fn motivos_de_solo_lectura(&self) -> Vec<String> {
        let sb = &self.sb;
        let incompat = self.incompat();
        let ro = self.ro_compat();
        let mut v: Vec<String> = Vec::new();
        let tabla_incompat: [(u32, &str); 5] = [
            (INCOMPAT_INODO_EA, "valores de atributos en nodos aparte (ea_inode)"),
            (INCOMPAT_CIFRADO, "cifrado de archivos (encrypt)"),
            (INCOMPAT_MAYUSCULAS, "nombres sin distinguir mayúsculas (casefold)"),
            (INCOMPAT_COMPRESION, "compresión (compression)"),
            (INCOMPAT_MMP, "protección contra montajes múltiples (mmp)"),
        ];
        for (b, t) in tabla_incompat {
            if incompat & b != 0 {
                v.push(format!("el volumen usa {} y esta pieza no lo escribe", t));
            }
        }
        let tabla_ro: [(u32, &str); 9] = [
            (RO_BIGALLOC, "asignación por grupos de bloques (bigalloc)"),
            (RO_CUOTA, "cuotas (quota)"),
            (RO_PROYECTO, "cuotas por proyecto (project)"),
            (RO_BLOQUES_COMPARTIDOS, "bloques compartidos entre archivos (shared_blocks)"),
            (RO_VERITY, "verificación de archivos (verity)"),
            (RO_REPLICA, "réplica de metadatos (replica)"),
            (RO_INSTANTANEA, "instantáneas (snapshot)"),
            (RO_SOLO_LECTURA, "la marca de solo lectura del volumen (read-only)"),
            (0, ""),
        ];
        for (b, t) in tabla_ro {
            if b != 0 && ro & b != 0 {
                v.push(format!("el volumen usa {} y esta pieza no lo escribe", t));
            }
        }
        let desconocidas = ro & !(RO_ESCRIBIBLES
            | RO_BIGALLOC
            | RO_CUOTA
            | RO_PROYECTO
            | RO_BLOQUES_COMPARTIDOS
            | RO_VERITY
            | RO_REPLICA
            | RO_INSTANTANEA
            | RO_SOLO_LECTURA);
        if desconocidas != 0 {
            v.push(format!("el volumen trae características de solo lectura que esta pieza no conoce ({:#x})", desconocidas));
        }
        if l16(sb, sb::ESTADO) & ESTADO_ERRORES != 0 {
            v.push(String::from("el volumen está marcado con errores: hay que revisarlo antes de escribir"));
        }
        v
    }

    /// Suma los descriptores de grupo, comprobándolos.
    fn validar_grupos(&mut self) -> R<()> {
        let mut libres_b = 0u64;
        let mut libres_i = 0u64;
        for g in 0..self.g.grupos {
            let idx = g / self.g.desc_por_bloque;
            let off = (g % self.g.desc_por_bloque) as usize * self.g.tam_desc;
            let pb = self.loc_bloque_gdt(idx);
            if pb >= self.g.bloques {
                return Err(self.dano("bloque de descriptores de grupo fuera del volumen", pb, self.g.bloques, pb));
            }
            let bloque = self.meta(pb)?;
            let crudo = bloque[off..off + self.g.tam_desc].to_vec();
            if self.r.csum || self.r.csum_gdt {
                let calc = self.gd_csum(g, &crudo) as u32;
                let hall = l16(&crudo, gd::CSUM) as u32;
                // Un grupo sin ninguna escritura nunca lleva suma (todo ceros).
                let vacio = crudo.iter().all(|&x| x == 0);
                if calc != hall && !vacio {
                    return Err(self.dano_texto(
                        "suma del descriptor de grupo",
                        g as u64,
                        format!("grupo {}, bloque {}: se esperaba {:#x} y se encontró {:#x}", g, pb, calc, hall),
                    ));
                }
            }
            let d = self.gd_interpretar(&crudo);
            let inicio = self.primer_bloque_grupo(g);
            let fin = inicio + self.bloques_en_grupo(g);
            let en_rango = |b: u64, n: u64| b >= self.g.primer_bloque && b + n <= self.g.bloques;
            let sin_iniciar = self.usa_banderas_grupo() && d.banderas & GD_BLOQUES_SIN_INICIAR != 0;
            let _ = (inicio, fin, sin_iniciar);
            if !en_rango(d.bm_bloques, 1) {
                return Err(self.dano("ubicación del mapa de bloques de un grupo", g as u64, self.g.bloques, d.bm_bloques));
            }
            if !en_rango(d.bm_inodos, 1) {
                return Err(self.dano("ubicación del mapa de nodos de un grupo", g as u64, self.g.bloques, d.bm_inodos));
            }
            if !en_rango(d.tabla, self.g.itb) {
                return Err(self.dano("ubicación de la tabla de nodos de un grupo", g as u64, self.g.bloques, d.tabla));
            }
            if d.libres_bloques as u64 > self.bloques_en_grupo(g) {
                return Err(self.dano("bloques libres de un grupo", g as u64, self.bloques_en_grupo(g), d.libres_bloques as u64));
            }
            if d.libres_inodos > self.g.ipg {
                return Err(self.dano("nodos libres de un grupo", g as u64, self.g.ipg as u64, d.libres_inodos as u64));
            }
            libres_b += d.libres_bloques as u64;
            libres_i += d.libres_inodos as u64;
        }
        self.libres_bloques = libres_b;
        self.libres_inodos = libres_i;
        Ok(())
    }
}

/// Por qué falló un montaje, completo (D-035):
/// el error de siempre y el detalle del daño (qué estructura, en qué bloque,
/// qué se esperaba y qué se encontró) o la característica que no se sabe leer.
#[derive(Clone, Debug)]
pub struct FalloMontaje {
    pub error: ErrorArchivos,
    pub motivo: String,
}

impl FalloMontaje {
    fn de(error: ErrorArchivos, motivo: &str) -> FalloMontaje {
        FalloMontaje { error, motivo: String::from(motivo) }
    }
}

/// Monta el volumen ext2, ext3 o ext4 del aparato. Si su diario está en otro
/// aparato y no se entrega (ver `montar_con_diario`), el volumen se monta de
/// solo lectura y `motivo_solo_lectura` lo explica.
pub fn montar<B: AparatoBloques>(aparato: B, opciones: OpcionesMontaje) -> Result<Volumen<B>, ErrorArchivos> {
    montar_explicado(aparato, opciones).map_err(|f| f.error)
}

/// Como `montar`, y si no puede devuelve también el motivo completo.
pub fn montar_explicado<B: AparatoBloques>(aparato: B, opciones: OpcionesMontaje) -> Result<Volumen<B>, FalloMontaje> {
    montar_interno(aparato, None, opciones)
}

/// Como `montar`, entregando el aparato del diario externo del volumen (el que
/// `mke2fs -J device=…` deja). Si el volumen tiene el diario adentro, el
/// aparato extra no se usa y se informa en los avisos.
pub fn montar_con_diario<B: AparatoBloques, J: AparatoBloques + 'static>(
    aparato: B,
    diario: J,
    opciones: OpcionesMontaje,
) -> Result<Volumen<B>, ErrorArchivos> {
    montar_interno(aparato, Some(Box::new(diario)), opciones).map_err(|f| f.error)
}

fn montar_interno<B: AparatoBloques>(
    mut aparato: B,
    diario_dev: Option<Box<dyn AparatoBloques>>,
    opciones: OpcionesMontaje,
) -> Result<Volumen<B>, FalloMontaje> {
    let sb = match leer_sb_crudo(&mut aparato) {
        Ok(sb) => sb,
        Err(e) => {
            let motivo = format!("no se pudo leer el superbloque: {}", e);
            return Err(FalloMontaje { error: e, motivo });
        }
    };
    let td = aparato.tamano_bloque();
    if l16(&sb, sb::MAGIA) == MAGIA && l32(&sb, sb::INCOMPAT) & INCOMPAT_DIARIO_APARATO != 0 {
        // El aparato es el diario externo de otro volumen, no un sistema de archivos.
        return Err(FalloMontaje::de(
            ErrorArchivos::NoSoportado,
            "el aparato es el diario externo de otro volumen (journal_dev), no un sistema de archivos",
        ));
    }
    if !sb_plausible(&sb) {
        let magia = l16(&sb, sb::MAGIA) as u64;
        return Err(FalloMontaje {
            error: ErrorArchivos::Corrupto { texto: "firma del superbloque", numero: magia },
            motivo: format!("firma del superbloque: se esperaba {:#x} y se encontró {:#x}, o sus campos no son coherentes", MAGIA, magia),
        });
    }
    let aparato_solo_lectura = aparato.solo_lectura();
    let mut v = Volumen::crudo(aparato, td, sb);
    match completar_montaje(&mut v, diario_dev, opciones, aparato_solo_lectura) {
        Ok(()) => Ok(v),
        Err(error) => {
            let motivo = v.detalle_dano().map(String::from).unwrap_or_else(|| format!("{}", error));
            Err(FalloMontaje { error, motivo })
        }
    }
}

/// Lo que sigue a leer el superbloque: interpreta, recupera el diario y deja
/// el volumen listo. Si falla, el detalle del daño queda en `v`.
fn completar_montaje<B: AparatoBloques>(
    v: &mut Volumen<B>,
    diario_dev: Option<Box<dyn AparatoBloques>>,
    opciones: OpcionesMontaje,
    aparato_solo_lectura: bool,
) -> Result<(), ErrorArchivos> {
    v.interpretar_sb()?;
    v.cache.reiniciar(v.tb);
    v.no_actualizar_acceso = opciones.no_actualizar_acceso;

    // Características incompatibles que no se pueden ni leer.
    let incompat = v.incompat();
    let desconocidas = incompat & !INCOMPAT_CONOCIDAS;
    if desconocidas != 0 {
        v.detalle_dano = Some(format!(
            "características incompatibles desconocidas: {:#x} (el volumen tiene {:#x})",
            desconocidas, incompat
        ));
        return Err(ErrorArchivos::NoSoportado);
    }
    if incompat & INCOMPAT_DIARIO_APARATO != 0 {
        v.detalle_dano = Some(String::from(
            "el aparato es el diario externo de otro volumen (journal_dev), no un sistema de archivos",
        ));
        return Err(ErrorArchivos::NoSoportado);
    }
    if incompat & INCOMPAT_DATOS_DIR != 0 {
        v.detalle_dano = Some(String::from("el volumen usa datos dentro de las entradas de directorio (dirdata), que esta pieza no lee"));
        return Err(ErrorArchivos::NoSoportado);
    }

    let mut motivos = v.motivos_de_solo_lectura();
    if aparato_solo_lectura {
        motivos.push(String::from("el aparato es de solo lectura"));
    }
    // ¿El diario está en otro aparato?
    let diario_externo = v.compat() & COMPAT_DIARIO != 0 && l32(&v.sb, sb::DIARIO_INODO) == 0;
    let necesita_recuperar = incompat & INCOMPAT_RECUPERAR != 0;
    let mut con_diario_externo = false;
    if diario_externo {
        match diario_dev {
            Some(j) => {
                v.tb_diario = j.tamano_bloque();
                v.diario_dev = Some(j);
                con_diario_externo = true;
            }
            None => {
                motivos.push(String::from(if necesita_recuperar {
                    "el diario está en otro aparato que no se entregó y tiene transacciones pendientes: no se pueden reproducir y lo que se ve puede estar atrasado"
                } else {
                    "el diario está en otro aparato que no se entregó: sin él no se puede escribir con seguridad"
                }));
            }
        }
    } else if diario_dev.is_some() {
        v.avisos.push(String::from("se entregó un aparato de diario pero el volumen tiene el diario adentro: no se usa"));
    }
    let escribir = !opciones.solo_lectura && motivos.is_empty();

    // Diario.
    let mut diario = None;
    let mut rapido: Option<crate::rapido::LecturaRapida> = None;
    if diario_externo && !con_diario_externo {
        // Sin el aparato del diario no hay nada que abrir ni que reproducir.
    } else if v.compat() & COMPAT_DIARIO != 0 {
        v.solo_lectura = !escribir;
        let mut d = if con_diario_externo { v.abrir_diario_externo()? } else { v.abrir_diario()? };
        if necesita_recuperar {
            let n = v.reproducir_diario(&mut d)?;
            if let Some(tid) = d.fc_tid {
                let lectura = v.leer_area_rapida(&d, tid)?;
                if lectura.commits > 0 {
                    rapido = Some(lectura);
                } else {
                    d.fc_tid = None;
                    d.secuencia = tid.wrapping_add(1);
                }
            }
            v.cache.limpiar();
            if n > 0 || escribir {
                v.recargar_sb()?;
            }
            if v.solo_lectura {
                v.avisos.push(format!(
                    "el diario tenía {} transacciones pendientes: se aplicaron solo en memoria porque el montaje es de solo lectura",
                    n
                ));
            } else {
                v.avisos.push(format!("se reprodujeron {} transacciones pendientes del diario", n));
            }
        }
        diario = Some(d);
    } else if necesita_recuperar {
        return Err(v.dano("el volumen pide recuperar un diario que no tiene", POS_SB as u64, 0, 1));
    }

    // Estado de montaje (solo lectura o escritura).
    v.solo_lectura = !escribir;
    if !escribir {
        let mut razones = String::new();
        for m in &motivos {
            if !razones.is_empty() {
                razones.push_str("; ");
            }
            razones.push_str(m);
        }
        if !razones.is_empty() {
            v.avisos.push(format!("volumen montado de solo lectura: {}", razones));
            v.motivo = Some(razones);
        }
    }

    v.validar_grupos()?;
    v.armar_zonas()?;
    v.iniciar_archivo_huerfanos()?;

    // Solo lectura: el commit rápido pendiente se aplica en memoria.
    if !escribir {
        if let Some(l) = rapido.take() {
            match v.reproducir_rapido(&l.ops, true) {
                Ok(n) => v.avisos.push(format!(
                    "el diario tenía {} commits rápidos pendientes ({} operaciones): se aplicaron solo en memoria porque el montaje es de solo lectura",
                    l.commits, n
                )),
                Err(e) => {
                    let detalle = v.detalle_dano().map(String::from).unwrap_or_else(|| format!("{:?}", e));
                    v.avisos.push(format!(
                        "el diario tiene commits rápidos pendientes que no se pudieron aplicar ({}): se ve el volumen como quedó en la última transacción completa",
                        detalle
                    ));
                    v.detalle_dano = None;
                }
            }
        }
    }

    // Se comprueba que la raíz exista antes de escribir nada.
    let raiz = v.leer_inodo_crudo(INODO_RAIZ)?;
    if !raiz.es_directorio() || !v.inodo_asignado(INODO_RAIZ)? {
        return Err(v.dano("el nodo raíz no es un directorio vivo", INODO_RAIZ as u64, MODO_DIRECTORIO as u64, raiz.modo() as u64));
    }

    if escribir {
        if let Some(mut d) = diario.take() {
            v.preparar_diario_escritura(&mut d)?;
            let capacidad = (d.largo - d.primero) as usize;
            v.umbral = (capacidad / 8).clamp(16, 1024);
            diario = Some(d);
            let f = v.incompat() | INCOMPAT_RECUPERAR;
            e32(&mut v.sb, sb::INCOMPAT, f);
        }
        // Estado «en uso» y una montada más, directo al medio.
        let estado = l16(&v.sb, sb::ESTADO) & !ESTADO_LIMPIO;
        e16(&mut v.sb, sb::ESTADO, estado);
        let montajes = l16(&v.sb, sb::CUENTA_MONTAJES).wrapping_add(1);
        e16(&mut v.sb, sb::CUENTA_MONTAJES, montajes);
        v.escribir_sb_directo()?;
        v.io_vaciar()?;
        v.diario = diario;
        if let Some(l) = rapido.take() {
            let n = v.reproducir_rapido(&l.ops, false)?;
            v.cerrar_rapido_escritura()?;
            v.avisos.push(format!("se reprodujeron {} commits rápidos pendientes del diario ({} operaciones)", l.commits, n));
        }
        let n = v.procesar_huerfanos()?;
        if n > 0 {
            v.avisos.push(Volumen::<B>::aviso_huerfanos(n));
        }
        v.confirmar()?;
    } else {
        if opciones.solo_lectura && v.motivo.is_none() {
            // Pedido por quien monta: no hay motivo que explicar.
        }
        let pendientes = v.huerfanos_pendientes_de_leer().unwrap_or(0);
        if pendientes > 0 {
            v.avisos.push(format!(
                "hay {} nodos huérfanos sin recoger: se recogerán en el primer montaje con escritura",
                pendientes
            ));
        }
        v.diario = None;
    }
    Ok(())
}

impl<B: AparatoBloques> Volumen<B> {
    /// Cuántos huérfanos hay anotados (sin tocar nada), para avisar en solo lectura.
    fn huerfanos_pendientes_de_leer(&mut self) -> R<u32> {
        let mut n = 0u32;
        let mut actual = l32(&self.sb, sb::ULTIMO_HUERFANO);
        while actual != 0 && actual <= self.g.inodos && n <= self.g.inodos {
            let i = self.leer_inodo_crudo(actual)?;
            n += 1;
            actual = i.borrado();
        }
        if self.ro_compat() & RO_HUERFANOS_PRESENTES != 0 {
            n = n.max(1);
        }
        Ok(n)
    }

    /// Cierra el volumen limpiamente: confirma, deja el diario vacío y marca el
    /// volumen como desmontado.
    pub(crate) fn cerrar(&mut self) -> R<()> {
        if self.solo_lectura {
            return Ok(());
        }
        self.confirmar()?;
        self.sincronizar()?;
        if self.diario.is_some() {
            let f = self.incompat() & !INCOMPAT_RECUPERAR;
            e32(&mut self.sb, sb::INCOMPAT, f);
        }
        let estado = l16(&self.sb, sb::ESTADO) | ESTADO_LIMPIO;
        e16(&mut self.sb, sb::ESTADO, estado);
        self.escribir_sb_directo()?;
        self.io_vaciar()
    }

    /// Desmonta: devuelve el aparato y el resultado del cierre.
    pub fn desmontar(self) -> (B, Result<(), ErrorArchivos>) {
        let (aparato, _diario, r) = self.desmontar_con_diario();
        (aparato, r)
    }

    /// Desmonta y devuelve también el aparato del diario externo, si lo había.
    pub fn desmontar_con_diario(mut self) -> (B, Option<Box<dyn AparatoBloques>>, Result<(), ErrorArchivos>) {
        let r = self.cerrar();
        let r2 = self.io_vaciar();
        (self.disp, self.diario_dev, r.and(r2))
    }

    /// Desmonta y devuelve el aparato (ver `desmontar` si hace falta saber si
    /// el cierre salió bien).
    pub fn en_aparato(self) -> B {
        self.desmontar().0
    }

    /// Por qué el volumen está de solo lectura, si hay un motivo del volumen.
    pub fn motivo_solo_lectura(&self) -> Option<&str> {
        self.motivo.as_deref()
    }

    /// Avisos de montaje (diario reproducido, huérfanos, solo lectura…).
    pub fn avisos(&self) -> &[String] {
        &self.avisos
    }
}
